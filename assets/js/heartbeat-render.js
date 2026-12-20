// heartbeat-render.js: Main draw loop and all drawing helpers for the heartbeat canvas.

import { getState, COLORS, BG_COLOR, GRID_COLOR, POINT_WIDTH, FLATLINE_PX_PER_SEC, HEAD_POSITION_FRAC, MAX_BLIPS_PER_SEGMENT } from './heartbeat-state.js';
import { computeColor, lerpColor, drawGrid, hexToRgb, feeRateColor, PENDING_FEE_COLOR, UNKNOWN_INTERVAL_COLOR, feeBandLabel, feeBandIndex, txXRayPillMask, activeSpotlightBandMask, blipMatchesSpotlight, xraySpotlightAccent, feeBandMaskAccent, overpayThreshold, overpayMultiple, formatOverpayBadge, TX_PACKAGE, TX_PACKAGE_1P1C, TX_PACKAGE_CPFP, TX_PACKAGE_CHAIN, XRAY_NOTABLE_SUB_BITS, formatFeeRate, brickHeightScale, crispPixelPitchForZoom, fmtBtc, formatDuration, buildFlatlineGradient, waitColor, resolveInterBlockSeconds } from './heartbeat-timeline.js';
import { getNextBlockProjection, classifyBlipNextBlock, getBlipNbKey, formatNextBlockTooltipLine, getActiveNextBlockTransition, evalNextBlockFadeAlpha, nextBlockEmberWave, NEXT_BLOCK_ACCENT_RGB } from './heartbeat-projection.js';
import { canvasToVirtual, virtualToCanvas, blockAtVirtualX, flatlineAtVirtualX, blipAtCanvasXY } from './heartbeat-blips.js';
import { stopMomentum } from './heartbeat-interaction.js';
import { flushTxBatch, maybeClearRemovedTxids, compressSealedFlatline, countRemainingMempool } from './heartbeat-sse.js';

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
var NOTABLE_FRAME_STROKE = 'rgba(248, 250, 252, ';
// Distinct warm ochre vertical left-edge stripe for live relative
// fee overpayments (>= 4x current next-block fee & >= 15 sat/vB) — orthogonal
// in both color and orientation to Notable platinum outer frames & top crowns.
var OVERPAY_STRIPE_FILL = 'rgba(237, 196, 116, ';

// Cache prefers-reduced-motion once so the 60 FPS canvas loop never calls matchMedia every frame.
var _prefersReducedMotion = false;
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
function parseRgbPrefix(prefix) {
    if (!prefix) return null;
    var cached = _rgbPrefixCache[prefix];
    if (cached !== undefined) return cached;
    var m = prefix.match(/(\d+)\D+(\d+)\D+(\d+)/);
    var rgb = m ? [parseInt(m[1], 10), parseInt(m[2], 10), parseInt(m[3], 10)] : null;
    _rgbPrefixCache[prefix] = rgb;
    return rgb;
}

// ── Helper: rounded rectangle path ────────────────────────────
function roundRect(ctx, x, y, w, h, r) {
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
                lines.push({ text: '\u2191 Direct unconfirmed parent (-1) \u00b7 Click to trace', color: '#3b96c8' });
            } else if (tipLin.directChildren && tipLin.directChildren.has(blip.txid)) {
                lines.push({ text: '\u2193 Direct unconfirmed child (+1) \u00b7 Click to trace', color: '#34b37a' });
            } else if (tipLin.ancestors && tipLin.ancestors.has(blip.txid)) {
                var aHop = (typeof hop === 'number' && hop < 0) ? ' (' + hop + ' hops)' : '';
                lines.push({ text: '\u2191 Unconfirmed ancestor' + aHop + ' \u00b7 Click to trace', color: '#8dc3e6' });
            } else if (tipLin.descendants && tipLin.descendants.has(blip.txid)) {
                var dHop = (typeof hop === 'number' && hop > 0) ? ' (+' + hop + ' hops)' : '';
                lines.push({ text: '\u2193 Unconfirmed descendant' + dHop + ' \u00b7 Click to trace', color: '#7ed4ab' });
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
    // Position tooltip above the brick
    var heightScale = brickHeightScale(_hb.zoom);
    var tipY = baseline - ((blip.stackY || 0) + (blip.brickH || blip.height)) * heightScale - 12;
    tipY = Math.max(10, Math.min(tipY, _hb.height - 80));
    drawTooltipBox(ctx, lines, canvasX, tipY, blipColor, {
        textColor: 'rgba(255, 255, 255, 0.94)'
    });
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
        if (totalTxs > 0) lines.push('~' + totalTxs.toLocaleString() + ' new txs in mempool');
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

// ── Cinematic block-reveal camera ─────────────────────────────
// Block-reveal SEQUENCER. Instead of building the whole post-block state at once
// and animating a camera over the finished picture, this DRIVES the timeline
// mutations on the animation clock so the flow fits the animation. Armed by
// setupBlockReveal (heartbeat-sse.js) on a genuine live block while following an
// overview. `_hb._reveal` holds the state; runBlockReveal runs it from drawFrame.
// Five beats:
//   form: the spike sits at the CURRENT head (no jump/whip-left). Camera zooms
//             ONTO the head (spike kept AT the head, no leftward jog) so you see the
//             fresh spike ("block found"). No harvest, no fade yet.
//   harvest: the confirmed top-fee bricks fly up into the spike; the leftover
//             mempool fades out in place (oldSeg._revealFade).
//   unfurl: the leftovers re-lay on the new flatline; the camera follows that
//             placement FRONT rightward WHILE zooming OUT to frame the whole timeline
//             (early = bricks falling up close; end = the whole mempool in view).
//   hold: hold on the whole timeline (~2s): "here's the size of the mempool".
//   return: zoom back IN to the head at the ORIGINAL entry zoom, back where you were.
// Works at any entry zoom (form/harvest keep the spike at the head; the unfurl zoom-out
// + return restore the entry framing). At fit-all the unfurl/return are near-no-ops
// (already framing the whole thing). Above REVEAL_MAX_ENTRY_ZOOM (sse.js) the reveal is
// skipped entirely (instant path), as is the case when the reveal toggle is off.
// While a reveal is active it OWNS virtualX + the camera (drawFrame suppresses the
// normal advance/flush/follow). Durations are top-level constants, tune freely. The
// unfurl is RATE-based (scales with the tx count) so the fill pace stays consistent.
var REVEAL_FORM_SECS = 2.5;     // zoom onto the head; the spike appears ("block found")
var REVEAL_HARVEST_SECS = 3.5;  // confirmed bricks fly into the spike; leftovers fade
var REVEAL_RELAY_RATE = 7000;   // bricks/sec laid down in the unfurl beat
var REVEAL_RELAY_MIN = 4.0;     // unfurl beat clamps (seconds)
var REVEAL_RELAY_MAX = 9.0;
var REVEAL_HOLD_SECS = 2.0;     // hold on the whole timeline ("here's the size")
var REVEAL_RETURN_SECS = 2.8;   // smooth unhurried exponential zoom back in to the live head
var REVEAL_BANNER2_DELAY = 1.5; // how far into the unfurl the "remaining" banner appears
                                // (keeps the "Block found" banner up a bit longer)
var REVEAL_ZOOM = 1.0;          // close-up working zoom (only zooms IN from further out)
var REVEAL_FIT_MARGIN = 0.82;   // fraction of width the whole timeline fills at unfurl end

// Ease-in-out (smoothstep): 0 at t=0, 1 at t=1, zero slope at both ends, a
// deliberate cinematic glide, vs an abrupt fast start.
function smoothstep(t) { t = t < 0 ? 0 : (t > 1 ? 1 : t); return t * t * (3 - 2 * t); }
// smootherstep (Ken Perlin's 6t^5-15t^4+10t^3): like smoothstep but with zero
// FIRST AND SECOND derivative at both ends, so the ease in/out is even gentler,
// used for the reveal's big camera moves (pan-out + zoom-back) so they glide
// rather than ramp.
function smootherstep(t) { t = t < 0 ? 0 : (t > 1 ? 1 : t); return t * t * t * (t * (t * 6 - 15) + 10); }
// easeOutBack: 0 -> 1 with an overshoot past 1 near the end, settling exactly to 1.
// Gives the spike its "BAM": shoots up, overshoots, snaps to rest.
function easeOutBack(t) {
    if (t <= 0) return 0;
    if (t >= 1) return 1;
    var c1 = 1.70158, c3 = c1 + 1, x = t - 1;
    return 1 + c3 * x * x * x + c1 * x * x;
}

// ── Block-spike strike ("BAM") ────────────────────────────────
// A live block's spike shoots up from the baseline with an overshoot, plus a
// radiating shockwave from the peak. Driven by seg._strikeStart (set on live
// blocks in pushHeartbeatBlocks) so it plays on both the cinematic reveal AND the
// instant path, and never on history/replay (which have no _strikeStart).
var SPIKE_STRIKE_SECS = 0.75;     // total strike duration (build + snap + settle)
var SPIKE_BAM_AT = 0.6;           // fraction of the strike spent on the slow build
                                  // before the snap; the shockwave/flash fire here
var SPIKE_SHOCKWAVE_SECS = 0.6;   // expanding ring lifetime (from the BAM moment)
var SPIKE_SHOCKWAVE_MAX_R = 130;  // ring max radius, screen px (zoom-independent)
// First-load fade: the whole timeline (grid + spikes + bricks) eases up from the
// background over this window instead of hard-cutting in. Paired with the brick
// drop-stagger, the structure fades in and the txs settle onto it.
var LOAD_FADE_SECS = 1.9; // smooth ease-in paired with the brick drop-in cascade

// Spike strike shape: a slow, accelerating BUILD to a low level for the first
// SPIKE_BAM_AT of the duration (you see the wave forming), then a snap up past full
// with overshoot (the "BAM"), settling to exactly 1. Continuous at the seam.
function spikeStrike(t) {
    if (t <= 0) return 0;
    if (t >= 1) return 1;
    var BUILD_TO = 0.32;
    if (t < SPIKE_BAM_AT) {
        var u = t / SPIKE_BAM_AT;
        return BUILD_TO * u * u; // ease-in build, slow then quickening
    }
    var v = (t - SPIKE_BAM_AT) / (1 - SPIKE_BAM_AT);
    return BUILD_TO + (1 - BUILD_TO) * easeOutBack(v); // snap + overshoot
}

// Two expanding, fading rings from the impact point, the shockwave. globalAlpha
// (save/restore) so it works with any strokeStyle color format.
function drawShockwave(ctx, cx, cy, t, color) {
    var eo = 1 - (1 - t) * (1 - t); // easeOut on the radius
    var r = SPIKE_SHOCKWAVE_MAX_R * eo;
    ctx.save();
    ctx.strokeStyle = color;
    ctx.globalAlpha = (1 - t) * 0.55;
    ctx.lineWidth = Math.max(1, 3 * (1 - t));
    ctx.beginPath();
    ctx.arc(cx, cy, r, 0, Math.PI * 2);
    ctx.stroke();
    ctx.globalAlpha = (1 - t) * 0.3;
    ctx.beginPath();
    ctx.arc(cx, cy, r * 0.62, 0, Math.PI * 2);
    ctx.stroke();
    ctx.restore();
}

// Kick off the harvest: the confirmed bricks (marked but left in place during the
// form beat) begin flying up into the spike from `now`. Kept in the sequencer (not
// pushHeartbeatBlocks) so the shatter is a distinct beat AFTER the spike appears.
function startRevealHarvest(r, now) {
    if (!r || !r.confirmed || r.harvested) return;
    r.harvested = true;
    if (r.oldSeg && r.confirmed.length > 0) r.oldSeg._hasAbsorbing = true;
    for (var i = 0; i < r.confirmed.length; i++) {
        var blp = r.confirmed[i];
        if (!blp || blp._removed || blp.fadeStart !== 0) continue;
        blp.fadeStart = now;
        if (r.oldSeg && r.oldSeg._colBlips && blp.gridX !== undefined) {
            var hCol = r.oldSeg._colBlips.get(blp.gridX);
            if (hCol) hCol._lod = null;
        }
        blp._confirmedHeight = r.height; // so a pinned/hovered tx shows "confirmed in block #N"
        blp.absorbTargetX = r.absorbX;
        blp.absorbOriginX = blp.x;
        blp.particles = [];
        for (var pi = 0; pi < r.maxParts; pi++) {
            blp.particles.push({
                offsetX: (Math.random() - 0.5) * 8,
                offsetY: Math.random() * (blp.height || 10) * 0.8,
                speed: 0.7 + Math.random() * 0.6,
                arcHeight: 20 + Math.random() * 60,
                delay: Math.random() * 0.3,
                size: 1.5 + Math.random() * 2.5
            });
        }
    }
}

// Detach the faded leftovers from the old segment (keep the shattering confirmed
// ones) and re-lay leftovers on the new flatline, staggered over `staggerSecs`.
// Compression of `r.oldSeg` is intentionally deferred until reveal completion
// (`return` end / `endBlockReveal`) so historical spikes never teleport onto the
// left half of the viewport mid-reveal while `unfurl` is playing.
function relayRevealLeftovers(_hb, r, staggerSecs) {
    if (r.laid) return;
    r.laid = true;
    if (r.leftovers) {
        r.leftovers = r.leftovers.filter(function(b) {
            return b && !b._removed && (!(_hb._removedTxids && b.txid && _hb._removedTxids.has(b.txid)));
        });
    }
    r._revealByTxid = null;
    if (r.oldSeg) {
        r.oldSeg.blips = r.oldSeg.blips.filter(function(b) { return b && !b._removed && b.fadeStart > 0; });
        r.oldSeg._revealFade = undefined;
    }
    if (r.leftovers && r.leftovers.length > 0 && window._hbPlaceCarried) {
        window._hbPlaceCarried(r.leftovers, staggerSecs);
    }
    // placeCarriedLeftovers sets _hb.virtualX = x_start + width SYNCHRONOUSLY (before
    // its RAF-chunked placement), so virtualX is already the final head here, that
    // synchronous commit is what makes this width read correct. Don't defer it there.
    r.width = Math.max(1, _hb.virtualX - (r.newSeg ? r.newSeg.x_start : 0));
}

function finalizeRevealCompression(_hb, r) {
    if (!r || !r.oldSeg || r.oldSeg._compressed) return;
    var spikeIdx = r.spikeSeg ? _hb.timeline.indexOf(r.spikeSeg) : (_hb.timeline.indexOf(r.oldSeg) + 1);
    compressSealedFlatline(_hb, r.oldSeg, spikeIdx, r.interBlock);
}

// End the reveal: make sure the harvest + leftover placement have actually
// happened (if we abort mid-beat), then clear it. Camera is left where it is, on
// a natural finish it's at the head; on a user takeover the user now owns it.
function endBlockReveal(_hb, restoreLiveCamera) {
    var r = _hb._reveal;
    if (!r) return;
    var now = Date.now() / 1000;
    // Fire a still-deferred strike so an aborted-mid-travel spike doesn't stay flat.
    if (r._deferStrike && r.spikeSeg && !r.spikeSeg._strikeStart) {
        r.spikeSeg._strikeStart = now;
        r.spikeSeg._strikePending = false;
    }
    startRevealHarvest(r, now);     // shatter confirmed if we hadn't yet
    relayRevealLeftovers(_hb, r, 0); // lay leftovers instantly if we hadn't yet
    if (r.newSeg) r.newSeg._revealLineEnd = undefined;
    finalizeRevealCompression(_hb, r);
    if (restoreLiveCamera && _hb.autoFollow && !_hb._pinnedTxid && r.entryZoom > 0 && _hb.width > 0) {
        _hb.zoom = r.entryZoom;
        _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
    }
    _hb._reveal = null;
    _hb._pixelGridPitch = crispPixelPitchForZoom(_hb.zoom, _hb.dpr);
    _hb._postRevealTrickleUntil = now + 2.5;
    maybeClearRemovedTxids(_hb);
}
window._hbEndReveal = function(restoreLiveCamera) { var s = getState(); if (s) endBlockReveal(s, !!restoreLiveCamera); };

// Exponential (geometric) zoom interpolation: constant perceptual zoom speed across
// wide ratios (e.g. 1.6x <-> 0.04x) without the slam/whip of linear zoom lerps.
function lerpZoomExp(fromZ, toZ, t) {
    var a = Math.max(0.001, fromZ);
    var b = Math.max(0.001, toZ);
    if (Math.abs(a - b) < 1e-6) return b;
    return a * Math.pow(b / a, t);
}

export function runBlockReveal(_hb, dt, now, w) {
    var r = _hb._reveal;
    // Abort the moment the user takes over. NOT gated on autoFollow, the reveal is
    // allowed to run when not head-following (play mode). Drag/pinch/pause are caught
    // here; a wheel-zoom doesn't flip any of these, so the wheel handler ends the
    // reveal explicitly (as do the control buttons).
    if (_hb.isDragging || _hb.paused || _hb._pinching) {
        endBlockReveal(_hb); // user took over — finalize + hand back
        return false;
    }
    var elapsed = now - r.start;
    // Frame the spike + shattering bricks at a crisp close-up working zoom (1.4x-2.2x)
    // whether the viewer started zoomed way out (0.05x) or zoomed way in (12x).
    var working = Math.min(_hb.maxZoom, Math.min(Math.max(r.entryZoom, 1.4), 2.2));
    if (r.fromZoom === undefined) { r.fromZoom = _hb.zoom; r.fromOffset = _hb.viewOffset; }
    // Offset that puts a virtual x at a given viewport fraction for zoom z.
    var liveFrac = _hb._liveHeadFrac || HEAD_POSITION_FRAC;
    var spikeFrac = Math.min(liveFrac, 0.62); // frame the spike near center-right so left absorption & right unfurl both shine
    function fracOff(vx, z, frac) { return vx - (w * frac) / z; }
    function headOff(vx, z) { return fracOff(vx, z, liveFrac); }

    if (r.phase === 'form') {
        // Keep the post-spike timeline cleanly hidden until unfurl eases it out.
        if (r.newSeg) r.newSeg._revealLineEnd = r.newSeg.x_start;
        // When already near the spike, give just enough time for the 0.75s strike + BAM
        // (0.9s) before immediately sucking confirmed bricks in; when traveling from far
        // zoom, glide smoothly onto the spike over 1.8s then fire the strike.
        var formSecs = r._deferStrike ? 1.8 : 0.9;
        // "Block #X found" banner, timed to fade out as the harvest ends (the unfurl
        // then swaps in the remaining-count banner). Set once, on the first frame.
        if (!r._bannerBlockSet) {
            r._bannerBlockSet = true;
            var feeBtc = (r.blockFees || 0) / 100000000;
            _hb._announcement = {
                title: 'Block #' + r.height.toLocaleString() + ' found',
                subtitle: (r.blockTxCount || 0).toLocaleString() + ' txs confirmed'
                    + (feeBtc > 0 ? ' \u00b7 ' + feeBtc.toFixed(4) + ' BTC fees' : ''),
                color: r.blockColor || COLORS.healthy,
                start: now,
                // Linger into the unfurl (by REVEAL_BANNER2_DELAY) so it fades out
                // right as the "remaining" banner appears: no gap, no rush.
                end: now + formSecs + REVEAL_HARVEST_SECS + REVEAL_BANNER2_DELAY
            };
        }
        // Exponential zoom + smooth glide onto the spike with zero camera swoop.
        var tf = smoothstep(elapsed / formSecs);
        _hb.zoom = lerpZoomExp(r.fromZoom, working, tf);
        var startFocusVX = r.fromOffset + (w * spikeFrac) / Math.max(0.001, r.fromZoom);
        var focusVX = startFocusVX + (r.spikeVX - startFocusVX) * tf;
        _hb.viewOffset = fracOff(focusVX, _hb.zoom, spikeFrac);
        if (elapsed >= formSecs) {
            // Camera has arrived at the spike. If the strike was deferred (we had to
            // travel here), fire it NOW so the spike pops on arrival, then harvest.
            if (r._deferStrike && r.spikeSeg && !r.spikeSeg._strikeStart) {
                r.spikeSeg._strikeStart = now;
                r.spikeSeg._strikePending = false;
            }
            startRevealHarvest(r, now); // the shatter begins as the harvest beat opens
            r.phase = 'harvest'; r.start = now; r.fromZoom = undefined;
        }
    } else if (r.phase === 'harvest') {
        if (r.newSeg) r.newSeg._revealLineEnd = r.newSeg.x_start;
        // Hold cleanly on the spike while confirmed bricks fly into it and the
        // leftover mempool fades out in place. If the block had 0 confirmed bricks
        // in our mempool (e.g. coinbase-only block), keep the beat crisp instead
        // of holding 2 full seconds over an empty fade.
        var harvestDur = (r.confirmed && r.confirmed.length > 0) ? REVEAL_HARVEST_SECS : 0.65;
        var th = smoothstep(elapsed / harvestDur);
        _hb.zoom = working;
        _hb.viewOffset = fracOff(r.spikeVX, working, spikeFrac);
        if (r.oldSeg) r.oldSeg._revealFade = 1 - th;
        if (elapsed >= harvestDur) {
            // Open the unfurl: re-lay the leftovers (staggered over a rate-based
            // duration) and compute the fit-zoom that frames the whole timeline.
            // If leftovers is empty, skip 'unfurl' cleanly and glide back to live head.
            var hasLeftovers = r.leftovers && r.leftovers.length > 0;
            var unfurlSecs = hasLeftovers
                ? Math.max(REVEAL_RELAY_MIN, Math.min(REVEAL_RELAY_MAX, r.leftovers.length / REVEAL_RELAY_RATE))
                : 0;
            relayRevealLeftovers(_hb, r, unfurlSecs); // lays leftovers, sets r.width, virtualX = head (oldSeg compression deferred to reveal end)
            if (!r.leftovers || r.leftovers.length === 0) {
                r.fitZoom = working;
                r.phase = 'return';
                r.start = now;
                r.fromZoom = undefined;
            } else {
                r.unfurlSecs = unfurlSecs;
                var span = Math.max(1, (r.newSeg.x_start + r.width) - r.spikeVX);
                r.fitZoom = Math.max(_hb.minZoom, Math.min(working, (w * REVEAL_FIT_MARGIN) / span));
                r.phase = 'unfurl'; r.start = now; r.fromZoom = undefined;
            }
        }
    } else if (r.phase === 'unfurl') {
        // Hold virtualX flush against the carried backlog while flushTxBatch() is
        // suppressed so unfurl/hold never carve an empty flatline gap ahead of live arrivals.
        // Follow the falling-brick FRONT rightward while exponentially zooming OUT
        // at constant perceptual speed to frame the spike + entire carried mempool.
        var tu = elapsed / r.unfurlSecs; if (tu > 1) tu = 1;
        var su = smootherstep(tu);
        // Ease the glowing flatline ribbon smoothly rightward from the spike just
        // ahead of the raining brick wave instead of popping it in on frame 0.
        if (r.newSeg) {
            var lineT = smootherstep(Math.min(1, tu * 1.06));
            r.newSeg._revealLineEnd = r.newSeg.x_start + (_hb.virtualX - r.newSeg.x_start) * lineT;
        }
        _hb.zoom = lerpZoomExp(working, r.fitZoom, su);
        var targetEndVX = _hb.virtualX;
        var frontVX = r.spikeVX + (targetEndVX - r.spikeVX) * su;
        var unfurlFrac = spikeFrac + (0.88 - spikeFrac) * su;
        _hb.viewOffset = fracOff(frontVX, _hb.zoom, unfurlFrac);
        // A bit into the unfurl, cross-fade to the remaining-count banner (same
        // style): the full live mempool remaining after the harvest (not just
        // r.leftovers, which on back-to-back blocks only holds the inter-block
        // gap's bricks while the bulk of the mempool already lives on r.newSeg).
        // Persists through the rest of the unfurl + hold, fades on return.
        if (!r._bannerRemainSet && elapsed >= REVEAL_BANNER2_DELAY) {
            r._bannerRemainSet = true;
            var confirmedBlockN = r.blockTxCount || (r.confirmed ? r.confirmed.length : 0);
            var clearedLocalN = (r.confirmed ? r.confirmed.length : 0) + (r.postClearedCount || 0);
            var remainN = countRemainingMempool(_hb, r.oldSeg, r.laid ? null : r.leftovers);
            if (remainN === 0 && r.leftovers && r.leftovers.length > 0 && typeof window._hbPlaceCarried !== 'function') {
                remainN = r.leftovers.length;
            }
            _hb._announcement = {
                title: confirmedBlockN.toLocaleString() + ' confirmed \u00b7 ' + remainN.toLocaleString() + ' remaining',
                subtitle: clearedLocalN > 0
                    ? clearedLocalN.toLocaleString() + ' cleared from my mempool'
                    : 'transactions remaining in my mempool',
                color: r.blockColor || COLORS.healthy,
                start: now,
                end: now + (r.unfurlSecs - elapsed) + REVEAL_HOLD_SECS + REVEAL_RETURN_SECS
            };
        }
        if (elapsed >= r.unfurlSecs) {
            if (r.newSeg) r.newSeg._revealLineEnd = undefined;
            r.phase = 'hold'; r.start = now; r.fromZoom = undefined;
        }
    } else if (r.phase === 'hold') {
        if (r.newSeg) r.newSeg._revealLineEnd = undefined;
        // Hold on the whole timeline: "here's the size of the mempool" without
        // drifting virtualX into empty space while flushTxBatch() is paused.
        _hb.zoom = r.fitZoom;
        _hb.viewOffset = fracOff(_hb.virtualX, r.fitZoom, 0.88);
        if (elapsed >= REVEAL_HOLD_SECS) { r.phase = 'return'; r.start = now; r.fromZoom = undefined; }
    } else { // return
        if (r.newSeg) r.newSeg._revealLineEnd = undefined;
        // virtualX advances smoothly via computeLiveAdvanceRate() in drawFrame
        // during `return` so queued post-block arrivals open fresh columns
        // continuously instead of piling into a single skyscraper at _carryEndX + 5.
        // Exponentially zoom back IN to the live tip at the ORIGINAL entry zoom.
        var tr = smootherstep(elapsed / REVEAL_RETURN_SECS);
        _hb.zoom = lerpZoomExp(r.fitZoom, r.entryZoom, tr);
        var retFrac = 0.88 + (liveFrac - 0.88) * tr;
        _hb.viewOffset = fracOff(_hb.virtualX, _hb.zoom, retFrac);
        if (elapsed >= REVEAL_RETURN_SECS) {
            // Now that the camera is back at entryZoom on the right-hand live head
            // (with oldSeg off-screen to the left), compress oldSeg silently so zero
            // pixels jump on screen while past live blocks keep progressive spacing.
            finalizeRevealCompression(_hb, r);
            _hb.zoom = r.entryZoom;
            _hb.viewOffset = headOff(_hb.virtualX, r.entryZoom);
            _hb._reveal = null;
            _hb._pixelGridPitch = crispPixelPitchForZoom(_hb.zoom, _hb.dpr);
            _hb._postRevealTrickleUntil = now + 2.5;
            maybeClearRemovedTxids(_hb);
            return false; // back at the head, entry zoom — normal follow resumes
        }
    }
    return true;
}

// ── First-load intro ──────────────────────────────────────────
// On first load, after placeHistoryTxs lays the whole mempool at fit-all, this
// gives a "load reveal": hold on the whole mempool a beat (bricks streaming in),
// then slow-zoom to a resting zoom on the head: a better first impression than a
// static fit-all view. Camera-only (live tx flow keeps running, unlike the block
// reveal). Armed by placeHistoryTxs (heartbeat-sse.js), runs from drawFrame, aborts
// on any user takeover (autoFollow drops / drag / pinch / control press).
var INTRO_HOLD_SECS = 3.2;    // let the raining brick cascade finish settling before zooming in
var INTRO_ZOOM_SECS = 3.2;    // smooth exponential zoom to the head across wide fit ratios
var INTRO_TARGET_ZOOM = 1.6;  // first-load resting zoom (5 * 1.6 = 8px exact column pitch)
function runIntro(_hb, dt, now, w) {
    var it = _hb._intro;
    if (!_hb.autoFollow || _hb.isDragging || _hb.paused || _hb._pinching) {
        _hb._intro = null;
        return false; // user took over
    }
    var elapsed = now - it.start;
    if (it.phase === 'hold') {
        // Keep the whole mempool framed while bricks stream in; wait until both
        // INTRO_HOLD_SECS has elapsed, any chunked snapshot placement has
        // finished, and the right-edge raining cascade has settled on mobile.
        _hb.viewOffset = _hb.virtualX - (w * HEAD_POSITION_FRAC) / _hb.zoom;
        var minZoomStart = _hb._introMinZoomStart || 0;
        if (elapsed >= INTRO_HOLD_SECS && !_hb._pendingSnapshot && now >= minZoomStart) {
            it.phase = 'zoom';
            it.start = now;
            it.fromZoom = _hb.zoom;
        }
    } else { // zoom
        // Use exponential zoom interpolation (`lerpZoomExp`) + `smootherstep` so
        // wide mobile/desktop ratios (e.g. 0.04x -> 1.6x = 40x) glide smoothly
        // at constant perceptual speed instead of slamming/whipping into the tip.
        var t = smootherstep(elapsed / INTRO_ZOOM_SECS);
        _hb.zoom = lerpZoomExp(it.fromZoom, INTRO_TARGET_ZOOM, t);
        _hb.viewOffset = _hb.virtualX - (w * HEAD_POSITION_FRAC) / _hb.zoom;
        if (elapsed >= INTRO_ZOOM_SECS) {
            _hb.zoom = INTRO_TARGET_ZOOM;
            _hb.viewOffset = _hb.virtualX - (w * HEAD_POSITION_FRAC) / INTRO_TARGET_ZOOM;
            _hb._intro = null;
            _hb._pixelGridPitch = crispPixelPitchForZoom(_hb.zoom, _hb.dpr);
            return false; // at the head, resting zoom — normal follow resumes
        }
    }
    return true;
}

// ── Main draw loop ─────────────────────────────────────────
// Seconds without a frame that count as a "stall": the rAF loop was throttled or
// paused (window occluded, on another monitor, or the machine slept) while SSE kept
// flowing. Set well above any legitimate frame hitch, the dt clamp below already
// absorbs sub-second hitches, and nothing on an active tab stalls the loop for
// seconds: so this only fires on a genuine background/sleep gap.
var GAP_RECOVERY_SECS = 5;

// Adaptive live flatline advance rate (virtual px/sec).
// Returns 0 while in history mode, during a block reveal, or while SSE is
// disconnected/syncing so server restarts or network drops never carve empty
// voids. Calibrated to snapshot density (~65 px/col): glides smoothly from
// 1.0 px/s (quiet tip, avoiding gaps on 1-2s gossip lulls) to 2.4 px/s at
// ~65px (~5-6 tx/s), then accelerates smoothly up to 10.0 px/s (2.0x) on bursts.
export function computeLiveAdvanceRate(_hb, liveSeg) {
    if (!_hb || !liveSeg || liveSeg.type !== 'flatline' || liveSeg.x_end !== null) return 0;
    if (_hb._viewMode === 'history' || (_hb._reveal && _hb._reveal.phase !== 'return')) return 0;
    if (_hb._v2ConnState === 'disconnected' || _hb._v2ConnState === 'syncing') return 0;
    if (_hb._lastSseEventTs > 0 && ((Date.now() / 1000) - _hb._lastSseEventTs) > 90) return 0;
    var tipGx = Math.floor(_hb.virtualX / 5) * 5;
    var minTipGx = Math.ceil(liveSeg.x_start / 5) * 5;
    // Exclude pre-seam snapshot/carry columns so a freshly hydrated or post-block
    // live head doesn't inherit dense historical heights and lurch ahead on second 1.
    if (typeof liveSeg._carryEndX === 'number') {
        minTipGx = Math.max(minTipGx, Math.ceil(liveSeg._carryEndX / 5) * 5 + 5);
    }
    if (typeof liveSeg._snapshotTailX === 'number') {
        minTipGx = Math.max(minTipGx, Math.ceil(liveSeg._snapshotTailX / 5) * 5 + 5);
    }
    var tipSum = 0;
    var tipCols = 0;
    if (liveSeg._colHeights) {
        for (var tc = 0; tc < 5; tc++) {
            var cx = tipGx - tc * 5;
            if (cx < minTipGx) break;
            tipSum += (liveSeg._colHeights[cx] || 0);
            tipCols++;
        }
    }
    var avgTipH = tipCols > 0 ? (tipSum / tipCols) : 0;
    var qSize = (_hb._txBatchQueue && typeof _hb._txBatchQueue.size === 'number') ? _hb._txBatchQueue.size : 0;
    var fillRatio = Math.min(1, Math.max(avgTipH / 65, qSize > 0 ? Math.min(1, qSize / 16) : 0));
    // Above the 65px snapshot-parity target (or >16 queued txs), smoothly ramp
    // up to 2.0x (10.0 px/s) for normal bursts; if a heavy live flood (>80 queued
    // txs, e.g. 50-100+ tx/s) outruns 2.0x, smoothly accelerate forward momentum
    // up to 7.0x (35.0 px/s) so the live head keeps pace without discrete jumps.
    var tipOver = avgTipH > 65 ? Math.min(1.0, (avgTipH - 65) / 75) : 0;
    var tipBoost = 1.52 * (0.40 * tipOver + 0.60 * tipOver * tipOver);
    var isRevealOrTrickle = !!_hb._reveal || ((_hb._postRevealTrickleUntil || 0) > (Date.now() / 1000));
    var queueBoost = 0;
    if (qSize > 16) {
        if (qSize <= 80 || isRevealOrTrickle) {
            queueBoost = 1.52 * Math.min(1.0, (qSize - 16) / 64);
        } else {
            queueBoost = 1.52 + 5.0 * Math.min(1.0, (qSize - 80) / 320);
        }
    }
    var burstBoost = Math.max(tipBoost, queueBoost);
    return FLATLINE_PX_PER_SEC * (0.20 + 0.28 * fillRatio + burstBoost);
}

export function drawFrame(frameTime) {
    var _hb = getState();
    if (!_hb) return;

    var now = Date.now() / 1000;

    // Gap-aware recovery: if the loop was stalled for GAP_RECOVERY_SECS+ while the
    // tab stayed "visible" (no visibilitychange fired), virtualX froze while SSE kept
    // delivering: recover the same way a tab return does instead of grinding the
    // backlog into one column (tall stacks + clustered spikes). The hidden-tab case
    // is owned by visibilitychange (it sets _hiddenSince); exclude it here via
    // !_hb._hiddenSince so the two paths never double-fire.
    var realDt = _hb.lastFrameTime > 0 ? (now - _hb.lastFrameTime) : 0;
    if (realDt > GAP_RECOVERY_SECS && !document.hidden && !_hb._hiddenSince && window._hbRecoverTimeline) {
        window._hbRecoverTimeline(realDt);
        _hb = getState();
        if (!_hb) return;         // a long-gap reset can tear down + rebuild state
        now = Date.now() / 1000;  // recovery reset lastFrameTime to ~now
    }

    var ctx = /** @type {CanvasRenderingContext2D} */ (_hb.ctx);
    var w = _hb.width;
    var h = _hb.height;
    var baseline = (h < 350 ? h * 0.78 : h * 0.55) + (_hb.viewOffsetY || 0);

    // Compute time delta (small after a recovery, since it reset lastFrameTime)
    var rawFrameDt = _hb.lastFrameTime > 0 ? (now - _hb.lastFrameTime) : 0;
    var dt = rawFrameDt > 0.5 ? 0.5 : rawFrameDt; // clamp animations/easing to avoid huge jumps on tab switch
    _hb.lastFrameTime = now;
    _hb._lastRawFrameDt = rawFrameDt;

    var isHistory = _hb._viewMode === 'history';

    // Safety net: replay any block that arrived while the tab was hidden but
    // wasn't drained by visibilitychange (would otherwise strand, canvas stuck
    // on the old block while the header shows the new one). RAF only runs at full
    // rate when visible, so this catches up within a frame of the tab showing.
    // Cheap guard: the queue is empty in normal operation.
    if (!isHistory && _hb._blockQueue && _hb._blockQueue.length > 0 && !document.hidden && window._hbDrainBlockQueue) {
        window._hbDrainBlockQueue();
    }

    // ── Advance live flatline ──────────────────────────────
    var liveSeg = (!isHistory && _hb.timeline.length > 0) ? _hb.timeline[_hb.timeline.length - 1] : null;
    var targetLiveRatePx = computeLiveAdvanceRate(_hb, liveSeg);
    var liveRatePx;
    if (targetLiveRatePx <= 0) {
        _hb._smoothedLiveRate = 0;
        liveRatePx = 0;
    } else if (!_hb._smoothedLiveRate || _hb._smoothedLiveRate <= 0) {
        _hb._smoothedLiveRate = targetLiveRatePx;
        liveRatePx = targetLiveRatePx;
    } else {
        // Exponentially smooth advance speed (~0.4s time constant) so transitions
        // between quiet, normal, and fast bursts glide without sudden lurches.
        _hb._smoothedLiveRate += (targetLiveRatePx - _hb._smoothedLiveRate) * Math.min(1, dt * 2.5);
        liveRatePx = _hb._smoothedLiveRate;
    }
    if (liveRatePx > 0) {
        // When a visible tab is browser-throttled to ~0.5-2Hz (occluded/screen-off
        // window, rawFrameDt in 0.5..5s) while SSE keeps delivering txs, honour the
        // throttled elapsed time proportionally to queued arrivals so bricks keep
        // normal column spacing instead of stacking onto half a column.
        var advanceDt = dt;
        if (rawFrameDt > 0.5 && rawFrameDt <= GAP_RECOVERY_SECS) {
            var queuedNow = (_hb._txBatchQueue ? _hb._txBatchQueue.size : 0)
                + (_hb._pendingAdds ? _hb._pendingAdds.size : 0);
            if (queuedNow > 0) {
                advanceDt = Math.min(rawFrameDt, Math.max(dt, Math.ceil(queuedNow / 10)));
            }
        }
        _hb.virtualX += advanceDt * liveRatePx;
    }

    // Lay down queued mempool-tx bricks once per frame (RAF-driven), spreading
    // the work across frames instead of a 200ms off-RAF burst that hitched the
    // scroll. Placed after the virtualX advance so bricks land at the live head.
    // Suppressed in history mode and during the form/harvest/unfurl/hold beats of a
    // reveal; allowed during `return` so queued arrivals trickle smoothly onto the tip.
    if (!isHistory && (!_hb._reveal || _hb._reveal.phase === 'return')) flushTxBatch();

    // Block-reveal sequencer takes precedence when armed, it drives virtualX,
    // the leftover placement, zoom AND viewOffset (spike -> relay). It returns
    // false when it finishes or the user takes over, falling through to normal
    // handling in the same frame. In history mode, camera stays static under user control.
    if (isHistory) {
        // User owns panning/zooming in history mode; no auto-follow or play drift.
    } else if (_hb._reveal && runBlockReveal(_hb, dt, now, w)) {
        // Sequencer owns the camera this frame.
    } else if (_hb._intro && runIntro(_hb, dt, now, w)) {
        // First-load intro owns the camera this frame.
    } else if (_hb.autoFollow && !_hb.isDragging) {
        var activeHeadFrac = _hb._liveHeadFrac || HEAD_POSITION_FRAC;
        var targetOffset = _hb.virtualX - (w * activeHeadFrac) / _hb.zoom;
        var offDiff = targetOffset - _hb.viewOffset;
        // Ease the head-follow so a post-block fast-forward (or a frame-hitch
        // catch-up) slides into place instead of lurching. Snap only for very
        // large repositions (long tab-hide, initial load), where a slide would
        // be a disorienting blur. Frame-rate independent (dt-scaled).
        if (Math.abs(offDiff) > 1500) {
            _hb.viewOffset = targetOffset;
        } else {
            _hb.viewOffset += offDiff * Math.min(1, dt * 8);
        }
    } else if (!_hb.paused && !_hb.isDragging && !_hb._pinching && liveRatePx > 0) {
        // Play mode: scroll at the same rate as the live head (don't jump to head)
        _hb.viewOffset += dt * liveRatePx;
    }

    // ── Compute current color from live state ──────────────
    var elapsed = _hb.lastBlockTime > 0 ? Math.max(0, now - _hb.lastBlockTime) : 0;
    var targetColor = computeColor(elapsed, _hb.nextBlockFee, _hb.mempoolMB);
    var displayedColor = _hb.colorLerp < 1
        ? lerpColor(_hb.prevColor, _hb.targetColor, _hb.colorLerp)
        : _hb.currentColor;
    // Start any new blend from the exact color currently displayed and advance by
    // elapsed time (~0.85s) so low frame rates (<25 fps) never snap back.
    if (targetColor !== _hb.targetColor) {
        _hb.prevColor = displayedColor;
        _hb.currentColor = displayedColor;
        _hb.targetColor = targetColor;
        _hb.colorLerp = 0;
    } else if (_hb.colorLerp < 1) {
        var stepT = (dt > 0 ? dt : (1 / 60)) / 0.85;
        _hb.colorLerp = Math.min(_hb.colorLerp + stepT, 1);
        if (_hb.colorLerp >= 1) {
            _hb.currentColor = targetColor;
            _hb.prevColor = targetColor;
        }
    }
    var liveColor = _hb.colorLerp < 1
        ? lerpColor(_hb.prevColor, _hb.targetColor, _hb.colorLerp)
        : _hb.currentColor;

    // First-load fade-in: _loadFadeStart is set at canvas init (and re-armed after a
    // big gap-recovery), so the veil covers the spikes + bricks as they stream in and
    // eases the whole timeline up from the bg over LOAD_FADE_SECS.
    var loadFade = 1;
    if (!isHistory && _hb._loadFadeStart) {
        var lfe = now - _hb._loadFadeStart;
        if (lfe < LOAD_FADE_SECS) loadFade = smootherstep(lfe / LOAD_FADE_SECS);
    }

    // ── Clear and draw background ──────────────────────────
    ctx.fillStyle = BG_COLOR;
    ctx.fillRect(0, 0, w, h);
    drawGrid(ctx, w, h);

    // ── Visible virtual x range (zoom-aware) ────────────────
    var viewLeft = _hb.viewOffset;
    var viewRight = _hb.viewOffset + w / _hb.zoom;

    // ── Bidirectional lazy-loading of historical blocks ─────
    if (window._hbMaybeFetchMoreBlocks) {
        window._hbMaybeFetchMoreBlocks(_hb, viewLeft, viewRight);
    }

    // ── Draw timeline segments ─────────────────────────────
    // No vertical tremor on long waits: the flatline color shift (via
    // computeColor on elapsed) + the "last block" timer already convey the
    // wait, and a heaving baseline added motion without information.
    var spikeScreenW = 51 * POINT_WIDTH * _hb.zoom;
    var lowDetailBlock = spikeScreenW < 20;
    var skipGlow = _hb.zoom < 0.25;

    // Binary-search first segment whose end >= viewLeft (O(log N) over thousands of loaded blocks)
    var tl = _hb.timeline;
    var bLo = 0, bHi = tl.length;
    while (bLo < bHi) {
        var bMid = (bLo + bHi) >> 1;
        var bSeg = tl[bMid];
        var bEnd = (bSeg.type === 'block' || bSeg.type === 'pending_block')
            ? bSeg.x_end
            : (bSeg.x_end !== null ? bSeg.x_end : _hb.virtualX);
        if (bEnd < viewLeft) bLo = bMid + 1;
        else bHi = bMid;
    }

    var lastBlockLabelRight = -Infinity;
    var showBlockLabels = !lowDetailBlock && spikeScreenW >= 34;

    for (var si = bLo; si < tl.length; si++) {
        var seg = tl[si];
        var segStart = seg.x_start;
        var segEnd = (seg.type === 'block' || seg.type === 'pending_block')
            ? seg.x_end
            : (seg.x_end !== null ? seg.x_end : _hb.virtualX);

        if (segEnd < viewLeft) continue;   // before viewport
        if (segStart > viewRight) break;   // past viewport — all further segments are too

        if (seg.type === 'block') {
            drawBlockSegment(ctx, seg, viewLeft, baseline, liveColor, now, lowDetailBlock, skipGlow);
            // Subtle block-height timeline tick underneath each spike when zoom gives clean spacing
            // (skipped on _historyTarget since it already draws its orange #height tag above the peak)
            if (showBlockLabels && seg.height != null && !seg._historyTarget) {
                var lmMapLbl = (typeof window !== 'undefined' && window._hbLandmarks) ? window._hbLandmarks : null;
                var isLmLbl = !!(lmMapLbl && lmMapLbl[String(seg.height)]);
                var lblMidX = virtualToCanvas((seg.x_start + seg.x_end) * 0.5);
                var lblText = (isLmLbl ? '\u2605 #' : '#') + seg.height.toLocaleString();
                var lblW = lblText.length * 6.2 + 10;
                if (lblMidX - lblW * 0.5 > lastBlockLabelRight + 8) {
                    var deepestY = seg._maxY != null ? seg._maxY : 24;
                    var lblY = Math.min(h - 10, baseline + Math.max(26, deepestY + 14));
                    var isHovLbl = _hb.hoveredBlock === seg || seg._historyTarget;
                    ctx.save();
                    ctx.font = ((isHovLbl || isLmLbl) ? 'bold 10px monospace' : '10px monospace');
                    ctx.textAlign = 'center';
                    ctx.textBaseline = 'alphabetic';
                    ctx.fillStyle = isHovLbl
                        ? (seg._historyTarget ? '#f7931a' : (seg.color || '#ffffff'))
                        : (isLmLbl ? 'rgba(247, 147, 26, 0.78)' : 'rgba(255, 255, 255, 0.28)');
                    ctx.fillText(lblText, lblMidX, lblY);
                    ctx.restore();
                    lastBlockLabelRight = lblMidX + lblW * 0.5;
                }
            }
        } else if (seg.type === 'pending_block') {
            drawPendingBlockSegment(ctx, seg, baseline, now);
        } else {
            var isOpenFlat = (seg.x_end === null);
            var flatWaitSec;
            var flatColor;
            if (isOpenFlat) {
                var feeBoost = (_hb.nextBlockFee || 0) >= 30
                    ? Math.min(600, ((_hb.nextBlockFee - 30) / 120) * 600) : 0;
                flatWaitSec = elapsed + feeBoost;
                flatColor = liveColor;
            } else {
                var segInter = resolveInterBlockSeconds(seg);
                if (segInter === null && si + 1 < tl.length && tl[si + 1].type === 'block') {
                    segInter = resolveInterBlockSeconds(tl[si + 1]);
                }
                flatWaitSec = segInter === null ? null : Math.max(0, segInter);
                flatColor = seg.color || (segInter === null ? UNKNOWN_INTERVAL_COLOR : waitColor(flatWaitSec));
            }
            var drawSegEnd = (typeof seg._revealLineEnd === 'number')
                ? Math.min(segEnd, seg._revealLineEnd)
                : segEnd;
            drawFlatlineSegment(ctx, seg, drawSegEnd, viewLeft, viewRight, baseline, flatColor, isOpenFlat, now, flatWaitSec, skipGlow);
        }
    }

    // ── Draw pinned mempool lineage overlay (parents / children / arcs) ──
    // Drawn BEFORE hover tooltips so tooltips always remain legible on top of
    // arcs, rings, and role pills.
    if (!isHistory && _hb._pinnedLineage && _hb._pinnedTxid && _hb._pinnedLineage.pinned === _hb._pinnedTxid && _hb.timeline) {
        drawPinnedLineageOverlay(ctx, _hb, w, h, baseline, now);
    }

    // ── Draw tooltip if hovering ───────────────────────────
    // Hover preview takes priority on desktop even while another tx is pinned in
    // the HTML panel. On touch devices, suppress hoveredBlip whenever the live
    // Pinned TX Drawer is open so tapping a brick never leaves a duplicate canvas
    // tooltip floating behind the drawer.
    var suppressTouchBlipTip = _hb._isTouch && _hb._pinnedTxid && typeof window.__hbSelectTx === 'function';
    ctx.globalAlpha = 1;
    if (_hb.hoveredBlock) {
        var hSeg = _hb.hoveredBlock;
        var midX = virtualToCanvas((hSeg.x_start + hSeg.x_end) / 2);
        drawTooltip(ctx, hSeg, midX, baseline - 30, baseline);
    } else if (_hb.hoveredPendingBlock) {
        var hpSeg = _hb.hoveredPendingBlock;
        var hpMidX = virtualToCanvas((hpSeg.x_start + hpSeg.x_end) / 2);
        drawPendingBlockTooltip(ctx, hpSeg, hpMidX, baseline - 30);
    } else if (_hb.hoveredBlip && !_hb.hoveredBlip._removed && !suppressTouchBlipTip) {
        drawBlipTooltip(ctx, _hb.hoveredBlip, _hb.hoverCanvasX, baseline);
    } else if (!isHistory && _hb._pinnedBlip && !_hb._pinnedBlip._removed && _hb._pinnedBlip.x !== undefined && typeof window.__hbSelectTx !== 'function') {
        var pbx = virtualToCanvas(_hb._pinnedBlip.x);
        drawBlipTooltip(ctx, _hb._pinnedBlip, pbx, baseline);
    } else if (_hb.hoveredFlatline) {
        drawFlatlineTooltip(ctx, _hb.hoveredFlatline, _hb.hoverCanvasX || w / 2, baseline);
    }

    // Zoom indicator is now in HTML control bar

    // Jump to Live is now in the control bar

    // ── Draw search highlight reticle (locked onto the actual brick) ──
    if (!isHistory && _hb._searchHighlight) {
        var sh = _hb._searchHighlight;
        var shElapsed = now - sh.start;
        if (shElapsed > sh.duration) {
            _hb._searchHighlight = null;
        } else {
            // Resolve the live brick reference so coordinates stay exact even if columns restack
            var targetBlip = (sh.txid && _hb._pinnedBlip && _hb._pinnedBlip.txid === sh.txid && !_hb._pinnedBlip._removed)
                ? _hb._pinnedBlip
                : (sh.blip && !sh.blip._removed ? sh.blip : null);
            var shVirtX = targetBlip ? (targetBlip.x !== undefined ? targetBlip.x : sh.x) : sh.x;
            var shCX = (shVirtX - _hb.viewOffset) * _hb.zoom;
            var shHeightScale = brickHeightScale(_hb.zoom);
            var shBW = targetBlip ? Math.max(4, (targetBlip.brickW || 4) * _hb.zoom) : Math.max(6, 4 * _hb.zoom);
            var shBH = targetBlip ? Math.max(4, (targetBlip.brickH || targetBlip.height || 6) * shHeightScale) : 8;
            var shSY = targetBlip ? (targetBlip.stackY || 0) * shHeightScale : 0;
            var shLeft = shCX - shBW * 0.5;
            var shTop = baseline - shSY - shBH;

            // Smooth lock-in over first 0.45s, then gentle breathe & clean fade-out
            var lockT = Math.min(1, shElapsed / 0.45);
            var lockEase = 1 - Math.pow(1 - lockT, 3);
            var fadeOut = shElapsed > (sh.duration - 1.2)
                ? Math.max(0, (sh.duration - shElapsed) / 1.2)
                : 1.0;
            var breathe = 0.5 + 0.5 * Math.sin(shElapsed * 5.0);
            var pad = (22 * (1 - lockEase)) + 5 + breathe * 1.8;

            var bx1 = shLeft - pad;
            var by1 = shTop - pad;
            var bx2 = shLeft + shBW + pad;
            var by2 = shTop + shBH + pad;
            var cornerLen = Math.max(6, Math.min(13, Math.min(bx2 - bx1, by2 - by1) * 0.32));

            ctx.save();
            // 1. Subtle vertical beacon column from baseline up above the target brick
            var beaconTop = Math.max(12, shTop - 36);
            var beaconGrad = ctx.createLinearGradient(0, beaconTop, 0, baseline);
            beaconGrad.addColorStop(0, 'rgba(52, 179, 122, 0)');
            beaconGrad.addColorStop(0.55, 'rgba(52, 179, 122, ' + (0.14 * fadeOut).toFixed(3) + ')');
            beaconGrad.addColorStop(1, 'rgba(52, 179, 122, ' + (0.04 * fadeOut).toFixed(3) + ')');
            ctx.fillStyle = beaconGrad;
            ctx.fillRect(shLeft - 2, beaconTop, shBW + 4, Math.max(0, baseline - beaconTop));

            // 2. Crisp 4-corner viewfinder brackets around the brick
            ctx.strokeStyle = 'rgba(52, 179, 122, ' + (0.95 * fadeOut).toFixed(3) + ')';
            ctx.lineWidth = 2;
            ctx.lineCap = 'round';
            ctx.shadowColor = '#34b37a';
            ctx.shadowBlur = 10 * fadeOut;
            ctx.beginPath();
            // Top-left
            ctx.moveTo(bx1, by1 + cornerLen); ctx.lineTo(bx1, by1); ctx.lineTo(bx1 + cornerLen, by1);
            // Top-right
            ctx.moveTo(bx2 - cornerLen, by1); ctx.lineTo(bx2, by1); ctx.lineTo(bx2, by1 + cornerLen);
            // Bottom-left
            ctx.moveTo(bx1, by2 - cornerLen); ctx.lineTo(bx1, by2); ctx.lineTo(bx1 + cornerLen, by2);
            // Bottom-right
            ctx.moveTo(bx2 - cornerLen, by2); ctx.lineTo(bx2, by2); ctx.lineTo(bx2, by2 - cornerLen);
            ctx.stroke();

            // 3. Gently bobbing downward chevron directly above the brick
            var chevY = by1 - 8 - breathe * 3.5;
            if (chevY > 10) {
                ctx.fillStyle = 'rgba(52, 179, 122, ' + (0.95 * fadeOut).toFixed(3) + ')';
                ctx.beginPath();
                ctx.moveTo(shCX, chevY + 5);
                ctx.lineTo(shCX - 5, chevY - 2);
                ctx.lineTo(shCX + 5, chevY - 2);
                ctx.closePath();
                ctx.fill();
            }
            ctx.restore();
        }
    }

    // ── Draw control bar ─────────────────────────────────
    // Control bar is now HTML (outside canvas). Sync button states.
    if (_hb._syncControls) _hb._syncControls();

    // ── Draw block arrival announcement ───────────────────
    if (_hb._announcement && now < _hb._announcement.end) {
        var ann = _hb._announcement;
        var annElapsed = now - ann.start;
        var annDuration = ann.end - ann.start;
        // Fade in 0-0.5s, hold, fade out last 1.5s
        var annAlpha;
        if (annElapsed < 0.5) {
            annAlpha = annElapsed / 0.5;
        } else if (annElapsed < annDuration - 1.5) {
            annAlpha = 1.0;
        } else {
            annAlpha = (annDuration - annElapsed) / 1.5;
        }
        annAlpha = Math.max(0, Math.min(1, annAlpha));

        ctx.save();
        ctx.textAlign = 'center';
        ctx.globalAlpha = annAlpha;

        // Block number / confirmation headline (auto-fit width for narrow mobile screens)
        var maxAnnW = Math.max(160, w - 28);
        var titlePx = 22;
        ctx.font = 'bold ' + titlePx + 'px monospace';
        var titleW = ctx.measureText(ann.title || '').width;
        if (titleW > maxAnnW && titleW > 0) {
            titlePx = Math.max(12, Math.floor(titlePx * (maxAnnW / titleW)));
            ctx.font = 'bold ' + titlePx + 'px monospace';
        }
        ctx.fillStyle = ann.color;
        ctx.fillText(ann.title, w / 2, 46);

        // Subtle horizontal accent lines
        var ruleHalf = Math.min(80, Math.floor(maxAnnW * 0.35));
        ctx.strokeStyle = ann.color;
        ctx.lineWidth = 1;
        ctx.globalAlpha = annAlpha * 0.3;
        ctx.beginPath();
        ctx.moveTo(w / 2 - ruleHalf, 52);
        ctx.lineTo(w / 2 + ruleHalf, 52);
        ctx.stroke();
        ctx.globalAlpha = annAlpha;

        // Fee + tx count subtitle (auto-fit width for narrow mobile screens)
        var subPx = 14;
        ctx.font = subPx + 'px monospace';
        var subW = ctx.measureText(ann.subtitle || '').width;
        if (subW > maxAnnW && subW > 0) {
            subPx = Math.max(10, Math.floor(subPx * (maxAnnW / subW)));
            ctx.font = subPx + 'px monospace';
        }
        ctx.fillStyle = 'rgba(255, 255, 255, 0.8)';
        ctx.fillText(ann.subtitle, w / 2, 70);

        ctx.globalAlpha = 1;
        ctx.textAlign = 'left';
        ctx.restore();
    } else if (_hb._announcement && now >= _hb._announcement.end) {
        _hb._announcement = null;
    }

    // ── Draw live indicator dot ────────────────────────────
    if (!isHistory && liveSeg && liveSeg.x_end === null) {
        var dotVirtX = (typeof liveSeg._revealLineEnd === 'number')
            ? Math.min(_hb.virtualX, liveSeg._revealLineEnd)
            : _hb.virtualX;
        var hideDotForReveal = (typeof liveSeg._revealLineEnd === 'number' && liveSeg._revealLineEnd <= liveSeg.x_start + 0.5);
        var dotX = virtualToCanvas(dotVirtX);
        if (!hideDotForReveal && dotX >= -10 && dotX <= w + 10) {
            var dotPulse = 0.5 + 0.5 * Math.sin(now * 3);
            // Outer glow ring
            ctx.beginPath();
            ctx.arc(dotX, baseline, 8, 0, Math.PI * 2);
            ctx.fillStyle = liveColor;
            ctx.globalAlpha = 0.1 + dotPulse * 0.15;
            ctx.fill();
            // Middle ring
            ctx.beginPath();
            ctx.arc(dotX, baseline, 5, 0, Math.PI * 2);
            ctx.globalAlpha = 0.2 + dotPulse * 0.2;
            ctx.fill();
            // Inner dot
            ctx.beginPath();
            ctx.arc(dotX, baseline, 2.5, 0, Math.PI * 2);
            ctx.globalAlpha = 0.6 + dotPulse * 0.4;
            ctx.fill();
            // Trailing afterglow on the flatline
            var grad = ctx.createLinearGradient(dotX - 40, 0, dotX, 0);
            grad.addColorStop(0, 'rgba(0,0,0,0)');
            grad.addColorStop(1, liveColor);
            ctx.globalAlpha = 0.15 + dotPulse * 0.1;
            ctx.fillStyle = grad;
            ctx.fillRect(dotX - 40, baseline - 1, 40, 2);
            ctx.globalAlpha = 1;
        }
    }

    // First-load / resume fade veil: covers the whole timeline SCENE, grid, spikes,
    // bricks AND the live head dot: with the bg color, retreating over LOAD_FADE_SECS
    // so it all eases up from black together. Drawn here (after the head dot, before
    // the disconnect overlay) so nothing in the scene is left un-faded. (A blanket
    // globalAlpha won't work: per-element draws set their own alpha.)
    if (loadFade < 1) {
        ctx.globalAlpha = 1 - loadFade;
        ctx.fillStyle = BG_COLOR;
        ctx.fillRect(0, 0, w, h);
        ctx.globalAlpha = 1;
    }

    // SSE disconnection overlay: semi-transparent with mining animation
    if (_hb._sseDisconnected) {
        drawDisconnectedOverlay(ctx, w, h, now);
    }

    _hb.rafId = requestAnimationFrame(drawFrame);
}

// Draw disconnection overlay with animated mining indicator
export function drawDisconnectedOverlay(ctx, w, h, nowSec) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    // Semi-transparent dark overlay
    ctx.fillStyle = 'rgba(13, 33, 55, 0.55)';
    ctx.fillRect(0, 0, w, h);

    var cx = w / 2;
    var cy = h / 2 - 20;
    var elapsed = _hb._sseDisconnectedSince > 0 ? nowSec - _hb._sseDisconnectedSince : 0;

    // Animated pulsing block icon
    var pulse = 0.7 + Math.sin(nowSec * 3) * 0.3;
    var blockSize = 24;
    var bx = cx - blockSize / 2;
    var by = cy - blockSize / 2 - 10;

    // Draw a simple block shape (cube-like)
    ctx.globalAlpha = pulse;
    ctx.fillStyle = '#f7931a';
    ctx.fillRect(bx, by, blockSize, blockSize);
    // Top face
    ctx.fillStyle = '#ffb74d';
    ctx.beginPath();
    ctx.moveTo(bx, by);
    ctx.lineTo(bx + 8, by - 8);
    ctx.lineTo(bx + blockSize + 8, by - 8);
    ctx.lineTo(bx + blockSize, by);
    ctx.closePath();
    ctx.fill();
    // Right face
    ctx.fillStyle = '#e65100';
    ctx.beginPath();
    ctx.moveTo(bx + blockSize, by);
    ctx.lineTo(bx + blockSize + 8, by - 8);
    ctx.lineTo(bx + blockSize + 8, by + blockSize - 8);
    ctx.lineTo(bx + blockSize, by + blockSize);
    ctx.closePath();
    ctx.fill();
    ctx.globalAlpha = 1;

    // Show different text for block mining vs SSE disconnect
    var isMining = _hb._blockMiningOverlay || false;
    var dots = '.'.repeat(Math.floor(nowSec * 2) % 4);
    ctx.fillStyle = 'rgba(255, 255, 255, 0.85)';
    ctx.font = '14px monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(isMining ? 'Mining' + dots : 'Reconnecting' + dots, cx, cy + 30);

    // Elapsed time (only for reconnecting, mining is expected to be brief)
    if (!isMining && elapsed > 3) {
        ctx.fillStyle = 'rgba(255, 255, 255, 0.5)';
        ctx.font = '11px monospace';
        var elapsedStr = elapsed < 60 ? Math.round(elapsed) + 's' :
            Math.floor(elapsed / 60) + 'm ' + Math.round(elapsed % 60) + 's';
        ctx.fillText('(' + elapsedStr + ')', cx, cy + 52);
    }

    ctx.textAlign = 'start';
    ctx.textBaseline = 'alphabetic';
}

// Draw a single block waveform segment
export function drawBlockSegment(ctx, seg, viewLeft, baseline, fallbackColor, now, lowDetail, skipGlow) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    var pts = seg.points;
    var color = seg.color || fallbackColor;
    var isHovered = (_hb && _hb.hoveredBlock === seg);

    // Strike animation: for a live block's spike, scale the whole QRS from the
    // baseline up: a slow build then a snap with overshoot (spikeStrike). amp=1
    // (settled) after the window and for any segment without _strikeStart
    // (history/replay draw at full amplitude immediately).
    var amp = 1;
    if (seg._strikeStart && now) {
        var se = now - seg._strikeStart;
        if (se >= 0 && se < SPIKE_STRIKE_SECS) amp = spikeStrike(se / SPIKE_STRIKE_SECS);
    } else if (seg._strikePending) {
        // Reveal spike awaiting its strike. Stay flat only while an active reveal
        // still owns it (camera traveling to the head); otherwise it's orphaned
        // (reveal ended/never armed): strike it now so it can never stay flat.
        if (_hb && _hb._reveal && _hb._reveal.spikeSeg === seg) {
            amp = 0;
        } else {
            seg._strikeStart = now;
            seg._strikePending = false;
            amp = 0; // = spikeStrike(0); animates from the next frame
        }
    }

    // The shockwave + flash fire at the BAM moment (offset into the strike, when the
    // wave snaps up), not at creation, and outlive the strike slightly.
    var shockT = -1;
    if (seg._strikeStart && now) {
        var we = now - (seg._strikeStart + SPIKE_STRIKE_SECS * SPIKE_BAM_AT);
        if (we >= 0 && we < SPIKE_SHOCKWAVE_SECS) shockT = we / SPIKE_SHOCKWAVE_SECS;
    }

    var isStriking = (!!seg._strikePending && !seg._strikeStart)
        || !!(seg._strikeStart && (!now || (now - seg._strikeStart) < (SPIKE_STRIKE_SECS * SPIKE_BAM_AT + SPIKE_SHOCKWAVE_SECS)));

    // Zoomed-out LOD: draw a crisp 6-point shouldered EKG needle (flat baseline
    // lead-in -> QRS peak/trough -> flat baseline lead-out) with rounded joins
    // and zero blur so rapid back-to-back blocks stay readable as distinct EKG
    // pulses instead of collapsing into a wide sawtooth (/\/\/\).
    if (lowDetail && !isHovered && !isStriking && !seg._historyTarget) {
        var minY = seg._minY;
        var minIdx = seg._minYIdx;
        var maxY = seg._maxY;
        var maxIdx = seg._maxYIdx;
        if (minIdx === undefined || maxIdx === undefined) {
            minY = 0; minIdx = 0; maxY = 0; maxIdx = 0;
            for (var li = 0; li < pts.length; li++) {
                if (pts[li] < minY) { minY = pts[li]; minIdx = li; }
                if (pts[li] > maxY) { maxY = pts[li]; maxIdx = li; }
            }
            seg._minY = minY; seg._minYIdx = minIdx;
            seg._maxY = maxY; seg._maxYIdx = maxIdx;
        }
        var rBeforeS = minIdx <= maxIdx;
        var firstIdx = rBeforeS ? minIdx : maxIdx;
        var secondIdx = rBeforeS ? maxIdx : minIdx;
        var firstY = rBeforeS ? minY : maxY;
        var secondY = rBeforeS ? maxY : minY;
        var qStartIdx = Math.max(0, rBeforeS ? (firstIdx - 6) : (firstIdx - 3));
        var sEndIdx = Math.min(pts.length - 1, rBeforeS ? (secondIdx + 4) : (secondIdx + 6));
        var lx1 = virtualToCanvas(seg.x_start);
        var lx2 = virtualToCanvas(seg.x_end);
        var lQStartX = virtualToCanvas(seg.x_start + qStartIdx * POINT_WIDTH);
        var lFirstX = virtualToCanvas(seg.x_start + firstIdx * POINT_WIDTH);
        var lSecondX = virtualToCanvas(seg.x_start + secondIdx * POINT_WIDTH);
        var lSEndX = virtualToCanvas(seg.x_start + sEndIdx * POINT_WIDTH);
        var prevLodJoin = ctx.lineJoin;
        ctx.beginPath();
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.25;
        ctx.lineJoin = 'round';
        ctx.shadowBlur = 0;
        ctx.moveTo(lx1, baseline);
        ctx.lineTo(lQStartX, baseline);
        ctx.lineTo(lFirstX, baseline + firstY * amp);
        ctx.lineTo(lSecondX, baseline + secondY * amp);
        ctx.lineTo(lSEndX, baseline);
        ctx.lineTo(lx2, baseline);
        ctx.stroke();
        ctx.lineJoin = prevLodJoin;
        return;
    }

    var fullSpikeW = (seg.x_end - seg.x_start) * (_hb ? _hb.zoom : 1);
    var prevJoin = ctx.lineJoin;
    ctx.beginPath();
    ctx.strokeStyle = color;
    ctx.lineWidth = isHovered ? 3 : (fullSpikeW < 30 ? 1.5 : 2);
    ctx.lineJoin = 'round';
    if (skipGlow && !isHovered && !isStriking) {
        ctx.shadowBlur = 0;
    } else {
        ctx.shadowColor = color;
        // Flash: extra glow peaking at the BAM and decaying.
        ctx.shadowBlur = (isHovered ? 24 : 14) + (shockT >= 0 ? (1 - shockT) * 34 : 0);
    }

    for (var i = 0; i < pts.length; i++) {
        var vx = seg.x_start + i * POINT_WIDTH;
        var cx = virtualToCanvas(vx);
        var cy = baseline + pts[i] * amp;
        if (i === 0) {
            ctx.moveTo(cx, cy);
        } else {
            ctx.lineTo(cx, cy);
        }
    }
    ctx.stroke();
    ctx.lineJoin = prevJoin;
    ctx.shadowBlur = 0;

    // Radiating shockwave from the peak, fired at the BAM.
    if (shockT >= 0) {
        var peakIdx = seg._minYIdx;
        var peakY = seg._minY;
        if (peakIdx === undefined) {
            peakIdx = 0; peakY = 0;
            for (var pk = 0; pk < pts.length; pk++) {
                if (pts[pk] < peakY) { peakY = pts[pk]; peakIdx = pk; }
            }
        }
        var peakX = virtualToCanvas(seg.x_start + peakIdx * POINT_WIDTH);
        drawShockwave(ctx, peakX, baseline + peakY * amp, shockT, color);
    }

    // Subtle amber/cyan target marker over the requested historical block spike
    if (seg._historyTarget) {
        var hPeakIdx = seg._minYIdx;
        var hPeakY = seg._minY;
        if (hPeakIdx === undefined) {
            hPeakIdx = 0; hPeakY = 0;
            for (var hpk = 0; hpk < pts.length; hpk++) {
                if (pts[hpk] < hPeakY) { hPeakY = pts[hpk]; hPeakIdx = hpk; }
            }
        }
        var hcx1 = virtualToCanvas(seg.x_start);
        var hcx2 = virtualToCanvas(seg.x_end);
        var hPeakX = virtualToCanvas(seg.x_start + hPeakIdx * POINT_WIDTH);
        var hPeakScreenY = baseline + hPeakY * amp;
        ctx.save();
        ctx.fillStyle = 'rgba(247, 147, 26, 0.08)';
        ctx.fillRect(hcx1, 8, Math.max(2, hcx2 - hcx1), (_hb ? _hb.height : 400) - 16);
        ctx.strokeStyle = 'rgba(59, 150, 200, 0.85)';
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        ctx.arc(hPeakX, hPeakScreenY, 6, 0, Math.PI * 2);
        ctx.stroke();
        var tagText = '#' + (seg.height || 0).toLocaleString();
        ctx.font = 'bold 11px monospace';
        ctx.textAlign = 'center';
        ctx.fillStyle = '#f7931a';
        var tagY = Math.max(18, hPeakScreenY - 12);
        ctx.fillText(tagText, hPeakX, tagY);
        ctx.restore();
    }
}

// Draw a reserved pending_block slot: always keep the EKG baseline level (no fake
// provisional peak and no jarring cyan box on fast blocks). During the 2s grace period
// it blends seamlessly into the live baseline; only on a genuinely slow block (>= 2s)
// does it show a subtle pulsing ring on the baseline and quiet "Pending block" label.
export function drawPendingBlockSegment(ctx, seg, baseline, nowSec) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    var cx1 = virtualToCanvas(seg.x_start);
    var cx2 = virtualToCanvas(seg.x_end);
    var slotW = Math.max(2, cx2 - cx1);
    var ageMs = seg.receivedWallMs ? (Date.now() - seg.receivedWallMs) : 0;
    var showPendingCue = ageMs >= 2000;
    var color = showPendingCue ? (seg.color || '#3b96c8') : ((_hb && _hb.currentColor) || COLORS.healthy);
    var pulse = 0.5 + 0.5 * Math.sin((nowSec || Date.now() / 1000) * 3.0);

    ctx.save();
    // Level EKG baseline across the reserved slot (never a fake provisional spike)
    ctx.beginPath();
    ctx.moveTo(cx1, baseline);
    ctx.lineTo(cx2, baseline);
    ctx.strokeStyle = color;
    ctx.lineWidth = (_hb && _hb.hoveredPendingBlock === seg) ? 3 : 2;
    ctx.shadowColor = color;
    ctx.shadowBlur = showPendingCue ? (8 + pulse * 4) : 8;
    ctx.stroke();
    ctx.shadowBlur = 0;

    // Quiet baseline cue ONLY after the 2s grace period (fast blocks never flash a box)
    if (showPendingCue) {
        var midX = (cx1 + cx2) / 2;
        ctx.beginPath();
        ctx.arc(midX, baseline, 4 + pulse * 2.5, 0, Math.PI * 2);
        ctx.strokeStyle = 'rgba(91, 160, 207, ' + (0.45 + pulse * 0.45).toFixed(3) + ')';
        ctx.lineWidth = 1.5;
        ctx.stroke();

        ctx.beginPath();
        ctx.arc(midX, baseline, 2.2, 0, Math.PI * 2);
        ctx.fillStyle = color;
        ctx.fill();

        if (slotW >= 24) {
            ctx.font = '10px monospace';
            ctx.textAlign = 'center';
            ctx.fillStyle = 'rgba(141, 195, 230, ' + (0.65 + pulse * 0.25).toFixed(3) + ')';
            ctx.fillText('Pending block', midX, baseline + 20);
            ctx.textAlign = 'left';
        }
    }
    ctx.restore();
}

// ── Zero-GC pooled Float32Array rect batcher ──────────────────
// Persistent growable Float32Array buckets reused across every 60 FPS frame so
// drawFlatlineBricksBatched, drawFlatlineBlipsLOD, and batched shatter particles
// allocate 0 bytes/frame in steady state (eliminating ~1.6 MB/frame GC churn).
function createRectBucket() {
    return { buf: new Float32Array(256), len: 0 };
}

function pushRect(bucket, x, y, w, h) {
    var len = bucket.len;
    var buf = bucket.buf;
    if (len + 4 > buf.length) {
        var next = new Float32Array(buf.length * 2);
        next.set(buf);
        buf = bucket.buf = next;
    }
    buf[len] = x;
    buf[len + 1] = y;
    buf[len + 2] = w;
    buf[len + 3] = h;
    bucket.len = len + 4;
}

function createColorPool() {
    return { map: Object.create(null), keys: [] };
}

function resetColorPool(pool) {
    var keys = pool.keys;
    var map = pool.map;
    for (var i = 0; i < keys.length; i++) {
        map[keys[i]].len = 0;
    }
}

function pushColorRect(pool, colorKey, x, y, w, h) {
    var b = pool.map[colorKey];
    if (!b) {
        b = createRectBucket();
        pool.map[colorKey] = b;
        pool.keys.push(colorKey);
    }
    pushRect(b, x, y, w, h);
}

function flushColorPool(ctx, pool, alphaStr) {
    var keys = pool.keys;
    var map = pool.map;
    for (var i = 0; i < keys.length; i++) {
        var key = keys[i];
        var b = map[key];
        var len = b.len;
        if (len === 0) continue;
        var buf = b.buf;
        ctx.fillStyle = key + alphaStr + ')';
        ctx.beginPath();
        for (var j = 0; j < len; j += 4) {
            ctx.rect(buf[j], buf[j + 1], buf[j + 2], buf[j + 3]);
        }
        ctx.fill();
    }
}

// Reusable per-frame pools (never called recursively, reset at entry via len = 0).
var _poolDimmed = createColorPool();
var _poolLow = createColorPool();
var _poolMid = createColorPool();
var _poolSettled = createColorPool();
var _poolNotable = createColorPool();
var _poolOverpayTicks = createRectBucket();
var _poolPkg1p1cRings = createRectBucket();
var _poolSpotHalos = createRectBucket();

// Reusable zero-GC pools for smooth Next-Block spotlight transitions (only
// reset and flushed during the ~1.27s window after a projection update).
var _poolNbOut20_0 = createColorPool();
var _poolNbOut20_1 = createColorPool();
var _poolNbOut20_2 = createColorPool();
var _poolNbOut10_0 = createColorPool();
var _poolNbOut10_1 = createColorPool();
var _poolNbMid21 = createColorPool();
var _poolNbIn02_0 = createColorPool();
var _poolNbIn02_1 = createColorPool();
var _poolNbIn01 = createColorPool();
var _poolNbIn12 = createColorPool();
// Exact-tier older carryout pools preserve (fromTier, toTier) alpha bounds and
// 3-wave phase so back-to-back ticks never flash or jump mid-fade bricks.
var _poolNbOlderOut20_0 = createColorPool();
var _poolNbOlderOut20_1 = createColorPool();
var _poolNbOlderOut20_2 = createColorPool();
var _poolNbOlderOut10 = createColorPool();
var _poolNbOlderMid21 = createColorPool();
var _poolNbOlderIn02 = createColorPool();
var _poolNbOlderIn01 = createColorPool();
var _poolNbOlderIn12 = createColorPool();

function resetNbTransitionPools(hasOlder) {
    resetColorPool(_poolNbOut20_0);
    resetColorPool(_poolNbOut20_1);
    resetColorPool(_poolNbOut20_2);
    resetColorPool(_poolNbOut10_0);
    resetColorPool(_poolNbOut10_1);
    resetColorPool(_poolNbMid21);
    resetColorPool(_poolNbIn02_0);
    resetColorPool(_poolNbIn02_1);
    resetColorPool(_poolNbIn01);
    resetColorPool(_poolNbIn12);
    if (hasOlder) {
        resetColorPool(_poolNbOlderOut20_0);
        resetColorPool(_poolNbOlderOut20_1);
        resetColorPool(_poolNbOlderOut20_2);
        resetColorPool(_poolNbOlderOut10);
        resetColorPool(_poolNbOlderMid21);
        resetColorPool(_poolNbOlderIn02);
        resetColorPool(_poolNbOlderIn01);
        resetColorPool(_poolNbOlderIn12);
    }
}

export function releaseRenderPools() {
    _poolDimmed = createColorPool();
    _poolLow = createColorPool();
    _poolMid = createColorPool();
    _poolSettled = createColorPool();
    _poolNotable = createColorPool();
    _poolOverpayTicks = createRectBucket();
    _poolPkg1p1cRings = createRectBucket();
    _poolSpotHalos = createRectBucket();
    _poolNbOut20_0 = createColorPool();
    _poolNbOut20_1 = createColorPool();
    _poolNbOut20_2 = createColorPool();
    _poolNbOut10_0 = createColorPool();
    _poolNbOut10_1 = createColorPool();
    _poolNbMid21 = createColorPool();
    _poolNbIn02_0 = createColorPool();
    _poolNbIn02_1 = createColorPool();
    _poolNbIn01 = createColorPool();
    _poolNbIn12 = createColorPool();
    _poolNbOlderOut20_0 = createColorPool();
    _poolNbOlderOut20_1 = createColorPool();
    _poolNbOlderOut20_2 = createColorPool();
    _poolNbOlderOut10 = createColorPool();
    _poolNbOlderMid21 = createColorPool();
    _poolNbOlderIn02 = createColorPool();
    _poolNbOlderIn01 = createColorPool();
    _poolNbOlderIn12 = createColorPool();
    _poolAbsorbing.length = 0;
    for (var pi = 0; pi < _particlePools.length; pi++) {
        _particlePools[pi] = createColorPool();
    }
}

function pickNbTransitionPool(fromTier, toTier, waveIdx, isOlder) {
    if (isOlder) {
        if (fromTier === 2 && toTier === 0) {
            return waveIdx === 0 ? _poolNbOlderOut20_0 : (waveIdx === 1 ? _poolNbOlderOut20_1 : _poolNbOlderOut20_2);
        }
        if (fromTier === 1 && toTier === 0) return _poolNbOlderOut10;
        if (fromTier === 2 && toTier === 1) return _poolNbOlderMid21;
        if (fromTier === 0 && toTier === 2) return _poolNbOlderIn02;
        if (fromTier === 0 && toTier === 1) return _poolNbOlderIn01;
        return _poolNbOlderIn12;
    }
    if (fromTier === 2 && toTier === 0) {
        return waveIdx === 0 ? _poolNbOut20_0 : (waveIdx === 1 ? _poolNbOut20_1 : _poolNbOut20_2);
    }
    if (fromTier === 1 && toTier === 0) {
        return waveIdx === 0 ? _poolNbOut10_0 : _poolNbOut10_1;
    }
    if (fromTier === 2 && toTier === 1) return _poolNbMid21;
    if (fromTier === 0 && toTier === 2) {
        return waveIdx === 0 ? _poolNbIn02_0 : _poolNbIn02_1;
    }
    if (fromTier === 0 && toTier === 1) return _poolNbIn01;
    return _poolNbIn12;
}

function flushNbTransitionPools(ctx, nbTrans, rf, dimAlpha, midAlpha, highAlpha) {
    if (!nbTrans) return;
    if (nbTrans.olderPrev) {
        flushColorPool(ctx, _poolNbOlderOut20_0, (evalNextBlockFadeAlpha(2, 0, nbTrans.olderW0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderOut20_1, (evalNextBlockFadeAlpha(2, 0, nbTrans.olderW1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderOut20_2, (evalNextBlockFadeAlpha(2, 0, nbTrans.olderW2, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderOut10, (evalNextBlockFadeAlpha(1, 0, nbTrans.olderW1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderMid21, (evalNextBlockFadeAlpha(2, 1, nbTrans.olderW1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderIn01, (evalNextBlockFadeAlpha(0, 1, nbTrans.olderW0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderIn02, (evalNextBlockFadeAlpha(0, 2, nbTrans.olderW1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderIn12, (evalNextBlockFadeAlpha(1, 2, nbTrans.olderW0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    }
    flushColorPool(ctx, _poolNbOut20_0, (evalNextBlockFadeAlpha(2, 0, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbOut20_1, (evalNextBlockFadeAlpha(2, 0, nbTrans.w1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbOut20_2, (evalNextBlockFadeAlpha(2, 0, nbTrans.w2, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbOut10_0, (evalNextBlockFadeAlpha(1, 0, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbOut10_1, (evalNextBlockFadeAlpha(1, 0, nbTrans.w1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbMid21, (evalNextBlockFadeAlpha(2, 1, nbTrans.w1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbIn01, (evalNextBlockFadeAlpha(0, 1, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbIn02_0, (evalNextBlockFadeAlpha(0, 2, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbIn02_1, (evalNextBlockFadeAlpha(0, 2, nbTrans.w1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbIn12, (evalNextBlockFadeAlpha(1, 2, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
}

// Single-pass spotlight tier classifier: evaluates Fee Band + X-Ray + Next Block
// calling `classifyBlipNextBlock` at most once per brick (`0` = dimmed,
// `1` = contested cutoff floor, `2` = solid match).
function blipSpotlightTier(blip, spotBandMask, spotXray, spotNextBlock, proj) {
    if (!blipMatchesSpotlight(blip, spotBandMask, spotXray, false, null)) return 0;
    if (!spotNextBlock) return 2;
    var st = classifyBlipNextBlock(blip, proj);
    if (st === 'likely_in' || st === 'likely_in_cpfp') return 2;
    if (st === 'contested_floor') return 1;
    return 0;
}

// Cache the small Set of `gridX` columns containing CPFP or tail-included
// exceptions for `(seg, proj)` once per projection tick so LOD can O(1)-skip
// all below-cutoff columns that hold zero included exceptions.
function getProjExcColsForSeg(seg, proj) {
    if (!seg || !proj || (proj.included.size === 0 && proj.includedTail.size === 0)) {
        return null;
    }
    if (!proj._excColsBySeg) proj._excColsBySeg = new WeakMap();
    var blips = seg.blips || [];
    var curLen = blips.length;
    var cached = proj._excColsBySeg.get(seg);
    if (cached && cached.blipLen === curLen) {
        return cached.cols;
    }
    var cols = new Set();
    var inc = proj.included;
    var incTail = proj.includedTail;
    var hasInc = inc.size > 0;
    var hasTail = incTail.size > 0;
    for (var i = 0; i < curLen; i++) {
        var b = blips[i];
        if (!b || b._removed || b.fadeStart > 0 || !b.txid) continue;
        var k = getBlipNbKey(b);
        if ((hasInc && inc.has(k)) || (hasTail && incTail.has(k))) {
            var gx = b.gridX !== undefined ? b.gridX : Math.floor((b.x || 0) / 5) * 5;
            cols.add(gx);
        }
    }
    proj._excColsBySeg.set(seg, { blipLen: curLen, cols: cols });
    return cols;
}

function evalColumnSpotlightTier(col, vgx, summary, spotBandMask, spotXray, spotNextBlock, proj, excCols) {
    var bandOk = spotBandMask === 0 || ((summary.bandsMask & spotBandMask) !== 0);
    if (!bandOk) return 0;
    var andXray = spotXray & ~XRAY_NOTABLE_SUB_BITS;
    var orNotable = spotXray & XRAY_NOTABLE_SUB_BITS;
    var xrayOk = spotXray === 0
        || (((summary.xrayMask & andXray) === andXray)
            && (orNotable === 0 || (summary.xrayMask & orNotable) !== 0));
    if (!xrayOk) return 0;
    var nbQuickOk = !spotNextBlock || (
        proj !== null
        && summary.maxFeeRate >= 0
        && (!proj.isFullBlock
            || summary.maxFeeRate * (1 + 1e-12) + 1e-9 >= proj.cutoffRate
            || (excCols !== null && excCols.has(vgx)))
    );
    if (!nbQuickOk) return 0;
    var multiAndXray = (andXray & (andXray - 1)) !== 0;
    var combinedNotable = orNotable !== 0 && (andXray & ~(1 << 10)) !== 0;
    if (!spotNextBlock && (spotBandMask === 0 || spotXray === 0) && !multiAndXray && !combinedNotable) {
        return 2;
    }
    var tier = 0;
    for (var si = 0; si < col.length; si++) {
        var sb = col[si];
        if (!sb || sb._removed || sb.fadeStart > 0) continue;
        var t = blipSpotlightTier(sb, spotBandMask, spotXray, spotNextBlock, proj);
        if (t === 2) return 2;
        if (t > tier) tier = t;
    }
    return tier;
}

// Draw delicate two-pass beacon halos ONLY around truly sparse spotlight matches
// (<= maxCount, e.g. CoinJoin (2), 50+ sat/vB (5), v3/TRUC (16)) so rare needles
// pop on a 67k-tx canvas without turning denser 200+ brick spotlights into a pile
// of overlapping boxes at low zoom.
function flushSpotlightHalos(ctx, pool, spotBandMask, spotXray, spotNextBlock, rf, maxCount) {
    var len = pool.len;
    if (len <= 0 || (len >> 2) > maxCount) return;
    var buf = pool.buf;
    var rgb = spotXray !== 0
        ? xraySpotlightAccent(spotXray)
        : (spotBandMask !== 0
            ? feeBandMaskAccent(spotBandMask)
            : (spotNextBlock ? NEXT_BLOCK_ACCENT_RGB : [248, 250, 252]));
    var r = rgb[0], g = rgb[1], b = rgb[2];
    var minBox = 5;

    // Pass A: subtle outer glow
    ctx.strokeStyle = 'rgba(' + r + ', ' + g + ', ' + b + ', ' + (0.26 * rf).toFixed(2) + ')';
    ctx.lineWidth = 2.0;
    ctx.beginPath();
    for (var i = 0; i < len; i += 4) {
        var rx = buf[i], ry = buf[i + 1], rw = buf[i + 2], rh = buf[i + 3];
        var hw = rw + 2.5 < minBox ? minBox : rw + 2.5;
        var hh = rh + 2.5 < minBox ? minBox : rh + 2.5;
        ctx.rect(rx + (rw - hw) * 0.5, ry + (rh - hh) * 0.5, hw, hh);
    }
    ctx.stroke();

    // Pass B: crisp hairline accent ring
    ctx.strokeStyle = 'rgba(' + r + ', ' + g + ', ' + b + ', ' + (0.88 * rf).toFixed(2) + ')';
    ctx.lineWidth = 1.0;
    ctx.beginPath();
    for (var j = 0; j < len; j += 4) {
        var x2 = buf[j], y2 = buf[j + 1], w2 = buf[j + 2], h2 = buf[j + 3];
        var hw2 = w2 + 1.5 < minBox ? minBox : w2 + 1.5;
        var hh2 = h2 + 1.5 < minBox ? minBox : h2 + 1.5;
        ctx.rect(x2 + (w2 - hw2) * 0.5, y2 + (h2 - hh2) * 0.5, hw2, hh2);
    }
    ctx.stroke();
}
var _poolAbsorbing = [];
// 4 quantized alpha tiers for shatter particles (turns ~6,000 CSS parses & fillRects
// during block confirmation into ~16-32 batched beginPath()+rect()+fill() calls).
var _particlePools = [
    createColorPool(), // tier 0: alpha ~0.25
    createColorPool(), // tier 1: alpha ~0.50
    createColorPool(), // tier 2: alpha ~0.75
    createColorPool()  // tier 3: alpha ~0.95
];
var _PARTICLE_ALPHAS = ['0.25', '0.50', '0.75', '0.95'];

function drawShatterParticlesBatched(ctx, absorbing, count, viewOffset, baseline, zoom, nowSec) {
    if (count <= 0) return;
    resetColorPool(_particlePools[0]);
    resetColorPool(_particlePools[1]);
    resetColorPool(_particlePools[2]);
    resetColorPool(_particlePools[3]);

    var spikeTopY = baseline - 80;
    var sizeScale = Math.min(zoom, 2);
    for (var ai = 0; ai < count; ai++) {
        var ab = absorbing[ai];
        var fadeDt = nowSec - ab.fadeStart;
        var parts = ab.particles;
        if (!parts || parts.length === 0) continue;
        var animDist = Math.abs(ab.absorbTargetX - ab.absorbOriginX);
        var animDuration = Math.max(1.5, Math.min(animDist / 40, 4.0));
        if (fadeDt >= animDuration / 0.7 + 0.3) continue;
        var aColor = ab.feePending ? PENDING_FEE_COLOR : (ab.color || PENDING_FEE_COLOR);
        for (var pi = 0; pi < parts.length; pi++) {
            var p = parts[pi];
            var pElapsed = fadeDt - p.delay;
            if (pElapsed < 0) {
                var sx = (ab.x - viewOffset) * zoom + p.offsetX * sizeScale;
                var sy0 = baseline - p.offsetY;
                var ps0 = p.size * sizeScale;
                var a0 = (ab.opacity || 0.85) * 0.85;
                var t0 = a0 < 0.35 ? 0 : (a0 < 0.62 ? 1 : (a0 < 0.85 ? 2 : 3));
                pushColorRect(_particlePools[t0], aColor, sx, sy0, ps0, ps0);
                continue;
            }
            var pt = Math.min(pElapsed / (animDuration / p.speed), 1.0);
            if (pt >= 1.0) continue;
            var ease = pt * pt * pt;
            var curVX = ab.absorbOriginX + (ab.absorbTargetX - ab.absorbOriginX) * ease;
            var px = (curVX - viewOffset) * zoom + p.offsetX * (1 - ease);
            var startY = baseline - p.offsetY;
            var targetY = spikeTopY + (baseline - spikeTopY) * 0.3;
            var arc = Math.sin(pt * Math.PI * 0.7) * p.arcHeight * 0.3;
            var py = startY + (targetY - startY) * ease - arc;
            var pSize = p.size * sizeScale * (pt > 0.6 ? 1 - (pt - 0.6) / 0.4 * 0.6 : 1);
            var pAlpha = (ab.opacity || 0.85) * (pt > 0.7 ? (1 - pt) / 0.3 : 1);
            if (pAlpha <= 0.02) continue;
            var tier = pAlpha < 0.35 ? 0 : (pAlpha < 0.62 ? 1 : (pAlpha < 0.85 ? 2 : 3));
            pushColorRect(_particlePools[tier], aColor, px - pSize * 0.5, py - pSize * 0.5, pSize, pSize);
        }
    }
    for (var ti = 0; ti < 4; ti++) {
        flushColorPool(ctx, _particlePools[ti], _PARTICLE_ALPHAS[ti]);
    }
}

// LOD engages only as a mega-congestion safety valve when bricks are sub-pixel
// (5 * zoom < 1.2) AND the segment exceeds the device threshold. With the zero-GC
// Float32Array pooled brick batcher (~14 draw calls total), desktop stays smooth
// with individual falling bricks through ~120k txs (no jarring mid-reveal switch
// to columns during busy 70k-100k mempools), while narrow mobile viewports switch
// earlier at 45k to protect tile-GPU frame time.
var LOD_MIN_BLIPS_DESKTOP = 120000;
var LOD_MIN_BLIPS_MOBILE = 45000;

// Smooth brick-separation & luminance-compensation constants across zoom.
// Below 1.8 physical px per 5px virtual column (<= 0.36x on 1x, <= 0.18x on 2x,
// <= 0.12x on 3x), columns pack edge-to-edge (100% pixel fill); from 1.8 -> 3.6
// physical px/col (0.36x -> 0.72x on 1x, 0.18x -> 0.36x on 2x, 0.12x -> 0.24x
// on 3x), mortar seams open smoothly while alpha rises in lockstep. On exact
// integer physical pitches (default 1.6x, +/- buttons, Fit, dblclick), settled
// pixel-grid lock snaps brick edges to integer physical pixels with zero Moiré.
var SEAMLESS_SETTLED_ALPHA = 0.74;
var SEPARATED_SETTLED_ALPHA = 0.96;

function brickSeparationFactor(zoom, dpr) {
    var effDpr = (typeof dpr === 'number' && isFinite(dpr) && dpr > 0) ? dpr : 1;
    var physCol = 5 * zoom * effDpr;
    if (physCol <= 1.8) return 0;
    if (physCol >= 3.6) return 1;
    var u = (physCol - 1.8) / 1.8;
    return u * u * (3 - 2 * u);
}

// Smooth per-axis brick inset (zero step threshold and shared identically across
// zoom <= 4 batched and zoom > 4 detailed renderers).
// Note: bw = 4 * zoom already leaves a 1 * zoom horizontal gutter inside each
// 5 * zoom column, so hGap only adds extra breathing room once bricks exceed 8px wide.
function computeBrickGaps(bw, bh, sepT) {
    var hGap = (bw > 8 ? Math.min((bw - 8) * 0.08, 0.8) : 0) * sepT;
    var rawVGap = Math.min(Math.max(bh * 0.095, 0.34), 0.95);
    if (bh < 2.6) {
        rawVGap *= bh > 1.5 ? (bh - 1.5) / 1.1 : 0;
    }
    return { h: hGap, v: rawVGap * sepT };
}

// Lazily build and cache a compressed vertical color-run summary on a 5px column
// array (`col._lod`). Invalidated in heartbeat-sse.js whenever that column mutates.
function getColumnLodSummary(col) {
    if (col._lod) return col._lod;
    var runs = [];
    var notableRuns = [];
    var h = 0;
    var minTs = Infinity;
    var minDropTs = Infinity;
    var hasSettled = false;
    var maxTs = 0;
    var bandsMask = 0;
    var xrayMask = 0;
    var maxFeeRate = -1;
    var curColor = null;
    var curY0 = 0;
    var curY1 = 0;

    for (var i = 0; i < col.length; i++) {
        var b = col[i];
        if (!b || b._removed || b.fadeStart > 0) continue;
        var ts = b.timestamp || 0;
        if (ts < minTs) minTs = ts;
        if (ts > maxTs) maxTs = ts;
        if (b.isDrop === false) {
            hasSettled = true;
        } else if (ts < minDropTs) {
            minDropTs = ts;
        }
        var sy = b.stackY || 0;
        var bh = b.brickH || b.height || 4;
        var top = sy + bh;
        if (top > h) h = top;
        var bi = feeBandIndex(b.feeRate, b.feePending);
        if (bi >= 0 && bi <= 8) bandsMask |= (1 << bi);
        if (!b.feePending && typeof b.feeRate === 'number' && isFinite(b.feeRate) && b.feeRate > maxFeeRate) {
            maxFeeRate = b.feeRate;
        }
        if (b.flags) xrayMask |= txXRayPillMask(b.flags);

        var colPrefix = b.feePending
            ? PENDING_FEE_COLOR
            : (b.color || feeRateColor(b.feeRate));

        if (b.notableType) {
            notableRuns.push(sy, top, colPrefix);
        }
        if (colPrefix === curColor && sy <= curY1 + 1) {
            if (top > curY1) curY1 = top;
        } else {
            if (curColor !== null) {
                runs.push(curY0, curY1, curColor);
            }
            curColor = colPrefix;
            curY0 = sy;
            curY1 = top;
        }
    }
    if (curColor !== null) {
        runs.push(curY0, curY1, curColor);
    }

    var summary = {
        h: h,
        minTs: minTs === Infinity ? 0 : minTs,
        minDropTs: minDropTs === Infinity ? 0 : minDropTs,
        hasSettled: hasSettled,
        maxTs: maxTs,
        runs: runs,
        notableRuns: notableRuns,
        bandsMask: bandsMask,
        xrayMask: xrayMask,
        maxFeeRate: maxFeeRate
    };
    col._lod = summary;
    return summary;
}

// ── P2: Column-cached multi-band LOD blip rendering ───────────
// When zoomed out so 5px columns are sub-pixel (< 1.2 CSS px), iterates ONLY
// visible 5px columns (cached vertical color runs in `col._lod`) instead of all
// 50k+ individual bricks, deduplicates overlapping sub-pixel columns per screen
// pixel, preserves vertical fee-band color strata & notables, and flushes all bars
// via the zero-GC pooled Float32Array color batcher (~14 draw calls total).
export function drawFlatlineBlipsLOD(ctx, seg, viewLeft, viewRight, baseline, zoom, nowSec) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    var rf = seg._revealFade !== undefined ? seg._revealFade : 1;
    var viewOffset = _hb.viewOffset;
    var colW = Math.max(1.0, 5 * zoom + 0.35);
    var spotBandMask = activeSpotlightBandMask(_hb);
    var spotXray = (typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0) ? (_hb._spotlightXray | 0) : 0;
    var spotNextBlock = !!_hb._spotlightNextBlock;
    var nextBlockProj = spotNextBlock ? getNextBlockProjection(_hb) : null;
    var nbTrans = (spotNextBlock && nextBlockProj) ? getActiveNextBlockTransition(_hb, nowSec) : null;
    var spotActive = spotBandMask !== 0 || spotXray !== 0 || spotNextBlock;
    var linObjLod = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === _hb._pinnedTxid) ? _hb._pinnedLineage : null;
    var linFamilyLod = linObjLod ? linObjLod.family : null;
    var dimModeLod = spotActive || !!linFamilyLod;
    var revealEnd = typeof seg._revealLineEnd === 'number' ? seg._revealLineEnd : Infinity;

    resetColorPool(_poolDimmed);
    resetColorPool(_poolLow);
    resetColorPool(_poolMid);
    resetColorPool(_poolSettled);
    resetColorPool(_poolNotable);
    if (nbTrans && !linFamilyLod) resetNbTransitionPools(!!nbTrans.olderPrev);
    _poolSpotHalos.len = 0;
    var curExcCols = (spotNextBlock && !linFamilyLod) ? getProjExcColsForSeg(seg, nextBlockProj) : null;
    var prevExcCols = (nbTrans && !linFamilyLod) ? getProjExcColsForSeg(seg, nbTrans.prev) : null;
    var olderExcCols = (nbTrans && nbTrans.olderPrev && !linFamilyLod) ? getProjExcColsForSeg(seg, nbTrans.olderPrev) : null;

    var baseDropLod = Math.min(145, Math.max(105, baseline * 0.36));

    if (rf > 0) {
        if (seg._colBlips && seg._colBlips.size > 0) {
            var segEndX = seg.x_end !== null ? seg.x_end : _hb.virtualX;
            var firstGx = Math.floor((Math.max(viewLeft, seg.x_start) - 5) / 5) * 5;
            var lastGx = Math.ceil((Math.min(viewRight, segEndX, revealEnd) + 5) / 5) * 5;
            var lastPxInt = -2147483648;
            var lastPxH = 0;

            for (var vgx = firstGx; vgx <= lastGx; vgx += 5) {
                if (vgx > revealEnd) break;
                var col = seg._colBlips.get(vgx);
                if (!col || col.length === 0) continue;
                var summary = getColumnLodSummary(col);
                if (summary.h <= 0) continue;

                // Staggered left-to-right raining cascade matching desktop's
                // drawFlatlineBricksBatched: columns stay hidden until their
                // minDropTs wave arrives, then each fee-band run feathers down
                // smoothly over 1.15s with soft 2-tier opacity fade-in and zero
                // mid-flight snap (max stagger 0.60s + 1.15s fall < 1.85s window).
                var isEntering = !summary.hasSettled
                    && summary.minDropTs > 0
                    && nowSec < summary.minDropTs + 1.85;
                if (isEntering && nowSec < summary.minDropTs) continue;

                var cx = (vgx - viewOffset) * zoom;
                var pxInt = Math.floor(cx);

                // Determine spotlight match in O(1) via column bitmasks (falling back to
                // exact per-blip check when multiple AND axes, Next Block, or fee-band + X-Ray combine).
                // `colSpotTier`: 0 = dimmed, 1 = contested floor (medium), 2 = solid match (bright).
                var colSpotTier = 0;
                var colTransPool = null;
                if (!linFamilyLod && spotActive) {
                    colSpotTier = evalColumnSpotlightTier(col, vgx, summary, spotBandMask, spotXray, spotNextBlock, nextBlockProj, curExcCols);
                    if (nbTrans) {
                        var colWave = nextBlockEmberWave(vgx);
                        var prevColTier = evalColumnSpotlightTier(col, vgx, summary, spotBandMask, spotXray, true, nbTrans.prev, prevExcCols);
                        if (prevColTier !== colSpotTier) {
                            colTransPool = pickNbTransitionPool(prevColTier, colSpotTier, colWave, false);
                        } else if (nbTrans.olderPrev) {
                            var olderColTier = evalColumnSpotlightTier(col, vgx, summary, spotBandMask, spotXray, true, nbTrans.olderPrev, olderExcCols);
                            if (olderColTier !== colSpotTier) {
                                colTransPool = pickNbTransitionPool(olderColTier, colSpotTier, colWave, true);
                            }
                        }
                    }
                }
                var colSpotMatch = colSpotTier > 0;
                var colTransitioning = colTransPool !== null;

                var hasNotable = summary.notableRuns.length > 0;
                var effH = summary.h;

                // Sub-pixel screen deduplication: if multiple 5px columns project onto
                // the same screen pixel, skip shorter non-notable, non-highlighted,
                // non-transitioning ones (preserving fading columns through dissolve).
                if (pxInt === lastPxInt && effH <= lastPxH && !hasNotable && !colSpotMatch && !colTransitioning) {
                    continue;
                }
                if (pxInt !== lastPxInt) {
                    lastPxInt = pxInt;
                    lastPxH = effH;
                } else if (effH > lastPxH) {
                    lastPxH = effH;
                }

                var runs = summary.runs;
                var colHash = ((vgx * 2654435761) >>> 0);
                var colJitter = (colHash % 100) * 0.0018;
                var heightVar = 0.72 + ((colHash >>> 8) % 100) * 0.0056;
                var invSummaryH = 1 / Math.max(1, summary.h);

                if (!isEntering) {
                    var targetPool = dimModeLod
                        ? (colTransPool || (colSpotTier === 2 ? _poolNotable : (colSpotTier === 1 ? _poolMid : _poolDimmed)))
                        : _poolSettled;
                    for (var ri = 0; ri < runs.length; ri += 3) {
                        var y0 = runs[ri];
                        var y1 = runs[ri + 1];
                        var rh = Math.max(1.0, y1 - y0);
                        pushColorRect(targetPool, runs[ri + 2], cx - colW * 0.5, baseline - y1, colW, rh);
                    }
                    if (spotActive && colSpotMatch) {
                        pushRect(_poolSpotHalos, cx - colW * 0.5, baseline - summary.h, colW, Math.max(2.0, summary.h));
                    }
                    if (!dimModeLod && hasNotable) {
                        var nRuns = summary.notableRuns;
                        for (var ni = 0; ni < nRuns.length; ni += 3) {
                            var ny0 = nRuns[ni];
                            var ny1 = nRuns[ni + 1];
                            var nrh = Math.max(2.0, ny1 - ny0);
                            pushColorRect(_poolNotable, nRuns[ni + 2], cx - colW * 0.5, baseline - ny1, colW, nrh);
                        }
                    }
                } else {
                    var dropHeightCol = baseDropLod * heightVar;
                    var maxVisDropY = 0;
                    var anyRunShown = false;
                    for (var eri = 0; eri < runs.length; eri += 3) {
                        var ey0 = runs[eri];
                        var ey1 = runs[eri + 1];
                        var runDelay = (ey0 * invSummaryH) * 0.42 + colJitter;
                        var runAge = nowSec - (summary.minDropTs + runDelay);
                        if (runAge < 0) continue;
                        anyRunShown = true;
                        var runDropY = 0;
                        var runPool;
                        if (runAge < 1.15) {
                            var rFade = runAge / 1.15;
                            var rInv = 1 - rFade;
                            var rEase = Math.pow(rInv, 2.2);
                            var rBounce = rFade > 0.80
                                ? Math.sin((rFade - 0.80) * (Math.PI / 0.20)) * 0.07 * 0.05
                                : 0;
                            runDropY = (rEase + rBounce) * dropHeightCol;
                            if (dimModeLod) {
                                runPool = colTransPool || (colSpotTier === 2 ? _poolNotable : (colSpotTier === 1 ? _poolMid : _poolDimmed));
                            } else if (rFade < 0.16) {
                                runPool = _poolLow;
                            } else if (rFade < 0.38) {
                                runPool = _poolMid;
                            } else {
                                runPool = _poolSettled;
                            }
                        } else {
                            runPool = dimModeLod
                                ? (colTransPool || (colSpotTier === 2 ? _poolNotable : (colSpotTier === 1 ? _poolMid : _poolDimmed)))
                                : _poolSettled;
                        }
                        if (runDropY > maxVisDropY) maxVisDropY = runDropY;
                        var erh = Math.max(1.0, ey1 - ey0);
                        pushColorRect(runPool, runs[eri + 2], cx - colW * 0.5, baseline - ey1 - runDropY, colW, erh);
                    }
                    if (anyRunShown && spotActive && colSpotMatch) {
                        pushRect(_poolSpotHalos, cx - colW * 0.5, baseline - summary.h - maxVisDropY, colW, Math.max(2.0, summary.h));
                    }
                    if (!dimModeLod && hasNotable) {
                        var enRuns = summary.notableRuns;
                        for (var eni = 0; eni < enRuns.length; eni += 3) {
                            var eny0 = enRuns[eni];
                            var eny1 = enRuns[eni + 1];
                            var nDelay = (eny0 * invSummaryH) * 0.42 + colJitter;
                            var nAge = nowSec - (summary.minDropTs + nDelay);
                            if (nAge < 0) continue;
                            var nDropY = 0;
                            if (nAge < 1.45) {
                                var nFade = nAge / 1.45;
                                var nInv = 1 - nFade;
                                nDropY = Math.pow(nInv, 2.2) * dropHeightCol * 1.15;
                            }
                            var enrh = Math.max(2.0, eny1 - eny0);
                            pushColorRect(_poolNotable, enRuns[eni + 2], cx - colW * 0.5, baseline - eny1 - nDropY, colW, enrh);
                        }
                    }
                }
            }

            // O(family.size) lineage overlay highlights when zoomed way out in LOD
            if (linFamilyLod && seg._blipsByTxid) {
                linFamilyLod.forEach(function(ftxid) {
                    var fb = seg._blipsByTxid.get(ftxid);
                    if (!fb || fb._removed || fb.fadeStart > 0) return;
                    var fvx = fb.gridX !== undefined ? fb.gridX : fb.x;
                    if (fvx < viewLeft || fvx > viewRight || fvx > revealEnd) return;
                    var fcx = (fvx - viewOffset) * zoom;
                    var fsy = fb.stackY || 0;
                    var fbh = Math.max(3.0, fb.brickH || fb.height || 6);
                    var fColor = (ftxid === /** @type {PinnedLineage} */ (linObjLod).pinned)
                        ? 'rgba(247, 147, 26, '
                        : (/** @type {PinnedLineage} */ (linObjLod).descendants && /** @type {PinnedLineage} */ (linObjLod).descendants.has(ftxid) ? 'rgba(52, 179, 122, ' : 'rgba(59, 150, 200, ');
                    pushColorRect(_poolNotable, fColor, fcx - Math.max(colW, 2.0) * 0.5, baseline - fsy - fbh, Math.max(colW, 2.0), fbh);
                });
            }
        } else {
            // Fallback for synthetic segments without _colBlips: single-pass batched bars
            var blips = seg.blips || [];
            for (var i = 0; i < blips.length; i++) {
                var b = blips[i];
                if (!b || b._removed || b.fadeStart > 0) continue;
                var vx = b.gridX !== undefined ? b.gridX : b.x;
                if (vx < viewLeft || vx > viewRight || vx > revealEnd) continue;
                var age = nowSec - (b.timestamp || 0);
                if (b.isDrop !== false && age < 0) continue;
                var fadeIn = (b.isDrop === false || age >= 0.6) ? 1 : age / 0.6;
                var bCx = (vx - viewOffset) * zoom;
                var bSy = (b.stackY || 0) * fadeIn;
                var bH = Math.max(1.0, (b.brickH || b.height || 4) * fadeIn);
                var bColor = b.feePending ? PENDING_FEE_COLOR : (b.color || feeRateColor(b.feeRate));
                var bPool = _poolSettled;
                if (dimModeLod) {
                    var bCurTier = (linFamilyLod && b.txid && linFamilyLod.has(b.txid))
                        ? 2
                        : (!linFamilyLod && spotActive ? blipSpotlightTier(b, spotBandMask, spotXray, spotNextBlock, nextBlockProj) : 0);
                    var bTransPool = null;
                    if (!linFamilyLod && nbTrans) {
                        var bWave = nextBlockEmberWave(Math.round(vx * 0.2));
                        var bPrevTier = blipSpotlightTier(b, spotBandMask, spotXray, true, nbTrans.prev);
                        if (bPrevTier !== bCurTier) {
                            bTransPool = pickNbTransitionPool(bPrevTier, bCurTier, bWave, false);
                        } else if (nbTrans.olderPrev) {
                            var bOlderTier = blipSpotlightTier(b, spotBandMask, spotXray, true, nbTrans.olderPrev);
                            if (bOlderTier !== bCurTier) {
                                bTransPool = pickNbTransitionPool(bOlderTier, bCurTier, bWave, true);
                            }
                        }
                    }
                    bPool = bTransPool || (bCurTier === 2 ? _poolNotable : (bCurTier === 1 ? _poolMid : _poolDimmed));
                } else if (b.notableType) {
                    bPool = _poolNotable;
                }
                pushColorRect(bPool, bColor, bCx - colW * 0.5, baseline - bSy - bH, colW, bH);
            }
        }

        if (dimModeLod) {
            flushColorPool(ctx, _poolDimmed, (0.10 * rf).toFixed(2));
            if (nbTrans && !linFamilyLod) {
                flushNbTransitionPools(ctx, nbTrans, rf, 0.10, 0.54, 1.00);
            }
            flushColorPool(ctx, _poolMid, (0.54 * rf).toFixed(2));
        } else {
            flushColorPool(ctx, _poolLow, (0.20 * rf).toFixed(2));
            flushColorPool(ctx, _poolMid, (0.54 * rf).toFixed(2));
            flushColorPool(ctx, _poolSettled, (SEAMLESS_SETTLED_ALPHA * rf).toFixed(2));
        }
        flushColorPool(ctx, _poolNotable, (1.0 * rf).toFixed(2));
        if (spotActive && !linFamilyLod) {
            flushSpotlightHalos(ctx, _poolSpotHalos, spotBandMask, spotXray, spotNextBlock, rf, 40);
        }
    }

    // Still draw absorbing shatter particles smoothly during zoomed-out reveals
    if (seg._hasAbsorbing && seg.blips) {
        var absCount = 0;
        for (var abi = 0; abi < seg.blips.length; abi++) {
            var ab = seg.blips[abi];
            if (ab && !ab._removed && ab.fadeStart > 0 && ab.x >= viewLeft && ab.x <= viewRight) {
                _poolAbsorbing[absCount++] = ab;
            }
        }
        if (absCount > 0) {
            drawShatterParticlesBatched(ctx, _poolAbsorbing, absCount, viewOffset, baseline, zoom, nowSec);
            _poolAbsorbing.length = 0;
        }
    }

    // Keep the pinned brick visibly marked even when LOD is active.
    if (_hb._pinnedTxid && _hb._pinnedBlip && !_hb._pinnedBlip._removed && _hb._pinnedBlip.fadeStart === 0) {
        var pb = _hb._pinnedBlip;
        var pvx = pb.gridX !== undefined ? pb.gridX : pb.x;
        if (pvx >= viewLeft && pvx <= viewRight) {
            var px = (pvx - viewOffset) * zoom;
            var ph = Math.max(6, pb.height || pb.brickH || 8);
            ctx.save();
            ctx.strokeStyle = '#ffffff';
            ctx.lineWidth = 2;
            ctx.strokeRect(px - 2, baseline - ph - 2, Math.max(colW, 4) + 4, ph + 4);
            ctx.restore();
        }
    }
}

// Color-batched zero-GC brick renderer for zoom <= 4 (plain solid rectangles,
// zero gradients/roundRects/text labels). Batches visible bricks into pooled
// Float32Array color buckets (~14 beginPath()+rect()+fill() calls) with zero
// per-frame array/object/closure allocations.
function drawFlatlineBricksBatched(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec) {
    var blips = seg.blips;
    var rf = seg._revealFade !== undefined ? seg._revealFade : 1;
    var viewOffset = _hb.viewOffset;
    var pinnedTxid = _hb._pinnedTxid;
    var hasPinned = false;
    var pinnedRx = 0, pinnedRy = 0, pinnedRw = 0, pinnedRh = 0;
    var spotBandMask = activeSpotlightBandMask(_hb);
    var spotXray = (typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0) ? (_hb._spotlightXray | 0) : 0;
    var spotNextBlock = !!_hb._spotlightNextBlock;
    var nextBlockProj = spotNextBlock ? getNextBlockProjection(_hb) : null;
    var nbTrans = (spotNextBlock && nextBlockProj) ? getActiveNextBlockTransition(_hb, nowSec) : null;
    var spotActive = spotBandMask !== 0 || spotXray !== 0 || spotNextBlock;
    var linObj = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === pinnedTxid) ? _hb._pinnedLineage : null;
    var linFamily = linObj ? linObj.family : null;
    var revealEnd = typeof seg._revealLineEnd === 'number' ? seg._revealLineEnd : Infinity;

    resetColorPool(_poolDimmed);
    resetColorPool(_poolLow);
    resetColorPool(_poolMid);
    resetColorPool(_poolSettled);
    resetColorPool(_poolNotable);
    if (nbTrans && !linFamily) resetNbTransitionPools(!!nbTrans.olderPrev);
    _poolOverpayTicks.len = 0;
    _poolPkg1p1cRings.len = 0;
    _poolSpotHalos.len = 0;
    var absCount = 0;
    var overpayThresh = (seg.x_end === null) ? overpayThreshold(_hb.nextBlockFee) : Infinity;

    // Engage exact physical-pixel grid lock whenever zoom rests on an integer
    // physical pitch (`_pixelGridPitch` in [3..12] physical px, e.g. initial
    // 1.6x, +/- buttons, Fit, or dblclick). Keep it locked during horizontal
    // pan/momentum so panning never blurs-then-pops; yield only during active
    // zoom animations or gestures.
    var effDpr = (_hb.dpr && _hb.dpr > 0) ? _hb.dpr : 1;
    var colStep = 5 * zoom;
    var lockK = (_hb._pixelGridPitch >= 3
        && !_hb._zoomAnimRaf && !_hb._zoomHoldRaf
        && !_hb._pinching && !_hb._gestureActive
        && !_hb._zoomSliderDragging && !_hb._intro && !_hb._reveal
        && Math.abs(colStep * effDpr - _hb._pixelGridPitch) < 1e-4)
        ? _hb._pixelGridPitch : 0;
    var sepT = lockK > 0 ? 1 : brickSeparationFactor(zoom, effDpr);
    var settledAlpha = lockK > 0
        ? (lockK <= 4 ? 1.0 : SEPARATED_SETTLED_ALPHA)
        : (SEAMLESS_SETTLED_ALPHA + (SEPARATED_SETTLED_ALPHA - SEAMLESS_SETTLED_ALPHA) * sepT);
    var invDpr = 1 / effDpr;
    // Anchor pixel-lock to the visible left reference column `refCol` instead
    // of `virtualX = 0` so cumulative error stays < 0.04 px even after weeks of
    // uptime, while keeping continuous sub-pixel phase during live scrolling.
    var isCameraStill = !_hb.isDragging && !_hb._momentumId
        && (_hb._viewMode === 'history' || _hb.paused || !(_hb._smoothedLiveRate > 0));
    var refCol = lockK > 0 ? Math.floor(viewLeft * 0.2) : 0;
    var refScreenPhys = lockK > 0 ? ((refCol * 5 - viewOffset) * zoom * effDpr) : 0;
    var originPhys = lockK > 0
        ? (isCameraStill ? Math.round(refScreenPhys) : refScreenPhys)
        : 0;
    var basePhys = lockK > 0 ? Math.round(baseline * effDpr) : 0;
    var lockWPhys = lockK > 0
        ? (lockK <= 5 ? (lockK - 1) : Math.max(2, lockK - Math.max(1, Math.round(lockK * 0.2))))
        : 0;
    var lockHalfWPhys = lockWPhys >> 1;
    var lockRw = lockWPhys * invDpr;
    var seamWBase = colStep + 0.25;
    var baseDropNotable = Math.min(200, Math.max(150, baseline * 0.50));
    var baseDropNorm = Math.min(145, Math.max(105, baseline * 0.36));

    var _wStart = 0;
    var _wSorted = false;
    var _isProtected = seg.x_end === null
        || !!seg._pendingForHash
        || (_hb._reveal && _hb._reveal.oldSeg === seg)
        || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === seg);
    if (!_isProtected && blips.length > 512) {
        if (!seg._sortedByX) {
            blips.sort(function(a, b) { return (a.x || 0) - (b.x || 0); });
            seg._sortedByX = true;
        }
        _wSorted = true;
        var _lo = 0, _hi = blips.length;
        while (_lo < _hi) {
            var _mid = (_lo + _hi) >> 1;
            if ((blips[_mid].x || 0) < viewLeft) _lo = _mid + 1; else _hi = _mid;
        }
        _wStart = _lo;
    }

    // Fast path for dense live mempools at normal/close zoom: iterate ONLY the
    // visible 5px grid columns in `seg._colBlips` clamped to [seg.x_start, segEndX]
    // instead of scanning 50k+ off-screen bricks or empty viewport columns.
    var segEndB = seg.x_end !== null ? seg.x_end : _hb.virtualX;
    var firstVisGx = Math.floor((Math.max(viewLeft, seg.x_start) - 5) / 5) * 5;
    var lastVisGx = Math.ceil((Math.min(viewRight, segEndB, revealEnd) + 5) / 5) * 5;
    var visColCount = Math.floor((lastVisGx - firstVisGx) / 5) + 1;
    var useColIter = !seg._hasAbsorbing && seg._colBlips && seg._colBlips.size > 0 && visColCount > 0 && visColCount * 8 < blips.length;

    // Outer/inner iteration unified without allocating a per-frame processBlip closure.
    var outerGx = firstVisGx;
    var curList = useColIter ? null : blips;
    var curIdx = useColIter ? 0 : _wStart;
    var curLen = useColIter ? 0 : blips.length;

    for (;;) {
        var blip;
        if (useColIter) {
            while (curIdx >= curLen) {
                if (outerGx > lastVisGx) { curList = null; break; }
                curList = seg._colBlips.get(outerGx);
                outerGx += 5;
                curIdx = 0;
                curLen = curList ? curList.length : 0;
            }
            if (!curList) break;
            blip = curList[curIdx++];
        } else {
            if (curIdx >= curLen) break;
            blip = curList[curIdx++];
            if (_wSorted && blip && !blip._removed && blip.x > viewRight) break;
        }

        if (!blip || blip._removed) continue;
        var bxVirt = blip.x;
        if (bxVirt < viewLeft || bxVirt > viewRight || bxVirt > revealEnd) continue;

        if (blip.fadeStart > 0) {
            _poolAbsorbing[absCount++] = blip;
            continue;
        }
        if (rf <= 0) continue;

        var shouldDrop = blip.isDrop !== false;
        var age = nowSec - blip.timestamp;
        if (shouldDrop && age < 0) continue;

        var isNotable = !!blip.notableType;
        var fadeTime = isNotable ? 1.45 : 1.15;
        var bw = (blip.brickW || 4) * zoom;
        var bh = blip.brickH || blip.height;
        var sy = blip.stackY || 0;
        var bx = (bxVirt - viewOffset) * zoom;
        var baseColor = blip.feePending ? PENDING_FEE_COLOR : (blip.color || PENDING_FEE_COLOR);

        // Compute drop offset when falling: smooth sky-to-baseline glide with a
        // 2-tier soft opacity fade-in and gentle cushion settle (no abrupt pop).
        // Bricks placed with `isDrop === false` (resyncs, hidden-tab catch-up)
        // settle immediately on the baseline with zero sky-drop replay.
        var dropOffset = 0;
        var enterTier = 0; // 0 = settled, 1 = softest entry, 2 = mid fade-in
        if (shouldDrop && age < fadeTime) {
            var fadeIn = age / fadeTime;
            var baseDrop = isNotable ? baseDropNotable : baseDropNorm;
            var heightVar = 0.70 + ((blip.bobPhase || 0) / 6.2831853) * 0.60;
            var dropHeight = baseDrop * heightVar;
            var inv = 1 - fadeIn;
            var dropEase = Math.pow(inv, 2.2);
            var bounceAmt = isNotable ? 0.16 : 0.07;
            var bounce = fadeIn > 0.80 ? Math.sin((fadeIn - 0.80) * (Math.PI / 0.20)) * bounceAmt * 0.05 : 0;
            dropOffset = (dropEase + bounce) * dropHeight;
            if (fadeIn < 0.16) enterTier = 1;
            else if (fadeIn < 0.38) enterTier = 2;
        }

        var rx, ry, rw, rh;
        if (lockK > 0) {
            // Exact physical-pixel grid lock anchored to `refCol`: every visible
            // column lands on `originPhys + (colIdx - refCol) * lockK` with exact
            // `(K - 1)` brick width and exact 1-physical-pixel dark mortar gaps.
            var colIdx = Math.round(bxVirt * 0.2);
            var bxPhys = Math.abs(bxVirt - colIdx * 5) < 0.01
                ? (originPhys + (colIdx - refCol) * lockK)
                : (isCameraStill ? Math.round(bx * effDpr) : (bx * effDpr));
            rx = (bxPhys - lockHalfWPhys) * invDpr;
            rw = lockRw;
            var y0Phys = Math.round(sy * effDpr);
            var y1Phys = Math.round((sy + bh) * effDpr);
            var spanPhys = y1Phys - y0Phys;
            if (spanPhys < 1) spanPhys = 1;
            var vGapPhys = spanPhys >= 2 ? Math.max(1, Math.round(spanPhys * 0.16)) : 0;
            var hPhys = spanPhys - vGapPhys;
            if (hPhys < 1) hPhys = 1;
            rh = hPhys * invDpr;
            ry = (basePhys - y0Phys - hPhys) * invDpr - dropOffset;
        } else if (sepT === 0) {
            rw = (isNotable && seamWBase < 1.0) ? 1.0 : seamWBase;
            rh = bh + 0.15 > 1.0 ? bh + 0.15 : 1.0;
            rx = bx - rw * 0.5;
            ry = baseline - sy - bh - (rh - bh) * 0.5 - dropOffset;
        } else {
            var gaps = computeBrickGaps(bw, bh, sepT);
            var targetW = bw - gaps.h * 2 > 0.5 ? bw - gaps.h * 2 : 0.5;
            var targetH = bh - gaps.v * 2 > 0.5 ? bh - gaps.v * 2 : 0.5;
            if (sepT >= 1) {
                rw = targetW;
                rh = targetH;
            } else {
                var seamH = bh + 0.15 > 1.0 ? bh + 0.15 : 1.0;
                rw = seamWBase + (targetW - seamWBase) * sepT;
                rh = seamH + (targetH - seamH) * sepT;
            }
            rx = bx - rw * 0.5;
            ry = baseline - sy - bh + (bh - rh) * 0.5 - dropOffset;
        }

        var isPinnedHere = !!(pinnedTxid && blip.txid === pinnedTxid);
        var inLineageFamily = !!(linFamily && blip.txid && linFamily.has(blip.txid));
        var spotTierHere = spotActive ? blipSpotlightTier(blip, spotBandMask, spotXray, spotNextBlock, nextBlockProj) : 0;
        var spotMatchHere = spotTierHere > 0;
        var contestedFloorHere = spotTierHere === 1;
        var dimmedBySpot = (!!linFamily && !inLineageFamily)
            || (spotActive && !isPinnedHere && !inLineageFamily && !spotMatchHere);

        var nbPoolHere = null;
        if (nbTrans && !linFamily && !isPinnedHere) {
            var curTierHere = dimmedBySpot ? 0 : spotTierHere;
            var prevTierHere = blipSpotlightTier(blip, spotBandMask, spotXray, true, nbTrans.prev);
            var brickWave = nextBlockEmberWave(Math.round(bxVirt * 0.2) * 31 + Math.round(sy));
            if (prevTierHere !== curTierHere) {
                nbPoolHere = pickNbTransitionPool(prevTierHere, curTierHere, brickWave, false);
            } else if (nbTrans.olderPrev) {
                var olderTierHere = blipSpotlightTier(blip, spotBandMask, spotXray, true, nbTrans.olderPrev);
                if (olderTierHere !== curTierHere) {
                    nbPoolHere = pickNbTransitionPool(olderTierHere, curTierHere, brickWave, true);
                }
            }
        }

        if (nbPoolHere) {
            pushColorRect(nbPoolHere, baseColor, rx, ry, rw, rh);
        } else if (dimmedBySpot) {
            pushColorRect(_poolDimmed, baseColor, rx, ry, rw, rh);
        } else if (contestedFloorHere && !isPinnedHere && !inLineageFamily) {
            pushColorRect(_poolMid, baseColor, rx, ry, rw, rh);
        } else if (isNotable) {
            pushColorRect(_poolNotable, baseColor, rx, ry, rw, rh);
        } else if (spotMatchHere) {
            pushColorRect(_poolNotable, baseColor, rx, ry, rw, rh);
        } else if (enterTier === 1) {
            pushColorRect(_poolLow, baseColor, rx, ry, rw, rh);
        } else if (enterTier === 2) {
            pushColorRect(_poolMid, baseColor, rx, ry, rw, rh);
        } else {
            pushColorRect(_poolSettled, baseColor, rx, ry, rw, rh);
        }

        // Collect spotlight-matched bricks for crisp beacon halos when sparse.
        if (!dimmedBySpot && spotMatchHere && !linFamily) {
            pushRect(_poolSpotHalos, rx, ry, rw, rh);
        }

        // Collect live relative overpayments (>= 4x next-block fee & >= 15 sat/vB)
        // for a batched vertical left-edge stripe (distinct from Notable white frames).
        if (!dimmedBySpot && sepT > 0.05 && overpayThresh < Infinity
            && !blip.feePending && blip.feeRate != null && blip.feeRate >= overpayThresh
            && rw >= 2.2 && rh >= 3) {
            pushRect(_poolOverpayTicks, rx, ry, rw, rh);
        }

        // Highlight provable 0-fee 1P1C package-relayed rescues with a crisp cyan
        // accent ring when the Packages X-Ray pill (bit 11) is active.
        if (!dimmedBySpot && (spotXray & (1 << 11)) !== 0 && ((blip.flags || 0) & TX_PACKAGE_1P1C) !== 0 && rw >= 2 && rh >= 3) {
            pushRect(_poolPkg1p1cRings, rx, ry, rw, rh);
        }

        if (isPinnedHere) {
            hasPinned = true;
            pinnedRx = rx; pinnedRy = ry; pinnedRw = rw; pinnedRh = rh;
        }
    }

    // 0. Dimmed background bricks when a fee-band, X-Ray, or lineage spotlight is active
    if (spotActive || linFamily) {
        flushColorPool(ctx, _poolDimmed, (0.10 * rf).toFixed(2));
    }

    // 0b. Smooth Next-Block spotlight transition pools (evicted / promoted bricks)
    if (nbTrans && !linFamily) {
        flushNbTransitionPools(ctx, nbTrans, rf, 0.10, 0.54, 1.00);
    }

    // 1. Batched normal bricks (2-stage soft entry fade + luminance-balanced settled path)
    flushColorPool(ctx, _poolLow, (0.20 * rf).toFixed(2));
    flushColorPool(ctx, _poolMid, (0.54 * rf).toFixed(2));
    flushColorPool(ctx, _poolSettled, (settledAlpha * rf).toFixed(2));

    // 2. Batched notable & spotlight-matched fills (clean fee-truthful bricks at <= 4x;
    // crisp >= 2px platinum frame fades in only above 4x when inspecting detailed tiles).
    flushColorPool(ctx, _poolNotable, (1.0 * rf).toFixed(2));

    // 2a. Batched vertical left-edge accent stripe for live relative fee overpayments
    // (orthogonal in color & orientation to Notable platinum frames/top crowns).
    var opLen = _poolOverpayTicks.len;
    if (opLen > 0) {
        var opBuf = _poolOverpayTicks.buf;
        ctx.fillStyle = OVERPAY_STRIPE_FILL + (0.90 * sepT * rf).toFixed(2) + ')';
        ctx.beginPath();
        for (var oi = 0; oi < opLen; oi += 4) {
            var ow = opBuf[oi + 2];
            var oh = opBuf[oi + 3];
            var stripeW = Math.max(1.2, Math.min(2.2, ow * 0.16));
            var inset = ow >= 4 ? 0.6 : 0;
            ctx.rect(opBuf[oi] + inset, opBuf[oi + 1] + inset, stripeW, Math.max(1.5, oh - inset * 2));
        }
        ctx.fill();
    }

    // 2b. Delicate two-pass spotlight halos only for truly sparse matches (<= 40)
    if (spotActive && !linFamily) {
        flushSpotlightHalos(ctx, _poolSpotHalos, spotBandMask, spotXray, spotNextBlock, rf, 40);
    }

    // 3. Batched steel accent rings for provable 0-fee 1P1C package rescues
    var pkg1p1cLen = _poolPkg1p1cRings.len;
    if (pkg1p1cLen > 0) {
        var pkgBuf = _poolPkg1p1cRings.buf;
        ctx.strokeStyle = 'rgba(91, 160, 207, ' + (0.92 * rf).toFixed(2) + ')';
        ctx.lineWidth = Math.max(1.0, Math.min(1.8, zoom * 0.45));
        ctx.beginPath();
        for (var pi = 0; pi < pkg1p1cLen; pi += 4) {
            ctx.rect(pkgBuf[pi] - 0.5, pkgBuf[pi + 1] - 0.5, pkgBuf[pi + 2] + 1, pkgBuf[pi + 3] + 1);
        }
        ctx.stroke();
    }

    // 4. Alpha-bucketed batched block-inclusion shatter particles
    if (absCount > 0) {
        drawShatterParticlesBatched(ctx, _poolAbsorbing, absCount, viewOffset, baseline, zoom, nowSec);
        _poolAbsorbing.length = 0;
    }

    // 5. Persistent highlight ring around the pinned brick
    if (hasPinned) {
        ctx.save();
        ctx.strokeStyle = '#ffffff';
        ctx.lineWidth = Math.max(2, Math.min(3.5, zoom * 0.35));
        ctx.shadowColor = '#34b37a';
        ctx.shadowBlur = 10;
        ctx.strokeRect(pinnedRx - 2, pinnedRy - 2, pinnedRw + 4, pinnedRh + 4);
        ctx.restore();
    }
}

// Draw a flatline segment (with optional blips)
export function drawFlatlineSegment(ctx, seg, segEnd, viewLeft, viewRight, baseline, color, isLive, nowSec, waitSec, skipGlow) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    // Clamp to visible range
    var drawStart = Math.max(seg.x_start, viewLeft);
    var drawEnd = Math.min(segEnd, viewRight);

    if (drawStart >= drawEnd) return;

    var cx1 = virtualToCanvas(drawStart);
    var cx2 = virtualToCanvas(drawEnd);
    var fullCx1 = virtualToCanvas(seg.x_start);
    var fullCx2 = virtualToCanvas(segEnd);
    var y = baseline;

    // Anchor the progressive wait gradient to the full segment span so panning/zooming
    // never slides the gradient with the viewport edge. Narrow flatlines (< 18px) use
    // a solid color to avoid allocating hundreds of linear gradients per frame zoomed out.
    var strokeStyle = ((fullCx2 - fullCx1) >= 18 && typeof waitSec === 'number' && isFinite(waitSec) && waitSec > 300)
        ? buildFlatlineGradient(ctx, fullCx1, fullCx2, waitSec)
        : color;

    var noGlow = !!skipGlow && !isLive;

    // Draw the flatline
    ctx.beginPath();
    ctx.moveTo(cx1, y);
    ctx.lineTo(cx2, y);
    ctx.strokeStyle = strokeStyle;
    ctx.lineWidth = 2;
    if (noGlow) {
        ctx.shadowBlur = 0;
    } else {
        ctx.shadowBlur = 8;
        ctx.shadowColor = color;
    }
    ctx.stroke();
    ctx.shadowBlur = 0;

    // Subtle floor glow below baseline (skipped on non-live flatlines when zoomed way out)
    if (!noGlow) {
        ctx.globalAlpha = 0.06;
        ctx.fillStyle = strokeStyle;
        ctx.fillRect(cx1, baseline + 1, cx2 - cx1, 8);
        ctx.globalAlpha = 0.03;
        ctx.fillRect(cx1, baseline + 9, cx2 - cx1, 6);
        ctx.globalAlpha = 1;
    }

    var zoom = _hb.zoom || 1;

    // Draw blips
    if (seg.blips && seg.blips.length > 0) {
        // DEFAULT (2026-07-06): individual bricks are preferred; LOD only engages as
        // a performance safety valve above LOD_MIN_BLIPS (~the mempool size) AND when
        // zoomed out (bricks sub-pixel). Below that we always draw individual bricks
        //: tested smooth to ~55k, and full-fit-at-congestion is rare. The console
        // toggle (_hbToggleLod) forces bricks always (or LOD).
        // Use the load-fill target count (if a first-load fill is in progress) so
        // the choice is stable from the first frame; otherwise the real blips count.
        var lodCount = seg._loadFillCount || seg.blips.length;
        var lodMinBlips = (_hb.width && _hb.width < 640) ? LOD_MIN_BLIPS_MOBILE : LOD_MIN_BLIPS_DESKTOP;
        if (_hb._lodEnabled !== false && 5 * zoom < 1.2 && lodCount > lodMinBlips) {
            drawFlatlineBlipsLOD(ctx, seg, viewLeft, viewRight, baseline, zoom, nowSec);
        } else if (zoom <= 4) {
            drawFlatlineBricksBatched(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec);
        } else {
        // P3: for closed (immutable) segments, lazily sort blips by x once and
        // binary-search the visible window so a zoomed-in view of a dense
        // historical region only iterates on-screen bricks. The live (open)
        // segment mutates every flush, so we don't sort it, its per-blip cull
        // below is already cheap.
        var _wStart = 0;
        var _wSorted = false;
        var _isProtectedSeg = seg.x_end === null
            || !!seg._pendingForHash
            || (_hb._reveal && _hb._reveal.oldSeg === seg)
            || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === seg);
        if (!_isProtectedSeg && seg.blips.length > 512) {
            if (!seg._sortedByX) {
                seg.blips.sort(function(a, b) { return (a.x || 0) - (b.x || 0); });
                seg._sortedByX = true;
            }
            _wSorted = true;
            var _lo = 0, _hi = seg.blips.length;
            while (_lo < _hi) {
                var _mid = (_lo + _hi) >> 1;
                if ((seg.blips[_mid].x || 0) < viewLeft) _lo = _mid + 1; else _hi = _mid;
            }
            _wStart = _lo;
        }
        // Zoom-invariant per-frame constants, hoisted out of the per-brick loop
        // (recomputing these ~40k times/frame at a full zoomed-out mempool is waste).
        var heightScale = brickHeightScale(zoom);
        var lw = zoom > 10 ? 1.5 : zoom > 6 ? 1 : 0.5;
        var spotBandZoom = activeSpotlightBandMask(_hb);
        var spotXrayZoom = (typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0) ? (_hb._spotlightXray | 0) : 0;
        var spotNextBlockZoom = !!_hb._spotlightNextBlock;
        var nextBlockProjZoom = spotNextBlockZoom ? getNextBlockProjection(_hb) : null;
        var nbTransZoom = (spotNextBlockZoom && nextBlockProjZoom) ? getActiveNextBlockTransition(_hb, nowSec) : null;
        var spotActiveZoom = spotBandZoom !== 0 || spotXrayZoom !== 0 || spotNextBlockZoom;
        _poolSpotHalos.len = 0;
        var linObjZoom = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === _hb._pinnedTxid) ? _hb._pinnedLineage : null;
        var linFamZoom = linObjZoom ? linObjZoom.family : null;
        // Build visible blip list from O(1) column index when zoomed in on a dense live
        // segment (avoids scanning 50k+ off-screen bricks at 60 FPS on mobile/desktop).
        var zoomBlips = seg.blips;
        var zoomStart = _wStart;
        var zoomSorted = _wSorted;
        var segEndZ = seg.x_end !== null ? seg.x_end : _hb.virtualX;
        var zFirstGx = Math.floor((Math.max(viewLeft, seg.x_start) - 5) / 5) * 5;
        var zLastGx = Math.ceil((Math.min(viewRight, segEndZ) + 5) / 5) * 5;
        var zVisCols = Math.floor((zLastGx - zFirstGx) / 5) + 1;
        if (!seg._hasAbsorbing && seg._colBlips && seg._colBlips.size > 0 && zVisCols > 0 && zVisCols * 8 < seg.blips.length) {
            zoomBlips = [];
            for (var zgx = zFirstGx; zgx <= zLastGx; zgx += 5) {
                var zCol = seg._colBlips.get(zgx);
                if (!zCol) continue;
                for (var zci = 0; zci < zCol.length; zci++) {
                    zoomBlips.push(zCol[zci]);
                }
            }
            zoomStart = 0;
            zoomSorted = false;
        }
        for (var bi = zoomStart; bi < zoomBlips.length; bi++) {
            var blip = zoomBlips[bi];
            if (!blip || blip._removed) continue;
            // Skip blips outside visible range. When sorted, everything past the
            // right edge is too, so stop iterating.
            if (zoomSorted && blip.x > viewRight) break;
            if (blip.x < viewLeft || blip.x > viewRight) continue;
            if (typeof seg._revealLineEnd === 'number' && blip.x > seg._revealLineEnd) continue;

            var blipX = blip.x;
            var blipH = blip.height;
            var bOpacity = blip.opacity;
            var isAbsorbing = false;
            var absorbT = 0;

            // Particle absorption: blip shatters into fragments sucked into the spike
            if (blip.fadeStart > 0 && blip.particles && blip.particles.length > 0) {
                var fadeDt = nowSec - blip.fadeStart;
                var dist = Math.abs(blip.absorbTargetX - blip.absorbOriginX);
                var animDuration = Math.max(1.5, Math.min(dist / 40, 4.0));
                // The blip's lifetime must cover the slowest particle.
                // Each particle has speed (0.7-1.3) and delay (0-0.3s),
                // so the slowest needs animDuration/0.7 + 0.3s to finish.
                var maxParticleDuration = animDuration / 0.7 + 0.3;
                absorbT = Math.min(fadeDt / maxParticleDuration, 1.0);
                if (absorbT >= 1.0) continue;
                isAbsorbing = true;

                var targetCX = virtualToCanvas(blip.absorbTargetX);
                var originCX = virtualToCanvas(blip.absorbOriginX);
                var blipColor = blip.color || 'rgba(52, 179, 122, ';

                // Spike height: cached per flatline per frame to avoid re-scanning
                // the timeline for every blip (was O(blips * segments) per frame)
                if (!seg._spikeTopFrame || seg._spikeTopFrame !== _hb.rafId) {
                    seg._spikeTopFrame = _hb.rafId;
                    seg._cachedSpikeTop = baseline - 60;
                    for (var si4 = 0; si4 < _hb.timeline.length; si4++) {
                        var tSeg = _hb.timeline[si4];
                        if (tSeg.type === 'block' && tSeg.x_start <= blip.absorbTargetX && tSeg.x_end >= blip.absorbTargetX) {
                            var peakY = 0;
                            if (tSeg.points) {
                                for (var pp = 0; pp < tSeg.points.length; pp++) {
                                    if (tSeg.points[pp] < peakY) peakY = tSeg.points[pp];
                                }
                            }
                            seg._cachedSpikeTop = baseline + peakY * 0.7;
                            break;
                        }
                    }
                }
                var spikeTop = seg._cachedSpikeTop;

                var spikeRange = baseline - spikeTop;

                for (var pi = 0; pi < blip.particles.length; pi++) {
                    var p = blip.particles[pi];
                    var pDuration = animDuration * (1 / p.speed);
                    var pt = Math.max(0, (fadeDt - p.delay) / pDuration);
                    pt = Math.min(pt, 1.0);
                    if (pt <= 0) continue;

                    // Ease-in with acceleration (gravity pull toward spike)
                    var pEase = pt * pt * pt; // cubic ease-in: slow start, fast finish

                    // Each particle targets a different point along the spike
                    var pTargetY = spikeTop + spikeRange * (p.offsetY / (blip.height || 40));
                    // Slight X spread along the waveform width
                    var pTargetX = targetCX + (p.offsetX * 3);

                    // X: lerp from origin to scattered target
                    var startX = originCX + p.offsetX;
                    var px = startX + (pTargetX - startX) * pEase;

                    // Y: lift up slightly, then accelerate down into the spike
                    var startY = baseline - p.offsetY;
                    var lift = p.arcHeight * 0.3 * Math.sin(pt * Math.PI * 0.7);
                    var py = startY + (pTargetY - startY) * pEase - lift;

                    // Particle shrinks in the last 40% (not throughout)
                    var pSize = pt < 0.6 ? p.size : p.size * (1 - (pt - 0.6) / 0.4 * 0.85);

                    // Opacity: stays bright until last 30%
                    var pOpacity = pt < 0.7 ? blip.opacity : blip.opacity * (1 - (pt - 0.7) / 0.3 * 0.8);
                    pOpacity = Math.max(0, Math.min(1, pOpacity));

                    // Draw particle (no shadowBlur: see brick-rendering note)
                    ctx.fillStyle = blipColor + pOpacity + ')';
                    ctx.fillRect(px - pSize / 2, py - pSize / 2, pSize, pSize);
                }
            } else if (blip.fadeStart > 0) {
                // Simple fade for blips without absorption target (edge case)
                var fadeDt = nowSec - blip.fadeStart;
                bOpacity = Math.max(0, blip.opacity - fadeDt * 0.4);
                if (bOpacity <= 0) continue;
            }

            // Draw normal blip as a stacked brick
            // In line mode, blips are drawn as notches in the flatline path
            if (!isAbsorbing) {
                var bx = virtualToCanvas(blip.gridX || blipX);
                var blipColor = blip.color || 'rgba(52, 179, 122, ';
                // Both width and height scale with zoom so bricks become large tiles
                var bw = (blip.brickW || 4) * zoom;
                var bh = (blip.brickH || blipH) * heightScale;
                var sy = (blip.stackY || 0) * heightScale;

                // Full-size sky-to-baseline drop at close zoom: fast opacity entry over
                // the first 18% of the fall so incoming bricks stay clearly visible from
                // high above, followed by a subtle landing bounce and brief edge glint.
                // Settled bricks (`isDrop === false`) skip drop/flash replay completely.
                var shouldDropZ = blip.isDrop !== false;
                var age = nowSec - blip.timestamp;
                if (shouldDropZ && age < 0) continue; // staggered history brick not yet visible
                var isNotable = !!blip.notableType;
                var fadeTime = isNotable ? 1.15 : 0.85;
                var fadeIn = (!shouldDropZ || age >= fadeTime) ? 1 : age / fadeTime;
                var dropOffset = 0;
                var trailAlpha = 0;
                var landingFlash = 0;
                if (fadeIn < 1) {
                    var inv = 1 - fadeIn;
                    var dropEase = Math.pow(inv, 2.2);
                    if (fadeIn > 0.78) {
                        var bounceAmt = isNotable ? 0.30 : 0.14;
                        dropEase += bounceAmt * Math.sin((fadeIn - 0.78) * (Math.PI / 0.22)) * 0.06;
                    }
                    var baseDrop = isNotable
                        ? Math.min(340, Math.max(220, baseline * 0.65))
                        : Math.min(260, Math.max(170, baseline * 0.50));
                    var hVar = 0.82 + ((blip.bobPhase || 0) / 6.2831853) * 0.36;
                    dropOffset = dropEase * baseDrop * hVar;
                    if (fadeIn < 0.78) {
                        trailAlpha = Math.sin((fadeIn / 0.78) * Math.PI) * 0.38;
                    }
                    bOpacity *= Math.min(1, fadeIn / 0.18);
                } else if (shouldDropZ && age >= fadeTime && age < fadeTime + 0.28) {
                    landingFlash = 1 - (age - fadeTime) / 0.28;
                }
                // Match the batched renderer's settled alpha seamlessly at zoom = 4.0.
                if (!blip.notableType && !blip.feePending && bOpacity > 0 && bOpacity < SEPARATED_SETTLED_ALPHA) {
                    bOpacity = Math.min(SEPARATED_SETTLED_ALPHA, bOpacity * (SEPARATED_SETTLED_ALPHA / 0.84));
                }
                // During a block reveal, the old segment's leftovers fade out
                // (harvest beat) before re-laying on the new flatline.
                if (seg._revealFade !== undefined) bOpacity *= seg._revealFade;

                // Brick rendering (same smooth gap formula as drawFlatlineBricksBatched
                // so crossing zoom = 4.0 has zero geometry jump).
                var brickBaseColor = blip.feePending
                    ? PENDING_FEE_COLOR
                    : blipColor;
                    var gapsZ = computeBrickGaps(bw, bh, 1);
                    var rw = Math.max(bw - gapsZ.h * 2, 0.5);
                    var rh = Math.max(bh - gapsZ.v * 2, 0.5);
                    var rx = bx - rw * 0.5;
                    var ry = baseline - sy - bh + (bh - rh) * 0.5 - dropOffset;

                    var useRound = zoom >= 5 && rw > 4 && rh > 4;
                    var cornerR = useRound ? Math.min(3.5, rw * 0.14, rh * 0.18) : 0;
                    var isHoveredBlip = (_hb.hoveredBlip === blip);

                    // Subtle vertical motion-trail streak directly above a falling brick
                    if (trailAlpha > 0.01 && rw >= 3) {
                        var trailH = Math.min(44, Math.max(16, rh * 1.4));
                        var trailTop = ry - trailH;
                        var tGrad = ctx.createLinearGradient(rx, trailTop, rx, ry);
                        tGrad.addColorStop(0, brickBaseColor + '0)');
                        tGrad.addColorStop(1, brickBaseColor + (trailAlpha * bOpacity).toFixed(3) + ')');
                        ctx.fillStyle = tGrad;
                        ctx.fillRect(rx + rw * 0.15, trailTop, rw * 0.7, trailH);
                    }

                    // Solid fill + lightweight top/bottom bevel strips at zoom >= 5
                    // (zero per-brick createLinearGradient allocations at 60 FPS).
                    var rfZoom = seg._revealFade !== undefined ? seg._revealFade : 1;
                    var isPinnedZoom = !!(_hb._pinnedTxid && blip.txid === _hb._pinnedTxid);
                    var inLinZoom = !!(linFamZoom && blip.txid && linFamZoom.has(blip.txid));
                    var spotTierZoom = spotActiveZoom ? blipSpotlightTier(blip, spotBandZoom, spotXrayZoom, spotNextBlockZoom, nextBlockProjZoom) : 0;
                    var spotMatchZoom = spotTierZoom > 0;
                    var contestedFloorZoom = spotTierZoom === 1;
                    var dimmedZoom = (!!linFamZoom && !inLinZoom) || (spotActiveZoom && !isPinnedZoom && !inLinZoom && !spotMatchZoom);
                    var drawAlpha = isHoveredBlip
                        ? Math.min(1, bOpacity + 0.18)
                        : (contestedFloorZoom && !isPinnedZoom && !inLinZoom
                            ? 0.62
                            : (spotMatchZoom ? Math.max(bOpacity, 0.96) : bOpacity));
                    if (dimmedZoom) {
                        drawAlpha = Math.max(0.06, drawAlpha * 0.14);
                    }
                    if (!isHoveredBlip && nbTransZoom && !linFamZoom && !isPinnedZoom) {
                        var curTierZoom = dimmedZoom ? 0 : spotTierZoom;
                        var prevTierZoom = blipSpotlightTier(blip, spotBandZoom, spotXrayZoom, true, nbTransZoom.prev);
                        var dimZoomA = Math.max(0.06, bOpacity * 0.14);
                        var highZoomA = Math.max(bOpacity, 0.96);
                        var zWave = nextBlockEmberWave(Math.round((blip.x || 0) * 0.2) * 31 + Math.round(blip.stackY || 0));
                        if (prevTierZoom !== curTierZoom) {
                            var zEase = zWave === 0 ? nbTransZoom.w0 : (zWave === 1 ? nbTransZoom.w1 : nbTransZoom.w2);
                            drawAlpha = evalNextBlockFadeAlpha(prevTierZoom, curTierZoom, zEase, dimZoomA, 0.62, highZoomA);
                        } else if (nbTransZoom.olderPrev) {
                            var olderTierZoom = blipSpotlightTier(blip, spotBandZoom, spotXrayZoom, true, nbTransZoom.olderPrev);
                            if (olderTierZoom !== curTierZoom) {
                                var zOlderEase = zWave === 0 ? nbTransZoom.olderW0 : (zWave === 1 ? nbTransZoom.olderW1 : nbTransZoom.olderW2);
                                drawAlpha = evalNextBlockFadeAlpha(olderTierZoom, curTierZoom, zOlderEase, dimZoomA, 0.62, highZoomA);
                            }
                        }
                    }
                    drawAlpha *= rfZoom;
                    if (!dimmedZoom && spotMatchZoom && !linFamZoom && !isPinnedZoom) {
                        pushRect(_poolSpotHalos, rx, ry, rw, rh);
                    }
                    if (isHoveredBlip && zoom >= 5) {
                        var rgbParsed = parseRgbPrefix(brickBaseColor);
                        if (rgbParsed) {
                            ctx.fillStyle = 'rgba('
                                + Math.min(rgbParsed[0] + 24, 255) + ','
                                + Math.min(rgbParsed[1] + 24, 255) + ','
                                + Math.min(rgbParsed[2] + 24, 255) + ','
                                + drawAlpha + ')';
                        } else {
                            ctx.fillStyle = brickBaseColor + drawAlpha + ')';
                        }
                    } else {
                        ctx.fillStyle = brickBaseColor + drawAlpha + ')';
                    }

                    // No shadowBlur. The glow was the dominant render cost (an
                    // offscreen blur pass per brick per frame: the "lag on large
                    // flushes") and it bled across the gaps into a blob. Notables
                    // now stand out via size + colour + a crisp bright outline
                    // (below); normal bricks via colour + the inter-brick gap.
                    if (useRound) {
                        ctx.beginPath();
                        roundRect(ctx, rx, ry, rw, rh, cornerR);
                        ctx.fill();
                    } else {
                        ctx.fillRect(rx, ry, rw, rh);
                    }
                    if (zoom >= 5 && rh > 6 && rw > 5 && (!dimmedZoom || drawAlpha > 0.20)) {
                        var bevelFade = Math.min(1, (zoom - 5) / 1.5);
                        var bevPad = useRound ? Math.max(1, cornerR * 0.65) : 0;
                        var bevW = rw - bevPad * 2;
                        if (bevW > 1 && bevelFade > 0.02) {
                            ctx.fillStyle = 'rgba(255, 255, 255, ' + (0.16 * bevelFade * drawAlpha).toFixed(3) + ')';
                            ctx.fillRect(rx + bevPad, ry + 0.5, bevW, 1.25);
                            ctx.fillStyle = 'rgba(0, 0, 0, ' + (0.20 * bevelFade * drawAlpha).toFixed(3) + ')';
                            ctx.fillRect(rx + bevPad, ry + rh - 1.75, bevW, 1.25);
                        }
                    }
                    // Notable txs: smoothly fade in a crisp >= 2px rounded platinum frame
                    // above 4x zoom (keeps overview/mid zoom pure & shimmer-free).
                    if (blip.notableType && !dimmedZoom) {
                        ctx.shadowBlur = 0;
                        var notFrameFade = Math.min(1, (zoom - 4) / 1.5);
                        if (notFrameFade > 0.02) {
                            var notLw = Math.max(2.0, Math.min(2.6, zoom * 0.36));
                            var notIns = notLw / 2;
                            ctx.strokeStyle = NOTABLE_FRAME_STROKE + (0.85 * notFrameFade).toFixed(3) + ')';
                            ctx.lineWidth = notLw;
                            if (useRound) {
                                ctx.beginPath();
                                roundRect(ctx, rx + notIns, ry + notIns, Math.max(0.5, rw - notLw), Math.max(0.5, rh - notLw), Math.max(cornerR - notIns, 0));
                                ctx.stroke();
                            } else {
                                ctx.strokeRect(rx + notIns, ry + notIns, Math.max(0.5, rw - notLw), Math.max(0.5, rh - notLw));
                            }
                        }
                    }
                    ctx.shadowBlur = 0;

                    // Outline at 4x+ zoom: subtle dashed slate outline for fee-pending bricks,
                    // crisp dark outline for priced bricks (suppressed when dimmed by spotlight).
                    if (!dimmedZoom && zoom >= 4 && !blip.notableType) {
                        if (blip.feePending) {
                            ctx.save();
                            var pendLw = Math.max(1, lw);
                            var pendIns = pendLw / 2;
                            ctx.strokeStyle = 'rgba(148, 163, 184, 0.75)';
                            ctx.lineWidth = pendLw;
                            if (typeof ctx.setLineDash === 'function') {
                                ctx.setLineDash([Math.max(2, zoom * 0.35), Math.max(2, zoom * 0.25)]);
                            }
                            if (useRound) {
                                ctx.beginPath();
                                roundRect(ctx, rx + pendIns, ry + pendIns, Math.max(0.5, rw - pendLw), Math.max(0.5, rh - pendLw), Math.max(cornerR - pendIns, 0));
                                ctx.stroke();
                            } else {
                                ctx.strokeRect(rx + pendIns, ry + pendIns, Math.max(0.5, rw - pendLw), Math.max(0.5, rh - pendLw));
                            }
                            ctx.restore();
                        } else if (zoom > 4) {
                            var borderFade = Math.min(1, (zoom - 4) / 2.0);
                            if (borderFade > 0.02) {
                                ctx.lineWidth = lw;
                                var ins = lw / 2;
                                if (useRound) {
                                    ctx.strokeStyle = 'rgba(8, 15, 30, ' + (0.55 * borderFade).toFixed(3) + ')';
                                    ctx.beginPath();
                                    roundRect(ctx, rx + ins, ry + ins, rw - lw, rh - lw, Math.max(cornerR - ins, 0));
                                    ctx.stroke();
                                    // Darker bottom edge for shadow depth
                                    if (zoom > 8 && rh > 8) {
                                        ctx.strokeStyle = 'rgba(0, 0, 0, 0.35)';
                                        ctx.lineWidth = Math.min(lw + 0.5, 2.5);
                                        var botIns = ctx.lineWidth / 2;
                                        ctx.beginPath();
                                        ctx.moveTo(rx + cornerR, ry + rh - botIns);
                                        ctx.lineTo(rx + rw - cornerR, ry + rh - botIns);
                                        ctx.stroke();
                                        ctx.lineWidth = lw;
                                    }
                                } else {
                                    ctx.strokeStyle = 'rgba(8, 15, 30, ' + (0.55 * borderFade).toFixed(3) + ')';
                                    // Inset by half lineWidth so stroke stays inside the rect
                                    ctx.strokeRect(rx + ins, ry + ins, rw - lw, rh - lw);
                                }
                            }
                        }
                    }

                    // Relative live overpay cue (>= 4x next-block fee & >= 15 sat/vB):
                    // interior left-edge electric-yellow vertical stripe (orthogonal in
                    // both hue and orientation to Notable platinum frames & top crowns).
                    var opMultZoom = (!dimmedZoom && seg.x_end === null && !blip._confirmedHeight)
                        ? overpayMultiple(blip.feeRate, blip.feePending, _hb.nextBlockFee)
                        : 0;
                    var opStripeW = 0;
                    if (opMultZoom > 0 && rw >= 4 && rh >= 4) {
                        var opInset = blip.notableType ? Math.max(2.0, Math.min(3.0, zoom * 0.40)) : 1.0;
                        var opTopInset = blip.notableType ? Math.max(opInset + 2.0, Math.min(5.0, rh * 0.12)) : opInset;
                        opStripeW = Math.max(2.0, Math.min(3.5, rw * 0.05));
                        var opStripeH = rh - opTopInset - opInset;
                        if (opStripeH >= 2) {
                            ctx.fillStyle = OVERPAY_STRIPE_FILL + '0.94)';
                            ctx.fillRect(rx + opInset, ry + opTopInset, opStripeW, opStripeH);
                        }
                    }

                    // Steel accent ring on BIP-331 0-fee 1P1C package rescues when
                    // the Packages X-Ray pill (bit 11) is active at zoom >= 4.
                    if (!dimmedZoom && (spotXrayZoom & (1 << 11)) !== 0 && ((blip.flags || 0) & TX_PACKAGE_1P1C) !== 0) {
                        var pkgLw = Math.max(1.5, Math.min(2.5, zoom * 0.35));
                        var pkgIns = pkgLw / 2;
                        ctx.strokeStyle = 'rgba(91, 160, 207, 0.95)';
                        ctx.lineWidth = pkgLw;
                        if (useRound) {
                            ctx.beginPath();
                            roundRect(ctx, rx + pkgIns, ry + pkgIns, Math.max(0.5, rw - pkgLw), Math.max(0.5, rh - pkgLw), Math.max(cornerR - pkgIns, 0));
                            ctx.stroke();
                        } else {
                            ctx.strokeRect(rx + pkgIns, ry + pkgIns, Math.max(0.5, rw - pkgLw), Math.max(0.5, rh - pkgLw));
                        }
                    }

                    // Brief crisp top-edge glint right as a falling brick lands on its stack
                    if (landingFlash > 0.02 && rw > 4 && rh > 3) {
                        ctx.save();
                        ctx.strokeStyle = 'rgba(255, 255, 255, ' + (landingFlash * 0.55).toFixed(3) + ')';
                        ctx.lineWidth = 1.5;
                        if (useRound) {
                            ctx.beginPath();
                            roundRect(ctx, rx + 0.75, ry + 0.75, Math.max(0.5, rw - 1.5), Math.max(0.5, rh - 1.5), Math.max(cornerR - 0.75, 0));
                            ctx.stroke();
                        } else {
                            ctx.strokeRect(rx + 0.75, ry + 0.75, Math.max(0.5, rw - 1.5), Math.max(0.5, rh - 1.5));
                        }
                        ctx.restore();
                    }

                    // Tactile hover border + soft fee-color glow on the hovered brick
                    if (isHoveredBlip && (!_hb._pinnedTxid || blip.txid !== _hb._pinnedTxid)) {
                        ctx.save();
                        ctx.strokeStyle = 'rgba(255, 255, 255, 0.92)';
                        ctx.lineWidth = Math.max(1.5, Math.min(2.2, zoom * 0.2));
                        ctx.shadowColor = brickBaseColor + '0.85)';
                        ctx.shadowBlur = 10;
                        if (useRound) {
                            ctx.beginPath();
                            roundRect(ctx, rx - 0.75, ry - 0.75, rw + 1.5, rh + 1.5, cornerR + 0.75);
                            ctx.stroke();
                        } else {
                            ctx.strokeRect(rx - 0.75, ry - 0.75, rw + 1.5, rh + 1.5);
                        }
                        ctx.restore();
                    }

                    // At zoom >= 5: show fee rate + value on brick face (sized to fit +
                    // maxWidth clamp instead of per-brick ctx.clip() stencil masks).
                    if (!dimmedZoom && zoom >= 5 && rw > 20 && rh > 11) {
                        var padX = Math.max(3, Math.min(6, rw * 0.07));
                        var leftPad = opStripeW > 0 ? Math.max(padX, opStripeW + (blip.notableType ? 4.5 : 3.5)) : padX;
                        var padY = Math.max(3, rh * 0.11);
                        var availW = Math.max(4, rw - leftPad - padX);
                        var badgeStr = (opMultZoom > 0 && rw >= 58 && rh >= 14) ? formatOverpayBadge(opMultZoom) : '';
                        var badgeFs = badgeStr ? Math.min(Math.floor(rh * 0.28), 10) : 0;
                        var badgeW = 0;
                        var badgeH = 0;
                        if (badgeStr && badgeFs >= 6) {
                            badgeW = Math.ceil(badgeStr.length * badgeFs * 0.66) + 6;
                            badgeH = badgeFs + 4;
                            if (availW - badgeW - 4 < 28) {
                                badgeStr = '';
                                badgeW = 0;
                            }
                        } else {
                            badgeStr = '';
                        }
                        var feeAvailW = badgeStr ? (availW - badgeW - 4) : availW;
                        var feeStr = blip.feePending
                            ? 'pending'
                            : (formatFeeRate(blip.feeRate) + ' s/vB');
                        // Monospace glyphs average ~0.63*fs wide; fit feeStr inside feeAvailW with zero right-edge clip.
                        var maxFsForWidth = Math.floor(feeAvailW / (Math.max(1, feeStr.length) * 0.64));
                        var fs = Math.min(Math.floor(rh * 0.34), maxFsForWidth, 13);
                        if (fs >= 5) {
                            // Fee rate text
                            ctx.font = 'bold ' + fs + 'px monospace';
                            ctx.textAlign = 'left';
                            ctx.textBaseline = 'top';
                            var textY = ry + padY;
                            // Dark text shadow for readability on any color
                            ctx.fillStyle = 'rgba(0,0,0,0.55)';
                            ctx.fillText(feeStr, rx + leftPad + 1, textY + 1, feeAvailW);
                            ctx.fillStyle = blip.feePending ? 'rgba(226,232,240,0.85)' : 'rgba(255,255,255,0.95)';
                            ctx.fillText(feeStr, rx + leftPad, textY, feeAvailW);

                            // Top-right relative overpay pill (e.g. "16×") when wide enough
                            if (badgeStr) {
                                var bxBadge = rx + rw - padX - badgeW;
                                var byBadge = Math.max(ry + 2, textY - 1);
                                ctx.fillStyle = 'rgba(15, 23, 42, 0.72)';
                                ctx.beginPath();
                                roundRect(ctx, bxBadge, byBadge, badgeW, badgeH, 3);
                                ctx.fill();
                                ctx.font = 'bold ' + badgeFs + 'px monospace';
                                ctx.textAlign = 'center';
                                ctx.textBaseline = 'middle';
                                ctx.fillStyle = '#edc474';
                                ctx.fillText(badgeStr, bxBadge + badgeW * 0.5, byBadge + badgeH * 0.5 + 0.5);
                                ctx.textAlign = 'left';
                                ctx.textBaseline = 'top';
                            }

                            // Value text (second line)
                            if (rh > 23 && fs >= 6) {
                                var valText = '';
                                if (blip.value) {
                                    var btc = blip.value / 1e8;
                                    var valStr;
                                    if (btc >= 1.0)       valStr = btc.toFixed(2);
                                    else if (btc >= 0.01) valStr = btc.toFixed(4);
                                    else if (btc >= 0.001) valStr = btc.toFixed(5);
                                    else                  valStr = btc.toFixed(6);
                                    valText = '\u{20bf}' + valStr;
                                } else if (blip.vsize) {
                                    valText = Math.round(blip.vsize) + ' vB';
                                }
                                if (valText) {
                                    var maxValFs = Math.floor(availW / (valText.length * 0.64));
                                    var valFs = Math.min(fs - 1, maxValFs);
                                    if (valFs >= 5 && (textY + fs + Math.max(3, rh * 0.08) + valFs) <= (ry + rh - 1)) {
                                        ctx.font = valFs + 'px monospace';
                                        var valY = textY + fs + Math.max(3, rh * 0.08);
                                        ctx.fillStyle = 'rgba(0,0,0,0.45)';
                                        ctx.fillText(valText, rx + leftPad + 1, valY + 1, availW);
                                        ctx.fillStyle = 'rgba(255,255,255,0.8)';
                                        ctx.fillText(valText, rx + leftPad, valY, availW);
                                    }
                                }
                            }
                            ctx.textBaseline = 'alphabetic';
                        }
                    }

                    // Persistent highlight outline/ring around the currently pinned brick
                    // so it stays unmistakably identified even after the 5s search pulse fades.
                    if (_hb._pinnedTxid && blip.txid === _hb._pinnedTxid) {
                        ctx.save();
                        var pPad = Math.max(2, Math.min(4, zoom * 0.35));
                        var pLw = Math.max(2, Math.min(3.5, zoom * 0.3));
                        ctx.strokeStyle = '#ffffff';
                        ctx.lineWidth = pLw;
                        ctx.shadowColor = '#34b37a';
                        ctx.shadowBlur = 10;
                        if (useRound) {
                            ctx.beginPath();
                            roundRect(ctx, rx - pPad, ry - pPad, rw + pPad * 2, rh + pPad * 2, cornerR + pPad * 0.5);
                            ctx.stroke();
                        } else {
                            ctx.strokeRect(rx - pPad, ry - pPad, rw + pPad * 2, rh + pPad * 2);
                        }
                        ctx.strokeStyle = '#34b37a';
                        ctx.lineWidth = Math.max(1, pLw * 0.5);
                        ctx.shadowBlur = 0;
                        var outerPad = pPad + 1.5;
                        if (useRound) {
                            ctx.beginPath();
                            roundRect(ctx, rx - outerPad, ry - outerPad, rw + outerPad * 2, rh + outerPad * 2, cornerR + outerPad * 0.5);
                            ctx.stroke();
                        } else {
                            ctx.strokeRect(rx - outerPad, ry - outerPad, rw + outerPad * 2, rh + outerPad * 2);
                        }
                        ctx.restore();
                    }
            }
            ctx.shadowBlur = 0;
        }
        if (spotActiveZoom && !linFamZoom) {
            var zoomRf = seg._revealFade !== undefined ? seg._revealFade : 1;
            flushSpotlightHalos(ctx, _poolSpotHalos, spotBandZoom, spotXrayZoom, spotNextBlockZoom, zoomRf, 40);
        }
        } // end else (non-LOD per-blip draw)

        // Prune blips: never prune the live (open) flatline, nor a flatline sealed
        // by an unresolved pending_block or active reveal, so all mempool bricks
        // persist until harvested and carried forward. Only prune finished historical segments.
        var isLiveSeg = (seg.type === 'flatline') && (
            seg.x_end === null
            || !!seg._pendingForHash
            || (_hb._reveal && _hb._reveal.oldSeg === seg)
            || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === seg)
        );
        // Prune expired absorbing blips + particle arrays on sealed historical
        // flatlines once their ~6.5s shatter flight has finished (prevents
        // ~430k blips/day memory leak on sealed segments below MAX_BLIPS_PER_SEGMENT).
        // Live segments use the dedicated `else if (isLiveSeg && seg._hasAbsorbing)`
        // path below which maintains `_segIdx` and scrubs `_colBlips`.
        if (!isLiveSeg && seg._hasAbsorbing) {
            var stillAbsorbing = false;
            var hasExpiredAbsorbing = false;
            for (var abCheck = 0; abCheck < seg.blips.length; abCheck++) {
                var abb = seg.blips[abCheck];
                if (abb && abb.fadeStart > 0) {
                    if ((nowSec - abb.fadeStart) < 6.5) {
                        stillAbsorbing = true;
                    } else {
                        hasExpiredAbsorbing = true;
                    }
                }
            }
            if (hasExpiredAbsorbing) {
                seg._sortedByX = false;
                var keptAfterAbs = [];
                for (var abKeep = 0; abKeep < seg.blips.length; abKeep++) {
                    var abk = seg.blips[abKeep];
                    if (abk && abk.fadeStart > 0 && (nowSec - abk.fadeStart) >= 6.5) {
                        abk.particles = null;
                        abk._removed = true;
                        continue;
                    }
                    keptAfterAbs.push(abk);
                }
                seg.blips = keptAfterAbs;
            }
            if (!stillAbsorbing) {
                seg._hasAbsorbing = false;
            }
        }
        if (!isLiveSeg && seg.blips.length > MAX_BLIPS_PER_SEGMENT) {
            // This block reassigns/reorders seg.blips (the concat below is not
            // x-ordered), so invalidate the P3 sort cache, the next draw will
            // re-sort lazily before binary-searching.
            seg._sortedByX = false;
            var cutoff = nowSec;
            // Always remove faded absorption particles (after max ~6.01s flight finishes)
            seg.blips = seg.blips.filter(function(b) {
                if (b.fadeStart > 0) return (cutoff - b.fadeStart) < 6.5;
                return true;
            });
            // If still over cap, only remove blips behind the viewport left edge
            if (seg.blips.length > MAX_BLIPS_PER_SEGMENT) {
                var excess = seg.blips.length - MAX_BLIPS_PER_SEGMENT;
                var offscreen = [];
                var onscreen = [];
                for (var pi = 0; pi < seg.blips.length; pi++) {
                    var bx = /** @type {number} */ (seg.blips[pi].gridX || seg.blips[pi].x);
                    if (bx < viewLeft) {
                        offscreen.push(seg.blips[pi]);
                    } else {
                        onscreen.push(seg.blips[pi]);
                    }
                }
                if (offscreen.length >= excess) {
                    offscreen.sort(function(a, b) { return (b.timestamp || 0) - (a.timestamp || 0); });
                    seg.blips = onscreen.concat(offscreen.slice(0, offscreen.length - excess));
                }
            }
        } else if (isLiveSeg && seg._hasAbsorbing) {
            // Live segment: only scan/clean up faded absorption particles when
            // absorbing bricks actually exist (O(1) skip on 99.9% of frames).
            var cutoff2 = nowSec;
            var hasFaded = false;
            var anyStillAbsorbing = false;
            for (var fi = 0; fi < seg.blips.length; fi++) {
                var fbl = seg.blips[fi];
                if (fbl && fbl.fadeStart > 0) {
                    if ((cutoff2 - fbl.fadeStart) >= 6.5) hasFaded = true;
                    else anyStillAbsorbing = true;
                }
            }
            if (hasFaded) {
                var keptLive = [];
                var dirtyFadeCols = seg._colBlips ? new Set() : null;
                for (var fl = 0; fl < seg.blips.length; fl++) {
                    var lb = seg.blips[fl];
                    if (!lb || lb._removed) continue;
                    if (lb.fadeStart > 0 && (cutoff2 - lb.fadeStart) >= 6.5) {
                        lb._removed = true;
                        if (dirtyFadeCols && lb.gridX !== undefined) dirtyFadeCols.add(lb.gridX);
                        continue;
                    }
                    lb._segIdx = keptLive.length;
                    keptLive.push(lb);
                }
                seg.blips = keptLive;
                if (dirtyFadeCols && dirtyFadeCols.size > 0) {
                    dirtyFadeCols.forEach(function(fgx) {
                        var fcol = seg._colBlips.get(fgx);
                        if (!fcol) return;
                        var keptCol = [];
                        for (var fci = 0; fci < fcol.length; fci++) {
                            if (fcol[fci] && !fcol[fci]._removed) keptCol.push(fcol[fci]);
                        }
                        if (keptCol.length > 0) seg._colBlips.set(fgx, keptCol);
                        else seg._colBlips.delete(fgx);
                    });
                }
            }
            if (!anyStillAbsorbing) {
                seg._hasAbsorbing = false;
            }
        }
    }
}

// ── Pinned mempool lineage overlay (parents / children / directional arcs) ──
function drawPinnedLineageOverlay(ctx, _hb, w, h, baseline, now) {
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
