// Regression gate for Heartbeat in-flight brick reconciliation across chunked
// post-block carry, cinematic block reveals, and hidden-tab recovery.
//
//   node scripts/test-heartbeat-carry.mjs
//
// Drives the real assets/js ES modules under a minimal DOM + controllable rAF
// shim (same pattern as test-heartbeat-feed-escaping.mjs and probe-js-modules.mjs).

import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const noop = () => {};
const makeEl = () => ({
    style: {},
    dataset: {},
    classList: { add: noop, remove: noop, toggle: noop, contains: () => false },
    appendChild: noop,
    removeChild: noop,
    addEventListener: noop,
    removeEventListener: noop,
    setAttribute: noop,
    getAttribute: () => null,
    remove: noop,
    focus: noop,
    click: noop,
    querySelector: () => null,
    querySelectorAll: () => [],
    getBoundingClientRect: () => ({ width: 0, height: 0, top: 0, left: 0 }),
    insertAdjacentHTML: noop,
    scrollIntoView: noop,
    getContext: () => null,
});

// Controllable rAF queue so chunked placement and reveal beats can be stepped.
const rafQueue = [];
let rafId = 0;
const requestAnimationFrame = (cb) => {
    rafId += 1;
    rafQueue.push([rafId, cb]);
    return rafId;
};
const cancelAnimationFrame = (id) => {
    const i = rafQueue.findIndex(([q]) => q === id);
    if (i >= 0) rafQueue.splice(i, 1);
};
function drainRafs(maxSteps = 50) {
    let steps = 0;
    while (rafQueue.length > 0 && steps < maxSteps) {
        const [, cb] = rafQueue.shift();
        cb(Date.now());
        steps += 1;
    }
}

globalThis.requestAnimationFrame = requestAnimationFrame;
globalThis.cancelAnimationFrame = cancelAnimationFrame;
globalThis.window = {
    addEventListener: noop,
    removeEventListener: noop,
    devicePixelRatio: 1,
    innerWidth: 1200,
    innerHeight: 800,
    location: { href: 'http://localhost/', search: '', hostname: 'localhost' },
    matchMedia: () => ({ matches: false, addEventListener: noop }),
    requestAnimationFrame,
    cancelAnimationFrame,
    setTimeout: noop,
    clearTimeout: noop,
    setInterval: noop,
    clearInterval: noop,
    getComputedStyle: () => ({ getPropertyValue: () => '' }),
};
globalThis.document = {
    addEventListener: noop,
    removeEventListener: noop,
    readyState: 'complete',
    hidden: false,
    fullscreenElement: null,
    fullscreenEnabled: false,
    webkitFullscreenElement: null,
    webkitFullscreenEnabled: false,
    createElement: makeEl,
    createDocumentFragment: makeEl,
    getElementById: () => null,
    querySelector: () => null,
    querySelectorAll: () => [],
    body: makeEl(),
    documentElement: makeEl(),
};
Object.defineProperty(globalThis, 'navigator', {
    value: { clipboard: { writeText: () => Promise.resolve() }, userAgent: 'test-heartbeat-carry' },
    configurable: true,
});
globalThis.localStorage = { getItem: () => null, setItem: noop, removeItem: noop };
globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
globalThis.EventSource = class { constructor() {} close() {} addEventListener() {} };
globalThis.AudioContext = class { constructor() {} createGain() { return { connect: noop, gain: {} }; } };
globalThis.performance = globalThis.performance || { now: () => Date.now() };

const modUrl = (name) => pathToFileURL(resolve('assets/js', name)).href;
const state = await import(modUrl('heartbeat-state.js'));
const timeline = await import(modUrl('heartbeat-timeline.js'));
const blips = await import(modUrl('heartbeat-blips.js'));
const interaction = await import(modUrl('heartbeat-interaction.js'));
const sse = await import(modUrl('heartbeat-sse.js'));
const render = await import(modUrl('heartbeat-render.js'));
const vitals = await import(modUrl('heartbeat-vitals.js'));
const hbMain = await import(modUrl('heartbeat.js'));

const failures = [];
let passed = 0;

function assert(cond, msg) {
    if (!cond) throw new Error(msg);
}

function runScenario(name, fn) {
    rafQueue.length = 0;
    document.hidden = false;
    try {
        fn();
        passed += 1;
        console.log(`PASS  ${name}`);
    } catch (e) {
        failures.push(`${name}: ${e.message}`);
        console.error(`FAIL  ${name}: ${e.message}`);
    }
}

function txid(n) {
    return n.toString(16).padStart(8, '0').repeat(8);
}

function resetState(overrides = {}) {
    const liveSeg = timeline.createFlatlineSegment(0, null);
    state.setState(Object.assign({
        timeline: [liveSeg],
        virtualX: 0,
        zoom: 1,
        minZoom: 0.03,
        maxZoom: 50,
        width: 1200,
        height: 400,
        viewOffset: 0,
        viewOffsetY: 0,
        autoFollow: false,
        paused: false,
        isDragging: false,
        _pinching: false,
        lastBlockTime: Math.floor(Date.now() / 1000) - 300,
        recentBlocks: [],
        currentColor: '#00e676',
        _v2ConnState: 'live',
        _lastSseEventTs: Date.now() / 1000,
        _pendingAdds: new Map(),
        _txBatchQueue: new Map(),
        _removedTxids: new Set(),
        _exactConfirmedByHash: new Map(),
        _hiddenTxMap: new Map(),
        _deferredDetails: new Map(),
        _pendingCarryByTxid: null,
        _revealEnabled: false,
    }, overrides));
    return state.getState();
}

function installTxs(count, pending = false) {
    const transactions = [];
    for (let i = 0; i < count; i++) {
        if (pending) {
            transactions.push([txid(i), 1700000000 + i, null, null, 500000, 0, '', 0]);
        } else {
            transactions.push([txid(i), 1700000000 + i, 1000, 200, 500000, 0, '', 0]);
        }
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions,
        recent_blocks: [],
        pending_blocks: [],
        coverage: { status: 'complete' },
    }), false);
    drainRafs();
}

// ── Scenario 1: membership_remove during chunked post-block carry ────────────
runScenario('1. membership_remove during chunked post-block carry -> zero ghost brick', () => {
    const N = 6000; // > CARRY_CHUNK (4000) so carry spans multiple rAF chunks
    const victim = txid(5999);
    resetState({ _revealEnabled: false, autoFollow: false });
    installTxs(N, false);

    sse.processLiveBlock({
        hash: '11'.repeat(32),
        height: 900001,
        timestamp: Math.floor(Date.now() / 1000),
        tx_count: 10,
        total_fees: 1000000,
        size: 1000000,
        weight: 4000000,
    });

    const sMid = state.getState();
    const midSeg = sMid.timeline[sMid.timeline.length - 1];
    assert(rafQueue.length > 0, 'carry should be mid-flight across rAF chunks');
    assert(!midSeg._blipsByTxid.has(victim), 'victim should still be waiting in carry chunk');
    assert(sMid._pendingCarryByTxid && sMid._pendingCarryByTxid.has(victim),
        'victim should be indexed in _pendingCarryByTxid');

    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_remove', txids: [victim] }));
    assert(sMid._removedTxids.has(victim), 'victim should be recorded in _removedTxids while carry is active');

    drainRafs();

    const sEnd = state.getState();
    const finalSeg = sEnd.timeline[sEnd.timeline.length - 1];
    assert(!finalSeg._blipsByTxid.has(victim), 'removed victim resurrected in _blipsByTxid');
    assert(!finalSeg.blips.some((b) => b.txid === victim && !b._removed),
        'removed victim resurrected in seg.blips');
    assert(sEnd._pendingCarryByTxid === null, '_pendingCarryByTxid should be cleared after carry');
    assert(sEnd._removedTxids.size === 0, '_removedTxids should clear once idle');
});

// ── Scenario 2: tx_details during chunked post-block carry ───────────────────
runScenario('2. tx_details during chunked post-block carry -> upgrades fee/colour & preserves value', () => {
    const N = 6000;
    const victim = txid(5999);
    resetState({ _revealEnabled: false, autoFollow: false });
    installTxs(N, true); // feePending = true, value = 500000

    sse.processLiveBlock({
        hash: '22'.repeat(32),
        height: 900002,
        timestamp: Math.floor(Date.now() / 1000),
        tx_count: 10,
        total_fees: 1000000,
        size: 1000000,
        weight: 4000000,
    });

    assert(rafQueue.length > 0, 'carry should be mid-flight');

    // Reconcile hydration can deliver value: null alongside real fee & vsize.
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details',
        tx: [victim, 1700005999, 50000, 200, null, 0, '', 0],
    }));

    drainRafs();

    const finalSeg = state.getState().timeline[state.getState().timeline.length - 1];
    const upgraded = finalSeg._blipsByTxid.get(victim);
    assert(upgraded, 'victim brick should exist after carry');
    assert(!upgraded.feePending, 'brick stayed feePending=true after mid-carry tx_details');
    assert(upgraded.fee === 50000, `expected fee 50000, got ${upgraded.fee}`);
    assert(upgraded.feeRate === 250, `expected feeRate 250, got ${upgraded.feeRate}`);
    assert(upgraded.color === timeline.feeRateColor(250), `expected crimson fee color, got ${upgraded.color}`);
    assert(upgraded.value === 500000, `expected known value 500000 preserved when tx_details had null, got ${upgraded.value}`);
});

// ── Scenario 3: block_inclusion during chunked post-block carry ──────────────
runScenario('3. block_inclusion during chunked post-block carry -> mined tx never resurrects', () => {
    const N = 6000;
    const victim = txid(5999);
    const HASH = '33'.repeat(32);
    resetState({ _revealEnabled: false, autoFollow: false });
    installTxs(N, false);

    sse.processLiveBlock({
        hash: HASH,
        height: 900003,
        timestamp: Math.floor(Date.now() / 1000),
        tx_count: 10,
        total_fees: 1000000,
        size: 1000000,
        weight: 4000000,
    });

    assert(rafQueue.length > 0, 'carry should be mid-flight');
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion',
        hash: HASH,
        height: 900003,
        confirmed_txids: [victim],
    }));

    drainRafs();

    const finalSeg = state.getState().timeline[state.getState().timeline.length - 1];
    const ghost = finalSeg._blipsByTxid.get(victim);
    assert(!ghost, 'mined tx resurrected in _blipsByTxid after carry completed');
    assert(!finalSeg.blips.some((b) => b.txid === victim && !b._removed && b.fadeStart === 0),
        'mined tx resurrected as live brick in seg.blips');
});

// ── Scenario 4: Server real ordering (block_observed -> block_inclusion -> block_details) ──
runScenario('4. block_observed -> block_inclusion -> block_details on LIVE follower -> reveal absorbs all mined bricks', () => {
    const HASH = '44'.repeat(32);
    const N = 100;
    const MINED = 40;
    resetState({
        virtualX: 400,
        zoom: 1.9,
        autoFollow: true,
        _revealEnabled: true,
    });
    installTxs(N, false);

    const mined = [];
    for (let i = 0; i < MINED; i++) mined.push(txid(i));
    const nowTs = Math.floor(Date.now() / 1000);

    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: HASH, observed_at: nowTs }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: HASH, height: 900004, confirmed_txids: mined }));

    let s = state.getState();
    let seg = s.timeline.find((t) => t._pendingForHash === HASH) || s.timeline[s.timeline.length - 1];
    assert(s.timeline.some((t) => t.type === 'pending_block' && t.hash === HASH),
        'block_observed should reserve a pending_block slot');
    const prematureShatter = seg.blips.filter((b) => b.fadeStart > 0).length;
    assert(prematureShatter === 0, `expected 0 premature shatters before spike exists, got ${prematureShatter}`);
    assert(seg._blipsByTxid.get(mined[0])._pendingInclusionHash === HASH,
        'mined brick should be tagged with _pendingInclusionHash');

    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details',
        hash: HASH,
        height: 900004,
        timestamp: nowTs,
        tx_count: 2000,
        total_fees: 5000000,
        size: 1200000,
        weight: 3900000,
        observed_at: nowTs,
    }));

    s = state.getState();
    assert(!!s._reveal, 'reveal should be armed after block_details');
    assert(s._reveal.confirmed.length === MINED,
        `expected ${MINED} bricks in reveal.confirmed, got ${s._reveal.confirmed.length}`);
    assert(s._reveal.leftovers.length === N - MINED,
        `expected ${N - MINED} bricks in reveal.leftovers, got ${s._reveal.leftovers.length}`);

    // Verify edge case: if a DIFFERENT block arrives before hashA's block_details,
    // pending-inclusion bricks for hashA are excluded from carriedLeftovers.
    const HASH_A = '4a'.repeat(32);
    const HASH_B = '4b'.repeat(32);
    resetState({ virtualX: 400, zoom: 1.9, autoFollow: true, _revealEnabled: true });
    installTxs(20, false);
    const minedA = [txid(0), txid(1), txid(2)];
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: HASH_A, height: 900010, confirmed_txids: minedA }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details',
        hash: HASH_B,
        height: 900011,
        timestamp: nowTs,
        tx_count: 100,
        total_fees: 1000000,
        size: 500000,
        weight: 2000000,
        observed_at: nowTs,
    }));
    const sDiff = state.getState();
    assert(!!sDiff._reveal, 'reveal should be armed for block B');
    for (const tid of minedA) {
        assert(!sDiff._reveal.leftovers.some((b) => b.txid === tid),
            `tx ${tid} confirmed in block A leaked into block B carriedLeftovers`);
    }
});

// ── Scenario 5: LIVE 6s reveal window (form + harvest beats) with interleaved effects ──
runScenario('5. LIVE reveal window (form & harvest beats) with membership_remove, tx_details, and block_inclusion', () => {
    const HASH = '55'.repeat(32);
    const N = 80;
    resetState({
        virtualX: 400,
        zoom: 1.9,
        autoFollow: true,
        _revealEnabled: true,
    });
    installTxs(N, true); // feePending = true, value = 500000

    const nowTs = Math.floor(Date.now() / 1000);
    // Block details arrives first -> reveal starts in 'form' beat with all N bricks in leftovers.
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details',
        hash: HASH,
        height: 900005,
        timestamp: nowTs,
        tx_count: 1000,
        total_fees: 3000000,
        size: 1000000,
        weight: 3500000,
        observed_at: nowTs,
    }));

    const s = state.getState();
    assert(s._reveal && s._reveal.phase === 'form', 'reveal should be in form beat');
    assert(s._reveal.leftovers.length === N, `expected ${N} leftovers initially`);

    const removedInForm = txid(1);
    const upgradedInForm = txid(2);
    const includedInForm = [txid(10), txid(11), txid(12)];
    const removedInHarvest = txid(3);
    const upgradedInHarvest = txid(4);
    const lateIncludedInHarvest = [txid(20), txid(21)];

    // Interleaved effects during 'form' beat (0..2.5s):
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_remove', txids: [removedInForm] }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details',
        tx: [upgradedInForm, 1700000002, 20000, 200, null, 0, '', 0], // 100 sat/vB, value: null
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion',
        hash: HASH,
        height: 900005,
        confirmed_txids: includedInForm,
    }));

    assert(!s._reveal.leftovers.some((b) => b.txid === removedInForm),
        'removedInForm must be filtered out of reveal.leftovers');
    assert(s._reveal.confirmed.length === includedInForm.length,
        `expected ${includedInForm.length} confirmed in form beat, got ${s._reveal.confirmed.length}`);

    // Advance into 'harvest' beat (2.5..6.0s): mark harvested like startRevealHarvest does.
    s._reveal.phase = 'harvest';
    s._reveal.harvested = true;
    for (const b of s._reveal.confirmed) b.fadeStart = nowTs;

    // Interleaved effects during 'harvest' beat:
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_remove', txids: [removedInHarvest] }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details',
        tx: [upgradedInHarvest, 1700000004, 4000, 200, 750000, 0, '', 0], // 20 sat/vB, new value
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion',
        hash: HASH,
        height: 900005,
        confirmed_txids: lateIncludedInHarvest,
    }));

    // Queue a post-block arrival during the reveal to also test _carryEndX separation.
    const postBlockTx = txid(999);
    s._txBatchQueue.set(postBlockTx, {
        txid: postBlockTx,
        first_seen: nowTs - 10,
        fee: 2000,
        vsize: 200,
        value: 100000,
        flags: 0,
        op_return_text: '',
    });

    // Finalize reveal -> relays leftovers onto newSeg.
    window._hbEndReveal(true);
    drainRafs();

    const finalSeg = state.getState().timeline[state.getState().timeline.length - 1];
    assert(!finalSeg._blipsByTxid.has(removedInForm), 'removedInForm resurrected as ghost');
    assert(!finalSeg._blipsByTxid.has(removedInHarvest), 'removedInHarvest resurrected as ghost');
    for (const tid of includedInForm.concat(lateIncludedInHarvest)) {
        assert(!finalSeg._blipsByTxid.has(tid), `confirmed tx ${tid} resurrected as ghost on newSeg`);
    }

    const up1 = finalSeg._blipsByTxid.get(upgradedInForm);
    assert(up1 && !up1.feePending && up1.feeRate === 100 && up1.value === 500000,
        'upgradedInForm lost its fee/value update across reveal relay');

    const up2 = finalSeg._blipsByTxid.get(upgradedInHarvest);
    assert(up2 && !up2.feePending && up2.feeRate === 20 && up2.value === 750000,
        'upgradedInHarvest lost its fee/value update across reveal relay');

    const expectedRemaining = N - 2 - includedInForm.length - lateIncludedInHarvest.length;
    assert(finalSeg._blipsByTxid.size === expectedRemaining,
        `expected ${expectedRemaining} surviving bricks, got ${finalSeg._blipsByTxid.size}`);

    // Post-reveal flush must place post-block arrivals to the right of _carryEndX.
    assert(typeof finalSeg._carryEndX === 'number' && finalSeg._carryEndX > 0,
        '_carryEndX should be recorded on newSeg');
    state.getState().virtualX = finalSeg._carryEndX + 80;
    sse.flushTxBatch(Date.now());
    const postBlip = finalSeg._blipsByTxid.get(postBlockTx);
    assert(postBlip && postBlip.gridX >= finalSeg._carryEndX + 5,
        `post-block tx landed at ${postBlip ? postBlip.gridX : 'missing'}, expected >= ${finalSeg._carryEndX + 5}`);
});

// ── Scenario 6: Review polish & hidden-tab catch-up invariants ───────────────
runScenario('6. Polish invariants (stale badge, formatFeeRate, vbytes, future hit-test, fit unpin, hidden pre-block routing)', () => {
    // 6a. Stale connection badge
    const s = resetState({ _v2ConnState: 'live', _lastSseEventTs: Date.now() / 1000 - 120 });
    assert(window.getHeartbeatConnectionState() === 'stale',
        `expected stale after 120s silence, got ${window.getHeartbeatConnectionState()}`);
    s._lastSseEventTs = Date.now() / 1000;
    assert(window.getHeartbeatConnectionState() === 'live', 'expected live when fresh');

    // 6b. formatFeeRate(0) === '0.0'
    assert(timeline.formatFeeRate(0) === '0.0', `formatFeeRate(0) was ${timeline.formatFeeRate(0)}`);
    assert(timeline.formatFeeRate(0.25) === '0.25', `formatFeeRate(0.25) was ${timeline.formatFeeRate(0.25)}`);
    assert(timeline.formatFeeRate(12.34) === '12.3', `formatFeeRate(12.34) was ${timeline.formatFeeRate(12.34)}`);
    assert(timeline.formatFeeRate(null) === 'pending', `formatFeeRate(null) was ${timeline.formatFeeRate(null)}`);

    // 6c. metrics_updated reads nm.vbytes
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'metrics_updated',
        node_mempool: { tx_count: 5000, vbytes: 12345000, observed_at: 1700000000, stale: false },
    }));
    assert(Math.abs(s.mempoolMB - 12.345) < 1e-6, `expected mempoolMB 12.345, got ${s.mempoolMB}`);

    // 6d. Hit-testing skips future-timestamped bricks
    const seg = s.timeline[s.timeline.length - 1];
    const futureBlip = sse.buildBlip({ txid: txid(777), first_seen: 1700000000, fee: 1000, vsize: 200, value: 10000 }, 50, 50, 0, Date.now() / 1000 + 60, true);
    sse.registerBlipInSeg(seg, futureBlip);
    s.virtualX = 200;
    s.zoom = 5;
    assert(blips.blipAtVirtualX(50, 10) === null, 'blipAtVirtualX hit a future (un-dropped) brick');
    assert(blips.blipAtCanvasXY(blips.virtualToCanvas(50), 215, 220) === null, 'blipAtCanvasXY hit a future brick');

    // 6e. 'fit' clears pinned tx
    let clearCalled = 0;
    window.__hbClearPinnedTx = () => { clearCalled += 1; };
    s._pinnedTxid = txid(777);
    s._pinnedBlip = futureBlip;
    interaction.handleControlClick('fit');
    assert(s._pinnedTxid === null && s._pinnedBlip === null && clearCalled === 1,
        'fit control did not clear pinned tx state');

    // 6f. Hidden-tab single-block catch-up + pre-block _hiddenTxMap routing
    resetState({ virtualX: 200, zoom: 1.9, autoFollow: true, _revealEnabled: true });
    installTxs(10, false);
    const nowSec = Math.floor(Date.now() / 1000);
    const blkTs = nowSec - 30;
    const blkHash = '66'.repeat(32);
    const preConfirmed = txid(8001);
    const preUnconfirmed = txid(8002);
    const postHidden = txid(8003);

    document.hidden = true;
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: preConfirmed, first_seen: blkTs - 20 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: preUnconfirmed, first_seen: blkTs - 15 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: blkHash, height: 900006, confirmed_txids: [preConfirmed] }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: blkHash, height: 900006, timestamp: blkTs,
        tx_count: 500, total_fees: 2000000, size: 800000, weight: 3000000, observed_at: blkTs,
    }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: postHidden, first_seen: blkTs + 15 }));

    document.hidden = false;
    window._hbRecoverTimeline(60);
    drainRafs();

    const recSeg = state.getState().timeline[state.getState().timeline.length - 1];
    assert(!recSeg._blipsByTxid.has(preConfirmed), 'pre-block hidden confirmed tx should be dropped');
    const preBlip = recSeg._blipsByTxid.get(preUnconfirmed);
    const postBlip = recSeg._blipsByTxid.get(postHidden);
    assert(preBlip && !preBlip.isDrop, 'pre-block hidden unconfirmed tx should carry instantaneously (isDrop=false)');
    assert(postBlip && postBlip.gridX > recSeg._carryEndX,
        `post-block hidden tx (${postBlip ? postBlip.gridX : 'missing'}) should sit past carryEndX (${recSeg._carryEndX})`);
    assert(preBlip.gridX <= recSeg._carryEndX,
        `pre-block hidden tx (${preBlip.gridX}) should sit inside carried backlog (<= ${recSeg._carryEndX})`);
});

// ── Scenario 7: Long (>5m) hidden tab without blocks -> no tower wall at 300s boundary ──
runScenario('7. Long (20m) hidden tab spreads arrivals across actual window with zero 300s boundary tower', () => {
    resetState({ virtualX: 500, zoom: 1.0, height: 600, autoFollow: true, _revealEnabled: true });
    const nowSec = Math.floor(Date.now() / 1000);
    const hiddenSecs = 1200; // 20 minutes (> 300s clamp!)

    document.hidden = true;
    for (let i = 0; i < 1200; i++) {
        const id = txid(20000 + i);
        const ts = nowSec - hiddenSecs + i;
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: ts }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, ts, 400, 200, 50000, 0, '', 0] }));
    }
    document.hidden = false;
    window._hbRecoverTimeline(hiddenSecs);

    const seg = state.getState().timeline[state.getState().timeline.length - 1];
    assert(seg._blipsByTxid.size === 1200, `expected all 1200 hidden txs placed, got ${seg._blipsByTxid.size}`);
    const colHeights = Object.values(seg._colHeights);
    const maxColH = Math.max(...colHeights);
    const colsUsed = colHeights.length;
    assert(colsUsed >= 250, `expected >=250 columns used across 20m gap, got ${colsUsed}`);
    assert(maxColH < 140, `300s boundary tower formed! maxColH=${Math.round(maxColH)}px`);
});

// ── Scenario 8: BlockObserved fast & 45s slow reveal, both arrival orders + reorg ──
runScenario('8. BlockObserved reserved slot (45s slow details, late inclusion, pending reorg, 0-leftover reveal)', () => {
    // 8a. Fixture A (976728-style 45s slow block_details):
    // Seed an older block #976727 + pre-block txs, reserve slot, receive 45s of
    // genuine post-block txs to the right of the pending slot, then resolve with block_details.
    const nowSec = Math.floor(Date.now() / 1000);
    const prevTs = nowSec - 2700; // 45m wait
    const HASH_PREV = '80'.repeat(32);
    const HASH_SLOW = '81'.repeat(32);
    resetState({
        virtualX: 200,
        zoom: 1.5,
        autoFollow: false,
        viewOffset: 10, // Inspecting older history to the left of preFlatline.x_end
        _revealEnabled: false,
    });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: HASH_PREV, height: 976727, timestamp: prevTs,
        tx_count: 1500, total_fees: 4000000, size: 1200000, weight: 3800000,
        inter_block_seconds: 600,
    }]), true);
    installTxs(40, false);

    const sA = state.getState();
    const olderBlock = sA.timeline.find((seg) => seg.type === 'block' && seg.height === 976727);
    assert(olderBlock, 'older block #976727 should exist');
    const olderStartBefore = olderBlock.x_start;
    const olderEndBefore = olderBlock.x_end;
    const preFlatline = sA.timeline[sA.timeline.length - 1];
    // Simulate a wide real-time live flatline before block_observed (e.g. 2000px > 672.5px)
    sA.virtualX = preFlatline.x_start + 2000;
    const inspectOffsetBefore = sA.viewOffset;

    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: HASH_SLOW, observed_at: nowSec - 45 }));
    const pendingSeg = sA.timeline.find((seg) => seg.type === 'pending_block' && seg.hash === HASH_SLOW);
    assert(pendingSeg, 'pending_block segment should be reserved on block_observed');
    assert(preFlatline._pendingForHash === HASH_SLOW, 'preFlatline should be tagged with _pendingForHash');

    // Simulate 45s of genuine post-block arrivals landing to the RIGHT of pending_block
    const postFlatline = sA.timeline[sA.timeline.length - 1];
    assert(postFlatline.type === 'flatline' && postFlatline.x_start === pendingSeg.x_end,
        'open postFlatline should start immediately at pendingSeg.x_end');
    sA.virtualX = postFlatline.x_start + 45 * state.FLATLINE_PX_PER_SEC;
    const postIds = [txid(81001), txid(81002), txid(81003)];
    for (let i = 0; i < postIds.length; i++) {
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: postIds[i], first_seen: nowSec - 30 + i }));
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'tx_details', tx: [postIds[i], nowSec - 30 + i, 2000, 200, 100000, 0, '', 0],
        }));
    }
    sse.flushTxBatch(Date.now());
    for (const pid of postIds) {
        const pb = postFlatline._blipsByTxid.get(pid);
        assert(pb && pb.gridX >= pendingSeg.x_end, `post-block tx ${pid} must land to the right of pending_block`);
    }

    // Check offscreen & focus helpers while pending_block is active
    sA.viewOffset = pendingSeg.x_end + 100;
    assert(window.hbV2IsPendingSlotOffscreen(HASH_SLOW) === true, 'pending slot should report offscreen when left of viewOffset');
    assert(window.hbV2FocusPendingSlot(HASH_SLOW) === true, 'hbV2FocusPendingSlot should find and focus the pending slot');
    assert(window.hbV2IsPendingSlotOffscreen(HASH_SLOW) === false, 'pending slot should be onscreen after focusing');
    // Restore inspecting viewOffset to older history to verify camera invariance across compression
    sA.autoFollow = false;
    sA.viewOffset = inspectOffsetBefore;

    // Now block_details arrives 45s later -> replaces pendingSeg in place & compresses preFlatline
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: HASH_SLOW, height: 976728, timestamp: nowSec,
        tx_count: 2500, total_fees: 8000000, size: 1500000, weight: 3950000,
    }));
    drainRafs();

    assert(!sA.timeline.some((seg) => seg.type === 'pending_block' && seg.hash === HASH_SLOW),
        'pending_block slot should be replaced once block_details arrives');
    const measuredBlock = sA.timeline.find((seg) => seg.type === 'block' && seg.height === 976728);
    assert(measuredBlock && measuredBlock.hash === HASH_SLOW, 'measured block #976728 should replace pending slot');
    assert(olderBlock.x_start === olderStartBefore && olderBlock.x_end === olderEndBefore,
        'compression must NEVER shift segments to the left of preFlatline');
    assert(sA.viewOffset === inspectOffsetBefore,
        'inspecting viewer looking at older history must stay frozen to the exact pixel');
    const expected45mW = timeline.historyFlatlineWidth(2700);
    assert(Math.abs((preFlatline.x_end - preFlatline.x_start) - expected45mW) < 0.01,
        `expected sealed preFlatline compressed to ${expected45mW}px, got ${preFlatline.x_end - preFlatline.x_start}`);
    assert(Math.abs(measuredBlock.x_start - preFlatline.x_end) < 0.01,
        'measuredBlock should sit seamlessly at compressed preFlatline.x_end');

    const finalLiveA = sA.timeline[sA.timeline.length - 1];
    assert(finalLiveA._blipsByTxid.size === 40 + postIds.length,
        `expected all 40 pre-block + ${postIds.length} post-block txs intact, got ${finalLiveA._blipsByTxid.size}`);
    for (const pid of postIds) {
        assert(finalLiveA._blipsByTxid.has(pid), `post-block tx ${pid} was lost during carry`);
    }

    // 8b. Fixture B (976726-style late block_inclusion 45s after block_details):
    const HASH_LATE = '82'.repeat(32);
    resetState({ virtualX: 300, zoom: 1.5, autoFollow: false, _revealEnabled: false });
    installTxs(30, false);
    const lateMined = [txid(0), txid(1), txid(2), txid(3), txid(4)];
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: HASH_LATE, observed_at: nowSec - 45 }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: HASH_LATE, height: 976726, timestamp: nowSec - 44,
        tx_count: 1000, total_fees: 2000000, size: 900000, weight: 3000000,
    }));
    drainRafs();
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion', hash: HASH_LATE, height: 976726, confirmed_txids: lateMined,
    }));
    const liveB = state.getState().timeline[state.getState().timeline.length - 1];
    for (const mid of lateMined) {
        assert(!liveB._blipsByTxid.has(mid), `late-included tx ${mid} remained as ghost in _blipsByTxid`);
        assert(!liveB.blips.some((b) => b.txid === mid && !b._removed && b.fadeStart === 0),
            `late-included tx ${mid} remained active in seg.blips`);
    }
    assert(liveB._blipsByTxid.size === 25, `expected 25 remaining bricks after late inclusion, got ${liveB._blipsByTxid.size}`);

    // 8c. block_disconnected on a pending_block slot merges adjacent flatlines with zero lost bricks:
    const HASH_ORPHAN = '83'.repeat(32);
    resetState({ virtualX: 200, zoom: 1.5, autoFollow: false, _revealEnabled: false });
    installTxs(15, false);
    const sC = state.getState();
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: HASH_ORPHAN, observed_at: nowSec }));
    const pendC = sC.timeline.find((seg) => seg.type === 'pending_block' && seg.hash === HASH_ORPHAN);
    const pendW = pendC.x_end - pendC.x_start;
    sC.virtualX += 50;
    const postOrphanTx = txid(83001);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: postOrphanTx, first_seen: nowSec }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details', tx: [postOrphanTx, nowSec, 1500, 200, 50000, 0, '', 0],
    }));
    sse.flushTxBatch(Date.now());
    const virtBeforeDisconnect = sC.virtualX;
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_disconnected', hash: HASH_ORPHAN }));
    assert(sC.timeline.length === 1 && sC.timeline[0].type === 'flatline' && sC.timeline[0].x_end === null,
        `expected merged single open flatline after pending disconnect, got ${sC.timeline.length} segments`);
    assert(sC.timeline[0]._blipsByTxid.size === 16,
        `expected all 15 pre + 1 post bricks preserved after merge, got ${sC.timeline[0]._blipsByTxid.size}`);
    assert(Math.abs(sC.virtualX - (virtBeforeDisconnect - pendW)) < 0.01,
        `expected virtualX shrunk by pendingWidth (${pendW}), got ${sC.virtualX} vs ${virtBeforeDisconnect - pendW}`);

    // 8d. 0-leftover reveal edge case still arms _reveal cleanly:
    const HASH_ZERO = '84'.repeat(32);
    resetState({ virtualX: 200, zoom: 1.5, autoFollow: true, _revealEnabled: true });
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: HASH_ZERO, height: 976730, timestamp: nowSec,
        tx_count: 1, total_fees: 0, size: 300, weight: 1000,
    }));
    const sZ = state.getState();
    assert(!!sZ._reveal && sZ._reveal.leftovers.length === 0,
        '0-leftover live block should still arm _reveal cleanly');
});

// ── Scenario 9: Exact inter_block_seconds (0s & negative MTP), progressive width & 7-stop wait color ──
runScenario('9. inter_block_seconds (0s & negative MTP), progressive compression & 7-stop waitColor', () => {
    assert(timeline.resolveInterBlockSeconds({ inter_block_seconds: 0 }) === 0, '0s must be preserved');
    assert(timeline.resolveInterBlockSeconds({ inter_block_seconds: -18 }) === -18, 'negative MTP delta must be preserved');
    assert(timeline.resolveInterBlockSeconds({}) === null, 'missing inter_block_seconds must resolve to null');

    // Q dip index in generatePQRST: 3 lead-in + 9 P-wave + 2 baseline + 4 Q-dip (pts[17] = qDepth)
    const pq0 = timeline.generatePQRST({ inter_block_seconds: 0, tx_count: 100, total_fees: 1000000, weight: 1000000 });
    const pqNeg = timeline.generatePQRST({ inter_block_seconds: -15, tx_count: 100, total_fees: 1000000, weight: 1000000 });
    const pq600 = timeline.generatePQRST({ inter_block_seconds: 600, tx_count: 100, total_fees: 1000000, weight: 1000000 });
    assert(pq0[17] === 8, `expected 0s Q dip = 8, got ${pq0[17]} (not fake 600s = 28)`);
    assert(pqNeg[17] === 8, `expected negative MTP Q dip = 8, got ${pqNeg[17]}`);
    assert(Math.abs(pq600[17] - 28) < 1e-6, `expected 600s Q dip = 28, got ${pq600[17]}`);

    const seg0 = timeline.createBlockSegment({ inter_block_seconds: 0, height: 1, tx_count: 1, total_fees: 0, weight: 1000 }, 0);
    const segNeg = timeline.createBlockSegment({ inter_block_seconds: -9, height: 2, tx_count: 1, total_fees: 0, weight: 1000 }, 0);
    assert(seg0.inter_block_seconds === 0, `createBlockSegment must preserve 0, got ${seg0.inter_block_seconds}`);
    assert(segNeg.inter_block_seconds === -9, `createBlockSegment must preserve -9, got ${segNeg.inter_block_seconds}`);

    assert(timeline.formatDuration(0) === '0s', `formatDuration(0) was ${timeline.formatDuration(0)}`);
    assert(timeline.formatDuration(-12) === '-12s (MTP)', `formatDuration(-12) was ${timeline.formatDuration(-12)}`);
    assert(timeline.formatDuration(null) === 'unknown', `formatDuration(null) was ${timeline.formatDuration(null)}`);

    // Progressive width curve checkpoints (0m < 5m < 10m < 20m < 30m < 45m < 60m < 90m)
    const widths = [0, 300, 600, 1200, 1800, 2700, 3600, 5400].map((s) => timeline.historyFlatlineWidth(s));
    const expectedW = [10, 55, 100, 220, 380, 672.5, 1017.5, 1497.5];
    for (let i = 0; i < widths.length; i++) {
        assert(Math.abs(widths[i] - expectedW[i]) < 1e-6,
            `historyFlatlineWidth checkpoint ${i}: expected ${expectedW[i]}, got ${widths[i]}`);
        if (i > 0) assert(widths[i] > widths[i - 1], 'historyFlatlineWidth must strictly increase');
    }
    assert(timeline.historyFlatlineWidth(99999) === 1600, 'soft cap should be 1600px');
    assert(timeline.historyFlatlineWidth(null) === 60, 'unknown interval should use 60px neutral width (distinct from 600s = 100px)');

    // Progressive 7-stop waitColor ramp
    const c5 = timeline.waitColor(300);
    const c10 = timeline.waitColor(600);
    const c20 = timeline.waitColor(1200);
    const c30 = timeline.waitColor(1800);
    const c45 = timeline.waitColor(2700);
    const c60 = timeline.waitColor(3600);
    const c90 = timeline.waitColor(5400);
    assert(c5 === '#00e676' && c10 === '#38bdf8' && c20 === '#facc15' && c30 === '#f97316'
        && c45 === '#ff4500' && c60 === '#dc2626' && c90 === '#c026d3',
        `waitColor stops mismatch: ${[c5, c10, c20, c30, c45, c60, c90].join(', ')}`);
    assert(c30 !== c60 && c60 !== c90 && c30 !== c90, '30m, 60m, and 90m colors must be distinct');
    assert(timeline.buildFlatlineGradient(null, 0, 500, 3600) === c60,
        'buildFlatlineGradient should fall back to solid hex when ctx is unavailable');
});

// ── Scenario 10: Historical mode isolation & 1-click return to LIVE ──────────
runScenario('10. Historical mode isolation & 1-click return to LIVE', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const LIVE_H0 = 950000;
    const LIVE_H1 = 950001;
    resetState({ virtualX: 300, zoom: 1.9, autoFollow: true, _revealEnabled: false });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'a0'.repeat(32), height: LIVE_H0, timestamp: nowSec - 600,
        tx_count: 1000, total_fees: 2000000, size: 1000000, weight: 3000000,
        inter_block_seconds: 600,
    }]), true);
    installTxs(10, false);

    const modeEvents = [];
    window.__hbHistoryModeChange = (meta) => { modeEvents.push(meta); };

    // Build a 41-block historical window centered around #840000
    const histBlocks = [];
    for (let i = -20; i <= 20; i++) {
        histBlocks.push({
            hash: ('h' + (840000 + i).toString(16)).padEnd(64, '0'),
            height: 840000 + i,
            timestamp: 1713571767 + i * 600,
            tx_count: 3000,
            total_fees: 50000000,
            size: 1600000,
            weight: 3990000,
            inter_block_seconds: i === -20 ? null : 600,
        });
    }

    const entered = window.hbV2EnterHistoryMode(JSON.stringify({
        target_height: 840000,
        target_hash: histBlocks[20].hash,
        tip_height: LIVE_H0,
        blocks: histBlocks,
    }));
    assert(entered === true, 'hbV2EnterHistoryMode should return true');

    const s = state.getState();
    assert(s._viewMode === 'history', 'should be in history mode');
    assert(s.timeline.filter((seg) => seg.type === 'block').length === 41, 'should render 41 historical blocks');
    assert(s.timeline[s.timeline.length - 1].x_end !== null, 'history timeline must NOT have an open trailing live flatline');
    assert(s.timeline.some((seg) => seg._historyTarget && seg.height === 840000), 'target #840000 should be marked _historyTarget');

    const histTimelineRef = s.timeline;
    const histViewOffsetBefore = s.viewOffset;
    const histZoomBefore = s.zoom;
    const histLenBefore = s.timeline.length;

    // Receive live block_details + 300 live txs spread across 180s while browsing history!
    s._liveBackup.enteredAt = nowSec - 180;
    const liveDuringHistoryTx = txid(99001);
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: 'a1'.repeat(32), height: LIVE_H1, timestamp: nowSec - 120,
        tx_count: 1800, total_fees: 3500000, size: 1100000, weight: 3500000,
    }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: liveDuringHistoryTx, first_seen: nowSec - 10 }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details', tx: [liveDuringHistoryTx, nowSec - 10, 2500, 200, 200000, 0, '', 0],
    }));
    for (let hi = 0; hi < 300; hi++) {
        const htid = txid(99100 + hi);
        const hts = nowSec - 115 + Math.floor((hi / 300) * 110);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: htid, first_seen: hts }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [htid, hts, 800, 200, 50000, 0, '', hi + 1] }));
    }
    drainRafs();

    // Historical timeline & camera MUST be 100% undisturbed
    assert(s.timeline === histTimelineRef && s.timeline.length === histLenBefore,
        'live arrivals must NOT mutate the active historical timeline');
    assert(s.viewOffset === histViewOffsetBefore && s.zoom === histZoomBefore,
        'live arrivals must NOT disturb historical camera viewOffset/zoom');
    assert(!s.recentBlocks.some((rb) => rb.height === 840000),
        'recentBlocks must NOT be polluted by historical block #840000');
    assert(s.recentBlocks.some((rb) => rb.height === LIVE_H1),
        'recentBlocks should still record live block #950001');

    // 1-click return to LIVE
    const exited = window.hbV2ExitHistoryMode();
    assert(exited === true, 'hbV2ExitHistoryMode should return true');
    assert(s._viewMode === 'live' && s.autoFollow === true, 'should return to LIVE autoFollow');
    assert(s.timeline.some((seg) => seg.type === 'block' && seg.height === LIVE_H1),
        'restored live timeline must include block #950001 that arrived during history mode');
    const restoredLive = s.timeline[s.timeline.length - 1];
    assert(restoredLive._blipsByTxid.has(liveDuringHistoryTx),
        'restored live timeline must preserve live tx arrival from while browsing history');
    const maxHistoryExitH = Math.max(...Object.values(restoredLive._colHeights));
    assert(maxHistoryExitH <= 165,
        `returning from history mode stacked a skyscraper tower! maxColH=${Math.round(maxHistoryExitH)}px`);
    assert(modeEvents.length === 2 && modeEvents[1] === '',
        '__hbHistoryModeChange should fire with meta on enter and empty string on exit');
    window.__hbHistoryModeChange = undefined;
});

// ── Scenario 11: Rhythm strip post-block scrub & zero innerHTML ───────────────
runScenario('11. Rhythm strip dynamic slider sync, post-block scrub & zero innerHTML', () => {
    let innerHTMLCount = 0;
    const makeSafeDomEl = (tag) => {
        const el = {
            tagName: tag,
            type: '',
            value: '',
            max: '',
            style: {},
            children: [],
            _text: '',
            width: 0,
            height: 0,
            oninput: null,
            addEventListener: noop,
            getBoundingClientRect: () => ({ width: 600, height: 80, left: 0, top: 0 }),
            getContext: () => ({
                scale: noop, fillRect: noop, beginPath: noop, moveTo: noop, lineTo: noop,
                stroke: noop, fillText: noop,
                createLinearGradient: () => ({ addColorStop: noop }),
            }),
            appendChild(c) { this.children.push(c); return c; },
            removeChild(c) {
                const idx = this.children.indexOf(c);
                if (idx >= 0) this.children.splice(idx, 1);
                return c;
            },
        };
        Object.defineProperty(el, 'firstChild', { get() { return this.children[0] || null; } });
        Object.defineProperty(el, 'textContent', {
            get() { return this._text + this.children.map((c) => c.textContent).join(' '); },
            set(v) { this._text = String(v); },
        });
        Object.defineProperty(el, 'innerHTML', {
            get() { return ''; },
            set() { innerHTMLCount += 1; throw new Error('innerHTML assigned in rhythm strip!'); },
        });
        return el;
    };

    const canvasEl = makeSafeDomEl('canvas');
    const sliderEl = makeSafeDomEl('input');
    const detailEl = makeSafeDomEl('div');
    const origGetById = document.getElementById;
    const origCreateEl = document.createElement;
    document.getElementById = (id) => {
        if (id === 'rhythm-strip-canvas') return canvasEl;
        if (id === 'rhythm-strip-slider') return sliderEl;
        if (id === 'rhythm-strip-detail') return detailEl;
        return null;
    };
    document.createElement = makeSafeDomEl;

    try {
        const baseTs = 1760000000;
        const initialBlocks = [
            { height: 950001, timestamp: baseTs, tx_count: 1000, total_fees: 2000000, weight: 3000000, inter_block_seconds: 600 },
            { height: 950002, timestamp: baseTs, tx_count: 500, total_fees: 1000000, weight: 2000000, inter_block_seconds: 0 },
            { height: 950003, timestamp: baseTs + 3600, tx_count: 3500, total_fees: 9000000, weight: 3990000, inter_block_seconds: 3600 },
            { height: 950004, timestamp: baseTs + 4200, tx_count: 2000, total_fees: 4000000, weight: 3500000, inter_block_seconds: 600 },
            { height: 950005, timestamp: baseTs + 4800, tx_count: 1800, total_fees: 3000000, weight: 3200000, inter_block_seconds: 600 },
        ];
        vitals.renderRhythmStrip('rhythm-strip-canvas', JSON.stringify(initialBlocks));
        assert(canvasEl._rhythmBlocks.length === 5, 'canvas._rhythmBlocks should store 5 initial blocks');
        assert(sliderEl.max === '4' && sliderEl.value === '4',
            `expected slider max=4, value=4, got max=${sliderEl.max}, value=${sliderEl.value}`);

        // New block #950006 arrives -> re-render rhythm strip
        const updatedBlocks = initialBlocks.concat([{
            height: 950006, timestamp: baseTs + 5400, tx_count: 2200, total_fees: 5000000, weight: 3700000, inter_block_seconds: 600,
        }]);
        vitals.renderRhythmStrip('rhythm-strip-canvas', JSON.stringify(updatedBlocks));
        assert(canvasEl._rhythmBlocks.length === 6, 'canvas._rhythmBlocks should update to 6 blocks');
        assert(sliderEl.max === '5' && sliderEl.value === '5',
            `slider at previous max must advance to new max 5, got max=${sliderEl.max}, value=${sliderEl.value}`);
        assert(detailEl.textContent.includes('950,006') || detailEl.textContent.includes('950006'),
            `detail should show new tip #950006, got: ${detailEl.textContent}`);

        // Scrub to index 1 (0s wait block), then back to index 5 (new block #950006)
        sliderEl.value = '1';
        sliderEl.oninput();
        assert(detailEl.textContent.includes('0s wait'),
            `0s wait block must show "0s wait" (not fake 10m), got: ${detailEl.textContent}`);
        assert(canvasEl._rhythmBlocks.length === 6,
            'scrubbing must NOT revert canvas._rhythmBlocks to stale initial 5-block closure');

        sliderEl.value = '5';
        sliderEl.oninput();
        assert(detailEl.textContent.includes('950,006') || detailEl.textContent.includes('950006'),
            `scrubbing back to index 5 must still display #950006, got: ${detailEl.textContent}`);
        assert(innerHTMLCount === 0, 'innerHTML must NEVER be assigned in rhythm strip');
    } finally {
        document.getElementById = origGetById;
        document.createElement = origCreateEl;
    }
});

// ── Scenario 12: Large (>5000) mempool survives pending_block draw + resync & burst caps ──
runScenario('12. Large (>5k) mempool never prunes during pending_block, stays flush, and avoids resync/burst skyscrapers', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    resetState({
        virtualX: 500, zoom: 2.0, width: 1440, height: 800,
        autoFollow: true, _revealEnabled: true, lastBlockTime: nowSec - 1400,
    });
    const s = state.getState();
    const prevBlk = timeline.createBlockSegment({
        hash: 'a0'.repeat(32), height: 977402, timestamp: nowSec - 1400,
        tx_count: 3000, total_fees: 2000000, size: 1400000, weight: 3900000, inter_block_seconds: 300,
    }, 0);
    const openSeg = timeline.createFlatlineSegment(prevBlk.x_end, null);
    s.timeline = [prevBlk, openSeg];
    s.virtualX = prevBlk.x_end;

    // 12a. Install 6,500 txs (> MAX_BLIPS_PER_SEGMENT = 5000)
    const txTuples = [];
    for (let i = 0; i < 6500; i++) {
        txTuples.push([txid(300000 + i), nowSec - 6500 + i, 200, 200, 50000, 0, '', i + 1]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: txTuples, recent_blocks: [], pending_blocks: [],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), false);
    drainRafs();
    assert(openSeg.blips.length === 6500, `expected 6500 bricks before block, got ${openSeg.blips.length}`);

    // 12b. block_observed seals openSeg -> drawFlatlineSegment runs on sealed pending segment
    const H1 = 'f1'.repeat(32);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: H1, observed_at: nowSec }));
    assert(openSeg.x_end !== null && openSeg._pendingForHash === H1, 'openSeg should be sealed for H1');

    const fakeCtx = new Proxy({}, {
        get(_, k) {
            if (k === 'createLinearGradient') return () => ({ addColorStop: noop });
            return noop;
        },
    });
    render.drawFlatlineSegment(
        fakeCtx, openSeg, openSeg.x_end, s.virtualX - 600, s.virtualX + 200, 500, '#00e676', false, nowSec, 1400,
    );
    assert(openSeg.blips.length === 6500,
        `pending_block flatline MUST NOT prune bricks! expected 6500, got ${openSeg.blips.length}`);

    // 12c. Post-block arrival lands 60px right of pending slot before block_details
    s.virtualX += 60;
    const postId = txid(399999);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: postId, first_seen: nowSec + 10 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [postId, nowSec + 10, 800, 200, 50000, 0, '', 99999] }));
    sse.flushTxBatch(Date.now() + 500);

    // 12d. block_inclusion (200 mined) + block_details -> reveal ends
    const minedIds = txTuples.slice(-200).map((t) => t[0]);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H1, height: 977403, confirmed_txids: minedIds }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: H1, height: 977403, timestamp: nowSec,
        tx_count: 3500, total_fees: 4000000, size: 1500000, weight: 3990000, observed_at: nowSec,
    }));
    window._hbEndReveal(true);
    drainRafs();

    const blk = s.timeline.find((seg) => seg.type === 'block' && seg.height === 977403);
    const liveSeg = s.timeline[s.timeline.length - 1];
    assert(liveSeg._blipsByTxid.size === 6301,
        `expected 6300 carried + 1 post-block = 6301 bricks, got ${liveSeg._blipsByTxid.size}`);
    const cols = Object.keys(liveSeg._colHeights).map(Number).sort((a, b) => a - b);
    assert(cols[0] - blk.x_end <= 5,
        `expected carried bricks flush right after block spike (<=5px), got gap=${cols[0] - blk.x_end}`);

    // 12e. Large resync recovery (2,000 new txs) must NOT pile into flat-topped skyscrapers (>190px)
    const extraTuples = txTuples.slice(0, 6300).concat([[postId, nowSec + 10, 800, 200, 50000, 0, '', 99999]]);
    for (let j = 0; j < 2000; j++) {
        extraTuples.push([txid(400000 + j), nowSec - 2000 + j, 200, 200, 50000, 0, '', 200000 + j]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: extraTuples, recent_blocks: [], pending_blocks: [],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), true);
    const maxResyncH = Math.max(...Object.values(liveSeg._colHeights));
    assert(maxResyncH <= 190, `large resync built skyscraper wall! maxColH=${Math.round(maxResyncH)}px`);

    // 12f. Single-frame live burst (150 txs after quiet stretch) must stay capped around softMaxStack
    s.virtualX += 150;
    for (let k = 0; k < 150; k++) {
        const bid = txid(500000 + k);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: bid, first_seen: nowSec + 30 }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [bid, nowSec + 30, 600, 200, 50000, 0, '', 300000 + k] }));
    }
    sse.flushTxBatch(Date.now() + 500);
    const maxBurstH = Math.max(...Object.values(liveSeg._colHeights));
    assert(maxBurstH <= 190, `live burst built needle spire! maxColH=${Math.round(maxBurstH)}px`);

    // 12g. 34x zoomed-in inspecting viewer on the live mempool is never stranded in empty void past virtualX
    s.autoFollow = false;
    s.paused = true;
    s.zoom = 34.2;
    s.viewOffset = s.virtualX - (s.width * 0.5) / s.zoom;
    const H2 = 'f2'.repeat(32);
    const minedBig = liveSeg.blips.slice(-1500).map((b) => b.txid).filter(Boolean);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: H2, observed_at: nowSec + 60 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H2, height: 977404, confirmed_txids: minedBig }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: H2, height: 977404, timestamp: nowSec + 60,
        tx_count: 5000, total_fees: 2000000, size: 1500000, weight: 3990000,
    }));
    drainRafs();
    assert(s.zoom === 34.2 && s.paused === true && s.autoFollow === false,
        'zoomed-in inspecting viewer must keep exact zoom/paused/inspecting state');
    assert(s.viewOffset <= s.virtualX,
        `34x zoomed-in viewer stranded in empty void past virtualX! viewOffset=${s.viewOffset}, virtualX=${s.virtualX}`);
});

// ── Scenario 13: Bidirectional infinite lazy-loading + 60-FPS zoomed-out LOD & binary search ──
runScenario('13. Bidirectional lazy-load (negative-X live prepend, genesis #0, history append, binary search, zoomed-out LOD)', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const makeBlk = (h, inter = 600) => ({
        hash: ('b' + h.toString(16)).padEnd(64, '0'),
        height: h,
        timestamp: 1700000000 + h * 600,
        tx_count: 2500,
        total_fees: 25000000,
        size: 1400000,
        weight: 3900000,
        inter_block_seconds: inter,
    });

    // 13a. LIVE timeline: prepend 250 older blocks leftward into negative virtual X
    resetState({
        virtualX: 0,
        zoom: 1.5,
        viewOffset: 120,
        autoFollow: false,
        _viewMode: 'live',
        _fetchGen: 0,
        _histFetchLeft: false,
        _histFetchRight: false,
        _histMinReached: false,
        _histMaxReached: false,
        _histTipHeight: 0,
        _histFetchCooldownUntil: 0,
        _revealEnabled: false,
    });
    window.pushHeartbeatBlocks(JSON.stringify([
        makeBlk(250, 600),
        makeBlk(251, 480),
    ]), true);
    installTxs(20, false);

    const s = state.getState();
    const existingBlk = s.timeline.find((seg) => seg.type === 'block' && seg.height === 250);
    const liveTail = s.timeline[s.timeline.length - 1];
    assert(existingBlk && liveTail && liveTail.type === 'flatline' && liveTail.x_end === null,
        'live timeline should have block #250 and open live flatline');
    const sampleBlip = liveTail.blips[0];
    assert(sampleBlip, 'live flatline should contain a live blip');

    const viewOffsetBefore = s.viewOffset;
    const virtualXBefore = s.virtualX;
    const existingBlkStartBefore = existingBlk.x_start;
    const existingBlkEndBefore = existingBlk.x_end;
    const sampleBlipXBefore = sampleBlip.x;

    // Prepend 250 older blocks (#0 .. #249) including genesis #0
    const older250 = [];
    for (let h = 0; h < 250; h++) {
        older250.push(makeBlk(h, h === 0 ? null : 540));
    }
    const prepended = window._hbPrependHistoricalBlocks(s, older250);
    assert(prepended === 250, `expected 250 prepended blocks, got ${prepended}`);

    // Zero shift to camera, virtualX, existing block segments, or live blips
    assert(s.viewOffset === viewOffsetBefore,
        `viewOffset shifted on prepend: ${viewOffsetBefore} -> ${s.viewOffset}`);
    assert(s.virtualX === virtualXBefore,
        `virtualX shifted on prepend: ${virtualXBefore} -> ${s.virtualX}`);
    assert(existingBlk.x_start === existingBlkStartBefore && existingBlk.x_end === existingBlkEndBefore,
        `existing block #250 coordinates mutated on prepend`);
    assert(sampleBlip.x === sampleBlipXBefore,
        `live blip.x shifted on prepend: ${sampleBlipXBefore} -> ${sampleBlip.x}`);

    // Genesis #0 must set _histMinReached = true and have NO preceding flatline
    assert(s._histMinReached === true, 'prepending genesis #0 must set _histMinReached = true');
    assert(s.timeline[0].type === 'block' && s.timeline[0].height === 0,
        `genesis #0 must be timeline[0] with no preceding flatline, got type=${s.timeline[0].type} height=${s.timeline[0].height}`);
    assert(s.timeline[0].x_start < 0, `expected genesis #0 in negative virtual X, got ${s.timeline[0].x_start}`);

    // Strict contiguity across all segments: seg[i].x_end === seg[i+1].x_start
    for (let i = 0; i < s.timeline.length - 1; i++) {
        const a = s.timeline[i];
        const b = s.timeline[i + 1];
        assert(Math.abs(a.x_end - b.x_start) < 1e-9,
            `discontinuity at index ${i}: seg[${i}].x_end=${a.x_end} !== seg[${i + 1}].x_start=${b.x_start}`);
    }

    // Binary search blockAtVirtualX & flatlineAtVirtualX accurately locate negative-X and positive-X segments
    const negBlkTarget = s.timeline.find((seg) => seg.type === 'block' && seg.height === 42);
    assert(negBlkTarget && negBlkTarget.x_end < 0, 'block #42 should sit in negative virtual X');
    const foundNeg = blips.blockAtVirtualX((negBlkTarget.x_start + negBlkTarget.x_end) / 2);
    assert(foundNeg === negBlkTarget, 'blockAtVirtualX failed to find negative-X prepended block #42');
    const foundGenesis = blips.blockAtVirtualX((s.timeline[0].x_start + s.timeline[0].x_end) / 2);
    assert(foundGenesis === s.timeline[0], 'blockAtVirtualX failed to find genesis #0');
    const foundPos = blips.blockAtVirtualX((existingBlk.x_start + existingBlk.x_end) / 2);
    assert(foundPos === existingBlk, 'blockAtVirtualX failed to find positive-X block #250');

    const negFlat = s.timeline.find((seg) => seg.type === 'flatline' && seg.x_end < 0);
    const foundNegFlat = blips.flatlineAtVirtualX((negFlat.x_start + negFlat.x_end) / 2);
    assert(foundNegFlat && foundNegFlat.segment === negFlat && foundNegFlat.prevBlock && foundNegFlat.nextBlock,
        'flatlineAtVirtualX failed to find negative-X flatline with surrounding blocks');

    // 13b. Historical View: append 250 newer blocks rightward
    const modeEvents = [];
    window.__hbHistoryModeChange = (metaJson) => { modeEvents.push(metaJson); };
    try {
        const seedHist = [];
        for (let h = 500000; h < 500020; h++) seedHist.push(makeBlk(h, 600));
        const entered = window.hbV2EnterHistoryMode(JSON.stringify({
            target_height: 500010,
            target_hash: seedHist[10].hash,
            tip_height: 500500,
            blocks: seedHist,
        }));
        assert(entered === true, 'hbV2EnterHistoryMode should succeed');
        const histViewOffsetBefore = s.viewOffset;

        const newer250 = [];
        for (let h = 500020; h < 500270; h++) newer250.push(makeBlk(h, 620));
        const appended = window._hbAppendHistoricalBlocks(s, newer250);
        assert(appended === 250, `expected 250 appended blocks, got ${appended}`);
        assert(s.viewOffset === histViewOffsetBefore, 'appending rightward must not jump viewOffset');
        assert(s._historyMeta.to_height === 500269,
            `expected _historyMeta.to_height=500269, got ${s._historyMeta.to_height}`);
        assert(modeEvents.length >= 2, '__hbHistoryModeChange must fire on append');
        const lastMeta = JSON.parse(modeEvents[modeEvents.length - 1]);
        assert(lastMeta.to_height === 500269,
            `__hbHistoryModeChange payload to_height should be 500269, got ${lastMeta.to_height}`);

        // Strict contiguity across entire historical timeline after append
        for (let i = 0; i < s.timeline.length - 1; i++) {
            const a = s.timeline[i];
            const b = s.timeline[i + 1];
            assert(Math.abs(a.x_end - b.x_start) < 1e-9,
                `history discontinuity at index ${i}: ${a.x_end} !== ${b.x_start}`);
        }
    } finally {
        window.__hbHistoryModeChange = undefined;
    }

    // 13c. Zoomed-out drawBlockSegment (lowDetail=true, skipGlow=true): <= 4 vertices & zero shadowBlur
    s.zoom = 0.08;
    s.viewOffset = 0;
    s.hoveredBlock = null;
    const lodSeg = timeline.createBlockSegment(makeBlk(840000, 600), 100);
    assert(typeof lodSeg._minY === 'number' && lodSeg._minY < 0 && typeof lodSeg._minYIdx === 'number',
        'createBlockSegment must pre-compute _minY and _minYIdx');
    assert(typeof lodSeg._maxY === 'number' && lodSeg._maxY > 0 && typeof lodSeg._maxYIdx === 'number',
        'createBlockSegment must pre-compute _maxY and _maxYIdx');

    let moveToCount = 0;
    let lineToCount = 0;
    let maxShadowBlur = 0;
    let recordedLineWidth = 0;
    let gradientCount = 0;
    let fillRectCount = 0;
    const spyCtx = {
        _shadowBlur: 0,
        _lineWidth: 0,
        set shadowBlur(v) { this._shadowBlur = v; if (v > maxShadowBlur) maxShadowBlur = v; },
        get shadowBlur() { return this._shadowBlur; },
        set lineWidth(v) { this._lineWidth = v; recordedLineWidth = v; },
        get lineWidth() { return this._lineWidth; },
        beginPath: noop,
        moveTo() { moveToCount += 1; },
        lineTo() { lineToCount += 1; },
        stroke: noop,
        fillRect() { fillRectCount += 1; },
        createLinearGradient() { gradientCount += 1; return { addColorStop: noop }; },
        save: noop,
        restore: noop,
    };

    render.drawBlockSegment(spyCtx, lodSeg, 0, 220, '#00e676', nowSec, true, true);
    const totalVertices = moveToCount + lineToCount;
    assert(totalVertices <= 4 && moveToCount === 1 && lineToCount === 3,
        `lowDetail drawBlockSegment should draw 4-point polyline (1 moveTo + 3 lineTo), got moveTo=${moveToCount}, lineTo=${lineToCount}`);
    assert(maxShadowBlur === 0,
        `lowDetail drawBlockSegment must set zero shadowBlur, got maxShadowBlur=${maxShadowBlur}`);
    assert(recordedLineWidth === 1.25,
        `lowDetail drawBlockSegment must use lineWidth 1.25, got ${recordedLineWidth}`);

    // Narrow zoomed-out historical flatline: zero gradient allocation, zero shadowBlur, zero floor glow fillRects
    const narrowFlat = timeline.createFlatlineSegment(100, 200); // 100 * 0.08 = 8px (< 18px)
    narrowFlat.inter_block_seconds = 1800;
    narrowFlat.color = timeline.waitColor(1800);
    render.drawFlatlineSegment(spyCtx, narrowFlat, narrowFlat.x_end, 0, 5000, 220, narrowFlat.color, false, nowSec, 1800, true);
    assert(gradientCount === 0, `narrow zoomed-out flatline must not allocate linear gradient, got ${gradientCount}`);
    assert(maxShadowBlur === 0, `skipGlow historical flatline must have zero shadowBlur, got ${maxShadowBlur}`);
    assert(fillRectCount === 0, `skipGlow historical flatline must skip floor-glow fillRects, got ${fillRectCount}`);
});

// ── Scenario 14: Overnight soak (sleep/wake burst, same-second needles, no pending cyan box) ──
runScenario('14. Overnight wake-up bursts, same-second bot pulses, and clean pending_block cue', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    resetState({
        virtualX: 1000, zoom: 1.0, width: 1440, height: 800,
        autoFollow: true, _revealEnabled: true, lastBlockTime: nowSec - 1100,
    });
    const s = state.getState();
    const liveSeg = s.timeline[s.timeline.length - 1];

    // 14a. 1,200-tx overnight wake-up burst (including >5m-old ageSec > 300 txs!) hitting flushTxBatch
    for (let i = 0; i < 1200; i++) {
        const id = txid(700000 + i);
        const ts = nowSec - (i < 600 ? 600 : 10); // half >300s old, half fresh
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: ts }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, ts, 200, 200, 50000, 0, '', i + 1] }));
    }
    sse.flushTxBatch(Date.now() + 500);
    const maxWakeH = Math.max(...Object.values(liveSeg._colHeights));
    assert(maxWakeH <= 195,
        `overnight wake-up burst built skyscraper! maxColH=${Math.round(maxWakeH)}px`);

    // 14b. 200-tx same-second blue bot pulse in drainHiddenTxsAcrossGap -> no 400px 1-column needle
    const gapStart = s.virtualX;
    s.virtualX += 300;
    document.hidden = true;
    const pulseTs = nowSec - 30;
    for (let j = 0; j < 200; j++) {
        const pid = txid(710000 + j);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: pid, first_seen: pulseTs }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [pid, pulseTs, 100, 200, 20000, 0, '', j + 1] }));
    }
    document.hidden = false;
    sse.drainHiddenTxsAcrossGap(gapStart, s.virtualX - 5, nowSec - 60, nowSec);
    const maxPulseH = Math.max(...Object.values(liveSeg._colHeights));
    assert(maxPulseH <= 195,
        `same-second blue bot pulse built tall needle! maxColH=${Math.round(maxPulseH)}px`);

    // 14c. Small (80-tx) same-second isResync -> no 1-column needle
    const baseTxs = Array.from(liveSeg._blipsByTxid.values()).map((b) => [
        b.txid, b.firstSeen || nowSec, b.fee ?? 200, b.vsize ?? 200, b.value ?? 50000, 0, '', 0,
    ]);
    for (let k = 0; k < 80; k++) {
        baseTxs.push([txid(720000 + k), nowSec - 20, 100, 200, 20000, 0, '', 0]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: baseTxs, recent_blocks: [], pending_blocks: [],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), true);
    const maxSmallResyncH = Math.max(...Object.values(liveSeg._colHeights));
    assert(maxSmallResyncH <= 195,
        `small same-second isResync built tall needle! maxColH=${Math.round(maxSmallResyncH)}px`);

    // 14d. drawPendingBlockSegment draws ZERO translucent fillRect boxes (< 2s AND >= 2s)
    let boxFills = 0;
    const pCtx = {
        save: noop, restore: noop, beginPath: noop, moveTo: noop, lineTo: noop,
        stroke: noop, arc: noop, fill: noop, fillText: noop,
        fillRect() { boxFills += 1; },
    };
    const fastPending = { x_start: 100, x_end: 176.5, receivedWallMs: Date.now() - 500, color: '#38bdf8' };
    const slowPending = { x_start: 100, x_end: 176.5, receivedWallMs: Date.now() - 5000, color: '#38bdf8' };
    render.drawPendingBlockSegment(pCtx, fastPending, 300, nowSec);
    render.drawPendingBlockSegment(pCtx, slowPending, 300, nowSec);
    assert(boxFills === 0, `drawPendingBlockSegment must NOT draw a cyan box fillRect, got ${boxFills}`);
});

// ── Scenario 15: Phase 4 probes P1, P1b, P2 + resync orphan cleanup & camera invariance ──
runScenario('15. Snapshot pending_blocks & back-to-back inclusion (P1/P1b), hidden-tab reorg (P2), orphan cleanup & pending tooltips', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const activeBrick = (s, id) => {
        for (const seg of s.timeline) {
            if (seg.type !== 'flatline' || !seg.blips) continue;
            for (const b of seg.blips) {
                if (b.txid === id && !b._removed && b.fadeStart === 0) return seg;
            }
        }
        return null;
    };

    // 15a (P1): Snapshot carrying non-empty pending_blocks -> block_inclusion -> block_details
    const H1 = 'c1'.repeat(32);
    resetState({ virtualX: 300, zoom: 1.2, autoFollow: false, _revealEnabled: false });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'c0'.repeat(32), height: 900000, timestamp: nowSec - 900,
        tx_count: 1000, total_fees: 2000000, size: 1e6, weight: 3e6, inter_block_seconds: 600,
    }]), true);
    const snapTxs = [];
    for (let i = 0; i < 50; i++) snapTxs.push([txid(i), nowSec - 800 + i, 1000, 200, 500000, 0, '', 0]);
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: snapTxs,
        recent_blocks: [],
        pending_blocks: [{ hash: H1, observed_at: nowSec - 5, height: null }],
        coverage: { status: 'complete' },
    }), false);
    drainRafs();
    let s = state.getState();
    const slotIdx = s.timeline.findIndex((g) => g.type === 'pending_block' && g.hash === H1);
    assert(slotIdx >= 0, 'P1: pending_block slot reserved from snapshot');

    // Check pendingNext on preceding flatline + both-edge offscreen check
    const preFlat = s.timeline[slotIdx - 1];
    const flatInfo = blips.flatlineAtVirtualX((preFlat.x_start + preFlat.x_end) / 2);
    assert(flatInfo && flatInfo.pendingNext && flatInfo.pendingNext.hash === H1,
        'flatlineAtVirtualX must attach pendingNext when followed by a pending_block');
    const pendSeg = s.timeline[slotIdx];
    s.viewOffset = pendSeg.x_start - 5000;
    assert(window.hbV2IsPendingSlotOffscreen(H1) === true,
        'hbV2IsPendingSlotOffscreen must return true when pending slot is offscreen to the right');
    s.viewOffset = pendSeg.x_end + 100;
    assert(window.hbV2IsPendingSlotOffscreen(H1) === true,
        'hbV2IsPendingSlotOffscreen must return true when pending slot is offscreen to the left');

    const mined1 = [txid(0), txid(1), txid(2), txid(3), txid(4)];
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H1, height: 900001, confirmed_txids: mined1 }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: H1, height: 900001, timestamp: nowSec,
        tx_count: 5, total_fees: 100000, size: 1e5, weight: 4e5,
    }));
    drainRafs(200);
    assert(mined1.every((m) => !activeBrick(state.getState(), m)),
        'P1: all mined bricks must be absorbed after snapshot pending_block -> inclusion -> details');

    // 15b (P1b): Two consecutive slots; details A, then inclusion B before details B
    const A = 'c3'.repeat(32), B = 'c4'.repeat(32);
    resetState({ virtualX: 300, zoom: 1.2, autoFollow: false, _revealEnabled: false });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'c2'.repeat(32), height: 930000, timestamp: nowSec - 900,
        tx_count: 1000, total_fees: 2000000, size: 1e6, weight: 3e6, inter_block_seconds: 600,
    }]), true);
    installTxs(50, false);
    const det = (hash, h, ts) => JSON.stringify({
        type: 'block_details', hash, height: h, timestamp: ts,
        tx_count: 5, total_fees: 1e5, size: 1e5, weight: 4e5,
    });
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: A, observed_at: nowSec - 30 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: B, observed_at: nowSec - 10 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: A, height: 930001, confirmed_txids: [txid(10)] }));
    sse.hbV2ApplyEffect(det(A, 930001, nowSec - 30));
    drainRafs(200);
    const minedB = [txid(0), txid(1), txid(2), txid(3), txid(4)];
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: B, height: 930002, confirmed_txids: minedB }));
    sse.hbV2ApplyEffect(det(B, 930002, nowSec - 10));
    drainRafs(200);
    assert(minedB.every((m) => !activeBrick(state.getState(), m)),
        'P1b: all mined bricks for B must be absorbed after two consecutive slots');

    // 15c (P2): Hidden-tab reorg (details A queued -> block_disconnected A -> A' replaces it)
    const A1 = 'd1'.repeat(32), A2 = 'd2'.repeat(32);
    resetState({ virtualX: 300, zoom: 1.2, autoFollow: true, _revealEnabled: false });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'd0'.repeat(32), height: 910000, timestamp: nowSec - 900,
        tx_count: 1000, total_fees: 2000000, size: 1e6, weight: 3e6, inter_block_seconds: 600,
    }]), true);
    installTxs(20, false);
    document.hidden = true;
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: A1, observed_at: nowSec - 120 }));
    sse.hbV2ApplyEffect(det(A1, 910001, nowSec - 120));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_disconnected', hash: A1 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: A2, observed_at: nowSec - 60 }));
    sse.hbV2ApplyEffect(det(A2, 910001, nowSec - 60));
    document.hidden = false;
    window._hbRecoverTimeline(130);
    drainRafs(200);
    s = state.getState();
    const segs910001 = s.timeline.filter((g) => g.type === 'block' && g.height === 910001);
    assert(segs910001.length === 1 && segs910001[0].hash === A2,
        `P2: expected exactly 1 spike (A') at 910001, got ${segs910001.length}`);

    // 15d: Orphan pending_block cleanup on resync & camera invariance when inspecting left of disconnect
    const ORPH = 'd9'.repeat(32);
    s.autoFollow = false;
    const inspectLeftOffset = 5;
    s.viewOffset = inspectLeftOffset;
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: ORPH, observed_at: nowSec - 2 }));
    assert(s.timeline.some((g) => g.type === 'pending_block' && g.hash === ORPH), 'orphan slot present before resync');
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: [], recent_blocks: [], pending_blocks: [], coverage: { status: 'complete' },
    }), true);
    assert(!s.timeline.some((g) => g.type === 'pending_block' && g.hash === ORPH),
        'resync snapshot must remove orphaned pending_block not in pending_blocks or recent_blocks');
    assert(s.viewOffset === inspectLeftOffset,
        `inspecting camera looking left of removed slot must not shift: ${inspectLeftOffset} -> ${s.viewOffset}`);
});

// ── Scenario 16: Phase 4 probes P3 & P4 + rhythm strip selected-height tracking ──
runScenario('16. History exit pre-block txs (P3), LIVE 12k-seg cap (P4), and rhythm strip height tracking', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 16a (P3): Exit history after a block arrived during history with 400 pre-block buffered txs
    resetState({ virtualX: 300, zoom: 1.9, autoFollow: true, _revealEnabled: false });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'e0'.repeat(32), height: 950000, timestamp: nowSec - 900,
        tx_count: 1000, total_fees: 2000000, size: 1e6, weight: 3e6, inter_block_seconds: 600,
    }]), true);
    installTxs(10, false);
    const hist = [];
    for (let i = -5; i <= 5; i++) {
        hist.push({
            hash: ('f' + (840000 + i).toString(16)).padEnd(64, '0'),
            height: 840000 + i,
            timestamp: 1713571767 + i * 600,
            tx_count: 3000, total_fees: 5e7, size: 1.6e6, weight: 3.99e6, inter_block_seconds: 600,
        });
    }
    assert(window.hbV2EnterHistoryMode(JSON.stringify({
        target_height: 840000, tip_height: 950000, blocks: hist,
    })), 'P3: entered history mode');
    let s = state.getState();
    s._liveBackup.enteredAt = nowSec - 240;
    for (let i = 0; i < 400; i++) {
        const id = txid(70000 + i);
        const ts = nowSec - 230 + Math.floor(i / 4);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: ts }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, ts, 900, 200, 50000, 0, '', i + 1] }));
    }
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: 'e1'.repeat(32), observed_at: nowSec - 60 }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: 'e1'.repeat(32), height: 950001, timestamp: nowSec - 60,
        tx_count: 10, total_fees: 100000, size: 1e5, weight: 4e5,
    }));
    drainRafs(200);
    window.hbV2ExitHistoryMode();
    drainRafs(200);
    const liveSeg = s.timeline[s.timeline.length - 1];
    const maxH = Math.max(0, ...Object.values(liveSeg._colHeights || {}));
    assert(maxH <= 165, `P3: skyscraper on Return to LIVE: maxH=${Math.round(maxH)}px`);

    // 16b (P4): LIVE-mode 30 leftward pages respect the 12,000-segment cap cleanly
    resetState({ virtualX: 300, zoom: 1, autoFollow: false, _revealEnabled: false });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'aa'.repeat(32), height: 960000, timestamp: nowSec - 600,
        tx_count: 1000, total_fees: 2000000, size: 1e6, weight: 3e6, inter_block_seconds: 600,
    }]), true);
    s = state.getState();
    let top = 960000;
    for (let page = 0; page < 30; page++) {
        const blocks = [];
        for (let h = top - 500; h < top; h++) {
            blocks.push({
                hash: h.toString(16).padStart(64, '0'), height: h,
                timestamp: 1.7e9 + h * 600, tx_count: 10, total_fees: 1e5,
                size: 1e5, weight: 4e5, inter_block_seconds: 600,
            });
        }
        window._hbPrependHistoricalBlocks(blocks);
        top -= 500;
        const vl = s.timeline[0].x_start;
        s.viewOffset = vl;
        hbMain.trimFarHistoricalSegments(s, vl, vl + 1200);
    }
    assert(s.timeline.length <= 12000, `P4: LIVE timeline exceeded 12,000 cap (${s.timeline.length})`);
    assert(s._histMinReached === true, 'P4: _histMinReached must be set when LIVE hits the 12,000-segment cap');

    // 16c: Rhythm strip preserves selected block height when sliding window shifts
    const makeDom = (tag) => {
        const el = {
            tagName: tag, type: '', value: '', max: '', style: {}, children: [], _text: '',
            width: 0, height: 0, oninput: null, addEventListener: noop,
            getBoundingClientRect: () => ({ width: 600, height: 80, left: 0, top: 0 }),
            getContext: () => ({
                scale: noop, fillRect: noop, beginPath: noop, moveTo: noop, lineTo: noop,
                stroke: noop, fillText: noop, createLinearGradient: () => ({ addColorStop: noop }),
            }),
            appendChild(c) { this.children.push(c); return c; },
            removeChild(c) { const ix = this.children.indexOf(c); if (ix >= 0) this.children.splice(ix, 1); return c; },
        };
        Object.defineProperty(el, 'firstChild', { get() { return this.children[0] || null; } });
        Object.defineProperty(el, 'textContent', {
            get() { return this._text + this.children.map((c) => c.textContent).join(' '); },
            set(v) { this._text = String(v); },
        });
        return el;
    };
    const rCanvas = makeDom('canvas'), rSlider = makeDom('input'), rDetail = makeDom('div');
    const origGet = document.getElementById, origCreate = document.createElement;
    document.getElementById = (id) => (id === 'rhythm-strip-canvas' ? rCanvas : id === 'rhythm-strip-slider' ? rSlider : id === 'rhythm-strip-detail' ? rDetail : null);
    document.createElement = makeDom;
    try {
        const mk = (h) => ({ height: h, timestamp: 1760000000 + h * 600, tx_count: 1000, total_fees: 2e6, weight: 3e6, inter_block_seconds: 600 });
        vitals.renderRhythmStrip('rhythm-strip-canvas', [mk(100), mk(101), mk(102), mk(103), mk(104)]);
        rSlider.value = '2'; // lock onto block #102
        rSlider.oninput();
        assert(rCanvas._rhythmSelected.block.height === 102, 'selected block #102');
        // Slide window forward by 1 block -> #102 moves from index 2 to index 1
        vitals.renderRhythmStrip('rhythm-strip-canvas', [mk(101), mk(102), mk(103), mk(104), mk(105)]);
        assert(rSlider.value === '1', `expected slider tracked block #102 to index 1, got ${rSlider.value}`);
        assert(rCanvas._rhythmSelected.block.height === 102 && rDetail.textContent.includes('102'),
            `detail must stay locked on block #102, got ${rDetail.textContent}`);
    } finally {
        document.getElementById = origGet;
        document.createElement = origCreate;
    }
});

// ── Scenario 17: Phase 4 probes P5 (out-of-order back-to-back slots) & P6 (unknown interval) ──
runScenario('17. Out-of-order back-to-back slots (P5) & unknown interval distinct from 600s (P6)', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const A = 'b1'.repeat(32), B = 'b2'.repeat(32);
    const tPrev = nowSec - 1200, tA = nowSec - 300, tB = nowSec - 240;

    // 17a (P5): Back-to-back slots with details B arriving before details A
    resetState({ virtualX: 300, zoom: 1.2, autoFollow: false, _revealEnabled: false });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'b0'.repeat(32), height: 920000, timestamp: tPrev,
        tx_count: 1000, total_fees: 2000000, size: 1e6, weight: 3e6, inter_block_seconds: 600,
    }]), true);
    installTxs(10, false);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: A, observed_at: tA + 2 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: B, observed_at: tB + 2 }));
    const d = (hash, h, ts) => JSON.stringify({
        type: 'block_details', hash, height: h, timestamp: ts,
        tx_count: 10, total_fees: 1e5, size: 1e5, weight: 4e5,
    });
    // B arrives first while A is still pending_block -> B's interval starts as null (unknown)
    sse.hbV2ApplyEffect(d(B, 920002, tB));
    let s = state.getState();
    let segB = s.timeline.find((g) => g.type === 'block' && g.height === 920002);
    assert(segB && segB.inter_block_seconds === null,
        `P5: B before A must leave interval null, got ${segB ? segB.inter_block_seconds : 'missing'}`);
    assert(segB.color === timeline.UNKNOWN_INTERVAL_COLOR,
        `P5: B with unknown interval must use UNKNOWN_INTERVAL_COLOR, got ${segB.color}`);

    // Now A arrives -> A gets tA - tPrev (900s), and B gets backfilled to exact tB - tA (60s)
    sse.hbV2ApplyEffect(d(A, 920001, tA));
    drainRafs(200);
    s = state.getState();
    const segA = s.timeline.find((g) => g.type === 'block' && g.height === 920001);
    segB = s.timeline.find((g) => g.type === 'block' && g.height === 920002);
    assert(segA && segB && segA.x_start < segB.x_start, 'P5: A and B present in chronological order');
    assert(segA.inter_block_seconds === tA - tPrev, `P5: A interval ${segA.inter_block_seconds}s !== ${tA - tPrev}s`);
    assert(segB.inter_block_seconds === tB - tA, `P5: B interval ${segB.inter_block_seconds}s !== ${tB - tA}s`);
    const betweenFlat = s.timeline[s.timeline.indexOf(segA) + 1];
    assert(betweenFlat && betweenFlat.inter_block_seconds === tB - tA,
        'P5: intervening flatline between A and B must update to B exact interval');
    assert(Math.abs((betweenFlat.x_end - betweenFlat.x_start) - timeline.historyFlatlineWidth(tB - tA)) < 0.01,
        'P5: intervening compressed flatline width must resize to historyFlatlineWidth(tB - tA)');
    const recB = s.recentBlocks.find((rb) => rb.height === 920002);
    assert(recB && recB.inter_block_seconds === tB - tA,
        'P5: recentBlocks entry for B must update to exact tB - tA');
    // Strict contiguity preserved after re-compression
    for (let i = 0; i < s.timeline.length - 1; i++) {
        assert(Math.abs(s.timeline[i].x_end - s.timeline[i + 1].x_start) < 1e-6,
            `P5: timeline discontinuity at ${i}: ${s.timeline[i].x_end} !== ${s.timeline[i + 1].x_start}`);
    }

    // 17b (P6): Unknown inter_block_seconds === null strictly distinct from 600s and 0s
    const base = { tx_count: 2000, total_fees: 2e7, weight: 3.9e6 };
    const unk = timeline.generatePQRST(Object.assign({}, base, { inter_block_seconds: null }));
    const zero = timeline.generatePQRST(Object.assign({}, base, { inter_block_seconds: 0 }));
    const ten = timeline.generatePQRST(Object.assign({}, base, { inter_block_seconds: 600 }));
    assert(unk[17] === 4, `P6: unknown Q dip should be 4, got ${unk[17]}`);
    assert(JSON.stringify(unk) !== JSON.stringify(ten), 'P6: unknown PQRST must differ from 600s');
    assert(JSON.stringify(unk) !== JSON.stringify(zero), 'P6: unknown PQRST must differ from 0s');
    assert(timeline.historyFlatlineWidth(null) === 60 && timeline.historyFlatlineWidth(null) !== timeline.historyFlatlineWidth(600),
        `P6: unknown flatline width (${timeline.historyFlatlineWidth(null)}) must differ from 600s (${timeline.historyFlatlineWidth(600)})`);
    const unkSeg = timeline.createBlockSegment(Object.assign({ height: 1 }, base, { inter_block_seconds: null }), 0);
    assert(unkSeg.color === timeline.UNKNOWN_INTERVAL_COLOR && unkSeg.color !== timeline.waitColor(600),
        `P6: unknown block color (${unkSeg.color}) must be neutral slate (${timeline.UNKNOWN_INTERVAL_COLOR})`);
});

// ── Scenario 18: Cold snapshot with pending_block places pre-block bricks LEFT of slot & reveals absorption ──
runScenario('18. Cold snapshot during pending_block places pre-block bricks left of slot & shatters on reveal', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const H = 'd9'.repeat(32);
    const obsAt = nowSec - 12;
    resetState({ virtualX: 300, zoom: 1.6, autoFollow: true, _revealEnabled: true });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'd8'.repeat(32), height: 977532, timestamp: nowSec - 300,
        tx_count: 1000, total_fees: 2000000, size: 1e6, weight: 3e6, inter_block_seconds: 300,
    }]), true);

    const transactions = [];
    // 25 pre-block waiting txs (5 of which will be confirmed in H) + 3 post-block arrivals
    for (let i = 0; i < 25; i++) {
        transactions.push([txid(i), obsAt - 200 + i, 1000, 200, 500000, 0, '', 0]);
    }
    for (let i = 25; i < 28; i++) {
        transactions.push([txid(i), obsAt + 4 + (i - 25), 1000, 200, 500000, 0, '', 0]);
    }

    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions,
        recent_blocks: [],
        pending_blocks: [{ hash: H, observed_at: obsAt, height: null }],
        coverage: { status: 'complete' },
    }), false);
    drainRafs(200);

    const s = state.getState();
    const slotIdx = s.timeline.findIndex((g) => g.type === 'pending_block' && g.hash === H);
    assert(slotIdx > 0, `pending_block slot should exist at idx > 0, got ${slotIdx}`);
    const preSeg = s.timeline[slotIdx - 1];
    const postSeg = s.timeline[slotIdx + 1];
    assert(preSeg && preSeg.type === 'flatline' && preSeg._blipsByTxid.size === 25,
        `expected 25 pre-block bricks LEFT of pending_block, got ${preSeg ? preSeg._blipsByTxid.size : 'missing'}`);
    assert(postSeg && postSeg.type === 'flatline' && postSeg._blipsByTxid.size === 3,
        `expected 3 post-block bricks RIGHT of pending_block, got ${postSeg ? postSeg._blipsByTxid.size : 'missing'}`);

    // Now block_inclusion + block_details arrive for H in LIVE reveal mode
    const mined = [txid(0), txid(1), txid(2), txid(3), txid(4)];
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion', hash: H, height: 977533, confirmed_txids: mined,
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: H, height: 977533, timestamp: obsAt,
        tx_count: 2973, total_fees: 2215595, size: 1663750, weight: 3992770,
    }));

    const rv = state.getState()._reveal;
    assert(rv && rv.height === 977533, 'LIVE reveal should arm for #977533');
    assert(rv.confirmed.length === 5, `expected 5 confirmed bricks armed for absorption animation, got ${rv.confirmed.length}`);
    assert(rv.leftovers.length === 20, `expected 20 leftover pre-block bricks to carry, got ${rv.leftovers.length}`);

    // Finish reveal -> 5 mined shattered/removed, 20 leftovers + 3 post-block = 23 active on live flatline
    window._hbEndReveal(true);
    drainRafs(200);
    const liveTail = state.getState().timeline[state.getState().timeline.length - 1];
    assert(liveTail._blipsByTxid.size === 23,
        `expected 23 active bricks after reveal (20 carried + 3 post-block), got ${liveTail._blipsByTxid.size}`);
    for (const m of mined) {
        assert(!liveTail._blipsByTxid.has(m), `mined tx ${m} must not survive on live flatline`);
    }
});

// ── Scenario 19: Claude 2026-11-26 review fixes (B2, B3, P1, P2, P3, audio) ──
runScenario('19. Reveal return trickle (B2), multi-pending/post-slot sweep (B3), skewed observed_at (P1), 20fps color lerp (P3)', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 19a (B3 / P2a): Cold snapshot with 2 pending blocks partitions inter-pending txs cleanly
    const H1 = 'a1'.repeat(32), H2 = 'a2'.repeat(32);
    resetState({ virtualX: 300, zoom: 1.6, autoFollow: true, _revealEnabled: true });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'a0'.repeat(32), height: 980000, timestamp: nowSec - 600, observed_at: nowSec - 600,
        tx_count: 100, total_fees: 1e6, size: 1e5, weight: 4e5, inter_block_seconds: 600,
    }]), true);
    const txs2 = [];
    for (let i = 0; i < 10; i++) txs2.push([txid(i), nowSec - 120 + i, 1000, 200, 500000, 0, '', 0]);
    txs2.push([txid(50), nowSec - 20, 1000, 200, 500000, 0, '', 0]); // between H1 (-30) and H2 (-10)
    txs2.push([txid(51), nowSec - 4, 1000, 200, 500000, 0, '', 0]);  // after H2 (-10)
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: txs2,
        recent_blocks: [],
        pending_blocks: [
            { hash: H1, observed_at: nowSec - 30, height: null },
            { hash: H2, observed_at: nowSec - 10, height: null },
        ],
        coverage: { status: 'complete' },
    }), false);
    drainRafs(200);
    let s = state.getState();
    const p1Idx = s.timeline.findIndex((g) => g.type === 'pending_block' && g.hash === H1);
    const p2Idx = s.timeline.findIndex((g) => g.type === 'pending_block' && g.hash === H2);
    assert(p1Idx > 0 && p2Idx > p1Idx + 1, 'both pending slots reserved in order');
    assert(s.timeline[p1Idx - 1]._blipsByTxid.size === 10, '10 pre-H1 txs left of H1');
    assert(s.timeline[p1Idx + 1]._blipsByTxid.has(txid(50)), 'tx50 placed between H1 and H2');
    assert(s.timeline[p2Idx + 1]._blipsByTxid.has(txid(51)), 'tx51 placed right of H2');

    // Confirm H1 & H2 (including tx50 in H2) -> tx50 must not survive on live flatline
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H1, height: 980001, confirmed_txids: [txid(0)] }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_details', hash: H1, height: 980001, timestamp: nowSec - 30, observed_at: nowSec - 30, tx_count: 1, total_fees: 1e5, size: 1e5, weight: 4e5 }));
    window._hbEndReveal(true);
    drainRafs(200);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H2, height: 980002, confirmed_txids: [txid(50)] }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_details', hash: H2, height: 980002, timestamp: nowSec - 10, observed_at: nowSec - 10, tx_count: 1, total_fees: 1e5, size: 1e5, weight: 4e5 }));
    window._hbEndReveal(true);
    drainRafs(200);
    const tailAfter = state.getState().timeline[state.getState().timeline.length - 1];
    assert(!tailAfter._blipsByTxid.has(txid(50)), 'tx50 mined in H2 must not survive on live flatline');
    assert(tailAfter._blipsByTxid.has(txid(51)), 'post-H2 tx51 must remain active');

    // 19b (P1 / P3b): Future-skewed block header (+284s) anchors lastBlockTime on observed_at (-240s)
    resetState({ virtualX: 0, zoom: 1.6, autoFollow: true, _revealEnabled: false });
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: [[txid(90), nowSec - 100, 1000, 200, 500000, 0, '', 0]],
        recent_blocks: [{
            hash: 'e1'.repeat(32), height: 977544,
            timestamp: nowSec + 44, // +284s ahead of observed_at!
            observed_at: nowSec - 240,
            tx_count: 7554, total_fees: 270992, size: 1641327, weight: 3993918,
        }],
        pending_blocks: [],
        coverage: { status: 'complete' },
    }), false);
    drainRafs(50);
    s = state.getState();
    assert(Math.abs(s.lastBlockTime - (nowSec - 240)) <= 2,
        `lastBlockTime should anchor on observed_at (${nowSec - 240}), got ${s.lastBlockTime}`);
    const liveSegSkew = s.timeline[s.timeline.length - 1];
    assert(s.virtualX - liveSegSkew.x_start >= 1000,
        `240s wait should produce >=1000px live flatline, got ${s.virtualX - liveSegSkew.x_start}`);

    // 19c (P3): Time-based live color blend at 20 fps produces zero RGB snap-backs
    let prevColor = '#00e676', curColor = '#00e676', tgtColor = '#00e676', lerpT = 1;
    let lastDrawnRgb = timeline.hexToRgb('#00e676');
    let snapBacks = 0;
    const dt = 0.05; // 20 fps
    for (let t = 300; t <= 600; t += dt) {
        const nextTgt = timeline.computeColor(t, 1, 20);
        const shown = lerpT < 1 ? timeline.lerpColor(prevColor, tgtColor, lerpT) : curColor;
        if (nextTgt !== tgtColor) {
            prevColor = shown;
            curColor = shown;
            tgtColor = nextTgt;
            lerpT = 0;
        } else if (lerpT < 1) {
            lerpT = Math.min(lerpT + dt / 0.85, 1);
            if (lerpT >= 1) { curColor = tgtColor; prevColor = tgtColor; }
        }
        const liveHex = lerpT < 1 ? timeline.lerpColor(prevColor, tgtColor, lerpT) : curColor;
        const rgb = timeline.hexToRgb(liveHex);
        const l1 = Math.abs(rgb[0] - lastDrawnRgb[0]) + Math.abs(rgb[1] - lastDrawnRgb[1]) + Math.abs(rgb[2] - lastDrawnRgb[2]);
        if (l1 > 20) snapBacks++;
        lastDrawnRgb = rgb;
    }
    assert(snapBacks === 0, `expected 0 RGB snap-backs at 20fps, got ${snapBacks}`);
});

// ── Scenario 20: Disconnected virtualX freeze, resync gap backfill & adaptive tip pacing ──
runScenario('20. Disconnected virtualX freeze, resync gap backfill & quiet recovery without empty voids', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 20a. Disconnected/syncing freezes virtualX; live mode paces adaptively (1.1 px/s quiet -> 5.0 px/s full).
    resetState({ virtualX: 500, zoom: 1.0, height: 600, autoFollow: true, _v2ConnState: 'disconnected' });
    const s20 = state.getState();
    const seg20a = s20.timeline[s20.timeline.length - 1];
    assert(render.computeLiveAdvanceRate(s20, seg20a) === 0, 'rate must be 0 while disconnected');
    s20._v2ConnState = 'syncing';
    assert(render.computeLiveAdvanceRate(s20, seg20a) === 0, 'rate must be 0 while syncing');

    // Silent stale socket (>90s since last SSE event) also freezes virtualX.
    s20._v2ConnState = 'live';
    s20._lastSseEventTs = (Date.now() / 1000) - 120;
    assert(render.computeLiveAdvanceRate(s20, seg20a) === 0, 'rate must be 0 while SSE silent >90s');
    s20._lastSseEventTs = Date.now() / 1000;

    // Quiet live tip (avgTipH = 0) -> 0.22 * 5.0 = 1.1 px/s.
    s20._v2ConnState = 'live';
    const quietRate = render.computeLiveAdvanceRate(s20, seg20a);
    assert(Math.abs(quietRate - 1.1) < 1e-6, `quiet tip should pace 1.1 px/s, got ${quietRate}`);

    // Full live tip (avgTipH >= 65) -> full 5.0 px/s.
    const baseTip = Math.floor(s20.virtualX / 5) * 5;
    for (let tc = 0; tc < 5; tc++) seg20a._colHeights[baseTip - tc * 5] = 80;
    const fullRate = render.computeLiveAdvanceRate(s20, seg20a);
    assert(Math.abs(fullRate - 5.0) < 1e-6, `full tip should pace 5.0 px/s, got ${fullRate}`);

    // 20b. isResync with >100 newTxs backfills directly after the last real brick column
    //      in chronological first_seen order instead of stranding a gap + detached right island.
    resetState({ virtualX: 400, zoom: 1.0, height: 600, autoFollow: true, _v2ConnState: 'live' });
    const initTxs = [];
    for (let i = 0; i < 60; i++) {
        initTxs.push([txid(90000 + i), nowSec - 1800 + i, 500, 200, 10000, 0, '', i + 1]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({ recent_blocks: [], transactions: initTxs }), false);
    drainRafs();
    const seg20 = state.getState().timeline[state.getState().timeline.length - 1];
    let lastInitGx = 0;
    for (const k of Object.keys(seg20._colHeights)) {
        if (seg20._colHeights[k] > 0 && Number(k) > lastInitGx) lastInitGx = Number(k);
    }
    // Simulate a wide empty stretch behind virtualX before resync arrives.
    state.getState().virtualX = lastInitGx + 600;
    const earlyId = txid(91000);
    const lateId = txid(91149);
    const resyncTxs = initTxs.slice();
    // Push in reverse timestamp order to prove isResync sorts chronologically.
    for (let j = 149; j >= 0; j--) {
        resyncTxs.push([txid(91000 + j), nowSec - 1500 + j * 10, 600, 200, 10000, 0, '', 100 + j]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({ recent_blocks: [], transactions: resyncTxs }), true);
    const earlyBlip = seg20._blipsByTxid.get(earlyId);
    const lateBlip = seg20._blipsByTxid.get(lateId);
    assert(earlyBlip && lateBlip, 'resync must place both early and late recovered txs');
    assert(
        earlyBlip.gridX <= lastInitGx + 100,
        `early recovered tx should backfill right after lastInitGx (${lastInitGx}), landed at ${earlyBlip.gridX}`
    );
    assert(
        earlyBlip.gridX < lateBlip.gridX,
        `resync must preserve chronological order (early=${earlyBlip.gridX} < late=${lateBlip.gridX})`
    );
    // And trailing empty void must be compacted rather than turning 150 txs into sparse dust.
    assert(
        state.getState().virtualX < lastInitGx + 500,
        `expected resync to compact unused gap, virtualX=${state.getState().virtualX} (lastInitGx=${lastInitGx})`
    );

    // 20c. Quiet 20m hidden tab with only 20 arrivals must NOT carve a 1,500px empty desert.
    resetState({ virtualX: 500, zoom: 1.0, height: 600, autoFollow: true });
    document.hidden = true;
    for (let k = 0; k < 20; k++) {
        const id = txid(92000 + k);
        const ts = nowSec - 1200 + k * 60;
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: ts }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, ts, 400, 200, 50000, 0, '', 0] }));
    }
    document.hidden = false;
    window._hbRecoverTimeline(1200);
    const deltaX = state.getState().virtualX - 500;
    assert(deltaX <= 120, `quiet 20-tx hidden tab carved too wide a desert: deltaX=${deltaX}px`);

    // 20d. Composable Fee Band + multi-select X-Ray spotlight predicate parity with Rust TxFlags.
    const F_RBF = 1 << 7, F_SEGWIT = 1 << 8, F_META = 1 << 9, F_P2A = 1 << 12, F_V3 = 1 << 13, F_RUNES = 1 << 15;
    const bPending = { feeRate: null, feePending: true, flags: 0 };
    const bLegacy = { feeRate: 0.5, feePending: false, flags: F_META | F_RBF };
    const bTrucP2a = { feeRate: 3.0, feePending: false, flags: F_META | F_SEGWIT | F_V3 | F_P2A };
    const bRunesLow = { feeRate: 0.8, feePending: false, flags: F_META | F_SEGWIT | F_RUNES };
    assert(!timeline.blipMatchesSpotlight(bPending, -1, 1 << 2), 'unenriched pending tx must not match Legacy');
    assert(timeline.blipMatchesSpotlight(bLegacy, -1, (1 << 0) | (1 << 2)), 'legacy RBF tx must match RBF + Legacy');
    assert(timeline.blipMatchesSpotlight(bTrucP2a, -1, (1 << 4) | (1 << 5)), 'v3+P2A tx must match P2A + v3/TRUC');
    assert(!timeline.blipMatchesSpotlight(bRunesLow, -1, (1 << 4) | (1 << 5)), 'non-P2A tx must not match P2A + v3/TRUC');
    assert(timeline.blipMatchesSpotlight(bRunesLow, 1, 1 << 7), '<1 sat/vB Runes tx must match band 1 + Runes');
    assert(!timeline.blipMatchesSpotlight(bRunesLow, 3, 1 << 7), '<1 sat/vB Runes tx must not match band 3 + Runes');
});

// ── Scenario 21: Overnight soak (throttled rAF, aged clamping, hidden resync ghost/desert) ──
runScenario('21. Overnight soak (1fps throttled bursts, aged clamping, 8h hidden resync, unresolved hidden pending)', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const segStats = (seg) => {
        const entries = Object.entries(seg._colHeights || {})
            .filter(([, h]) => h > 0)
            .map(([x, h]) => [Number(x), h])
            .sort((a, b) => a[0] - b[0]);
        let maxH = 0;
        let maxGapPx = 0;
        for (let i = 0; i < entries.length; i++) {
            if (entries[i][1] > maxH) maxH = entries[i][1];
            if (i > 0) maxGapPx = Math.max(maxGapPx, entries[i][0] - entries[i - 1][0] - 5);
        }
        return { count: seg._blipsByTxid.size, maxH, maxGapPx };
    };

    // 21a. Sustained 1fps / 0.5Hz occluded-window batches (<=200 txs/frame) must NOT stack skyscrapers (>190px)
    resetState({
        virtualX: 1000, zoom: 1.0, width: 1440, height: 600,
        autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 600,
    });
    let s = state.getState();
    s.timeline[0]._carryEndX = 900;
    for (let b = 0; b < 15; b++) {
        s.virtualX += 2.5; // 1fps clamped dt=0.5s * 5px/s
        for (let i = 0; i < 120; i++) {
            const id = txid(940000 + b * 120 + i);
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: nowSec }));
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, nowSec, 400, 200, 50000, 0, '', 0] }));
        }
        sse.flushTxBatch(Date.now() + 500);
    }
    const st21a = segStats(s.timeline[s.timeline.length - 1]);
    assert(st21a.count === 1800, `21a expected 1800 bricks, got ${st21a.count}`);
    assert(st21a.maxH <= 190, `21a throttled 1fps burst built skyscraper! maxH=${Math.round(st21a.maxH)}px`);

    // 21b. Heavily aged/rebroadcast txs (>30s old) must fan cleanly without piling a tower on liveMinX
    resetState({
        virtualX: 800, zoom: 1.0, width: 1440, height: 600,
        autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 600,
    });
    s = state.getState();
    s.timeline[0]._carryEndX = 500;
    for (let b = 0; b < 8; b++) {
        for (let i = 0; i < 150; i++) {
            const id = txid(950000 + b * 150 + i);
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: nowSec - 600 }));
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, nowSec - 600, 400, 200, 50000, 0, '', 0] }));
        }
        sse.flushTxBatch(Date.now() + 500);
    }
    const st21b = segStats(s.timeline[s.timeline.length - 1]);
    assert(st21b.count === 1200, `21b expected 1200 aged bricks, got ${st21b.count}`);
    assert(st21b.maxH <= 190, `21b aged txs built boundary skyscraper! maxH=${Math.round(st21b.maxH)}px`);

    // 21c. 8h hidden overnight soak: 10 blocks observed+details while hidden, hidden SSE resync with
    //      6k turnover, post-resync hidden txs, then morning wake-up.
    //      Verifies: zero pending bloat while hidden, zero _pendingCarry ghost resurrection,
    //      zero 1,600px empty desert, and height <= 190px.
    resetState({
        virtualX: 1000, zoom: 1.0, width: 1440, height: 600,
        autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 29000,
    });
    s = state.getState();
    const init10k = [];
    for (let i = 0; i < 10000; i++) {
        init10k.push([txid(960000 + i), nowSec - 30000 + i, 200, 200, 50000, 0, '', i]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: init10k,
        recent_blocks: [{
            hash: 'a1'.repeat(32), height: 970000, timestamp: nowSec - 29000,
            tx_count: 2000, total_fees: 5000000, size: 1500000, weight: 3900000,
        }],
        pending_blocks: [], recent_confirmations: [], coverage: { status: 'complete' },
    }), false);
    drainRafs();

    document.hidden = true;
    s._hiddenSince = (Date.now() / 1000) - 28800;
    for (let k = 1; k <= 10; k++) {
        const hk = (0xb0 + k).toString(16).padStart(2, '0').repeat(32);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: hk, observed_at: nowSec - 28800 + k * 600 }));
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'block_details', hash: hk, height: 970000 + k, timestamp: nowSec - 28800 + k * 600,
            tx_count: 2000, total_fees: 5000000, size: 1500000, weight: 3900000,
        }));
    }
    assert(s.timeline.filter((g) => g.type === 'pending_block').length === 0,
        '21c: block_observed while hidden must not accumulate pending_block slots on timeline');

    const resyncBlocks = [];
    for (let k = 1; k <= 10; k++) {
        resyncBlocks.push({
            hash: (0xb0 + k).toString(16).padStart(2, '0').repeat(32),
            height: 970000 + k, timestamp: nowSec - 28800 + k * 600,
            tx_count: 2000, total_fees: 5000000, size: 1500000, weight: 3900000,
        });
    }
    const resyncTxs = init10k.slice(6000); // 4,000 survivors
    for (let j = 0; j < 6000; j++) {
        resyncTxs.push([txid(980000 + j), nowSec - 300 + (j % 300), 200, 200, 50000, 0, '', j]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: resyncTxs, recent_blocks: resyncBlocks,
        pending_blocks: [], recent_confirmations: [], coverage: { status: 'complete' },
    }), true);
    assert(!s._pendingCarry && !s._carryRaf, '21c: resync must cancel any in-flight carry');
    assert((s._blockQueue || []).length === 0, '21c: resync must clear stale hidden _blockQueue');
    assert((s._hiddenTxMap ? s._hiddenTxMap.size : 0) === 0, '21c: resync must clear stale _hiddenTxMap');

    for (let j = 0; j < 1500; j++) {
        const id = txid(990000 + j);
        const ts = nowSec - 60 + (j % 60);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: ts }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, ts, 200, 200, 50000, 0, '', j] }));
    }
    document.hidden = false;
    window._hbRecoverTimeline(28800);
    drainRafs();
    const st21c = segStats(s.timeline[s.timeline.length - 1]);
    assert(st21c.count === 11500, `21c expected exact 11500 bricks (0 ghosts), got ${st21c.count}`);
    assert(st21c.maxH <= 190, `21c overnight hidden resync + wake built skyscraper! maxH=${Math.round(st21c.maxH)}px`);
    assert(st21c.maxGapPx <= 150, `21c overnight hidden resync + wake left empty desert! maxGapPx=${Math.round(st21c.maxGapPx)}px`);

    // 21d. Unresolved block_observed while hidden is cleanly reserved as pending_block on wake-up
    const H_PEND = 'e9'.repeat(32);
    document.hidden = true;
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: H_PEND, observed_at: nowSec - 5 }));
    assert(!s.timeline.some((g) => g.type === 'pending_block' && g.hash === H_PEND),
        '21d: pending slot deferred while hidden');
    document.hidden = false;
    window._hbRecoverTimeline(10);
    assert(s.timeline.some((g) => g.type === 'pending_block' && g.hash === H_PEND),
        '21d: unresolved hidden block_observed must reserve pending_block slot on wake-up');

    // 21e. Resync with missed blocks AND an active pending_block places pre-pending txs LEFT of the pending slot
    const H_PEND2 = 'ea'.repeat(32);
    const resyncPrePost = [];
    for (let p = 0; p < 50; p++) resyncPrePost.push([txid(995000 + p), nowSec - 120 + p, 300, 200, 50000, 0, '', p]);
    for (let q = 0; q < 10; q++) resyncPrePost.push([txid(996000 + q), nowSec - 2, 300, 200, 50000, 0, '', 100 + q]);
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: resyncPrePost,
        recent_blocks: resyncBlocks.concat([{
            hash: 'c1'.repeat(32), height: 970011, timestamp: nowSec - 150,
            tx_count: 2000, total_fees: 5000000, size: 1500000, weight: 3900000,
        }]),
        pending_blocks: [{ hash: H_PEND2, observed_at: nowSec - 10, height: null }],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), true);
    const pIdx2 = s.timeline.findIndex((g) => g.type === 'pending_block' && g.hash === H_PEND2);
    assert(pIdx2 > 0, '21e: pending_block reserved after missed block resync');
    const preSeg2 = s.timeline[pIdx2 - 1];
    const postSeg2 = s.timeline[pIdx2 + 1];
    assert(preSeg2 && preSeg2._blipsByTxid.size === 50,
        `21e: expected 50 pre-pending bricks LEFT of pending slot, got ${preSeg2 ? preSeg2._blipsByTxid.size : 0}`);
    assert(postSeg2 && postSeg2._blipsByTxid.size === 10,
        `21e: expected 10 post-pending bricks RIGHT of pending slot, got ${postSeg2 ? postSeg2._blipsByTxid.size : 0}`);
});

runScenario('22. Mobile foundation invariants (mid-snapshot stall recovery, pending_block post-bucket coords, O(1) hit-test)', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 22a. Exact reproduction of mobile production bug:
    //      Large 12k-tx initial snapshot starts chunked placement on narrow mobile
    //      viewport (width=390, height=740). Before rAF drains the remaining chunks,
    //      a >5s mobile stall / app switch triggers `_hbRecoverTimeline(6.5)`.
    //      Must NEVER shrink `virtualX` below the planned snapshot footprint or leave
    //      a single brick sitting to the right of the green live dot (`s.virtualX`).
    resetState({
        virtualX: 500, zoom: 1.6, width: 390, height: 740,
        autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 120,
        lastFrameTime: nowSec - 8,
    });
    let s = state.getState();
    const init12k = [];
    for (let i = 0; i < 12000; i++) {
        init12k.push([txid(700000 + i), nowSec - 3600 + Math.floor(i / 4), 100, 200, 50000, 0, '', i]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: init12k,
        recent_blocks: [{
            hash: 'd1'.repeat(32), height: 979000, timestamp: nowSec - 120,
            tx_count: 2000, total_fees: 5000000, size: 1500000, weight: 3900000,
        }],
        pending_blocks: [], recent_confirmations: [], coverage: { status: 'complete' },
    }), false);
    // Snapshot install itself must reset lastFrameTime so drawFrame doesn't misclassify
    // slow mobile snapshot parsing as a 5s+ hidden-tab stall.
    assert(Math.abs((Date.now() / 1000) - s.lastFrameTime) < 2,
        '22a: hbV2InstallSnapshot must refresh lastFrameTime');
    assert(s._pendingSnapshot && s._historyRaf,
        '22a: 12k initial snapshot should still have chunks queued before drainRafs');
    const preRecoverVirtX = s.virtualX;
    // Simulate a brief tab switch / stall firing recoverTimeline mid-chunk.
    window._hbRecoverTimeline(6.5);
    assert(s.virtualX >= preRecoverVirtX,
        `22a: recoverTimeline mid-snapshot shrank virtualX! before=${preRecoverVirtX}, after=${s.virtualX}`);
    drainRafs(200);
    const tailSeg = s.timeline[s.timeline.length - 1];
    assert(tailSeg._blipsByTxid.size === 12000,
        `22a: expected all 12000 bricks placed, got ${tailSeg._blipsByTxid.size}`);
    let pastHeadCount = 0;
    let maxBrickX = -Infinity;
    for (let bi = 0; bi < tailSeg.blips.length; bi++) {
        const b = tailSeg.blips[bi];
        if (!b || b._removed) continue;
        if (b.x > maxBrickX) maxBrickX = b.x;
        if (b.x + 5 > s.virtualX || b.gridX + 5 > s.virtualX) pastHeadCount++;
    }
    assert(pastHeadCount === 0,
        `22a: ${pastHeadCount} bricks sit past live sweep head! maxBrickX=${maxBrickX}, virtualX=${s.virtualX}`);

    // 22b. Cold load with pending_block + post-pending arrivals (fixes swapped buildBlip args):
    //      Every post-pending brick must sit inside postSeg (`gridX >= postSeg.x_start`,
    //      `gridX === x`, `gridX + 5 <= virtualX`) and stack cleanly with non-overlapping stackY.
    resetState({
        virtualX: 500, zoom: 1.6, width: 390, height: 740,
        autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 300,
    });
    s = state.getState();
    const H_PEND_COLD = 'f1'.repeat(32);
    const coldTxs = [];
    for (let i = 0; i < 25; i++) {
        coldTxs.push([txid(720000 + i), nowSec - 10, 300, 200, 50000, 0, '', 10 + i]);
    }
    // Same-second post-pending arrivals distinguished by observed_order > 100
    for (let j = 0; j < 15; j++) {
        coldTxs.push([txid(721000 + j), nowSec - 10, 600, 200, 50000, 0, '', 101 + j]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: coldTxs,
        recent_blocks: [{
            hash: 'd2'.repeat(32), height: 979001, timestamp: nowSec - 300,
            tx_count: 2000, total_fees: 5000000, size: 1500000, weight: 3900000,
        }],
        pending_blocks: [{ hash: H_PEND_COLD, observed_at: nowSec - 10, height: null, observed_order: 100 }],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), false);
    drainRafs(50);
    const pIdxCold = s.timeline.findIndex((g) => g.type === 'pending_block' && g.hash === H_PEND_COLD);
    assert(pIdxCold > 0, '22b: pending_block reserved on cold load');
    const preCold = s.timeline[pIdxCold - 1];
    const postCold = s.timeline[pIdxCold + 1];
    assert(preCold._blipsByTxid.size === 25,
        `22b: expected 25 pre-pending bricks (observed_order <= 100), got ${preCold._blipsByTxid.size}`);
    assert(postCold._blipsByTxid.size === 15,
        `22b: expected 15 post-pending bricks (observed_order > 100), got ${postCold._blipsByTxid.size}`);
    let nonZeroStacks = 0;
    for (let k = 0; k < postCold.blips.length; k++) {
        const pb = postCold.blips[k];
        assert(pb.gridX === pb.x, `22b: post-pending blip gridX (${pb.gridX}) !== x (${pb.x})`);
        assert(pb.gridX >= postCold.x_start,
            `22b: post-pending blip gridX (${pb.gridX}) < postSeg.x_start (${postCold.x_start})`);
        assert(pb.gridX + 5 <= s.virtualX,
            `22b: post-pending blip gridX (${pb.gridX}) past virtualX (${s.virtualX})`);
        if (pb.stackY > 0) nonZeroStacks++;
    }
    assert(nonZeroStacks > 0, '22b: 15 post-pending bricks must stack vertically (non-zero stackY)');

    // 22c. O(1) column-indexed hit-testing parity (blipAtCanvasXY & blipAtVirtualX)
    const sample = postCold.blips[Math.floor(postCold.blips.length / 2)];
    sample.timestamp = nowSec - 5; // ensure already visible
    s.zoom = 6.0;
    s.viewOffset = sample.x - (s.width * 0.5) / s.zoom;
    const baseY = s.height * 0.55;
    const hs = timeline.brickHeightScale(s.zoom);
    const sampleCx = blips.virtualToCanvas(sample.gridX);
    const sampleCy = baseY - (sample.stackY + sample.brickH * 0.5) * hs;
    const hit2d = blips.blipAtCanvasXY(sampleCx, sampleCy, baseY);
    assert(hit2d && hit2d.txid === sample.txid,
        `22c: blipAtCanvasXY missed indexed brick! expected ${sample.txid}, got ${hit2d ? hit2d.txid : null}`);
    const hitMiss = blips.blipAtCanvasXY(sampleCx, 2, baseY);
    assert(hitMiss === null, '22c: blipAtCanvasXY should return null in empty sky');
    const hit1d = blips.blipAtVirtualX(sample.x + 0.5, 4);
    assert(hit1d && hit1d.gridX === sample.gridX,
        '22c: blipAtVirtualX missed indexed column');

    // 22d. Smooth 60fps live arrivals must NEVER hop _hb.virtualX forward when
    //      bricks land in the current head column (`Math.floor(virtualX / 5) * 5`).
    const smoothVirtX = Math.floor(s.virtualX / 5) * 5 + 1.25;
    s.virtualX = smoothVirtX;
    for (let li = 0; li < 5; li++) {
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'tx_details',
            tx: [txid(730000 + li), nowSec, 400, 200, 50000, 0, '', 0],
        }));
        sse.flushTxBatch(Date.now() + 200);
    }
    assert(s.virtualX === smoothVirtX,
        `22d: live arrival hopped virtualX! before=${smoothVirtX}, after=${s.virtualX}`);
});

// ---------------------------------------------------------------------------
// Scenario 23: Strict 2D hit-testing — empty sky above bricks, empty space
//              below timeline, and HTML overlays never open stray tooltips
// ---------------------------------------------------------------------------
runScenario('23. Strict 2D hit-testing ignores empty sky, open bottom space & overlays', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({ width: 900, height: 500, virtualX: 300, zoom: 1.5, viewOffset: 0 });
    const baseY = s.height * 0.55; // 275px

    // Add one block segment with a modest spike (R peak -60, S dip +25) and a flatline with a brick
    const blkSeg = {
        type: 'block',
        height: 900100,
        x_start: 40,
        x_end: 90,
        points: [0, -15, 10, -60, 25, 0, -10, 0],
    };
    const flatSeg = {
        type: 'flatline',
        x_start: 90,
        x_end: null,
        blips: [],
    };
    s.timeline = [blkSeg, flatSeg];
    const brick = sse.buildBlip(
        { txid: txid(9101), first_seen: nowSec - 10, fee: 500, vsize: 200, value: 10000 },
        160, 160, 0, nowSec - 5, true,
    );
    brick.brickW = 4;
    brick.brickH = 8;
    brick.stackY = 0;
    sse.registerBlipInSeg(flatSeg, brick);

    // 23a. blockAtCanvasXY hits inside spike + #height label, misses empty sky / bottom space
    const blkMidVx = 65;
    assert(blips.blockAtCanvasXY(blkMidVx, baseY - 30, baseY, 10) === blkSeg,
        '23a: blockAtCanvasXY missed PQRST spike');
    assert(blips.blockAtCanvasXY(blkMidVx, baseY + 35, baseY, 10) === blkSeg,
        '23a: blockAtCanvasXY missed #height label under spike');
    assert(blips.blockAtCanvasXY(blkMidVx, 10, baseY, 10) === null,
        '23a: blockAtCanvasXY matched empty sky far above spike');
    assert(blips.blockAtCanvasXY(blkMidVx, baseY + 140, baseY, 10) === null,
        '23a: blockAtCanvasXY matched empty space far below spike');

    // 23b. Wire up fake canvas + window event listeners via setupInputHandlers
    const canvasListeners = {};
    const winListeners = {};
    const origAdd = window.addEventListener;
    const origRem = window.removeEventListener;
    window.addEventListener = (evt, fn) => { winListeners[evt] = fn; };
    window.removeEventListener = () => {};
    const fakeCanvas = {
        style: {},
        getBoundingClientRect: () => ({ left: 0, top: 0, width: 900, height: 500 }),
        addEventListener: (evt, fn) => { canvasListeners[evt] = fn; },
        removeEventListener: () => {},
    };
    try {
        interaction.setupInputHandlers(fakeCanvas);
        const fireMove = (x, y, target = fakeCanvas) => {
            winListeners.mousemove({ clientX: x, clientY: y, target });
        };
        const brickCx = blips.virtualToCanvas(brick.gridX);

        // Hover directly on brick at 1.5x zoom -> hits brick
        fireMove(brickCx, baseY - 4);
        assert(s.hoveredBlip === brick, '23b: hovering directly on brick should hit it');
        assert(s.hoveredFlatline === null, '23b: hovering brick must not set hoveredFlatline');

        // Hover empty sky 120px above the brick -> NO random brick tooltip!
        fireMove(brickCx, baseY - 120);
        assert(s.hoveredBlip === null, '23b: empty sky above brick must not trigger hoveredBlip');
        assert(s.hoveredFlatline === null, '23b: empty sky must not trigger hoveredFlatline');

        // Hover empty space 60px below timeline -> NO flatline tooltip!
        fireMove(brickCx, baseY + 60);
        assert(s.hoveredFlatline === null, '23b: open space below timeline must not trigger hoveredFlatline');
        assert(s.hoveredBlip === null, '23b: open space below timeline must not trigger hoveredBlip');

        // Hover directly on the EKG baseline wire -> DOES show flatline tooltip
        fireMove(brickCx + 30, baseY + 2);
        assert(s.hoveredFlatline && s.hoveredFlatline.segment === flatSeg,
            '23b: hovering directly on EKG wire should still show flatline tooltip');

        // Hover over an HTML overlay element (e.g. bottom TX drawer) -> clears canvas hover
        fireMove(brickCx, baseY - 4, { id: 'heartbeat-pinned-tx-panel' });
        assert(s.hoveredBlip === null && s.hoveredFlatline === null && s.hoveredBlock === null,
            '23b: hovering over HTML overlay must clear canvas tooltips');
    } finally {
        window.addEventListener = origAdd;
        window.removeEventListener = origRem;
    }
});

// ---------------------------------------------------------------------------
// Scenario 24: Fast 60fps TX bursts never teleport virtualX (no timeline hitch)
// ---------------------------------------------------------------------------
runScenario('24. Fast 60fps TX bursts never hitch virtualX while scaling advance rate smoothly', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({
        virtualX: 915, zoom: 1.0, width: 1440, height: 600,
        autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 20,
        _lastRawFrameDt: 0.016,
    });
    const liveSeg = s.timeline[0];
    liveSeg._carryEndX = 900; // tight 15px post-carry window

    const rateQuiet = render.computeLiveAdvanceRate(s, liveSeg);
    // Simulate 20 rapid 60fps frames with 12 txs arriving each frame (240 txs total)
    for (let f = 0; f < 20; f++) {
        const beforeVx = s.virtualX;
        for (let i = 0; i < 12; i++) {
            const id = txid(960000 + f * 12 + i);
            sse.hbV2ApplyEffect(JSON.stringify({
                type: 'membership_add',
                txid: id,
                first_seen: nowSec,
            }));
            sse.hbV2ApplyEffect(JSON.stringify({
                type: 'tx_details',
                tx: [id, nowSec, 400, 200, 50000, 0, '', 0],
            }));
        }
        sse.flushTxBatch(Date.now() + 200);
        assert(
            s.virtualX === beforeVx,
            `24: frame ${f} hitched virtualX from ${beforeVx} to ${s.virtualX} during 60fps live burst!`,
        );
    }
    assert(liveSeg._blipsByTxid.size === 240, `24: expected 240 bricks placed, got ${liveSeg._blipsByTxid.size}`);
    const rateBusy = render.computeLiveAdvanceRate(s, liveSeg);
    assert(
        rateBusy > state.FLATLINE_PX_PER_SEC && rateBusy <= state.FLATLINE_PX_PER_SEC * 2.01,
        `24: expected smooth burst advance rate in (5, 10], got ${rateBusy}`,
    );
    assert(
        rateQuiet < state.FLATLINE_PX_PER_SEC * 0.5,
        `24: expected calm idle advance rate < 2.5 px/s, got ${rateQuiet}`,
    );
});

// ---------------------------------------------------------------------------
// Scenario 25: Reliability pass invariants (pinch 1-finger lift, touchcancel,
//              mid-reveal resync abort, double-flash color guard, _removedTxids)
// ---------------------------------------------------------------------------
runScenario('25. Reliability invariants (pinch re-anchor, touchcancel, mid-reveal resync, double-flash, _removedTxids)', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 25a. Pinch 1-finger lift re-anchors remaining finger instead of snapping to pre-pinch offset
    const s = resetState({ width: 400, height: 600, virtualX: 500, zoom: 1.0, viewOffset: 100 });
    const canvasListeners = {};
    const origAdd = window.addEventListener;
    const origRem = window.removeEventListener;
    window.addEventListener = () => {};
    window.removeEventListener = () => {};
    const fakeCanvas = {
        style: {},
        getBoundingClientRect: () => ({ left: 0, top: 0, width: 400, height: 600 }),
        addEventListener: (evt, fn) => { canvasListeners[evt] = fn; },
        removeEventListener: () => {},
    };
    try {
        interaction.setupInputHandlers(fakeCanvas);
        // Single finger down at x=100 -> sets dragStartOffset=100
        canvasListeners.touchstart({ touches: [{ clientX: 100, clientY: 200 }] });
        // Second finger down -> pinch zooms and shifts viewOffset to 260
        canvasListeners.touchstart({ touches: [{ clientX: 100, clientY: 200 }, { clientX: 200, clientY: 200 }] });
        canvasListeners.touchmove({
            preventDefault: () => {},
            touches: [{ clientX: 50, clientY: 200 }, { clientX: 250, clientY: 200 }],
        });
        const postPinchOffset = s.viewOffset;
        // Lift 1 finger (1 touch remains at clientX=50)
        canvasListeners.touchend({ touches: [{ clientX: 50, clientY: 200 }], changedTouches: [{ clientX: 250, clientY: 200 }] });
        // Move remaining finger 2px -> must stay near postPinchOffset, NOT snap back toward 100!
        canvasListeners.touchmove({
            preventDefault: () => {},
            touches: [{ clientX: 52, clientY: 200 }],
        });
        assert(
            Math.abs(s.viewOffset - postPinchOffset) < 5,
            `25a: 1-finger lift after pinch teleported viewOffset from ${postPinchOffset} to ${s.viewOffset}`,
        );
        // touchcancel must cleanly clear dragging & pinching
        canvasListeners.touchcancel({});
        assert(!s.isDragging && !s._pinching, '25a: touchcancel must reset drag/pinch flags');
    } finally {
        window.addEventListener = origAdd;
        window.removeEventListener = origRem;
    }

    // 25b. Overlapping AND sequential heartbeatFlash calls always restore live green
    const sf = resetState({
        currentColor: '#facc15',
        prevColor: '#facc15',
        lastBlockTime: Math.floor(Date.now() / 1000) - 2,
        nextBlockFee: 2,
        mempoolMB: 5,
    });
    const scheduledFlashes = [];
    const origSetTimeout = globalThis.setTimeout;
    const origClearTimeout = globalThis.clearTimeout;
    let fakeTimerSeq = 1;
    globalThis.setTimeout = (fn) => {
        const id = fakeTimerSeq++;
        scheduledFlashes.push({ id, fn, cleared: false });
        return id;
    };
    globalThis.clearTimeout = (id) => {
        const entry = scheduledFlashes.find((e) => e.id === id);
        if (entry) entry.cleared = true;
    };
    try {
        // Overlapping double flash on Block #1
        vitals.heartbeatFlash();
        assert(sf._flashColor === '#facc15' && sf.currentColor === '#ffffff', '25b: first flash should save pre-flash color and flash white');
        vitals.heartbeatFlash();
        assert(sf._flashColor === '#facc15' && sf._preFlashColor === '#facc15',
            `25b: overlapping flash overwrote saved color with ${sf._flashColor}`);
        // Fire active 200ms callback -> must clear _flashTimer and snap to fresh green (#00e676)
        const active1 = scheduledFlashes.filter((e) => !e.cleared);
        assert(active1.length === 1, `25b: expected 1 active timer, got ${active1.length}`);
        active1[0].fn();
        assert(sf._flashTimer === null, '25b: flash callback must clear _flashTimer');
        assert(sf.currentColor === '#00e676' && sf.prevColor === '#00e676' && sf.targetColor === '#00e676',
            `25b: post-block flash should restore live green #00e676, got ${sf.currentColor}`);

        // Sequential Block #2 flash AFTER Block #1 timer finished
        vitals.heartbeatFlash();
        assert(sf._flashColor === '#00e676' && sf.currentColor === '#ffffff',
            `25b: sequential second block flash must re-arm _flashColor, got ${sf._flashColor}`);
        const active2 = scheduledFlashes.slice(2).filter((e) => !e.cleared);
        assert(active2.length === 1, `25b: expected 1 timer for sequential flash, got ${active2.length}`);
        active2[0].fn();
        assert(sf._flashTimer === null && sf.currentColor === '#00e676',
            `25b: sequential second block flash stayed stuck at ${sf.currentColor}`);
    } finally {
        globalThis.setTimeout = origSetTimeout;
        globalThis.clearTimeout = origClearTimeout;
    }

    // 25c. maybeClearRemovedTxids clears even while _pendingAdds has live txs
    const sr = resetState({});
    sr._pendingAdds.set(txid(1), { tx: { txid: txid(1) }, queuedAtMs: Date.now() });
    sr._removedTxids.add(txid(2));
    sse.maybeClearRemovedTxids(sr);
    assert(sr._removedTxids.size === 0, '25c: _removedTxids must clear when no async chunk/reveal is active');

    // 25d. Mid-reveal resync snapshot aborts _hb._reveal so stale leftovers never resurrect
    const sv = resetState({ virtualX: 300, width: 800, height: 500 });
    sv._reveal = { phase: 'harvest', oldSeg: sv.timeline[0], newSeg: sv.timeline[0], leftovers: [{ txid: txid(999) }] };
    sse.hbV2InstallSnapshot(JSON.stringify({
        recent_blocks: [],
        transactions: [[txid(500), nowSec - 5, 500, 200, 10000, 0, '', 1]],
    }), true);
    assert(state.getState()._reveal === null, '25d: resync snapshot must abort active _reveal');

    // 25e. NaN vitals safely fall back instead of reporting Critical / Tachycardia
    const tNan = vitals.computeTemperature(NaN);
    assert(tNan.label === 'Healthy', `25e: NaN temperature should fall back to Healthy, got ${tNan.label}`);
    const bpNan = vitals.computeBloodPressure(NaN, NaN);
    assert(bpNan.label === 'Normal', `25e: NaN BP should fall back to Normal, got ${bpNan.label}`);
});

// ---------------------------------------------------------------------------
// Scenario 26: Pass 1 performance invariants (_txBatchQueue Map O(1) upgrades
// & deletes, reveal trickle FIFO ordering, Rhythm Strip offscreen cache blit)
// ---------------------------------------------------------------------------
runScenario('26. Pass 1 perf invariants (Map _txBatchQueue, trickle order, Rhythm Strip offscreen cache)', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({ virtualX: 400, width: 800, height: 500 });
    const id1 = txid(2601);
    const id2 = txid(2602);
    const id3 = txid(2603);

    // Put id1 & id2 into _txBatchQueue Map, upgrade id1 in place via tx_details,
    // delete id2 via membership_remove, and verify O(1) Map behavior.
    s._txBatchQueue.set(id1, { txid: id1, first_seen: nowSec - 3, fee: null, vsize: null, value: 12345 });
    s._txBatchQueue.set(id2, { txid: id2, first_seen: nowSec - 2, fee: 400, vsize: 200, value: 50000 });
    s._txBatchQueue.set(id3, { txid: id3, first_seen: nowSec - 1, fee: 800, vsize: 200, value: 60000 });

    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details',
        tx: [id1, 0, 1000, 200, null, 0, ''],
    }));
    const upgraded = s._txBatchQueue.get(id1);
    assert(upgraded && upgraded.fee === 1000 && upgraded.value === 12345 && upgraded.first_seen === nowSec - 3,
        '26a: Map _txBatchQueue must upgrade tx_details in place while preserving value & first_seen');

    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'membership_remove',
        txids: [id2],
    }));
    assert(!s._txBatchQueue.has(id2) && s._txBatchQueue.size === 2,
        `26b: membership_remove must delete id2 from Map _txBatchQueue (size=${s._txBatchQueue.size})`);

    sse.flushTxBatch(Date.now());
    const liveSeg = s.timeline[s.timeline.length - 1];
    assert(liveSeg._blipsByTxid.has(id1) && !liveSeg._blipsByTxid.has(id2) && liveSeg._blipsByTxid.has(id3),
        '26c: flushTxBatch must place id1 & id3 from Map queue and skip removed id2');
    assert(s._txBatchQueue.size === 0, '26d: flushTxBatch must drain Map queue');

    // 26e. Rhythm strip offscreen canvas caching: slider scrub reuses cached
    // waveform via drawImage without calling getBoundingClientRect or resizing.
    let drawImageCalls = 0;
    let strokeCallsMain = 0;
    let strokeCallsOff = 0;
    let rectCalls = 0;
    const makeCtx = (isOff) => ({
        setTransform() {},
        scale() {},
        fillRect() {},
        beginPath() {},
        moveTo() {},
        lineTo() {},
        stroke() { if (isOff) strokeCallsOff++; else strokeCallsMain++; },
        fillText() {},
        createLinearGradient() { return { addColorStop() {} }; },
        drawImage() { drawImageCalls++; },
    });
    const mockCanvas = {
        width: 0,
        height: 0,
        style: {},
        getBoundingClientRect() { rectCalls++; return { width: 600, height: 80, left: 0, top: 0 }; },
        getContext() { return makeCtx(false); },
        addEventListener() {},
    };
    const mockSlider = { max: '0', value: '0', oninput: null };
    const mockDetail = {
        children: [],
        textContent: '',
        replaceChildren(...nodes) { this.children = nodes; },
        appendChild(n) { this.children.push(n); },
    };
    const origGetById = document.getElementById;
    const origCreateEl = document.createElement;
    document.getElementById = (id) => {
        if (id === 'rhythm-perf-canvas') return mockCanvas;
        if (id === 'rhythm-strip-slider') return mockSlider;
        if (id === 'rhythm-strip-detail') return mockDetail;
        return origGetById ? origGetById(id) : null;
    };
    document.createElement = (tag) => {
        if (tag === 'canvas') {
            return { width: 0, height: 0, getContext() { return makeCtx(true); } };
        }
        return origCreateEl ? origCreateEl(tag) : { className: '', style: {}, textContent: '', addEventListener() {}, appendChild() {} };
    };
    try {
        const blocks = [
            { height: 900100, hash: 'aa'.repeat(32), timestamp: nowSec - 1200, tx_count: 1000, total_fees: 5000000, weight: 2000000, size: 800000, inter_block_seconds: 600 },
            { height: 900101, hash: 'bb'.repeat(32), timestamp: nowSec - 600, tx_count: 1200, total_fees: 6000000, weight: 2400000, size: 900000, inter_block_seconds: 600 },
            { height: 900102, hash: 'cc'.repeat(32), timestamp: nowSec, tx_count: 1400, total_fees: 7000000, weight: 2800000, size: 1000000, inter_block_seconds: 600 },
        ];
        vitals.renderRhythmStrip('rhythm-perf-canvas', blocks, false);
        assert(rectCalls === 1 && drawImageCalls === 1 && strokeCallsOff > 0,
            `26e: initial render should build offscreen cache (rect=${rectCalls}, drawImage=${drawImageCalls}, offStrokes=${strokeCallsOff})`);
        const offStrokesAfterInit = strokeCallsOff;
        // Scrub slider -> must hit cache, 0 extra getBoundingClientRect calls, 0 offscreen redraws!
        mockSlider.value = '1';
        mockSlider.oninput();
        assert(rectCalls === 1, `26e: slider scrub must skip getBoundingClientRect on cache hit (rect=${rectCalls})`);
        assert(strokeCallsOff === offStrokesAfterInit, '26e: slider scrub must not redraw static waveform');
        assert(drawImageCalls === 2 && strokeCallsMain >= 2,
            `26e: slider scrub must blit cached waveform via drawImage (drawImage=${drawImageCalls}, mainStrokes=${strokeCallsMain})`);
    } finally {
        document.getElementById = origGetById;
        document.createElement = origCreateEl;
    }
});

// ---------------------------------------------------------------------------
// Scenario 27: Pass 2 canvas perf invariants (zero-GC pooled brick batching,
// alpha-bucketed shatter particles, column-cached multi-band LOD & invalidation)
// ---------------------------------------------------------------------------
runScenario('27. Pass 2 canvas LOD & pooled zero-GC renderer (multi-band runs, cache invalidation, batched particles)', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({ virtualX: 600, width: 800, height: 500, zoom: 0.2, viewOffset: 0 });
    const liveSeg = s.timeline[s.timeline.length - 1];
    liveSeg.x_start = 0;

    // Populate a column at gridX=100 with two distinct fee bands (low blue + high red)
    // plus a whale notable brick, and an absorbing brick with 40 shatter particles.
    const lowTx = txid(2701);
    const highTx = txid(2702);
    const whaleTx = txid(2703);
    const b1 = sse.buildBlip({ txid: lowTx, fee: 200, vsize: 200, value: 10000, first_seen: nowSec - 10, flags: 0 }, 100, 100, 0, nowSec - 10, false);
    const b2 = sse.buildBlip({ txid: highTx, fee: 20000, vsize: 200, value: 10000, first_seen: nowSec - 10, flags: 0 }, 100, 100, b1.brickH, nowSec - 10, false);
    const b3 = sse.buildBlip({ txid: whaleTx, fee: 5000, vsize: 200, value: 2500000000, first_seen: nowSec - 10, flags: 1 }, 100, 100, b1.brickH + b2.brickH, nowSec - 10, false);
    sse.registerBlipInSeg(liveSeg, b1);
    sse.registerBlipInSeg(liveSeg, b2);
    sse.registerBlipInSeg(liveSeg, b3);

    // Add 40 absorbing blips (each 3 particles = 120 particles) sharing 1 color
    liveSeg._hasAbsorbing = true;
    for (let i = 0; i < 40; i++) {
        const ab = sse.buildBlip({ txid: txid(2800 + i), fee: 1000, vsize: 200, value: 5000, first_seen: nowSec - 20, flags: 0 }, 150, 150, i * 4, nowSec - 20, false);
        ab.fadeStart = nowSec - 0.5;
        ab.absorbOriginX = 150;
        ab.absorbTargetX = 300;
        ab.particles = [
            { offsetX: 1, offsetY: 4, speed: 1.0, arcHeight: 30, delay: 0, size: 2 },
            { offsetX: -1, offsetY: 6, speed: 1.1, arcHeight: 40, delay: 0.05, size: 2 },
            { offsetX: 0, offsetY: 8, speed: 0.9, arcHeight: 50, delay: 0.1, size: 2 },
        ];
        liveSeg.blips.push(ab);
    }

    const makeSpyCtx = () => {
        const stateObj = { fillCalls: 0, rectCalls: 0, fillRectCalls: 0, fillStyles: new Set() };
        return {
            stateObj,
            _fillStyle: '',
            set fillStyle(v) { this._fillStyle = v; stateObj.fillStyles.add(v); },
            get fillStyle() { return this._fillStyle; },
            beginPath() {},
            moveTo() {},
            lineTo() {},
            rect() { stateObj.rectCalls++; },
            fill() { stateObj.fillCalls++; },
            stroke() {},
            fillRect() { stateObj.fillRectCalls++; },
            strokeRect() {},
            save() {},
            restore() {},
        };
    };

    // 27a. Column-cached multi-band LOD preserves multiple fee-band color runs AND batches draws
    const lodSpy = makeSpyCtx();
    render.drawFlatlineBlipsLOD(lodSpy, liveSeg, -50000, 50000, 300, 0.2, nowSec);
    const col100 = liveSeg._colBlips.get(100);
    assert(col100 && col100._lod && col100._lod.runs.length >= 6,
        `27a: col._lod should cache >= 2 multi-band vertical runs (6 flat entries), got ${col100 && col100._lod ? col100._lod.runs.length : 'null'}`);
    assert(col100._lod.notableRuns.length === 3,
        `27a: col._lod should preserve whale notable run, got ${col100._lod.notableRuns.length}`);
    assert(lodSpy.stateObj.fillRectCalls === 0 && lodSpy.stateObj.fillCalls > 0 && lodSpy.stateObj.fillCalls <= 12,
        `27a: LOD + 120 shatter particles must batch via rect()+fill() with <=12 fills and 0 unbatched fillRects (fills=${lodSpy.stateObj.fillCalls}, fillRects=${lodSpy.stateObj.fillRectCalls})`);

    // 27b. Mutating a column via tx_details or registerBlipInSeg invalidates col._lod
    const cachedRef = col100._lod;
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details',
        tx: [lowTx, nowSec - 10, 40000, 200, 10000, 0, ''],
    }));
    const col100After = liveSeg._colBlips.get(100);
    assert(col100After._lod !== cachedRef, '27b: tx_details must invalidate col._lod cache');

    // 27c. Batched renderer (zoom=1.0) batches all 120 shatter particles via pooled rect()+fill()
    s.zoom = 1.0;
    const batchSpy = makeSpyCtx();
    render.drawFlatlineSegment(batchSpy, liveSeg, 600, 0, 600, 300, '#00e676', true, nowSec, 60, false);
    // Floor glow uses 2 fillRects; zero per-particle fillRects (120 particles batched into <=4 alpha tiers!)
    assert(batchSpy.stateObj.fillRectCalls <= 2 && batchSpy.stateObj.rectCalls >= 120 && batchSpy.stateObj.fillCalls <= 12,
        `27c: drawFlatlineBricksBatched must batch 120 particles into <=12 fills (fills=${batchSpy.stateObj.fillCalls}, rects=${batchSpy.stateObj.rectCalls}, fillRects=${batchSpy.stateObj.fillRectCalls})`);
});

// ---------------------------------------------------------------------------
// Scenario 28: Pass 3 non-blocking visible heavy resync (> 4,000 bricks chunks
// across rAF when visible, stays synchronous when tab is hidden)
// ---------------------------------------------------------------------------
runScenario('28. Pass 3 heavy visible resync chunks across rAF while hidden resync finishes synchronously', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const bigTxs = [];
    for (let i = 0; i < 4500; i++) {
        bigTxs.push([txid(300000 + i), nowSec - 600 + (i % 500), 400, 200, 50000, 0, '', 0]);
    }
    const payload = JSON.stringify({
        transactions: bigTxs,
        recent_blocks: [],
        pending_blocks: [],
        recent_confirmations: [],
        coverage: { status: 'complete' },
    });

    // 28a. Visible tab + 4,500 bricks -> yields after first CHUNK_SIZE (4,000), finishes on drainRafs()
    document.hidden = false;
    const sVis = resetState({ virtualX: 500, width: 1200, height: 500 });
    sse.hbV2InstallSnapshot(payload, true);
    const liveVis = sVis.timeline[sVis.timeline.length - 1];
    assert(liveVis._blipsByTxid.size < 4500 && sVis._historyRaf !== null,
        `28a: visible 4500-brick resync must yield via rAF (placed=${liveVis._blipsByTxid.size}, raf=${sVis._historyRaf})`);
    drainRafs();
    assert(liveVis._blipsByTxid.size === 4500 && sVis._historyRaf === null,
        `28a: visible resync must place all 4500 bricks after rAF drain (placed=${liveVis._blipsByTxid.size})`);

    // 28b. Hidden tab + 4,500 bricks -> completes synchronously in 1 pass (rAF paused in background)
    document.hidden = true;
    try {
        const sHid = resetState({ virtualX: 500, width: 1200, height: 500 });
        sse.hbV2InstallSnapshot(payload, true);
        const liveHid = sHid.timeline[sHid.timeline.length - 1];
        assert(liveHid._blipsByTxid.size === 4500 && sHid._historyRaf === null,
            `28b: hidden 4500-brick resync must complete synchronously (placed=${liveHid._blipsByTxid.size})`);
    } finally {
        document.hidden = false;
    }
});

// ---------------------------------------------------------------------------
// Scenario 29: Post-block reveal queue never builds a 1-3 column skyscraper &
// desktop LOD stays individual bricks through 120k (with sky-drop LOD fallback)
// ---------------------------------------------------------------------------
runScenario('29. Post-block reveal return prevents 1-3 column skyscraper + 120k desktop LOD & sky-drop fallback', () => {
    const nowSec = Date.now() / 1000;
    const s = resetState({
        virtualX: 2005, zoom: 1.6, width: 1440, height: 600,
        autoFollow: true, _revealEnabled: true, lastBlockTime: nowSec - 10,
        _lastRawFrameDt: 0.016,
    });
    const liveSeg = s.timeline[0];
    liveSeg.x_start = 0;
    liveSeg._carryEndX = 2000; // exact 1-column strip right after carried leftovers
    s._reveal = { phase: 'return', start: nowSec, entryZoom: 1.6, fitZoom: 0.1 };
    s._postRevealTrickleUntil = nowSec + 2.5;

    // Queue 240 live arrivals accumulated during reveal / back-to-back blocks.
    for (let i = 0; i < 240; i++) {
        const id = txid(990000 + i);
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'membership_add',
            txid: id,
            first_seen: Math.floor(nowSec),
        }));
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'tx_details',
            tx: [id, Math.floor(nowSec), 400, 200, 50000, 0, '', 0],
        }));
    }
    assert(s._txBatchQueue.size === 240, `29a: expected 240 queued txs, got ${s._txBatchQueue.size}`);

    // During `return`, computeLiveAdvanceRate must actively advance (>5 px/s) instead of returning 0.
    const returnRate = render.computeLiveAdvanceRate(s, liveSeg);
    assert(
        returnRate > state.FLATLINE_PX_PER_SEC && returnRate <= state.FLATLINE_PX_PER_SEC * 2.01,
        `29a: computeLiveAdvanceRate during return with 240 queued txs must be in (5, 10], got ${returnRate}`,
    );

    // Simulate 60fps frames draining the entire post-block queue smoothly.
    const dt = 1 / 60;
    let maxFrameDelta = 0;
    for (let f = 0; f < 900; f++) {
        if (f === 84) s._reveal = null; // 1.4s return beat ends
        const beforeVx = s.virtualX;
        const rate = render.computeLiveAdvanceRate(s, liveSeg);
        s.virtualX += dt * rate;
        const frameDelta = s.virtualX - beforeVx;
        if (frameDelta > maxFrameDelta) maxFrameDelta = frameDelta;
        sse.flushTxBatch();
        if (s._txBatchQueue.size === 0) break;
    }

    assert(s._txBatchQueue.size === 0, `29a: expected queue fully drained, remaining=${s._txBatchQueue.size}`);
    assert(liveSeg._blipsByTxid.size === 240, `29a: expected all 240 bricks placed, got ${liveSeg._blipsByTxid.size}`);
    assert(maxFrameDelta <= 0.25, `29a: virtualX must advance smoothly without teleports (maxDelta=${maxFrameDelta})`);

    let maxPostColH = 0;
    let minPostGx = Infinity;
    for (const [gx, col] of liveSeg._colBlips.entries()) {
        if (gx < minPostGx) minPostGx = gx;
        const h = liveSeg._colHeights[gx] || 0;
        if (h > maxPostColH) maxPostColH = h;
    }
    assert(minPostGx >= liveSeg._carryEndX + 5,
        `29a: post-block bricks must stay >= _carryEndX + 5 (${liveSeg._carryEndX + 5}), got minGx=${minPostGx}`);
    assert(maxPostColH <= 160,
        `29a: post-block columns must stay bounded (<=160px), got skyscraper=${maxPostColH}px across ${liveSeg._colBlips.size} cols`);

    // 29b. Desktop stays on individual falling bricks at 75k txs (no mid-reveal LOD switch),
    // while mobile (<640px) engages LOD above 45k, and LOD entering columns drop from above.
    const sLod = resetState({ virtualX: 500, width: 1440, height: 600, zoom: 0.05, viewOffset: 0 });
    const lodSeg = sLod.timeline[0];
    lodSeg.x_start = 0;
    const sampleB = sse.buildBlip(
        { txid: txid(995001), fee: 2000, vsize: 200, value: 10000, first_seen: nowSec - 1, flags: 0 },
        100, 100, 0, nowSec - 0.15, true,
    );
    sse.registerBlipInSeg(lodSeg, sampleB);
    lodSeg._loadFillCount = 75000;

    const makeRectSpy = () => {
        const rects = [];
        return {
            rects,
            fillStyle: '',
            globalAlpha: 1,
            beginPath() {},
            moveTo() {},
            lineTo() {},
            stroke() {},
            fillRect() {},
            strokeRect() {},
            save() {},
            restore() {},
            rect(x, y, w, h) { rects.push({ x, y, w, h }); },
            fill() {},
        };
    };

    // Desktop (1440px) at 75k: uses individual brick batcher (NOT col._lod)
    const desktopSpy = makeRectSpy();
    render.drawFlatlineSegment(desktopSpy, lodSeg, 500, -5000, 5000, 300, '#00e676', true, nowSec, 60, false);
    assert(!lodSeg._colBlips.get(100)._lod,
        '29b: desktop (1440px) at 75k must stay on individual bricks (col._lod not built)');

    // Mobile (390px) at 75k: engages LOD safety valve (>45k)
    sLod.width = 390;
    const mobileSpy = makeRectSpy();
    render.drawFlatlineSegment(mobileSpy, lodSeg, 500, -5000, 5000, 300, '#00e676', true, nowSec, 60, false);
    assert(!!lodSeg._colBlips.get(100)._lod,
        '29b: mobile (390px) at 75k must engage LOD safety valve');

    // Entering LOD column drops DOWN from above (y_entering < y_settled), never grows up from baseline
    const enterSpy = makeRectSpy();
    render.drawFlatlineBlipsLOD(enterSpy, lodSeg, -5000, 5000, 300, 0.05, nowSec);
    const settledSpy = makeRectSpy();
    render.drawFlatlineBlipsLOD(settledSpy, lodSeg, -5000, 5000, 300, 0.05, nowSec + 5);
    assert(enterSpy.rects.length > 0 && settledSpy.rects.length > 0, '29b: LOD spy should record rects');
    assert(
        enterSpy.rects[0].y < settledSpy.rects[0].y,
        `29b: entering LOD column must drop from above (enterY=${enterSpy.rects[0].y} < settledY=${settledSpy.rects[0].y})`,
    );
});

// ---------------------------------------------------------------------------
// Scenario 30: Post-perf audit hardening invariants (LOD X-Ray & fee-pending
// bitmasks, settled-column LOD anchor, live absorbing pruner _segIdx, and
// mid-reveal block_disconnected zero-duplication)
// ---------------------------------------------------------------------------
runScenario('30. Post-perf audit hardening (LOD bitmasks, settled-col anchor, live absorbing _segIdx, mid-reveal reorg)', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const makeSpotSpy = () => {
        const fills = [];
        return {
            fills,
            _fillStyle: '',
            set fillStyle(v) { this._fillStyle = v; },
            get fillStyle() { return this._fillStyle; },
            _curRects: [],
            beginPath() { this._curRects = []; },
            moveTo() {},
            lineTo() {},
            stroke() {},
            fillRect() {},
            strokeRect() {},
            save() {},
            restore() {},
            rect(x, y, w, h) { this._curRects.push({ x, y, w, h }); },
            fill() { fills.push({ style: this._fillStyle, rects: this._curRects.slice() }); },
        };
    };

    // 30a. LOD X-Ray pill bitmasks & feePending band-0 matching (including multi-pill AND)
    const s = resetState({ virtualX: 600, width: 1440, height: 600, zoom: 0.1, viewOffset: 0 });
    const seg = s.timeline[0];
    seg.x_start = 0;
    // Col 100: one RBF-only brick (flags = TX_RBF = 1<<7) + one Taproot-only brick (TX_TAPROOT = 1<<11)
    const bRbf = sse.buildBlip({ txid: txid(30001), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 20, flags: (1 << 7) | (1 << 9) }, 100, 100, 0, nowSec - 20, false);
    const bTap = sse.buildBlip({ txid: txid(30002), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 20, flags: (1 << 11) | (1 << 9) }, 100, 100, bRbf.brickH, nowSec - 20, false);
    // Col 150: feePending brick (band 0) with Inscription flag (1<<16) + Whale notable (1<<0)
    const bPendIns = sse.buildBlip({ txid: txid(30003), fee: null, vsize: null, value: 2500000000, first_seen: nowSec - 20, flags: (1 << 0) | (1 << 16) }, 150, 150, 0, nowSec - 20, false);
    sse.registerBlipInSeg(seg, bRbf);
    sse.registerBlipInSeg(seg, bTap);
    sse.registerBlipInSeg(seg, bPendIns);

    // Fee-pending band 0 spotlight must match col 150 (bright 1.00 alpha) and dim col 100 (0.10 alpha)
    s._spotlightBand = 0;
    s._spotlightXray = 0;
    const band0Spy = makeSpotSpy();
    render.drawFlatlineBlipsLOD(band0Spy, seg, -1000, 1000, 300, 0.1, nowSec);
    assert(
        band0Spy.fills.some((f) => f.style.includes('1.00)') && f.rects.some((r) => Math.abs(r.x - (150 * 0.1 - 0.5)) < 2)),
        '30a: feePending (band 0) spotlight must highlight col 150 in LOD mode',
    );
    assert(
        band0Spy.fills.some((f) => f.style.includes('0.10)') && f.rects.some((r) => Math.abs(r.x - (100 * 0.1 - 0.5)) < 2)),
        '30a: feePending (band 0) spotlight must dim non-pending col 100 in LOD mode',
    );

    // Inscription pill (1<<8) + Notable pill (1<<10) must match col 150 and dim col 100
    s._spotlightBand = -1;
    s._spotlightXray = (1 << 8) | (1 << 10);
    const insSpy = makeSpotSpy();
    render.drawFlatlineBlipsLOD(insSpy, seg, -1000, 1000, 300, 0.1, nowSec);
    assert(
        insSpy.fills.some((f) => f.style.includes('1.00)') && f.rects.some((r) => Math.abs(r.x - (150 * 0.1 - 0.5)) < 2)),
        '30a: Inscription+Notable pills must highlight col 150 in LOD mode',
    );

    // Multi-pill AND (RBF 1<<0 | Taproot 1<<3): col 100 has RBF on brick 1 and Taproot on brick 2 -> must NOT match!
    s._spotlightXray = (1 << 0) | (1 << 3);
    const andSpy = makeSpotSpy();
    render.drawFlatlineBlipsLOD(andSpy, seg, -1000, 1000, 300, 0.1, nowSec);
    assert(
        !andSpy.fills.some((f) => f.style.includes('1.00)')),
        '30a: multi-pill AND (RBF & Taproot) must NOT match col 100 when flags sit on separate bricks',
    );
    s._spotlightXray = 0;

    // 30b. Adding 1 new live brick to a settled LOD column keeps settled column anchored (dropY === 0)
    const beforeArrivalSpy = makeSpotSpy();
    render.drawFlatlineBlipsLOD(beforeArrivalSpy, seg, -1000, 1000, 300, 0.1, nowSec);
    const bLive = sse.buildBlip({ txid: txid(30004), fee: 400, vsize: 200, value: 10000, first_seen: nowSec, flags: 0 }, 100, 100, bRbf.brickH + bTap.brickH, nowSec, true);
    sse.registerBlipInSeg(seg, bLive);
    const afterArrivalSpy = makeSpotSpy();
    render.drawFlatlineBlipsLOD(afterArrivalSpy, seg, -1000, 1000, 300, 0.1, nowSec);
    const col100RectBefore = beforeArrivalSpy.fills.flatMap((f) => f.rects).find((r) => Math.abs(r.x - 9.5) < 2);
    const col100RectAfter = afterArrivalSpy.fills.flatMap((f) => f.rects).find((r) => Math.abs(r.x - 9.5) < 2);
    assert(
        col100RectBefore && col100RectAfter && Math.abs((col100RectAfter.y + col100RectAfter.h) - (col100RectBefore.y + col100RectBefore.h)) < 0.01,
        `30b: settled LOD column baseline must not detach into sky on live arrival (beforeBottom=${col100RectBefore && (col100RectBefore.y + col100RectBefore.h)}, afterBottom=${col100RectAfter && (col100RectAfter.y + col100RectAfter.h)})`,
    );

    // 30c. Live segment absorbing expiry pruner maintains _segIdx and scrubs _colBlips
    const sAbs = resetState({ virtualX: 500, width: 1000, height: 500, zoom: 1.0, viewOffset: 0 });
    const liveAbs = sAbs.timeline[0];
    liveAbs.x_start = 0;
    const aDead = sse.buildBlip({ txid: txid(30010), fee: 400, vsize: 200, value: 1000, first_seen: nowSec - 30, flags: 0 }, 100, 100, 0, nowSec - 30, false);
    const aAlive = sse.buildBlip({ txid: txid(30011), fee: 400, vsize: 200, value: 1000, first_seen: nowSec - 20, flags: 0 }, 100, 100, aDead.brickH, nowSec - 20, false);
    sse.registerBlipInSeg(liveAbs, aDead);
    sse.registerBlipInSeg(liveAbs, aAlive);
    aDead.fadeStart = nowSec - 10; // expired (>= 6.5s)
    liveAbs._hasAbsorbing = true;
    render.drawFlatlineSegment(makeSpotSpy(), liveAbs, 500, -500, 1000, 300, '#00e676', true, nowSec, 60, false);
    assert(liveAbs.blips.length === 1 && liveAbs.blips[0] === aAlive, '30c: expired absorbing brick must be pruned from liveSeg');
    assert(aAlive._segIdx === 0, `30c: surviving brick _segIdx must stay synchronized (expected 0, got ${aAlive._segIdx})`);
    assert(liveAbs._colBlips.get(100).length === 1 && liveAbs._colBlips.get(100)[0] === aAlive, '30c: expired absorbing brick must be scrubbed from _colBlips');

    // 30d. Mid-reveal block_disconnected produces zero duplicate blips in oldSeg.blips
    const sReorg = resetState({ virtualX: 500, zoom: 1.6, autoFollow: true, _revealEnabled: true });
    installTxs(30, false);
    const orphHash = 'ab'.repeat(32);
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion',
        hash: orphHash,
        height: 901000,
        confirmed_txids: [txid(0), txid(1), txid(2)],
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details',
        hash: orphHash,
        height: 901000,
        timestamp: nowSec,
        tx_count: 3,
        total_fees: 3000,
        size: 1000,
        weight: 4000,
        observed_at: nowSec,
    }));
    assert(!!sReorg._reveal && sReorg._reveal.hash === orphHash, '30d: reveal should be active before disconnect');
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_disconnected', hash: orphHash }));
    const mergedLive = sReorg.timeline[sReorg.timeline.length - 1];
    const activeBlips = mergedLive.blips.filter((b) => b && !b._removed);
    assert(
        activeBlips.length === 30 && mergedLive._blipsByTxid.size === 30,
        `30d: mid-reveal block_disconnected must restore exact 30 bricks with zero duplicates (blips=${activeBlips.length}, map=${mergedLive._blipsByTxid.size})`,
    );
});

// ── Scenario 31: Packages X-Ray pill (bit 11) + sub-filters (12..14) + 1P1C ring ─
runScenario('31. Packages X-Ray pill & sub-filters (All/1P1C/CPFP/Chains) match flags and draw cyan 1P1C ring', () => {
    const pkgFlags = (1 << 9) | (1 << 7) | timeline.TX_PACKAGE; // META_KNOWN | RBF | PACKAGE
    const rescueFlags = pkgFlags | timeline.TX_PACKAGE_1P1C;
    const cpfpFlags = pkgFlags | timeline.TX_PACKAGE_CPFP;
    const chainFlags = pkgFlags | timeline.TX_PACKAGE_CHAIN;
    const soloFlags = (1 << 9) | (1 << 7);

    assert(timeline.TX_PACKAGE === (1 << 18), 'TX_PACKAGE must equal 1 << 18');
    assert(timeline.TX_PACKAGE_1P1C === (1 << 19), 'TX_PACKAGE_1P1C must equal 1 << 19');
    assert(timeline.TX_PACKAGE_CPFP === (1 << 23), 'TX_PACKAGE_CPFP must equal 1 << 23');
    assert(timeline.TX_PACKAGE_CHAIN === (1 << 24), 'TX_PACKAGE_CHAIN must equal 1 << 24');
    assert(timeline.TX_COINJOIN === (1 << 25), 'TX_COINJOIN must equal 1 << 25');
    const cjFlags = soloFlags | timeline.TX_COINJOIN;
    assert((timeline.txXRayPillMask(soloFlags) & (1 << 11)) === 0, 'solo tx must not set pill 11');
    assert((timeline.txXRayPillMask(soloFlags) & (1 << 12)) === 0, 'solo tx must not set CoinJoin pill 12');
    assert((timeline.txXRayPillMask(cjFlags) & (1 << 12)) !== 0, 'CoinJoin tx must set pill 12');
    assert(timeline.txMatchesXRayMask(cjFlags, 1 << 12), 'txMatchesXRayMask pill 12 must match TX_COINJOIN');
    assert(!timeline.txMatchesXRayMask(soloFlags, 1 << 12), 'txMatchesXRayMask pill 12 must reject non-CoinJoin tx');
    assert((timeline.txXRayPillMask(pkgFlags) & (1 << 11)) !== 0, 'package tx must set pill 11');
    assert((timeline.txXRayPillMask(rescueFlags) & (1 << 13)) !== 0, '1P1C rescue tx must set sub-bit 13');
    assert((timeline.txXRayPillMask(cpfpFlags) & (1 << 14)) !== 0, 'CPFP tx must set sub-bit 14');
    assert((timeline.txXRayPillMask(chainFlags) & (1 << 15)) !== 0, 'Chains tx must set sub-bit 15');
    assert(timeline.txMatchesXRayMask(pkgFlags, 1 << 11), 'txMatchesXRayMask pill 11 must match TX_PACKAGE');
    assert(timeline.txMatchesXRayMask(rescueFlags, (1 << 11) | (1 << 13)), 'Packages: 1P1C must match rescue tx');
    assert(!timeline.txMatchesXRayMask(cpfpFlags, (1 << 11) | (1 << 13)), 'Packages: 1P1C must reject non-1P1C CPFP tx');
    assert(timeline.txMatchesXRayMask(cpfpFlags, (1 << 11) | (1 << 14)), 'Packages: CPFP must match CPFP tx');
    assert(timeline.txMatchesXRayMask(chainFlags, (1 << 11) | (1 << 15)), 'Packages: Chains must match 3+ chain tx');
    assert(timeline.txMatchesXRayMask(rescueFlags, (1 << 0) | (1 << 11) | (1 << 13)), 'RBF + Packages: 1P1C AND mask must match');
    assert(!timeline.txMatchesXRayMask(soloFlags, 1 << 11), 'txMatchesXRayMask pill 11 must reject solo tx');

    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({ virtualX: 500, width: 1000, height: 500, zoom: 1.0, viewOffset: 0 });
    const seg = s.timeline[0];
    seg.x_start = 0;

    const bSolo = sse.buildBlip({ txid: txid(31001), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 20, flags: soloFlags }, 100, 100, 0, nowSec - 20, false);
    const bRescue = sse.buildBlip({ txid: txid(31002), fee: 0, vsize: 140, value: 50000, first_seen: nowSec - 20, flags: rescueFlags }, 150, 150, 0, nowSec - 20, false);
    sse.registerBlipInSeg(seg, bSolo);
    sse.registerBlipInSeg(seg, bRescue);

    // Overview batched render with Packages pill active should stroke a cyan (#22d3ee) ring around bRescue
    const strokes = [];
    let curStroke = '';
    let curPathRects = [];
    const spyCtx = {
        save() {}, restore() {}, moveTo() {}, lineTo() {}, closePath() {},
        fill() {}, fillRect() {}, setLineDash() {}, createLinearGradient() { return { addColorStop() {} }; },
        beginPath() { curPathRects = []; },
        rect(x, y, w, h) { curPathRects.push({ x, y, w, h }); },
        stroke() {
            if (curPathRects.length > 0) {
                strokes.push({ style: curStroke, rects: curPathRects.slice() });
            }
        },
        get fillStyle() { return ''; }, set fillStyle(_) {},
        get strokeStyle() { return curStroke; }, set strokeStyle(v) { curStroke = v; },
        set lineWidth(_) {},
        strokeRect(x, y, w, h) { strokes.push({ style: curStroke, rects: [{ x, y, w, h }] }); },
    };

    s._spotlightBand = -1;
    s._spotlightXray = 1 << 11;
    render.drawFlatlineSegment(spyCtx, seg, 500, -500, 1000, 300, '#00e676', true, nowSec, 60, false);
    assert(
        strokes.some((st) => st.style.includes('34, 211, 238') && st.rects.length === 1),
        'Packages X-Ray spotlight must render cyan ring for TX_PACKAGE_1P1C bricks',
    );
    s._spotlightXray = 0;

    // Adversarial parity: sub-bits 13..15 require TX_PACKAGE too, and buffered tx_details ORs flags
    assert(!timeline.txMatchesXRayMask(timeline.TX_PACKAGE_1P1C, 1 << 13), 'orphan PACKAGE_1P1C without PACKAGE must not match');
    assert((timeline.txXRayPillMask(timeline.TX_PACKAGE_1P1C) & (1 << 13)) === 0, 'txXRayPillMask must gate sub-bits on TX_PACKAGE');
    const qId = txid(31099);
    s._txBatchQueue.set(qId, { txid: qId, first_seen: nowSec, fee: 0, vsize: 140, value: 50000, flags: (1 << 9) | (1 << 8), op_return_text: 'keep' });
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details',
        tx: [qId, nowSec, 0, 140, null, timeline.TX_PACKAGE | timeline.TX_PACKAGE_1P1C, '', 0],
    }));
    const mergedQ = s._txBatchQueue.get(qId);
    assert(mergedQ && (mergedQ.flags & (1 << 8)) !== 0 && (mergedQ.flags & timeline.TX_PACKAGE_1P1C) !== 0 && mergedQ.op_return_text === 'keep',
        'buffered tx_details in _txBatchQueue must OR flags and preserve op_return_text');
});

runScenario('32. Log-vsize brick heights, fee-truthful Notable fill, sparse X-Ray halo & step navigation', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({ virtualX: 800, width: 1000, height: 500, zoom: 1.0, viewOffset: 0 });
    const seg = s.timeline[0];
    seg.x_start = 0;

    // At identical 1 sat/vB fee rate, vsize drives height monotonically
    const bTiny = sse.buildBlip({ txid: txid(32001), fee: 140, vsize: 140, value: 50000, first_seen: nowSec - 30, flags: 0 }, 100, 100, 0, nowSec - 30, false);
    const bWhirlpool = sse.buildBlip({ txid: txid(32002), fee: 700, vsize: 700, value: 500000, first_seen: nowSec - 25, flags: timeline.TX_COINJOIN }, 180, 180, 0, nowSec - 25, false);
    const bWabi = sse.buildBlip({ txid: txid(32003), fee: 15000, vsize: 15000, value: 5000000, first_seen: nowSec - 15, flags: timeline.TX_COINJOIN }, 420, 420, 0, nowSec - 15, false);
    // Cheap (0.12 sat/vB) 66 kB large inscription: must stay cobalt blue (<1 sat/vB), NOT magenta/red
    const bInsc = sse.buildBlip({ txid: txid(32004), fee: 7926, vsize: 66050, value: 546, first_seen: nowSec - 20, flags: (1 << 4) | (1 << 16) }, 260, 260, 0, nowSec - 20, false);
    // Compact 140 vB Whale paying 2 sat/vB: must stay green (2-5 sat/vB) AND hit the Notable height floor
    const bWhale = sse.buildBlip({ txid: txid(32005), fee: 280, vsize: 140, value: 2500000000, first_seen: nowSec - 10, flags: 1 << 0 }, 340, 340, 0, nowSec - 10, false);

    assert(bWhirlpool.brickH > bTiny.brickH + 4, `700 vB Whirlpool (${bWhirlpool.brickH}) must be noticeably taller than 140 vB spend (${bTiny.brickH})`);
    assert(bWabi.brickH > bWhirlpool.brickH + 18, `15k vB WabiSabi (${bWabi.brickH}) must tower over 700 vB Whirlpool (${bWhirlpool.brickH})`);
    assert(bInsc.brickH > bWabi.brickH + 12, `66k vB inscription (${bInsc.brickH}) must tower over 15k vB tx (${bWabi.brickH})`);
    assert(bWhale.brickH >= 11.5, `compact 140 vB Whale must keep Notable floor >= 11.5px (got ${bWhale.brickH})`);

    assert(bInsc.notableType === 'large_inscription', 'large inscription keeps notableType');
    assert(bInsc.color === timeline.feeRateColor(7926 / 66050), '0.12 sat/vB large_inscription must use true <1 sat/vB cobalt color');
    assert(bWhale.notableType === 'whale', 'whale keeps notableType');
    assert(bWhale.color === timeline.feeRateColor(280 / 140), '2 sat/vB whale must use true 2-5 sat/vB green color');

    sse.registerBlipInSeg(seg, bTiny);
    sse.registerBlipInSeg(seg, bWhirlpool);
    sse.registerBlipInSeg(seg, bInsc);
    sse.registerBlipInSeg(seg, bWhale);
    sse.registerBlipInSeg(seg, bWabi);

    // Sparse CoinJoin X-Ray spotlight should draw emerald (52, 211, 153) beacon halos around the 2 CoinJoins
    const strokes = [];
    let curStroke = '';
    let curPathRects = [];
    const spyCtx = {
        save() {}, restore() {}, moveTo() {}, lineTo() {}, closePath() {},
        fill() {}, fillRect() {}, setLineDash() {}, createLinearGradient() { return { addColorStop() {} }; },
        beginPath() { curPathRects = []; },
        rect(x, y, w, h) { curPathRects.push({ x, y, w, h }); },
        stroke() {
            if (curPathRects.length > 0) strokes.push({ style: curStroke, rects: curPathRects.slice() });
        },
        get fillStyle() { return ''; }, set fillStyle(_) {},
        get strokeStyle() { return curStroke; }, set strokeStyle(v) { curStroke = v; },
        set lineWidth(_) {},
        strokeRect(x, y, w, h) { strokes.push({ style: curStroke, rects: [{ x, y, w, h }] }); },
    };
    s._spotlightBand = -1;
    s._spotlightXray = 1 << 12; // CoinJoin
    render.drawFlatlineSegment(spyCtx, seg, 800, -500, 1200, 300, '#00e676', true, nowSec, 60, false);
    assert(
        strokes.some((st) => st.style.includes('52, 211, 153') && st.rects.length === 2),
        'sparse CoinJoin X-Ray spotlight must render emerald beacon halos on both matching bricks',
    );

    // Stepping forward/backward wraps cleanly across the 2 CoinJoins in left-to-right order
    const step1 = JSON.parse(sse.hbV2StepSpotlight(1));
    assert(step1.txid === bWhirlpool.txid, 'first forward step jumps to leftmost CoinJoin');
    assert(step1.index === 1 && step1.total === 2, 'step1 index/total');
    assert(s._pinnedTxid === bWhirlpool.txid, 'step1 pins target tx');

    const step2 = JSON.parse(sse.hbV2StepSpotlight(1));
    assert(step2.txid === bWabi.txid && step2.index === 2, 'second forward step jumps to second CoinJoin');

    const stepWrap = JSON.parse(sse.hbV2StepSpotlight(1));
    assert(stepWrap.txid === bWhirlpool.txid && stepWrap.index === 1, 'third forward step wraps back to first CoinJoin');

    const stepBack = JSON.parse(sse.hbV2StepSpotlight(-1));
    assert(stepBack.txid === bWabi.txid && stepBack.index === 2, 'backward step wraps to last CoinJoin');
});

runScenario('33. Extended 9-band log fee colors (50-100 / 100-300 / 300+) & relative overpay stripe', () => {
    // 1. Exact boundary parity across feeBandIndex, feeRateColor, feeBandLabel, feeBandAccent
    assert(timeline.feeBandIndex(null, true) === 0, 'pending -> band 0');
    assert(timeline.feeBandIndex(0.5, false) === 1, '0.5 -> band 1');
    assert(timeline.feeBandIndex(1.0, false) === 2, '1.0 -> band 2');
    assert(timeline.feeBandIndex(2.0, false) === 3, '2.0 -> band 3');
    assert(timeline.feeBandIndex(5.0, false) === 4, '5.0 -> band 4');
    assert(timeline.feeBandIndex(15.0, false) === 5, '15.0 -> band 5');
    assert(timeline.feeBandIndex(49.9, false) === 5, '49.9 -> band 5');
    assert(timeline.feeBandIndex(50.0, false) === 6, '50.0 -> band 6 (50-100)');
    assert(timeline.feeBandIndex(99.9, false) === 6, '99.9 -> band 6 (50-100)');
    assert(timeline.feeBandIndex(100.0, false) === 7, '100.0 -> band 7 (100-300)');
    assert(timeline.feeBandIndex(299.9, false) === 7, '299.9 -> band 7 (100-300)');
    assert(timeline.feeBandIndex(300.0, false) === 8, '300.0 -> band 8 (300+)');

    assert(timeline.feeRateColor(60) === 'rgba(225, 29, 72, ', '50-100 crimson-rose');
    assert(timeline.feeRateColor(130.6) === 'rgba(217, 70, 239, ', '100-300 electric fuchsia');
    assert(timeline.feeRateColor(420) === 'rgba(139, 92, 246, ', '300+ plasma violet');
    assert(timeline.feeBandLabel(60) === '50-100 sat/vB', '50-100 label');
    assert(timeline.feeBandLabel(130.6) === '100-300 sat/vB', '100-300 label');
    assert(timeline.feeBandLabel(420) === '300+ sat/vB', '300+ label');
    assert(timeline.feeBandAccent(6)[0] === 225, 'band 6 accent');
    assert(timeline.feeBandAccent(7)[0] === 217, 'band 7 accent');
    assert(timeline.feeBandAccent(8)[0] === 139, 'band 8 accent');

    // 2. Relative overpay threshold & multiple across calm / busy / storm / unknown regimes
    assert(timeline.overpayThreshold(0) === Infinity, 'unknown nextBlockFee disables overpay');
    assert(timeline.overpayMultiple(500, false, 0) === 0, 'unknown nextBlockFee -> 0 multiple');
    assert(timeline.overpayMultiple(10, false, 1.0) === 0, 'calm 1 sat/vB weekend: 10 sat/vB stays calm');
    assert(timeline.overpayMultiple(15, false, 1.0) === 15, 'calm 1 sat/vB weekend: 15 sat/vB flags 15x');
    assert(timeline.overpayMultiple(25, false, 8.0) === 0, 'busy 8 sat/vB: 25 sat/vB below 32 sat/vB threshold');
    const opBusy = timeline.overpayMultiple(130.6, false, 8.0);
    assert(Math.abs(opBusy - (130.6 / 8.0)) < 1e-6, 'busy 8 sat/vB: 130.6 is 16.325x');
    assert(timeline.formatOverpayBadge(opBusy) === '16\u00d7', '16.325 formats as 16x');
    assert(timeline.overpayMultiple(200, false, 60.0) === 0, 'storm 60 sat/vB: 200 sat/vB below 240 threshold');
    assert(timeline.formatOverpayBadge(timeline.overpayMultiple(270, false, 60.0)) === '4.5\u00d7', 'storm 60 sat/vB: 270 is 4.5x');

    // 3. Canvas mid-zoom fast renderer draws electric-yellow overpay stripes ONLY on live overpay bricks
    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({ virtualX: 800, width: 1000, height: 500, zoom: 1.5, viewOffset: 0, nextBlockFee: 8.0 });
    const seg = s.timeline[0];
    seg.x_start = 0;

    const bNormal = sse.buildBlip({ txid: txid(33001), fee: 1600, vsize: 200, value: 100000, first_seen: nowSec - 10, flags: 0 }, 100, 100, 0, nowSec - 10, false);  // 8 sat/vB
    const bOverpay = sse.buildBlip({ txid: txid(33002), fee: 26120, vsize: 200, value: 100000, first_seen: nowSec - 10, flags: 0 }, 160, 160, 0, nowSec - 10, false); // 130.6 sat/vB (16.3x)
    const bStorm = sse.buildBlip({ txid: txid(33003), fee: 80000, vsize: 200, value: 100000, first_seen: nowSec - 10, flags: 0 }, 220, 220, 0, nowSec - 10, false);   // 400 sat/vB (50x)
    sse.registerBlipInSeg(seg, bNormal);
    sse.registerBlipInSeg(seg, bOverpay);
    sse.registerBlipInSeg(seg, bStorm);

    const fills = [];
    let curFill = '';
    let curRects = [];
    const spyCtx = {
        save() {}, restore() {}, moveTo() {}, lineTo() {}, closePath() {}, stroke() {}, strokeRect() {}, setLineDash() {},
        createLinearGradient() { return { addColorStop() {} }; },
        beginPath() { curRects = []; },
        rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
        fill() {
            if (curRects.length > 0) fills.push({ style: curFill, rects: curRects.slice() });
        },
        fillRect(x, y, w, h) { fills.push({ style: curFill, rects: [{ x, y, w, h }] }); },
        get fillStyle() { return curFill; }, set fillStyle(v) { curFill = v; },
        get strokeStyle() { return ''; }, set strokeStyle(_) {},
        set lineWidth(_) {},
    };
    render.drawFlatlineSegment(spyCtx, seg, 1000, 0, 800, 300, '#00e676', true, nowSec, 60, false);
    const overpayPasses = fills.filter((f) => f.style.includes('253, 224, 71'));
    assert(
        overpayPasses.length === 1 && overpayPasses[0].rects.length === 2,
        `expected 2 overpay stripes (130.6 & 400 sat/vB), got ${overpayPasses.map((p) => p.rects.length).join(',') || 'none'}`,
    );

    // 4. Spotlight filter accepts extended bands 7 (100-300) and 8 (300+) via window.hbV2SetSpotlightFilter
    //    and steps directly to the matching brick without clamping to -1.
    s._spotlightBand = 7;
    s._spotlightXray = 0;
    const step7 = JSON.parse(sse.hbV2StepSpotlight(1));
    assert(step7.txid === bOverpay.txid && step7.total === 1, 'band 7 (100-300) spotlight must find 130.6 sat/vB brick');
    s._spotlightBand = 8;
    const step8 = JSON.parse(sse.hbV2StepSpotlight(1));
    assert(step8.txid === bStorm.txid && step8.total === 1, 'band 8 (300+) spotlight must find 400 sat/vB brick');
});

// ── Scenario 34: Overnight resync cancels active reveal without fossilizing a wide flatline gap ──
runScenario('34. Overnight resync compresses active reveal flatline & recoverTimeline flushes paused carry', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({
        virtualX: 500, zoom: 1.5, width: 1440, height: 800,
        autoFollow: true, _revealEnabled: true, lastBlockTime: nowSec - 600,
    });
    const b206 = timeline.createBlockSegment({
        hash: 'a6'.repeat(32), height: 979206, timestamp: nowSec - 600,
        tx_count: 3000, total_fees: 2000000, size: 1400000, weight: 3900000, inter_block_seconds: 400,
    }, 0);
    const openSeg = timeline.createFlatlineSegment(b206.x_end, null);
    s.timeline = [b206, openSeg];
    s.virtualX = b206.x_end;

    // Seed 800 mempool bricks, creating a wide flatline before #979,207 arrives
    const txTuples = [];
    for (let i = 0; i < 800; i++) {
        txTuples.push([txid(600000 + i), nowSec - 800 + i, 200, 200, 50000, 0, '', i + 1]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: txTuples, recent_blocks: [], pending_blocks: [],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), false);
    drainRafs();
    s.virtualX += 4000; // simulate a wide ~4,000px carried+live flatline

    // Block #979,207 arrives live with negative MTP timestamp delta (-126s), arming _hb._reveal
    const h207 = 'a7'.repeat(32);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: h207, observed_at: nowSec }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: h207, height: 979207, confirmed_txids: [txTuples[0][0]] }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: h207, height: 979207, timestamp: nowSec - 726,
        tx_count: 2500, total_fees: 1500000, size: 1200000, weight: 3500000, observed_at: nowSec,
    }));
    assert(s._reveal && s._reveal.oldSeg === openSeg, 'expected active _hb._reveal pointing at openSeg');
    assert(openSeg.blips.length > 0 && openSeg.x_end - openSeg.x_start > 500,
        'expected un-compressed wide openSeg while reveal is active');

    // Before the reveal finishes (display went idle overnight), an SSE resync snapshot arrives with #979,208
    const b208 = {
        hash: 'a8'.repeat(32), height: 979208, timestamp: nowSec + 300,
        tx_count: 2800, total_fees: 1800000, size: 1300000, weight: 3700000, inter_block_seconds: 1026,
    };
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: txTuples.slice(1),
        recent_blocks: [
            { hash: b206.hash, height: 979206, timestamp: b206.timestamp, tx_count: 3000, total_fees: 2000000, size: 1400000, weight: 3900000 },
            { hash: h207, height: 979207, timestamp: nowSec - 726, tx_count: 2500, total_fees: 1500000, size: 1200000, weight: 3500000 },
            b208,
        ],
        pending_blocks: [],
        recent_confirmations: [],
        coverage: { status: 'complete' },
    }), true);

    assert(s._reveal === null, 'resync must clear active _hb._reveal');
    assert(openSeg._compressed === true, 'resync must compress oldSeg instead of fossilizing a 20,000px gap');
    assert(openSeg.blips.length === 0, `compressed oldSeg must have 0 blips, got ${openSeg.blips.length}`);
    assert(openSeg.x_end - openSeg.x_start === 10,
        `negative MTP (-126s) compressed flatline must clamp to 10px, got ${openSeg.x_end - openSeg.x_start}`);

    // Contiguity across timeline segments must hold after compression + resync
    for (let i = 0; i < s.timeline.length - 1; i++) {
        const a = s.timeline[i];
        const b = s.timeline[i + 1];
        assert(Math.abs(a.x_end - b.x_start) < 1e-6,
            `timeline gap after resync compression at ${i}: ${a.x_end} !== ${b.x_start}`);
    }

    // Also verify a real chunked carry (> CARRY_CHUNK = 4000) stays chunked across
    // multiple rAF frames (browser passes DOMHighResTimeStamp to rAF callbacks!)
    // and drains completely on recoverTimeline instead of leaving a blue cliff.
    const liveSeg = s.timeline[s.timeline.length - 1];
    const carryBatch = [];
    for (let j = 0; j < 10000; j++) {
        carryBatch.push(sse.buildBlip({
            txid: txid(610000 + j), fee: 200, vsize: 200, value: 50000,
            first_seen: nowSec - 100, flags: 0,
        }, liveSeg.x_start, liveSeg.x_start, 0, nowSec - 100, false));
    }
    liveSeg.blips.length = 0;
    liveSeg._blipsByTxid.clear();
    liveSeg._colHeights = {};
    liveSeg._colBlips = new Map();
    window._hbPlaceCarried(carryBatch, 0);
    assert(s._pendingCarry && liveSeg.blips.length === 4000,
        `expected chunked carry paused at 4000 with _pendingCarry active, placed=${liveSeg.blips.length}`);
    // Advancing ONE rAF frame (which passes a truthy timestamp!) must place only
    // the next 4,000 chunk (total 8,000), NOT drain all 10,000 in frame 2.
    drainRafs(1);
    assert(s._pendingCarry && liveSeg.blips.length === 8000,
        `rAF frame 2 must stay chunked at 8000 (timestamp arg must not trigger drainAll), placed=${liveSeg.blips.length}`);
    window._hbRecoverTimeline(60);
    assert(s._pendingCarry === null && liveSeg.blips.length === 10000,
        `recoverTimeline must synchronously flush paused _pendingCarry (placed=${liveSeg.blips.length}, pending=${!!s._pendingCarry})`);
});

// ── Scenario 35: Hidden-tab return zero-sweep staging, settled isDrop=false rendering & smooth zoom tone ──
runScenario('35. Staged visible resync atomic swap, instant hidden catch-up, isDrop=false & smooth zoom luminance', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 35a. Heavy visible resync stages off-screen so liveSeg is never wiped blank or swept left-to-right,
    //      applies mid-stage removals, preserves brand-new live arrivals, and swaps atomically on completion.
    document.hidden = false;
    const s = resetState({ virtualX: 800, zoom: 1.6, width: 1440, height: 600, autoFollow: true });
    const liveSeg = s.timeline[0];
    liveSeg.x_start = 0;
    sse.ensureSegMaps(liveSeg);
    for (let i = 0; i < 600; i++) {
        const oldB = sse.buildBlip({
            txid: txid(700000 + i), fee: 200, vsize: 200, value: 50000,
            first_seen: nowSec - 120, flags: 0,
        }, (i % 100) * 5, (i % 100) * 5, 0, nowSec - 120, false);
        sse.registerBlipInSeg(liveSeg, oldB);
    }
    assert(liveSeg._blipsByTxid.size === 600, 'precondition: 600 existing bricks on liveSeg');

    const resyncTxs = [];
    for (let i = 0; i < 4800; i++) {
        resyncTxs.push([txid(710000 + i), nowSec - 600 + (i % 500), 400, 200, 50000, 0, '', 0]);
    }
    const resyncPayload = JSON.stringify({
        transactions: resyncTxs,
        recent_blocks: [],
        pending_blocks: [],
        recent_confirmations: [],
        coverage: { status: 'complete' },
    });
    sse.hbV2InstallSnapshot(resyncPayload, true);
    assert(liveSeg._blipsByTxid.size === 600 && s._pendingSnapshot && s._pendingSnapshot.stagingSeg,
        `35a: visible heavy resync must keep existing liveSeg intact while staging off-screen (live=${liveSeg._blipsByTxid.size}, staged=${s._pendingSnapshot && s._pendingSnapshot.stagingSeg ? s._pendingSnapshot.stagingSeg._blipsByTxid.size : 0})`);

    // Mid-stage removal of an already-staged txid AND a brand-new live arrival must both be respected on swap.
    const victimMidStage = txid(710005);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_remove', txids: [victimMidStage] }));
    const brandNewId = txid(799999);
    const brandNewBlip = sse.buildBlip({
        txid: brandNewId, fee: 800, vsize: 200, value: 75000,
        first_seen: nowSec, flags: 0,
    }, 790, 790, 0, nowSec, true);
    sse.registerBlipInSeg(liveSeg, brandNewBlip);

    drainRafs();
    assert(s._pendingSnapshot === null && s._historyRaf === null, '35a: staged resync should clear pending state on commit');
    assert(!liveSeg._blipsByTxid.has(victimMidStage), '35a: tx removed mid-stage must not resurrect on swap');
    assert(liveSeg._blipsByTxid.has(brandNewId), '35a: brand-new live tx arriving mid-stage must survive swap');
    assert(liveSeg._blipsByTxid.size === 4800, `35a: expected 4800 - 1 + 1 = 4800 bricks after atomic swap, got ${liveSeg._blipsByTxid.size}`);
    assert(liveSeg._blipsByTxid.get(txid(710000)).isDrop === false, '35a: resync bricks must carry isDrop=false');

    // 35b. Hidden-tab catchUpBlocks (_instantCarry) finishes synchronously in 1 pass (zero chunked left-to-right paint).
    const sHid = resetState({ virtualX: 1200, zoom: 1.6, width: 1440, height: 600, autoFollow: true });
    const preSeg = sHid.timeline[0];
    preSeg.x_start = 0;
    sse.ensureSegMaps(preSeg);
    for (let i = 0; i < 5500; i++) {
        const b = sse.buildBlip({
            txid: txid(720000 + i), fee: 200, vsize: 200, value: 50000,
            first_seen: nowSec - 200, flags: 0,
        }, (i % 200) * 5, (i % 200) * 5, 0, nowSec - 200, false);
        sse.registerBlipInSeg(preSeg, b);
    }
    document.hidden = true;
    const blkHash = '0000000000000000000000000000000000000000000000000000000000035001';
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion', hash: blkHash, height: 980001,
        confirmed_txids: [txid(720000), txid(720001)],
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: blkHash, height: 980001,
        timestamp: nowSec - 15, observed_at: nowSec - 15,
        tx_count: 2, total_fees: 400, size: 1000, weight: 4000, miner: 'TestPool',
    }));
    document.hidden = false;
    window._hbRecoverTimeline(60);
    const postSeg = sHid.timeline[sHid.timeline.length - 1];
    assert(sHid._pendingCarry === null && sHid._carryRaf === null,
        '35b: hidden-tab catchUpBlocks must place carried leftovers synchronously without chunked rAF sweep');
    assert(postSeg._blipsByTxid.size === 5498,
        `35b: expected all 5498 surviving bricks settled immediately on tab return, got ${postSeg._blipsByTxid.size}`);

    // 35c. Renderer respects isDrop=false (zero sky-drop at age=0) across LOD, Batched, and Detailed (zoom > 4).
    const baseline = 300;
    const makeSpy = () => {
        const fills = [];
        let curFill = '';
        let curRects = [];
        let pathMinX = Infinity, pathMinY = Infinity, pathMaxX = -Infinity, pathMaxY = -Infinity;
        const trackPt = (x, y) => {
            if (x < pathMinX) pathMinX = x;
            if (y < pathMinY) pathMinY = y;
            if (x > pathMaxX) pathMaxX = x;
            if (y > pathMaxY) pathMaxY = y;
        };
        return {
            fills,
            ctx: {
                save() {}, restore() {}, closePath() {}, stroke() {}, strokeRect() {}, setLineDash() {},
                fillText() {}, measureText() { return { width: 10 }; },
                createLinearGradient() { return { addColorStop() {} }; },
                beginPath() { curRects = []; pathMinX = Infinity; pathMinY = Infinity; pathMaxX = -Infinity; pathMaxY = -Infinity; },
                moveTo(x, y) { trackPt(x, y); },
                lineTo(x, y) { trackPt(x, y); },
                arcTo(x1, y1, x2, y2) { trackPt(x1, y1); trackPt(x2, y2); },
                quadraticCurveTo(x1, y1, x2, y2) { trackPt(x1, y1); trackPt(x2, y2); },
                rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
                fill() {
                    if (curRects.length > 0) {
                        fills.push({ style: curFill, rects: curRects.slice() });
                    } else if (isFinite(pathMinX) && pathMaxX > pathMinX && pathMaxY > pathMinY) {
                        fills.push({ style: curFill, rects: [{ x: pathMinX, y: pathMinY, w: pathMaxX - pathMinX, h: pathMaxY - pathMinY }] });
                    }
                },
                fillRect(x, y, w, h) { fills.push({ style: curFill, rects: [{ x, y, w, h }] }); },
                get fillStyle() { return curFill; }, set fillStyle(v) { curFill = v; },
                get strokeStyle() { return ''; }, set strokeStyle(_) {},
                set lineWidth(_) {},
                set font(_) {}, set textAlign(_) {}, set textBaseline(_) {},
                get globalAlpha() { return 1; }, set globalAlpha(_) {},
            },
        };
    };

    const sRen = resetState({ virtualX: 500, viewOffset: 0, zoom: 1.6, width: 1200, height: 600 });
    const rSeg = sRen.timeline[0];
    rSeg.x_start = 0;
    sse.ensureSegMaps(rSeg);
    const settledB = sse.buildBlip({
        txid: txid(730001), fee: 200, vsize: 200, value: 50000,
        first_seen: nowSec, flags: 0,
    }, 100, 100, 0, nowSec, false);
    settledB.brickH = 4;
    settledB.height = 4;
    sse.registerBlipInSeg(rSeg, settledB);

    for (const [label, z, forceLod] of [['LOD', 0.2, true], ['Batched', 1.6, false], ['Detailed', 6.0, false]]) {
        sRen.zoom = z;
        rSeg._loadFillCount = forceLod ? 200000 : 1;
        const spy = makeSpy();
        render.drawFlatlineSegment(spy.ctx, rSeg, 500, 0, 500, baseline, '#00e676', true, nowSec, 60, true);
        const brickPasses = spy.fills.filter((f) => f.style.startsWith(settledB.color));
        assert(brickPasses.length >= 1 && brickPasses[0].rects.length >= 1, `35c (${label}): expected settled brick draw`);
        const rect0 = brickPasses[0].rects[0];
        const expectedBottom = baseline;
        const actualBottom = rect0.y + rect0.h;
        assert(Math.abs(actualBottom - expectedBottom) < 2.0,
            `35c (${label}): isDrop=false brick at age=0 must sit on baseline (bottom=${actualBottom.toFixed(2)}, baseline=${expectedBottom})`);
    }
    rSeg._loadFillCount = 0;

    // 35d. Zoom-in geometry & effective luminance must be smooth from 0.25x -> 4.20x (no 0.56x/0.80x/4.0x darkening snap).
    const parseAlpha = (rgbaStr) => {
        const m = rgbaStr.match(/,\s*([0-9.]+)\s*\)$/);
        return m ? parseFloat(m[1]) : 1;
    };
    let prevSample = null;
    let minIntroLum = Infinity;
    for (let zi = 25; zi <= 420; zi += 2) {
        const z = zi / 100;
        sRen.zoom = z;
        const spy = makeSpy();
        render.drawFlatlineSegment(spy.ctx, rSeg, 500, 0, 500, baseline, '#00e676', true, nowSec + 5, 60, true);
        const brickPass = spy.fills.find((f) => f.style.startsWith(settledB.color));
        assert(brickPass && brickPass.rects.length === 1, `35d: missing brick fill at zoom=${z}`);
        const rc = brickPass.rects[0];
        const alpha = parseAlpha(brickPass.style);
        const hScale = timeline.brickHeightScale(z);
        const cellW = 5 * z;
        const cellH = 4 * hScale;
        const wCov = Math.min(1, rc.w / cellW);
        const hCov = Math.min(1, rc.h / cellH);
        const effLum = wCov * hCov * alpha;
        if (z <= 1.60 && effLum < minIntroLum) minIntroLum = effLum;
        if (prevSample) {
            assert(Math.abs(effLum - prevSample.effLum) < 0.035,
                `35d: brightness snap between zoom=${prevSample.z} (${prevSample.effLum.toFixed(3)}) and ${z} (${effLum.toFixed(3)})`);
            assert(Math.abs(wCov - prevSample.wCov) < 0.045,
                `35d: horizontal width snap between zoom=${prevSample.z} (${prevSample.wCov.toFixed(3)}) and ${z} (${wCov.toFixed(3)})`);
            assert(Math.abs(hCov - prevSample.hCov) < 0.045,
                `35d: vertical height snap between zoom=${prevSample.z} (${prevSample.hCov.toFixed(3)}) and ${z} (${hCov.toFixed(3)})`);
        }
        prevSample = { z, effLum, wCov, hCov };
    }
    assert(minIntroLum >= 0.60,
        `35d: intro zoom luminance must stay >= 0.60 (got ${minIntroLum.toFixed(3)})`);
});

runScenario('36. Notables X-Ray sub-filters (PQ Script / Tapscript VM / New Script OR + AND + LOD)', () => {
    const fPlain = (1 << 9) | (1 << 8); // META_KNOWN | SEGWIT
    const fPqNovel = (1 << 9) | (1 << 8) | (1 << 10) | timeline.TX_QUANTUM_SAFE | timeline.TX_NOVEL_SCRIPT;
    const fTapVm = (1 << 9) | (1 << 8) | (1 << 7) | (1 << 10) | timeline.TX_TAPSCRIPT_VM; // + RBF
    const fWhale = (1 << 9) | (1 << 7) | (1 << 0); // + RBF + WHALE

    const NOTABLES_ALL = 1 << 10;
    const PQ_ONLY = NOTABLES_ALL | timeline.XRAY_NOTABLE_BIT_PQ;
    const NOVEL_ONLY = NOTABLES_ALL | timeline.XRAY_NOTABLE_BIT_NOVEL;
    const PQ_OR_VM = NOTABLES_ALL | timeline.XRAY_NOTABLE_BIT_PQ | timeline.XRAY_NOTABLE_BIT_TAPSCRIPT;
    const RBF_AND_PQ_OR_VM = (1 << 0) | PQ_OR_VM;

    assert(!timeline.txMatchesXRayMask(fPlain, PQ_ONLY), '36a: plain tx must not match PQ Script');
    assert(timeline.txMatchesXRayMask(fPqNovel, PQ_ONLY), '36a: PQ tx must match PQ Script');
    assert(!timeline.txMatchesXRayMask(fTapVm, PQ_ONLY), '36a: Tapscript VM must not match PQ Script');
    assert(!timeline.txMatchesXRayMask(fWhale, PQ_ONLY), '36a: Whale must not match PQ Script');
    assert(timeline.txMatchesXRayMask(fPqNovel, NOVEL_ONLY), '36a: novel PQ tx must match New Script');
    assert(!timeline.txMatchesXRayMask(fTapVm, NOVEL_ONLY), '36a: non-novel Tapscript VM must not match New Script');

    // Multi-select OR inside Notable type
    assert(timeline.txMatchesXRayMask(fPqNovel, PQ_OR_VM), '36b: PQ matches PQ OR Tapscript VM');
    assert(timeline.txMatchesXRayMask(fTapVm, PQ_OR_VM), '36b: Tapscript VM matches PQ OR Tapscript VM');
    assert(!timeline.txMatchesXRayMask(fWhale, PQ_OR_VM), '36b: Whale excluded by PQ OR Tapscript VM');

    // Composed AND with top-level RBF pill
    assert(!timeline.txMatchesXRayMask(fPqNovel, RBF_AND_PQ_OR_VM), '36c: non-RBF PQ excluded when RBF AND (PQ OR VM)');
    assert(timeline.txMatchesXRayMask(fTapVm, RBF_AND_PQ_OR_VM), '36c: RBF Tapscript VM matches RBF AND (PQ OR VM)');
    assert(!timeline.txMatchesXRayMask(fWhale, RBF_AND_PQ_OR_VM), '36c: RBF Whale excluded when RBF AND (PQ OR VM)');

    // Pill bitmask parity for LOD column masks
    const mPq = timeline.txXRayPillMask(fPqNovel);
    assert((mPq & PQ_ONLY) === PQ_ONLY && (mPq & timeline.XRAY_NOTABLE_BIT_NOVEL) !== 0,
        '36d: txXRayPillMask must populate Notables + PQ + Novel bits');
    assert((timeline.txXRayPillMask(fWhale) & timeline.XRAY_NOTABLE_BIT_PQ) === 0,
        '36d: Whale mask must not set PQ bit');

    // Accent RGB: isolating PQ Script uses PQ teal (#2dd4bf); multi-select OR stays Notables gold (#ffd700)
    const pqAccent = timeline.xraySpotlightAccent(PQ_ONLY);
    assert(pqAccent[0] === 45 && pqAccent[1] === 212 && pqAccent[2] === 191,
        `36e: PQ Script spotlight accent should be teal [45,212,191], got [${pqAccent}]`);
    const orAccent = timeline.xraySpotlightAccent(PQ_OR_VM);
    assert(orAccent[0] === 255 && orAccent[1] === 215 && orAccent[2] === 0,
        `36e: multi-notable OR accent should stay gold [255,215,0], got [${orAccent}]`);

    // Zoomed-out LOD rendering: column with only PQ Script must stay bright (not dimmed) under PQ OR Tapscript VM
    const nowSec = Math.floor(Date.now() / 1000);
    const sLod = resetState({ virtualX: 500, viewOffset: 0, zoom: 0.2, width: 1200, height: 600 });
    sLod._spotlightBand = -1;
    sLod._spotlightXray = PQ_OR_VM;
    const lodSeg = sLod.timeline[0];
    lodSeg.x_start = 0;
    lodSeg._loadFillCount = 200000; // force LOD path
    sse.ensureSegMaps(lodSeg);
    const bPq = sse.buildBlip({
        txid: txid(740001), fee: 200, vsize: 200, value: 50000,
        first_seen: nowSec - 10, flags: fPqNovel,
    }, 100, 100, 0, nowSec - 10, false);
    const bWhale = sse.buildBlip({
        txid: txid(740002), fee: 200, vsize: 200, value: 5000000000,
        first_seen: nowSec - 10, flags: fWhale,
    }, 120, 120, 0, nowSec - 10, false);
    sse.registerBlipInSeg(lodSeg, bPq);
    sse.registerBlipInSeg(lodSeg, bWhale);

    const lodFills = [];
    let curFill = '';
    let curRects = [];
    const lodCtx = {
        save() {}, restore() {}, closePath() {}, stroke() {}, strokeRect() {}, setLineDash() {},
        fillText() {}, measureText() { return { width: 10 }; },
        createLinearGradient() { return { addColorStop() {} }; },
        beginPath() { curRects = []; },
        moveTo() {}, lineTo() {}, arcTo() {}, quadraticCurveTo() {},
        rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
        fill() { if (curRects.length) lodFills.push({ style: curFill, rects: curRects.slice() }); },
        fillRect(x, y, w, h) { lodFills.push({ style: curFill, rects: [{ x, y, w, h }] }); },
        get fillStyle() { return curFill; }, set fillStyle(v) { curFill = v; },
        get strokeStyle() { return ''; }, set strokeStyle(_) {},
        set lineWidth(_) {}, set font(_) {}, set textAlign(_) {}, set textBaseline(_) {},
        get globalAlpha() { return 1; }, set globalAlpha(_) {},
    };
    render.drawFlatlineSegment(lodCtx, lodSeg, 500, 0, 500, 300, '#00e676', true, nowSec, 60, true);
    const pqColX = Math.floor(100 * 0.2);
    const whaleColX = Math.floor(120 * 0.2);
    const pqFill = lodFills.find((f) => f.rects.some((r) => Math.abs(r.x - pqColX) <= 1));
    const whaleFill = lodFills.find((f) => f.rects.some((r) => Math.abs(r.x - whaleColX) <= 1));
    assert(pqFill && whaleFill, '36f: both LOD columns should draw');
    const getAlpha = (s) => { const m = s.match(/,\s*([0-9.]+)\s*\)$/); return m ? parseFloat(m[1]) : 1; };
    assert(getAlpha(pqFill.style) > 0.7 && getAlpha(whaleFill.style) < 0.3,
        `36f: LOD must spotlight PQ column (${pqFill.style}) and dim Whale column (${whaleFill.style}) under PQ OR Tapscript VM`);
    sLod._spotlightXray = 0;
});

runScenario('37. Trackpad pinch scaling, horizontal two-finger pan, log zoom slider, and 1.5x animated zoom steps', () => {
    // 37a: Trackpad pinch (ctrlKey=true) scales ~5x stronger per deltaY unit than wheel scroll
    const pinchIn = interaction.computeWheelAction({ ctrlKey: true, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: -10 });
    const wheelIn = interaction.computeWheelAction({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: -10 });
    assert(pinchIn.kind === 'zoom' && wheelIn.kind === 'zoom', '37a: both pinch and wheel should zoom');
    assert(pinchIn.factor > 1.08 && wheelIn.factor > 1.01 && pinchIn.factor > wheelIn.factor * 1.05,
        `37a: pinch factor (${pinchIn.factor.toFixed(4)}) must be noticeably stronger than wheel (${wheelIn.factor.toFixed(4)})`);

    // 37b: Firefox line-mode wheel (deltaMode=1) scales up deltaY cleanly
    const lineZoom = interaction.computeWheelAction({ ctrlKey: false, shiftKey: false, deltaMode: 1, deltaX: 0, deltaY: -3 });
    assert(lineZoom.kind === 'zoom' && lineZoom.factor > 1.08,
        `37b: line-mode wheel should scale deltaY by 16x, got ${lineZoom.factor.toFixed(4)}`);

    // 37c: Two-finger horizontal swipe pans instead of zooming on accidental deltaY drift
    const hSwipe = interaction.computeWheelAction({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 28, deltaY: 4 });
    assert(hSwipe.kind === 'pan' && hSwipe.dx === 28,
        `37c: horizontal trackpad swipe must pan (got ${JSON.stringify(hSwipe)})`);

    // 37d: Shift+wheel handles macOS deltaX swap as horizontal pan
    const shiftPan = interaction.computeWheelAction({ ctrlKey: false, shiftKey: true, deltaMode: 0, deltaX: -50, deltaY: 0 });
    assert(shiftPan.kind === 'pan' && shiftPan.dx === -40,
        `37d: Shift+wheel with macOS deltaX must pan (got ${JSON.stringify(shiftPan)})`);

    // 37e: Logarithmic zoom slider round-trip across [0.012, 50.0]
    assert(interaction.zoomToSliderPos(0.012, 0.012, 50.0) === 0, '37e: minZoom maps to 0');
    assert(interaction.zoomToSliderPos(50.0, 0.012, 50.0) === 1000, '37e: maxZoom maps to 1000');
    const pos16 = interaction.zoomToSliderPos(1.6, 0.012, 50.0);
    const rt16 = interaction.sliderPosToZoom(pos16, 0.012, 50.0);
    assert(Math.abs(rt16 - 1.6) < 0.03, `37e: log slider round-trip for 1.6x got ${rt16}`);

    // 37f: 1.5x zoomIn/zoomOut steps compound cleanly on rapid clicks and finish via rAF
    const s = resetState({ virtualX: 500, viewOffset: 0, zoom: 1.6, width: 1200, height: 600 });
    s.minZoom = 0.012;
    s.maxZoom = 50.0;
    interaction.handleControlClick('zoomIn');
    assert(Math.abs((s._zoomAnimTarget || s.zoom) - 2.4) < 0.05,
        `37f: first zoomIn from 1.6x should target 2.4x (got target=${s._zoomAnimTarget}, zoom=${s.zoom})`);
    // Rapid second click compounds off _zoomAnimTarget (2.4 * 1.5 = 3.6)
    interaction.handleControlClick('zoomIn');
    assert(Math.abs((s._zoomAnimTarget || s.zoom) - 3.6) < 0.05,
        `37f: rapid second zoomIn should compound to 3.6x (got target=${s._zoomAnimTarget}, zoom=${s.zoom})`);
    // Step rAF past 110ms animation duration
    const futureTs = ((typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now()) + 500;
    while (rafQueue.length > 0) {
        const [, cb] = rafQueue.shift();
        cb(futureTs);
    }
    assert(Math.abs(s.zoom - 3.6) < 0.05, `37f: zoom should settle at 3.6x after animation, got ${s.zoom}`);
    interaction.stopZoomAnim();
    interaction.stopZoomHold();
});

runScenario('38. Back-to-back pending blocks report full remaining mempool and cleared count (not inter-block gap size)', () => {
    const HASH_1 = 'b1'.repeat(32);
    const HASH_2 = 'b2'.repeat(32);
    const nowTs = Math.floor(Date.now() / 1000);

    // 38a: Reveal mode — 120 txs before Block 1, 1 tx in the tiny gap between Block 1 and Block 2.
    // Block 1 confirms 20 txs (carrying 100 onto flatline_2). Block 2 confirms 15 of those 100
    // bricks on flatline_2 while closingSeg (flatline_1) holds only the 1 gap brick.
    resetState({
        virtualX: 500,
        zoom: 1.6,
        width: 1200,
        height: 600,
        autoFollow: true,
        _revealEnabled: true,
    });
    installTxs(120, false);

    // Block 1 observed -> seals flat0 (120 txs), opens gap flat1
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: HASH_1, observed_at: nowTs - 10 }));

    // 1 single tx arrives in the short gap between Block 1 and Block 2
    const gapTxid = txid(500);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: gapTxid, first_seen: nowTs - 8 }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details',
        tx: [gapTxid, nowTs - 8, 2500, 200, 100000, 0, '', 0],
    }));
    sse.flushTxBatch(true);

    // Block 2 observed -> seals gap flat1 (1 tx), opens live flat2
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: HASH_2, observed_at: nowTs - 5 }));

    // Block 1 inclusion (20 txs) + details (in non-reveal or finalized reveal) -> carries 100 txs to flat2
    const b1Confirmed = Array.from({ length: 20 }, (_, i) => txid(i));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion',
        hash: HASH_1,
        height: 979675,
        confirmed_txids: b1Confirmed,
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details',
        hash: HASH_1,
        height: 979675,
        timestamp: nowTs - 10,
        tx_count: 3739,
        total_fees: 4000000,
        size: 1500000,
        weight: 3990000,
        observed_at: nowTs - 10,
    }));
    // Finish Block 1's reveal so all 100 leftovers are laid onto live flat2
    let s = state.getState();
    assert(!!s._reveal, '38a: Block 1 should arm reveal');
    let tNow = s._reveal.start;
    tNow += 2.0; render.runBlockReveal(s, 0.016, tNow, 1200); // form -> harvest
    tNow += 4.0; render.runBlockReveal(s, 0.016, tNow, 1200); // harvest -> unfurl (relays 100 onto flat2)
    tNow += 10.0; render.runBlockReveal(s, 0.016, tNow, 1200); // unfurl -> hold
    tNow += 3.0; render.runBlockReveal(s, 0.016, tNow, 1200); // hold -> return
    tNow += 4.0; render.runBlockReveal(s, 0.016, tNow, 1200); // return -> done
    while (rafQueue.length > 0) { const [, cb] = rafQueue.shift(); cb(Date.now()); }
    assert(!s._reveal, '38a: Block 1 reveal should complete');

    // Block 2 inclusion tags 15 of the 100 bricks sitting on flat2, then Block 2 details resolves
    const b2Confirmed = Array.from({ length: 15 }, (_, i) => txid(20 + i));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion',
        hash: HASH_2,
        height: 979676,
        confirmed_txids: b2Confirmed,
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details',
        hash: HASH_2,
        height: 979676,
        timestamp: nowTs - 5,
        tx_count: 2599,
        total_fees: 2800000,
        size: 1400000,
        weight: 3980000,
        observed_at: nowTs - 5,
    }));

    s = state.getState();
    assert(!!s._reveal, '38a: Block 2 should arm reveal');
    assert(s._reveal.leftovers.length === 1,
        `38a: Block 2 closingSeg only had the 1 gap brick, got ${s._reveal.leftovers.length}`);
    assert(s._reveal.postClearedCount === 15,
        `38a: Block 2 should record 15 confirmed bricks swept from live flat2, got ${s._reveal.postClearedCount}`);

    // Step Block 2 reveal into unfurl past REVEAL_BANNER2_DELAY (1.5s)
    tNow = s._reveal.start;
    tNow += 2.0; render.runBlockReveal(s, 0.016, tNow, 1200); // form -> harvest
    tNow += 1.0; render.runBlockReveal(s, 0.016, tNow, 1200); // harvest -> unfurl (relays 1 gap brick onto flat2)
    tNow += 2.0; render.runBlockReveal(s, 0.016, tNow, 1200); // unfurl past 1.5s -> triggers remaining banner

    // Expected remaining = 100 (carried by B1) - 15 (confirmed by B2) + 1 (gap brick) = 86!
    assert(s._announcement && s._announcement.title.includes('2,599 confirmed') && s._announcement.title.includes('86 remaining'),
        `38a: reveal banner must show full 86 remaining (not 1 remaining), got "${s._announcement && s._announcement.title}"`);
    assert(s._announcement && s._announcement.subtitle.includes('15 cleared from my mempool'),
        `38a: reveal subtitle must report 15 cleared from post-block flatline, got "${s._announcement && s._announcement.subtitle}"`);

    // 38b: Instant (non-reveal) mode on back-to-back blocks also shows full remaining mempool count
    resetState({
        virtualX: 500,
        zoom: 1.6,
        width: 1200,
        height: 600,
        autoFollow: true,
        _revealEnabled: false,
    });
    installTxs(60, false);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: HASH_1, observed_at: nowTs - 10 }));
    const gapTxid2 = txid(600);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: gapTxid2, first_seen: nowTs - 8 }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'tx_details',
        tx: [gapTxid2, nowTs - 8, 2500, 200, 100000, 0, '', 0],
    }));
    sse.flushTxBatch(true);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: HASH_2, observed_at: nowTs - 5 }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion',
        hash: HASH_1,
        height: 979675,
        confirmed_txids: Array.from({ length: 10 }, (_, i) => txid(i)),
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details',
        hash: HASH_1,
        height: 979675,
        timestamp: nowTs - 10,
        tx_count: 3739,
        total_fees: 4000000,
        size: 1500000,
        weight: 3990000,
        observed_at: nowTs - 10,
    }));
    while (rafQueue.length > 0) { const [, cb] = rafQueue.shift(); cb(Date.now()); }
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_inclusion',
        hash: HASH_2,
        height: 979676,
        confirmed_txids: Array.from({ length: 5 }, (_, i) => txid(10 + i)),
    }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details',
        hash: HASH_2,
        height: 979676,
        timestamp: nowTs - 5,
        tx_count: 2599,
        total_fees: 2800000,
        size: 1400000,
        weight: 3980000,
        observed_at: nowTs - 5,
    }));
    const sInst = state.getState();
    // 60 - 10 (B1) - 5 (B2) + 1 (gap) = 46 remaining
    assert(sInst._announcement && sInst._announcement.subtitle.includes('46 remaining'),
        `38b: instant banner must show full 46 remaining (not 1 remaining), got "${sInst._announcement && sInst._announcement.subtitle}"`);
});

if (failures.length > 0) {
    console.error(`\nFAIL (${failures.length} of ${passed + failures.length} scenarios failed)`);
    process.exit(1);
}
console.log(`\nPASS  ${passed} of ${passed} Heartbeat carry/reveal/recovery scenarios passed`);
