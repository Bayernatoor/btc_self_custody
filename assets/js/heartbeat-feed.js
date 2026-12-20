// heartbeat-feed.js: Whale Watch DOM feed builder (strictly node-based, zero innerHTML).

import { formatFeeRate, fmtBtc } from './heartbeat-timeline.js';
import { notableFlags } from './heartbeat-placement.js';

// ── Whale Watch Feed ──────────────────────────────────
var MAX_WHALE_ENTRIES = 100;

// Track seen txids to prevent duplicates when history replays + live arrives
window._seenNotableTxids = window._seenNotableTxids || new Set();

// One feed cell. The text is assigned as text and is never parsed as markup.
//
// This matters because `op_return_text` is bytes chosen by whoever broadcast
// the transaction: anyone willing to pay a fee decides what goes in it, and
// `notable.rs::extract_readable_text` admits anything 70% printable, which
// `<img src=x onerror=...>` satisfies comfortably. Building the row by string
// concatenation therefore turned a few hundred sats into script execution in
// every visitor's browser. The row is assembled from nodes so there is no
// markup for a payload to be part of.
function _feedSpan(className, text, title) {
    var el = document.createElement('span');
    el.className = className;
    el.textContent = text;
    if (title) el.title = title;
    return el;
}

// Build the feed row's cells and styling from a tx object.
// Accepts live booleans, persisted notable_type string, or CompactTx flags bitmask.
function _buildNotableRow(tx) {
    var flags = notableFlags(tx);
    var isWhale = flags.whale, isFeeOutlier = flags.feeOutlier,
        isConsolidation = flags.consolidation, isFanOut = flags.fanOut,
        isLargeInscription = flags.largeInscription,
        isOpReturnMsg = flags.opReturnMsg,
        isDormantCoin = flags.dormantCoin, isNonStandard = flags.nonStandard,
        isQuantumSafe = flags.quantumSafe, isTapscriptVm = flags.tapscriptVm;

    var btcVal = (tx.value || 0) / 100000000;
    var feeRate = tx.fee != null && tx.vsize ? formatFeeRate(tx.fee / tx.vsize) : '?';
    var timestamp = tx.first_seen || tx.timestamp || Math.floor(Date.now() / 1000);
    var time = new Date(timestamp * 1000).toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', second: '2-digit' });
    var txidShort = tx.txid ? tx.txid.substring(0, 12) + '...' : '?';
    var usdVal = Math.round(tx.value_usd || 0);
    var usdStr = usdVal > 0 ? '$' + usdVal.toLocaleString() : fmtBtc(btcVal) + ' BTC';
    var isConfirmed = !!tx.confirmed_height;
    var statusNode = isConfirmed
        ? _feedSpan('text-white/40 text-[10px] shrink-0', '\u2713', 'Confirmed')
        : null;

    var isNovelScript = flags.novelScript;
    var labelNodes, feedType;
    if (isQuantumSafe) {
        feedType = 'quantum_safe';
        labelNodes = isNovelScript
            ? [
                _feedSpan('px-1.5 py-0.5 rounded text-[10px] font-bold bg-safe-tint/10 text-safe-text border border-safe-tint/25 shrink-0', 'NEW SCRIPT', 'Rare or first-seen structural script template'),
                _feedSpan('text-info-text font-bold shrink-0', 'PQ SCRIPT'),
                _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
            ]
            : [
                _feedSpan('text-info-text font-bold shrink-0', 'PQ SCRIPT'),
                _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
            ];
    } else if (isTapscriptVm) {
        feedType = 'tapscript_vm';
        labelNodes = isNovelScript
            ? [
                _feedSpan('px-1.5 py-0.5 rounded text-[10px] font-bold bg-safe-tint/10 text-safe-text border border-safe-tint/25 shrink-0', 'NEW SCRIPT', 'Rare or first-seen structural script template'),
                _feedSpan('text-info-text font-bold shrink-0', 'BITVM / TAPSCRIPT'),
                _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
            ]
            : [
                _feedSpan('text-info-text font-bold shrink-0', 'BITVM / TAPSCRIPT'),
                _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
            ];
    } else if (isDormantCoin) {
        feedType = 'dormant_coin';
        labelNodes = [
            _feedSpan('text-caution-text font-bold shrink-0', 'DORMANT'),
            _feedSpan('font-mono tabular-nums text-caution-text shrink-0', fmtBtc(btcVal) + ' BTC')
        ];
    } else if (isNonStandard) {
        feedType = 'non_standard';
        labelNodes = [
            _feedSpan('text-alert-text font-bold shrink-0', 'NON-STD'),
            _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
        ];
    } else if (isWhale) {
        feedType = 'whale';
        labelNodes = [
            _feedSpan('text-[#f7931a] font-bold shrink-0', 'WHALE'),
            _feedSpan('font-mono tabular-nums text-[#f4a949] shrink-0', usdStr)
        ];
    } else if (isLargeInscription) {
        feedType = 'inscription';
        labelNodes = [
            _feedSpan('text-white/80 font-bold shrink-0', 'INSCRIPTION'),
            _feedSpan('font-mono tabular-nums text-white/50 shrink-0', fmtBtc(btcVal) + ' BTC')
        ];
    } else if (isConsolidation) {
        feedType = 'consolidation';
        var ioC = (tx.input_count || '?') + '->' + (tx.output_count || '?');
        labelNodes = [
            _feedSpan('text-white/80 font-bold shrink-0', 'CONSOL'),
            _feedSpan('font-mono tabular-nums text-white/50 shrink-0', ioC)
        ];
    } else if (isFanOut) {
        feedType = 'fan_out';
        var ioF = (tx.input_count || '?') + '->' + (tx.output_count || '?');
        labelNodes = [
            _feedSpan('text-info-text font-bold shrink-0', 'FAN-OUT'),
            _feedSpan('font-mono tabular-nums text-white/50 shrink-0', ioF)
        ];
    } else if (isFeeOutlier) {
        feedType = 'fee';
        labelNodes = [
            _feedSpan('text-alert-text font-bold shrink-0', 'FEE'),
            _feedSpan('font-mono tabular-nums text-white/50 shrink-0', feeRate + ' sat/vB')
        ];
    } else if (isOpReturnMsg) {
        feedType = 'op_return';
        // The only branch carrying bytes an outsider chose. The full message is
        // the title and the first 30 characters are the visible text; both are
        // set as text, so neither can introduce markup.
        var fullMsg = tx.op_return_text || '';
        labelNodes = [
            _feedSpan('text-caution-text font-bold shrink-0', 'MSG'),
            _feedSpan('text-white/75 min-w-0 truncate flex-1 sm:flex-none sm:max-w-[240px]',
                      fullMsg.substring(0, 30), fullMsg)
        ];
    } else {
        feedType = 'other';
        labelNodes = [_feedSpan('text-white/50 font-bold shrink-0', 'NOTABLE')];
    }

    return {
        labelNodes: labelNodes,
        feedType: feedType,
        txidShort: txidShort,
        time: time,
        statusNode: statusNode
    };
}

window._notableFeed = function(tx, opts) {
    var panel = document.getElementById('whale-feed-panel');
    var list = document.getElementById('whale-feed-list');
    if (!panel || !list) return;

    var txid = tx.txid || '';
    if (!txid) return;

    // Dedup: skip if we've already rendered this txid
    if (window._seenNotableTxids.has(txid)) return;
    window._seenNotableTxids.add(txid);

    // Show panel on first notable tx
    panel.classList.remove('hidden');

    // Remove placeholder (use explicit attribute, not fragile .italic class)
    var placeholder = list.querySelector('[data-placeholder]');
    if (placeholder) placeholder.remove();

    var built = _buildNotableRow(tx);

    var row = document.createElement('div');
    var appendMode = opts && opts.append;
    row.className = 'flex items-center gap-2 sm:gap-3 px-3 sm:px-4 py-2 border-b border-white/5 text-[11px] sm:text-xs min-w-0'
        + (appendMode ? '' : ' opacity-0');
    if (!appendMode) row.style.animation = 'fadeinone 0.5s ease forwards';
    row.dataset.type = built.feedType;
    row.dataset.txid = txid;

    for (var i = 0; i < built.labelNodes.length; i++) {
        row.appendChild(built.labelNodes[i]);
    }
    if (built.statusNode) row.appendChild(built.statusNode);

    // `txid` reaches the DOM through dataset rather than an attribute written
    // into a markup string, so a txid that is not the hex we expect cannot
    // break out of the attribute.
    var txSpan = _feedSpan(
        'font-mono text-white/30 hover:text-[#f7931a] transition-colors cursor-pointer',
        built.txidShort);
    txSpan.dataset.txidLink = txid;
    row.appendChild(txSpan);

    row.appendChild(_feedSpan('font-mono tabular-nums text-white/20 ml-auto shrink-0', built.time));

    // Click txid to open live PinnedTxPanel (or fallback detail modal)
    if (txSpan) {
        txSpan.addEventListener('click', function() {
            if (typeof window.__hbSelectTx === 'function') {
                window.__hbSelectTx(txid);
            } else if (window.showTxDetail) {
                window.showTxDetail(txid, {
                    fee: tx.fee != null ? tx.fee : null,
                    vsize: tx.vsize != null ? tx.vsize : null,
                    feeRate: tx.fee != null && tx.vsize ? tx.fee / tx.vsize : null,
                    value: tx.value != null ? tx.value : null,
                    firstSeen: tx.first_seen || tx.timestamp || null
                });
            }
        });
    }

    // Append mode for history (preserve chronological order),
    // prepend mode for live (newest first)
    if (appendMode) {
        list.appendChild(row);
    } else {
        list.insertBefore(row, list.firstChild);
    }

    // Cap entries
    while (list.children.length > MAX_WHALE_ENTRIES) {
        var removed = /** @type {HTMLElement} */ (list.lastChild);
        if (removed && removed.dataset && removed.dataset.txid) {
            window._seenNotableTxids.delete(removed.dataset.txid);
        }
        list.removeChild(removed);
    }

    // Apply active filter to new row
    var activeFilter = window._notableFilter || 'all';
    if (activeFilter !== 'all' && row.dataset.type !== activeFilter) {
        row.style.display = 'none';
    }
};

// Filter notable feed by type
window._notableFilter = 'all';
// Color map per filter type (matches blip colors)
var _filterColors = {
    'all': '255,255,255',
    'whale': '247,147,26',
    'dormant_coin': '229,184,59',
    'non_standard': '217,99,99',
    'quantum_safe': '59,150,200',
    'tapscript_vm': '155,109,224',
    'inscription': '209,107,156',
    'consolidation': '120,143,212',
    'fan_out': '91,160,207',
    'fee': '217,99,99',
    'op_return': '232,100,58'
};

window._filterNotable = function(filter) {
    window._notableFilter = filter;
    var list = document.getElementById('whale-feed-list');
    if (!list) return;

    // Update button styles: active uses type-colored background at 20% opacity
    var btns = document.querySelectorAll('[id^="whale-filter-"]');
    for (var bi = 0; bi < btns.length; bi++) {
        var btnEl = /** @type {HTMLElement} */ (btns[bi]);
        var btnFilter = btnEl.id.replace('whale-filter-', '');
        var rgb = _filterColors[btnFilter] || '255,255,255';
        if (btnFilter === filter) {
            btnEl.style.background = 'rgba(' + rgb + ',0.2)';
            btnEl.style.borderColor = 'rgba(' + rgb + ',0.5)';
            btnEl.style.opacity = '1';
        } else {
            btnEl.style.background = 'transparent';
            btnEl.style.borderColor = 'rgba(255,255,255,0.08)';
            btnEl.style.opacity = '0.7';
        }
    }

    // Show/hide rows
    var rows = /** @type {HTMLCollectionOf<HTMLElement>} */ (list.children);
    for (var i = 0; i < rows.length; i++) {
        var rowType = rows[i].dataset.type;
        if (!rowType) continue;
        rows[i].style.display = (filter === 'all' || rowType === filter) ? '' : 'none';
    }
};
