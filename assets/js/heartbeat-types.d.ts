// Ambient TypeScript contracts for the Block Heartbeat Canvas engine (`assets/js/heartbeat*.js`).
// Checked via `npm run typecheck:heartbeat` (`tsc -p tsconfig.heartbeat.json`).
// Never loaded by browsers or `scripts/probe-js-modules.mjs` (zero runtime footprint).

interface HeartbeatLandmark {
    height?: number;
    title: string;
    description: string;
    color?: string;
}

interface ShatterParticle {
    offsetX: number;
    offsetY: number;
    speed: number;
    arcHeight: number;
    delay: number;
    size: number;
}

interface Blip {
    txid: string;
    x: number;
    gridX?: number;
    stackY?: number;
    brickW?: number;
    brickH?: number;
    height?: number;
    fee?: number;
    feeRate?: number | null;
    feePending?: boolean;
    vsize?: number;
    value?: number;
    valueUsd?: number | null;
    inputCount?: number;
    outputCount?: number;
    flags?: number;
    notableType?: string | null;
    opReturnText?: string | null;
    whale?: boolean;
    feeOutlier?: boolean;
    novelScript?: boolean;
    color?: string;
    opacity?: number;
    timestamp: number;
    firstSeen?: number;
    bobPhase?: number;
    isDrop?: boolean;
    fadeStart: number;
    absorbOriginX?: number;
    absorbTargetX?: number;
    particles?: ShatterParticle[] | null;
    _removed?: boolean;
    _segIdx?: number;
    _orderSeq?: number;
    _confirmedHeight?: number | null;
    _pendingInclusionHash?: string | null;
    _nbKey?: string;
    _nbKeyTxid?: string;
    _nbH1?: number;
    _nbH2?: number;
    _projTxid?: string;
    _projFee?: number | null;
    _projVsize?: number | null;
    _projPend?: boolean;
    _projEpoch?: number;
    _projPack?: number;
    _projPrevEpoch?: number;
    _projPrevPack?: number;
    _projOlderEpoch?: number;
    _projOlderPack?: number;
}

interface ColumnLodSummary {
    totalHeight: number;
    count: number;
    bandHeights: Float64Array;
    bandMasks: Int32Array;
    notableColor?: string | null;
    notableHeight?: number;
    maxFeeRate?: number;
    minFeeRate?: number;
    [key: string]: any;
}

interface ColumnSpotlightCache {
    summary: ColumnLodSummary;
    projEpoch: number;
    bandMask: number;
    xrayMask: number;
    blockMask: number;
    maxTier: number;
    matchCount: number;
    runs: any[];
}

interface ColumnTransitionCache {
    summary: ColumnLodSummary;
    curEpoch: number;
    prevEpoch: number;
    olderEpoch: number;
    bandMask: number;
    xrayMask: number;
    blockMask: number;
    anyMatch: boolean;
    matchCount: number;
    runs: any[];
}

type ColumnBlipList = Blip[] & {
    _lod?: ColumnLodSummary | null;
    _spotCache?: ColumnSpotlightCache | null;
    _transCache?: ColumnTransitionCache | null;
};

interface FlatlineSegment {
    type: 'flatline';
    x_start: number;
    x_end: number | null;
    color: string | null;
    inter_block_seconds: number | null;
    blips: Blip[];
    _blipsByTxid: Map<string, Blip>;
    _colHeights: Record<string, number>;
    _colBlips: Map<number, ColumnBlipList>;
    _colVersion?: number;
    _sortedByX?: boolean;
    _compressed?: boolean;
    _hasAbsorbing?: boolean;
    _absorbingList?: Blip[] | null;
    _maxColHeight?: number;
    _nextCullAt?: number;
    _pendingForHash?: string | null;
    _carryEndX?: number;
    _snapshotEndX?: number;
    _snapshotTailX?: number;
    _loadFillCount?: number;
    _tipCountCacheLen?: number;
    _tipCountCacheTs?: number;
    _tipCountCacheVal?: number;
    _revealFade?: number;
    _revealLineEnd?: number;
}

interface BlockSegment {
    type: 'block';
    hash: string | null;
    height: number;
    timestamp: number;
    observed_at: number;
    tx_count: number;
    total_fees: number;
    size: number;
    weight: number;
    miner: string | null;
    inter_block_seconds: number | null;
    points: number[];
    _minY: number;
    _minYIdx: number;
    _maxY: number;
    _maxYIdx: number;
    x_start: number;
    x_end: number;
    color: string;
    _strikeStart?: number;
    _strikePending?: boolean;
    _cachedSpikeTop?: number;
    _spikeTopFrame?: number;
    _historyTarget?: boolean;
    _revealFade?: number;
    _revealLineEnd?: number;
}

interface PendingBlockSegment {
    type: 'pending_block';
    hash: string;
    height: number;
    observed_at: number;
    observed_order?: number;
    receivedWallMs?: number;
    x_start: number;
    x_end: number;
    color: string;
    _revealFade?: number;
    _revealLineEnd?: number;
}

type TimelineSegment = FlatlineSegment | BlockSegment | PendingBlockSegment;

interface FlatlineHoverContext {
    segment: FlatlineSegment;
    prevBlock: TimelineSegment | null;
    nextBlock: TimelineSegment | null;
    pendingNext: TimelineSegment | null;
}

interface NextBlockProjectionRaw {
    generation?: number;
    computed_at?: number;
    package_aware?: boolean;
    is_full_block?: boolean;
    cutoff_fee?: number;
    cutoff_vsize?: number;
    cutoff_contested?: boolean;
    contested_through_block?: number;
    contested_dominant_block?: number;
    tied_at_cutoff_count?: number;
    tied_slots_remaining_vb?: number;
    projected_tx_count?: number;
    projected_vbytes?: number;
    projected_weight?: number;
    projected_total_fees?: number;
    median_fee_rate_x100?: number;
    cpfp_rescued_count?: number;
    parent_blocked_count?: number;
    included_exceptions?: string[];
    included_tail_exceptions?: string[];
    excluded_exceptions?: string[];
    excluded_tail_exceptions?: string[];
    later_parent_blocked_exceptions?: string[];
    exceptions_truncated?: boolean;
    recent_match_bps?: number | null;
    recent_match_blocks?: number;
    upcoming_blocks?: ProjectedBlockSummaryRaw[];
}

interface ProjectedBlockSummaryRaw {
    block_offset: number;
    is_full_block?: boolean;
    cutoff_fee?: number;
    cutoff_vsize?: number;
    cutoff_contested?: boolean;
    contested_through_block?: number;
    contested_dominant_block?: number;
    tied_at_cutoff_count?: number;
    tied_slots_remaining_vb?: number;
    tx_count?: number;
    vbytes?: number;
    weight?: number;
    total_fees?: number;
    median_fee_rate_x100?: number;
    cpfp_rescued_count?: number;
    included_exceptions?: string[];
    included_tail_exceptions?: string[];
    excluded_exceptions?: string[];
}

interface UpcomingBlockIndex {
    blockOffset: number;
    isFullBlock: boolean;
    cutoffFee: number;
    cutoffVsize: number;
    cutoffFeeBig: bigint;
    cutoffVsizeBig: bigint;
    cutoffRate: number;
    cutoffContested: boolean;
    contestedThroughBlock: number;
    contestedDominantBlock: number;
    tiedAtCutoffCount: number;
    tiedSlotsRemainingVb: number;
    txCount: number;
    vbytes: number;
    weight: number;
    totalFees: number;
    cpfpRescuedCount: number;
    included: Set<string>;
    includedTail: Set<string>;
    excluded: Set<string>;
}

interface NextBlockProjectionIndex {
    epoch: number;
    generation: number;
    computedAt: number;
    packageAware: boolean;
    isFullBlock: boolean;
    cutoffFee: number;
    cutoffVsize: number;
    cutoffFeeBig: bigint;
    cutoffVsizeBig: bigint;
    cutoffRate: number;
    cutoffContested: boolean;
    contestedThroughBlock: number;
    contestedDominantBlock: number;
    tiedAtCutoffCount: number;
    tiedSlotsRemainingVb: number;
    projectedTxCount: number;
    projectedVbytes: number;
    projectedWeight: number;
    projectedTotalFees: number;
    cpfpRescuedCount: number;
    parentBlockedCount: number;
    included: Set<string>;
    includedTail: Set<string>;
    excluded: Set<string>;
    excludedTail: Set<string>;
    laterParentBlocked: Set<string>;
    upcoming: UpcomingBlockIndex[];
    hasAnyExceptions: boolean;
    excBloom: Uint32Array | null;
    excBloomValid: boolean;
}

type BlockClassificationState =
    | 'in'
    | 'cpfp'
    | 'contested'
    | 'later_blocked'
    | 'later'
    | 'pending';

interface BlockClassification {
    block: number;
    throughBlock: number;
    state: BlockClassificationState;
}

interface NextBlockTransitionEntry {
    prev: NextBlockProjectionIndex;
    next: NextBlockProjectionIndex;
    startSec: number;
}

interface NextBlockTransitionFrame {
    prev: NextBlockProjectionIndex | null;
    w0: number;
    w1: number;
    w2: number;
    olderPrev: NextBlockProjectionIndex | null;
    olderW0: number;
    olderW1: number;
    olderW2: number;
    olderEase: number;
}

type NextBlockClassification =
    | 'likely_in'
    | 'likely_in_cpfp'
    | 'contested_floor'
    | 'later_blocked'
    | 'later'
    | 'pending';

interface LineageHitNode {
    txid: string;
    blip: Blip;
    x: number;
    y: number;
    w: number;
    h: number;
    cx: number;
    cy: number;
    lifted: boolean;
}

interface LineageOffscreenPill {
    side: 'left' | 'right';
    x: number;
    y: number;
    w: number;
    h: number;
    count: number;
    targetTxid: string;
    targetVx: number;
}

interface PinnedLineage {
    pinned: string;
    ancestors: Set<string>;
    descendants: Set<string>;
    directParents: Set<string>;
    directChildren: Set<string>;
    hopDepth: Map<string, number>;
    family: Set<string>;
    edges: Array<[string, string]>;
    directOnly: boolean;
    focusMode: boolean;
    hasRelatives: boolean;
    _hitNodes?: LineageHitNode[];
    _offscreenPills?: LineageOffscreenPill[];
}

interface HarvestResult {
    carriedLeftovers: Blip[];
    revealConfirmed: Blip[] | null;
    maxPartsPerBlip: number;
    postClearedCount?: number;
}

interface TooltipLineObject {
    text: string;
    color?: string;
    bold?: boolean;
}

type TooltipLine = string | TooltipLineObject;

interface RhythmHitRegion {
    x1: number;
    x2: number;
    color: string;
    block: any;
    interBlockSeconds?: number | null;
}

type RhythmCanvasElement = HTMLCanvasElement & {
    _rhythmCacheCanvas?: HTMLCanvasElement | null;
    _rhythmCacheKey?: string;
    _rhythmCacheW?: number;
    _rhythmCacheH?: number;
    _rhythmCacheDpr?: number;
    _rhythmHitRegions?: RhythmHitRegion[];
    _rhythmSelected?: RhythmHitRegion | null;
    _rhythmHandlersSet?: boolean;
    _rhythmBlocks?: any[];
};

interface HeartbeatState {
    canvas: HTMLCanvasElement;
    ctx: CanvasRenderingContext2D | null;
    width: number;
    height: number;
    dpr: number;
    _dprY?: number;

    // Virtual timeline & camera
    timeline: TimelineSegment[];
    virtualX: number;
    viewOffset: number;
    viewOffsetY: number;
    autoFollow: boolean;
    paused: boolean;
    zoom: number;
    minZoom: number;
    maxZoom: number;
    _pixelGridPitch: number;
    _pixelGridGroup?: number;
    _wheelZoomAccum?: number;
    _zoomSettleTimer?: ReturnType<typeof setTimeout> | null;
    _zoomSettleAnchorX?: number;
    _lodEnabled: boolean;
    _revealEnabled: boolean;

    // View mode ('live' | 'history')
    _viewMode: 'live' | 'history';
    _liveBackup: any;
    _historyMeta: any;
    _suppressLiveVisuals: boolean;

    // Bidirectional infinite historical block lazy-loading state
    _fetchGen: number;
    _histFetchLeft: boolean;
    _histFetchRight: boolean;
    _histMinReached: boolean;
    _histMaxReached: boolean;
    _histTipHeight: number;
    _histFetchCooldownUntil: number;
    _histPanRightPx?: number;
    _preserveCameraOnSnapshot?: boolean;

    // Rendering & animation handles
    rafId: number | null;
    lastFrameTime: number;
    _lastRawFrameDt?: number;
    _lastDrawMs?: number;
    _loadFadeStart: number;
    _smoothedLiveRate?: number;
    _liveHeadFrac?: number | null;
    _playResumeOffset?: number;
    _recenterPending?: boolean;
    _backlogSpreadPx?: number;
    _backlogSpreadStart?: number;

    // Live network vitals
    lastBlockTime: number;
    nextBlockFee: number;
    mempoolMB: number;
    mempoolMinFee: number;
    hashrateEH: number;
    difficulty: number;
    blockHeight: number;
    currentColor: string;
    prevColor: string;
    targetColor: string;
    colorLerp: number;
    _flashColor?: string | null;
    _preFlashColor?: string | null;
    _flashTimer: ReturnType<typeof setTimeout> | null;
    _nodeMempool?: any;

    // Interaction & hover/pin state
    isDragging: boolean;
    dragStartX: number;
    dragStartY?: number;
    dragStartOffset: number;
    dragStartOffsetY?: number;
    _dragVelocity?: number;
    _lastDragTime?: number;
    _lastDragX?: number;
    hoveredBlock: BlockSegment | null;
    _focusedBlock: BlockSegment | null;
    hoveredPendingBlock: PendingBlockSegment | null;
    hoveredBlip: Blip | null;
    _hoverLineageNode?: LineageHitNode | null;
    _pinnedTxid: string | null;
    _pinnedBlip: Blip | null;
    _pinnedLineage?: PinnedLineage | null;
    hoveredFlatline: FlatlineHoverContext | null;
    hoverCanvasX: number;
    _isTouch?: boolean;
    _lastTouchTime?: number;
    _touchLocked?: 'h' | 'v' | 'pinch' | null;
    _touchMaxTravel?: number;
    _touchStartX?: number;
    _touchStartY?: number;
    _touchTapped?: boolean;
    _pinching?: boolean;
    _pinchLastMidY?: number | null;
    _pinchMid?: { x: number; y: number } | null;
    _pinchStartDist?: number;
    _pinchStartZoom?: number;
    _pinchVx?: number;
    _gestureActive?: boolean;
    _gestureStartZoom?: number;
    _gestureAnchorX?: number;
    _gestureAnchorVx?: number;
    _gestureWasPinch?: boolean;
    _momentumId?: number | null;
    _momentumVel?: number;
    _zoomAnimRaf?: number | null;
    _zoomAnimTarget?: number | null;
    _zoomHoldRaf?: number | null;
    _zoomHoldTimer?: ReturnType<typeof setTimeout> | null;
    _zoomSliderDragging?: boolean;
    _listeners?: Array<{ target: EventTarget; evt: string; fn: any; opts?: any }>;
    _ctrlBtns?: any[];
    _ctrlHover?: any;
    _syncControls?: (() => void) | null;
    _fullscreenHandler?: (() => void) | null;
    _modalOrigParent?: ParentNode | null;
    _modalOrigNext?: ChildNode | null;
    resizeObs?: ResizeObserver | null;

    // Spotlight & next-block projection state
    _spotlightBand?: number | null;
    _spotlightBandMask?: number;
    _spotlightXray?: number;
    _spotlightNextBlock?: boolean;
    _spotlightBlockMask?: number;
    _spotlightCursorTxid?: string | null;
    _nextBlockProjection?: NextBlockProjectionIndex | null;
    _nextBlockTransitions?: NextBlockTransitionEntry[] | null;
    _nbTransFrame?: NextBlockTransitionFrame | null;
    _searchHighlight?: any;

    // Mempool feed / v2 WASM sync / reveal state
    ws: any;
    wsConnected: boolean;
    _v2ConnState: string;
    _coverage: { status: string; [key: string]: any };
    _pendingAdds: Map<string, any>;
    _txBatchQueue: Map<string, any>;
    _removedTxids: Set<string>;
    _absorbingSegs?: Set<FlatlineSegment>;
    _lastAbsorbSweepSec?: number;
    _exactConfirmedByHash: Map<string, any>;
    _deferredDetails: Map<string, any>;
    _hiddenPendingBlocks: Map<string, any>;
    _pendingCarryByTxid: Map<string, any> | null;
    _pendingCarry?: any;
    _pendingSnapshot?: any;
    _pendingFocusTxid?: string | null;
    _pendingReveal?: any;
    _deferCarryList?: any;
    _instantCarry?: boolean;
    _carryRaf?: number | null;
    _historyRaf?: number | null;
    _reveal?: any;
    _revealPending?: boolean;
    _lastRevealKey?: string | null;
    _postRevealTrickleUntil?: number;
    _harvestLive?: boolean;
    _blockQueue?: any[];
    _queuedBlockTime?: number;
    _blockMiningOverlay?: any;
    _miningDelayTimeout?: ReturnType<typeof setTimeout> | null;
    _miningTimeout?: ReturnType<typeof setTimeout> | null;
    _intro?: any;
    _introMinZoomStart?: number;
    _introSweepEnd?: number;
    _announcement?: any;
    _suppressAnnounce?: boolean;

    // Connection / visibility / SSE state
    _sse?: any;
    _sseDisconnected: boolean;
    _sseDisconnectedSince: number;
    _sseRetryTimer?: ReturnType<typeof setTimeout> | null;
    _lastSseEventTs?: number;
    _hiddenSince?: number;
    _hiddenTxMap?: Map<string, any> | null;

    // Recent blocks (for vitals & 24h rhythm strip)
    recentBlocks: any[];
}

interface Document {
    webkitFullscreenEnabled?: boolean;
    webkitFullscreenElement?: Element | null;
    webkitExitFullscreen?: () => Promise<void> | void;
}

interface HTMLElement {
    webkitRequestFullscreen?: () => Promise<void> | void;
}

interface Window {
    webkitAudioContext?: typeof AudioContext;

    // Core canvas lifecycle & bridges
    __hbEnsureLoaded?: () => Promise<any>;
    __hbModulePromise?: Promise<any> | null;
    __hbEarlySnapshot?: { promise: Promise<Response>; ts: number; abort?: (() => void) | null } | null;
    initHeartbeat?: (canvasId: string) => boolean;
    destroyHeartbeat?: (expectedCanvas?: HTMLCanvasElement | null) => void;
    pushHeartbeatBlocks?: (blocksJson: string, isReplay?: boolean) => void;
    updateHeartbeatLive?: (dataJson: string) => void;
    getHeartbeatVitals?: () => string;
    getHeartbeatLatestBlock?: () => string;
    getHeartbeatRecentBlocks?: () => string;
    getHeartbeatConnectionState?: () => string;
    getOrganismStatus?: () => string;
    renderRhythmStrip?: (canvasId: string, blocks: any, _skipSliderSync?: boolean) => void;
    setHeartbeatLandmarks?: (landmarksJson: string) => void;
    heartbeatCenter?: () => void;
    heartbeatSearchTx?: (txid: string) => boolean;
    heartbeatPulse?: () => void;
    heartbeatFlash?: () => void;
    heartbeatDownloadCapture?: (vitalsJson: string) => void;
    hbDownloadTextFile?: (filename: string, mime: string, content: string) => void;
    handleControlClick?: (action: string) => void;

    // WASM <-> JS v2 bridge callbacks
    hbV2InstallSnapshot?: (json: string, isResync?: boolean) => void;
    hbV2ApplyEffect?: (json: string) => void;
    hbV2SetConnectionState?: (state: string) => void;
    hbV2SetNextBlockProjection?: (json: string | null) => void;
    hbV2SetSpotlightBand?: (band: number | null) => void;
    hbV2SetSpotlightFilter?: (bandMask: number, xrayMask?: number, blockMaskOrBool?: number | boolean) => void;
    hbV2StepSpotlight?: (dir: number) => any;
    hbV2SetPinnedTx?: (txid: string | null) => void;
    hbV2SetPinnedLineage?: (json: string | null) => void;
    hbV2FocusLineageChain?: () => boolean;
    hbV2PanToLineageSide?: (side: 'left' | 'right') => boolean;
    hbV2FocusTx?: (txid: string) => boolean;
    hbV2FocusBlockHeight?: (height: number) => boolean;
    hbV2FocusPendingSlot?: (hash: string) => boolean;
    hbV2IsPendingSlotOffscreen?: (hash: string) => boolean;
    hbV2EnterHistoryMode?: (json: string) => void;
    hbV2ExitHistoryMode?: (opts?: { preserveCamera?: boolean; histAnchorHeight?: number; histAnchorScreenX?: number }) => boolean | void;
    __hbSelectTx?: (txid: string, meta?: any) => void;
    __hbClearPinnedTx?: () => void;
    __hbHistoryModeChange?: (payload: any) => void;
    __hbResyncCanvasFromMirror?: () => void;
    showTxDetail?: (txid: string, meta?: any) => void;
    showBlockDetail?: (height: number) => void;

    // Internal cross-module & debug/audio hooks
    _hbLandmarks?: Record<string, HeartbeatLandmark>;
    _hbEndReveal?: (restoreLiveCamera?: boolean) => void;
    _hbPlaceCarried?: (leftovers?: any[], targetSeg?: any, ...rest: any[]) => void;
    _hbRecoverTimeline?: (gapSecs?: number) => void;
    _hbDrainBlockQueue?: () => void;
    _hbMaybeFetchMoreBlocks?: (hbState?: HeartbeatState | null, viewLeft?: number, viewRight?: number) => void;
    _hbPrependHistoricalBlocks?: (a?: any, b?: any) => void;
    _hbAppendHistoricalBlocks?: (a?: any, b?: any) => void;
    _hbToggleLod?: () => boolean | undefined;
    _hbToggleReveal?: () => boolean | undefined;
    _hbToggleSound?: () => string | boolean | undefined;
    _hbPlayBlockCue?: (...args: any[]) => void;
    _hbPlayNotableCue?: (...args: any[]) => void;
    _hbSoundPreset?: (...args: any[]) => any;
    _hbSoundTune?: (...args: any[]) => any;
    _hbSoundValues?: (...args: any[]) => any;
    _hbFakeBlock?: (...args: any[]) => any;

    // Notable feed hooks
    _notableFeed?: (tx: any, opts?: { append?: boolean }) => void;
    _notableFilter?: string;
    _filterNotable?: (filter: string) => void;
    _seenNotableTxids: Set<string>;
}
