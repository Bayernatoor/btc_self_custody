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
const projection = await import(modUrl('heartbeat-projection.js'));
const timeline = await import(modUrl('heartbeat-timeline.js'));
const blips = await import(modUrl('heartbeat-blips.js'));
const interaction = await import(modUrl('heartbeat-interaction.js'));
const sse = await import(modUrl('heartbeat-sse.js'));
const placement = await import(modUrl('heartbeat-placement.js'));
const lod = await import(modUrl('heartbeat-lod.js'));
const render = await import(modUrl('heartbeat-render.js'));
const vitals = await import(modUrl('heartbeat-vitals.js'));
const lineageRender = await import(modUrl('heartbeat-lineage-render.js'));
const nav = await import(modUrl('heartbeat-nav.js'));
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
    const avgColH = colHeights.reduce((a, b) => a + b, 0) / colHeights.length;
    const colsUsed = colHeights.length;
    assert(colsUsed >= 90, `expected >=90 columns used across 20m gap at ~65px/col parity, got ${colsUsed}`);
    assert(avgColH >= 38 && avgColH <= 85, `expected ~45-65px hidden density (no 20px flat shelf), got ${avgColH.toFixed(1)}px`);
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
    assert(c5 === '#34b37a' && c10 === '#7ec259' && c20 === '#e5b83b' && c30 === '#f7931a'
        && c45 === '#e8643a' && c60 === '#d94f6b' && c90 === '#9b6de0',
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

    // 13c. Zoomed-out drawBlockSegment (lowDetail=true, skipGlow=true): 6-point shouldered EKG needle & zero shadowBlur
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
    let recordedLineJoin = '';
    let gradientCount = 0;
    let fillRectCount = 0;
    const lodPts = [];
    const spyCtx = {
        _shadowBlur: 0,
        _lineWidth: 0,
        lineJoin: 'miter',
        set shadowBlur(v) { this._shadowBlur = v; if (v > maxShadowBlur) maxShadowBlur = v; },
        get shadowBlur() { return this._shadowBlur; },
        set lineWidth(v) { this._lineWidth = v; recordedLineWidth = v; },
        get lineWidth() { return this._lineWidth; },
        beginPath: noop,
        moveTo(x, y) { moveToCount += 1; lodPts.push([x, y]); },
        lineTo(x, y) { lineToCount += 1; lodPts.push([x, y]); },
        stroke() { recordedLineJoin = this.lineJoin; },
        fillRect() { fillRectCount += 1; },
        createLinearGradient() { gradientCount += 1; return { addColorStop: noop }; },
        save: noop,
        restore: noop,
    };

    render.drawBlockSegment(spyCtx, lodSeg, 0, 220, '#00e676', nowSec, true, true);
    const totalVertices = moveToCount + lineToCount;
    assert(totalVertices === 6 && moveToCount === 1 && lineToCount === 5,
        `lowDetail drawBlockSegment should draw 6-point shouldered EKG needle (1 moveTo + 5 lineTo), got moveTo=${moveToCount}, lineTo=${lineToCount}`);
    assert(lodPts[0][1] === 220 && lodPts[1][1] === 220 && lodPts[1][0] > lodPts[0][0],
        `lowDetail EKG needle must draw flat baseline lead-in shoulder, got ${JSON.stringify(lodPts.slice(0, 2))}`);
    assert(lodPts[4][1] === 220 && lodPts[5][1] === 220 && lodPts[5][0] > lodPts[4][0],
        `lowDetail EKG needle must draw flat baseline lead-out shoulder, got ${JSON.stringify(lodPts.slice(4, 6))}`);
    for (let pi = 1; pi < lodPts.length; pi++) {
        assert(lodPts[pi][0] >= lodPts[pi - 1][0], `lowDetail EKG needle vertices must advance monotonically in X`);
    }
    assert(recordedLineJoin === 'round' && spyCtx.lineJoin === 'miter',
        `lowDetail drawBlockSegment must stroke with round lineJoin and restore previous join`);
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

    // 16b (P4): LIVE-mode 30 leftward pages seamlessly promote to History Mode at the
    // 12,000-segment cap so scrolling continues past 6,000 blocks toward Genesis without
    // hitting a dead end, while keeping timeline length bounded and live backup intact.
    resetState({ virtualX: 300, zoom: 1, autoFollow: false, _revealEnabled: false });
    window.pushHeartbeatBlocks(JSON.stringify([{
        hash: 'aa'.repeat(32), height: 960000, timestamp: nowSec - 600,
        tx_count: 1000, total_fees: 2000000, size: 1e6, weight: 3e6, inter_block_seconds: 600,
    }]), true);
    s = state.getState();
    const liveTailSegBefore = s.timeline[s.timeline.length - 1];
    let lastHistMeta = null;
    const prevHistCb = window.__hbHistoryModeChange;
    window.__hbHistoryModeChange = (j) => { lastHistMeta = j ? JSON.parse(j) : null; };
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
    window.__hbHistoryModeChange = prevHistCb;
    assert(s.timeline.length <= 12000, `P4: timeline exceeded 12,000 cap (${s.timeline.length})`);
    assert(s._viewMode === 'history', `P4: deep LIVE leftward scroll must promote to history mode, got ${s._viewMode}`);
    assert(s._histMinReached === false, 'P4: _histMinReached must stay false above genesis after promotion');
    assert(s._histMaxReached === false, 'P4: _histMaxReached must clear once trimRight trims the far right');
    assert(s._liveBackup && s._liveBackup.timeline.length <= 305,
        `P4: parked _liveBackup must stay compact, got ${s._liveBackup && s._liveBackup.timeline.length}`);
    assert(s._liveBackup.timeline[s._liveBackup.timeline.length - 1] === liveTailSegBefore,
        'P4: parked _liveBackup must retain the exact live flatline segment reference');
    const p4Bounds = hbMain.getTimelineBlockBounds(s.timeline);
    assert(p4Bounds.minH === 945000, `P4: expected continuous scroll to #945000, got #${p4Bounds.minH}`);
    assert(lastHistMeta && lastHistMeta.from_height === 945000 && lastHistMeta.to_height === p4Bounds.maxH,
        `P4: historyMeta range mismatch: ${JSON.stringify(lastHistMeta)}`);
    assert(window.hbV2ExitHistoryMode() === true, 'P4: Return to LIVE must succeed after scroll promotion');
    assert(s._viewMode === 'live' && s.timeline[s.timeline.length - 1] === liveTailSegBefore,
        'P4: Return to LIVE must restore live timeline cleanly');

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

    // 20a. Disconnected/syncing freezes virtualX; live mode paces adaptively to snapshot
    //      density (1.0 px/s quiet -> 2.4 px/s at 65px -> 10.0 px/s on heavy bursts) and
    //      excludes pre-seam snapshot/carry columns from the tip average.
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

    // Quiet live tip (avgTipH = 0) -> 0.20 * 5.0 = 1.0 px/s.
    s20._v2ConnState = 'live';
    const quietRate = render.computeLiveAdvanceRate(s20, seg20a);
    assert(Math.abs(quietRate - 1.0) < 1e-6, `quiet tip should pace 1.0 px/s, got ${quietRate}`);

    // Snapshot-parity tip (avgTipH = 65) -> 0.48 * 5.0 = 2.4 px/s.
    const baseTip = Math.floor(s20.virtualX / 5) * 5;
    for (let tc = 0; tc < 5; tc++) seg20a._colHeights[baseTip - tc * 5] = 65;
    const eqRate = render.computeLiveAdvanceRate(s20, seg20a);
    assert(Math.abs(eqRate - 2.4) < 1e-6, `65px equilibrium tip should pace 2.4 px/s, got ${eqRate}`);

    // Pre-seam exclusion: dense snapshot columns <= _snapshotTailX must NOT inflate fresh live tip rate.
    seg20a._snapshotTailX = baseTip;
    s20.virtualX = baseTip + 5.01;
    const seamRate = render.computeLiveAdvanceRate(s20, seg20a);
    assert(Math.abs(seamRate - 1.0) < 1e-6, `fresh post-snapshot seam must start at 1.0 px/s, got ${seamRate}`);
    seg20a._snapshotTailX = undefined;
    s20.virtualX = baseTip;

    // Heavy burst tip (avgTipH >= 140) -> full 2.0x = 10.0 px/s.
    for (let tc = 0; tc < 5; tc++) seg20a._colHeights[baseTip - tc * 5] = 140;
    const burstRate = render.computeLiveAdvanceRate(s20, seg20a);
    assert(Math.abs(burstRate - 10.0) < 1e-6, `heavy burst tip should pace 10.0 px/s, got ${burstRate}`);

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

    // 20d. Composable multi-select Fee Band (OR union) + multi-select X-Ray spotlight predicate parity with Rust TxFlags.
    const F_RBF = 1 << 7, F_SEGWIT = 1 << 8, F_META = 1 << 9, F_P2A = 1 << 12, F_V3 = 1 << 13, F_RUNES = 1 << 15;
    const bPending = { feeRate: null, feePending: true, flags: 0 };
    const bLegacy = { feeRate: 0.5, feePending: false, flags: F_META | F_RBF };
    const bTrucP2a = { feeRate: 3.0, feePending: false, flags: F_META | F_SEGWIT | F_V3 | F_P2A };
    const bRunesLow = { feeRate: 0.8, feePending: false, flags: F_META | F_SEGWIT | F_RUNES };
    assert(!timeline.blipMatchesSpotlight(bPending, 0, 1 << 2), 'unenriched pending tx must not match Legacy');
    assert(timeline.blipMatchesSpotlight(bLegacy, 0, (1 << 0) | (1 << 2)), 'legacy RBF tx must match RBF + Legacy');
    assert(timeline.blipMatchesSpotlight(bTrucP2a, 0, (1 << 4) | (1 << 5)), 'v3+P2A tx must match P2A + v3/TRUC');
    assert(!timeline.blipMatchesSpotlight(bRunesLow, 0, (1 << 4) | (1 << 5)), 'non-P2A tx must not match P2A + v3/TRUC');
    assert(timeline.blipMatchesSpotlight(bRunesLow, 1 << 1, 1 << 7), '<1 sat/vB Runes tx must match band 1 + Runes');
    assert(!timeline.blipMatchesSpotlight(bRunesLow, 1 << 3, 1 << 7), '<1 sat/vB Runes tx must not match band 3 + Runes');
    // Multi-select Fee Band OR union (band 1 OR band 3) matches both <1 and 2-5 bricks, and composes AND with X-Ray
    assert(timeline.blipMatchesSpotlight(bRunesLow, (1 << 1) | (1 << 3), 0), 'band 1 OR 3 must match <1 sat/vB tx');
    assert(timeline.blipMatchesSpotlight(bTrucP2a, (1 << 1) | (1 << 3), 0), 'band 1 OR 3 must match 3.0 sat/vB tx');
    assert(!timeline.blipMatchesSpotlight(bPending, (1 << 1) | (1 << 3), 0), 'band 1 OR 3 must not match fee-pending tx');
    assert(timeline.blipMatchesSpotlight(bTrucP2a, (1 << 1) | (1 << 3), 1 << 5), '(band 1 OR 3) AND v3/TRUC must match bTrucP2a');
    assert(!timeline.blipMatchesSpotlight(bRunesLow, (1 << 1) | (1 << 3), 1 << 5), '(band 1 OR 3) AND v3/TRUC must reject non-v3 Runes tx');
    assert(timeline.feeBandMaskAccent(1 << 5).join(',') === '247,147,26', 'single fee band mask accent uses exact band color');
    assert(timeline.feeBandMaskAccent((1 << 1) | (1 << 3)).join(',') === '248,250,252', 'multi fee band mask accent falls back to platinum white');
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
        // Fire active 200ms callback -> must clear _flashTimer and snap to fresh viridian (#34b37a)
        const active1 = scheduledFlashes.filter((e) => !e.cleared);
        assert(active1.length === 1, `25b: expected 1 active timer, got ${active1.length}`);
        active1[0].fn();
        assert(sf._flashTimer === null, '25b: flash callback must clear _flashTimer');
        assert(sf.currentColor === '#34b37a' && sf.prevColor === '#34b37a' && sf.targetColor === '#34b37a',
            `25b: post-block flash should restore live viridian #34b37a, got ${sf.currentColor}`);

        // Sequential Block #2 flash AFTER Block #1 timer finished
        vitals.heartbeatFlash();
        assert(sf._flashColor === '#34b37a' && sf.currentColor === '#ffffff',
            `25b: sequential second block flash must re-arm _flashColor, got ${sf._flashColor}`);
        const active2 = scheduledFlashes.slice(2).filter((e) => !e.cleared);
        assert(active2.length === 1, `25b: expected 1 timer for sequential flash, got ${active2.length}`);
        active2[0].fn();
        assert(sf._flashTimer === null && sf.currentColor === '#34b37a',
            `25b: sequential second block flash stayed stuck at ${sf.currentColor}`);
    } finally {
        globalThis.setTimeout = origSetTimeout;
        globalThis.clearTimeout = origClearTimeout;
    }

    // 25b2. Settled reveal block clears _strikePending and uses zoomed-out LOD (shadowBlur === 0)
    {
        const sGlow = resetState({ zoom: 0.15, viewOffset: 0, width: 1000, height: 400 });
        const seg = timeline.createBlockSegment(
            { height: 980571, timestamp: 1797528638, tx_count: 3000, total_fees: 4000000, size: 1600000, weight: 3994000, inter_block_seconds: 1000 },
            200,
        );
        seg._strikePending = true;
        seg._strikeStart = 100;
        let maxBlur = 0;
        let lastLineW = 0;
        const glowSpy = {
            beginPath() {}, moveTo() {}, lineTo() {}, stroke() {},
            set strokeStyle(_) {}, set shadowColor(_) {},
            set lineWidth(v) { lastLineW = v; },
            set shadowBlur(v) { if (v > maxBlur) maxBlur = v; },
        };
        // 20 seconds after strike started -> must render as settled LOD (1.25px, shadowBlur 0)
        render.drawBlockSegment(glowSpy, seg, 0, 200, '#34b37a', 120, true, true);
        assert(maxBlur === 0 && lastLineW === 1.25,
            `25b2: settled reveal block must not stay glowing (maxBlur=${maxBlur}, lineWidth=${lastLineW})`);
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

    // 29b. Desktop stays on individual falling bricks at 25k txs (< 30k threshold)
    // and engages far-zoom LOD above 30k, while mobile (<640px) engages LOD at 25k
    // (> 20k threshold), and LOD entering columns drop from above.
    const sLod = resetState({ virtualX: 500, width: 1440, height: 600, zoom: 0.05, viewOffset: 0 });
    const lodSeg = sLod.timeline[0];
    lodSeg.x_start = 0;
    const sampleB = sse.buildBlip(
        { txid: txid(995001), fee: 2000, vsize: 200, value: 10000, first_seen: nowSec - 1, flags: 0 },
        100, 100, 0, nowSec - 0.15, true,
    );
    sse.registerBlipInSeg(lodSeg, sampleB);
    lodSeg._loadFillCount = 25000;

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

    // Desktop (1440px) at 25k (< 30k): uses individual brick batcher (NOT col._lod)
    const desktopSpy = makeRectSpy();
    render.drawFlatlineSegment(desktopSpy, lodSeg, 500, -5000, 5000, 300, '#00e676', true, nowSec, 60, false);
    assert(!lodSeg._colBlips.get(100)._lod,
        '29b: desktop (1440px) at 25k must stay on individual bricks (col._lod not built)');

    // Mobile (390px) at 25k (> 20k): engages LOD safety valve
    sLod.width = 390;
    const mobileSpy = makeRectSpy();
    render.drawFlatlineSegment(mobileSpy, lodSeg, 500, -5000, 5000, 300, '#00e676', true, nowSec, 60, false);
    assert(!!lodSeg._colBlips.get(100)._lod,
        '29b: mobile (390px) at 25k must engage LOD safety valve');

    // Desktop (1440px) at 35k (> 30k) at sub-pixel zoom (0.05x): engages LOD safety valve
    lodSeg._colBlips.get(100)._lod = null;
    sLod.width = 1440;
    lodSeg._loadFillCount = 35000;
    const desktopLodSpy = makeRectSpy();
    render.drawFlatlineSegment(desktopLodSpy, lodSeg, 500, -5000, 5000, 300, '#00e676', true, nowSec, 60, false);
    assert(!!lodSeg._colBlips.get(100)._lod,
        '29b: desktop (1440px) at 35k sub-pixel zoom must engage LOD safety valve');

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
        strokes.some((st) => st.style.includes('91, 160, 207') && st.rects.length === 1),
        'Packages X-Ray spotlight must render steel ring for TX_PACKAGE_1P1C bricks',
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

    // Sparse CoinJoin X-Ray spotlight should draw viridian (52, 179, 122) beacon halos around the 2 CoinJoins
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
        strokes.some((st) => st.style.includes('52, 179, 122') && st.rects.length === 2),
        'sparse CoinJoin X-Ray spotlight must render sage beacon halos on both matching bricks',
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

    assert(timeline.feeRateColor(0.5) === 'rgba(40, 100, 168, ', '< 1 deep cobalt');
    assert(timeline.feeRateColor(1.5) === 'rgba(59, 150, 200, ', '1-2 cerulean');
    assert(timeline.feeRateColor(8) === 'rgba(229, 184, 59, ', '5-15 warm gold');
    assert(timeline.feeRateColor(25) === 'rgba(247, 147, 26, ', '15-50 bitcoin orange');
    assert(timeline.feeRateColor(60) === 'rgba(232, 100, 58, ', '50-100 vermilion');
    assert(timeline.feeRateColor(130.6) === 'rgba(217, 79, 107, ', '100-300 crimson-rose');
    assert(timeline.feeRateColor(420) === 'rgba(155, 109, 224, ', '300+ amethyst');
    assert(timeline.feeBandLabel(60) === '50-100 sat/vB', '50-100 label');
    assert(timeline.feeBandLabel(130.6) === '100-300 sat/vB', '100-300 label');
    assert(timeline.feeBandLabel(420) === '300+ sat/vB', '300+ label');
    assert(timeline.feeBandAccent(1)[0] === 40, 'band 1 accent');
    assert(timeline.feeBandAccent(2)[0] === 59, 'band 2 accent');
    assert(timeline.feeBandAccent(4)[0] === 229, 'band 4 accent');
    assert(timeline.feeBandAccent(5)[0] === 247, 'band 5 accent');
    assert(timeline.feeBandAccent(6)[0] === 232, 'band 6 accent');
    assert(timeline.feeBandAccent(7)[0] === 217, 'band 7 accent');
    assert(timeline.feeBandAccent(8)[0] === 155, 'band 8 accent');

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
    const overpayPasses = fills.filter((f) => f.style.includes('237, 196, 116'));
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
    // Multi-select Fee Band OR union: band 7 OR band 8 finds both 130.6 and 400 sat/vB bricks
    s._spotlightBand = -1;
    s._spotlightBandMask = (1 << 7) | (1 << 8);
    const step78a = JSON.parse(sse.hbV2StepSpotlight(1));
    const step78b = JSON.parse(sse.hbV2StepSpotlight(1));
    assert(
        step78a.total === 2 && step78b.total === 2 && step78a.txid !== step78b.txid,
        `multi-band mask (7 | 8) must step across both high-fee bricks, got ${JSON.stringify([step78a, step78b])}`,
    );
    s._spotlightBandMask = 0;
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

    // Accent RGB: isolating PQ Script uses PQ cerulean (#3b96c8); multi-select OR stays Notables warm gold (#edc474)
    const pqAccent = timeline.xraySpotlightAccent(PQ_ONLY);
    assert(pqAccent[0] === 59 && pqAccent[1] === 150 && pqAccent[2] === 200,
        `36e: PQ Script spotlight accent should be cerulean [59,150,200], got [${pqAccent}]`);
    const orAccent = timeline.xraySpotlightAccent(PQ_OR_VM);
    assert(orAccent[0] === 237 && orAccent[1] === 196 && orAccent[2] === 116,
        `36e: multi-notable OR accent should stay warm gold [237,196,116], got [${orAccent}]`);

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

// ---------------------------------------------------------------------------
// Scenario 39: Chronological rate-modulated skyline across snapshot, carry,
//              resync, hidden-tab drain, and calm live streaming (0 inversions)
// ---------------------------------------------------------------------------
runScenario('39. Chronological rate-modulated skyline preserves 25-tx & same-second peel chains across snapshot, carry, resync, drain, and live', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    resetState({
        virtualX: 500,
        zoom: 1.5,
        width: 1440,
        height: 800,
        autoFollow: true,
        _revealEnabled: false,
        lastBlockTime: nowSec - 300,
    });
    const s = state.getState();
    const prevBlk = timeline.createBlockSegment({
        hash: 'c0'.repeat(32),
        height: 979700,
        timestamp: nowSec - 300,
        tx_count: 3000,
        total_fees: 3000000,
        size: 1400000,
        weight: 3900000,
        inter_block_seconds: 600,
    }, 0);
    const liveSeg = timeline.createFlatlineSegment(prevBlk.x_end, null);
    s.timeline = [prevBlk, liveSeg];
    s.virtualX = prevBlk.x_end;

    // 39a. 6,000-tx snapshot: 300 unknown first_seen=0 + calm history + 600-tx 2s burst +
    //      25-tx peel chain (10s spacing) + 10-tx same-second chain with descending txids.
    const tuples = [];
    for (let u = 0; u < 300; u++) {
        tuples.push([txid(800000 + u), 0, 200, 180, 50000, 0, '', 0]);
    }
    const baseTs = nowSec - 3600;
    for (let i = 0; i < 2400; i++) {
        tuples.push([txid(810000 + i), baseTs + Math.floor(i * 1.1), 200, 180, 50000, 0, '', 0]);
    }
    // Sudden 600-tx burst inside 2 seconds
    const burstIds = [];
    const burstTs = baseTs + 2650;
    for (let b = 0; b < 600; b++) {
        const bid = txid(820000 + b);
        burstIds.push(bid);
        tuples.push([bid, burstTs + Math.floor(b / 300), 500, 180, 50000, 0, '', 0]);
    }
    // Calm post-burst stretch with embedded 25-tx peel chain (10s apart)
    const peelIds = [];
    let nextPeelTs = burstTs + 10;
    for (let k = 0; k < 2400; k++) {
        const ts = burstTs + 5 + Math.floor(k * 0.35);
        const tid = txid(830000 + k);
        if (peelIds.length < 25 && ts >= nextPeelTs) {
            peelIds.push(tid);
            nextPeelTs = ts + 10;
        }
        tuples.push([tid, ts, 300, 180, 50000, 0, '', 0]);
    }
    // 10-tx same-second peel chain with strictly DESCENDING hex txids (already in server admission order)
    const sameSecIds = [];
    const sameSecTs = nowSec - 5;
    for (let ss = 0; ss < 10; ss++) {
        const sid = 'ff' + (99999 - ss).toString(16).padStart(62, '0');
        sameSecIds.push(sid);
        tuples.push([sid, sameSecTs, 150, 140, 25000, 0, '', 0]);
    }

    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: tuples,
        recent_blocks: [],
        pending_blocks: [],
        recent_confirmations: [],
        coverage: { status: 'complete' },
    }), false);
    drainRafs();

    // Verify 0 global chronological inversions on known timestamps and unknown prefix left of known
    let maxUnknownGx = -Infinity;
    let minKnownGx = Infinity;
    let prevKnownTs = 0;
    let maxGxPrevTs = -Infinity;
    let maxGxCurTs = -Infinity;
    let globalTsInv = 0;
    for (const tup of tuples) {
        const bl = liveSeg._blipsByTxid.get(tup[0]);
        assert(bl, `39a: missing brick for ${tup[0]}`);
        if (tup[1] === 0) {
            if (bl.gridX > maxUnknownGx) maxUnknownGx = bl.gridX;
        } else {
            if (bl.gridX < minKnownGx) minKnownGx = bl.gridX;
            if (tup[1] > prevKnownTs) {
                maxGxPrevTs = Math.max(maxGxPrevTs, maxGxCurTs);
                prevKnownTs = tup[1];
            }
            if (bl.gridX < maxGxPrevTs) globalTsInv++;
            if (bl.gridX > maxGxCurTs) maxGxCurTs = bl.gridX;
        }
    }
    assert(maxUnknownGx < minKnownGx,
        `39a: unknown-time prefix (max=${maxUnknownGx}) must sit strictly left of known-time bricks (min=${minKnownGx})`);
    assert(globalTsInv === 0, `39a: expected 0 chronological snapshot inversions, got ${globalTsInv}`);

    // Verify 25-tx peel chain & 10-tx same-second chain are strictly monotonic left-to-right
    // (and bottom-to-top inside any shared column, matching live gravity).
    for (let p = 1; p < peelIds.length; p++) {
        const prevB = liveSeg._blipsByTxid.get(peelIds[p - 1]);
        const curB = liveSeg._blipsByTxid.get(peelIds[p]);
        assert(prevB.gridX < curB.gridX || (prevB.gridX === curB.gridX && prevB.stackY < curB.stackY),
            `39a: peel hop ${p - 1}->${p} inverted! parent=(${prevB.gridX},${prevB.stackY}) vs child=(${curB.gridX},${curB.stackY})`);
    }
    for (let p = 1; p < sameSecIds.length; p++) {
        const prevB = liveSeg._blipsByTxid.get(sameSecIds[p - 1]);
        const curB = liveSeg._blipsByTxid.get(sameSecIds[p]);
        assert(prevB.gridX < curB.gridX || (prevB.gridX === curB.gridX && prevB.stackY < curB.stackY),
            `39a: same-second hop ${p - 1}->${p} inverted! parent=(${prevB.gridX},${prevB.stackY}) vs child=(${curB.gridX},${curB.stackY})`);
    }

    // Verify organic skyline (not flat wall), bounded <= 165px, burst ridge rises above calm baseline, 0 gaps
    const colXs = Object.keys(liveSeg._colHeights).map(Number).sort((a, b) => a - b);
    const colHs = colXs.map((x) => liveSeg._colHeights[x]);
    const meanH = colHs.reduce((a, b) => a + b, 0) / colHs.length;
    const stdH = Math.sqrt(colHs.reduce((a, b) => a + (b - meanH) ** 2, 0) / colHs.length);
    const maxH = Math.max(...colHs);
    let maxGapPx = 0;
    for (let ci = 1; ci < colXs.length; ci++) {
        maxGapPx = Math.max(maxGapPx, colXs[ci] - colXs[ci - 1] - 5);
    }
    assert(stdH >= 12, `39a: skyline too flat! stdH=${stdH.toFixed(1)}px`);
    assert(maxH <= 165, `39a: skyline exceeded cap! maxH=${maxH.toFixed(1)}px`);
    assert(maxGapPx === 0, `39a: unexpected pinhole gap in dense snapshot: maxGapPx=${maxGapPx}px`);

    // Burst columns must rise taller than surrounding calm columns
    const burstLoGx = liveSeg._blipsByTxid.get(burstIds[0]).gridX;
    const burstHiGx = liveSeg._blipsByTxid.get(burstIds[burstIds.length - 1]).gridX;
    const burstCols = colXs.filter((x) => x >= burstLoGx && x <= burstHiGx);
    const calmPreCols = colXs.filter((x) => x >= burstLoGx - 250 && x < burstLoGx - 20);
    const burstAvg = burstCols.reduce((a, x) => a + liveSeg._colHeights[x], 0) / Math.max(1, burstCols.length);
    const calmAvg = calmPreCols.reduce((a, x) => a + liveSeg._colHeights[x], 0) / Math.max(1, calmPreCols.length);
    assert(burstAvg > calmAvg * 1.15,
        `39a: burst ridge (${burstAvg.toFixed(1)}px) should rise above calm baseline (${calmAvg.toFixed(1)}px)`);

    // 39b. Snapshot-to-live seam (`_snapshotTailX`) + fast 1-2s live peel chain (`flushTxBatch`)
    assert(typeof liveSeg._snapshotTailX === 'number' && liveSeg._snapshotTailX >= colXs[colXs.length - 1],
        `39b: _snapshotTailX (${liveSeg._snapshotTailX}) must cover rightmost snapshot brick (${colXs[colXs.length - 1]})`);
    const livePeelIds = [];
    for (let lp = 0; lp < 10; lp++) {
        s.virtualX += 5; // 1 second between hops
        const lid = 'ee' + (9999 - lp).toString(16).padStart(62, '0');
        livePeelIds.push(lid);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: lid, first_seen: nowSec + 1 + lp }));
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'tx_details',
            tx: [lid, nowSec + 1 + lp, 250, 150, 40000, 0, '', 0],
        }));
        sse.flushTxBatch(Date.now() + 200);
        const lb = liveSeg._blipsByTxid.get(lid);
        assert(lb && lb.gridX >= liveSeg._snapshotTailX + 5,
            `39b: live arrival bled into snapshot tail! gx=${lb && lb.gridX}, tail=${liveSeg._snapshotTailX}`);
    }
    for (let lp = 1; lp < livePeelIds.length; lp++) {
        const pB = liveSeg._blipsByTxid.get(livePeelIds[lp - 1]);
        const cB = liveSeg._blipsByTxid.get(livePeelIds[lp]);
        assert(pB.gridX < cB.gridX,
            `39b: calm live peel hop ${lp - 1}->${lp} did not advance strictly! ${pB.gridX} -> ${cB.gridX}`);
    }

    // 39c. Post-block carry (`placeCarriedLeftovers`) preserves 25-tx peel chain AND same-second chain order
    const H_CARRY = 'c1'.repeat(32);
    const minedUnrelated = tuples.slice(300, 450).map((t) => t[0]);
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: H_CARRY, observed_at: nowSec + 20 }));
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H_CARRY, height: 979701, confirmed_txids: minedUnrelated }));
    sse.hbV2ApplyEffect(JSON.stringify({
        type: 'block_details', hash: H_CARRY, height: 979701, timestamp: nowSec + 20,
        tx_count: 3200, total_fees: 3500000, size: 1450000, weight: 3950000, observed_at: nowSec + 20,
    }));
    drainRafs();
    const carriedSeg = s.timeline[s.timeline.length - 1];
    for (let p = 1; p < peelIds.length; p++) {
        const pB = carriedSeg._blipsByTxid.get(peelIds[p - 1]);
        const cB = carriedSeg._blipsByTxid.get(peelIds[p]);
        assert(pB && cB && (pB.gridX < cB.gridX || (pB.gridX === cB.gridX && pB.stackY < cB.stackY)),
            `39c: carried 25-tx peel hop ${p - 1}->${p} inverted! (${pB && pB.gridX},${pB && pB.stackY}) vs (${cB && cB.gridX},${cB && cB.stackY})`);
    }
    for (let p = 1; p < sameSecIds.length; p++) {
        const pB = carriedSeg._blipsByTxid.get(sameSecIds[p - 1]);
        const cB = carriedSeg._blipsByTxid.get(sameSecIds[p]);
        assert(pB && cB && (pB.gridX < cB.gridX || (pB.gridX === cB.gridX && pB.stackY < cB.stackY)),
            `39c: carried same-second hop ${p - 1}->${p} inverted! (${pB && pB.gridX},${pB && pB.stackY}) vs (${cB && cB.gridX},${cB && cB.stackY})`);
    }
    for (let lp = 1; lp < livePeelIds.length; lp++) {
        const pB = carriedSeg._blipsByTxid.get(livePeelIds[lp - 1]);
        const cB = carriedSeg._blipsByTxid.get(livePeelIds[lp]);
        assert(pB && cB && (pB.gridX < cB.gridX || (pB.gridX === cB.gridX && pB.stackY < cB.stackY)),
            `39c: carried live peel hop ${lp - 1}->${lp} inverted! (${pB && pB.gridX},${pB && pB.stackY}) vs (${cB && cB.gridX},${cB && cB.stackY})`);
    }

    // 39d. Hidden-tab gap drain preserves 10-tx peel chain with 0 inversions
    const drainStart = s.virtualX + 5;
    s.virtualX = drainStart + 200;
    document.hidden = true;
    const hiddenPeel = [];
    for (let hp = 0; hp < 10; hp++) {
        const hid = 'dd' + (9999 - hp).toString(16).padStart(62, '0');
        hiddenPeel.push(hid);
        const hts = nowSec + 25 + Math.floor(hp / 2); // pairs sharing same second
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: hid, first_seen: hts }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [hid, hts, 300, 180, 50000, 0, '', 0] }));
    }
    document.hidden = false;
    sse.drainHiddenTxsAcrossGap(drainStart, s.virtualX - 5, nowSec + 22, nowSec + 35);
    for (let hp = 1; hp < hiddenPeel.length; hp++) {
        const pB = carriedSeg._blipsByTxid.get(hiddenPeel[hp - 1]);
        const cB = carriedSeg._blipsByTxid.get(hiddenPeel[hp]);
        assert(pB && cB && pB.gridX <= cB.gridX,
            `39d: hidden-tab drain peel hop ${hp - 1}->${hp} inverted! ${pB && pB.gridX} > ${cB && cB.gridX}`);
    }

    // 39e. Tiny mempool (25 txs, 240s wait) with ancient 10-day outlier does not carve a 1,000px desert
    resetState({
        virtualX: 500, zoom: 1.5, width: 1440, height: 800,
        autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 240,
    });
    const sTiny = state.getState();
    const tinyTuples = [[txid(890000), nowSec - 864000, 100, 180, 10000, 0, '', 0]];
    for (let t = 1; t < 25; t++) {
        tinyTuples.push([txid(890000 + t), nowSec - 240 + t * 9, 200, 180, 50000, 0, '', 0]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: tinyTuples, recent_blocks: [], pending_blocks: [],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), false);
    drainRafs();
    const tinySeg = sTiny.timeline[sTiny.timeline.length - 1];
    const tinyXs = tinyTuples.map((t) => tinySeg._blipsByTxid.get(t[0]).gridX);
    for (let t = 1; t < tinyXs.length; t++) {
        assert(tinyXs[t - 1] <= tinyXs[t], `39e: tiny mempool inverted at ${t}: ${tinyXs[t - 1]} > ${tinyXs[t]}`);
    }
    assert(tinyXs[1] - tinyXs[0] < 400,
        `39e: ancient outlier carved huge desert! gap=${tinyXs[1] - tinyXs[0]}px`);

    // 39f. Consecutive giant ~51px bricks (66,050 vB burst) in a dense mempool can stack across
    //      1/2/3 levels without clamping into a binary 1-or-2 comb or exceeding softMaxStack + 5px.
    resetState({
        virtualX: 500, zoom: 1.5, width: 1440, height: 800,
        autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 60,
    });
    const sGiant = state.getState();
    const giantTuples = [];
    for (let g = 0; g < 1500; g++) {
        giantTuples.push([txid(895000 + g), nowSec - 3000 + g, 200, 180, 50000, 0, '', 0]);
    }
    const giantIds = [];
    for (let g = 0; g < 180; g++) {
        const gid = txid(896000 + g);
        giantIds.push(gid);
        giantTuples.push([gid, nowSec - 1500 + Math.floor(g / 2), 7926, 66050, 546, 0, '', 0]);
    }
    for (let g = 0; g < 1500; g++) {
        giantTuples.push([txid(897000 + g), nowSec - 1400 + g, 200, 180, 50000, 0, '', 0]);
    }
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: giantTuples, recent_blocks: [], pending_blocks: [],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), false);
    drainRafs();
    const gSeg = sGiant.timeline[sGiant.timeline.length - 1];
    const gCounts = new Map();
    let gMaxH = 0;
    for (let g = 0; g < giantIds.length; g++) {
        const gb = gSeg._blipsByTxid.get(giantIds[g]);
        assert(gb, `39f: missing giant brick ${g}`);
        if (g > 0) {
            const pb = gSeg._blipsByTxid.get(giantIds[g - 1]);
            assert(pb.gridX < gb.gridX || (pb.gridX === gb.gridX && pb.stackY < gb.stackY),
                `39f: giant brick ${g - 1}->${g} inverted`);
        }
        gCounts.set(gb.gridX, (gCounts.get(gb.gridX) || 0) + 1);
        const ch = gSeg._colHeights[gb.gridX] || 0;
        if (ch > gMaxH) gMaxH = ch;
    }
    let hasTriple = false;
    gCounts.forEach((cnt) => { if (cnt >= 3) hasTriple = true; });
    assert(hasTriple, '39f: burst of giant 66k vB bricks should reach 3-brick stacks instead of binary 1-or-2 comb');
    assert(gMaxH <= 165, `39f: giant brick cluster exceeded safe cap! maxH=${gMaxH.toFixed(1)}px`);
});

// ---------------------------------------------------------------------------
// Scenario 40: Adversarial soak & edge-case hardening (water-fill conservation,
// sparse-time tail cap, reorg/fractional anchor alignment, deferred-detail
// cascade, sustained 25-55 tx/s calm live, mid-snapshot harvest, staged shift)
// ---------------------------------------------------------------------------
runScenario('40. Adversarial overnight-soak hardening (water-fill, sparse cap, reorg/grid anchors, deferred spill, live flood, staged shift)', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 40a. Water-fill mass conservation on short mobile-landscape viewport (height=240, softMax=84),
    //      ultra-short viewport (height=100, softMax=35), NaN/0 height sanitization, and dense n < zoneCols.
    {
        const nShort = 12000;
        const itemsShort = [];
        const heightsShort = new Float32Array(nShort);
        for (let i = 0; i < nShort; i++) {
            itemsShort.push({ first_seen: 0 });
            heightsShort[i] = 5.0;
        }
        const colsShort = sse.planOrderedSkylineColumns(itemsShort, heightsShort, nShort, 924, 84);
        const hByCol = new Float64Array(924);
        for (let i = 0; i < nShort; i++) {
            if (i > 0) assert(colsShort[i] >= colsShort[i - 1], `40a: inverted at ${i}`);
            hByCol[colsShort[i]] += heightsShort[i];
        }
        let maxShortH = 0;
        for (let c = 0; c < 924; c++) if (hByCol[c] > maxShortH) maxShortH = hByCol[c];
        assert(maxShortH <= 95, `40a: water-fill mass loss piled onto last col! maxH=${maxShortH.toFixed(1)}px`);

        // Ultra-short viewport (softMax=35) + NaN height sanitization
        const nanItems = [{ first_seen: nowSec - 10 }, { first_seen: nowSec - 8 }, { first_seen: nowSec - 6 }, { first_seen: nowSec - 4 }, { first_seen: nowSec - 2 }];
        const nanHeights = new Float32Array([5, NaN, 0, -3, 5]);
        const nanCols = sse.planOrderedSkylineColumns(nanItems, nanHeights, 5, 5, 35);
        assert(nanCols[4] > nanCols[0], `40a: NaN/0 heights collapsed all items to col 0: [${Array.from(nanCols)}]`);

        // Dense n < zoneCols (50 giant 44px bricks across 97 cols -> avgH=22.7 >= 12) must spread across zone, no 235px dead void
        const gItems = [];
        const gHeights = new Float32Array(50);
        for (let i = 0; i < 50; i++) {
            gItems.push({ first_seen: nowSec - 100 + i * 2 });
            gHeights[i] = 44;
        }
        const gCols = sse.planOrderedSkylineColumns(gItems, gHeights, 50, 97, 160);
        assert(gCols[49] >= 85, `40a: n < zoneCols left huge dead right-edge void! lastCol=${gCols[49]}/96`);
    }

    // 40b. Sparse-time right-edge burst & skewed outlier never build 1,200px last-col skyscraper
    {
        // Case 1: 1 tx 400s ago + 200 fresh txs
        const skewItems = [{ first_seen: nowSec - 400 }];
        const skewH = new Float32Array(201);
        skewH[0] = 6;
        for (let i = 1; i <= 200; i++) {
            skewItems.push({ first_seen: nowSec - 2 + Math.floor(i / 100) });
            skewH[i] = 6;
        }
        const skewCols = sse.planOrderedSkylineColumns(skewItems, skewH, 201, 297, 160);
        const sColH = new Float64Array(297);
        for (let i = 0; i < 201; i++) {
            if (i > 0) assert(skewCols[i] >= skewCols[i - 1], `40b1: inverted at ${i}`);
            sColH[skewCols[i]] += skewH[i];
        }
        const skewMaxH = Math.max(...sColH);
        assert(skewMaxH <= 165, `40b1: skewed sparse outlier built skyscraper! maxH=${skewMaxH.toFixed(1)}px`);
        assert((skewCols[1] - skewCols[0]) * 5 < 400,
            `40b1: skewed 400s outlier carved huge desert! gap=${(skewCols[1] - skewCols[0]) * 5}px`);

        // Case 2: 20 quiet txs over 298s + 200-tx burst in final 2s
        const burstItems = [];
        const burstH = new Float32Array(220);
        for (let i = 0; i < 20; i++) {
            burstItems.push({ first_seen: nowSec - 300 + i * 15 });
            burstH[i] = 6;
        }
        for (let i = 0; i < 200; i++) {
            burstItems.push({ first_seen: nowSec - 2 + Math.floor(i / 100) });
            burstH[20 + i] = 6;
        }
        const burstCols = sse.planOrderedSkylineColumns(burstItems, burstH, 220, 297, 160);
        const bColH = new Float64Array(297);
        for (let i = 0; i < 220; i++) {
            if (i > 0) assert(burstCols[i] >= burstCols[i - 1], `40b2: inverted at ${i}`);
            bColH[burstCols[i]] += burstH[i];
        }
        const burstMaxH = Math.max(...bColH);
        assert(burstMaxH <= 165, `40b2: sparse-time tail burst built skyscraper! maxH=${burstMaxH.toFixed(1)}px`);
    }

    // 40c. Fractional compressSealedFlatline keeps _carryEndX/_snapshotTailX on 5px grid,
    //      reorg (block_disconnected) never resurrects stale _snapshotTailX, and anchor===0 is honored
    {
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 123,
        });
        const s = state.getState();
        const prevBlk = timeline.createBlockSegment({
            hash: 'd0'.repeat(32), height: 979800, timestamp: nowSec - 123,
            tx_count: 2500, total_fees: 2500000, size: 1200000, weight: 3500000, inter_block_seconds: 600,
        }, 0);
        const seg0 = timeline.createFlatlineSegment(prevBlk.x_end, null);
        s.timeline = [prevBlk, seg0];
        s.virtualX = prevBlk.x_end;

        const snapTups = [];
        for (let i = 0; i < 2000; i++) {
            snapTups.push([txid(910000 + i), nowSec - 300 + Math.floor(i / 10), 300, 200, 50000, 0, '', 0]);
        }
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: snapTups, recent_blocks: [], pending_blocks: [],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        drainRafs();
        const origSnapTail = seg0._snapshotTailX;
        assert(typeof origSnapTail === 'number' && origSnapTail % 5 === 0, `40c: snapTail must be 5px-aligned, got ${origSnapTail}`);

        // Mine block confirming 1,800 txs (inter_block_seconds = 123 -> fractional flatline width 28.45px)
        const H_REORG = 'd1'.repeat(32);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: H_REORG, observed_at: nowSec }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H_REORG, height: 979801, confirmed_txids: snapTups.slice(0, 1800).map((t) => t[0]) }));
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'block_details', hash: H_REORG, height: 979801, timestamp: nowSec,
            tx_count: 1800, total_fees: 2000000, size: 1000000, weight: 3000000, observed_at: nowSec,
        }));
        drainRafs();
        const postBlkSeg = s.timeline[s.timeline.length - 1];
        assert(typeof postBlkSeg._carryEndX === 'number' && postBlkSeg._carryEndX % 5 === 0,
            `40c: _carryEndX after fractional compress must stay 5px-aligned, got ${postBlkSeg._carryEndX}`);
        assert(seg0._snapshotTailX === undefined,
            `40c: compressSealedFlatline must clear preFlatline._snapshotTailX, got ${seg0._snapshotTailX}`);

        // Reorg that block: merged segment must NOT resurrect stale pre-compression origSnapTail!
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_disconnected', hash: H_REORG }));
        const merged = s.timeline[s.timeline.length - 1];
        assert(merged._snapshotTailX === undefined || merged._snapshotTailX <= s.virtualX,
            `40c: reorg resurrected stale _snapshotTailX=${merged._snapshotTailX} ahead of virtualX=${s.virtualX}`);
        assert(merged._carryEndX === undefined || merged._carryEndX % 5 === 0,
            `40c: merged _carryEndX must be 5px-aligned, got ${merged._carryEndX}`);

        // Advance 60s (300px) and drop a 40-tx live burst -> must stay on 5px grid & never skyscraper
        s.virtualX += 300;
        for (let b = 0; b < 40; b++) {
            const bid = txid(915000 + b);
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: bid, first_seen: nowSec + 60 }));
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [bid, nowSec + 60, 500, 700, 50000, 0, '', 0] }));
        }
        sse.flushTxBatch(Date.now() + 200);
        let maxBurstH = 0;
        for (const [gx, col] of merged._colBlips.entries()) {
            assert(Math.abs(gx % 5) < 1e-9, `40c: fractional gridX=${gx} breaks hit-testing!`);
            const h = merged._colHeights[gx] || 0;
            if (h > maxBurstH) maxBurstH = h;
        }
        assert(maxBurstH <= 185, `40c: post-reorg burst built skyscraper! maxH=${maxBurstH.toFixed(1)}px`);

        // _snapshotTailX === 0 must not be treated as falsy
        resetState({ virtualX: 10, width: 800, height: 600 });
        const sZero = state.getState();
        const segZero = sZero.timeline[0];
        segZero.x_start = 0;
        segZero._snapshotTailX = 0;
        const zId = txid(916001);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: zId, first_seen: nowSec }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [zId, nowSec, 300, 200, 10000, 0, '', 0] }));
        sse.flushTxBatch(Date.now() + 200);
        const zB = segZero._blipsByTxid.get(zId);
        assert(zB && zB.gridX >= 5, `40c: _snapshotTailX=0 treated as falsy! live brick landed at gx=${zB && zB.gridX}`);
    }

    // 40d. Deferred tx_details upgrade cascade during chunked snapshot never piles onto usableCols - 1
    {
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 120,
        });
        const s = state.getState();
        const tups = [];
        for (let i = 0; i < 4500; i++) {
            const isTail = i >= 4420;
            tups.push([txid(920000 + i), nowSec - 120 + Math.floor(i / 40), isTail ? null : 200, isTail ? null : 180, 50000, 0, '', 0]);
        }
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: tups, recent_blocks: [], pending_blocks: [],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        // Before chunk 1 runs, upgrade all 80 tail pending txs to 38k vB (~44px) inscriptions!
        for (let i = 4420; i < 4500; i++) {
            sse.hbV2ApplyEffect(JSON.stringify({
                type: 'tx_details',
                tx: [txid(920000 + i), nowSec - 10, 5000, 38000, 546, 0, '', 0],
            }));
        }
        drainRafs();
        const seg = s.timeline[s.timeline.length - 1];
        let maxDefH = 0;
        let maxDefGx = -Infinity;
        for (const ck of Object.keys(seg._colHeights)) {
            const gx = Number(ck);
            const h = seg._colHeights[ck];
            if (h > maxDefH) maxDefH = h;
            if (gx > maxDefGx) maxDefGx = gx;
        }
        assert(maxDefH <= 190, `40d: deferred tx_details upgrade cascaded into skyscraper! maxH=${maxDefH.toFixed(1)}px`);
        assert(s.virtualX >= maxDefGx + 5, `40d: virtualX (${s.virtualX}) must cover grown tail (${maxDefGx})`);
        for (let i = 4421; i < 4500; i++) {
            const pB = seg._blipsByTxid.get(txid(920000 + i - 1));
            const cB = seg._blipsByTxid.get(txid(920000 + i));
            assert(pB && cB && (pB.gridX < cB.gridX || (pB.gridX === cB.gridX && pB.stackY < cB.stackY)),
                `40d: deferred cascade inverted ${i - 1}->${i}`);
        }
    }

    // 40e. Sustained 25 tx/s & 55 tx/s calm live traffic + revealTrickle keep 0 inversions & organic skyline
    {
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 30,
            _lastRawFrameDt: 0.016,
        });
        const s = state.getState();
        const seg = s.timeline[0];
        seg.x_start = 0;
        const ids25 = [];
        const dt = 1 / 60;
        let acc = 0;
        for (let f = 0; f < 60 * 15; f++) {
            const rate = render.computeLiveAdvanceRate(s, seg);
            s.virtualX += dt * rate;
            acc += 25 * dt;
            while (acc >= 1) {
                acc -= 1;
                const id = txid(930000 + ids25.length);
                ids25.push(id);
                sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: nowSec + Math.floor(f / 60) }));
                sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, nowSec + Math.floor(f / 60), 450, 450, 50000, 0, '', 0] }));
            }
            sse.flushTxBatch();
        }
        // Drain any tail queued bricks with smooth virtualX ticks
        for (let f = 0; f < 360 && s._txBatchQueue.size > 0; f++) {
            s.virtualX += dt * render.computeLiveAdvanceRate(s, seg);
            sse.flushTxBatch();
        }
        assert(s._txBatchQueue.size === 0, `40e: 25 tx/s queue did not drain (${s._txBatchQueue.size} left)`);
        let inv25 = 0;
        for (let i = 1; i < ids25.length; i++) {
            const pB = seg._blipsByTxid.get(ids25[i - 1]);
            const cB = seg._blipsByTxid.get(ids25[i]);
            if (pB.gridX > cB.gridX || (pB.gridX === cB.gridX && pB.stackY >= cB.stackY)) inv25++;
        }
        const hs25 = Object.values(seg._colHeights).filter((h) => h > 0);
        const mean25 = hs25.reduce((a, b) => a + b, 0) / hs25.length;
        const std25 = Math.sqrt(hs25.reduce((a, b) => a + (b - mean25) ** 2, 0) / hs25.length);
        const max25 = Math.max(...hs25);
        assert(inv25 === 0, `40e: 25 tx/s calm live had ${inv25} chronological inversions!`);
        assert(std25 >= 10, `40e: 25 tx/s calm live flattened into tabletop! stdH=${std25.toFixed(1)}px`);
        assert(max25 <= 155, `40e: 25 tx/s calm live exceeded cap! maxH=${max25.toFixed(1)}px`);

        // 55 tx/s heavy flood (700 vB) must never exceed 185px skyscraper cap
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 30,
            _lastRawFrameDt: 0.016,
        });
        const s55 = state.getState();
        const seg55 = s55.timeline[0];
        seg55.x_start = 0;
        let acc55 = 0;
        let n55 = 0;
        for (let f = 0; f < 60 * 15; f++) {
            s55.virtualX += dt * render.computeLiveAdvanceRate(s55, seg55);
            acc55 += 55 * dt;
            while (acc55 >= 1) {
                acc55 -= 1;
                const id = txid(935000 + n55++);
                sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: nowSec + Math.floor(f / 60) }));
                sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, nowSec + Math.floor(f / 60), 700, 700, 50000, 0, '', 0] }));
            }
            sse.flushTxBatch();
        }
        const max55 = Math.max(0, ...Object.values(seg55._colHeights));
        assert(max55 <= 185, `40e: 55 tx/s live flood built skyscraper! maxH=${max55.toFixed(1)}px`);

        // revealTrickle with 120 queued bricks keeps 0 backward inversions
        resetState({
            virtualX: 605, zoom: 1.5, width: 1440, height: 600,
            autoFollow: true, _revealEnabled: true, lastBlockTime: nowSec - 5,
            _lastRawFrameDt: 0.016,
        });
        const sTr = state.getState();
        const segTr = sTr.timeline[0];
        segTr.x_start = 0;
        segTr._carryEndX = 600;
        sTr._reveal = { phase: 'return', start: nowSec, entryZoom: 1.5, fitZoom: 0.2 };
        sTr._postRevealTrickleUntil = nowSec + 2.5;
        const trIds = [];
        for (let i = 0; i < 120; i++) {
            const id = txid(939000 + i);
            trIds.push(id);
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: nowSec }));
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, nowSec, 400, 200, 50000, 0, '', 0] }));
        }
        for (let f = 0; f < 600 && sTr._txBatchQueue.size > 0; f++) {
            sTr.virtualX += dt * render.computeLiveAdvanceRate(sTr, segTr);
            sse.flushTxBatch();
        }
        assert(sTr._txBatchQueue.size === 0, `40e: revealTrickle failed to drain (${sTr._txBatchQueue.size} left)`);
        for (let i = 1; i < trIds.length; i++) {
            const pB = segTr._blipsByTxid.get(trIds[i - 1]);
            const cB = segTr._blipsByTxid.get(trIds[i]);
            assert(pB.gridX < cB.gridX || (pB.gridX === cB.gridX && pB.stackY < cB.stackY),
                `40e: revealTrickle scattered backward at ${i - 1}->${i}: (${pB.gridX},${pB.stackY}) vs (${cB.gridX},${cB.stackY})`);
        }

        // forwardFirst exhausts rightward room (+10px at 495) before jumping backward (-5px at 480)
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 600,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 60,
        });
        const sFwd = state.getState();
        const segFwd = sFwd.timeline[0];
        segFwd.x_start = 0;
        segFwd._colHeights[485] = 140;
        segFwd._colHeights[490] = 140;
        // 495 is empty (to the right of prefGx=485); 480 is empty (to the left)
        const fwdTs = (Date.now() / 1000) - 3.0;
        for (let i = 0; i < 10; i++) {
            const id = txid(939500 + i);
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: fwdTs }));
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, fwdTs, 400, 200, 50000, 0, '', 0] }));
        }
        sse.flushTxBatch(Date.now() + 200);
        const placedRight = (segFwd._colHeights[495] || 0) > 0;
        assert(placedRight && (segFwd._colHeights[480] || 0) === 0,
            `40e: forwardFirst jumped backward to 480 (${segFwd._colHeights[480] || 0}px) instead of using empty rightward col 495 (${segFwd._colHeights[495] || 0}px)!`);
    }

    // 40f. Mid-snapshot block harvest preserves sItem.orderSeq AND hidden-tab drain preserves
    //      same-second peel order straddling _txBatchQueue -> _hiddenTxMap
    {
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 60,
        });
        const s = state.getState();
        const tups = [];
        for (let i = 0; i < 4500; i++) {
            tups.push([txid(940000 + i), nowSec - 60 + Math.floor(i / 80), 200, 180, 50000, 0, '', 0]);
        }
        const snapParent = 'fe' + '1'.padStart(62, '0');
        tups.push([snapParent, nowSec, 200, 180, 50000, 0, '', 0]);
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: tups, recent_blocks: [], pending_blocks: [],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        // Do NOT drain chunk 1 yet: live same-second child arrives first, then block mines!
        const liveChild = '01' + '2'.padStart(62, '0');
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: liveChild, first_seen: nowSec }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [liveChild, nowSec, 200, 180, 50000, 0, '', 0] }));
        sse.flushTxBatch(Date.now() + 200);

        const H_MID = 'd2'.repeat(32);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: H_MID, observed_at: nowSec + 1 }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H_MID, height: 979810, confirmed_txids: [tups[0][0]] }));
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'block_details', hash: H_MID, height: 979810, timestamp: nowSec + 1,
            tx_count: 100, total_fees: 100000, size: 100000, weight: 400000, observed_at: nowSec + 1,
        }));
        drainRafs();
        const cSeg = s.timeline[s.timeline.length - 1];
        const bPar = cSeg._blipsByTxid.get(snapParent);
        const bCh = cSeg._blipsByTxid.get(liveChild);
        assert(bPar && bCh && bPar._orderSeq < bCh._orderSeq,
            `40f: mid-snapshot harvest dropped orderSeq! parent=${bPar && bPar._orderSeq} >= child=${bCh && bCh._orderSeq}`);
        assert(bPar.gridX < bCh.gridX || (bPar.gridX === bCh.gridX && bPar.stackY < bCh.stackY),
            `40f: mid-snapshot harvest inverted parent/child on carry!`);

        // Hidden-tab drain straddling _txBatchQueue -> _hiddenTxMap in same second
        const visParent = 'fc' + '1'.padStart(62, '0');
        const hidChild = '02' + '2'.padStart(62, '0');
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: visParent, first_seen: nowSec + 5 }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [visParent, nowSec + 5, 200, 180, 50000, 0, '', 0] }));
        document.hidden = true;
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: hidChild, first_seen: nowSec + 5 }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [hidChild, nowSec + 5, 200, 180, 50000, 0, '', 0] }));
        document.hidden = false;
        const dStart = s.virtualX + 5;
        s.virtualX = dStart + 50;
        sse.drainHiddenTxsAcrossGap(dStart, s.virtualX - 5, nowSec + 2, nowSec + 10);
        const bp2 = cSeg._blipsByTxid.get(visParent);
        const bc2 = cSeg._blipsByTxid.get(hidChild);
        assert(bp2 && bc2 && bp2._orderSeq < bc2._orderSeq,
            `40f: hidden drain inverted _txBatchQueue vs _hiddenTxMap! parent=${bp2 && bp2._orderSeq} >= child=${bc2 && bc2._orderSeq}`);
    }

    // 40g. Staged visible resync shifted mid-staging + postPendingBuckets on height=900 + incremental resync compaction
    {
        resetState({
            virtualX: 3000, zoom: 1.5, width: 1440, height: 900,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 60,
        });
        const s = state.getState();
        const preFlat = timeline.createFlatlineSegment(0, 2000);
        const midBlk = timeline.createBlockSegment({
            hash: 'd3'.repeat(32), height: 979820, timestamp: nowSec - 60,
            tx_count: 2000, total_fees: 2000000, size: 1000000, weight: 3000000, inter_block_seconds: 600,
        }, 2000);
        const liveSeg = timeline.createFlatlineSegment(midBlk.x_end, null);
        s.timeline = [preFlat, midBlk, liveSeg];
        s.virtualX = midBlk.x_end + 100;

        // Trigger heavy visible staged resync (> 4,000 txs)
        const stageTups = [];
        for (let i = 0; i < 4500; i++) {
            stageTups.push([txid(950000 + i), nowSec - 60 + Math.floor(i / 80), 200, 180, 50000, 0, '', 0]);
        }
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: stageTups, recent_blocks: [], pending_blocks: [],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), true);
        // After chunk 0, compress preFlat (shifting liveSeg left by ~1900px) and receive a live tx
        sse.compressSealedFlatline(s, preFlat, 1, 600);
        const midLiveId = txid(959999);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: midLiveId, first_seen: nowSec + 1 }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [midLiveId, nowSec + 1, 200, 180, 50000, 0, '', 0] }));
        sse.flushTxBatch(Date.now() + 200);
        drainRafs();

        const liveMidB = liveSeg._blipsByTxid.get(midLiveId);
        const lastSnapB = liveSeg._blipsByTxid.get(stageTups[stageTups.length - 1][0]);
        assert(liveMidB && lastSnapB, '40g: missing staged or live carry-over brick');
        assert(liveMidB.gridX > lastSnapB.gridX,
            `40g: mid-stage shift caused live carry-over (${liveMidB.gridX}) to overlap snapshot tail (${lastSnapB.gridX})!`);
        assert(liveMidB.gridX - lastSnapB.gridX <= 15,
            `40g: mid-stage shift left dead void between snapshot (${lastSnapB.gridX}) and live (${liveMidB.gridX})!`);
        assert(liveSeg._snapshotTailX === lastSnapB.gridX || Math.abs(liveSeg._snapshotTailX - lastSnapB.gridX) <= 5,
            `40g: stale _snapshotTailX=${liveSeg._snapshotTailX} vs rightmost brick ${lastSnapB.gridX}`);

        // postPendingBuckets on height=900 (maxStack=315) must stay organically bounded <= 185px
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 900,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 60,
        });
        const sPP = state.getState();
        const ppTups = [[txid(961000), nowSec - 50, 200, 180, 50000, 0, '', 1]];
        for (let i = 0; i < 120; i++) {
            ppTups.push([txid(962000 + i), nowSec - 10 + Math.floor(i / 20), 500, 500, 50000, 0, '', 20 + i]);
        }
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: ppTups, recent_blocks: [],
            pending_blocks: [{ hash: 'd4'.repeat(32), observed_at: nowSec - 20, observed_order: 10 }],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        drainRafs();
        const postSegPP = sPP.timeline[sPP.timeline.length - 1];
        const maxPPH = Math.max(0, ...Object.values(postSegPP._colHeights));
        assert(maxPPH <= 185, `40g: postPendingBuckets packed rectangular wall! maxH=${maxPPH.toFixed(1)}px`);

        // Incremental resync compacting virtualX clamps stale _snapshotTailX
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 60,
        });
        const sInc = state.getState();
        const incTups = [];
        for (let i = 0; i < 600; i++) {
            incTups.push([txid(970000 + i), nowSec - 60 + Math.floor(i / 15), 200, 180, 50000, 0, '', 0]);
        }
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: incTups, recent_blocks: [], pending_blocks: [],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        drainRafs();
        const incSeg = sInc.timeline[sInc.timeline.length - 1];
        // Evict right half, advance virtualX to create empty gap, then incremental resync with 10 new txs
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_remove', txids: incTups.slice(300).map((t) => t[0]) }));
        sInc.virtualX += 300;
        const incSurviving = incTups.slice(0, 300);
        for (let i = 0; i < 10; i++) {
            incSurviving.push([txid(975000 + i), nowSec + i, 200, 180, 50000, 0, '', 0]);
        }
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: incSurviving, recent_blocks: [], pending_blocks: [],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), true);
        assert(incSeg._snapshotTailX === undefined || incSeg._snapshotTailX <= sInc.virtualX,
            `40g: incremental resync compaction left stale _snapshotTailX=${incSeg._snapshotTailX} > virtualX=${sInc.virtualX}`);

        // Small incremental resync (!usePlannedCols) with leading old (>300s) tx must not pin recent 60s tx to headGx
        resetState({
            virtualX: 1000, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 300,
        });
        const sInc2 = state.getState();
        const segInc2 = sInc2.timeline[0];
        segInc2.x_start = 0;
        const anchorTx = txid(976000);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: anchorTx, first_seen: nowSec - 2 }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [anchorTx, nowSec - 2, 200, 180, 50000, 0, '', 0] }));
        sse.flushTxBatch(Date.now() + 200);
        const oldIncTx = txid(976001);
        const recIncTx = txid(976002);
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: [
                [oldIncTx, nowSec - 600, 200, 180, 50000, 0, '', 0],
                [recIncTx, nowSec - 60, 200, 180, 50000, 0, '', 0],
                [anchorTx, nowSec - 2, 200, 180, 50000, 0, '', 0],
            ],
            recent_blocks: [], pending_blocks: [], recent_confirmations: [],
            coverage: { status: 'complete' },
        }), true);
        const bOldInc = segInc2._blipsByTxid.get(oldIncTx);
        const bRecInc = segInc2._blipsByTxid.get(recIncTx);
        assert(bOldInc && bRecInc && bOldInc.gridX <= bRecInc.gridX && bRecInc.gridX <= 800,
            `40g: leading old tx pinned recent 60s tx to head! old=${bOldInc && bOldInc.gridX}, rec=${bRecInc && bRecInc.gridX}`);
    }

    // 40h. Overnight hidden/occluded drain (9h backlog + mostly-mined 23m interval + fresh 6m tail)
    //      must not carve a multi-thousand-pixel desert or sharp blue cliff, AND stalled pre-block
    //      txs in _txBatchQueue/_pendingAdds must fold into carried leftovers on block arrival / wake.
    {
        resetState({
            virtualX: 1000, zoom: 0.1, width: 1800, height: 900,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 369,
        });
        const sDes = state.getState();
        const segDes = sDes.timeline[0];
        segDes.x_start = 0;
        const oldIds = [];
        for (let i = 0; i < 6000; i++) {
            const id = txid(980000 + i);
            oldIds.push(id);
            sDes._txBatchQueue.set(id, { txid: id, first_seen: nowSec - 30000 + i * 4, fee: 100, vsize: 180, value: 10000, flags: 0, op_return_text: '' });
        }
        for (let i = 0; i < 8; i++) {
            const id = txid(987000 + i);
            sDes._txBatchQueue.set(id, { txid: id, first_seen: nowSec - 1750 + i * 170, fee: 100, vsize: 180, value: 10000, flags: 0, op_return_text: '' });
        }
        const freshIds = [];
        for (let i = 0; i < 600; i++) {
            const id = txid(988000 + i);
            freshIds.push(id);
            sDes._txBatchQueue.set(id, { txid: id, first_seen: nowSec - 360 + Math.floor(i * 0.6), fee: 400, vsize: 180, value: 50000, flags: 0, op_return_text: '' });
        }
        const rawVolPx = Math.ceil(sDes._txBatchQueue.size / 8) * 5;
        sDes.virtualX = 1000 + rawVolPx;
        sse.drainHiddenTxsAcrossGap(1000, sDes.virtualX - 5, nowSec - 32400, nowSec);

        const dXs = Object.keys(segDes._colHeights).map(Number).sort((a, b) => a - b);
        let dMaxGap = 0;
        let dMaxH = 0;
        for (let i = 0; i < dXs.length; i++) {
            if (segDes._colHeights[dXs[i]] > dMaxH) dMaxH = segDes._colHeights[dXs[i]];
            if (i > 0) dMaxGap = Math.max(dMaxGap, dXs[i] - dXs[i - 1] - 5);
        }
        const oldEnd = segDes._blipsByTxid.get(oldIds[oldIds.length - 1]).gridX;
        const freshStart = segDes._blipsByTxid.get(freshIds[0]).gridX;
        assert(dMaxGap === 0, `40h: overnight drain left empty desert gap=${dMaxGap}px`);
        assert(freshStart - oldEnd <= 25, `40h: overnight drain split old/fresh across desert (${oldEnd} -> ${freshStart})`);
        assert(dMaxH <= 180, `40h: overnight drain exceeded cap! maxH=${dMaxH.toFixed(1)}px`);
        assert(sDes.virtualX <= dXs[dXs.length - 1] + 10,
            `40h: virtualX (${sDes.virtualX}) left uncompacted void past rightmost brick (${dXs[dXs.length - 1]})`);

        // Stalled screen-off rAF (>5s old lastFrameTime): live block folds pre-block _txBatchQueue txs into carry
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 600,
            lastFrameTime: (Date.now() / 1000) - 120,
        });
        const sStall = state.getState();
        const stalledPreId = txid(989001);
        const stalledPostId = txid(989002);
        sStall._txBatchQueue.set(stalledPreId, { txid: stalledPreId, first_seen: nowSec - 300, fee: 200, vsize: 180, value: 10000, flags: 0, op_return_text: '' });
        sStall._txBatchQueue.set(stalledPostId, { txid: stalledPostId, first_seen: nowSec + 5, fee: 400, vsize: 180, value: 10000, flags: 0, op_return_text: '' });
        const H_STALL = 'd5'.repeat(32);
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'block_details', hash: H_STALL, height: 979830, timestamp: nowSec,
            tx_count: 100, total_fees: 100000, size: 100000, weight: 400000, observed_at: nowSec,
        }));
        drainRafs();
        const stallSeg = sStall.timeline[sStall.timeline.length - 1];
        assert(stallSeg._blipsByTxid.has(stalledPreId) && !sStall._txBatchQueue.has(stalledPreId),
            '40h: stalled rAF block arrival must fold pre-block _txBatchQueue tx into carried leftovers');
        assert(sStall._txBatchQueue.has(stalledPostId),
            '40h: post-block tx must stay queued in _txBatchQueue');

        // Hidden tab wake-up with newQueued > 0 partitions pre-block txs from _txBatchQueue & _pendingAdds too
        resetState({
            virtualX: 500, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 600,
        });
        const sWake = state.getState();
        const qPreId = txid(989101);
        const pPreId = txid(989102);
        const postHidId = txid(989103);
        sWake._txBatchQueue.set(qPreId, { txid: qPreId, first_seen: nowSec - 300, fee: 200, vsize: 180, value: 10000, flags: 0, op_return_text: '' });
        sWake._pendingAdds.set(pPreId, { tx: { txid: pPreId, first_seen: nowSec - 250, fee: null, vsize: null, value: null, flags: 0, op_return_text: '' }, queuedAtMs: Date.now() });
        document.hidden = true;
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: postHidId, first_seen: nowSec - 30 }));
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'block_details', hash: 'd6'.repeat(32), height: 979831, timestamp: nowSec - 60,
            tx_count: 100, total_fees: 100000, size: 100000, weight: 400000, observed_at: nowSec - 60,
        }));
        document.hidden = false;
        window._hbRecoverTimeline(600);
        const wakeSeg = sWake.timeline[sWake.timeline.length - 1];
        const bQPre = wakeSeg._blipsByTxid.get(qPreId);
        const bPPre = wakeSeg._blipsByTxid.get(pPreId);
        const bPostH = wakeSeg._blipsByTxid.get(postHidId);
        assert(bQPre && bPPre && bPostH && bQPre.gridX <= wakeSeg._carryEndX && bPPre.gridX <= wakeSeg._carryEndX,
            `40h: pre-block _txBatchQueue/_pendingAdds txs must land inside carried backlog (<= ${wakeSeg._carryEndX}), got q=${bQPre && bQPre.gridX}, p=${bPPre && bPPre.gridX}`);
        assert(bPostH.gridX > wakeSeg._carryEndX,
            `40h: post-block hidden tx must land right of carried backlog (> ${wakeSeg._carryEndX}), got ${bPostH.gridX}`);

        // 4m post-block hidden-tab wake with bursty 1s clumps (Screenshot 1 repro):
        // must produce continuous organic skyline with zero barcode comb gaps.
        resetState({
            virtualX: 500, zoom: 1.3, width: 1800, height: 900,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 600,
        });
        const sComb = state.getState();
        document.hidden = true;
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'block_details', hash: 'd7'.repeat(32), height: 979832, timestamp: nowSec - 241,
            tx_count: 2500, total_fees: 2000000, size: 1200000, weight: 3500000, observed_at: nowSec - 241,
        }));
        // 770 bursty post-block txs: 10 txs every 3rd second across 231s (would barcode-comb in sparse-time)
        const combIds = [];
        for (let b = 0; b < 77; b++) {
            const ts = nowSec - 240 + b * 3;
            for (let k = 0; k < 10; k++) {
                const cid = txid(989200 + b * 10 + k);
                combIds.push(cid);
                sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: cid, first_seen: ts }));
                sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [cid, ts, 300, 180, 50000, 0, '', 0] }));
            }
        }
        document.hidden = false;
        window._hbRecoverTimeline(300);
        const combSeg = sComb.timeline[sComb.timeline.length - 1];
        const combXs = Array.from(new Set(combIds.map((id) => combSeg._blipsByTxid.get(id).gridX))).sort((a, b) => a - b);
        let combMaxGap = 0;
        for (let ci = 1; ci < combXs.length; ci++) {
            combMaxGap = Math.max(combMaxGap, combXs[ci] - combXs[ci - 1] - 5);
        }
        assert(combMaxGap === 0, `40h: 4m post-block hidden wake produced barcode comb! maxGap=${combMaxGap}px across ${combXs.length} cols`);

        // Live same-second burst cascading drop animation: bricks sharing a column
        // stagger their drop timestamps monotonically bottom-to-top instead of falling glued together.
        const liveNow = Math.floor(Date.now() / 1000);
        const cascIds = [];
        for (let k = 0; k < 6; k++) {
            const id = txid(991000 + k);
            cascIds.push(id);
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: liveNow }));
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, liveNow, 300, 180, 50000, 0, '', 0] }));
        }
        sse.flushTxBatch(Date.now() + 200);
        for (let k = 1; k < cascIds.length; k++) {
            const pB = combSeg._blipsByTxid.get(cascIds[k - 1]);
            const cB = combSeg._blipsByTxid.get(cascIds[k]);
            assert(pB && cB && pB.gridX === cB.gridX, `40h: live calm burst should share head column`);
            assert(cB.timestamp > pB.timestamp + 0.02,
                `40h: same-column live bricks fell glued together (${pB.timestamp} vs ${cB.timestamp})`);
        }
    }

    // 40i. Live 60fps burst with mixed aged/rebroadcast low-fee txs + extreme flood (>=160)
    //      must NEVER spill backward onto older columns behind the live tip (repro of #980,537).
    {
        const nowLive = Math.floor(Date.now() / 1000);
        resetState({
            virtualX: 700, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowLive - 94,
            _lastRawFrameDt: 0.016,
        });
        const sTip = state.getState();
        const segTip = sTip.timeline[0];
        segTip.x_start = 0;
        // Pre-populate older columns 500..695 with ~40px green/orange stacks (plenty of room below cap).
        const preHeights = {};
        for (let gx = 500; gx < 700; gx += 5) {
            segTip._colHeights[gx] = 40;
            preHeights[gx] = 40;
        }
        // Enqueue 240 live cobalt-blue txs: half 8s old (ageSec > 2.5), quarter 120s old (> 30s rebroadcast),
        // quarter fresh, exceeding the 160-tx flood threshold.
        const burstIds = [];
        for (let k = 0; k < 240; k++) {
            const id = txid(992000 + k);
            burstIds.push(id);
            const fs = k < 120 ? (nowLive - 8) : (k < 180 ? (nowLive - 120) : nowLive);
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: fs }));
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, fs, 200, 400, 50000, 0, '', 0] }));
        }
        const dt = 1 / 60;
        for (let f = 0; f < 600 && sTip._txBatchQueue.size > 0; f++) {
            sTip.virtualX += dt * render.computeLiveAdvanceRate(sTip, segTip);
            sse.flushTxBatch();
        }
        assert(sTip._txBatchQueue.size === 0, `40i: live burst queue did not drain (${sTip._txBatchQueue.size} left)`);
        // 1. Every older column 500..695 must remain 100% untouched (zero backward spillover).
        for (let gx = 500; gx < 700; gx += 5) {
            assert(segTip._colHeights[gx] === preHeights[gx],
                `40i: live burst spilled backward onto older col ${gx}! was ${preHeights[gx]}px, now ${segTip._colHeights[gx]}px`);
        }
        // 2. All 240 new bricks must land strictly >= 700 in strict chronological order with animated drops.
        let maxNewH = 0;
        for (let k = 0; k < burstIds.length; k++) {
            const b = segTip._blipsByTxid.get(burstIds[k]);
            assert(b && b.gridX >= 700, `40i: brick ${k} landed behind live tip at ${b && b.gridX}`);
            assert(b.isDrop === true, `40i: live brick ${k} lost drop animation`);
            const ch = segTip._colHeights[b.gridX] || 0;
            if (ch > maxNewH) maxNewH = ch;
            if (k > 0) {
                const prev = segTip._blipsByTxid.get(burstIds[k - 1]);
                assert(prev.gridX < b.gridX || (prev.gridX === b.gridX && prev.stackY < b.stackY),
                    `40i: live flood inverted order at ${k - 1}->${k}: (${prev.gridX},${prev.stackY}) vs (${b.gridX},${b.stackY})`);
            }
        }
        assert(maxNewH <= 155 && maxNewH >= 100,
            `40i: live burst peak height should sit cleanly in [100, 155]px, got ${maxNewH.toFixed(1)}px`);
    }

    // 40j. Calibrated Option A live-vs-refresh parity: zero 3-col seam moat after
    //      snapshot or post-block carry, and realistic 5.5 tx/s with 2s gossip pauses
    //      packs smoothly to ~50-75px/col with zero empty-column gaps.
    {
        const t0 = Math.floor(Date.now() / 1000);
        resetState({
            virtualX: 50, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: t0 - 30,
            _lastRawFrameDt: 0.016,
        });
        const sEq = state.getState();
        // Install 2,000-tx snapshot (volumeWidth >> timeWidth) so snapshot sits cleanly at ~65px/col.
        const snapTups = [];
        for (let k = 0; k < 2000; k++) {
            snapTups.push([txid(993000 + k), t0 - 300 + Math.floor(k / 7), 300, 260, 50000, 0, '', k + 1]);
        }
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: snapTups, recent_blocks: [], pending_blocks: [],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        drainRafs();
        const segEq = sEq.timeline[sEq.timeline.length - 1];
        const snapTail = segEq._snapshotTailX;
        assert(typeof snapTail === 'number', '40j: expected _snapshotTailX after snapshot');

        // Stream 40 seconds of realistic 5.5 tx/s arriving in 2-second gossip pulses (11 txs every 2s).
        const liveIds = [];
        const dt = 1 / 60;
        let smoothed = 0;
        for (let f = 0; f < 60 * 40; f++) {
            const targetRate = render.computeLiveAdvanceRate(sEq, segEq);
            smoothed = smoothed > 0 ? (smoothed + (targetRate - smoothed) * Math.min(1, dt * 2.5)) : targetRate;
            sEq.virtualX += dt * smoothed;
            if (f % 120 === 0) {
                const secNow = t0 + Math.floor(f / 60);
                for (let p = 0; p < 11; p++) {
                    const id = txid(995500 + liveIds.length);
                    liveIds.push(id);
                    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: secNow }));
                    sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, secNow, 300, 260, 50000, 0, '', 0] }));
                }
            }
            sse.flushTxBatch();
        }
        const firstLiveB = segEq._blipsByTxid.get(liveIds[0]);
        assert(firstLiveB && firstLiveB.gridX === snapTail + 5,
            `40j: first live brick left moat after snapshot! expected ${snapTail + 5}, got ${firstLiveB && firstLiveB.gridX}`);
        const liveColXs = Array.from(new Set(liveIds.map((id) => segEq._blipsByTxid.get(id).gridX))).sort((a, b) => a - b);
        let maxLiveGap = 0;
        for (let ci = 1; ci < liveColXs.length; ci++) {
            maxLiveGap = Math.max(maxLiveGap, liveColXs[ci] - liveColXs[ci - 1] - 5);
        }
        const avgLiveH = liveColXs.reduce((sum, gx) => sum + (segEq._colHeights[gx] || 0), 0) / liveColXs.length;
        assert(maxLiveGap === 0, `40j: 2s gossip pauses carved empty gap live! maxGap=${maxLiveGap}px`);
        assert(avgLiveH >= 48 && avgLiveH <= 85,
            `40j: live 5.5 tx/s density should match ~65px snapshot target ([48, 85]px), got ${avgLiveH.toFixed(1)}px`);

        // Mine a block and verify post-block carry ALSO joins live flush at _carryEndX + 5 (zero 3-col moat).
        const H_FLUSH = 'e9'.repeat(32);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: H_FLUSH, observed_at: t0 + 45 }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_inclusion', hash: H_FLUSH, height: 980600, confirmed_txids: snapTups.slice(0, 100).map((t) => t[0]) }));
        sse.hbV2ApplyEffect(JSON.stringify({
            type: 'block_details', hash: H_FLUSH, height: 980600, timestamp: t0 + 45,
            tx_count: 2500, total_fees: 2000000, size: 1200000, weight: 3500000, observed_at: t0 + 45,
        }));
        drainRafs();
        const postSeg = sEq.timeline[sEq.timeline.length - 1];
        const postLiveId = txid(996999);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: postLiveId, first_seen: t0 + 46 }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [postLiveId, t0 + 46, 300, 260, 50000, 0, '', 0] }));
        sse.flushTxBatch();
        const postLiveB = postSeg._blipsByTxid.get(postLiveId);
        assert(postLiveB && postLiveB.gridX === postSeg._carryEndX + 5,
            `40j: first post-block live brick left moat after carry! expected ${postSeg._carryEndX + 5}, got ${postLiveB && postLiveB.gridX}`);

        // Hidden tab (no block) at 4.0 tx/s for 10m (2,400 txs, #980,538 repro) must match
        // ~48-75px/col snapshot/live density instead of dropping into a ~25px flat shelf.
        const preHidEndX = postLiveB.gridX;
        document.hidden = true;
        const hidIds = [];
        for (let k = 0; k < 2400; k++) {
            const hid = txid(997000 + k);
            hidIds.push(hid);
            const hts = t0 + 50 + Math.floor(k / 4);
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: hid, first_seen: hts }));
            sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [hid, hts, 220, 200, 50000, 0, '', 0] }));
        }
        document.hidden = false;
        window._hbRecoverTimeline(600);
        const hidCols = Array.from(new Set(hidIds.map((id) => postSeg._blipsByTxid.get(id).gridX))).sort((a, b) => a - b);
        const avgHidH = hidCols.reduce((sum, gx) => sum + (postSeg._colHeights[gx] || 0), 0) / hidCols.length;
        assert(hidCols[0] === preHidEndX + 5,
            `40j: hidden catch-up left gap after live tip! expected ${preHidEndX + 5}, got ${hidCols[0]}`);
        assert(avgHidH >= 45 && avgHidH <= 85,
            `40j: no-block hidden catch-up dropped into low shelf! avgH=${avgHidH.toFixed(1)}px across ${hidCols.length} cols`);
    }
});

runScenario('41. Next-Block Projection exact integer parity, AND spotlight composition, stepping, and zero-invalidation LOD', () => {
    const nowSec = Math.floor(Date.now() / 1000);
    const s = resetState({ virtualX: 800, width: 1000, height: 500, zoom: 1.0, viewOffset: 0 });
    const seg = s.timeline[0];
    seg.x_start = 0;

    const idHigh = txid(41001);      // 10.0 sat/vB -> likely_in
    const idCpfp = txid(41002);      // 0.5 sat/vB package parent in included_exceptions -> likely_in_cpfp
    const idBlocked = txid(41003);   // 10.0 sat/vB package child in excluded_exceptions -> later_blocked
    const idFloor = txid(41004);     // exact 2.5 sat/vB contested floor -> contested_floor
    const idLow = txid(41005);       // 2.49 sat/vB -> later
    const idSubVbyteWin = txid(41006); // standalone in included_exceptions -> likely_in (NOT via_cpfp!)
    const idTailSkip = txid(41007);  // standalone in excluded_exceptions -> later (NOT blocked_by_parent!)
    const idWhaleBig = txid(41008);  // > 9e9 sat fee exercising BigInt fallback -> likely_in

    const bHigh = sse.buildBlip({ txid: idHigh, fee: 2000, vsize: 200, value: 100000, first_seen: nowSec - 50, flags: (1 << 7) | (1 << 9) }, 100, 100, 0, nowSec - 50, false);
    const bCpfp = sse.buildBlip({ txid: idCpfp, fee: 100, vsize: 200, value: 100000, first_seen: nowSec - 45, flags: timeline.TX_PACKAGE | timeline.TX_PACKAGE_CPFP | (1 << 9) }, 140, 140, 0, nowSec - 45, false);
    const bBlocked = sse.buildBlip({ txid: idBlocked, fee: 2000, vsize: 200, value: 100000, first_seen: nowSec - 40, flags: timeline.TX_PACKAGE | (1 << 9) }, 180, 180, 0, nowSec - 40, false);
    const bFloor = sse.buildBlip({ txid: idFloor, fee: 250, vsize: 100, value: 100000, first_seen: nowSec - 35, flags: 1 << 9 }, 220, 220, 0, nowSec - 35, false);
    const bLow = sse.buildBlip({ txid: idLow, fee: 249, vsize: 100, value: 100000, first_seen: nowSec - 30, flags: 1 << 9 }, 260, 260, 0, nowSec - 30, false);
    const bSubWin = sse.buildBlip({ txid: idSubVbyteWin, fee: 249, vsize: 100, value: 100000, first_seen: nowSec - 25, flags: 1 << 9 }, 300, 300, 0, nowSec - 25, false);
    const bTailSkip = sse.buildBlip({ txid: idTailSkip, fee: 251, vsize: 100, value: 100000, first_seen: nowSec - 20, flags: 1 << 9 }, 340, 340, 0, nowSec - 20, false);
    const bWhaleBig = sse.buildBlip({ txid: idWhaleBig, fee: 12000000001, vsize: 200, value: 50000000000, first_seen: nowSec - 15, flags: 1 << 0 }, 380, 380, 0, nowSec - 15, false);

    for (const b of [bHigh, bCpfp, bBlocked, bFloor, bLow, bSubWin, bTailSkip, bWhaleBig]) {
        sse.registerBlipInSeg(seg, b);
    }

    // Build initial LOD summary before projection arrives to verify zero invalidation on tick.
    const colHigh = seg._colBlips.get(100);
    const colFloor = seg._colBlips.get(220);
    const colLow = seg._colBlips.get(260);
    const fills = [];
    const strokes = [];
    let curFill = '';
    let curStroke = '';
    let curRects = [];
    const spyCtx = {
        save() {}, restore() {}, moveTo() {}, lineTo() {}, closePath() {},
        fillRect(x, y, w, h) { fills.push({ style: curFill, count: 1 }); },
        setLineDash() {}, createLinearGradient() { return { addColorStop() {} }; },
        beginPath() { curRects = []; },
        rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
        fill() { if (curRects.length > 0) fills.push({ style: curFill, count: curRects.length }); },
        stroke() { if (curRects.length > 0) strokes.push({ style: curStroke, count: curRects.length }); },
        get fillStyle() { return curFill; }, set fillStyle(v) { curFill = v; },
        get strokeStyle() { return curStroke; }, set strokeStyle(v) { curStroke = v; },
        set lineWidth(_) {},
        strokeRect() {},
    };
    render.drawFlatlineBlipsLOD(spyCtx, seg, 0, 800, 300, 0.2, nowSec);
    const cachedLodHigh = colHigh._lod;
    const cachedLodLow = colLow._lod;
    assert(cachedLodHigh && cachedLodLow, 'LOD summaries must exist before projection update');

    // Deliver NextBlockUpdated via hbV2ApplyEffect (matches Rust ApplyEffect::NextBlockUpdated JSON).
    const rawProj = {
        generation: 1,
        computed_at: nowSec,
        package_aware: true,
        is_full_block: true,
        cutoff_fee: 500,
        cutoff_vsize: 200, // exact 2.5 sat/vB
        cutoff_contested: true,
        tied_at_cutoff_count: 10,
        tied_slots_remaining_vb: 500,
        projected_tx_count: 4,
        projected_vbytes: 700,
        projected_weight: 2800,
        projected_total_fees: 12000002349,
        median_fee_rate_x100: 250,
        cpfp_rescued_count: 1,
        parent_blocked_count: 1,
        included_exceptions: [projection.exceptionKey(idCpfp)],
        included_tail_exceptions: [projection.exceptionKey(idSubVbyteWin)],
        excluded_exceptions: [projection.exceptionKey(idBlocked)],
        excluded_tail_exceptions: [projection.exceptionKey(idTailSkip)],
        exceptions_truncated: false,
        recent_match_bps: 9850,
        recent_match_blocks: 6,
    };
    sse.hbV2ApplyEffect(JSON.stringify({ type: 'next_block_updated', projection: rawProj }));

    // Zero-GC LOD check: projection tick MUST NOT invalidate col._lod!
    assert(colHigh._lod === cachedLodHigh && colLow._lod === cachedLodLow,
        'next_block_updated must not invalidate cached col._lod summaries');

    const proj = projection.getNextBlockProjection(s);
    assert(proj && proj.generation === 1, 'compiled NextBlockProjection must install on state');
    assert(projection.classifyBlipNextBlock(bHigh, proj) === 'likely_in', 'high-fee tx -> likely_in');
    assert(projection.classifyBlipNextBlock(bCpfp, proj) === 'likely_in_cpfp', 'CPFP parent exception -> likely_in_cpfp');
    assert(projection.classifyBlipNextBlock(bSubWin, proj) === 'likely_in', 'standalone included exception must NOT claim via_cpfp');
    assert(projection.classifyBlipNextBlock(bBlocked, proj) === 'later_blocked', 'package excluded exception -> later_blocked');
    assert(projection.classifyBlipNextBlock(bTailSkip, proj) === 'later', 'standalone excluded exception must NOT claim blocked_by_parent');
    assert(projection.classifyBlipNextBlock(bFloor, proj) === 'contested_floor', 'exact 250/100 == 500/200 tie -> contested_floor');
    assert(projection.classifyBlipNextBlock(bLow, proj) === 'later', '249/100 < 500/200 -> later');
    assert(projection.classifyBlipNextBlock(bWhaleBig, proj) === 'likely_in', 'BigInt fallback for >9e9 sat fee -> likely_in');
    assert(projection.classifyBlipNextBlock({ txid: 'nan', fee: NaN, vsize: 100, feePending: false }, proj) === 'pending',
        'non-finite fee must classify safely as pending without BigInt RangeError');
    assert(projection.classifyBlipNextBlock({ txid: 'inf', fee: Infinity, vsize: 100, feePending: false }, proj) === 'pending',
        'infinite fee must classify safely as pending without BigInt RangeError');

    // AND composition with Fee Bands and X-Ray
    const band4 = 1 << 4; // 5-15 sat/vB (bHigh + bBlocked)
    assert(timeline.blipMatchesSpotlight(bHigh, band4, 0, true, proj), 'Next Block + band 4 matches bHigh');
    assert(!timeline.blipMatchesSpotlight(bBlocked, band4, 0, true, proj), 'Next Block + band 4 excludes parent-blocked bBlocked');
    assert(timeline.blipMatchesSpotlight(bCpfp, 0, 1 << 11, true, proj), 'Next Block + Packages matches CPFP parent');
    assert(!timeline.blipMatchesSpotlight(bBlocked, 0, 1 << 11, true, proj), 'Next Block + Packages excludes blocked child');

    // Window bridge + stepping + LOD 3-tier alpha check
    window.hbV2SetSpotlightFilter(0, 0, true);
    assert(s._spotlightNextBlock === true, 'hbV2SetSpotlightFilter sets _spotlightNextBlock');
    const step1 = JSON.parse(sse.hbV2StepSpotlight(1));
    assert(step1.txid === idHigh && step1.index === 1 && step1.total === 5,
        `expected 5 Next Block matches (high, cpfp, floor, subWin, whaleBig), got ${JSON.stringify(step1)}`);

    fills.length = 0;
    strokes.length = 0;
    render.drawFlatlineBlipsLOD(spyCtx, seg, 0, 800, 300, 0.2, nowSec);
    assert(colFloor._lod && colFloor._lod.maxFeeRate === 2.5, 'col._lod caches immutable maxFeeRate');
    assert(fills.some((f) => f.style.includes('1.00)')), 'LOD Next Block draws bright LikelyIn tier');
    assert(fills.some((f) => f.style.includes('0.58)')), 'LOD Next Block draws medium ContestedAtFloor tier');
    assert(fills.some((f) => f.style.includes('0.10)')), 'LOD Next Block draws dimmed LaterBlock tier');
    assert(strokes.some((st) => st.style.includes('247, 147, 26')), 'sparse Next Block spotlight draws amber beacon halos');

    window.hbV2SetSpotlightFilter(0, 0, false);

    // Resyncing to a snapshot that omits `next_block` (`None` on server) MUST clear stale projection.
    sse.hbV2InstallSnapshot(JSON.stringify({
        transactions: [], recent_blocks: [], pending_blocks: [],
        recent_confirmations: [], coverage: { status: 'complete' },
    }), true);
    assert(projection.getNextBlockProjection(s) === null,
        'snapshot omitting next_block must clear stale _nextBlockProjection');
});

runScenario('42. Crisp integer physical-pixel pitch snapping, zero-Moire settled grid lock, and gesture yield', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 42a. Unified (M, K) pitch snapping across 1x, 1.25x, 2x, 3x displays + macro octaves + floor/ceil modes
    {
        const s055 = timeline.snapZoomToPhysicalPitch(0.55, 1, 'nearest');
        assert(s055 && s055.group === 1 && s055.pitch === 3 && Math.abs(s055.zoom - 0.60) < 1e-9,
            `1x 0.55x should snap to (M=1, K=3, 0.60x), got ${JSON.stringify(s055)}`);
        const s072 = timeline.snapZoomToPhysicalPitch(0.72, 1, 'nearest');
        assert(s072 && s072.group === 1 && s072.pitch === 4 && Math.abs(s072.zoom - 0.80) < 1e-9,
            `1x 0.72x should snap to (M=1, K=4, 0.80x), got ${JSON.stringify(s072)}`);
        const s045 = timeline.snapZoomToPhysicalPitch(0.45, 1, 'nearest');
        assert(s045 && s045.group === 1 && s045.pitch === 2 && Math.abs(s045.zoom - 0.40) < 1e-9,
            `1x 0.45x (physCol=2.25) should snap to (M=1, K=2, 0.40x), got ${JSON.stringify(s045)}`);
        const s300 = timeline.snapZoomToPhysicalPitch(3.0, 1, 'nearest');
        assert(s300 && s300.group === 1 && s300.pitch === 15 && Math.abs(s300.zoom - 3.0) < 1e-9,
            `1x 3.0x (physCol=15) should snap uncapped to K=15, got ${JSON.stringify(s300)}`);
        const s031 = timeline.snapZoomToPhysicalPitch(0.31, 1, 'nearest');
        assert(s031 && s031.group === 2 && s031.pitch === 3 && Math.abs(s031.zoom - 0.30) < 1e-9,
            `1x 0.31x should snap to macro octave (M=2, K=3, 0.30x), got ${JSON.stringify(s031)}`);

        const sFloor = timeline.snapZoomToPhysicalPitch(0.78, 1, 'floor');
        assert(sFloor && sFloor.group === 1 && sFloor.pitch === 3 && Math.abs(sFloor.zoom - 0.60) < 1e-9,
            `1x floor(0.78x) should pick K=3 (0.60x) so Fit never clips, got ${JSON.stringify(sFloor)}`);
        const sCeil = timeline.snapZoomToPhysicalPitch(0.61, 1, 'ceil');
        assert(sCeil && sCeil.group === 1 && sCeil.pitch === 4 && Math.abs(sCeil.zoom - 0.80) < 1e-9,
            `1x ceil(0.61x) should pick K=4 (0.80x), got ${JSON.stringify(sCeil)}`);

        // 2x Retina & 3x Mobile & 1.25x scaled desktop
        const s2x = timeline.snapZoomToPhysicalPitch(0.38, 2, 'nearest');
        assert(s2x && s2x.group === 1 && s2x.pitch === 4 && Math.abs(s2x.zoom - 0.40) < 1e-9,
            `2x 0.38x should snap to K=4 (0.40x), got ${JSON.stringify(s2x)}`);
        const s2xLow = timeline.snapZoomToPhysicalPitch(0.24, 2, 'nearest');
        assert(s2xLow && s2xLow.group === 1 && s2xLow.pitch === 2 && Math.abs(s2xLow.zoom - 0.20) < 1e-9,
            `2x 0.24x (physCol=2.40) should snap to (M=1, K=2, 0.20x), got ${JSON.stringify(s2xLow)}`);
        const s3x = timeline.snapZoomToPhysicalPitch(0.34, 3, 'nearest');
        assert(s3x && s3x.group === 1 && s3x.pitch === 5 && Math.abs(s3x.zoom - (5 / 15)) < 1e-9,
            `3x 0.34x should snap to K=5 (0.333x), got ${JSON.stringify(s3x)}`);
        const s125 = timeline.snapZoomToPhysicalPitch(0.62, 1.25, 'nearest');
        assert(s125 && s125.group === 1 && s125.pitch === 4 && Math.abs(s125.zoom - 0.64) < 1e-9,
            `1.25x 0.62x should snap to K=4 (0.64x), got ${JSON.stringify(s125)}`);

        assert(timeline.crispPixelPitchForZoom(0.40, 1) === 2, '0.40x @ 1x -> K=2');
        assert(timeline.crispPixelPitchForZoom(0.60, 1) === 3, '0.60x @ 1x -> K=3');
        assert(timeline.crispPixelPitchForZoom(0.55, 1) === 0, '0.55x @ 1x -> 0 (not exact pitch)');
        assert(timeline.crispPixelPitchForZoom(1.60, 1) === 8, '1.60x @ 1x -> K=8');
        assert(timeline.crispPixelPitchForZoom(1.60, 2) === 16, '1.60x @ 2x -> K=16 (uncapped Retina lock)');
        assert(timeline.crispPixelPitchForZoom(0.40, 2) === 4, '0.40x @ 2x -> K=4');
        const latMac = timeline.crispLatticeForZoom(0.30, 1);
        assert(latMac && latMac.group === 2 && latMac.pitch === 3, '0.30x @ 1x -> macro (M=2, K=3)');
    }

    // 42b. Settled physical-pixel grid lock draws exact integer physical coords,
    //      exact K spacing (zero Moire), exact 1-phys-px H & V mortar seams, and
    //      yields cleanly while dragging or coasting on momentum.
    function captureBrickRects(s, seg, baseline) {
        const rects = [];
        let curRects = [];
        const spyCtx = {
            save() {}, restore() {}, moveTo() {}, lineTo() {}, closePath() {},
            fillRect() {}, strokeRect() {}, setLineDash() {},
            createLinearGradient() { return { addColorStop() {} }; },
            beginPath() { curRects = []; },
            rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            fill() { for (const r of curRects) rects.push(r); curRects = []; },
            stroke() { curRects = []; },
            fillStyle: '', strokeStyle: '', lineWidth: 1, shadowBlur: 0, shadowColor: '',
        };
        render.drawFlatlineSegment(spyCtx, seg, 400, 0, 400, baseline, '#2dd4bf', true, nowSec, 60, true);
        return rects;
    }

    for (const cfg of [
        { zoom: 0.60, dpr: 1, expectK: 3, expectWPhys: 2 },
        { zoom: 0.80, dpr: 1, expectK: 4, expectWPhys: 3 },
        { zoom: 0.40, dpr: 2, expectK: 4, expectWPhys: 3 },
    ]) {
        const s = resetState({
            virtualX: 400, width: 1000, height: 500,
            zoom: cfg.zoom, dpr: cfg.dpr, viewOffset: 13.37,
            _pixelGridPitch: cfg.expectK,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        for (let c = 0; c < 6; c++) {
            const gx = 100 + c * 5;
            for (let row = 0; row < 3; row++) {
                const b = sse.buildBlip({
                    txid: txid(42000 + c * 10 + row), fee: 500, vsize: 200,
                    value: 50000, first_seen: nowSec - 60, flags: 0,
                }, gx, gx, row * 3.2, nowSec - 60, false);
                b.brickH = 3.2;
                sse.registerBlipInSeg(seg, b);
            }
        }
        const rects = captureBrickRects(s, seg, 300.4);
        assert(rects.length === 18, `42b(${cfg.zoom}@${cfg.dpr}x): expected 18 bricks, got ${rects.length}`);
        for (const r of rects) {
            const px = r.x * cfg.dpr, py = r.y * cfg.dpr, pw = r.w * cfg.dpr, ph = r.h * cfg.dpr;
            assert(Math.abs(px - Math.round(px)) < 1e-6 && Math.abs(py - Math.round(py)) < 1e-6,
                `42b(${cfg.zoom}@${cfg.dpr}x): non-integer physical origin (${px}, ${py})`);
            assert(Math.abs(pw - cfg.expectWPhys) < 1e-6,
                `42b(${cfg.zoom}@${cfg.dpr}x): expected width ${cfg.expectWPhys} phys px, got ${pw}`);
            assert(Math.abs(ph - Math.round(ph)) < 1e-6 && ph >= 1,
                `42b(${cfg.zoom}@${cfg.dpr}x): non-integer physical height ${ph}`);
        }
        // Check column spacing (exact K phys px -> exact 1 phys px horizontal mortar)
        const uniqX = Array.from(new Set(rects.map((r) => Math.round(r.x * cfg.dpr)))).sort((a, b) => a - b);
        assert(uniqX.length === 6, `42b(${cfg.zoom}@${cfg.dpr}x): expected 6 columns, got ${uniqX.length}`);
        for (let i = 1; i < uniqX.length; i++) {
            assert(uniqX[i] - uniqX[i - 1] === cfg.expectK,
                `42b(${cfg.zoom}@${cfg.dpr}x): uneven pitch ${uniqX[i] - uniqX[i - 1]} !== ${cfg.expectK} (Moire!)`);
        }
        // Check vertical mortar seams inside first column (exact >= 1 phys px dark gap)
        const col0 = rects
            .filter((r) => Math.round(r.x * cfg.dpr) === uniqX[0])
            .sort((a, b) => b.y - a.y); // bottom-most first (highest y)
        assert(col0.length === 3, `42b: expected 3 stacked bricks in col 0`);
        for (let i = 1; i < col0.length; i++) {
            const lowerTopPhys = Math.round(col0[i - 1].y * cfg.dpr);
            const upperBotPhys = Math.round((col0[i].y + col0[i].h) * cfg.dpr);
            assert(lowerTopPhys - upperBotPhys >= 1,
                `42b(${cfg.zoom}@${cfg.dpr}x): vertical mortar collapsed (gap=${lowerTopPhys - upperBotPhys} phys px)`);
        }

        // Horizontal pan & momentum stay pixel-locked (no blur-on-drag pop!), while
        // active zoom gestures (_zoomAnimRaf / _pinching) yield cleanly to smooth zoom.
        if (cfg.zoom === 0.60 && cfg.dpr === 1) {
            s.isDragging = true;
            const dragRects = captureBrickRects(s, seg, 300.4);
            assert(dragRects.length === 18 && Math.abs(dragRects[0].w - 2) < 1e-6,
                `42b: horizontal drag must keep pixel-lock crisp (no blur-on-drag pop), got w=${dragRects[0].w}`);
            s.isDragging = false;
            s._momentumId = 777;
            const momRects = captureBrickRects(s, seg, 300.4);
            assert(momRects.length === 18 && Math.abs(momRects[0].w - 2) < 1e-6,
                `42b: pan momentum must keep pixel-lock crisp, got w=${momRects[0].w}`);
            s._momentumId = null;
            s._zoomAnimRaf = 42;
            const zoomRects = captureBrickRects(s, seg, 300.4);
            assert(zoomRects.length === 18 && Math.abs(zoomRects[0].w - 2) > 0.05,
                `42b: active zoom animation should yield pixel-lock for smooth continuous zoom, got w=${zoomRects[0].w}`);
            s._zoomAnimRaf = null;
            const relocked = captureBrickRects(s, seg, 300.4);
            assert(Math.abs(relocked[0].w - 2) < 1e-6,
                `42b: pixel-lock must re-engage once zoom animation stops, got w=${relocked[0].w}`);

            // While live-scrolling (_smoothedLiveRate > 0, !paused) at K >= 3, horizontal
            // origin glides smoothly at sub-pixel precision (eliminating 780ms 1px stop-start
            // ticking) while EVERY column keeps exact integer K spacing (0% spatial Moire!).
            // Pausing or dragging immediately re-locks to exact integer physical pixels.
            s.paused = false;
            s._smoothedLiveRate = 2.4;
            s.viewOffset = 13.00;
            const scrollA = captureBrickRects(s, seg, 300.4);
            s.viewOffset = 13.50; // 0.30-phys-px shift at 0.60x -> smooth sub-pixel advance (no freeze!)
            const scrollB = captureBrickRects(s, seg, 300.4);
            const subDx = (scrollA[0].x - scrollB[0].x) * cfg.dpr;
            assert(Math.abs(subDx - 0.50 * cfg.zoom * cfg.dpr) < 1e-4,
                `42b: K>=3 live crawl must glide smoothly by exact sub-pixel delta, got dx=${subDx}`);
            const uniqScrollB = Array.from(new Set(scrollB.map((r) => Number((r.x * cfg.dpr).toFixed(4))))).sort((a, b) => a - b);
            for (let si = 1; si < uniqScrollB.length; si++) {
                assert(Math.abs((uniqScrollB[si] - uniqScrollB[si - 1]) - cfg.expectK) < 1e-4,
                    `42b: live crawl must keep exact K=${cfg.expectK} spacing (zero Moire), got ${uniqScrollB[si] - uniqScrollB[si - 1]}`);
            }
            // Pausing re-locks immediately onto exact integer physical pixels
            s.paused = true;
            const scrollPaused = captureBrickRects(s, seg, 300.4);
            assert(Math.abs(scrollPaused[0].x * cfg.dpr - Math.round(scrollPaused[0].x * cfg.dpr)) < 1e-6,
                `42b: paused view must snap to exact integer physical X, got x=${scrollPaused[0].x}`);
            s.paused = false;
            s._smoothedLiveRate = 0;
        }
    }

    // 42c. Control buttons (zoomOut from 0.60x -> seamless 0.40x, zoomIn from 0.60x -> 1.00x,
    //      Fit floor-snap) land cleanly on crisp pitches with zero autosnap interference.
    {
        const s = resetState({
            virtualX: 1200, width: 1000, height: 500, zoom: 0.60, dpr: 1,
            minZoom: 0.02, maxZoom: 50, _pixelGridPitch: 3,
        });
        interaction.handleControlClick('zoomOut');
        assert(Math.abs((s._zoomAnimTarget || s.zoom) - 0.40) < 1e-6,
            `42c: zoomOut from 0.60x @ 1x must step cleanly to seamless 0.40x, got ${s._zoomAnimTarget || s.zoom}`);
        interaction.stopZoomAnim();

        s.zoom = 0.60;
        s._pixelGridPitch = 3;
        interaction.handleControlClick('zoomIn');
        assert(Math.abs((s._zoomAnimTarget || s.zoom) - 1.00) < 1e-6,
            `42c: zoomIn from 0.60x @ 1x must snap to K=5 (1.00x), got ${s._zoomAnimTarget || s.zoom}`);
        interaction.stopZoomAnim();

        // Fit with rawZoom = (1000 * 0.72) / 1000 = 0.72x -> must floor-snap to K=3 (0.60x) so left edge never clips
        s.timeline[0].x_start = 200;
        s.virtualX = 1200; // fspan = 1000
        interaction.handleControlClick('fit');
        assert(Math.abs(s.zoom - 0.60) < 1e-6 && s._pixelGridPitch === 3,
            `42c: Fit at 0.72x raw should floor-snap to 0.60x (K=3), got zoom=${s.zoom}, pitch=${s._pixelGridPitch}`);
    }
});

runScenario('43. High-throughput 55 tx/s mobile momentum (zero virtualX hitching) and swipe-safe touch tooltips', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    // 43a. Sustained 55 tx/s burst on compact mobile viewport (height=380):
    //      forward momentum smoothly exceeds 2.0x (10 px/s) without a single
    //      discrete +5px virtualX teleport, drains cleanly, and stays chronological.
    {
        const s = resetState({
            virtualX: 400, zoom: 1.6, width: 390, height: 380, dpr: 3,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 60,
            _lastRawFrameDt: 0.016,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        const ids = [];
        const dt = 1 / 60;
        let smoothed = 0;
        let peakRate = 0;
        let maxFrameJump = 0;
        let emitted = 0;
        for (let f = 0; f < 60 * 10; f++) {
            // Stream 55 tx/s for the first 6 seconds (330 txs), then let tail drain
            if (f < 360) {
                const targetEmitted = Math.floor(((f + 1) / 60) * 55);
                while (emitted < targetEmitted) {
                    const id = txid(430000 + emitted);
                    ids.push(id);
                    sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: id, first_seen: nowSec }));
                    sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [id, nowSec, 300, 220, 50000, 0, '', 0] }));
                    emitted++;
                }
            }
            const targetRate = render.computeLiveAdvanceRate(s, seg);
            if (targetRate > peakRate) peakRate = targetRate;
            smoothed = smoothed > 0 ? (smoothed + (targetRate - smoothed) * Math.min(1, dt * 2.5)) : targetRate;
            const vxBefore = s.virtualX;
            s.virtualX += dt * smoothed;
            sse.flushTxBatch();
            const delta = s.virtualX - vxBefore;
            if (delta > maxFrameJump) maxFrameJump = delta;
        }
        assert(s._txBatchQueue.size === 0, `43a: 55 tx/s burst failed to drain (${s._txBatchQueue.size} left)`);
        assert(peakRate > 10.0, `43a: expected smooth momentum acceleration > 10 px/s during 55 tx/s burst, got peakRate=${peakRate.toFixed(2)}`);
        assert(maxFrameJump < 0.75, `43a: detected discrete virtualX hitch/teleport during 55 tx/s burst! maxFrameJump=${maxFrameJump.toFixed(2)}px`);
        for (let i = 1; i < ids.length; i++) {
            const pB = seg._blipsByTxid.get(ids[i - 1]);
            const cB = seg._blipsByTxid.get(ids[i]);
            assert(pB && cB && (pB.gridX < cB.gridX || (pB.gridX === cB.gridX && pB.stackY < cB.stackY)),
                `43a: chronological order broken at ${i - 1}->${i}`);
        }
    }

    // 43b. Mobile canvas swipe clears active hover tooltips and never fires tap on touchend
    //      even if the finger drifts >= 12px and returns near its start point.
    {
        const s = resetState({
            virtualX: 400, zoom: 1.6, width: 390, height: 380, dpr: 3,
        });
        const listeners = {};
        const fakeCanvas = {
            style: {},
            addEventListener(evt, fn) { listeners[evt] = fn; },
            removeEventListener() {},
            getBoundingClientRect: () => ({ left: 0, top: 0, width: 390, height: 380 }),
        };
        interaction.setupInputHandlers(fakeCanvas);
        const dummyBlk = { type: 'block', height: 980850, x_start: 100, x_end: 176.5 };
        s.hoveredBlock = dummyBlk;

        listeners.touchstart({ touches: [{ clientX: 200, clientY: 200 }] });
        listeners.touchmove({ preventDefault: () => {}, touches: [{ clientX: 220, clientY: 200 }] });
        assert(s.hoveredBlock === null, '43b: committing horizontal touch swipe must immediately clear hoveredBlock');
        // Slide finger back near start before releasing -> maxTravel >= 20 must still suppress tap
        listeners.touchmove({ preventDefault: () => {}, touches: [{ clientX: 202, clientY: 200 }] });
        listeners.touchend({ touches: [], changedTouches: [{ clientX: 202, clientY: 200 }] });
        assert(s._touchTapped === false, '43b: returning finger after >=12px swipe must NOT trigger handleCanvasTap');

        // 43c. Two-finger pinch must call preventDefault() immediately on touchstart
        //      (preventing browser page pinch-zoom), handle late 2nd-finger touchmove,
        //      and prevent Safari gesturechange from double-scaling while touch-pinching.
        let tsPrevented = false;
        listeners.touchstart({
            cancelable: true,
            preventDefault: () => { tsPrevented = true; },
            touches: [{ clientX: 100, clientY: 180 }, { clientX: 220, clientY: 180 }],
        });
        assert(tsPrevented && s._pinching === true, '43c: 2-finger touchstart must preventDefault() and enter _pinching');
        const zoomBeforeGesture = s.zoom;
        let gcPrevented = false;
        listeners.gesturechange({ cancelable: true, scale: 2.5, preventDefault: () => { gcPrevented = true; } });
        assert(gcPrevented && s.zoom === zoomBeforeGesture,
            '43c: Safari gesturechange during active touch pinch must preventDefault() without double-scaling zoom');
        listeners.touchend({ touches: [], changedTouches: [{ clientX: 100, clientY: 180 }] });
        assert(s._pinching === false, '43c: touchend clears _pinching');

        // Late 2nd finger landing during touchmove after 1-finger touchstart
        listeners.touchstart({ cancelable: true, preventDefault: () => {}, touches: [{ clientX: 140, clientY: 180 }] });
        let tmPrevented = false;
        listeners.touchmove({
            cancelable: true,
            preventDefault: () => { tmPrevented = true; },
            touches: [{ clientX: 140, clientY: 180 }, { clientX: 240, clientY: 180 }],
        });
        assert(tmPrevented && s._pinching === true,
            '43c: 2-finger touchmove after 1-finger start must preventDefault() and initialize _pinching');
    }
});

runScenario('44. Smooth Next-Block spotlight fade transitions across LOD, batched, and detailed renderers', () => {
    const t0 = 1790000000;
    const s = resetState({
        virtualX: 800, width: 1000, height: 500, zoom: 0.6, dpr: 1, viewOffset: 0,
        _spotlightNextBlock: true,
    });
    const seg = s.timeline[0];
    seg.x_start = 0;

    // 4 bricks across 4 distinct columns:
    //  - bStayIn   (5.0 sat/vB): stays LikelyIn (2 -> 2)
    //  - bEvicted  (0.5 sat/vB): LikelyIn -> Later when cutoff rises to 1.5 sat/vB (2 -> 0)
    //  - bToMid    (1.5 sat/vB): LikelyIn -> ContestedAtFloor (2 -> 1)
    //  - bPromoted (0.2 sat/vB): Later -> LikelyIn via CPFP rescue on tick 2 (0 -> 2)
    //  - bXrayMiss (0.5 sat/vB, no RBF flag): excluded by X-Ray before AND after when RBF filter is added
    const idStayIn = txid(44001);
    const idEvicted = txid(44002);
    const idToMid = txid(44003);
    const idPromoted = txid(44004);
    const idXrayMiss = txid(44005);

    const bStayIn = sse.buildBlip({ txid: idStayIn, fee: 1000, vsize: 200, value: 100000, first_seen: t0 - 60, flags: (1 << 7) | (1 << 9) }, 100, 100, 0, t0 - 60, false);
    const bEvicted = sse.buildBlip({ txid: idEvicted, fee: 100, vsize: 200, value: 100000, first_seen: t0 - 55, flags: (1 << 7) | (1 << 9) }, 140, 140, 0, t0 - 55, false);
    const bToMid = sse.buildBlip({ txid: idToMid, fee: 300, vsize: 200, value: 100000, first_seen: t0 - 50, flags: (1 << 7) | (1 << 9) }, 180, 180, 0, t0 - 50, false);
    const bPromoted = sse.buildBlip({ txid: idPromoted, fee: 40, vsize: 200, value: 100000, first_seen: t0 - 45, flags: (1 << 7) | (1 << 9) | timeline.TX_PACKAGE_CPFP }, 220, 220, 0, t0 - 45, false);
    const bXrayMiss = sse.buildBlip({ txid: idXrayMiss, fee: 100, vsize: 200, value: 100000, first_seen: t0 - 40, flags: 1 << 9 }, 260, 260, 0, t0 - 40, false);

    for (const b of [bStayIn, bEvicted, bToMid, bPromoted, bXrayMiss]) {
        sse.registerBlipInSeg(seg, b);
    }

    const makeProj = (gen, full, cutoffFee, cutoffVsize, contested, incList) => ({
        generation: gen,
        computed_at: t0,
        package_aware: true,
        is_full_block: full,
        cutoff_fee: cutoffFee,
        cutoff_vsize: cutoffVsize,
        cutoff_contested: contested,
        tied_at_cutoff_count: contested ? 5 : 0,
        tied_slots_remaining_vb: contested ? 400 : 0,
        projected_tx_count: 100,
        projected_vbytes: full ? 998000 : 400000,
        projected_weight: full ? 3992000 : 1600000,
        projected_total_fees: 500000,
        median_fee_rate_x100: 150,
        cpfp_rescued_count: incList.length,
        parent_blocked_count: 0,
        included_exceptions: incList,
        included_tail_exceptions: [],
        excluded_exceptions: [],
        excluded_tail_exceptions: [],
        exceptions_truncated: false,
        recent_match_bps: 9900,
        recent_match_blocks: 5,
    });

    // 44a. Initial install (snapshot / cold load) must NOT trigger a phantom fade transition.
    const proj1 = makeProj(1, true, 60, 200, false, []); // cutoff 0.30 sat/vB -> bEvicted (0.5) & bToMid (1.5) are IN; bPromoted (0.2) is LATER
    const compiled1 = projection.installNextBlockProjection(s, proj1, { animate: false, nowSec: t0 });
    assert(projection.getActiveNextBlockTransition(s, t0 + 0.1) === null,
        '44a: initial snapshot projection must not create a fade transition');

    // Warm LOD cache before tick so we verify zero LOD invalidation on live transition.
    const colEvicted = seg._colBlips.get(140);
    function captureFills(drawFn) {
        const fills = [];
        let curFill = '';
        let curRects = [];
        let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
        const trackPt = (x, y) => {
            if (x < minX) minX = x; if (x > maxX) maxX = x;
            if (y < minY) minY = y; if (y > maxY) maxY = y;
        };
        const resetPath = () => {
            curRects = [];
            minX = Infinity; maxX = -Infinity; minY = Infinity; maxY = -Infinity;
        };
        const spyCtx = {
            save() {}, restore() {}, closePath() {},
            moveTo(x, y) { trackPt(x, y); },
            lineTo(x, y) { trackPt(x, y); },
            quadraticCurveTo(cpx, cpy, x, y) { trackPt(x, y); },
            arcTo(x1, y1, x2, y2) { trackPt(x1, y1); trackPt(x2, y2); },
            setLineDash() {}, createLinearGradient() { return { addColorStop() {} }; },
            beginPath() { resetPath(); },
            rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            fillRect(x, y, w, h) { fills.push({ style: curFill, rects: [{ x, y, w, h }] }); },
            fill() {
                if (curRects.length > 0) {
                    fills.push({ style: curFill, rects: curRects.slice() });
                } else if (isFinite(minX) && maxX > minX && maxY > minY) {
                    fills.push({ style: curFill, rects: [{ x: minX, y: minY, w: maxX - minX, h: maxY - minY }] });
                }
                resetPath();
            },
            stroke() { resetPath(); },
            strokeRect() {},
            get fillStyle() { return curFill; }, set fillStyle(v) { curFill = v; },
            strokeStyle: '', lineWidth: 1, shadowBlur: 0, shadowColor: '',
        };
        drawFn(spyCtx);
        return fills;
    }
    function extractAlpha(style) {
        const m = /,\s*([0-9.]+)\)$/.exec(style || '');
        return m ? parseFloat(m[1]) : NaN;
    }

    captureFills((ctx) => render.drawFlatlineBlipsLOD(ctx, seg, 0, 800, 300, 0.2, t0));
    const cachedLodEvicted = colEvicted._lod;
    assert(cachedLodEvicted, '44a: LOD summary must exist before live tick');

    // 44b. Live projection tick raising cutoff 0.30 -> 1.50 (contested) + CPFP-rescuing bPromoted
    const proj2 = makeProj(2, true, 300, 200, true, [projection.exceptionKey(idPromoted)]);
    const compiled2 = projection.installNextBlockProjection(s, proj2, { nowSec: t0 + 5.0 });
    assert(colEvicted._lod === cachedLodEvicted, '44b: live transition tick must NOT invalidate col._lod');

    const activeMid = projection.getActiveNextBlockTransition(s, t0 + 5.55);
    assert(activeMid && activeMid.prev && activeMid.w0 > 0.3 && activeMid.w0 < 0.9 && activeMid.w2 < activeMid.w0,
        `44b: mid-transition must expose staggered smoothstep waves, got ${JSON.stringify(activeMid && { w0: activeMid.w0, w1: activeMid.w1, w2: activeMid.w2 })}`);

    // Duplicate identical projection must NOT reset/restart transition
    projection.installNextBlockProjection(s, proj2, { nowSec: t0 + 5.60 });
    assert(s._nextBlockTransitions.length === 1 && s._nextBlockTransitions[0].startSec === t0 + 5.0,
        '44b: duplicate identical projection must not reset active transition');

    // 44c. LOD renderer (far zoom): fading columns draw smooth intermediate alphas strictly in (0.10, 1.00)
    //      and finish cleanly at 0.10 after NEXT_BLOCK_TOTAL_FADE_SECS.
    const lodMidFills = captureFills((ctx) => render.drawFlatlineBlipsLOD(ctx, seg, 0, 800, 300, 0.2, t0 + 5.55));
    const lodMidAlphas = lodMidFills.map((f) => extractAlpha(f.style)).filter((a) => !isNaN(a));
    assert(lodMidAlphas.some((a) => a > 0.15 && a < 0.95 && Math.abs(a - 0.54) > 0.03),
        `44c: LOD renderer must draw intermediate fade alphas during transition, got [${lodMidAlphas.join(', ')}]`);

    // 44d. Batched renderer (far/mid desktop zoom): evicted/promoted bricks draw smooth intermediate alphas,
    //      while X-Ray-excluded bricks stay strictly at 0.10 without falsely animating.
    s._spotlightXray = 1 << 0; // require RBF flag (raw bit 0; excludes bXrayMiss before AND after)
    const batchMidFills = captureFills((ctx) => render.drawFlatlineSegment(ctx, seg, 800, 0, 800, 300, '#2dd4bf', true, t0 + 5.55, 60, true));
    const batchMidAlphas = batchMidFills.map((f) => extractAlpha(f.style)).filter((a) => !isNaN(a));
    assert(batchMidAlphas.some((a) => a > 0.15 && a < 0.95 && Math.abs(a - 0.54) > 0.03),
        `44d: batched renderer must draw intermediate fade alphas, got [${batchMidAlphas.join(', ')}]`);
    // bXrayMiss sits at gx=260 -> canvas x = 260 * 0.6 = 156; assert it only appears in dimmed 0.10 pool!
    const xrayMissHits = batchMidFills.filter((f) => f.rects.some((r) => Math.abs((r.x + r.w * 0.5) - 156) < 2));
    assert(xrayMissHits.length > 0 && xrayMissHits.every((f) => Math.abs(extractAlpha(f.style) - 0.10) < 0.02),
        `44d: X-Ray-excluded brick must stay dimmed at 0.10 without fading, got ${JSON.stringify(xrayMissHits.map((f) => f.style))}`);
    s._spotlightXray = 0;

    // 44e. Detailed renderer (zoom=6.0): evicted brick smoothly interpolates drawAlpha between high and dimmed.
    s.zoom = 6.0;
    const detEarly = captureFills((ctx) => render.drawFlatlineSegment(ctx, seg, 800, 0, 800, 300, '#2dd4bf', true, t0 + 5.20, 60, true));
    const detLate = captureFills((ctx) => render.drawFlatlineSegment(ctx, seg, 800, 0, 800, 300, '#2dd4bf', true, t0 + 5.95, 60, true));
    const evictedX6 = 140 * 6.0;
    const earlyA = extractAlpha(detEarly.find((f) => f.rects.some((r) => Math.abs((r.x + r.w * 0.5) - evictedX6) < 6 && r.h > 2))?.style);
    const lateA = extractAlpha(detLate.find((f) => f.rects.some((r) => Math.abs((r.x + r.w * 0.5) - evictedX6) < 6 && r.h > 2))?.style);
    assert(earlyA > lateA + 0.15 && earlyA < 0.98 && lateA > 0.10,
        `44e: detailed zoom=6 evicted brick must fade smoothly downward (early=${earlyA}, late=${lateA})`);
    s.zoom = 0.6;

    // 44f. Overlapping back-to-back tick (<1.27s later) preserves older transition carryout,
    //      and once NEXT_BLOCK_TOTAL_FADE_SECS elapses, transitions auto-prune to null (zero leak).
    const proj3 = makeProj(3, true, 600, 200, false, [projection.exceptionKey(idPromoted)]); // cutoff 3.0 sat/vB (evicts bToMid)
    projection.installNextBlockProjection(s, proj3, { nowSec: t0 + 5.60 });
    const overlap = projection.getActiveNextBlockTransition(s, t0 + 5.80);
    assert(overlap && overlap.olderPrev === compiled1 && overlap.prev === compiled2,
        '44f: overlapping tick must preserve older transition so mid-fade bricks do not snap');

    assert(projection.getActiveNextBlockTransition(s, t0 + 7.20) === null && s._nextBlockTransitions === null,
        '44f: expired transitions must auto-prune to null');

    // Toggling Next Block spotlight off clears any active transitions cleanly.
    projection.installNextBlockProjection(s, proj1, { nowSec: t0 + 10.0 });
    assert(s._nextBlockTransitions && s._nextBlockTransitions.length === 1, '44f: transition armed before toggle off');
    window.hbV2SetSpotlightFilter(0, 0, false);
    assert(s._nextBlockTransitions === null, '44f: disabling Next Block spotlight must clear _nextBlockTransitions');
});

// ═════════════════════════════════════════════════════════════════════════════
// Scenario 45: Adversarial v1 Hardening (P0-5..P0-8, P0-12, P1-2, P1-4)
// ═════════════════════════════════════════════════════════════════════════════
runScenario('45. Adversarial v1 hardening: refCol pixel-lock, exact set diff, olderPrev tiers, Fit snap, tooltip copy', () => {
    const s = resetState();
    const t0 = 1750000000;

    // 45a (P0-5): Long-uptime pixel-grid lock anchored to visible refCol stays <1px accurate
    //             even at virtualX = 500,000, and tightened 1e-4 tolerance rejects near-pitch drift.
    assert(timeline.crispPixelPitchForZoom(1.6, 1) === 8, '45a: exact 1.6x @ dpr=1 locks to pitch 8');
    assert(timeline.crispPixelPitchForZoom(1.602, 1) === 0, '45a: 1.602x (0.01px off) must NOT engage pixel lock');

    const longSeg = timeline.createFlatlineSegment(499800, 1750000000, '#2dd4bf');
    longSeg.x_end = null;
    const bLong = sse.buildBlip({ txid: 'a'.repeat(64), fee: 500, vsize: 100, feeRate: 5, first_seen: t0 - 10 }, 500000, 500000, 0, t0 - 10, false);
    sse.registerBlipInSeg(longSeg, bLong);
    s.timeline = [longSeg];
    s.virtualX = 500050;
    s.viewOffset = 499900;
    s.zoom = 1.6;
    s.dpr = 1;
    s._pixelGridPitch = 8;
    s.paused = true;
    const drawnX = [];
    const mockCtx = {
        save() {}, restore() {}, beginPath() {}, fill() {}, stroke() {},
        moveTo() {}, lineTo() {}, fillRect() {}, strokeRect() {},
        rect(x, y, w, h) { drawnX.push({ x, y, w, h }); },
        set fillStyle(_) {}, set strokeStyle(_) {}, set lineWidth(_) {},
        set globalAlpha(_) {}, set shadowBlur(_) {}, set shadowColor(_) {},
    };
    render.drawFlatlineSegment(mockCtx, longSeg, 500050, 499900, 500400, 300, '#2dd4bf', true, t0, 60, true);
    const expectedCenterX = (500000 - 499900) * 1.6; // 160px
    assert(drawnX.length > 0 && Math.abs((drawnX[0].x + drawnX[0].w * 0.5) - expectedCenterX) <= 1.0,
        `45a: long-uptime refCol pixel-lock must stay within 1px of expected ${expectedCenterX}, got ${JSON.stringify(drawnX[0])}`);

    // 45b (P0-6 + P1-4): Metadata-only generation bump must update projection WITHOUT triggering
    //                    a fade; same-size exception swap MUST trigger a fade; inactive spotlight
    //                    must NOT record transitions.
    const mkP = (gen, cf, cv, contested, inc, exclTail = []) => ({
        generation: gen,
        computed_at: t0 + gen * 5,
        package_aware: true,
        is_full_block: true,
        cutoff_fee: cf,
        cutoff_vsize: cv,
        cutoff_contested: contested,
        tied_at_cutoff_count: contested ? 10 : 0,
        tied_slots_remaining_vb: contested ? 2000 : 0,
        projected_tx_count: 3000 + gen,
        projected_vbytes: 990000,
        projected_weight: 3960000,
        projected_total_fees: 2000000,
        median_fee_rate_x100: 200,
        cpfp_rescued_count: inc.length,
        parent_blocked_count: 0,
        included_exceptions: inc,
        included_tail_exceptions: [],
        excluded_exceptions: [],
        excluded_tail_exceptions: exclTail,
        exceptions_truncated: false,
        recent_match_bps: 9800,
        recent_match_blocks: 5,
    });
    const idA = '1'.repeat(64);
    const idB = '2'.repeat(64);
    const idTail = '3'.repeat(64);
    s._spotlightNextBlock = true;
    projection.installNextBlockProjection(s, mkP(1, 200, 100, false, [projection.exceptionKey(idA)]), { animate: false, nowSec: t0 });
    // Metadata-only bump (gen 1 -> 2, equivalent ratio 400/200 == 200/100, identical sets):
    projection.installNextBlockProjection(s, mkP(2, 400, 200, false, [projection.exceptionKey(idA)]), { nowSec: t0 + 5 });
    assert(s._nextBlockProjection.generation === 2 && s._nextBlockProjection.projectedTxCount === 3002,
        '45b: metadata-only tick must still update stored projection metadata');
    assert(projection.getActiveNextBlockTransition(s, t0 + 5.1) === null,
        '45b: equivalent cutoff ratio + identical sets must NOT trigger spurious fade');

    // Same-size exception swap (['1..1'] -> ['2..2'], even with same generation 2):
    projection.installNextBlockProjection(s, mkP(2, 400, 200, false, [projection.exceptionKey(idB)]), { nowSec: t0 + 6 });
    assert(projection.getActiveNextBlockTransition(s, t0 + 6.1) !== null,
        '45b: same-size exception set swap must trigger fade even if generation collides');

    // Inactive spotlight must not record transitions:
    s._spotlightNextBlock = false;
    s._nextBlockTransitions = null;
    projection.installNextBlockProjection(s, mkP(3, 600, 200, false, []), { nowSec: t0 + 10 });
    assert(s._nextBlockProjection.generation === 3 && s._nextBlockTransitions === null,
        '45b: inactive spotlight must update projection without recording fade transitions');

    // 45c (P0-7): Overlapping transitions expose exact olderW0/olderW1/olderW2 staggered waves.
    s._spotlightNextBlock = true;
    projection.installNextBlockProjection(s, mkP(4, 200, 100, true, []), { animate: false, nowSec: t0 + 20 });
    projection.installNextBlockProjection(s, mkP(5, 300, 100, false, []), { nowSec: t0 + 21 });
    projection.installNextBlockProjection(s, mkP(6, 500, 100, false, []), { nowSec: t0 + 21.4 });
    const trOverlap = projection.getActiveNextBlockTransition(s, t0 + 21.65);
    assert(trOverlap && trOverlap.olderPrev && trOverlap.olderW0 > trOverlap.olderW1 && trOverlap.olderW1 > trOverlap.olderW2,
        `45c: older carryout must preserve 3 staggered wave eases, got ${JSON.stringify(trOverlap && { w0: trOverlap.olderW0, w1: trOverlap.olderW1, w2: trOverlap.olderW2 })}`);

    // 45d (P0-8): snapZoomToPhysicalPitch('floor') must never zoom IN and ('ceil') must never zoom OUT,
    //             including across the K=2 floor, macro-brick octaves, and uncapped high-K stops.
    const fl270 = timeline.snapZoomToPhysicalPitch(0.54, 1, 'floor');
    assert(fl270 && fl270.group === 1 && fl270.pitch === 2 && fl270.zoom <= 0.54 + 1e-9,
        `45d: floor mode at physCol=2.70 must pick K=2 (0.40x) and never zoom IN, got ${JSON.stringify(fl270)}`);
    const fl180 = timeline.snapZoomToPhysicalPitch(0.36, 1, 'floor');
    assert(fl180 && fl180.group === 2 && fl180.pitch === 3 && fl180.zoom <= 0.36 + 1e-9,
        `45d: floor mode at physCol=1.80 must pick macro (M=2, K=3, 0.30x), got ${JSON.stringify(fl180)}`);
    const ce123 = timeline.snapZoomToPhysicalPitch(2.46, 1, 'ceil');
    assert(ce123 && ce123.group === 1 && ce123.pitch === 13 && ce123.zoom >= 2.46 - 1e-9,
        `45d: ceil mode at physCol=12.30 must pick K=13 (2.60x) and never zoom OUT, got ${JSON.stringify(ce123)}`);
    const near3 = timeline.snapZoomToPhysicalPitch(0.54, 1, 'nearest');
    assert(near3 && near3.group === 1 && near3.pitch === 3, '45d: nearest mode at physCol=2.70 still snaps to k=3');

    // 45e (P0-12 + P1-2): Tooltip colors match Pinned TX Drawer, tail-skip shows truthful copy,
    //                     getBlipNbKey caches _nbKey, and releaseRenderPools() cleans up safely.
    const projTip = projection.buildNextBlockIndex(mkP(7, 250, 100, false, [], [projection.exceptionKey(idTail)]));
    const bGood = { txid: idA, fee: 500, vsize: 100, feePending: false };
    const bTail = { txid: idTail, fee: 5000, vsize: 100, feePending: false };
    const lineGood = projection.formatNextBlockTooltipLine(bGood, projTip);
    const lineTail = projection.formatNextBlockTooltipLine(bTail, projTip);
    assert(lineGood && lineGood.color === '#9fd0b6',
        `45e: likely_in tooltip color must match drawer (#9fd0b6), got ${lineGood && lineGood.color}`);
    assert(lineTail && lineTail.text.includes('too large for remaining space') && !lineTail.text.includes('< 2.5'),
        `45e: tail-skipped high-fee tx must not say < cutoff, got ${lineTail && lineTail.text}`);
    assert(bTail._nbKey === projection.exceptionKey(idTail),
        '45e: blip._nbKey must be cached after classification');
    render.releaseRenderPools();
    render.drawFlatlineSegment(mockCtx, longSeg, 500050, 499900, 500400, 300, '#2dd4bf', true, t0, 60, true);
});

runScenario('46. Multi-block (+1..+4) projection parity, stepped depth tiers, stepping, tooltips & LOD/batched/zoom render', () => {
    const s = resetState();
    const t0 = 1_700_020_000;
    const id1 = '000000000000000000000000000000000000000000000000000000000000a001';
    const id2 = '000000000000000000000000000000000000000000000000000000000000a002';
    const id2Cpfp = '000000000000000000000000000000000000000000000000000000000000a02c';
    const id3 = '000000000000000000000000000000000000000000000000000000000000a003';
    const id4 = '000000000000000000000000000000000000000000000000000000000000a004';
    const id5 = '000000000000000000000000000000000000000000000000000000000000a005';
    const idFloor = '000000000000000000000000000000000000000000000000000000000000a0ff';

    const rawMulti = {
        generation: 10,
        computed_at: t0,
        package_aware: true,
        is_full_block: true,
        cutoff_fee: 1000,
        cutoff_vsize: 100, // 10 sat/vB
        cutoff_contested: false,
        tied_at_cutoff_count: 0,
        tied_slots_remaining_vb: 0,
        projected_tx_count: 1,
        projected_vbytes: 100,
        projected_weight: 400,
        projected_total_fees: 2000,
        included_exceptions: [],
        included_tail_exceptions: [],
        excluded_exceptions: [],
        excluded_tail_exceptions: [],
        upcoming_blocks: [
            {
                block_offset: 2,
                is_full_block: true,
                cutoff_fee: 500,
                cutoff_vsize: 100, // 5 sat/vB
                cutoff_contested: false,
                tied_at_cutoff_count: 0,
                tied_slots_remaining_vb: 0,
                tx_count: 2,
                vbytes: 200,
                weight: 800,
                total_fees: 700,
                cpfp_rescued_count: 1,
                included_exceptions: [projection.exceptionKey(id2Cpfp)],
                included_tail_exceptions: [],
                excluded_exceptions: []
            },
            {
                block_offset: 3,
                is_full_block: true,
                cutoff_fee: 200,
                cutoff_vsize: 100, // 2 sat/vB
                cutoff_contested: false,
                tied_at_cutoff_count: 0,
                tied_slots_remaining_vb: 0,
                tx_count: 1,
                vbytes: 100,
                weight: 400,
                total_fees: 300,
                cpfp_rescued_count: 0,
                included_exceptions: [],
                included_tail_exceptions: [],
                excluded_exceptions: []
            },
            {
                block_offset: 4,
                is_full_block: true,
                cutoff_fee: 100,
                cutoff_vsize: 100, // 1 sat/vB
                cutoff_contested: false,
                tied_at_cutoff_count: 0,
                tied_slots_remaining_vb: 0,
                tx_count: 1,
                vbytes: 100,
                weight: 400,
                total_fees: 150,
                cpfp_rescued_count: 0,
                included_exceptions: [],
                included_tail_exceptions: [],
                excluded_exceptions: []
            }
        ]
    };

    const proj = projection.installNextBlockProjection(s, rawMulti, { animate: false, nowSec: t0 });
    assert(proj && proj.upcoming.length === 3, '46a: compiled projection retains 3 upcoming blocks');

    const b1 = { txid: id1, fee: 2000, vsize: 100, feeRate: 20, feePending: false, flags: 0, x: 10, gridX: 10, stackY: 0, brickH: 4, brickW: 4, height: 4, opacity: 1, timestamp: t0 - 10, isDrop: false, color: 'rgba(247, 147, 26, ' };
    const b2 = { txid: id2, fee: 600, vsize: 100, feeRate: 6, feePending: false, flags: 0, x: 15, gridX: 15, stackY: 0, brickH: 4, brickW: 4, height: 4, opacity: 1, timestamp: t0 - 10, isDrop: false, color: 'rgba(229, 184, 59, ' };
    const b2c = { txid: id2Cpfp, fee: 50, vsize: 100, feeRate: 0.5, feePending: false, flags: 0, x: 20, gridX: 20, stackY: 0, brickH: 4, brickW: 4, height: 4, opacity: 1, timestamp: t0 - 10, isDrop: false, color: 'rgba(40, 100, 168, ' };
    const b3 = { txid: id3, fee: 300, vsize: 100, feeRate: 3, feePending: false, flags: 0, x: 25, gridX: 25, stackY: 0, brickH: 4, brickW: 4, height: 4, opacity: 1, timestamp: t0 - 10, isDrop: false, color: 'rgba(52, 179, 122, ' };
    const b4 = { txid: id4, fee: 150, vsize: 100, feeRate: 1.5, feePending: false, flags: 0, x: 30, gridX: 30, stackY: 0, brickH: 4, brickW: 4, height: 4, opacity: 1, timestamp: t0 - 10, isDrop: false, color: 'rgba(59, 150, 200, ' };
    const b5 = { txid: id5, fee: 50, vsize: 100, feeRate: 0.5, feePending: false, flags: 0, x: 35, gridX: 35, stackY: 0, brickH: 4, brickW: 4, height: 4, opacity: 1, timestamp: t0 - 10, isDrop: false, color: 'rgba(40, 100, 168, ' };

    // 46a: Exact multi-block classification parity (including CPFP rescue into Block +2)
    const c1 = projection.classifyBlipBlock(b1, proj, {});
    const c2 = projection.classifyBlipBlock(b2, proj, {});
    const c2c = projection.classifyBlipBlock(b2c, proj, {});
    const c3 = projection.classifyBlipBlock(b3, proj, {});
    const c4 = projection.classifyBlipBlock(b4, proj, {});
    const c5 = projection.classifyBlipBlock(b5, proj, {});
    assert(c1.block === 1 && c1.state === 'in', `46a: b1 -> +1 in, got ${JSON.stringify(c1)}`);
    assert(c2.block === 2 && c2.state === 'in', `46a: b2 -> +2 in, got ${JSON.stringify(c2)}`);
    assert(c2c.block === 2 && c2c.state === 'cpfp', `46a: b2c -> +2 cpfp, got ${JSON.stringify(c2c)}`);
    assert(c3.block === 3 && c3.state === 'in', `46a: b3 -> +3 in, got ${JSON.stringify(c3)}`);
    assert(c4.block === 4 && c4.state === 'in', `46a: b4 -> +4 in, got ${JSON.stringify(c4)}`);
    assert(c5.block === 0 && c5.state === 'later', `46a: b5 -> later, got ${JSON.stringify(c5)}`);

    // 46b: Single-block selection renders matching block at full brightness (tier 4);
    //      multi-block selection renders stepped depth hierarchy (4, 3, 2, 1, 0).
    assert(projection.blipBlockSpotlightTier(b2, proj, 0b0010) === 4, '46b: single +2 solid -> tier 4 (full brightness)');
    assert(projection.blipBlockSpotlightTier(b1, proj, 0b0010) === 0, '46b: +1 dimmed when only +2 selected');
    assert(projection.blipBlockSpotlightTier(b4, proj, 0b1000) === 4, '46b: single +4 solid -> tier 4 (full brightness)');
    assert(projection.blipBlockSpotlightTier(b1, proj, 0b1111) === 4, '46b: multi +1..+4 -> b1 tier 4');
    assert(projection.blipBlockSpotlightTier(b2, proj, 0b1111) === 3, '46b: multi +1..+4 -> b2 tier 3');
    assert(projection.blipBlockSpotlightTier(b2c, proj, 0b1111) === 3, '46b: multi +1..+4 -> b2c CPFP tier 3');
    assert(projection.blipBlockSpotlightTier(b3, proj, 0b1111) === 2, '46b: multi +1..+4 -> b3 tier 2');
    assert(projection.blipBlockSpotlightTier(b4, proj, 0b1111) === 1, '46b: multi +1..+4 -> b4 tier 1');
    assert(projection.blipBlockSpotlightTier(b5, proj, 0b1111) === 0, '46b: multi +1..+4 -> b5 tier 0');

    // 46c: Multi-block tooltip lines (plain-English copy, zero emdashes)
    const tip2 = projection.formatNextBlockTooltipLine(b2, proj);
    const tip2c = projection.formatNextBlockTooltipLine(b2c, proj);
    const tip5 = projection.formatNextBlockTooltipLine(b5, proj);
    assert(tip2 && tip2.text.includes('In ~2 blocks (~20m)') && !tip2.text.includes('\u2014'), `46c: tip2=${tip2 && tip2.text}`);
    assert(tip2c && tip2c.text.includes('In ~2 blocks (~20m)') && tip2c.text.includes('CPFP'), `46c: tip2c=${tip2c && tip2c.text}`);
    assert(tip5 && tip5.text.includes('In 5+ blocks'), `46c: tip5=${tip5 && tip5.text}`);

    // 46d: Contested flat floor spanning Blocks +1..+3 matches +1, +2, and +3
    const rawContested = {
        ...rawMulti,
        generation: 11,
        cutoff_fee: 200,
        cutoff_vsize: 100,
        cutoff_contested: true,
        upcoming_blocks: [
            { ...rawMulti.upcoming_blocks[0], cutoff_fee: 200, cutoff_vsize: 100, cutoff_contested: true },
            { ...rawMulti.upcoming_blocks[1], cutoff_fee: 100, cutoff_vsize: 100, cutoff_contested: false },
            { ...rawMulti.upcoming_blocks[2], is_full_block: false, cutoff_fee: 0, cutoff_vsize: 1, cutoff_contested: false }
        ]
    };
    const projCont = projection.buildNextBlockIndex(rawContested);
    const bFloor = { txid: idFloor, fee: 200, vsize: 100, feeRate: 2, feePending: false };
    const cf = projection.classifyBlipBlock(bFloor, projCont, {});
    assert(cf.state === 'contested' && cf.block === 1 && cf.throughBlock === 3,
        `46d: flat floor must span 1..=3, got ${JSON.stringify(cf)}`);
    assert(projection.blipMatchesBlockMask(bFloor, projCont, 0b0001), '46d: contested 1..=3 matches +1');
    assert(projection.blipMatchesBlockMask(bFloor, projCont, 0b0010), '46d: contested 1..=3 matches +2');
    assert(projection.blipMatchesBlockMask(bFloor, projCont, 0b0100), '46d: contested 1..=3 matches +3');
    assert(!projection.blipMatchesBlockMask(bFloor, projCont, 0b1000), '46d: contested 1..=3 does not match +4');
    const tipCont = projection.formatNextBlockTooltipLine(bFloor, projCont);
    assert(tipCont && tipCont.text.includes('In ~1\u20133 blocks') && !tipCont.text.includes('\u2014'),
        `46d: contested span tooltip=${tipCont && tipCont.text}`);

    // 46e: hbV2SetSpotlightFilter with 4-bit mask + hbV2StepSpotlight across +2|+3 only
    const seg = { type: 'flatline', x_start: 0, x_end: null, blips: [b1, b2, b2c, b3, b4, b5], _colBlips: new Map() };
    for (const bx of seg.blips) seg._colBlips.set(bx.gridX, [bx]);
    s.timeline = [seg];
    s.virtualX = 100;
    projection.installNextBlockProjection(s, rawMulti, { animate: false, nowSec: t0 });
    window.hbV2SetSpotlightFilter(0, 0, 0b0110); // +2 and +3 only
    assert(s._spotlightBlockMask === 0b0110 && s._spotlightNextBlock === false,
        '46e: hbV2SetSpotlightFilter(0, 0, 0b0110) sets _spotlightBlockMask=6, _spotlightNextBlock=false');
    const step1 = JSON.parse(sse.hbV2StepSpotlight(1));
    const step2 = JSON.parse(sse.hbV2StepSpotlight(1));
    const step3 = JSON.parse(sse.hbV2StepSpotlight(1));
    assert(step1.total === 3 && step1.txid === id2, `46e: step1 expected b2 (1/3), got ${JSON.stringify(step1)}`);
    assert(step2.txid === id2Cpfp && step2.index === 2, `46e: step2 expected b2c (2/3), got ${JSON.stringify(step2)}`);
    assert(step3.txid === id3 && step3.index === 3, `46e: step3 expected b3 (3/3), got ${JSON.stringify(step3)}`);

    // 46f: Option #1 color mode & relative brightness across LOD, Batched, and Zoom > 4
    //      Single-block (+4) preserves fee-rate colors at 1.00; multi-block (+3|+4 or +1..+4)
    //      recolors bricks cleanly by matched block accent with relative brightness and ZERO
    //      top-edge pancake stripes at zoom > 4.
    const makeCaptureCtx = () => {
        const drawn = [];
        let fillStyle = '';
        let strokeStyle = '';
        let curRects = [];
        let pMinX = Infinity, pMinY = Infinity, pMaxX = -Infinity, pMaxY = -Infinity;
        const trackPt = (x, y) => {
            if (x < pMinX) pMinX = x;
            if (y < pMinY) pMinY = y;
            if (x > pMaxX) pMaxX = x;
            if (y > pMaxY) pMaxY = y;
        };
        const parseRgba = (s) => {
            const m = /^rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*([0-9.]+)\s*\)$/.exec(String(s));
            return m ? { rgb: `${m[1]},${m[2]},${m[3]}`, alpha: parseFloat(m[4]) } : null;
        };
        const record = (x, y, w, h) => {
            const parsed = parseRgba(fillStyle);
            drawn.push({ style: fillStyle, rgb: parsed ? parsed.rgb : '', alpha: parsed ? parsed.alpha : NaN, x, y, w, h });
        };
        const ctx = {
            get fillStyle() { return fillStyle; }, set fillStyle(v) { fillStyle = String(v); },
            get strokeStyle() { return strokeStyle; }, set strokeStyle(v) { strokeStyle = String(v); },
            lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '', font: '', textBaseline: 'alphabetic',
            beginPath() { curRects = []; pMinX = Infinity; pMinY = Infinity; pMaxX = -Infinity; pMaxY = -Infinity; },
            rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            moveTo(x, y) { trackPt(x, y); },
            lineTo(x, y) { trackPt(x, y); },
            quadraticCurveTo(_cx, _cy, x, y) { trackPt(x, y); },
            arcTo(_x1, _y1, x2, y2) { trackPt(x2, y2); },
            roundRect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            fill() {
                if (curRects.length > 0) {
                    for (const r of curRects) record(r.x, r.y, r.w, r.h);
                } else if (isFinite(pMinX) && isFinite(pMaxX)) {
                    record(pMinX, pMinY, pMaxX - pMinX, pMaxY - pMinY);
                }
                curRects = [];
            },
            stroke() { curRects = []; },
            fillRect(x, y, w, h) { record(x, y, w, h); },
            strokeRect() {}, closePath() {},
            save() {}, restore() {}, fillText() {}, setLineDash() {},
            createLinearGradient() { return { addColorStop() {} }; },
        };
        const hasFill = (rgb, alpha) => drawn.some((d) => d.rgb === rgb && Math.abs(d.alpha - alpha) < 1e-2);
        return { ctx, drawn, hasFill };
    };

    s.width = 1280; s.height = 600; s.viewOffset = 0; s.dpr = 1;
    s._pinnedTxid = null; s._pinnedBlip = null;
    // Reset to settled rawMulti with no active fade
    projection.installNextBlockProjection(s, rawMulti, { animate: false, nowSec: t0 + 10 });

    // Single-block (+4): preserves b4 fee color rgba(59, 150, 200, 1.00) at all zoom levels
    window.hbV2SetSpotlightFilter(0, 0, 0b1000);
    for (const z of [0.2, 1.0, 6.0]) {
        const cap = makeCaptureCtx();
        s.zoom = z;
        if (z < 0.5) render.drawFlatlineBlipsLOD(cap.ctx, seg, -50, 200, 300, z, t0 + 10);
        else render.drawFlatlineSegment(cap.ctx, seg, 100, -50, 200, 300, '#2dd4bf', true, t0 + 10, 60, true);
        assert(cap.hasFill('59,150,200', 1.0),
            `46f: single +4 at zoom=${z} must keep fee-rate color at 1.00, got ${JSON.stringify(cap.drawn.map((d) => d.style))}`);
    }

    // Multi-block (+3 + +4): relative brightness -> +3 lime at 1.00, +4 violet at 0.84, ZERO horizontal stripes at zoom=6
    window.hbV2SetSpotlightFilter(0, 0, 0b1100);
    for (const z of [0.2, 1.0, 6.0]) {
        const cap = makeCaptureCtx();
        s.zoom = z;
        if (z < 0.5) render.drawFlatlineBlipsLOD(cap.ctx, seg, -50, 200, 300, z, t0 + 10);
        else render.drawFlatlineSegment(cap.ctx, seg, 100, -50, 200, 300, '#2dd4bf', true, t0 + 10, 60, true);
        assert(cap.hasFill('163,230,53', 1.0),
            `46f: +3|+4 at zoom=${z} must draw +3 in lime at 1.00, got ${JSON.stringify(cap.drawn.map((d) => d.style))}`);
        assert(cap.hasFill('155,130,243', 0.84),
            `46f: +3|+4 at zoom=${z} must draw +4 in violet at 0.84, got ${JSON.stringify(cap.drawn.map((d) => d.style))}`);
        if (z === 6.0) {
            const stripes = cap.drawn.filter((d) => d.h > 0 && d.h <= 2.5);
            assert(stripes.length === 0,
                `46f: zoom=6 must NOT draw 2px top-edge horizontal stripes, got ${JSON.stringify(stripes)}`);
        }
    }

    // All 4 blocks (+1..+4): stepped block hues +1 orange 1.00, +2 sky cyan 0.84, +3 lime 0.70, +4 violet 0.58
    window.hbV2SetSpotlightFilter(0, 0, 0b1111);
    for (const z of [0.2, 1.0, 6.0]) {
        const cap = makeCaptureCtx();
        s.zoom = z;
        if (z < 0.5) render.drawFlatlineBlipsLOD(cap.ctx, seg, -50, 200, 300, z, t0 + 10);
        else render.drawFlatlineSegment(cap.ctx, seg, 100, -50, 200, 300, '#2dd4bf', true, t0 + 10, 60, true);
        assert(cap.hasFill('247,147,26', 1.0), `46f: +1..+4 z=${z} +1 orange 1.00`);
        assert(cap.hasFill('56,189,248', 0.84), `46f: +1..+4 z=${z} +2 sky cyan 0.84`);
        assert(cap.hasFill('163,230,53', 0.70), `46f: +1..+4 z=${z} +3 lime 0.70`);
        assert(cap.hasFill('155,130,243', 0.58), `46f: +1..+4 z=${z} +4 violet 0.58`);
    }

    // Also smoke-render an active projection transition across all 3 zoom levels
    projection.installNextBlockProjection(s, rawContested, { nowSec: t0 + 11 });
    for (const z of [0.2, 1.0, 6.0]) {
        const cap = makeCaptureCtx();
        s.zoom = z;
        if (z < 0.5) render.drawFlatlineBlipsLOD(cap.ctx, seg, -50, 200, 300, z, t0 + 11.2);
        else render.drawFlatlineSegment(cap.ctx, seg, 100, -50, 200, 300, '#2dd4bf', true, t0 + 11.2, 60, true);
        assert(cap.drawn.length > 0, `46f: transition draw at z=${z} must render rects`);
    }
    window.hbV2SetSpotlightFilter(0, 0, 0);
});

runScenario('47. Adversarial PR D hardening: 5-tier fade monotonicity, _excColsBySeg invalidation, mixed-block LOD cache, tooltips & guards', () => {
    const t0 = 1_700_030_000;
    const s = resetState({ virtualX: 400, width: 1200, height: 600, zoom: 1.0, viewOffset: 0 });
    const seg = s.timeline[0];
    seg.x_start = 0;

    const parseAlpha = (style) => {
        const m = /,\s*([0-9.]+)\)$/.exec(String(style));
        return m ? parseFloat(m[1]) : NaN;
    };
    const makeSpy = () => {
        const drawn = [];
        let fillStyle = '';
        let curRects = [];
        const ctx = {
            get fillStyle() { return fillStyle; }, set fillStyle(v) { fillStyle = String(v); },
            strokeStyle: '', lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '', font: '', textBaseline: 'alphabetic',
            beginPath() { curRects = []; },
            rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            fill() {
                for (const r of curRects) drawn.push({ style: fillStyle, alpha: parseAlpha(fillStyle), x: r.x, y: r.y, w: r.w, h: r.h });
                curRects = [];
            },
            stroke() { curRects = []; },
            fillRect(x, y, w, h) { drawn.push({ style: fillStyle, alpha: parseAlpha(fillStyle), x, y, w, h }); },
            strokeRect() {}, moveTo() {}, lineTo() {}, quadraticCurveTo() {}, arcTo() {}, closePath() {},
            save() {}, restore() {}, fillText() {}, setLineDash() {},
            createLinearGradient() { return { addColorStop() {} }; },
        };
        return { ctx, drawn };
    };

    const mkMulti = (gen, c1, c2, c3, c4, opts = {}) => ({
        generation: gen,
        computed_at: t0 + gen,
        package_aware: true,
        is_full_block: true,
        cutoff_fee: c1 * 100,
        cutoff_vsize: 100,
        cutoff_contested: !!opts.b1Contested,
        contested_through_block: opts.b1Through || 0,
        tied_at_cutoff_count: 0,
        tied_slots_remaining_vb: 0,
        projected_tx_count: 10,
        projected_vbytes: 1000,
        projected_weight: 4000,
        projected_total_fees: 10000,
        included_exceptions: opts.b1Inc || [],
        included_tail_exceptions: [],
        excluded_exceptions: opts.b1Exc || [],
        excluded_tail_exceptions: [],
        later_parent_blocked_exceptions: opts.laterBlocked || [],
        upcoming_blocks: [
            { block_offset: 2, is_full_block: true, cutoff_fee: c2 * 100, cutoff_vsize: 100, cutoff_contested: false, contested_through_block: 0, tied_at_cutoff_count: 0, tied_slots_remaining_vb: 0, tx_count: 10, vbytes: 1000, weight: 4000, total_fees: 5000, cpfp_rescued_count: 0, included_exceptions: opts.b2Inc || [], included_tail_exceptions: [], excluded_exceptions: [] },
            { block_offset: 3, is_full_block: true, cutoff_fee: c3 * 100, cutoff_vsize: 100, cutoff_contested: false, contested_through_block: 0, tied_at_cutoff_count: 0, tied_slots_remaining_vb: 0, tx_count: 10, vbytes: 1000, weight: 4000, total_fees: 3000, cpfp_rescued_count: 0, included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: [] },
            { block_offset: 4, is_full_block: opts.b4Full !== false, cutoff_fee: c4 * 100, cutoff_vsize: 100, cutoff_contested: false, contested_through_block: 0, tied_at_cutoff_count: 0, tied_slots_remaining_vb: 0, tx_count: 10, vbytes: 1000, weight: 4000, total_fees: 1000, cpfp_rescued_count: 0, included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: opts.b4Exc || [] },
        ],
    });

    // 47a: Exact 5-tier transition monotonicity (zero upward flash on +4->5+, zero overshoot on +1->+2 and +2->+3)
    const idDrop = txid(47001); // 1.5 sat/vB: +4 -> 5+ (tier 1 -> 0)
    const idShift12 = txid(47002); // 12 sat/vB: +1 -> +2 (tier 4 -> 3)
    const idShift23 = txid(47003); // 5.5 sat/vB: +2 -> +3 (tier 3 -> 2)
    const bDrop = sse.buildBlip({ txid: idDrop, fee: 150, vsize: 100, value: 10000, first_seen: t0 - 30, flags: 0 }, 20, 20, 0, t0 - 30, false);
    const bShift12 = sse.buildBlip({ txid: idShift12, fee: 1200, vsize: 100, value: 10000, first_seen: t0 - 25, flags: 0 }, 40, 40, 0, t0 - 25, false);
    const bShift23 = sse.buildBlip({ txid: idShift23, fee: 550, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 60, 60, 0, t0 - 20, false);
    for (const bx of [bDrop, bShift12, bShift23]) sse.registerBlipInSeg(seg, bx);

    window.hbV2SetSpotlightFilter(0, 0, 0b1111);

    for (const mode of ['batched', 'lod']) {
        projection.installNextBlockProjection(s, mkMulti(1, 10, 5, 2, 1), { animate: false, nowSec: t0 });
        projection.installNextBlockProjection(s, mkMulti(2, 15, 6, 3, 2), { animate: true, nowSec: t0 + 1 });
        let prevDropAlpha = 1.0;
        let sawMid23 = false;
        for (const dt of [0.05, 0.20, 0.45, 0.70, 0.95, 1.35]) {
            const spy = makeSpy();
            const z = mode === 'lod' ? 0.2 : 1.0;
            s.zoom = z;
            if (mode === 'lod') render.drawFlatlineBlipsLOD(spy.ctx, seg, 0, 200, 300, z, t0 + 1 + dt);
            else render.drawFlatlineSegment(spy.ctx, seg, 400, 0, 200, 300, '#2dd4bf', true, t0 + 1 + dt, 60, true);

            // Match rects by column screen X (gridX * zoom): 20*z, 40*z, 60*z
            const nearX = (gx) => spy.drawn.find((d) => Math.abs(d.x - gx * z) <= Math.max(2, 4 * z));
            const rDrop = nearX(20);
            const r12 = nearX(40);
            const r23 = nearX(60);
            assert(rDrop && r12 && r23, `47a(${mode}, dt=${dt}): expected all 3 rects`);
            assert(rDrop.alpha <= 0.58 + 1e-3 && rDrop.alpha <= prevDropAlpha + 1e-3,
                `47a(${mode}, dt=${dt}): +4->5+ flashed upward! prev=${prevDropAlpha} cur=${rDrop.alpha}`);
            prevDropAlpha = rDrop.alpha;
            assert(r12.alpha >= 0.84 - 1e-3 && r12.alpha <= 1.00 + 1e-3,
                `47a(${mode}, dt=${dt}): +1->+2 overshot [0.84, 1.00]: got ${r12.alpha}`);
            assert(r23.alpha >= 0.70 - 1e-3 && r23.alpha <= 0.84 + 1e-3,
                `47a(${mode}, dt=${dt}): +2->+3 overshot [0.70, 0.84]: got ${r23.alpha}`);
            if (dt === 0.45 && r23.alpha > 0.71 && r23.alpha < 0.83) sawMid23 = true;
        }
        assert(prevDropAlpha <= 0.11, `47a(${mode}): +4->5+ must settle at 0.10, got ${prevDropAlpha}`);
        assert(sawMid23, `47a(${mode}): +2->+3 must smoothly interpolate inside (0.70, 0.84) at dt=0.45`);
    }

    // 47b: _excColsBySeg invalidation on shiftSegmentBlips AND equal-length RBF replace
    const idExc1 = txid(47010);
    const idExc2 = txid(47011);
    const bExc1 = sse.buildBlip({ txid: idExc1, fee: 50, vsize: 100, value: 10000, first_seen: t0 - 15, flags: 0 }, 80, 80, 0, t0 - 15, false);
    sse.registerBlipInSeg(seg, bExc1);
    projection.installNextBlockProjection(s, mkMulti(3, 10, 5, 2, 1, { b2Inc: [projection.exceptionKey(idExc1), projection.exceptionKey(idExc2)] }), { animate: false, nowSec: t0 + 10 });
    window.hbV2SetSpotlightFilter(0, 0, 0b0010); // +2 only

    // First draw populates _excColsBySeg at gridX=80
    const spyPreShift = makeSpy();
    s.zoom = 0.2;
    render.drawFlatlineBlipsLOD(spyPreShift.ctx, seg, 0, 300, 300, 0.2, t0 + 10);
    assert(spyPreShift.drawn.some((d) => Math.abs(d.x - 80 * 0.2) <= 2 && Math.abs(d.alpha - 1.0) < 1e-3),
        '47b: bExc1 should highlight at gridX=80 before shift');

    const vBefore = seg._colVersion || 0;
    placement.shiftSegmentBlips(seg, 100);
    assert((seg._colVersion || 0) > vBefore, '47b: shiftSegmentBlips must bump seg._colVersion');
    const spyPostShift = makeSpy();
    render.drawFlatlineBlipsLOD(spyPostShift.ctx, seg, 0, 400, 300, 0.2, t0 + 10);
    assert(spyPostShift.drawn.some((d) => Math.abs(d.x - 180 * 0.2) <= 2 && Math.abs(d.alpha - 1.0) < 1e-3),
        '47b: bExc1 must highlight at shifted gridX=180 after shiftSegmentBlips');

    // Equal-length RBF replace: remove bExc1 (now at 180) and add bExc2 at 240
    const lenBefore = seg.blips.length;
    const vPreRbf = seg._colVersion || 0;
    placement.removeBlipFromArray(seg, bExc1);
    const bExc2 = sse.buildBlip({ txid: idExc2, fee: 50, vsize: 100, value: 10000, first_seen: t0 - 5, flags: 0 }, 240, 240, 0, t0 - 5, false);
    sse.registerBlipInSeg(seg, bExc2);
    assert(seg.blips.length === lenBefore && (seg._colVersion || 0) > vPreRbf,
        '47b: equal-length RBF remove+register must bump seg._colVersion');
    const spyPostRbf = makeSpy();
    render.drawFlatlineBlipsLOD(spyPostRbf.ctx, seg, 0, 400, 300, 0.2, t0 + 10);
    assert(spyPostRbf.drawn.some((d) => Math.abs(d.x - 240 * 0.2) <= 2 && Math.abs(d.alpha - 1.0) < 1e-3),
        '47b: equal-length RBF replacement must invalidate _excColsBySeg and highlight new column 240');

    // 47c: Mixed-block LOD column parity + col._spotCache reuse + 2-slot classifyBlipBlock cache
    const idMixHi = txid(47020);
    const idMixLo = txid(47021);
    const bMixHi = sse.buildBlip({ txid: idMixHi, fee: 2000, vsize: 100, value: 10000, first_seen: t0 - 10, flags: 0 }, 300, 300, 0, t0 - 10, false);
    const bMixLo = sse.buildBlip({ txid: idMixLo, fee: 50, vsize: 100, value: 10000, first_seen: t0 - 10, flags: 0 }, 300, 300, 6, t0 - 10, false);
    sse.registerBlipInSeg(seg, bMixHi);
    sse.registerBlipInSeg(seg, bMixLo);
    window.hbV2SetSpotlightFilter(0, 0, 0b0001); // Next Block only
    const spyMix = makeSpy();
    render.drawFlatlineBlipsLOD(spyMix.ctx, seg, 250, 350, 300, 0.2, t0 + 10);
    const colMix = seg._colBlips.get(300);
    const mixRects = spyMix.drawn.filter((d) => Math.abs(d.x - 300 * 0.2) <= 2);
    assert(mixRects.some((d) => Math.abs(d.alpha - 1.0) < 1e-3) && mixRects.some((d) => Math.abs(d.alpha - 0.10) < 1e-3),
        `47c: mixed +1/5+ column must draw BOTH 1.00 and 0.10 rects without flattening 5+, got ${JSON.stringify(mixRects)}`);
    const cachedSpot = colMix._spotCache;
    assert(cachedSpot && cachedSpot.runs.length >= 8, '47c: col._spotCache must cache per-column spotlight runs');
    render.drawFlatlineBlipsLOD(makeSpy().ctx, seg, 250, 350, 300, 0.2, t0 + 10);
    assert(colMix._spotCache === cachedSpot, '47c: repeated LOD frame must reuse col._spotCache by reference');
    window.hbV2SetSpotlightFilter(0, 0, 0b0011);
    render.drawFlatlineBlipsLOD(makeSpy().ctx, seg, 250, 350, 300, 0.2, t0 + 10);
    assert(colMix._spotCache !== cachedSpot, '47c: changing blockMask must rebuild col._spotCache');

    // 2-slot classifyBlipBlock cache hit + fee-mutation invalidation
    const projA = projection.buildNextBlockIndex(mkMulti(10, 10, 5, 2, 1));
    const projB = projection.buildNextBlockIndex(mkMulti(11, 25, 15, 5, 2));
    const probe = { txid: txid(47030), fee: 2000, vsize: 100, feePending: false };
    assert(projection.classifyBlipBlock(probe, projA, {}).block === 1, '47c: probe in projA -> +1');
    assert(projection.classifyBlipBlock(probe, projB, {}).block === 2, '47c: probe in projB -> +2');
    assert(probe._projEpoch === projB.epoch && probe._projPrevEpoch === projA.epoch, '47c: 2-slot epoch cache retains both active projections without pinning object refs');
    probe.fee = 3000; // now 30 sat/vB -> +1 in projB
    assert(projection.classifyBlipBlock(probe, projB, {}).block === 1, '47c: mutating blip.fee invalidates 2-slot cache');

    // 47d: Tooltips, later_parent_blocked_exceptions, lastUp.excluded, explicit contested_through_block,
    //      minCutoffRateForBlockMask spillover, hostile inputs, sameProjectionCutoffAndSets, and Band mask preservation
    const idLpbHi = txid(47040);
    const idLpbLo = txid(47041);
    const idB4Exc = txid(47042);
    const projRich = projection.buildNextBlockIndex(mkMulti(20, 10, 5, 2, 1, {
        b1Contested: true,
        b1Through: 3,
        laterBlocked: [projection.exceptionKey(idLpbHi), projection.exceptionKey(idLpbLo)],
        b4Exc: [projection.exceptionKey(idB4Exc)],
    }));
    const bLpbHi = { txid: idLpbHi, fee: 2000, vsize: 100, feePending: false };
    const bLpbLo = { txid: idLpbLo, fee: 400, vsize: 100, feePending: false };
    const bB4Exc = { txid: idB4Exc, fee: 150, vsize: 100, feePending: false };
    assert(projection.classifyBlipNextBlock(bLpbHi, projRich) === 'later_blocked', '47d: high-fee later_parent_blocked -> B1 later_blocked');
    assert(projection.classifyBlipNextBlock(bLpbLo, projRich) === 'later', '47d: below-B1 later_parent_blocked -> B1 later');
    assert(projection.classifyBlipBlock(bLpbLo, projRich, {}).state === 'later_blocked', '47d: below-B1 later_parent_blocked -> multi-block later_blocked');
    const tipLpb = projection.formatNextBlockTooltipLine(bLpbLo, projRich);
    assert(tipLpb && tipLpb.text.includes('In 5+ blocks') && tipLpb.text.includes('Blocked by lower-fee parent'),
        `47d: later_blocked tooltip=${tipLpb && tipLpb.text}`);
    const tipB4Exc = projection.formatNextBlockTooltipLine(bB4Exc, projRich);
    assert(tipB4Exc && tipB4Exc.text.includes('In 5+ blocks') && tipB4Exc.text.includes('too large') && !tipB4Exc.text.includes('<'),
        `47d: lastUp.excluded high-fee tx must explain size tail-skip without claiming < cutoff, got ${tipB4Exc && tipB4Exc.text}`);

    // Explicit contested_through_block=3 + minCutoffRateForBlockMask spillover into +3
    const bCont = { txid: txid(47043), fee: 1000, vsize: 100, feePending: false };
    const cCont = projection.classifyBlipBlock(bCont, projRich, {});
    assert(cCont.state === 'contested' && cCont.block === 1 && cCont.throughBlock === 3,
        `47d: explicit contested_through_block=3 respected, got ${JSON.stringify(cCont)}`);
    const projSpill = projection.buildNextBlockIndex(mkMulti(21, 2, 40, 2, 1, { b1Contested: true, b1Through: 3 }));
    const minRateB2 = projection.minCutoffRateForBlockMask(projSpill, 0b0010);
    assert(Math.abs(minRateB2 - 2.0) < 1e-6,
        `47d: minCutoffRateForBlockMask(+2) must respect Block 1 contested spillover at 2 sat/vB, got ${minRateB2}`);

    // Hostile inputs: NaN/out-of-range block_offset, NaN compareFeeRateExact, negative blockMask
    const hostile = mkMulti(22, 10, 5, 2, 1);
    hostile.upcoming_blocks.push({ ...hostile.upcoming_blocks[0], block_offset: NaN });
    hostile.upcoming_blocks.push({ ...hostile.upcoming_blocks[0], block_offset: 99 });
    hostile.upcoming_blocks.reverse();
    const normHostile = projection.buildNextBlockIndex(hostile);
    assert(normHostile.upcoming.map((u) => u.blockOffset).join(',') === '2,3,4',
        `47d: buildNextBlockIndex must strip NaN/out-of-range and sort, got ${normHostile.upcoming.map((u) => u.blockOffset)}`);
    assert(projection.compareFeeRateExact(NaN, 100, normHostile) === -1, '47d: compareFeeRateExact(NaN) must return -1 without throwing');
    assert(projection.compareFeeRateExact(100, 0, normHostile) === -1, '47d: compareFeeRateExact(vsize=0) must return -1 without throwing');
    assert(projection.normalizeBlockMask(-1) === 0, '47d: negative blockMask must normalize to 0');

    // installNextBlockProjection refreshes in place on identical cutoffs/sets, and replaces on
    // laterParentBlocked, contestedThroughBlock, or upcoming includedCpfp changes.
    window.hbV2SetSpotlightFilter(0, 0, 0b1111);
    const instA = projection.installNextBlockProjection(s, mkMulti(30, 10, 5, 2, 1), { animate: false, nowSec: t0 + 30 });
    const instSame = projection.installNextBlockProjection(s, mkMulti(31, 10, 5, 2, 1), { animate: true, nowSec: t0 + 31 });
    assert(instSame === instA && instSame.generation === 31, '47d: identical cutoffs/sets must refresh in place');
    const instDiffLpb = projection.installNextBlockProjection(s, mkMulti(32, 10, 5, 2, 1, { laterBlocked: ['0000000000000001'] }), { animate: true, nowSec: t0 + 32 });
    assert(instDiffLpb !== instA, '47d: laterParentBlocked diff must replace projection');
    const instDiffSpan = projection.installNextBlockProjection(s, mkMulti(33, 10, 5, 2, 1, { laterBlocked: ['0000000000000001'], b1Contested: true, b1Through: 3 }), { animate: true, nowSec: t0 + 33 });
    assert(instDiffSpan !== instDiffLpb, '47d: contestedThroughBlock diff must replace projection');
    const instDiffUp = projection.installNextBlockProjection(s, mkMulti(34, 10, 5, 2, 1, { laterBlocked: ['0000000000000001'], b1Contested: true, b1Through: 3, b2Inc: ['0000000000000002'] }), { animate: true, nowSec: t0 + 34 });
    assert(instDiffUp !== instDiffSpan, '47d: upcoming includedCpfp diff must replace projection');

    // hbV2SetSpotlightBand must preserve active _spotlightBlockMask (0b0110)
    window.hbV2SetSpotlightFilter(0, 0, 0b0110);
    window.hbV2SetSpotlightBand(2);
    assert(s._spotlightBlockMask === 0b0110 && s._spotlightBandMask === (1 << 2),
        `47d: hbV2SetSpotlightBand must preserve _spotlightBlockMask=6, got mask=${s._spotlightBlockMask} bandMask=${s._spotlightBandMask}`);

    // Detailed zoom (> 4x) with multi-block + X-Ray AND filter during active nbTrans must NOT
    // flash a dimmed non-matching brick into projected-block orange/gold.
    const segZ = { type: 'flatline', x_start: 0, x_end: null, blips: [], _colBlips: new Map() };
    const bNoTaproot = sse.buildBlip({ txid: txid(47099), fee: 5000, vsize: 100, value: 10000, first_seen: t0 - 10, flags: 0 }, 50, 50, 0, t0 - 10, false);
    bNoTaproot.color = 'rgba(52, 179, 122, ';
    sse.registerBlipInSeg(segZ, bNoTaproot);
    s.timeline = [segZ];
    s.zoom = 6.0; s.viewOffset = 0;
    window.hbV2SetSpotlightFilter(0, 1 << 3, 0b0011); // Taproot X-Ray + Blocks +1 & +2
    projection.installNextBlockProjection(s, mkMulti(40, 10, 5, 2, 1), { animate: false, nowSec: t0 + 40 });
    projection.installNextBlockProjection(s, mkMulti(41, 12, 6, 3, 2), { animate: true, nowSec: t0 + 41 });
    const zFills = [];
    let zStyle = '';
    const zCtx = {
        get fillStyle() { return zStyle; }, set fillStyle(v) { zStyle = String(v); },
        strokeStyle: '', lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '', font: '', textBaseline: 'alphabetic',
        beginPath() {}, rect() {}, moveTo() {}, lineTo() {}, quadraticCurveTo() {}, arcTo() {}, roundRect() {},
        fill() { zFills.push(zStyle); }, stroke() {}, fillRect() { zFills.push(zStyle); }, strokeRect() {}, closePath() {},
        save() {}, restore() {}, fillText() {}, setLineDash() {}, createLinearGradient() { return { addColorStop() {} }; },
    };
    render.drawFlatlineSegment(zCtx, segZ, 200, 0, 200, 300, '#2dd4bf', true, t0 + 41.2, 60, true);
    assert(!zFills.some((st) => st.includes('247, 147, 26') || st.includes('56, 189, 248')),
        `47d: dimmed non-Taproot brick at zoom=6 during nbTrans must NOT flash block orange/cyan, got ${JSON.stringify(zFills)}`);
    assert(zFills.some((st) => st.includes('52, 179, 122')),
        `47d: dimmed non-Taproot brick at zoom=6 must stay its dimmed fee color, got ${JSON.stringify(zFills)}`);
    window.hbV2SetSpotlightFilter(0, 0, 0);
});

// ── Scenario 48: Reveal/dense halo suppression, Bloom+SMI 3-slot cache, & block-mask toggle transition reset ──
runScenario('48. Spotlight halos suppress during reveal/carry & dense blocks; 64K Bloom + 3-slot cache parity', () => {
    const t0 = 1797860000;
    const s = resetState({ zoom: 1.0, width: 1200, height: 600, viewOffset: 0, virtualX: 300 });
    const raw = {
        generation: 1,
        computed_at: t0,
        package_aware: true,
        is_full_block: true,
        cutoff_fee: 1000,
        cutoff_vsize: 100, // 10 sat/vB
        cutoff_contested: false,
        projected_tx_count: 5400,
        projected_vbytes: 998000,
        projected_weight: 3992000,
        projected_total_fees: 2000000,
        included_exceptions: [txid(48001).slice(-16)],
        included_tail_exceptions: [],
        excluded_exceptions: [txid(48002).slice(-16)],
        excluded_tail_exceptions: [],
        later_parent_blocked_exceptions: [txid(48003).slice(-16)],
        upcoming_blocks: [{
            block_offset: 2,
            is_full_block: true,
            cutoff_fee: 500,
            cutoff_vsize: 100, // 5 sat/vB
            cutoff_contested: false,
            tx_count: 4200,
            vbytes: 998000,
            weight: 3992000,
            total_fees: 1000000,
            included_exceptions: [txid(48004).slice(-16)],
            included_tail_exceptions: [],
            excluded_exceptions: [],
        }],
    };
    const p1 = projection.installNextBlockProjection(s, raw, { animate: false, nowSec: t0 });
    assert(p1.excBloomValid === true && p1.excBloom instanceof Uint32Array,
        '48: 16-hex mainnet exception keys must enable 64K-bit Bloom filter');

    // Bloom + 3-slot SMI cache parity across all exception classes & plain bricks
    const bCpfp1 = sse.buildBlip({ txid: txid(48001), fee: 100, vsize: 100, value: 10000, first_seen: t0 }, 10, 10, 0, t0, false);
    const bExc1 = sse.buildBlip({ txid: txid(48002), fee: 2000, vsize: 100, value: 10000, first_seen: t0 }, 15, 15, 0, t0, false);
    const bLpb = sse.buildBlip({ txid: txid(48003), fee: 2000, vsize: 100, value: 10000, first_seen: t0 }, 20, 20, 0, t0, false);
    const bCpfp2 = sse.buildBlip({ txid: txid(48004), fee: 100, vsize: 100, value: 10000, first_seen: t0 }, 25, 25, 0, t0, false);
    const bPlain1 = sse.buildBlip({ txid: txid(48010), fee: 1500, vsize: 100, value: 10000, first_seen: t0 }, 30, 30, 0, t0, false);
    const bPlain2 = sse.buildBlip({ txid: txid(48011), fee: 700, vsize: 100, value: 10000, first_seen: t0 }, 35, 35, 0, t0, false);
    const bPlainLater = sse.buildBlip({ txid: txid(48012), fee: 100, vsize: 100, value: 10000, first_seen: t0 }, 40, 40, 0, t0, false);

    assert(projection.classifyBlipBlock(bCpfp1, p1).state === 'cpfp' && projection.classifyBlipBlock(bCpfp1, p1).block === 1, '48: B1 CPFP via Bloom');
    assert(projection.classifyBlipBlock(bExc1, p1).block === 2 && projection.classifyBlipBlock(bExc1, p1).state === 'in', '48: B1 excluded falls into B2');
    assert(projection.classifyBlipBlock(bLpb, p1).state === 'later_blocked', '48: laterParentBlocked via Bloom');
    assert(projection.classifyBlipBlock(bCpfp2, p1).block === 2 && projection.classifyBlipBlock(bCpfp2, p1).state === 'cpfp', '48: B2 CPFP via Bloom');
    assert(projection.classifyBlipBlock(bPlain1, p1).block === 1 && projection.classifyBlipBlock(bPlain1, p1).state === 'in', '48: B1 plain fast-path');
    assert(projection.classifyBlipBlock(bPlain2, p1).block === 2 && projection.classifyBlipBlock(bPlain2, p1).state === 'in', '48: B2 plain fast-path');
    assert(projection.classifyBlipBlock(bPlainLater, p1).state === 'later', '48: Later plain fast-path');

    // Dense projected block (> 40 txs) & active reveal/carry MUST suppress sparse orange halos
    const seg = { type: 'flatline', x_start: 0, x_end: null, blips: [], _colBlips: new Map() };
    bPlain1.color = 'rgba(40, 100, 168, ';
    sse.registerBlipInSeg(seg, bPlain1);
    s.timeline = [seg];
    window.hbV2SetSpotlightFilter(0, 0, 0b0001); // Solo Next Block (5,400 projected txs, 1 brick on canvas)
    const strokes = [];
    let curStroke = '';
    const haloCtx = {
        fillStyle: '', lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '', font: '', textBaseline: 'alphabetic',
        get strokeStyle() { return curStroke; }, set strokeStyle(v) { curStroke = String(v); },
        beginPath() {}, rect() {}, moveTo() {}, lineTo() {}, fill() {}, fillRect() {}, strokeRect() {}, closePath() {},
        stroke() { strokes.push(curStroke); },
        save() {}, restore() {}, fillText() {}, setLineDash() {}, createLinearGradient() { return { addColorStop() {} }; },
    };
    render.drawFlatlineSegment(haloCtx, seg, 300, 0, 300, 300, '#34b37a', true, t0 + 1, 60, true);
    assert(!strokes.some((st) => st.includes('247, 147, 26')),
        `48: dense Next Block spotlight (5,400 txs) with 1 visible brick must NOT flash orange sparse halos, got ${JSON.stringify(strokes)}`);

    // Even a sparse X-Ray filter must suppress halos while a block reveal is active
    window.hbV2SetSpotlightFilter(1 << 1, 0, 0);
    s._reveal = { phase: 'unfurl' };
    strokes.length = 0;
    render.drawFlatlineSegment(haloCtx, seg, 300, 0, 300, 300, '#34b37a', true, t0 + 1, 60, true);
    assert(strokes.length === 0 || !strokes.some((st) => st.includes('0.88)')),
        `48: active reveal unfurl must suppress sparse spotlight halos, got ${JSON.stringify(strokes)}`);
    s._reveal = null;

    // Toggling +2 clears any active _nextBlockTransitions so user toggles take effect crisply
    window.hbV2SetSpotlightFilter(0, 0, 0b0011);
    projection.installNextBlockProjection(s, { ...raw, generation: 2, cutoff_fee: 1100 }, { animate: true, nowSec: t0 + 5 });
    assert(Array.isArray(s._nextBlockTransitions) && s._nextBlockTransitions.length === 1, '48: expected active transition after tick');
    window.hbV2SetSpotlightFilter(0, 0, 0b0001); // toggle +2 off
    assert(s._nextBlockTransitions === null, '48: toggling +2 off must clear _nextBlockTransitions');
    window.hbV2SetSpotlightFilter(0, 0, 0);
});

// ── Scenario 49: Multi-block contested_dominant_block visual assignment ──
runScenario('49. Contested multi-block floor uses contested_dominant_block when selected and falls back cleanly', () => {
    const t0 = 1797861000;
    const rawDom = {
        generation: 1,
        computed_at: t0,
        package_aware: true,
        is_full_block: true,
        cutoff_fee: 100,
        cutoff_vsize: 100, // 1.0 sat/vB
        cutoff_contested: false,
        projected_tx_count: 3000,
        projected_vbytes: 998000,
        projected_weight: 3992000,
        projected_total_fees: 2000000,
        upcoming_blocks: [
            {
                block_offset: 2,
                is_full_block: true,
                cutoff_fee: 50,
                cutoff_vsize: 100, // 0.50 sat/vB
                cutoff_contested: false,
                tx_count: 4000,
                vbytes: 998000,
                weight: 3992000,
                total_fees: 900000,
            },
            {
                block_offset: 3,
                is_full_block: true,
                cutoff_fee: 20,
                cutoff_vsize: 125, // exact 0.16 sat/vB
                cutoff_contested: true,
                contested_through_block: 4,
                contested_dominant_block: 4,
                tied_at_cutoff_count: 5000,
                tied_slots_remaining_vb: 60625,
                tx_count: 2610,
                vbytes: 998000,
                weight: 3992000,
                total_fees: 200000,
            },
            {
                block_offset: 4,
                is_full_block: true,
                cutoff_fee: 17,
                cutoff_vsize: 110,
                cutoff_contested: false,
                tx_count: 4631,
                vbytes: 998000,
                weight: 3992000,
                total_fees: 160000,
            },
        ],
    };
    const pDom = projection.buildNextBlockIndex(rawDom);
    const bWall = { txid: txid(49001), fee: 20, vsize: 125, feePending: false };
    const cls = projection.classifyBlipBlock(bWall, pDom, {});
    assert(cls.state === 'contested' && cls.block === 3 && cls.throughBlock === 4,
        `49: expected contested 3..4, got ${JSON.stringify(cls)}`);
    // With all blocks (+1..+4) active, dominant block 4 wins so +4 isn't hidden under +3
    assert(projection.blipMatchedBlockOffset(bWall, pDom, 0b1111) === 4,
        `49: mask 0b1111 must map contested 3..4 floor to dominant block 4, got ${projection.blipMatchedBlockOffset(bWall, pDom, 0b1111)}`);
    assert(projection.blipMatchedBlockOffset(bWall, pDom, 0b1100) === 4,
        `49: mask +3,+4 must map to dominant block 4`);
    // With only +3 active, +3 still matches honestly
    assert(projection.blipMatchedBlockOffset(bWall, pDom, 0b0100) === 3,
        `49: solo +3 mask must still match block 3`);
    assert(projection.blipBlockSpotlightTier(bWall, pDom, 0b0100) === 1,
        `49: solo +3 contested tier must stay 1 (0.58)`);
    // With only +4 active, +4 matches
    assert(projection.blipMatchedBlockOffset(bWall, pDom, 0b1000) === 4,
        `49: solo +4 mask must match block 4`);
    // Legacy payload without contested_dominant_block falls back to earliest selected (3)
    const rawLegacy = JSON.parse(JSON.stringify(rawDom));
    delete rawLegacy.upcoming_blocks[1].contested_dominant_block;
    const pLeg = projection.buildNextBlockIndex(rawLegacy);
    assert(projection.blipMatchedBlockOffset(bWall, pLeg, 0b1111) === 3,
        `49: legacy payload without contested_dominant_block must fall back to earliest block 3`);
});

// ── Scenario 50: Wave 1 hardening (3 overnight leak fixes, per-column LOD exc cache, History exit gate, PARTIAL staleness) ──
runScenario('50. Wave 1 hardening: overnight leaks, integer proj epochs, per-col LOD exc cache, history exit & PARTIAL stale', () => {
    const t0 = 1797862000;
    const s = resetState({ zoom: 0.1, width: 1200, height: 600, viewOffset: 0, virtualX: 400 });

    // 50a: _removedTxids clears even while _hiddenTxMap has buffered arrivals (no overnight 30-50 MB leak)
    s._removedTxids = new Set([txid(50001), txid(50002)]);
    s._hiddenTxMap = new Map([[txid(50003), { txid: txid(50003), first_seen: t0 }]]);
    sse.maybeClearRemovedTxids(s);
    assert(s._removedTxids.size === 0, '50a: maybeClearRemovedTxids must clear even when _hiddenTxMap is non-empty');
    // Still protected while _pendingSnapshot is in flight
    s._removedTxids.add(txid(50004));
    s._pendingSnapshot = { stagingSeg: {} };
    sse.maybeClearRemovedTxids(s);
    assert(s._removedTxids.size === 1, '50a: maybeClearRemovedTxids must NOT clear while _pendingSnapshot is in flight');
    s._pendingSnapshot = null;

    // 50b: Off-screen sealed absorbing segment is swept by drawFrame 1 Hz timer (no 100-180 MB/night leak)
    const expiredSeg = {
        type: 'flatline',
        x_start: -50000,
        x_end: -49000,
        _hasAbsorbing: true,
        blips: [{
            txid: txid(50005),
            x: -49500,
            fadeStart: (Date.now() / 1000) - 20,
            particles: [{ offsetX: 1, offsetY: 1 }],
            _removed: false,
        }],
    };
    s._absorbingSegs = new Set([expiredSeg]);
    s._lastAbsorbSweepSec = 0;
    s.viewOffset = 0;
    const noopCtx = {
        fillStyle: '', strokeStyle: '', lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '',
        font: '', textBaseline: 'alphabetic', textAlign: 'left',
        beginPath() {}, rect() {}, arc() {}, moveTo() {}, lineTo() {}, quadraticCurveTo() {}, arcTo() {}, roundRect() {},
        fill() {}, stroke() {}, fillRect() {}, strokeRect() {}, clearRect() {}, closePath() {},
        save() {}, restore() {}, translate() {}, scale() {}, setTransform() {}, fillText() {},
        measureText() { return { width: 10 }; }, setLineDash() {},
        createLinearGradient() { return { addColorStop() {} }; },
        createRadialGradient() { return { addColorStop() {} }; },
    };
    s.ctx = noopCtx;
    s.lastFrameTime = (Date.now() / 1000) - 0.016;
    render.drawFrame(16);
    assert(expiredSeg._hasAbsorbing === false && expiredSeg.blips.length === 0 && s._absorbingSegs.size === 0,
        '50b: drawFrame 1Hz sweep must free expired absorbing blips on off-screen sealed segments');

    // 50c: Integer projection epochs (no raw/object pin) + _nbTransFrame cleared when transitions expire
    const p1 = projection.installNextBlockProjection(s, {
        generation: 1, computed_at: t0, package_aware: true, is_full_block: true,
        cutoff_fee: 1000, cutoff_vsize: 100, cutoff_contested: false,
        projected_tx_count: 10, projected_vbytes: 2000, projected_weight: 8000, projected_total_fees: 20000,
        included_exceptions: [txid(50010).slice(-16).toUpperCase()],
        upcoming_blocks: [],
    }, { animate: false, nowSec: t0 });
    assert(typeof p1.epoch === 'number' && p1.epoch > 0 && !('raw' in p1),
        '50c: compiled projection index must use integer epoch and drop raw JSON reference');
    // Case-insensitive hex key parity with Rust u64 parser
    const bCase = sse.buildBlip({ txid: txid(50010).toLowerCase(), fee: 100, vsize: 100, value: 10000, first_seen: t0 }, 10, 10, 0, t0, false);
    assert(projection.classifyBlipBlock(bCase, p1, {}).state === 'cpfp',
        '50c: uppercase exception key must match lowercase txid (case-insensitive Rust parity)');
    assert(bCase._projEpoch === p1.epoch && !('_projRef' in bCase),
        '50c: blip must cache integer _projEpoch, never object _projRef');
    // Transition expiry nulls _nbTransFrame.prev / olderPrev
    window.hbV2SetSpotlightFilter(0, 0, 0b0001);
    projection.installNextBlockProjection(s, {
        generation: 2, computed_at: t0 + 5, package_aware: true, is_full_block: true,
        cutoff_fee: 1200, cutoff_vsize: 100, cutoff_contested: false,
        projected_tx_count: 10, projected_vbytes: 2000, projected_weight: 8000, projected_total_fees: 24000,
        included_exceptions: [], upcoming_blocks: [],
    }, { animate: true, nowSec: t0 + 5 });
    const activeTr = projection.getActiveNextBlockTransition(s, t0 + 5.2);
    assert(activeTr && activeTr.prev === p1, '50c: transition active mid-fade');
    const expiredTr = projection.getActiveNextBlockTransition(s, t0 + 10);
    assert(expiredTr === null && s._nbTransFrame && s._nbTransFrame.prev === null && s._nbTransFrame.olderPrev === null,
        '50c: expired transition must null _nbTransFrame.prev and olderPrev');
    window.hbV2SetSpotlightFilter(0, 0, 0);

    // 50d: History Mode exit skips __hbResyncCanvasFromMirror when no block arrived, runs it when a block arrived
    let mirrorResyncCalls = 0;
    const prevResyncCb = window.__hbResyncCanvasFromMirror;
    window.__hbResyncCanvasFromMirror = () => { mirrorResyncCalls++; };
    const histPayload = JSON.stringify({
        blocks: [{ height: 100, hash: txid(50100), timestamp: t0 - 600, tx_count: 5, total_fees: 1000, size: 1000, weight: 4000 }],
        focus_height: 100,
    });
    assert(window.hbV2EnterHistoryMode(histPayload) === true, '50d: enter history mode');
    window.hbV2ExitHistoryMode();
    assert(mirrorResyncCalls === 0, `50d: clean history peek with no mined block must skip mirror resync, got ${mirrorResyncCalls}`);
    assert(window.hbV2EnterHistoryMode(histPayload) === true, '50d: re-enter history mode');
    window.hbV2ApplyEffect(JSON.stringify({ type: 'block_observed', hash: txid(50101), observed_at: t0 }));
    window.hbV2ExitHistoryMode();
    assert(mirrorResyncCalls === 1, `50d: history peek during a mined block must trigger mirror resync, got ${mirrorResyncCalls}`);
    window.__hbResyncCanvasFromMirror = prevResyncCb;

    // 50e: PARTIAL connection state promotes to 'stale' after SSE silence
    s._v2ConnState = 'partial';
    s._lastSseEventTs = (Date.now() / 1000) - 180;
    assert(window.getHeartbeatConnectionState() === 'stale',
        `50e: silent partial SSE socket must promote to stale, got ${window.getHeartbeatConnectionState()}`);
});

// ── Scenario 51: Pinned brick keeps projected-block hue under multi-block spotlight & LOD pin box honors stackY ──
runScenario('51. Pinned brick retains multi-block hue at batched & close zoom; LOD pin box honors stackY + segment ownership', () => {
    const t0 = 1797870000;
    const s = resetState({ zoom: 2.5, width: 1200, height: 600, viewOffset: 0, virtualX: 300 });
    const idB3 = txid(51001);
    const idB5 = txid(51002);
    const seg = { type: 'flatline', x_start: 0, x_end: null, blips: [], _colBlips: new Map(), _blipsByTxid: new Map() };
    const b3 = sse.buildBlip({ txid: idB3, fee: 300, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 100, 100, 42, t0 - 20, false);
    b3.color = 'rgba(74, 158, 218, '; // fee-band teal-blue (distinct from +3 electric lime)
    b3.brickH = 8;
    const b5 = sse.buildBlip({ txid: idB5, fee: 50, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 140, 140, 18, t0 - 20, false);
    b5.color = 'rgba(42, 93, 143, ';
    b5.brickH = 8;
    sse.registerBlipInSeg(seg, b3);
    sse.registerBlipInSeg(seg, b5);
    s.timeline = [seg];

    // Cutoffs: +1 >= 10, +2 >= 5, +3 >= 2, +4 >= 1 -> b3 (3 sat/vB) is +3 (electric lime 163, 230, 53); b5 (0.5) is 5+
    projection.installNextBlockProjection(s, {
        generation: 1, computed_at: t0, package_aware: true, is_full_block: true,
        cutoff_fee: 1000, cutoff_vsize: 100, cutoff_contested: false,
        projected_tx_count: 10, projected_vbytes: 2000, projected_weight: 8000, projected_total_fees: 20000,
        included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: [], excluded_tail_exceptions: [],
        upcoming_blocks: [
            { block_offset: 2, is_full_block: true, cutoff_fee: 500, cutoff_vsize: 100, cutoff_contested: false, tx_count: 10, vbytes: 2000, weight: 8000, total_fees: 10000, median_fee_rate_x100: 600, cpfp_rescued_count: 0, included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: [] },
            { block_offset: 3, is_full_block: true, cutoff_fee: 200, cutoff_vsize: 100, cutoff_contested: false, tx_count: 10, vbytes: 2000, weight: 8000, total_fees: 4000, median_fee_rate_x100: 300, cpfp_rescued_count: 0, included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: [] },
            { block_offset: 4, is_full_block: true, cutoff_fee: 100, cutoff_vsize: 100, cutoff_contested: false, tx_count: 10, vbytes: 2000, weight: 8000, total_fees: 2000, median_fee_rate_x100: 150, cpfp_rescued_count: 0, included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: [] },
        ],
    }, { animate: false, nowSec: t0 });
    window.hbV2SetSpotlightFilter(0, 0, 0b1111); // +1..+4 multi-block

    const makeCapture = () => {
        const fills = [];
        const strokes = [];
        let fs = '';
        let ss = '';
        let pendingRects = [];
        const ctx = {
            get fillStyle() { return fs; }, set fillStyle(v) { fs = String(v); },
            get strokeStyle() { return ss; }, set strokeStyle(v) { ss = String(v); },
            lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '', font: '', textBaseline: 'alphabetic',
            beginPath() { pendingRects = []; },
            rect(x, y, w, h) { pendingRects.push({ x, y, w, h }); },
            roundRect(x, y, w, h) { pendingRects.push({ x, y, w, h }); },
            moveTo() {}, lineTo() {}, quadraticCurveTo() {}, arcTo() {}, closePath() {},
            fill() { fills.push({ style: fs, rects: pendingRects.slice() }); },
            fillRect(x, y, w, h) { fills.push({ style: fs, rects: [{ x, y, w, h }] }); },
            stroke() {},
            strokeRect(x, y, w, h) { strokes.push({ style: ss, x, y, w, h }); },
            save() {}, restore() {}, fillText() {}, setLineDash() {},
            createLinearGradient() { return { addColorStop() {} }; },
        };
        return { ctx, fills, strokes };
    };

    // 51a: Batched mode (zoom=2.5) — pinned +3 brick paints electric lime (163, 230, 53), NOT fee-band blue (74, 158, 218)
    s._pinnedTxid = idB3;
    s._pinnedBlip = b3;
    s._pinnedLineage = null;
    s.zoom = 2.5;
    const capBatch = makeCapture();
    render.drawFlatlineSegment(capBatch.ctx, seg, 300, 0, 300, 300, '#2dd4bf', true, t0 + 5, 60, true);
    assert(capBatch.fills.some((f) => f.style.includes('163, 230, 53')),
        `51a: batched pinned +3 brick must render in electric lime, got ${JSON.stringify(capBatch.fills.map((f) => f.style))}`);
    assert(!capBatch.fills.some((f) => f.style.includes('74, 158, 218')),
        `51a: batched pinned +3 brick must NOT revert to fee-band teal-blue, got ${JSON.stringify(capBatch.fills.map((f) => f.style))}`);

    // 51b: Close-zoom path (zoom=6.0) — pinned +3 brick paints electric lime
    s.zoom = 6.0;
    const capZoom = makeCapture();
    render.drawFlatlineSegment(capZoom.ctx, seg, 300, 0, 300, 300, '#2dd4bf', true, t0 + 5, 60, true);
    assert(capZoom.fills.some((f) => f.style.includes('163, 230, 53')),
        `51b: close-zoom pinned +3 brick must render in electric lime, got ${JSON.stringify(capZoom.fills.map((f) => f.style))}`);
    assert(!capZoom.fills.some((f) => f.style.includes('74, 158, 218')),
        `51b: close-zoom pinned +3 brick must NOT revert to fee-band teal-blue`);

    // 51c: Pinned brick outside +1..+4 (b5) keeps its own fee-band color at full brightness
    s._pinnedTxid = idB5;
    s._pinnedBlip = b5;
    s.zoom = 2.5;
    const capOut = makeCapture();
    render.drawFlatlineSegment(capOut.ctx, seg, 300, 0, 300, 300, '#2dd4bf', true, t0 + 5, 60, true);
    assert(capOut.fills.some((f) => f.style.includes('42, 93, 143') && f.style.includes('1.00')),
        `51c: pinned 5+ brick outside +1..+4 must keep bright fee-band color, got ${JSON.stringify(capOut.fills.map((f) => f.style))}`);

    // 51d: LOD pinned-brick white outline (zoom=0.1) honors stackY=42 and horizontal centering,
    //      and does not double-draw on another flatline segment that does not own the blip.
    s._pinnedTxid = idB3;
    s._pinnedBlip = b3;
    s.zoom = 0.1;
    const capLod = makeCapture();
    render.drawFlatlineBlipsLOD(capLod.ctx, seg, 0, 300, 300, 0.1, t0 + 5);
    const whiteBoxes = capLod.strokes.filter((st) => st.style === '#ffffff');
    assert(whiteBoxes.length === 1, `51d: expected 1 white LOD pin box, got ${whiteBoxes.length}`);
    // baseline=300, stackY=42, ph=8 -> y = 300 - 42 - 8 - 2 = 248 (NOT floor 290!)
    assert(Math.abs(whiteBoxes[0].y - 248) < 0.5,
        `51d: LOD pin box must honor stackY (expected y=248), got y=${whiteBoxes[0].y}`);
    // pvx=100, zoom=0.1 -> px=10, pw=max(colW, 4)=4 -> x = 10 - 2 - 2 = 6
    assert(Math.abs(whiteBoxes[0].x - 6) < 0.5,
        `51d: LOD pin box must center horizontally (expected x=6), got x=${whiteBoxes[0].x}`);

    const otherSeg = { type: 'flatline', x_start: 0, x_end: 50, blips: [], _colBlips: new Map(), _blipsByTxid: new Map() };
    const capOther = makeCapture();
    render.drawFlatlineBlipsLOD(capOther.ctx, otherSeg, 0, 300, 300, 0.1, t0 + 5);
    assert(capOther.strokes.filter((st) => st.style === '#ffffff').length === 0,
        '51d: LOD pin box must not double-draw on an unrelated segment');

    s._pinnedTxid = null; s._pinnedBlip = null;
    window.hbV2SetSpotlightFilter(0, 0, 0);
});

// ── Scenario 52: Wave 2 perf & UX parity (LOD thresholds, prepend replay, metadata-unchanged cache, transition cache, B1-blocked tooltip, _absorbingList) ──
runScenario('52. Wave 2: LOD thresholds, post-snapshot block replay prepend, metadata cache preservation, LOD transition cache, B1-blocked tooltip, _absorbingList', () => {
    const t0 = 1797880000;

    // 52a: Realigned far-zoom LOD thresholds (30k desktop / 20k mobile)
    assert(lod.LOD_MIN_BLIPS_DESKTOP === 30000,
        `52a: expected LOD_MIN_BLIPS_DESKTOP=30000, got ${lod.LOD_MIN_BLIPS_DESKTOP}`);
    assert(lod.LOD_MIN_BLIPS_MOBILE === 20000,
        `52a: expected LOD_MIN_BLIPS_MOBILE=20000, got ${lod.LOD_MIN_BLIPS_MOBILE}`);

    // 52b: pushHeartbeatBlocks(json, true) prepends cleanly when snapshot already populated timeline
    {
        const s = resetState({ zoom: 1.5, width: 1200, height: 600, autoFollow: true, _revealEnabled: false });
        const snapTx = txid(52001);
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: [[snapTx, t0 - 10, 400, 200, 50000, 0, '', 1]],
            recent_blocks: [{
                height: 981100, hash: 'aa'.repeat(32), timestamp: t0 - 60,
                tx_count: 1500, total_fees: 2000000, size: 1000000, weight: 3800000,
            }],
            pending_blocks: [], recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        drainRafs();
        const liveSegBefore = s.timeline[s.timeline.length - 1];
        assert(liveSegBefore.type === 'flatline' && liveSegBefore._blipsByTxid.has(snapTx),
            '52b: snapshot must populate live flatline before replay blocks arrive');
        const replayBlocks = [
            { height: 981098, hash: 'a8'.repeat(32), timestamp: t0 - 1260, tx_count: 1200, total_fees: 1000000, size: 900000, weight: 3500000 },
            { height: 981099, hash: 'a9'.repeat(32), timestamp: t0 - 660, tx_count: 1300, total_fees: 1100000, size: 950000, weight: 3600000 },
            { height: 981100, hash: 'aa'.repeat(32), timestamp: t0 - 60, tx_count: 1500, total_fees: 2000000, size: 1000000, weight: 3800000 },
        ];
        window.pushHeartbeatBlocks(JSON.stringify(replayBlocks), true);
        const heights = s.timeline.filter((seg) => seg.type === 'block').map((seg) => seg.height);
        assert(heights.includes(981098) && heights.includes(981099) && heights.includes(981100),
            `52b: replay prepend must keep 981098..981100, got ${JSON.stringify(heights)}`);
        assert(heights.filter((h) => h === 981100).length === 1,
            `52b: replay prepend must deduplicate existing #981100, got ${JSON.stringify(heights)}`);
        const liveSegAfter = s.timeline[s.timeline.length - 1];
        assert(liveSegAfter.type === 'flatline' && liveSegAfter._blipsByTxid.has(snapTx),
            '52b: replay prepend must preserve existing live flatline brick');
    }

    // 52c: updateBlipMetadataDetailed preserves col._lod on unchanged resyncs
    {
        const s = resetState({ zoom: 1.0, width: 1200, height: 600, autoFollow: false });
        const seg = s.timeline[0];
        const id1 = txid(52101);
        const b1 = sse.buildBlip({ txid: id1, fee: 400, vsize: 200, value: 50000, first_seen: t0 - 20, flags: 0 }, 50, 50, 0, t0 - 20, false);
        sse.registerBlipInSeg(seg, b1);
        const col = seg._colBlips.get(50);
        col._lod = { h: b1.brickH, runs: [] }; // sentinel summary

        const same = placement.updateBlipMetadataDetailed(b1, { fee: 400, vsize: 200, value: 50000, flags: 0 });
        assert(same === 0, `52c: identical tx metadata must return 0, got ${same}`);

        // In-place resync with identical tx must preserve col._lod sentinel
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: [[id1, t0 - 20, 400, 200, 50000, 0, '', 0]],
            recent_blocks: [], pending_blocks: [], recent_confirmations: [],
            coverage: { status: 'complete' },
        }), true);
        assert(col._lod && col._lod.h === b1.brickH,
            '52c: in-place resync with unchanged tx must NOT invalidate col._lod');

        const feeChanged = placement.updateBlipMetadataDetailed(b1, { fee: 2000, vsize: 200, value: 50000, flags: 0 });
        assert(feeChanged === 1, `52c: fee-only change must return 1, got ${feeChanged}`);

        const sizeChanged = placement.updateBlipMetadataDetailed(b1, { fee: 2000, vsize: 4000, value: 50000, flags: 0 });
        assert(sizeChanged === 2, `52c: vsize change altering brickH must return 2, got ${sizeChanged}`);
    }

    // 52d: LOD transition cache (`col._transCache`) reuses runs across frames AND frame 2 still flushes transition pools
    {
        const s = resetState({ zoom: 0.1, width: 1200, height: 600, viewOffset: 0, virtualX: 300 });
        const seg = s.timeline[0];
        const idPromo = txid(52201);
        const bPromo = sse.buildBlip({ txid: idPromo, fee: 800, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 100, 100, 0, t0 - 20, false);
        sse.registerBlipInSeg(seg, bPromo);

        // Epoch 1: cutoff = 10 sat/vB -> bPromo (8 sat/vB) is NOT in +1
        projection.installNextBlockProjection(s, {
            generation: 1, computed_at: t0, package_aware: true, is_full_block: true,
            cutoff_fee: 1000, cutoff_vsize: 100, cutoff_contested: false,
            projected_tx_count: 10, projected_vbytes: 2000, projected_weight: 8000, projected_total_fees: 20000,
            included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: [], excluded_tail_exceptions: [],
            upcoming_blocks: [],
        }, { animate: false, nowSec: t0 });
        // Activate Next-Block spotlight BEFORE Epoch 2 arrives so the 1.27s fade transition is recorded
        window.hbV2SetSpotlightFilter(0, 0, 0b0001);
        // Epoch 2: cutoff drops to 5 sat/vB -> bPromo promotes into +1 with animated 1.27s transition
        projection.installNextBlockProjection(s, {
            generation: 2, computed_at: t0 + 1, package_aware: true, is_full_block: true,
            cutoff_fee: 500, cutoff_vsize: 100, cutoff_contested: false,
            projected_tx_count: 10, projected_vbytes: 2000, projected_weight: 8000, projected_total_fees: 10000,
            included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: [], excluded_tail_exceptions: [],
            upcoming_blocks: [],
        }, { animate: true, nowSec: t0 + 1 });

        const makeCtx = () => {
            const fills = [];
            let fs = '';
            let rects = [];
            const ctx = {
                get fillStyle() { return fs; }, set fillStyle(v) { fs = String(v); },
                strokeStyle: '', lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '',
                beginPath() { rects = []; },
                rect(x, y, w, h) { rects.push({ x, y, w, h }); },
                fill() { fills.push({ style: fs, rects: rects.slice() }); },
                fillRect(x, y, w, h) { fills.push({ style: fs, rects: [{ x, y, w, h }] }); },
                stroke() {}, strokeRect() {}, save() {}, restore() {},
            };
            return { ctx, fills };
        };

        const f1 = makeCtx();
        render.drawFlatlineBlipsLOD(f1.ctx, seg, 0, 300, 300, 0.1, t0 + 1.4);
        const col = seg._colBlips.get(100);
        const firstCache = col._transCache;
        assert(firstCache && firstCache.runs.length >= 4, '52d: frame 1 must populate col._transCache');
        assert(f1.fills.length > 0, '52d: frame 1 must draw transitioning column');

        const f2 = makeCtx();
        render.drawFlatlineBlipsLOD(f2.ctx, seg, 0, 300, 300, 0.1, t0 + 1.6);
        assert(col._transCache === firstCache, '52d: frame 2 must reuse cached col._transCache object');
        assert(f2.fills.length > 0, '52d: frame 2 cache hit must still activate and flush transition pools!');
        window.hbV2SetSpotlightFilter(0, 0, 0);
    }

    // 52e: Tooltip shows Block-1 parent-blocked context when tx clears in Block +2
    {
        const s = resetState({ zoom: 1.5, width: 1200, height: 600 });
        const idBlocked = txid(52301);
        const bBlocked = sse.buildBlip({ txid: idBlocked, fee: 1500, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 50, 50, 0, t0 - 20, false);
        projection.installNextBlockProjection(s, {
            generation: 1, computed_at: t0, package_aware: true, is_full_block: true,
            cutoff_fee: 1000, cutoff_vsize: 100, cutoff_contested: false,
            projected_tx_count: 10, projected_vbytes: 2000, projected_weight: 8000, projected_total_fees: 20000,
            included_exceptions: [], included_tail_exceptions: [],
            excluded_exceptions: [idBlocked.slice(-16)],
            excluded_tail_exceptions: [],
            upcoming_blocks: [
                { block_offset: 2, is_full_block: true, cutoff_fee: 500, cutoff_vsize: 100, cutoff_contested: false, tx_count: 10, vbytes: 2000, weight: 8000, total_fees: 10000, median_fee_rate_x100: 600, cpfp_rescued_count: 0, included_exceptions: [], included_tail_exceptions: [], excluded_exceptions: [] },
            ],
        }, { animate: false, nowSec: t0 });
        const line = projection.formatNextBlockTooltipLine(bBlocked, projection.getNextBlockProjection(s));
        assert(line && line.text.includes('In ~2 blocks') && line.text.includes('Blocked from +1 by parent'),
            `52e: expected Block +2 parent-blocked tooltip, got ${JSON.stringify(line)}`);
    }

    // 52f: _absorbingList keeps batched column iteration active while still drawing absorbing particles
    {
        const s = resetState({ zoom: 1.5, width: 1200, height: 600, viewOffset: 0, virtualX: 300 });
        const seg = s.timeline[0];
        const bSteady = sse.buildBlip({ txid: txid(52401), fee: 500, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 80, 80, 0, t0 - 20, false);
        const bAbs = sse.buildBlip({ txid: txid(52402), fee: 500, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 120, 120, 0, t0 - 20, false);
        bAbs.fadeStart = t0;
        bAbs.absorbOriginX = 120;
        bAbs.absorbTargetX = 200;
        bAbs.particles = [{ offsetX: 0, offsetY: 5, speed: 1, arcHeight: 10, delay: 0, size: 2 }];
        sse.registerBlipInSeg(seg, bSteady);
        sse.registerBlipInSeg(seg, bAbs);
        seg._hasAbsorbing = true;
        seg._absorbingList = [bAbs];

        let rectCount = 0;
        const ctx = {
            fillStyle: '', strokeStyle: '', lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '',
            beginPath() {}, moveTo() {}, lineTo() {}, rect() { rectCount++; }, fill() {}, fillRect() { rectCount++; },
            stroke() {}, strokeRect() {}, save() {}, restore() {},
            createLinearGradient() { return { addColorStop() {} }; },
        };
        lod.drawFlatlineBricksBatched(ctx, s, seg, 0, 300, 300, 1.5, t0 + 0.5);
        assert(rectCount === 2, `52f: expected exactly 2 rects (1 steady brick + 1 absorbing particle, no double-draw), got ${rectCount}`);
    }
});

// ── Scenario 53: Wave 2 + Wave 3 review fixes (cold-load recentBlocks/lastBlockTime/boundary color, _absorbingList resync & reorg, single-draw, LOD cache coherence) ──
runScenario('53. Wave 2+3 review: cold-load recentBlocks/boundary backfill, _absorbingList resync & reorg merge, LOD cache coherence', () => {
    const t0 = 1797890000;

    // 53a: Cold-load order 1 — pushHeartbeatBlocks(replay, true) arrives BEFORE snapshot
    //      while timeline only contains initHeartbeat's empty placeholder flatline.
    //      Must take full replay path and populate recentBlocks, lastBlockTime, blockHeight.
    {
        const s = resetState({ zoom: 1.5, width: 1200, height: 600, autoFollow: true, _revealEnabled: false, lastBlockTime: 0, blockHeight: 0 });
        assert(s.timeline.length === 1 && s.timeline[0].type === 'flatline' && s.timeline[0].blips.length === 0,
            '53a: precondition empty initial flatline');
        const replayBlocks = [
            { height: 981101, hash: 'b1'.repeat(32), timestamp: t0 - 1200, inter_block_seconds: 600, tx_count: 1200, total_fees: 1000000, size: 900000, weight: 3500000 },
            { height: 981102, hash: 'b2'.repeat(32), timestamp: t0 - 600, inter_block_seconds: 600, tx_count: 1300, total_fees: 1100000, size: 950000, weight: 3600000 },
            { height: 981103, hash: 'b3'.repeat(32), timestamp: t0 - 60, inter_block_seconds: 540, tx_count: 1500, total_fees: 2000000, size: 1000000, weight: 3800000 },
        ];
        window.pushHeartbeatBlocks(JSON.stringify(replayBlocks), true);
        assert(s.recentBlocks.length === 3,
            `53a: cold-load replay before snapshot must populate recentBlocks (expected 3), got ${s.recentBlocks.length}`);
        assert(s.lastBlockTime === t0 - 60,
            `53a: cold-load replay must set lastBlockTime=${t0 - 60}, got ${s.lastBlockTime}`);
        assert(s.blockHeight === 981103,
            `53a: cold-load replay must set blockHeight=981103, got ${s.blockHeight}`);
    }

    // 53b: Cold-load order 2 — snapshot arrives BEFORE pushHeartbeatBlocks(replay, true).
    //      Prepend path must still populate recentBlocks (sorted & deduped), set lastBlockTime/blockHeight,
    //      and backfill the snapshot boundary block's unknown inter_block_seconds & color from its parent.
    {
        const s = resetState({ zoom: 1.5, width: 1200, height: 600, autoFollow: true, _revealEnabled: false, lastBlockTime: 0, blockHeight: 0 });
        const snapTx = txid(53001);
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: [[snapTx, t0 - 10, 400, 200, 50000, 0, '', 1]],
            recent_blocks: [{
                height: 981200, hash: 'c0'.repeat(32), timestamp: t0 - 60,
                tx_count: 1500, total_fees: 2000000, size: 1000000, weight: 3800000,
            }],
            pending_blocks: [], recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        drainRafs();
        const boundaryBefore = s.timeline.find((seg) => seg.type === 'block' && seg.height === 981200);
        assert(boundaryBefore && !boundaryBefore.inter_block_seconds,
            '53b: snapshot-only boundary block starts with unknown inter_block_seconds');
        const replayBlocks = [
            { height: 981198, hash: 'c8'.repeat(32), timestamp: t0 - 1260, inter_block_seconds: 600, tx_count: 1200, total_fees: 1000000, size: 900000, weight: 3500000 },
            { height: 981199, hash: 'c9'.repeat(32), timestamp: t0 - 660, inter_block_seconds: 600, tx_count: 1300, total_fees: 1100000, size: 950000, weight: 3600000 },
            { height: 981200, hash: 'c0'.repeat(32), timestamp: t0 - 60, inter_block_seconds: 600, tx_count: 1500, total_fees: 2000000, size: 1000000, weight: 3800000 },
        ];
        window.pushHeartbeatBlocks(JSON.stringify(replayBlocks), true);
        assert(s.recentBlocks.length === 3,
            `53b: snapshot-first prepend must merge recentBlocks (expected 3), got ${s.recentBlocks.length}`);
        assert(s.recentBlocks[0].height === 981198 && s.recentBlocks[2].height === 981200,
            `53b: recentBlocks must stay sorted ascending, got ${JSON.stringify(s.recentBlocks.map((b) => b.height))}`);
        assert(s.lastBlockTime === t0 - 60 && s.blockHeight === 981200,
            `53b: snapshot-first prepend must sync lastBlockTime & blockHeight, got ${s.lastBlockTime} / ${s.blockHeight}`);
        const boundaryAfter = s.timeline.find((seg) => seg.type === 'block' && seg.height === 981200);
        assert(boundaryAfter && boundaryAfter.inter_block_seconds === 600,
            `53b: boundary block #981200 must backfill inter_block_seconds=600, got ${boundaryAfter && boundaryAfter.inter_block_seconds}`);
        assert(boundaryAfter.color && boundaryAfter.color !== '#6e7681',
            `53b: boundary block #981200 must upgrade from neutral gray to cadence color, got ${boundaryAfter.color}`);
        assert(s.recentBlocks[2].inter_block_seconds === 600,
            `53b: recentBlocks boundary entry #981200 must also backfill inter_block_seconds=600, got ${s.recentBlocks[2].inter_block_seconds}`);
    }

    // 53c: _absorbingList cleared on in-place resync & preserved across reorg mergeAdjacentFlatlines
    {
        const s = resetState({ zoom: 1.5, width: 1200, height: 600, autoFollow: false, _revealEnabled: false });
        const seg = s.timeline[0];
        const idAbs = txid(53101);
        const bAbs = sse.buildBlip({ txid: idAbs, fee: 500, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 80, 80, 0, t0 - 20, false);
        bAbs.fadeStart = t0;
        bAbs.particles = [{ offsetX: 0, offsetY: 5, speed: 1, arcHeight: 10, delay: 0, size: 2 }];
        sse.registerBlipInSeg(seg, bAbs);
        seg._hasAbsorbing = true;
        seg._absorbingList = [bAbs];

        // In-place resync drops absorbing blips -> must clear _absorbingList to null
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: [], recent_blocks: [], pending_blocks: [], recent_confirmations: [],
            coverage: { status: 'complete' },
        }), true);
        assert(seg._hasAbsorbing === false && seg._absorbingList === null,
            `53c: resync must clear _absorbingList (got ${JSON.stringify(seg._absorbingList)})`);

        // Reorg disconnect merging two flatlines preserves absorbing blips in leftSeg._absorbingList
        const sReorg = resetState({ zoom: 1.5, width: 1200, height: 600, autoFollow: false, _revealEnabled: false });
        const leftFlat = sReorg.timeline[0];
        leftFlat.x_start = 0; leftFlat.x_end = 100;
        const blkHash = 'd1'.repeat(32);
        const rightFlat = {
            type: 'flatline', x_start: 160, x_end: null,
            blips: [], _colBlips: new Map(), _blipsByTxid: new Map(), _colHeights: {},
            _hasAbsorbing: true, _absorbingList: [],
        };
        const bRightAbs = sse.buildBlip({ txid: txid(53102), fee: 500, vsize: 100, value: 10000, first_seen: t0 - 5, flags: 0 }, 170, 170, 0, t0 - 5, false);
        bRightAbs.fadeStart = t0;
        bRightAbs.particles = [{ offsetX: 0, offsetY: 5, speed: 1, arcHeight: 10, delay: 0, size: 2 }];
        sse.registerBlipInSeg(rightFlat, bRightAbs);
        rightFlat._absorbingList.push(bRightAbs);
        sReorg.timeline = [
            leftFlat,
            { type: 'block', hash: blkHash, height: 981300, timestamp: t0 - 10, x_start: 100, x_end: 160, points: [] },
            rightFlat,
        ];
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'block_disconnected', hash: blkHash }));
        assert(sReorg.timeline.length === 1 && sReorg.timeline[0] === leftFlat,
            '53c: block_disconnected must merge adjacent flatlines into leftFlat');
        assert(leftFlat._hasAbsorbing === true && Array.isArray(leftFlat._absorbingList) && leftFlat._absorbingList.includes(bRightAbs),
            '53c: reorg mergeAdjacentFlatlines must preserve absorbing blips in leftSeg._absorbingList');
    }

    // 53d: Rebuilding col._lod clears stale col._spotCache and col._transCache
    {
        const s = resetState({ zoom: 0.1, width: 1200, height: 600, viewOffset: 0, virtualX: 300 });
        const seg = s.timeline[0];
        const b1 = sse.buildBlip({ txid: txid(53201), fee: 500, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 100, 100, 0, t0 - 20, false);
        sse.registerBlipInSeg(seg, b1);
        const col = seg._colBlips.get(100);
        col._lod = null;
        col._spotCache = { key: 'stale', runs: [] };
        col._transCache = { key: 'stale', runs: [] };
        const ctx = {
            fillStyle: '', strokeStyle: '', lineWidth: 1, globalAlpha: 1, shadowBlur: 0, shadowColor: '',
            beginPath() {}, rect() {}, fill() {}, fillRect() {}, stroke() {}, strokeRect() {}, save() {}, restore() {},
        };
        render.drawFlatlineBlipsLOD(ctx, seg, 0, 300, 300, 0.1, t0 + 5);
        assert(col._lod !== null, '53d: LOD pass must rebuild col._lod');
        assert(col._spotCache === null && col._transCache === null,
            '53d: rebuilding col._lod must clear stale _spotCache and _transCache');
    }

    // 53e: initHeartbeat returns false on missing/detached canvas without destroying active state,
    //      and destroyHeartbeat(expectedCanvas) ignores stale canvas cleanups from a prior route mount.
    {
        const activeCanvas = makeEl();
        const staleCanvas = makeEl();
        const s = resetState({ zoom: 1.5, width: 1200, height: 600 });
        s.canvas = activeCanvas;

        const origGetById = document.getElementById;
        document.getElementById = () => null;
        assert(window.initHeartbeat('heartbeat-canvas') === false,
            '53e: initHeartbeat must return false when canvas is not yet mounted in DOM');
        assert(state.getState() === s,
            '53e: failed initHeartbeat on missing canvas must not destroy existing state');

        const detachedCanvas = makeEl();
        detachedCanvas.isConnected = false;
        document.getElementById = () => detachedCanvas;
        assert(window.initHeartbeat('heartbeat-canvas') === false,
            '53e: initHeartbeat must return false when canvas.isConnected === false');
        assert(state.getState() === s,
            '53e: failed initHeartbeat on detached canvas must not destroy existing state');
        document.getElementById = origGetById;

        window.destroyHeartbeat(staleCanvas);
        assert(state.getState() === s,
            '53e: destroyHeartbeat(staleCanvas) must NOT tear down a newer mount canvas');
        window.destroyHeartbeat(activeCanvas);
        assert(state.getState() === null,
            '53e: destroyHeartbeat(activeCanvas) must tear down matching canvas');
    }
});

runScenario('54. Lineage Pass 1 clarity, Pass 2 Focus Chain lift, cluster framing, and off-screen hop pills', () => {
    const t0 = Math.floor(Date.now() / 1000);

    function makeLineageCtx() {
        const texts = [];
        const strokes = [];
        const dashedCalls = [];
        let strokeStyle = '';
        let fillStyle = '';
        let lineWidth = 1;
        let currentDash = [];
        const ctx = {
            get strokeStyle() { return strokeStyle; }, set strokeStyle(v) { strokeStyle = String(v); },
            get fillStyle() { return fillStyle; }, set fillStyle(v) { fillStyle = String(v); },
            get lineWidth() { return lineWidth; }, set lineWidth(v) { lineWidth = Number(v); },
            globalAlpha: 1, font: '', textAlign: 'left', textBaseline: 'alphabetic',
            save() {}, restore() {}, translate() {}, rotate() {},
            beginPath() {}, closePath() {}, moveTo() {}, lineTo() {},
            quadraticCurveTo() {}, arc() {}, arcTo() {}, rect() {},
            setLineDash(arr) { currentDash = Array.isArray(arr) ? arr.slice() : []; },
            measureText(str) { return { width: String(str).length * 6 }; },
            stroke() {
                strokes.push({ style: strokeStyle, width: lineWidth, dashed: currentDash.length > 0 });
                if (currentDash.length > 0) dashedCalls.push({ style: strokeStyle });
            },
            strokeRect() {},
            fill() {},
            fillRect() {},
            fillText(txt, x, y) { texts.push({ txt: String(txt), x, y }); },
        };
        return { ctx, texts, strokes, dashedCalls };
    }

    // 53a: Pass 1 high-contrast secondary arcs (>= 0.54 alpha) + collision-skipped hop pills + zoomed-out beacons
    {
        const s = resetState({ zoom: 0.5, width: 1200, height: 600, viewOffset: 0, virtualX: 1600 });
        const seg = s.timeline[0];
        const ids = [txid(53001), txid(53002), txid(53003), txid(53004), txid(53005)];
        const xs = [100, 300, 500, 700, 900];
        for (let i = 0; i < ids.length; i++) {
            const b = sse.buildBlip({ txid: ids[i], fee: 400, vsize: 100, value: 10000, first_seen: t0 - 60 + i * 5, flags: 0 }, xs[i], xs[i], 0, t0 - 60, false);
            sse.registerBlipInSeg(seg, b);
        }
        s._pinnedTxid = ids[3];
        window.hbV2SetPinnedLineage(JSON.stringify({
            pinned: ids[3],
            parents: [ids[2]],
            children: [ids[4]],
            ancestors: [ids[0], ids[1], ids[2]],
            descendants: [ids[4]],
            edges: [[ids[0], ids[1]], [ids[1], ids[2]], [ids[2], ids[3]], [ids[3], ids[4]]],
            directOnly: false,
            focusMode: false,
        }));

        const { ctx, texts, strokes } = makeLineageCtx();
        lineageRender.drawPinnedLineageOverlay(ctx, s, 1200, 600, 330, t0 + 1);
        const labels = texts.map(t => t.txt);
        assert(labels.includes('THIS TX'), `53a: expected THIS TX pill, got ${JSON.stringify(labels)}`);
        assert(labels.includes('PARENT'), `53a: expected PARENT pill, got ${JSON.stringify(labels)}`);
        assert(labels.includes('CHILD'), `53a: expected CHILD pill, got ${JSON.stringify(labels)}`);
        assert(labels.includes('-3'), `53a: expected always-visible chain root pill -3, got ${JSON.stringify(labels)}`);
        assert(labels.includes('-2'), `53a: expected always-visible intermediate pill -2, got ${JSON.stringify(labels)}`);

        // Secondary arcs must not use the old invisible 0.24 alpha; must use high-contrast cyan >= 0.54
        const secCyanStrokes = strokes.filter(st => st.style.startsWith('rgba(56, 217, 245,') && st.width >= 1.5 && st.width < 2.0);
        assert(secCyanStrokes.length >= 2, `53a: expected >= 2 high-contrast secondary cyan arcs, got ${JSON.stringify(secCyanStrokes)}`);
        for (const st of secCyanStrokes) {
            const m = st.style.match(/,\s*([0-9.]+)\)/);
            const a = m ? parseFloat(m[1]) : 0;
            assert(a >= 0.54, `53a: secondary arc alpha ${a} fell below 0.54`);
        }

        // Zoomed-out beacons must be clickable/hoverable via lineageNodeAtCanvasXY even below 0.8x zoom
        const hitRoot = lineageRender.lineageNodeAtCanvasXY(s, (xs[0] - s.viewOffset) * s.zoom, 326, 2);
        assert(hitRoot && hitRoot.txid === ids[0] && !hitRoot.lifted,
            `53a: expected zoomed-out beacon hit on root ${ids[0]}, got ${JSON.stringify(hitRoot)}`);
    }

    // 53b: Pass 2 Focus Chain elevates rapid same-column peel hops into the upper sky
    //      and fans them horizontally in strict topological hop order with curved tether stems
    {
        const s = resetState({ zoom: 1.6, width: 1200, height: 600, viewOffset: 0, virtualX: 800 });
        const seg = s.timeline[0];
        const ids = [txid(53101), txid(53102), txid(53103), txid(53104)];
        // All 4 rapid-fire peel hops land in the exact same 1-second column (gridX = 300)
        for (let i = 0; i < ids.length; i++) {
            const b = sse.buildBlip({ txid: ids[i], fee: 300 + i * 200, vsize: 100, value: 10000, first_seen: t0 - 20, flags: 0 }, 300, 300, i * 7, t0 - 20, false);
            sse.registerBlipInSeg(seg, b);
        }
        s._pinnedTxid = ids[3];
        window.hbV2SetPinnedLineage(JSON.stringify({
            pinned: ids[3],
            parents: [ids[2]],
            children: [],
            ancestors: [ids[0], ids[1], ids[2]],
            descendants: [],
            edges: [[ids[0], ids[1]], [ids[1], ids[2]], [ids[2], ids[3]]],
            directOnly: false,
            focusMode: true,
        }));

        const { ctx, dashedCalls } = makeLineageCtx();
        lineageRender.drawPinnedLineageOverlay(ctx, s, 1200, 600, 330, t0 + 1);
        assert(dashedCalls.length >= 4, `53b: expected >= 4 dotted curved tether stems, got ${dashedCalls.length}`);
        const hitNodes = s._pinnedLineage._hitNodes;
        assert(hitNodes.length === 4, `53b: expected 4 lifted hit nodes, got ${hitNodes.length}`);
        assert(hitNodes.every(n => n.lifted), '53b: every visible node in Focus Chain mode must be marked lifted');
        // Same-column burst fans out horizontally left-to-right in topological hop order (root -> pinned)
        const byId = new Map(hitNodes.map(n => [n.txid, n]));
        for (let k = 1; k < ids.length; k++) {
            const prevN = byId.get(ids[k - 1]);
            const curN = byId.get(ids[k]);
            assert(curN.cx - prevN.cx >= 36,
                `53b: burst hops must fan left-to-right by >= 36px (hop ${k - 1}->${k}: ${prevN.cx.toFixed(1)} -> ${curN.cx.toFixed(1)})`);
        }
        // Clicking the lifted coordinates hits the lifted tile
        const sample = hitNodes[0];
        const hit = lineageRender.lineageNodeAtCanvasXY(s, sample.cx, sample.cy, 0);
        assert(hit && hit.txid === sample.txid && hit.lifted,
            `53b: expected lifted hit on ${sample.txid}, got ${JSON.stringify(hit)}`);
    }

    // 53c: Smart >= 0.35x cluster framing with distant outlier + clickable off-screen edge pill
    {
        const s = resetState({ zoom: 2.0, width: 1000, height: 600, viewOffset: 5000, virtualX: 6000 });
        const seg = s.timeline[0];
        // 1 ancient ancestor at vx=200 + 4 dense recent hops around vx=5200..5500
        const idOld = txid(53200);
        const recentIds = [txid(53201), txid(53202), txid(53203), txid(53204)];
        const recentXs = [5200, 5280, 5360, 5440];
        sse.registerBlipInSeg(seg, sse.buildBlip({ txid: idOld, fee: 200, vsize: 100, value: 10000, first_seen: t0 - 3600, flags: 0 }, 200, 200, 0, t0 - 3600, false));
        for (let i = 0; i < recentIds.length; i++) {
            sse.registerBlipInSeg(seg, sse.buildBlip({ txid: recentIds[i], fee: 600, vsize: 100, value: 10000, first_seen: t0 - 30, flags: 0 }, recentXs[i], recentXs[i], 0, t0 - 30, false));
        }
        s._pinnedTxid = recentIds[2];
        window.hbV2SetPinnedLineage(JSON.stringify({
            pinned: recentIds[2],
            parents: [recentIds[1]],
            children: [recentIds[3]],
            ancestors: [idOld, recentIds[0], recentIds[1]],
            descendants: [recentIds[3]],
            edges: [[idOld, recentIds[0]], [recentIds[0], recentIds[1]], [recentIds[1], recentIds[2]], [recentIds[2], recentIds[3]]],
            directOnly: false,
            focusMode: false,
        }));

        const ok = window.hbV2FocusLineageChain();
        assert(ok === true, '53c: hbV2FocusLineageChain must return true');
        assert(s._pinnedLineage.focusMode === true, '53c: Focus Chain must activate focusMode');
        assert(s.zoom >= 0.35, `53c: cluster framing must stay >= 0.35x despite 5000px outlier, got zoom=${s.zoom}`);
        assert(s.viewOffsetY === 0, '53c: Focus Chain must reset vertical offset to clear Pinned TX drawer');

        // Draw frame and verify clickable left off-screen hop pill appears for the 1 ancient ancestor
        const { ctx, texts } = makeLineageCtx();
        lineageRender.drawPinnedLineageOverlay(ctx, s, 1000, 600, 330, t0 + 1);
        const pills = s._pinnedLineage._offscreenPills;
        assert(pills.length === 1 && pills[0].side === 'left' && pills[0].count === 1,
            `53c: expected 1 left off-screen pill for outlier ancestor, got ${JSON.stringify(pills)}`);
        assert(texts.some(t => t.txt.includes('1 older hop')), `53c: expected '1 older hop' text, got ${JSON.stringify(texts.map(t => t.txt))}`);

        const pillHit = lineageRender.lineageOffscreenPillAtCanvasXY(s, pills[0].x + 8, pills[0].y + 8);
        assert(pillHit && pillHit.side === 'left', '53c: lineageOffscreenPillAtCanvasXY must hit the left edge pill');

        // Clicking the left off-screen pill pans the camera directly onto the ancient ancestor (vx=200)
        const panned = window.hbV2PanToLineageSide('left');
        assert(panned === true, '53c: hbV2PanToLineageSide(left) must succeed');
        const oldScreenX = (200 - s.viewOffset) * s.zoom;
        assert(Math.abs(oldScreenX - 500) < 2, `53c: expected outlier ancestor centered near x=500, got ${oldScreenX}`);
    }

    // 53d: History mode suppresses lineage hit-testing cleanly
    {
        const s = state.getState();
        s._viewMode = 'history';
        assert(lineageRender.lineageNodeAtCanvasXY(s, 500, 100, 20) === null,
            '53d: lineageNodeAtCanvasXY must return null in history mode');
        assert(lineageRender.lineageOffscreenPillAtCanvasXY(s, 20, 150) === null,
            '53d: lineageOffscreenPillAtCanvasXY must return null in history mode');
        s._viewMode = 'live';
        window.hbV2SetPinnedLineage(null);
    }

    // 53e: Adjacent Pass 1 bricks 6px apart — exact hit on parent is never stolen by pinned's padding
    {
        const s = resetState({ zoom: 2.0, width: 1000, height: 600, viewOffset: 0, virtualX: 600 });
        const seg = s.timeline[0];
        const idParent = txid(53301);
        const idPinned = txid(53302);
        sse.registerBlipInSeg(seg, sse.buildBlip({ txid: idParent, fee: 400, vsize: 100, value: 10000, first_seen: t0 - 10, flags: 0 }, 200, 200, 0, t0 - 10, false));
        sse.registerBlipInSeg(seg, sse.buildBlip({ txid: idPinned, fee: 500, vsize: 100, value: 10000, first_seen: t0 - 10, flags: 0 }, 200, 200, 7, t0 - 10, false));
        s._pinnedTxid = idPinned;
        window.hbV2SetPinnedLineage(JSON.stringify({
            pinned: idPinned, parents: [idParent], children: [],
            ancestors: [idParent], descendants: [], edges: [[idParent, idPinned]],
            directOnly: false, focusMode: false,
        }));
        const { ctx } = makeLineageCtx();
        lineageRender.drawPinnedLineageOverlay(ctx, s, 1000, 600, 330, t0 + 1);
        const parentNode = s._pinnedLineage._hitNodes.find(n => n.txid === idParent);
        assert(parentNode, '53e: parent must appear in _hitNodes');
        const hit = lineageRender.lineageNodeAtCanvasXY(s, parentNode.cx, parentNode.cy, 3);
        assert(hit && hit.txid === idParent,
            `53e: clicking parent center must hit parent (not pinned), got ${JSON.stringify(hit && hit.txid)}`);
    }

    // 53f: Mobile h=280 + 10-hop same-column overflow never collides two lifted tiles on identical (cx, cy)
    {
        const s = resetState({ zoom: 1.5, width: 390, height: 280, viewOffset: 0, virtualX: 500 });
        const seg = s.timeline[0];
        const ids = [];
        const edges = [];
        for (let i = 0; i < 10; i++) {
            const id = txid(53400 + i);
            ids.push(id);
            sse.registerBlipInSeg(seg, sse.buildBlip({ txid: id, fee: 300 + i * 50, vsize: 100, value: 10000, first_seen: t0 - 10, flags: 0 }, 120, 120, i * 6, t0 - 10, false));
            if (i > 0) edges.push([ids[i - 1], id]);
        }
        s._pinnedTxid = ids[9];
        window.hbV2SetPinnedLineage(JSON.stringify({
            pinned: ids[9], parents: [ids[8]], children: [],
            ancestors: ids.slice(0, 9), descendants: [], edges,
            directOnly: false, focusMode: true,
        }));
        const { ctx, texts } = makeLineageCtx();
        lineageRender.drawPinnedLineageOverlay(ctx, s, 390, 280, 218, t0 + 1);
        const nodes = s._pinnedLineage._hitNodes;
        assert(nodes.length === 10, `53f: expected 10 lifted nodes, got ${nodes.length}`);
        const coords = new Set(nodes.map(n => `${Math.round(n.cx)}:${Math.round(n.cy)}`));
        assert(coords.size === 10, `53f: all 10 same-column hops must have distinct clickable (cx,cy), got ${coords.size} unique`);
        // Top-left legend sits in open sky (y < 36) and lifted tiles stay clear below it (y >= 38)
        const legThis = texts.find(t => t.txt === 'This TX');
        assert(legThis && legThis.y < 36, `53f: lineage legend must sit at top-left sky, got ${JSON.stringify(legThis)}`);
        assert(nodes.every(n => n.y >= 38), `53f: lifted tiles must stay below top-left legend (minY=${Math.min(...nodes.map(n => n.y))})`);
        // Compact laptop docked canvas (1240x322) + smooth baseline continuity (zero jump at h=350)
        assert(Math.abs(timeline.defaultBaselineY(320) - 320 * 0.78) < 1e-6, '53f: compact h<=350 baseline must stay 0.78h');
        assert(Math.abs(timeline.defaultBaselineY(500) - 500 * 0.55) < 1e-6, '53f: tall h>=500 baseline must stay 0.55h');
        assert(Math.abs(timeline.defaultBaselineY(351) - timeline.defaultBaselineY(350)) < 2,
            `53f: baseline must not cliff-jump at h=350 (${timeline.defaultBaselineY(350).toFixed(1)} -> ${timeline.defaultBaselineY(351).toFixed(1)})`);
    }

    // 53g: Clicking a sibling hop re-roots _pinnedLineage in-place (preserving focusMode with zero flicker)
    {
        const s = state.getState();
        const prevIds = [...s._pinnedLineage.family];
        const sibling = prevIds.find(id => id !== s._pinnedTxid);
        window.hbV2SetPinnedTx(sibling);
        assert(s._pinnedLineage && s._pinnedLineage.pinned === sibling && s._pinnedLineage.focusMode === true,
            '53g: hbV2SetPinnedTx on sibling hop must re-root lineage in-place and preserve focusMode');
        window.hbV2SetPinnedLineage(null);
    }
});

runScenario('55. Seamless History -> LIVE right-edge auto-return (zero-jump anchor, drag continuity, no-bounce guards)', () => {
    const t0 = Math.floor(Date.now() / 1000);
    const mkBlk = (h, ts) => ({
        height: h,
        hash: txid(h),
        timestamp: ts,
        observed_at: ts,
        tx_count: 1500,
        total_fees: 5000000,
        size: 1500000,
        weight: 3900000,
        miner: 'Foundry USA',
        inter_block_seconds: 600,
    });

    // Helper: build a clean live timeline ending at block `tipH` + open live flatline
    function setupLiveAt(tipH, liveZoom = 1.6) {
        const s = resetState({ zoom: liveZoom, width: 1000, height: 500, viewOffset: 0, virtualX: 0, blockHeight: tipH });
        const tl = [];
        let x = 1000;
        for (let h = tipH - 5; h <= tipH; h++) {
            const f = timeline.createFlatlineSegment(x, x + 80);
            f._compressed = true;
            tl.push(f);
            x = f.x_end;
            const b = timeline.createBlockSegment(mkBlk(h, t0 - (tipH - h) * 600), x);
            tl.push(b);
            x = b.x_end;
        }
        const liveFlat = timeline.createFlatlineSegment(x, null);
        tl.push(liveFlat);
        s.timeline = tl;
        s.virtualX = x + 320;
        s.viewOffset = s.virtualX - (s.width * 0.78) / s.zoom;
        s.autoFollow = true;
        return s;
    }

    // 53a: Landmark jump near tip (_histMaxReached=true immediately) must NOT bounce on idle, center-zoom, or Fit
    {
        const s = setupLiveAt(981107, 1.6);
        const histBlocks = [];
        for (let h = 981100; h <= 981107; h++) histBlocks.push(mkBlk(h, t0 - (981107 - h) * 600));
        let lastHistoryEvent = null;
        window.__hbHistoryModeChange = (v) => { lastHistoryEvent = v; };

        window.hbV2EnterHistoryMode(JSON.stringify({
            target_height: 981106,
            tip_height: 981107,
            blocks: histBlocks,
        }));
        assert(s._viewMode === 'history' && s._histMaxReached === true, '53a: should enter history at tip');

        // Frame 1 right after entry (even if tip is near right edge): must stay in history
        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);
        assert(s._viewMode === 'history', '53a: initial frame after landmark entry must not bounce to live');

        // Zooming out centered on viewport moves viewRight past tipEdge, but viewCenter is unchanged -> must stay in history!
        const centerBefore = s.viewOffset + (s.width * 0.5) / s.zoom;
        s.zoom = 0.25;
        s.viewOffset = centerBefore - (s.width * 0.5) / s.zoom;
        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);
        assert(s._viewMode === 'history', '53a: zooming out in place must not trigger History -> LIVE return');

        // Fit in history mode resets rightward intent -> must stay in history
        window.handleControlClick('fit');
        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);
        assert(s._viewMode === 'history', '53a: Fit in history mode must not trigger History -> LIVE return');
        window.__hbHistoryModeChange = undefined;
    }

    // 53b + 53c: Panning right across the live tip seamlessly restores LIVE with 0.0px jump, preserved zoom, and continuous mid-drag anchor
    {
        const s = setupLiveAt(981107, 1.6);
        const histBlocks = [];
        for (let h = 981090; h <= 981107; h++) histBlocks.push(mkBlk(h, t0 - (981107 - h) * 600));
        let exitedBanner = false;
        window.__hbHistoryModeChange = (v) => { if (v === '') exitedBanner = true; };

        window.hbV2EnterHistoryMode(JSON.stringify({
            target_height: 981095,
            tip_height: 981107,
            blocks: histBlocks,
        }));
        // User zooms to 0.9x while browsing history (different from backup.zoom = 1.6x)
        s.zoom = 0.9;
        const tipSeg = s.timeline[s.timeline.length - 1];
        assert(tipSeg.type === 'block' && tipSeg.height === 981107, '53b: expected tip block 981107 at right end');

        // Simulate active mouse drag rightward until tip block sits at 78% of screen width (22% open space to its right)
        const targetScreenX = s.width * 0.78;
        const dragViewOffset = tipSeg.x_end - targetScreenX / s.zoom;
        s.isDragging = true;
        s.dragStartX = 500;
        s.dragStartOffset = dragViewOffset + 200 / s.zoom; // pretend we dragged 200px left (panning timeline right)
        s.viewOffset = dragViewOffset;
        s._histPanRightPx = 120; // genuine rightward pan recorded by interaction handler
        const oldDragStartOffset = s.dragStartOffset;

        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);

        assert(s._viewMode === 'live', '53b: panning right across tip must auto-return to LIVE');
        assert(exitedBanner === true, '53b: __hbHistoryModeChange("") must fire to dismiss History banner');
        assert(Math.abs(s.zoom - 0.9) < 1e-6, `53b: zoom must stay preserved at 0.9x (not snap to backup 1.6x), got ${s.zoom}`);

        // Tip block #981107 must sit at the EXACT same screen pixel (0.0px jump!)
        const liveTipBlk = s.timeline.find(seg => seg.type === 'block' && seg.height === 981107);
        assert(liveTipBlk, '53b: live timeline must contain tip block 981107');
        const newScreenX = (liveTipBlk.x_end - s.viewOffset) * s.zoom;
        assert(Math.abs(newScreenX - targetScreenX) < 0.01,
            `53b: expected 0.0px visual jump (tip at ${targetScreenX}px), got ${newScreenX}px`);

        // 53c: Continuing the active drag by 10px moves linearly with ZERO teleport!
        assert(s.isDragging === true, '53c: seamless return must not drop active drag');
        assert(s.autoFollow === false, '53c: active drag must not engage autoFollow mid-gesture');
        const nextMouseDx = 210; // was 200px, moved 10px further
        const expectedNextOffset = s.viewOffset - 10 / s.zoom;
        const computedNextOffset = s.dragStartOffset - nextMouseDx / s.zoom;
        assert(Math.abs(computedNextOffset - expectedNextOffset) < 0.01,
            `53c: mid-drag coordinate continuity broken (expected ${expectedNextOffset}, got ${computedNextOffset}, oldStart=${oldDragStartOffset}, newStart=${s.dragStartOffset})`);
        s.isDragging = false;
        window.__hbHistoryModeChange = undefined;
    }

    // 53d: Real async staged resync (>4,000 txs) with needsMirrorResync=true must NOT teleport viewOffset after rAF chunks finish
    {
        const s = setupLiveAt(981107, 1.6);
        const histBlocks = [];
        for (let h = 981095; h <= 981107; h++) histBlocks.push(mkBlk(h, t0 - (981107 - h) * 600));
        window.hbV2EnterHistoryMode(JSON.stringify({
            target_height: 981098,
            tip_height: 981107,
            blocks: histBlocks,
        }));
        s._liveBackup.needsMirrorResync = true;
        s.zoom = 0.75;

        // Build a real 4,100-tx snapshot payload that triggers `stageResync` + `deferVirtualX` across rAF chunks
        const bigTxs = [];
        for (let i = 0; i < 4100; i++) {
            bigTxs.push({ txid: txid(900000 + i), fee: 400 + (i % 50), vsize: 140, value: 10000, first_seen: t0 - 30, flags: 0 });
        }
        let resyncCalled = false;
        window.__hbResyncCanvasFromMirror = () => {
            resyncCalled = true;
            sse.hbV2InstallSnapshot(JSON.stringify({
                stream_epoch: 'e53d00000001',
                seq: 10,
                coverage: { status: 'complete' },
                recent_blocks: [mkBlk(981106, t0 - 1200), mkBlk(981107, t0 - 600), mkBlk(981108, t0)],
                pending_blocks: [],
                txs: bigTxs,
            }), true);
        };

        const tipSeg = s.timeline[s.timeline.length - 1];
        const targetScreenX = s.width * 0.75;
        s.viewOffset = tipSeg.x_end - targetScreenX / s.zoom;
        s._histPanRightPx = 80;
        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);

        assert(resyncCalled === true, '53d: needsMirrorResync must invoke __hbResyncCanvasFromMirror');
        assert(s._viewMode === 'live', '53d: must transition cleanly to live');
        assert(Math.abs(s.zoom - 0.75) < 1e-6, `53d: must preserve 0.75x zoom after mirror resync, got ${s.zoom}`);
        const offsetBeforeStageFinish = s.viewOffset;
        // Drain all async rAF staging chunks so finishSnapshot(true) runs
        drainRafs(200);
        assert(Math.abs(s.viewOffset - offsetBeforeStageFinish) < 0.01,
            `53d: async finishSnapshot(true) must NOT teleport viewOffset (before=${offsetBeforeStageFinish}, after=${s.viewOffset})`);
        window.__hbResyncCanvasFromMirror = undefined;
    }

    // 53e: 2-finger pinch (_pinchVx) + Safari trackpad gesture (_gestureAnchorVx) rebase with zero teleport & no autoFollow fight
    {
        const s = setupLiveAt(981107, 1.6);
        const histBlocks = [];
        for (let h = 981100; h <= 981107; h++) histBlocks.push(mkBlk(h, t0 - (981107 - h) * 600));
        window.hbV2EnterHistoryMode(JSON.stringify({ target_height: 981102, tip_height: 981107, blocks: histBlocks }));
        s.zoom = 1.1;
        const tipSeg = s.timeline[s.timeline.length - 1];
        const targetScreenX = s.width * 0.72;
        s.viewOffset = tipSeg.x_end - targetScreenX / s.zoom;
        s._pinching = true;
        s._pinchMid = { x: 400, y: 200 };
        s._pinchVx = s.viewOffset + 400 / s.zoom;
        s._gestureActive = true;
        s._gestureAnchorX = 300;
        s._gestureAnchorVx = s.viewOffset + 300 / s.zoom;
        s._histPanRightPx = 90;

        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);
        assert(s._viewMode === 'live', '53e: pinch-pan past tip must exit to live');
        assert(s.autoFollow === false, '53e: active pinch must not engage autoFollow mid-gesture');
        // Next pinch move at same mid/zoom must yield exact same viewOffset (0px jump)
        const recomputedPinchOffset = s._pinchVx - s._pinchMid.x / s.zoom;
        assert(Math.abs(recomputedPinchOffset - s.viewOffset) < 0.01,
            `53e: _pinchVx must be rebased to live coords (${recomputedPinchOffset} vs ${s.viewOffset})`);
        const recomputedGestureOffset = s._gestureAnchorVx - s._gestureAnchorX / s.zoom;
        assert(Math.abs(recomputedGestureOffset - s.viewOffset) < 0.01,
            `53e: _gestureAnchorVx must be rebased to live coords (${recomputedGestureOffset} vs ${s.viewOffset})`);
        s._pinching = false;
        s._gestureActive = false;
    }

    // 53f: 2+ new blocks arriving in History Mode must unstick _histMaxReached (no permanent deadlock) & allow seamless anchor
    {
        const s = setupLiveAt(981107, 1.6);
        const histBlocks = [];
        for (let h = 981100; h <= 981107; h++) histBlocks.push(mkBlk(h, t0 - (981107 - h) * 600));
        window.hbV2EnterHistoryMode(JSON.stringify({ target_height: 981105, tip_height: 981107, blocks: histBlocks }));
        assert(s._histMaxReached === true, '53f: initially at tip 981107');

        // Simulate 2 new blocks arriving via live SSE while user browses History Mode
        s.blockHeight = 981109;
        // Without fetch returning new blocks yet, liveTip > _histTipHeight must sync _histTipHeight & clear _histMaxReached
        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);
        assert(s._histTipHeight === 981109 && s._histMaxReached === false,
            `53f: 2 new SSE blocks must raise _histTipHeight to 981109 and clear _histMaxReached (got tip=${s._histTipHeight}, maxReached=${s._histMaxReached})`);

        // Even if the historical API lags behind live SSE and finishes with 0 blocks
        // (setting _histFetchRight=false, _histMaxReached=true at 981107),
        // 981107 is still inside _liveBackup.timeline so rightward pan seamlessly anchors on 981107 without deadlocking!
        s._histFetchRight = false;
        s._histMaxReached = true;
        const tipSeg = s.timeline[s.timeline.length - 1];
        s.viewOffset = tipSeg.x_end - (s.width * 0.75) / s.zoom;
        s._histPanRightPx = 60;
        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);
        assert(s._viewMode === 'live', '53f: lagging historical API must still allow seamless anchor return via _liveBackup');
    }

    // 53g: False-positive guard — Next/ArrowRight, cursor-anchored left zoom, FocusBlockHeight, & zero _histPanRightPx never bounce
    {
        const s = setupLiveAt(981107, 1.6);
        const histBlocks = [];
        for (let h = 981100; h <= 981107; h++) histBlocks.push(mkBlk(h, t0 - (981107 - h) * 600));
        window.hbV2EnterHistoryMode(JSON.stringify({ target_height: 981106, tip_height: 981107, blocks: histBlocks }));
        // Focus directly on tip block 981107 (puts 50% open space to its right)
        window.hbV2FocusBlockHeight(981107);
        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);
        assert(s._viewMode === 'history', '53g: hbV2FocusBlockHeight(tip) must not falsely bounce to LIVE');
        // Next button onto tip block must reset _histPanRightPx and stay in history
        s._histPanRightPx = 100;
        window.hbV2FocusBlockHeight(981105);
        window.handleControlClick('next');
        assert(s._histPanRightPx === 0, '53g: Next block button must reset _histPanRightPx');
        window._hbMaybeFetchMoreBlocks(s, s.viewOffset, s.viewOffset + s.width / s.zoom);
        assert(s._viewMode === 'history', '53g: Next block button must not falsely bounce to LIVE');
    }

    // 53h: Explicit Return to LIVE button (no opts) keeps classic snap to backup.zoom & autoFollow=true
    {
        const s = setupLiveAt(981107, 1.8);
        const histBlocks = [mkBlk(981106, t0 - 600), mkBlk(981107, t0)];
        window.hbV2EnterHistoryMode(JSON.stringify({ target_height: 981106, tip_height: 981107, blocks: histBlocks }));
        s.zoom = 0.6;
        s.viewOffsetY = 45;
        window.hbV2ExitHistoryMode();
        assert(s._viewMode === 'live', '53h: explicit exit must return to live');
        assert(Math.abs(s.zoom - 1.8) < 1e-6, `53h: explicit exit must restore backup.zoom 1.8, got ${s.zoom}`);
        assert(s.autoFollow === true && s.viewOffsetY === 0, '53h: explicit exit must re-engage autoFollow & reset viewOffsetY');
    }
});

// ═════════════════════════════════════════════════════════════════════════════
// Scenario 56: Unified (M, K) Crisp Lattice, K=2 Tinted Mortar, M>=2 Data-Honest
//              Macro-Bricks, Instant Wheel Detents, zoom>4 Snapping, DPR
// ═════════════════════════════════════════════════════════════════════════════
runScenario('56. Unified (M, K) lattice: K=2 tinted mortar, M>=2 data-honest macro-bricks, instant wheel detents, zoom>4 snap', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    function captureStyledRects(s, seg, baseline) {
        const drawn = [];
        let curRects = [];
        let pathBox = null;
        function addPt(px, py) {
            if (!pathBox) pathBox = { minX: px, maxX: px, minY: py, maxY: py };
            else {
                if (px < pathBox.minX) pathBox.minX = px;
                if (px > pathBox.maxX) pathBox.maxX = px;
                if (py < pathBox.minY) pathBox.minY = py;
                if (py > pathBox.maxY) pathBox.maxY = py;
            }
        }
        const spyCtx = {
            save() {}, restore() {}, closePath() {}, setLineDash() {},
            moveTo(x, y) { addPt(x, y); },
            lineTo(x, y) { addPt(x, y); },
            arcTo(x1, y1, x2, y2) { addPt(x1, y1); addPt(x2, y2); },
            quadraticCurveTo(x1, y1, x2, y2) { addPt(x1, y1); addPt(x2, y2); },
            roundRect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            createLinearGradient() { return { addColorStop() {} }; },
            beginPath() { curRects = []; pathBox = null; },
            rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            fillRect(x, y, w, h) { drawn.push({ x, y, w, h, fill: this.fillStyle, op: 'fillRect' }); },
            strokeRect() {},
            fill() {
                if (curRects.length > 0) {
                    for (const r of curRects) drawn.push({ ...r, fill: this.fillStyle, op: 'fill' });
                } else if (pathBox) {
                    drawn.push({
                        x: pathBox.minX, y: pathBox.minY,
                        w: pathBox.maxX - pathBox.minX, h: pathBox.maxY - pathBox.minY,
                        fill: this.fillStyle, op: 'path',
                    });
                }
                curRects = [];
                pathBox = null;
            },
            stroke() { curRects = []; pathBox = null; },
            fillStyle: '', strokeStyle: '', lineWidth: 1, shadowBlur: 0, shadowColor: '',
        };
        render.drawFlatlineSegment(spyCtx, seg, 400, 0, 400, baseline, '#2dd4bf', true, nowSec, 60, true);
        return drawn;
    }

    // 56a. K = 2 tinted mortar (0.40x @ 1x and 0.20x @ 2x): exact 1px opaque brick +
    //      exact 1px 0.34-alpha mortar neighbor, and dimmed spotlight bricks suppress mortar.
    for (const cfg of [{ zoom: 0.40, dpr: 1 }, { zoom: 0.20, dpr: 2 }]) {
        const s = resetState({
            virtualX: 400, width: 1000, height: 500,
            zoom: cfg.zoom, dpr: cfg.dpr, viewOffset: 11.25,
            _pixelGridPitch: 2, _pixelGridGroup: 1,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        for (let c = 0; c < 4; c++) {
            const gx = 100 + c * 5;
            const b = sse.buildBlip({
                txid: txid(56000 + c), fee: 500, vsize: 200,
                value: 50000, first_seen: nowSec - 60, flags: 0,
            }, gx, gx, 0, nowSec - 60, false);
            b.brickH = 4.0;
            sse.registerBlipInSeg(seg, b);
        }
        const drawn = captureStyledRects(s, seg, 300.4);
        const opaque = drawn.filter((r) => r.fill.endsWith('1.00)'));
        const mortar = drawn.filter((r) => r.fill.endsWith('0.34)'));
        assert(opaque.length === 4 && mortar.length === 4,
            `56a(${cfg.zoom}@${cfg.dpr}x): expected 4 opaque + 4 tinted mortar rects, got ${opaque.length}/${mortar.length}`);
        for (let i = 0; i < 4; i++) {
            const opX = Math.round(opaque[i].x * cfg.dpr);
            const opW = Math.round(opaque[i].w * cfg.dpr);
            const mX = Math.round(mortar[i].x * cfg.dpr);
            const mW = Math.round(mortar[i].w * cfg.dpr);
            assert(opW === 1 && mW === 1 && mX === opX + 1,
                `56a(${cfg.zoom}@${cfg.dpr}x): mortar must sit adjacent at +1 phys px (opX=${opX}, mX=${mX}, w=${opW}/${mW})`);
        }
        // Dimmed bricks under an unmatched fee-band spotlight must NOT emit 0.34 mortar
        s._spotlightBandMask = (1 << 7); // 300+ sat/vB (none match 2.5 sat/vB)
        const dimmedDrawn = captureStyledRects(s, seg, 300.4);
        const dimmedMortar = dimmedDrawn.filter((r) => r.fill.endsWith('0.34)'));
        assert(dimmedMortar.length === 0,
            `56a(${cfg.zoom}@${cfg.dpr}x): dimmed spotlight bricks must not emit 0.34 mortar, got ${dimmedMortar.length}`);
        s._spotlightBandMask = 0;

        // At K = 2 (Nyquist period), even during active LIVE crawl, horizontal origin MUST stay
        // integer-snapped so f = 0.5 never collapses 1px brick + 1px mortar into 0%-contrast mush!
        s.paused = false;
        s._smoothedLiveRate = 2.4;
        s.viewOffset = 11.25 + (0.5 / (cfg.zoom * cfg.dpr));
        const liveK2 = captureStyledRects(s, seg, 300.4).filter((r) => r.fill.endsWith('1.00)'));
        assert(liveK2.length === 4 && Math.abs(liveK2[0].x * cfg.dpr - Math.round(liveK2[0].x * cfg.dpr)) < 1e-6,
            `56a(${cfg.zoom}@${cfg.dpr}x): K=2 LIVE crawl must stay exact integer-locked to avoid Nyquist contrast null, got x=${liveK2[0] && liveK2[0].x}`);
        s._smoothedLiveRate = 0;
    }

    // 56b. M = 2 macro-brick mipmaps (0.30x @ 1x -> K=3, 0.20x @ 1x -> K=2 tinted):
    //      engages even below LOD_MIN_BLIPS_DESKTOP, keeps integer K spacing, and
    //      preserves notables, X-Ray, and +1 Next-Block matches sitting in shorter sibling columns!
    {
        const s = resetState({
            virtualX: 400, width: 1000, height: 500,
            zoom: 0.30, dpr: 1, viewOffset: 0,
            _pixelGridPitch: 3, _pixelGridGroup: 2,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        // Group g=10 covers col 20 (gx=100) and col 21 (gx=105):
        //   col 20 (taller): 4 normal 2 sat/vB bricks
        //   col 21 (shorter): 1 Whale + OP_RETURN + 50 sat/vB (+1 Next Block) brick!
        for (let r = 0; r < 4; r++) {
            const b = sse.buildBlip({
                txid: txid(56100 + r), fee: 400, vsize: 200,
                value: 10000, first_seen: nowSec - 60, flags: 0,
            }, 100, 100, r * 4, nowSec - 60, false);
            b.brickH = 4;
            sse.registerBlipInSeg(seg, b);
        }
        const whaleTxid = txid(56199);
        const whaleBlip = sse.buildBlip({
            txid: whaleTxid, fee: 10000, vsize: 200, // 50 sat/vB
            value: 5000000000, first_seen: nowSec - 60, flags: (1 << 0) | (1 << 14), // TX_WHALE | TX_OP_RETURN
        }, 105, 105, 0, nowSec - 60, false);
        whaleBlip.brickH = 12;
        whaleBlip.notableType = 'whale';
        whaleBlip.color = 'rgba(224, 90, 43, ';
        sse.registerBlipInSeg(seg, whaleBlip);

        // Group g=11 covers col 22 (gx=110) and col 23 (gx=115): 2 normal bricks
        for (let r = 0; r < 2; r++) {
            const b2 = sse.buildBlip({
                txid: txid(56200 + r), fee: 400, vsize: 200,
                value: 10000, first_seen: nowSec - 60, flags: 0,
            }, 110, 110, r * 4, nowSec - 60, false);
            b2.brickH = 4;
            sse.registerBlipInSeg(seg, b2);
        }

        // Unfiltered macro render: exact 2px bricks, exact K=3px group spacing, AND shorter col 21's whale preserved!
        // Must engage EVEN when legacy `_lodEnabled === false` (stale `localStorage.hb_lod === 'off'`)!
        s._lodEnabled = false;
        const macDrawn = captureStyledRects(s, seg, 300).filter((r) => r.op === 'fill');
        s._lodEnabled = true;
        const uniqMacX = Array.from(new Set(macDrawn.map((r) => Math.round(r.x)))).sort((a, b) => a - b);
        assert(uniqMacX.length === 2 && uniqMacX[1] - uniqMacX[0] === 3,
            `56b(M=2,K=3): expected 2 macro groups spaced by exact K=3px even with _lodEnabled=false, got ${JSON.stringify(uniqMacX)}`);
        assert(macDrawn.every((r) => Math.abs(r.w - 2) < 1e-6 && Math.abs(r.x - Math.round(r.x)) < 1e-6),
            `56b(M=2,K=3): every macro brick must be exact 2px wide on integer X`);
        const whalePreserved = macDrawn.some((r) => r.fill.startsWith('rgba(224, 90, 43,') && r.h >= 9);
        assert(whalePreserved,
            `56b(M=2,K=3): Whale notable in shorter sibling col 21 must be preserved via OR-union`);

        // M=2, K=3 macro stops stay exact integer-locked even during LIVE crawl (eliminates multi-second
        // gamma-dimming / blur breathing at 0.075x..0.30x where crawl is only 0.16..0.65 px/sec).
        s.paused = false;
        s._smoothedLiveRate = 2.4;
        s.viewOffset = 1.6667; // 0.5px shift at 0.30x
        const macLiveK3 = captureStyledRects(s, seg, 300).filter((r) => r.op === 'fill');
        const uniqMacLive = Array.from(new Set(macLiveK3.map((r) => Math.round(r.x)))).sort((a, b) => a - b);
        assert(uniqMacLive.length === 2 && uniqMacLive[1] - uniqMacLive[0] === 3
            && macLiveK3.every((r) => Math.abs(r.x - Math.round(r.x)) < 1e-6),
            `56b(M=2,K=3 LIVE): macro stops must remain integer-locked during LIVE crawl, got ${JSON.stringify(uniqMacLive)}`);
        s._smoothedLiveRate = 0;
        s.viewOffset = 0;

        // Next-Block +1 spotlight: shorter col 21's 50 sat/vB brick must still light up at alpha 1.00!
        s._spotlightBlockMask = 1;
        projection.installNextBlockProjection(s, {
            generation: 1, computed_at: nowSec, package_aware: true, is_full_block: true,
            cutoff_fee: 1000, cutoff_vsize: 100, // 10 sat/vB cutoff
            cutoff_contested: false, projected_tx_count: 100, projected_vbytes: 900000,
            projected_weight: 3600000, projected_total_fees: 500000, median_fee_rate_x100: 2000,
            cpfp_rescued_count: 0, parent_blocked_count: 0,
            included_exceptions: [], included_tail_exceptions: [],
            excluded_exceptions: [], excluded_tail_exceptions: [],
            later_parent_blocked_exceptions: [], exceptions_truncated: false,
        }, { animate: false, nowSec });
        const nbDrawn = captureStyledRects(s, seg, 300).filter((r) => r.op === 'fill');
        const nbLit = nbDrawn.filter((r) => r.fill.endsWith('1.00)'));
        assert(nbLit.length > 0 && nbLit.every((r) => Math.round(r.x) === uniqMacX[0]),
            `56b(M=2,NextBlock): +1 brick in shorter sibling col 21 must stay lit in group 0, got ${nbLit.length}`);
        s._spotlightBlockMask = 0;

        // X-Ray spotlight (OP_RETURN pill bit 6): shorter col 21's OP_RETURN brick must stay lit in group 0!
        s._spotlightXray = (1 << 6); // OP_RETURN X-Ray pill
        const xrDrawn = captureStyledRects(s, seg, 300).filter((r) => r.op === 'fill');
        const xrLit = xrDrawn.filter((r) => r.fill.endsWith('1.00)'));
        assert(xrLit.length > 0 && xrLit.every((r) => Math.round(r.x) === uniqMacX[0]),
            `56b(M=2,X-Ray): OP_RETURN match in shorter sibling col 21 must stay lit in group 0, got ${xrLit.length}`);
        s._spotlightXray = 0;

        // M=2, K=2 tinted mortar macro mode (0.20x @ 1x) stays integer-locked even during LIVE crawl
        s.zoom = 0.20;
        s._pixelGridPitch = 2;
        s._pixelGridGroup = 2;
        s.paused = false;
        s._smoothedLiveRate = 2.4;
        s.viewOffset = 2.5; // 0.5px shift at 0.20x
        const macK2 = captureStyledRects(s, seg, 300).filter((r) => r.op === 'fill');
        const macK2Mortar = macK2.filter((r) => r.fill.endsWith('0.34)'));
        assert(macK2Mortar.length > 0, '56b(M=2,K=2): macro-bricks at K=2 must emit 0.34 tinted mortar');
        assert(macK2.every((r) => Math.abs(r.x - Math.round(r.x)) < 1e-6),
            '56b(M=2,K=2): K=2 macro-bricks must remain integer-locked during LIVE crawl');
        s._smoothedLiveRate = 0;
        s.viewOffset = 0;
    }

    // 56c. stepBrickLattice strict monotonicity & exact round-trip reversibility on 1x & 2x DPR,
    //      plus K=6/K=7 2px mortar gap invariant (0% contrast swing during LIVE crawl at 1.2x/1.4x).
    for (const dpr of [1, 2]) {
        let z = 0.05;
        const ladder = [timeline.snapZoomToPhysicalPitch(z, dpr, 'nearest').zoom];
        for (let i = 0; i < 22; i++) {
            const next = timeline.stepBrickLattice(ladder[ladder.length - 1], dpr, 1, 0.012, 50);
            assert(next.zoom > ladder[ladder.length - 1] * (1 + 1e-4),
                `56c(${dpr}x): stepBrickLattice(+1) must strictly increase zoom`);
            assert(timeline.crispLatticeForZoom(next.zoom, dpr) !== null,
                `56c(${dpr}x): stepped zoom ${next.zoom} must sit on exact (M,K) lattice`);
            ladder.push(next.zoom);
        }
        // Step back down and verify exact reversibility all the way back to the starting stop
        for (let i = ladder.length - 1; i > 0; i--) {
            const prev = timeline.stepBrickLattice(ladder[i], dpr, -1, 0.012, 50);
            assert(Math.abs(prev.zoom - ladder[i - 1]) / ladder[i - 1] < 1e-6,
                `56c(${dpr}x): step(-1) from ${ladder[i]} expected ${ladder[i - 1]}, got ${prev.zoom}`);
        }
    }

    // K = 6 (1.2x) and K = 7 (1.4x) maintain a full 2px mortar gap (W = 4 / 5) so LIVE crawl has 0% contrast swing
    for (const cfg of [{ zoom: 1.20, k: 6, expectW: 4 }, { zoom: 1.40, k: 7, expectW: 5 }]) {
        const s = resetState({
            virtualX: 400, width: 1000, height: 500,
            zoom: cfg.zoom, dpr: 1, viewOffset: 0,
            _pixelGridPitch: cfg.k, _pixelGridGroup: 1,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        const b = sse.buildBlip({
            txid: txid(56300 + cfg.k), fee: 500, vsize: 200,
            value: 50000, first_seen: nowSec - 60, flags: 0,
        }, 100, 100, 0, nowSec - 60, false);
        b.brickH = 4.0;
        sse.registerBlipInSeg(seg, b);
        const drawnK = captureStyledRects(s, seg, 300.4).filter((r) => r.op === 'fill');
        assert(drawnK.length === 1 && Math.abs(drawnK[0].w - cfg.expectW) < 1e-6,
            `56c(K=${cfg.k}): expected W=${cfg.expectW} (G=2px), got w=${drawnK[0] && drawnK[0].w}`);
    }

    // 56d. zoom > 4 detailed tiles snap to exact integer physical pixels when settled
    {
        const s = resetState({
            virtualX: 400, width: 1000, height: 500,
            zoom: 6.0, dpr: 1, viewOffset: 90.37,
            _pixelGridPitch: 30, _pixelGridGroup: 1,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        for (let c = 0; c < 3; c++) {
            const gx = 100 + c * 5;
            const b = sse.buildBlip({
                txid: txid(56400 + c), fee: 500, vsize: 200,
                value: 50000, first_seen: nowSec - 60, flags: 0,
            }, gx, gx, 0, nowSec - 60, false);
            b.brickH = 4.0;
            sse.registerBlipInSeg(seg, b);
        }
        const zDrawn = captureStyledRects(s, seg, 300.4);
        // Filter main tile fills (op === 'path' from roundRect, width >= 15px at 6x zoom)
        const tiles = zDrawn.filter((r) => r.op === 'path' && r.w >= 15 && r.h >= 4);
        assert(tiles.length === 3, `56d(zoom=6): expected 3 main tile fills, got ${tiles.length}`);
        const uniqTileX = Array.from(new Set(tiles.map((r) => Math.round(r.x)))).sort((a, b) => a - b);
        assert(uniqTileX.length === 3 && uniqTileX[1] - uniqTileX[0] === 30 && uniqTileX[2] - uniqTileX[1] === 30,
            `56d(zoom=6): detailed tiles must preserve exact K=30 pitch, got ${JSON.stringify(uniqTileX)}`);
        for (const t of tiles) {
            assert(Math.abs(t.x - Math.round(t.x)) < 1e-6 && Math.abs(t.y - Math.round(t.y)) < 1e-6
                && Math.abs(t.w - Math.round(t.w)) < 1e-6 && Math.abs(t.h - Math.round(t.h)) < 1e-6,
                `56d(zoom=6): detailed tile X/Y/W/H must be exact integer physical pixels, got (${t.x}, ${t.y}, ${t.w}, ${t.h})`);
        }
        // Active LIVE crawl at zoom > 4 glides smoothly with continuous X while keeping exact K=30 pitch
        s.paused = false;
        s._smoothedLiveRate = 2.4;
        s.viewOffset = 90.41; // 0.24px shift at 6x
        const zLive = captureStyledRects(s, seg, 300.4).filter((r) => r.op === 'path' && r.w >= 15 && r.h >= 4);
        const uniqLiveTileX = Array.from(new Set(zLive.map((r) => Number(r.x.toFixed(4))))).sort((a, b) => a - b);
        assert(uniqLiveTileX.length === 3
            && Math.abs((uniqLiveTileX[1] - uniqLiveTileX[0]) - 30) < 1e-4
            && Math.abs((uniqLiveTileX[2] - uniqLiveTileX[1]) - 30) < 1e-4
            && Math.abs(uniqLiveTileX[0] - Math.round(uniqLiveTileX[0])) > 0.05,
            `56d(zoom=6 LIVE): detailed tiles must glide smoothly with exact K=30 pitch, got ${JSON.stringify(uniqLiveTileX)}`);
        s._smoothedLiveRate = 0;
    }

    // 56e. Wheel event listener: Instant Detent lattice stepping & mid-preset direction reversal
    {
        const listeners = {};
        const mockCanvas = {
            style: {},
            addEventListener(evt, fn) { listeners[evt] = fn; },
            removeEventListener() {},
            getBoundingClientRect() { return { left: 0, top: 0, width: 1000, height: 500 }; },
        };
        const s = resetState({
            canvas: mockCanvas, width: 1000, height: 500, zoom: 0.80, dpr: 1,
            minZoom: 0.012, maxZoom: 50, _pixelGridPitch: 4, _pixelGridGroup: 1,
            _wheelZoomAccum: 0,
        });
        interaction.setupInputHandlers(mockCanvas);
        const wheelFn = listeners.wheel;
        assert(typeof wheelFn === 'function', '56e: wheel listener must register');

        // Instant Detent (0ms): 1 notch out steps 0.80x -> 0.60x synchronously with lock active!
        wheelFn({ deltaY: 100, deltaX: 0, deltaMode: 0, clientX: 500, ctrlKey: false, shiftKey: false, preventDefault() {} });
        assert(Math.abs(s.zoom - 0.60) < 1e-6 && s._pixelGridPitch === 3 && s._pixelGridGroup === 1 && !s._zoomAnimRaf,
            `56e(Instant): 1 wheel notch out from 0.80x must land instantaneously on 0.60x (K=3), got z=${s.zoom}, K=${s._pixelGridPitch}`);

        // 2 more notches out cross cleanly from K=2 (0.40x) into macro M=2,K=3 (0.30x)!
        wheelFn({ deltaY: 100, deltaX: 0, deltaMode: 0, clientX: 500, ctrlKey: false, shiftKey: false, preventDefault() {} });
        assert(Math.abs(s.zoom - 0.40) < 1e-6 && s._pixelGridPitch === 2 && s._pixelGridGroup === 1,
            `56e(Instant): notch 2 must land on 0.40x (M=1,K=2), got z=${s.zoom}`);
        wheelFn({ deltaY: 100, deltaX: 0, deltaMode: 0, clientX: 500, ctrlKey: false, shiftKey: false, preventDefault() {} });
        assert(Math.abs(s.zoom - 0.30) < 1e-6 && s._pixelGridPitch === 3 && s._pixelGridGroup === 2,
            `56e(Instant): notch 3 must land on macro 0.30x (M=2,K=3), got z=${s.zoom}, M=${s._pixelGridGroup}, K=${s._pixelGridPitch}`);

        // Fine trackpad scroll accumulates cleanly without premature jitter and steps 1 detent at threshold
        wheelFn({ deltaY: -8, deltaX: 0, deltaMode: 0, clientX: 500, ctrlKey: false, shiftKey: false, preventDefault() {} });
        assert(Math.abs(s.zoom - 0.30) < 1e-6, '56e(Instant): sub-threshold fine tick must not step yet');
        wheelFn({ deltaY: -30, deltaX: 0, deltaMode: 0, clientX: 500, ctrlKey: false, shiftKey: false, preventDefault() {} });
        assert(Math.abs(s.zoom - 0.40) < 1e-6 && s._pixelGridPitch === 2 && s._pixelGridGroup === 1,
            `56e(Instant): accumulated fine scroll must step cleanly to 0.40x, got z=${s.zoom}`);

        // Reversing direction mid-way through a 20x preset while zoom is 2.0 must step OUT (< 2.0), never IN!
        s.zoom = 2.0;
        s._zoomAnimTarget = 20.0;
        wheelFn({ deltaY: 100, deltaX: 0, deltaMode: 0, clientX: 500, ctrlKey: false, shiftKey: false, preventDefault() {} });
        assert(s.zoom < 2.0 && !s._zoomAnimRaf,
            `56e(Instant): scrolling OUT mid-20x preset must step instantaneously below 2.0, got z=${s.zoom}`);
        interaction.stopZoomAnim();

        // 56f. Hostile-review invariants: snapZoomClamped stays on-lattice at minZoom/maxZoom extremes
        //      on every DPR, and stepBrickLattice(-1) at MAX_MACRO_GROUP never zooms IN.
        for (const d of [1, 1.25, 1.5, 2, 3, 1.2504]) {
            const loS = timeline.snapZoomClamped(0.012, d, 'floor', 0.012, 50);
            assert(loS.zoom >= 0.012 && loS.zoom <= 50 && timeline.crispLatticeForZoom(loS.zoom, d) !== null,
                `56f(${d}x): snapZoomClamped at minZoom=0.012 must stay in-bounds & on-lattice, got ${JSON.stringify(loS)}`);
            const hiS = timeline.snapZoomClamped(50, d, 'ceil', 0.012, 50);
            assert(hiS.zoom >= 0.012 && hiS.zoom <= 50 && timeline.crispLatticeForZoom(hiS.zoom, d) !== null,
                `56f(${d}x): snapZoomClamped at maxZoom=50 must stay in-bounds & on-lattice, got ${JSON.stringify(hiS)}`);
        }
        const floorCapZ = 2 / (5 * timeline.MAX_MACRO_GROUP);
        const stepAtFloor = timeline.stepBrickLattice(floorCapZ, 1, -1, 0.001, 50);
        assert(stepAtFloor.zoom <= floorCapZ + 1e-9,
            `56f: stepBrickLattice(-1) at MAX_MACRO_GROUP must never zoom IN, got ${stepAtFloor.zoom} vs ${floorCapZ}`);

        // formatZoomLabel renders every macro & 1:1 stop cleanly without IEEE-754 down-rounding or duplicate labels
        assert(timeline.formatZoomLabel(0.075) === '0.075x', `56f: 0.075 -> ${timeline.formatZoomLabel(0.075)}`);
        assert(timeline.formatZoomLabel(0.05) === '0.05x', `56f: 0.05 -> ${timeline.formatZoomLabel(0.05)}`);
        assert(timeline.formatZoomLabel(0.0375) === '0.038x', `56f: 0.0375 -> ${timeline.formatZoomLabel(0.0375)}`);
        assert(timeline.formatZoomLabel(0.025) === '0.025x', `56f: 0.025 -> ${timeline.formatZoomLabel(0.025)}`);
        assert(timeline.formatZoomLabel(0.01875) === '0.019x', `56f: 0.01875 -> ${timeline.formatZoomLabel(0.01875)}`);
        assert(timeline.formatZoomLabel(0.09998) === '0.10x', `56f: 0.09998 -> ${timeline.formatZoomLabel(0.09998)}`);
        assert(timeline.formatZoomLabel(0.60) === '0.60x', `56f: 0.60 -> ${timeline.formatZoomLabel(0.60)}`);
        assert(timeline.formatZoomLabel(0.9998) === '1.0x', `56f: 0.9998 -> ${timeline.formatZoomLabel(0.9998)}`);
        assert(timeline.formatZoomLabel(1.6) === '1.6x', `56f: 1.6 -> ${timeline.formatZoomLabel(1.6)}`);
    }
});

// ═════════════════════════════════════════════════════════════════════════════
// Scenario 57: Post-(M,K)-Refactor Fixes — Macro OR-Union, Tight/Counted Halos,
//              HiDPI LOD Dispatch & Per-Brick LOD, Uniform Vertical Mortar
// ═════════════════════════════════════════════════════════════════════════════
runScenario('57. Post-lattice fixes: macro OR-union, tight/counted halos, HiDPI LOD dispatch, per-brick LOD, uniform mortar', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    function captureCanvasOps(fn) {
        const fills = [];
        const strokes = [];
        let curRects = [];
        const spyCtx = {
            save() {}, restore() {}, closePath() {}, setLineDash() {},
            moveTo() {}, lineTo() {}, arcTo() {}, quadraticCurveTo() {},
            roundRect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            createLinearGradient() { return { addColorStop() {} }; },
            beginPath() { curRects = []; },
            rect(x, y, w, h) { curRects.push({ x, y, w, h }); },
            fillRect(x, y, w, h) { fills.push({ x, y, w, h, fill: this.fillStyle }); },
            strokeRect(x, y, w, h) { strokes.push({ x, y, w, h, stroke: this.strokeStyle, lw: this.lineWidth }); },
            fill() {
                for (const r of curRects) fills.push({ ...r, fill: this.fillStyle });
                curRects = [];
            },
            stroke() {
                for (const r of curRects) strokes.push({ ...r, stroke: this.strokeStyle, lw: this.lineWidth });
                curRects = [];
            },
            fillStyle: '', strokeStyle: '', lineWidth: 1, shadowBlur: 0, shadowColor: '',
        };
        fn(spyCtx);
        return { fills, strokes };
    }

    // 57a. Macro-brick OR-union preserves sibling spotlight matches even when tallCol
    //      already has a tier-4 match at the bottom, and avoids double-drawing +2 courses.
    {
        const s = resetState({
            virtualX: 400, width: 1000, height: 500,
            zoom: 0.10, dpr: 1, viewOffset: 0,
            _pixelGridPitch: 2, _pixelGridGroup: 4,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        const PQ_FLAGS = (1 << 22); // TX_QUANTUM_SAFE (Notable + PQ Script)
        // Group g=5 covers cols 20..23 (gx = 100, 105, 110, 115).
        // Col 20 (tallCol, h=120): 1 PQ brick at bottom (y=0..4) + 29 normal bricks (y=4..120).
        const pqBottom = sse.buildBlip({
            txid: txid(57000), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: PQ_FLAGS,
        }, 100, 100, 0, nowSec - 60, false);
        pqBottom.brickH = 4;
        sse.registerBlipInSeg(seg, pqBottom);
        for (let r = 1; r < 30; r++) {
            const norm = sse.buildBlip({
                txid: txid(57000 + r), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0,
            }, 100, 100, r * 4, nowSec - 60, false);
            norm.brickH = 4;
            sse.registerBlipInSeg(seg, norm);
        }
        // Col 21 (sibling, h=100): 25 PQ bricks stacked y=0..100!
        for (let r = 0; r < 25; r++) {
            const pqSib = sse.buildBlip({
                txid: txid(57100 + r), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: PQ_FLAGS,
            }, 105, 105, r * 4, nowSec - 60, false);
            pqSib.brickH = 4;
            sse.registerBlipInSeg(seg, pqSib);
        }

        // Spotlight Notables + PQ Script (1<<10 | 1<<16)
        s._spotlightXray = (1 << 10) | (1 << 16);
        const { fills, strokes } = captureCanvasOps((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 400, 0, 400, 300, '#2dd4bf', true, nowSec, 60, true);
        });
        const lit = fills.filter((f) => f.fill.endsWith('1.00)'));
        const minLitY = Math.min(...lit.map((r) => r.y));
        const maxLitBottom = Math.max(...lit.map((r) => r.y + r.h));
        // Sibling col 21's PQ stack reaches y = 300 - 100 = 200 (must NOT be dropped when tallCol matched at y=296..300!)
        assert(lit.length >= 20 && minLitY <= 205 && maxLitBottom >= 298,
            `57a: sibling PQ stack (y=0..100) must be OR-unioned even when tallCol matched at y=0..4 (lit=${lit.length}, minY=${minLitY})`);
        // Sparse count is 26 <= 40 -> halo must wrap ONLY matched y=0..100 (height ~100), NOT full tallCol h=120!
        assert(strokes.length > 0 && strokes.every((st) => st.h <= 106),
            `57a: sparse halo must tightly wrap matched span (~100px), not full column h=120, got heights=${JSON.stringify(strokes.map((st) => st.h))}`);

        // 57b. Dense clustered spotlight (> 40 txs in just 1 macro group) MUST suppress halos
        for (let r = 0; r < 30; r++) {
            const pqExtra = sse.buildBlip({
                txid: txid(57200 + r), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: PQ_FLAGS,
            }, 110, 110, r * 4, nowSec - 60, false);
            pqExtra.brickH = 4;
            sse.registerBlipInSeg(seg, pqExtra);
        }
        const denseOut = captureCanvasOps((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 400, 0, 400, 300, '#2dd4bf', true, nowSec, 60, true);
        });
        assert(denseOut.strokes.length === 0,
            `57b: 56 matched PQ txs clustered in 1 macro group (>40 txs) must emit 0 halos, got ${denseOut.strokes.length}`);
        s._spotlightXray = 0;

        // Single sparse match at bottom of tallCol (h=120): halo height must stay tiny (<= 10px), never 120px!
        const sSparse = resetState({
            virtualX: 400, width: 1000, height: 500,
            zoom: 0.10, dpr: 1, viewOffset: 0,
            _pixelGridPitch: 2, _pixelGridGroup: 4,
        });
        const segSp = sSparse.timeline[0];
        segSp.x_start = 0;
        const onePq = sse.buildBlip({
            txid: txid(57300), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: PQ_FLAGS,
        }, 100, 100, 0, nowSec - 60, false);
        onePq.brickH = 4;
        sse.registerBlipInSeg(segSp, onePq);
        for (let r = 1; r < 30; r++) {
            const norm = sse.buildBlip({
                txid: txid(57300 + r), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0,
            }, 100, 100, r * 4, nowSec - 60, false);
            norm.brickH = 4;
            sse.registerBlipInSeg(segSp, norm);
        }
        sSparse._spotlightXray = (1 << 10) | (1 << 16);
        const spOut = captureCanvasOps((ctx) => {
            render.drawFlatlineSegment(ctx, segSp, 400, 0, 400, 300, '#2dd4bf', true, nowSec, 60, true);
        });
        assert(spOut.strokes.length > 0 && spOut.strokes.every((st) => st.h <= 10),
            `57b(sparse): 1 bottom brick in 120px macro column must get tight <=10px halo, got ${JSON.stringify(spOut.strokes.map((st) => st.h))}`);
        sSparse._spotlightXray = 0;
    }

    // 57c. HiDPI/mobile settled M=1, K=2/3 stops route to drawFlatlineBricksBatched (never hijacked
    //      by drawFlatlineBlipsLOD), and transient drawFlatlineBlipsLOD uses per-brick X-Ray spotlighting
    //      without whole-column brightening or sub-pixel dimmed alpha-stacking.
    for (const cfg of [
        { dpr: 2, zoom: 0.20, k: 2, width: 1000, loadFill: 35000 },
        { dpr: 3, zoom: 2 / 15, k: 2, width: 390, loadFill: 25000 },
        { dpr: 3, zoom: 0.20, k: 3, width: 390, loadFill: 25000 },
    ]) {
        const s = resetState({
            virtualX: 400, width: cfg.width, height: 600,
            zoom: cfg.zoom, dpr: cfg.dpr, viewOffset: 0,
            _pixelGridPitch: cfg.k, _pixelGridGroup: 1,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        seg._loadFillCount = cfg.loadFill; // exceeds LOD_MIN_BLIPS_MOBILE/DESKTOP
        // Col 100: bottom brick has Packages+Chain, top 4 bricks have flags=0
        const ch = sse.buildBlip({
            txid: txid(57400), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60,
            flags: (1 << 18) | (1 << 24), // TX_PACKAGE | TX_PACKAGE_CHAIN
        }, 100, 100, 0, nowSec - 60, false);
        ch.brickH = 4;
        sse.registerBlipInSeg(seg, ch);
        for (let r = 1; r <= 4; r++) {
            const plain = sse.buildBlip({
                txid: txid(57400 + r), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0,
            }, 100, 100, r * 4, nowSec - 60, false);
            plain.brickH = 4;
            sse.registerBlipInSeg(seg, plain);
        }
        s._spotlightXray = (1 << 11) | (1 << 15); // Packages: Chains
        const out = captureCanvasOps((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 400, 0, 400, 300, '#2dd4bf', true, nowSec, 60, true);
        });
        const litRects = out.fills.filter((f) => f.fill.endsWith('1.00)'));
        const dimRects = out.fills.filter((f) => f.fill.endsWith('0.10)'));
        // Must have rendered via drawFlatlineBricksBatched: 1 lit brick + 4 dimmed individual bricks!
        assert(litRects.length === 1 && dimRects.length === 4,
            `57c(${cfg.dpr}x K=${cfg.k}): settled M=1 must use drawFlatlineBricksBatched (1 lit + 4 dimmed), got ${litRects.length}/${dimRects.length}`);
        s._spotlightXray = 0;
    }

    // Transient drawFlatlineBlipsLOD with X-Ray Chains spotlight must NOT light up non-matching bricks
    // in the same column, AND must merge two overlapping columns on the same pxInt without double-dimming.
    {
        const s = resetState({
            virtualX: 400, width: 390, height: 600,
            zoom: 0.05, dpr: 1, viewOffset: 0,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        // Both col 100 (cx=5.0) and col 105 (cx=5.25) fall into pxInt = 5!
        const ch = sse.buildBlip({
            txid: txid(57500), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60,
            flags: (1 << 18) | (1 << 24),
        }, 100, 100, 0, nowSec - 60, false);
        ch.brickH = 4;
        sse.registerBlipInSeg(seg, ch);
        for (let r = 1; r <= 5; r++) {
            const plain1 = sse.buildBlip({
                txid: txid(57500 + r), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0,
            }, 100, 100, r * 4, nowSec - 60, false);
            plain1.brickH = 4;
            sse.registerBlipInSeg(seg, plain1);
        }
        for (let r = 0; r <= 5; r++) {
            const plain2 = sse.buildBlip({
                txid: txid(57550 + r), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0,
            }, 105, 105, r * 4, nowSec - 60, false);
            plain2.brickH = 4;
            sse.registerBlipInSeg(seg, plain2);
        }
        s._spotlightXray = (1 << 11) | (1 << 15);
        const lodOut = captureCanvasOps((ctx) => {
            render.drawFlatlineBlipsLOD(ctx, seg, 0, 400, 300, 0.05, nowSec);
        });
        const litLod = lodOut.fills.filter((f) => f.fill.endsWith('1.00)'));
        const dimLod = lodOut.fills.filter((f) => f.fill.endsWith('0.10)'));
        assert(litLod.length === 1 && litLod[0].h <= 5,
            `57c(LOD X-Ray): only the 4px matching brick must light up (not the 24px column), got ${JSON.stringify(litLod)}`);
        assert(dimLod.length === 1 && Math.abs(dimLod[0].h - 20) <= 1,
            `57c(LOD merge): overlapping pxInt columns must emit ONE merged 20px dimmed span (zero alpha-stacking), got ${JSON.stringify(dimLod)}`);
        s._spotlightXray = 0;
    }

    // 57d. Uniform height-independent vertical mortar gap: 45px tall brick and 4px normal brick
    //      get identical capped vertical mortar (never 16% = 7px void) across batched, macro, and zoom>4.
    for (const dpr of [1, 2, 3]) {
        const z = 3.0;
        const snap = timeline.snapZoomClamped(z, dpr, 'nearest', 0.012, 50);
        const s = resetState({
            virtualX: 400, width: 400, height: 600,
            zoom: snap.zoom, dpr: dpr, viewOffset: 0,
            _pixelGridPitch: snap.pitch, _pixelGridGroup: snap.group,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        const bTall = sse.buildBlip({
            txid: txid(57600 + dpr), fee: 400, vsize: 50000, value: 10000, first_seen: nowSec - 60, flags: 0,
        }, 100, 100, 0, nowSec - 60, false);
        bTall.brickH = 45.0;
        sse.registerBlipInSeg(seg, bTall);
        const bNorm = sse.buildBlip({
            txid: txid(57610 + dpr), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0,
        }, 100, 100, 45.0, nowSec - 60, false);
        bNorm.brickH = 4.0;
        sse.registerBlipInSeg(seg, bNorm);
        const bTop = sse.buildBlip({
            txid: txid(57620 + dpr), fee: 400, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0,
        }, 100, 100, 49.0, nowSec - 60, false);
        bTop.brickH = 4.0;
        sse.registerBlipInSeg(seg, bTop);

        const out = captureCanvasOps((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 400, 0, 400, 300, '#2dd4bf', true, nowSec, 60, true);
        });
        const rects = out.fills.filter((f) => f.fill.includes('rgba(')).sort((a, b) => b.y - a.y);
        assert(rects.length === 3, `57d(${dpr}x): expected 3 stacked bricks, got ${rects.length}`);
        // rects[0] = bTall (bottom), rects[1] = bNorm (mid), rects[2] = bTop (top)
        const gapAboveTall = rects[0].y - (rects[1].y + rects[1].h);
        const gapAboveNorm = rects[1].y - (rects[2].y + rects[2].h);
        assert(gapAboveTall > 0 && gapAboveTall <= 1.1 && Math.abs(gapAboveTall - gapAboveNorm) < 0.05,
            `57d(${dpr}x): gap above 45px brick (${gapAboveTall.toFixed(3)} CSS px) must match 4px brick (${gapAboveNorm.toFixed(3)} CSS px), never 7px void`);
    }
});

// ---------------------------------------------------------------------------
// Scenario 58: First-Load Intro Macro-Bricks & Laptop Polish (continuous macro
//              zoom, no double blackout fade, synced live sweep, deferred zoom>4
//              rings, stale hover clear, non-overlapping tooltips, smooth Focus Chain)
// ---------------------------------------------------------------------------
runScenario('58. First-load intro macro-bricks, no blackout fade, deferred zoom>4 rings, hover clear, tooltips & Focus Chain', () => {
    const nowSec = Math.floor(Date.now() / 1000);

    const captureRects = (fn) => {
        const fills = [];
        let curFill = '';
        let pathRects = [];
        const ctx = {
            save() {}, restore() {},
            beginPath() { pathRects = []; },
            moveTo() {}, lineTo() {}, arcTo() {}, arc() {}, quadraticCurveTo() {}, closePath() {},
            setLineDash() {},
            rect(x, y, w, h) { pathRects.push({ x, y, w, h }); },
            fill() {
                for (const r of pathRects) fills.push({ ...r, fill: curFill });
                pathRects = [];
            },
            fillRect(x, y, w, h) { fills.push({ x, y, w, h, fill: curFill }); },
            stroke() { pathRects = []; },
            strokeRect() {},
            fillText() {},
            measureText(t) { return { width: String(t).length * 7 }; },
            createLinearGradient() { return { addColorStop() {} }; },
            get fillStyle() { return curFill; },
            set fillStyle(v) { curFill = v; },
            set strokeStyle(_) {},
            set lineWidth(_) {}, set font(_) {}, set textAlign(_) {}, set textBaseline(_) {},
            set shadowBlur(_) {}, set shadowColor(_) {}, set shadowOffsetY(_) {},
            get globalAlpha() { return 1; }, set globalAlpha(_) {},
        };
        fn(ctx);
        return fills;
    };

    // 58a. On 1.5x laptop DPR with 130k mempool:
    //      - `_intro.phase === 'hold'` uses crisp settled macro-bricks (3 separate bricks, NOT 1 LOD needle)
    //      - Falling bricks on compact laptop sky (`baseline = 240`) stay inside canvas (`y >= 0`)
    //      - `_intro.phase === 'zoom'` below physCol < 2.0 uses continuous world-anchored macro-bricks
    //        (still 3 separate bricks, NOT 1 merged LOD vertical bar)
    {
        const dpr = 1.5;
        const holdSnap = timeline.snapZoomClamped(0.08, dpr, 'floor', 0.012, 50);
        assert(holdSnap.group >= 2 && holdSnap.pitch >= 2, `58a: expected macro stop at 0.08@1.5x, got ${JSON.stringify(holdSnap)}`);
        const s = resetState({
            virtualX: 5000, width: 1600, height: 480,
            zoom: holdSnap.zoom, dpr: dpr, _dprY: dpr, viewOffset: 0,
            _pixelGridPitch: holdSnap.pitch, _pixelGridGroup: holdSnap.group,
        });
        s._intro = { phase: 'hold', start: nowSec, fromZoom: holdSnap.zoom };
        const seg = s.timeline[0];
        seg.x_start = 0;
        seg._loadFillCount = 130000;
        // Stack 3 identical-fee bricks in col 100 (`sy = 0, 5, 10`) plus a tall stack at `sy = 160` falling
        for (let k = 0; k < 3; k++) {
            const b = sse.buildBlip({
                txid: txid(58000 + k), fee: 100, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0,
            }, 100, 100, k * 5, nowSec - 60, false);
            b.brickH = 4.5;
            sse.registerBlipInSeg(seg, b);
        }
        const bHighDrop = sse.buildBlip({
            txid: txid(58010), fee: 100, vsize: 200, value: 10000, first_seen: nowSec, flags: 0,
        }, 300, 300, 165, nowSec - 0.05, true);
        bHighDrop.brickH = 6.0;
        sse.registerBlipInSeg(seg, bHighDrop);

        const holdFills = captureRects((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 5000, 0, 5000, 240, '#34b37a', true, nowSec, 60, true);
        }).filter((f) => f.fill.includes('rgba(') && !f.fill.endsWith('0.34)'));
        const col100X = (100 - s.viewOffset) * holdSnap.zoom;
        const holdCol100 = holdFills.filter((f) => Math.abs(f.x - col100X) < 3);
        assert(holdCol100.length === 3,
            `58a(hold): expected 3 distinct macro-bricks in col 100 during _intro.hold (not 1 smeared LOD bar), got ${holdCol100.length}`);
        const minHoldY = Math.min(...holdFills.map((f) => f.y));
        assert(minHoldY >= 0,
            `58a(sky cap): falling high-stack brick sheared above canvas top edge (minY=${minHoldY.toFixed(1)})`);

        // Switch to `_intro.phase === 'zoom'` at a non-lattice sub-Nyquist zoom (5 * 0.11 * 1.5 = 0.825 < 2.0,
        // dynM = 4, groupPhys = 3.30 -> mid-octave trilinear cross-fade between M=4 and M=2!)
        // AND verify mid-sized (< 30k) mempools with legacy `_lodEnabled = false` stay in continuous macro-bricks!
        s._intro.phase = 'zoom';
        s.zoom = 0.11;
        seg._loadFillCount = 15000;
        s._lodEnabled = false;
        const zoomFills = captureRects((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 5000, 0, 5000, 240, '#34b37a', true, nowSec, 60, true);
        }).filter((f) => f.fill.includes('rgba('));
        const zoomCol100X = (100 - s.viewOffset) * s.zoom;
        const zoomCol100 = zoomFills.filter((f) => Math.abs(f.x - zoomCol100X) < 3);
        const uniqZoomW = Array.from(new Set(zoomCol100.map((f) => Math.round(f.w * 100))));
        assert(zoomCol100.length === 6 && uniqZoomW.length === 2,
            `58a(trilinear mid-octave): expected 2 cross-faded passes (3 coarse M=4 + 3 fine M=2 bricks) during _intro.zoom, got count=${zoomCol100.length} widths=${JSON.stringify(uniqZoomW)}`);

        // Boundary handoff at `physCol = 1.98 -> 2.02` (`M = 2 -> 1` into `drawFlatlineBricksBatched`):
        // right past `physCol = 2.0`, 1:1 bricks must already be separated (zero overlapped green/blue soup).
        s.zoom = 2.02 / (5 * dpr); // physCol = 2.02
        const postSplitFills = captureRects((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 5000, 0, 5000, 240, '#34b37a', true, nowSec, 60, true);
        }).filter((f) => f.fill.includes('rgba('));
        const colStep202 = 5 * s.zoom;
        const postCol100X = (100 - s.viewOffset) * s.zoom;
        const postCol100 = postSplitFills.filter((f) => Math.abs(f.x - postCol100X) < 3);
        assert(postCol100.length === 3 && postCol100.every((r) => r.w <= colStep202 * 0.805 && r.h < 4.5),
            `58a(M=2->1 handoff): at physCol=2.02 bricks must be crisp & separated (w <= 0.8*colStep, h < bh), got ${JSON.stringify(postCol100)}`);

        // Continuity across `physCol = 0.98 -> 1.02` in unlocked batched mode (sub-30k non-transient):
        // height and width must not step discontinuously when `sepT` leaves 0.
        s._intro = null;
        s._pixelGridPitch = 0;
        s._pixelGridGroup = 0;
        s.zoom = 0.98 / (5 * dpr);
        const pre100 = captureRects((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 5000, 0, 5000, 240, '#34b37a', true, nowSec, 60, true);
        }).filter((f) => f.fill.includes('rgba(') && Math.abs(f.x - (100 - s.viewOffset) * s.zoom) < 3);
        s.zoom = 1.02 / (5 * dpr);
        const post100 = captureRects((ctx) => {
            render.drawFlatlineSegment(ctx, seg, 5000, 0, 5000, 240, '#34b37a', true, nowSec, 60, true);
        }).filter((f) => f.fill.includes('rgba(') && Math.abs(f.x - (100 - s.viewOffset) * s.zoom) < 3);
        assert(pre100.length === 3 && post100.length === 3
            && Math.abs(pre100[0].h - post100[0].h) < 0.05
            && Math.abs(pre100[0].w - post100[0].w) < 0.05,
            `58a(physCol=1.0 continuity): unexpected step across 0.98->1.02 (pre=${JSON.stringify(pre100[0])}, post=${JSON.stringify(post100[0])})`);
        s._lodEnabled = true;
    }

    // 58b. Initial snapshot preserves already-started `_loadFadeStart` (no blackout flash)
    //      and syncs live SSE arrivals' drop timestamp to `_introSweepEnd` (no right-edge spire)
    {
        const preFadeStart = nowSec - 6.0;
        const s = resetState({
            virtualX: 50, zoom: 1.5, width: 1440, height: 800,
            autoFollow: true, _revealEnabled: false, lastBlockTime: nowSec - 120,
            _loadFadeStart: preFadeStart,
        });
        const snapTups = [];
        for (let i = 0; i < 2400; i++) {
            snapTups.push([txid(58100 + i), nowSec - 200 + Math.floor(i / 12), 250, 200, 50000, 0, '', i + 1]);
        }
        sse.hbV2InstallSnapshot(JSON.stringify({
            transactions: snapTups, recent_blocks: [], pending_blocks: [],
            recent_confirmations: [], coverage: { status: 'complete' },
        }), false);
        drainRafs();
        assert(s._loadFadeStart === preFadeStart,
            `58b: snapshot install clobbered existing _loadFadeStart (${preFadeStart} -> ${s._loadFadeStart}), causing blackout flash`);
        assert(s._intro && s._intro.phase === 'hold' && s._introSweepEnd > nowSec,
            `58b: expected active _intro hold with future _introSweepEnd, got intro=${JSON.stringify(s._intro)} sweepEnd=${s._introSweepEnd}`);

        const liveTxId = txid(589990);
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'membership_add', txid: liveTxId, first_seen: nowSec }));
        sse.hbV2ApplyEffect(JSON.stringify({ type: 'tx_details', tx: [liveTxId, nowSec, 300, 200, 50000, 0, '', 0] }));
        sse.flushTxBatch();
        const seg = s.timeline[s.timeline.length - 1];
        const liveB = seg._blipsByTxid.get(liveTxId);
        assert(liveB && liveB.timestamp >= s._introSweepEnd,
            `58b: live arrival during initial rain sweep must wait until _introSweepEnd (${s._introSweepEnd}), got ts=${liveB && liveB.timestamp}`);
    }

    // 58c. zoom > 4 defers hovered & pinned highlight rings until AFTER upper stacked bricks paint
    {
        const s = resetState({
            virtualX: 400, width: 800, height: 600,
            zoom: 6.0, dpr: 1, viewOffset: 0,
            _pixelGridPitch: 30, _pixelGridGroup: 1,
        });
        const seg = s.timeline[0];
        seg.x_start = 0;
        const bLow = sse.buildBlip({ txid: txid(58201), fee: 300, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0 }, 100, 100, 0, nowSec - 60, false);
        const bMid = sse.buildBlip({ txid: txid(58202), fee: 300, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0 }, 100, 100, 10, nowSec - 60, false);
        const bTop = sse.buildBlip({ txid: txid(58203), fee: 300, vsize: 200, value: 10000, first_seen: nowSec - 60, flags: 0 }, 100, 100, 20, nowSec - 60, false);
        bLow.brickH = 9; bMid.brickH = 9; bTop.brickH = 9;
        sse.registerBlipInSeg(seg, bLow);
        sse.registerBlipInSeg(seg, bMid);
        sse.registerBlipInSeg(seg, bTop);
        s._pinnedTxid = bLow.txid;
        s._pinnedBlip = bLow;
        s.hoveredBlip = bMid;

        const ops = [];
        let curFill = '', curStroke = '';
        let pathMinY = Infinity;
        const spy = {
            save() {}, restore() {},
            beginPath() { pathMinY = Infinity; },
            moveTo(_, y) { if (y < pathMinY) pathMinY = y; },
            lineTo(_, y) { if (y < pathMinY) pathMinY = y; },
            arcTo(_, y1, _2, y2) { if (y1 < pathMinY) pathMinY = y1; if (y2 < pathMinY) pathMinY = y2; },
            rect(_, y) { if (y < pathMinY) pathMinY = y; },
            fill() { ops.push({ kind: 'fill', style: curFill, minY: pathMinY }); },
            fillRect(_, y) { ops.push({ kind: 'fill', style: curFill, minY: y }); },
            stroke() { ops.push({ kind: 'stroke', style: curStroke, minY: pathMinY }); },
            strokeRect(_, y) { ops.push({ kind: 'stroke', style: curStroke, minY: y }); },
            fillText() {},
            measureText() { return { width: 10 }; },
            createLinearGradient() { return { addColorStop() {} }; },
            get fillStyle() { return curFill; }, set fillStyle(v) { curFill = v; },
            get strokeStyle() { return curStroke; }, set strokeStyle(v) { curStroke = v; },
            set lineWidth(_) {}, set font(_) {}, set textAlign(_) {}, set textBaseline(_) {},
            set shadowBlur(_) {}, set shadowColor(_) {},
            get globalAlpha() { return 1; }, set globalAlpha(_) {},
        };
        render.drawFlatlineSegment(spy, seg, 400, 0, 400, 300, '#34b37a', true, nowSec, 60, true);
        const topBrickFillIdx = ops.findIndex((o) => o.kind === 'fill' && o.style.startsWith(bTop.color) && o.minY < 265);
        const hoverStrokeIdx = ops.findIndex((o) => o.kind === 'stroke' && o.style === 'rgba(255, 255, 255, 0.92)');
        const pinnedStrokeIdx = ops.findIndex((o) => o.kind === 'stroke' && o.style === '#ffffff');
        assert(topBrickFillIdx >= 0 && hoverStrokeIdx > topBrickFillIdx && pinnedStrokeIdx > topBrickFillIdx,
            `58c: zoom>4 hover (${hoverStrokeIdx}) and pinned (${pinnedStrokeIdx}) rings must paint AFTER top brick fill (${topBrickFillIdx})`);
    }

    // 58d. Wheel zoom & real mouse drag (>3px) clear stale hover state; tiny <=3px click jitter keeps it
    {
        const canvasListeners = {};
        const winListeners = {};
        const mockCanvas = {
            style: {},
            getBoundingClientRect() { return { left: 0, top: 0, width: 1200, height: 600 }; },
            addEventListener(ev, fn) { (canvasListeners[ev] = canvasListeners[ev] || []).push(fn); },
            removeEventListener() {},
        };
        const origWinAdd = globalThis.window.addEventListener;
        globalThis.window.addEventListener = (ev, fn) => { (winListeners[ev] = winListeners[ev] || []).push(fn); };
        const s = resetState({ virtualX: 500, width: 1200, height: 600, zoom: 2.0, dpr: 1, viewOffset: 0 });
        interaction.setupInputHandlers(mockCanvas);
        globalThis.window.addEventListener = origWinAdd;

        const fakeBlip = { txid: txid(58301), x: 100 };
        s.hoveredBlip = fakeBlip;
        s.hoveredFlatline = { segment: s.timeline[0] };
        canvasListeners.wheel[0]({ preventDefault() {}, deltaMode: 0, deltaX: 0, deltaY: 120, clientX: 200, clientY: 200, ctrlKey: false, shiftKey: false });
        assert(s.hoveredBlip === null && s.hoveredFlatline === null,
            '58d: wheel zoom must clear stale hoveredBlip & hoveredFlatline');

        // Stationary mousedown + 5px trackpad click jitter (<= 6px) preserves hoveredBlip so single-click still selects brick
        s.hoveredBlip = fakeBlip;
        canvasListeners.mousedown[0]({ button: 0, clientX: 200, clientY: 200 });
        winListeners.mousemove[0]({ clientX: 203, clientY: 202, target: mockCanvas });
        assert(s.hoveredBlip === fakeBlip, '58d: <=6px click jitter must preserve hoveredBlip for click handler');
        // Real drag (>6px) clears stale hoveredBlip
        winListeners.mousemove[0]({ clientX: 220, clientY: 200, target: mockCanvas });
        assert(s.hoveredBlip === null, '58d: active drag (>6px) must clear stale hoveredBlip');
        winListeners.mouseup[0]({});
    }

    // 58e. Blip tooltip flips below/beside a top-of-stack brick instead of covering it,
    //      and flatline tooltip reports "txs in mempool" (not "new txs in mempool").
    {
        const s = resetState({ virtualX: 500, width: 1000, height: 340, zoom: 2.0, dpr: 1, viewOffset: 0 });
        const seg = s.timeline[0];
        const bHigh = sse.buildBlip({ txid: txid(58401), fee: 500, vsize: 250, value: 50000, first_seen: nowSec - 60, flags: 0 }, 200, 200, 185, nowSec - 60, false);
        bHigh.brickH = 12;
        sse.registerBlipInSeg(seg, bHigh);
        const baseline = 260;
        const brickTop = baseline - 185 - 12; // 63
        const brickBot = baseline - 185;      // 75

        let boxBounds = null;
        let fillCalls = 0;
        const tipCtx = {
            save() {}, restore() {}, beginPath() {},
            moveTo(x, y) { if (fillCalls === 0) boxBounds = { minX: x, minY: y, maxX: x, maxY: y }; },
            lineTo(x, y) {
                if (fillCalls === 0 && boxBounds) {
                    boxBounds.minX = Math.min(boxBounds.minX, x);
                    boxBounds.minY = Math.min(boxBounds.minY, y);
                    boxBounds.maxX = Math.max(boxBounds.maxX, x);
                    boxBounds.maxY = Math.max(boxBounds.maxY, y);
                }
            },
            arcTo(x1, y1, x2, y2) {
                if (fillCalls === 0 && boxBounds) {
                    boxBounds.minX = Math.min(boxBounds.minX, x1, x2);
                    boxBounds.minY = Math.min(boxBounds.minY, y1, y2);
                    boxBounds.maxX = Math.max(boxBounds.maxX, x1, x2);
                    boxBounds.maxY = Math.max(boxBounds.maxY, y1, y2);
                }
            },
            fill() { fillCalls++; },
            stroke() {},
            fillText() {},
            measureText(t) { return { width: String(t).length * 7.2 }; },
            set fillStyle(_) {}, set strokeStyle(_) {}, set lineWidth(_) {},
            set font(_) {}, set textAlign(_) {}, set textBaseline(_) {},
            set shadowBlur(_) {}, set shadowColor(_) {}, set shadowOffsetY(_) {},
        };
        render.drawBlipTooltip(tipCtx, bHigh, 400, baseline);
        assert(boxBounds !== null, '58e: drawBlipTooltip should draw tooltip box');
        const overlapsY = boxBounds.minY < brickBot && boxBounds.maxY > brickTop;
        const overlapsX = boxBounds.minX < 408 && boxBounds.maxX > 392;
        assert(!(overlapsY && overlapsX),
            `58e: tooltip box ${JSON.stringify(boxBounds)} overlapped hovered brick at x=400 y=[${brickTop},${brickBot}]`);

        // Step 3 horizontal side-flip when neither above nor below fits (short 190px canvas)
        s.height = 190;
        boxBounds = null;
        fillCalls = 0;
        render.drawBlipTooltip(tipCtx, bHigh, 400, 260);
        assert(boxBounds !== null, '58e(side): drawBlipTooltip should draw side-flipped tooltip box');
        const sideOverlapsX = boxBounds.minX < 408 && boxBounds.maxX > 392;
        assert(!sideOverlapsX,
            `58e(side): short-canvas tooltip must flip beside brick at x=400 instead of overlapping it, got ${JSON.stringify(boxBounds)}`);

        // Flatline tooltip copy accuracy
        const flatTexts = [];
        const flatCtx = {
            ...tipCtx,
            fillText(t) { flatTexts.push(String(t)); },
        };
        render.drawFlatlineTooltip(flatCtx, {
            segment: seg,
            prevBlock: { height: 981868, timestamp: nowSec - 130 },
            nextBlock: null,
            pendingNext: null,
        }, 400, baseline);
        assert(flatTexts.some((t) => t.includes('txs in mempool') && !t.includes('new txs in mempool')),
            `58e: flatline tooltip must say "txs in mempool" (not "new txs in mempool"), got ${JSON.stringify(flatTexts)}`);
    }

    // 58f. Focus Chain elevated constellation keeps solo hops vertically aligned with the ribbon
    {
        const s = resetState({ zoom: 1.0, width: 1200, height: 600, viewOffset: 0, virtualX: 1000 });
        const seg = s.timeline[0];
        seg.x_start = 0;
        const xs = [200, 200, 200, 200, 460, 720, 720, 720, 720, 720]; // hop 4 is a >44px solo hop
        const ids = xs.map((_, i) => txid(58500 + i));
        for (let i = 0; i < ids.length; i++) {
            const b = sse.buildBlip({ txid: ids[i], fee: 300, vsize: 125, value: 10000, first_seen: nowSec - 60 + i, flags: 0 }, xs[i], xs[i], (i % 4) * 6, nowSec - 60, false);
            sse.registerBlipInSeg(seg, b);
        }
        const edges = [];
        for (let i = 0; i < ids.length - 1; i++) edges.push([ids[i], ids[i + 1]]);
        s._pinnedTxid = ids[4];
        window.hbV2SetPinnedLineage(JSON.stringify({
            pinned: ids[4],
            parents: [ids[3]],
            children: [ids[5]],
            ancestors: ids.slice(0, 4),
            descendants: ids.slice(5),
            edges,
            directOnly: false,
            focusMode: true,
        }));
        const noopCtx = {
            save() {}, restore() {}, beginPath() {}, moveTo() {}, lineTo() {}, arcTo() {},
            arc() {}, quadraticCurveTo() {}, closePath() {}, setLineDash() {},
            translate() {}, rotate() {}, fill() {}, stroke() {}, fillRect() {}, strokeRect() {},
            fillText() {}, measureText(t) { return { width: String(t).length * 6 }; },
            set fillStyle(_) {}, set strokeStyle(_) {}, set lineWidth(_) {}, set font(_) {},
            set textAlign(_) {}, set textBaseline(_) {}, set globalAlpha(_) {},
        };
        lineageRender.drawPinnedLineageOverlay(noopCtx, s, 1200, 600, 330, nowSec);
        const byId = new Map(s._pinnedLineage._hitNodes.map((n) => [n.txid, n]));
        const soloN = byId.get(ids[4]);
        const prevN = byId.get(ids[3]);
        const nextN = byId.get(ids[5]);
        assert(soloN && prevN && nextN, '58f: expected lifted solo node and neighbors');
        assert(Math.abs(soloN.y - prevN.y) <= 18 && Math.abs(soloN.y - nextN.y) <= 18,
            `58f: solo hop dipped out of constellation ribbon (prev=${prevN.y.toFixed(1)}, solo=${soloN.y.toFixed(1)}, next=${nextN.y.toFixed(1)})`);
        window.hbV2SetPinnedLineage(null);
    }
});

if (failures.length > 0) {
    console.error(`\nFAIL (${failures.length} of ${passed + failures.length} scenarios failed)`);
    process.exit(1);
}
console.log(`\nPASS  ${passed} of ${passed} Heartbeat carry/reveal/recovery scenarios passed`);
