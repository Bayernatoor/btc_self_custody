//! Shared next-block projection wire contract and deterministic O(1) client/server
//! transaction classifier.
//!
//! Compiles identically into both `ssr` and `wasm32-unknown-unknown` (`hydrate`)
//! with zero server-only dependencies so server parity checks, `HeartbeatMirror`,
//! and JS `heartbeat-projection.js` evaluate the exact same integer predicate.

use std::cmp::Ordering;
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Maximum sequential projected blocks computed and broadcast (`Block +1..=+4`).
pub const MAX_PROJECTED_BLOCKS: usize = 4;

/// 4-bit spotlight bitmask covering all projected blocks (`bit 0 = +1 .. bit 3 = +4`).
pub const BLOCK_SPOTLIGHT_ALL_MASK: u8 = 0b1111;

/// Compact summary and exact lower cutoff of an upcoming projected block
/// beyond Block 1 (`block_offset` in `2..=4`: Block +2, +3, +4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectedBlockSummary {
    /// 1-based projected block number (`2`, `3`, or `4`).
    pub block_offset: u8,
    /// True when the mempool continues past this block; false when this block
    /// drains the entire remaining enriched mempool.
    pub is_full_block: bool,
    /// Exact client-comparable lower cutoff ratio (`cutoff_fee / cutoff_vsize`).
    /// Always satisfies `cutoff_vsize >= 1`. Zero (`0 / 1`) when `!is_full_block`.
    pub cutoff_fee: u64,
    pub cutoff_vsize: u32,
    /// True when unboosted transactions at this block's exact cutoff overflow
    /// into the following block.
    pub cutoff_contested: bool,
    pub tied_at_cutoff_count: u32,
    pub tied_slots_remaining_vb: u32,
    pub tx_count: u32,
    pub vbytes: u32,
    pub weight: u32,
    pub total_fees: u64,
    /// vSize-weighted median effective fee rate inside this block (`sat/vB * 100`).
    pub median_fee_rate_x100: u32,
    /// Count of CPFP/1P1C rescues pulled into this block despite solo rate <= cutoff.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub cpfp_rescued_count: u32,
    /// Exact 16-hex-char suffix keys for CPFP/1P1C parents pulled into this
    /// block despite solo fee rate `<= cutoff` (`via_cpfp == true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub included_exceptions: Vec<String>,
    /// Exact 16-hex-char suffix keys for non-CPFP transactions included in this
    /// block despite solo fee rate `<= cutoff` (sub-vbyte rounding or tail fill).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub included_tail_exceptions: Vec<String>,
    /// Exact 16-hex-char suffix keys for transactions NOT packed into this
    /// block despite falling through prior blocks with solo fee rate `>= cutoff`
    /// (parent-blocked into a later block or tail-skipped).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_exceptions: Vec<String>,
}

impl ProjectedBlockSummary {
    /// Cutoff fee rate in sat/vB (`0.0` when this block drains the rest of the mempool).
    pub fn cutoff_sat_per_vb(&self) -> f64 {
        if !self.is_full_block || self.cutoff_vsize == 0 {
            0.0
        } else {
            self.cutoff_fee as f64 / f64::from(self.cutoff_vsize)
        }
    }

    /// Median fee rate of this projected block in sat/vB.
    pub fn median_sat_per_vb(&self) -> f64 {
        f64::from(self.median_fee_rate_x100) / 100.0
    }

    /// True if `self` and `other` have identical exact cutoff fee ratios.
    pub fn same_cutoff_ratio(&self, other: &Self) -> bool {
        if !self.is_full_block && !other.is_full_block {
            return true;
        }
        if self.is_full_block != other.is_full_block {
            return false;
        }
        let a_v = u128::from(self.cutoff_vsize.max(1));
        let b_v = u128::from(other.cutoff_vsize.max(1));
        u128::from(self.cutoff_fee) * b_v == u128::from(other.cutoff_fee) * a_v
    }

    /// True if this block's summary shifted materially from `prev`.
    pub fn is_materially_different(&self, prev: &Self) -> bool {
        if self.block_offset != prev.block_offset
            || self.is_full_block != prev.is_full_block
            || self.cutoff_contested != prev.cutoff_contested
        {
            return true;
        }
        if !self.same_cutoff_ratio(prev) {
            let cur = self.cutoff_sat_per_vb();
            let old = prev.cutoff_sat_per_vb();
            let diff = (cur - old).abs();
            if diff >= 0.01 || diff >= old * 0.02 {
                return true;
            }
        }
        let tx_diff = self.tx_count.abs_diff(prev.tx_count);
        if tx_diff >= (prev.tx_count / 25).max(10) {
            return true;
        }
        let vb_diff = self.vbytes.abs_diff(prev.vbytes);
        if vb_diff >= (prev.vbytes / 25).max(5_000) {
            return true;
        }
        let med_diff = self
            .median_fee_rate_x100
            .abs_diff(prev.median_fee_rate_x100);
        if med_diff >= (prev.median_fee_rate_x100 / 25).max(10) {
            return true;
        }
        let exc_shifted = |a: &[String], b: &[String]| -> bool {
            let small = a.len() <= 64 && b.len() <= 64;
            if small {
                a != b
            } else {
                a.len().abs_diff(b.len()) >= (b.len() / 20).max(5)
            }
        };
        exc_shifted(&self.included_exceptions, &prev.included_exceptions)
            || exc_shifted(
                &self.included_tail_exceptions,
                &prev.included_tail_exceptions,
            )
            || exc_shifted(&self.excluded_exceptions, &prev.excluded_exceptions)
    }
}

/// Compact 16-char (64-bit) suffix key used for `included_exceptions` and
/// `excluded_exceptions` wire entries. Cuts exception wire size by ~72% while
/// preserving 64 bits of SHA-256d collision resistance (birthday collision
/// probability ~2.7e-10 at 100k mempool txs) and keeping short test IDs intact.
#[inline]
pub fn exception_key(txid: &str) -> &str {
    if txid.len() > 16 {
        let start = txid.len() - 16;
        if txid.is_char_boundary(start) {
            return &txid[start..];
        }
    }
    txid
}

/// Compact, zero-churn next-block projection broadcast on
/// `DeltaKind::NextBlockUpdated` and embedded in `HeartbeatSnapshot`.
///
/// Typical serialized size is 400 B - 2 KB because standalone mempool
/// transactions are classified client-side from `(cutoff_fee, cutoff_vsize)`
/// and only package/rounding discrepancies travel in `included_exceptions` and
/// `excluded_exceptions`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextBlockProjection {
    /// Monotonic server generation counter (for cheap JS/LOD change checks).
    pub generation: u64,
    /// Unix timestamp (seconds) when the server computed this projection.
    pub computed_at: u64,
    /// True once the initial `getrawmempool true` seed populated `depends` edges.
    pub package_aware: bool,
    /// True when the mempool exceeds one block (`3,992,000 WU`); false when all
    /// enriched unconfirmed transactions fit inside Block 1.
    pub is_full_block: bool,
    /// Exact client-comparable cutoff ratio (`cutoff_fee / cutoff_vsize` in sat/vB).
    /// Always satisfies `cutoff_vsize >= 1`. Zero (`0 / 1`) when `!is_full_block`.
    pub cutoff_fee: u64,
    pub cutoff_vsize: u32,
    /// True when transactions sitting at the exact `(cutoff_fee, cutoff_vsize)`
    /// fee rate overflow the remaining weight inside Block 1 (for example,
    /// thousands of `1.0 sat/vB` transactions competing for the last 400 kvB).
    pub cutoff_contested: bool,
    /// Total enriched standalone transactions competing at the exact cutoff rate
    /// when `cutoff_contested` is true (`0` otherwise).
    pub tied_at_cutoff_count: u32,
    /// Virtual bytes available inside Block 1 for the contested cutoff tier.
    pub tied_slots_remaining_vb: u32,
    /// Aggregate metrics of the projected next block template.
    pub projected_tx_count: u32,
    pub projected_vbytes: u32,
    pub projected_weight: u32,
    pub projected_total_fees: u64,
    /// Median transaction fee rate inside projected Block 1, scaled by 100
    /// (for example `245` represents `2.45 sat/vB`).
    pub median_fee_rate_x100: u32,
    /// Count of CPFP / BIP-331 1P1C parents pulled into Block 1 despite solo
    /// fee rate `<= cutoff`.
    pub cpfp_rescued_count: u32,
    /// Count of children held out of Block 1 despite solo fee rate `> cutoff`
    /// because an unconfirmed ancestor drags their effective rate below cutoff.
    pub parent_blocked_count: u32,
    /// Exact 16-hex-char suffix keys for CPFP/1P1C parents pulled into Block 1
    /// despite solo fee rate `<= cutoff` (`via_cpfp == true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub included_exceptions: Vec<String>,
    /// Exact 16-hex-char suffix keys for non-CPFP transactions included despite
    /// solo fee rate `<= cutoff` (sub-vbyte weight rounding wins or dust-tail
    /// fills; `via_cpfp == false`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub included_tail_exceptions: Vec<String>,
    /// Exact 16-hex-char suffix keys for children held out of Block 1 despite
    /// solo fee rate `> cutoff` because an unconfirmed parent drags their
    /// effective package rate below cutoff (`blocked_by_parent == true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_exceptions: Vec<String>,
    /// Exact 16-hex-char suffix keys for non-parent-blocked transactions held
    /// out despite solo fee rate `> cutoff` (tail-skipped giants or sub-vbyte
    /// weight rounding losses; `blocked_by_parent == false`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_tail_exceptions: Vec<String>,
    /// Safety flag set only if an extreme burst exceeded the per-list exception cap.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exceptions_truncated: bool,
    /// Rolling match accuracy (basis points `0..=10000`, e.g. `9740` = `97.4%`)
    /// across recently mined blocks observed since startup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_match_bps: Option<u16>,
    /// Number of recently mined blocks included in `recent_match_bps` (max 12).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub recent_match_blocks: u8,
    /// Projected upcoming blocks beyond Block 1 (`block_offset` 2, 3, 4),
    /// omitted when the entire enriched mempool fits inside Block 1.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upcoming_blocks: Vec<ProjectedBlockSummary>,
}

impl NextBlockProjection {
    /// Construct an empty non-full projection (for example on an empty mempool).
    pub fn empty(
        generation: u64,
        computed_at: u64,
        package_aware: bool,
    ) -> Self {
        Self {
            generation,
            computed_at,
            package_aware,
            is_full_block: false,
            cutoff_fee: 0,
            cutoff_vsize: 1,
            cutoff_contested: false,
            tied_at_cutoff_count: 0,
            tied_slots_remaining_vb: 0,
            projected_tx_count: 0,
            projected_vbytes: 0,
            projected_weight: 0,
            projected_total_fees: 0,
            median_fee_rate_x100: 0,
            cpfp_rescued_count: 0,
            parent_blocked_count: 0,
            included_exceptions: Vec::new(),
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
            excluded_tail_exceptions: Vec::new(),
            exceptions_truncated: false,
            recent_match_bps: None,
            recent_match_blocks: 0,
            upcoming_blocks: Vec::new(),
        }
    }

    /// Cutoff fee rate in sat/vB (`0.0` when the entire mempool fits in Block 1).
    pub fn cutoff_sat_per_vb(&self) -> f64 {
        if !self.is_full_block || self.cutoff_vsize == 0 {
            0.0
        } else {
            self.cutoff_fee as f64 / f64::from(self.cutoff_vsize)
        }
    }

    /// Median fee rate of projected Block 1 in sat/vB.
    pub fn median_sat_per_vb(&self) -> f64 {
        f64::from(self.median_fee_rate_x100) / 100.0
    }

    /// Rolling match accuracy in percent (`0.0..=100.0`), when >= 1 block has
    /// been scored against a pre-block projection.
    pub fn recent_match_pct(&self) -> Option<f64> {
        self.recent_match_bps.map(|bps| f64::from(bps) / 100.0)
    }

    /// True if `self` and `other` have identical exact cutoff fee ratios.
    pub fn same_cutoff_ratio(&self, other: &Self) -> bool {
        if !self.is_full_block && !other.is_full_block {
            return true;
        }
        if self.is_full_block != other.is_full_block {
            return false;
        }
        let a_v = u128::from(self.cutoff_vsize.max(1));
        let b_v = u128::from(other.cutoff_vsize.max(1));
        u128::from(self.cutoff_fee) * b_v == u128::from(other.cutoff_fee) * a_v
    }

    /// True if the cutoff fee rate shifted by at least 2% OR at least 0.01 sat/vB.
    /// Used when large exception lists (> 64 entries) are active so 0.0001 sat/vB
    /// fractional wiggles do not spam large SSE deltas every 5 seconds.
    fn cutoff_shifted_materially(&self, prev: &Self) -> bool {
        if self.same_cutoff_ratio(prev) {
            return false;
        }
        let cur = self.cutoff_sat_per_vb();
        let old = prev.cutoff_sat_per_vb();
        let diff = (cur - old).abs();
        diff >= 0.01 || diff >= old * 0.02
    }

    /// True if any causal or tail exception list differs from `prev`.
    pub fn exceptions_differ(&self, prev: &Self) -> bool {
        self.included_exceptions != prev.included_exceptions
            || self.included_tail_exceptions != prev.included_tail_exceptions
            || self.excluded_exceptions != prev.excluded_exceptions
            || self.excluded_tail_exceptions != prev.excluded_tail_exceptions
    }

    /// Decide whether a newly computed projection differs materially from the
    /// previously broadcast one (suppressing noisy 1-tx SSE delta chatter while
    /// pushing immediately on any cutoff, tie, or >= 2% size shift).
    pub fn is_materially_different(&self, prev: &Self) -> bool {
        if self.package_aware != prev.package_aware
            || self.is_full_block != prev.is_full_block
            || self.cutoff_contested != prev.cutoff_contested
            || self.exceptions_truncated != prev.exceptions_truncated
            || self.recent_match_bps != prev.recent_match_bps
            || self.recent_match_blocks != prev.recent_match_blocks
        {
            return true;
        }
        let total_exc = self
            .included_exceptions
            .len()
            .saturating_add(self.included_tail_exceptions.len())
            .saturating_add(self.excluded_exceptions.len())
            .saturating_add(self.excluded_tail_exceptions.len());
        let prev_total_exc = prev
            .included_exceptions
            .len()
            .saturating_add(prev.included_tail_exceptions.len())
            .saturating_add(prev.excluded_exceptions.len())
            .saturating_add(prev.excluded_tail_exceptions.len());
        let small_exceptions = self.included_exceptions.len() <= 64
            && prev.included_exceptions.len() <= 64
            && self.included_tail_exceptions.len() <= 64
            && prev.included_tail_exceptions.len() <= 64
            && self.excluded_exceptions.len() <= 64
            && prev.excluded_exceptions.len() <= 64
            && self.excluded_tail_exceptions.len() <= 64
            && prev.excluded_tail_exceptions.len() <= 64;
        if small_exceptions {
            if !self.same_cutoff_ratio(prev)
                || self.cpfp_rescued_count != prev.cpfp_rescued_count
                || self.parent_blocked_count != prev.parent_blocked_count
                || self.exceptions_differ(prev)
            {
                return true;
            }
        } else {
            if self.cutoff_shifted_materially(prev) {
                return true;
            }
            let very_large = total_exc > 1_000 || prev_total_exc > 1_000;
            let div = if very_large { 20 } else { 50 }; // 5% vs 2%
            let coalesce_secs = if very_large { 20 } else { 15 };
            let list_shifted = |a: &[String], b: &[String]| -> bool {
                let diff = a.len().abs_diff(b.len());
                let thresh = (b.len() / div).max(5);
                diff >= thresh
            };
            if list_shifted(
                &self.included_exceptions,
                &prev.included_exceptions,
            ) || list_shifted(
                &self.included_tail_exceptions,
                &prev.included_tail_exceptions,
            ) || list_shifted(
                &self.excluded_exceptions,
                &prev.excluded_exceptions,
            ) || list_shifted(
                &self.excluded_tail_exceptions,
                &prev.excluded_tail_exceptions,
            ) {
                return true;
            }
            if self.computed_at
                >= prev.computed_at.saturating_add(coalesce_secs)
                && (self.exceptions_differ(prev)
                    || !self.same_cutoff_ratio(prev))
            {
                return true;
            }
        }
        if self.cutoff_contested {
            if u64::from(
                self.tied_at_cutoff_count
                    .abs_diff(prev.tied_at_cutoff_count),
            ) * 50
                >= u64::from(prev.tied_at_cutoff_count).max(50)
            {
                return true;
            }
            let tied_vb_diff = self
                .tied_slots_remaining_vb
                .abs_diff(prev.tied_slots_remaining_vb);
            let tied_vb_thresh = (prev.tied_slots_remaining_vb / 50).max(2_000);
            if tied_vb_diff >= tied_vb_thresh {
                return true;
            }
        }
        let median_diff = self
            .median_fee_rate_x100
            .abs_diff(prev.median_fee_rate_x100);
        let median_thresh = (prev.median_fee_rate_x100 / 50).max(10);
        if median_diff >= median_thresh {
            return true;
        }
        let tx_diff = self.projected_tx_count.abs_diff(prev.projected_tx_count);
        let tx_thresh = (prev.projected_tx_count / 50).max(5);
        if tx_diff >= tx_thresh {
            return true;
        }
        let vb_diff = self.projected_vbytes.abs_diff(prev.projected_vbytes);
        let vb_thresh = (prev.projected_vbytes / 50).max(2_000);
        if vb_diff >= vb_thresh {
            return true;
        }
        let fee_diff = self
            .projected_total_fees
            .abs_diff(prev.projected_total_fees);
        let fee_thresh = (prev.projected_total_fees / 50).max(1_000);
        if fee_diff >= fee_thresh {
            return true;
        }
        if self.upcoming_blocks.len() != prev.upcoming_blocks.len() {
            return true;
        }
        self.upcoming_blocks
            .iter()
            .zip(prev.upcoming_blocks.iter())
            .any(|(cur, old)| cur.is_materially_different(old))
    }
}

/// Projected Block 1 inclusion state for a single unconfirmed transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NextBlockStatus {
    /// Included in projected Block 1 (`via_cpfp == true` when pulled in via
    /// `included_exceptions` despite solo rate `<= cutoff`).
    LikelyIn { via_cpfp: bool },
    /// Standalone fee rate equals an overflowing cutoff tier (honest tie-at-floor).
    ContestedAtFloor,
    /// Outside projected Block 1 (`blocked_by_parent == true` when held out via
    /// `excluded_exceptions` despite solo rate `> cutoff`).
    LaterBlock { blocked_by_parent: bool },
    /// Fee or vsize is not yet enriched on the client.
    Pending,
}

impl NextBlockStatus {
    /// True when the transaction should be highlighted under the `Next Block`
    /// spotlight filter (both solid `LikelyIn` and honest `ContestedAtFloor`).
    pub const fn matches_spotlight(self) -> bool {
        matches!(self, Self::LikelyIn { .. } | Self::ContestedAtFloor)
    }
}

/// Multi-block projected confirmation placement across Blocks `+1..=+4`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlockProjectionTier {
    /// Solidly packed into projected Block `block` (`1..=4`).
    /// `via_cpfp` is true when pulled into this block by a higher-fee child
    /// despite solo fee rate `<= cutoff`.
    InBlock { block: u8, via_cpfp: bool },
    /// Tied at an overflowing exact fee-rate floor starting at `block` (`1..=4`)
    /// and spilling through `through_block` (`block..=4`).
    ContestedFloor { block: u8, through_block: u8 },
    /// Outside projected Blocks `+1..=+4` (or outside the deepest projected block).
    /// `blocked_by_parent` is true when solo rate beats Block 1's cutoff yet
    /// an unconfirmed ancestor drags the transaction past Block 4.
    Later { blocked_by_parent: bool },
    /// Fee or vsize is not yet enriched on the client.
    Pending,
}

impl BlockProjectionTier {
    /// 4-bit mask (`bit 0 = +1 .. bit 3 = +4`) of projected blocks this
    /// transaction belongs to (solidly or as a contested-floor contender).
    /// Returns `0` for `Later` and `Pending`.
    #[inline]
    pub const fn block_mask(self) -> u8 {
        match self {
            Self::InBlock { block, .. } => {
                if block >= 1 && block <= 4 {
                    1u8 << (block - 1)
                } else {
                    0
                }
            }
            Self::ContestedFloor {
                block,
                through_block,
            } => {
                let mut mask = 0u8;
                let mut b = block;
                while b <= through_block && b <= 4 {
                    if b >= 1 {
                        mask |= 1u8 << (b - 1);
                    }
                    b += 1;
                }
                mask
            }
            Self::Later { .. } | Self::Pending => 0,
        }
    }

    /// True when this transaction matches any active bit in `block_mask` (`0..=15`).
    #[inline]
    pub const fn matches_block_mask(self, block_mask: u8) -> bool {
        (self.block_mask() & (block_mask & BLOCK_SPOTLIGHT_ALL_MASK)) != 0
    }
}

/// Given a transaction tied at `start_block`'s (`1..=4`) contested floor
/// `(cf, cv)`, compute the highest projected block (`start_block..=4`) reached
/// by overflow from that exact fee-rate floor.
pub fn contested_through_block(
    proj: &NextBlockProjection,
    start_block: u8,
    cf: u64,
    cv: u32,
) -> u8 {
    let mut through = start_block;
    for b in &proj.upcoming_blocks {
        if b.block_offset <= through {
            continue;
        }
        if b.block_offset == through.saturating_add(1) {
            through = b.block_offset;
            let same_floor = b.is_full_block
                && b.cutoff_contested
                && compare_fee_rate(cf, cv, b.cutoff_fee, b.cutoff_vsize)
                    == Ordering::Equal;
            if !same_floor {
                break;
            }
        } else {
            break;
        }
    }
    through.min(MAX_PROJECTED_BLOCKS as u8)
}

/// Compare `(fee, vsize)` against `(cutoff_fee, cutoff_vsize)` using exact
/// `u128` cross-multiplication (zero floating-point drift).
#[inline]
pub fn compare_fee_rate(
    fee: u64,
    vsize: u32,
    cutoff_fee: u64,
    cutoff_vsize: u32,
) -> Ordering {
    let lhs = u128::from(fee) * u128::from(cutoff_vsize.max(1));
    let rhs = u128::from(cutoff_fee) * u128::from(vsize);
    lhs.cmp(&rhs)
}

/// Pure client/server O(1) classifier given pre-indexed causal exception sets.
///
/// Mirrors JS `classifyBlipNextBlock` in `assets/js/heartbeat-projection.js` 1:1.
#[allow(clippy::too_many_arguments)]
pub fn classify_tx_with_sets(
    proj: &NextBlockProjection,
    included_cpfp: &HashSet<String>,
    included_tail: &HashSet<String>,
    excluded_parent: &HashSet<String>,
    excluded_tail: &HashSet<String>,
    txid: &str,
    fee: Option<u64>,
    vsize: Option<u32>,
) -> NextBlockStatus {
    let (Some(fee), Some(vsize)) = (fee, vsize) else {
        return NextBlockStatus::Pending;
    };
    if vsize == 0 {
        return NextBlockStatus::Pending;
    }
    let key = exception_key(txid);
    if included_cpfp.contains(key) {
        return NextBlockStatus::LikelyIn { via_cpfp: true };
    }
    if included_tail.contains(key) {
        return NextBlockStatus::LikelyIn { via_cpfp: false };
    }
    if excluded_parent.contains(key) {
        return NextBlockStatus::LaterBlock {
            blocked_by_parent: true,
        };
    }
    if excluded_tail.contains(key) {
        return NextBlockStatus::LaterBlock {
            blocked_by_parent: false,
        };
    }
    if !proj.is_full_block {
        return NextBlockStatus::LikelyIn { via_cpfp: false };
    }
    match compare_fee_rate(fee, vsize, proj.cutoff_fee, proj.cutoff_vsize) {
        Ordering::Greater => NextBlockStatus::LikelyIn { via_cpfp: false },
        Ordering::Equal => {
            if proj.cutoff_contested {
                NextBlockStatus::ContestedAtFloor
            } else {
                NextBlockStatus::LikelyIn { via_cpfp: false }
            }
        }
        Ordering::Less => NextBlockStatus::LaterBlock {
            blocked_by_parent: false,
        },
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UpcomingBlockSets {
    included_cpfp: HashSet<String>,
    included_tail: HashSet<String>,
    excluded: HashSet<String>,
}

/// Indexed wrapper around [`NextBlockProjection`] held by `HeartbeatMirror` so
/// per-tx lookups stay O(1) across 50k+ transactions for Blocks `+1..=+4`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextBlockIndex {
    projection: NextBlockProjection,
    included_cpfp: HashSet<String>,
    included_tail: HashSet<String>,
    excluded_parent: HashSet<String>,
    excluded_tail: HashSet<String>,
    upcoming_sets: Vec<UpcomingBlockSets>,
}

impl NextBlockIndex {
    pub fn new(projection: NextBlockProjection) -> Self {
        let to_set = |ids: &[String]| -> HashSet<String> {
            ids.iter().map(|id| exception_key(id).to_string()).collect()
        };
        let included_cpfp = to_set(&projection.included_exceptions);
        let included_tail = to_set(&projection.included_tail_exceptions);
        let excluded_parent = to_set(&projection.excluded_exceptions);
        let excluded_tail = to_set(&projection.excluded_tail_exceptions);
        let upcoming_sets = projection
            .upcoming_blocks
            .iter()
            .map(|b| UpcomingBlockSets {
                included_cpfp: to_set(&b.included_exceptions),
                included_tail: to_set(&b.included_tail_exceptions),
                excluded: to_set(&b.excluded_exceptions),
            })
            .collect();
        Self {
            projection,
            included_cpfp,
            included_tail,
            excluded_parent,
            excluded_tail,
            upcoming_sets,
        }
    }

    pub fn projection(&self) -> &NextBlockProjection {
        &self.projection
    }

    /// Classify a transaction strictly for Block 1 (`NextBlockStatus`).
    pub fn classify(
        &self,
        txid: &str,
        fee: Option<u64>,
        vsize: Option<u32>,
    ) -> NextBlockStatus {
        classify_tx_with_sets(
            &self.projection,
            &self.included_cpfp,
            &self.included_tail,
            &self.excluded_parent,
            &self.excluded_tail,
            txid,
            fee,
            vsize,
        )
    }

    /// Classify a transaction across all projected blocks (`+1..=+4`, `Later`,
    /// or `Pending`) in O(1), mirroring JS `classifyBlipBlock` 1:1.
    pub fn classify_block(
        &self,
        txid: &str,
        fee: Option<u64>,
        vsize: Option<u32>,
    ) -> BlockProjectionTier {
        let b1 = self.classify(txid, fee, vsize);
        let blocked_by_parent = match b1 {
            NextBlockStatus::Pending => return BlockProjectionTier::Pending,
            NextBlockStatus::LikelyIn { via_cpfp } => {
                return BlockProjectionTier::InBlock { block: 1, via_cpfp };
            }
            NextBlockStatus::ContestedAtFloor => {
                let through = contested_through_block(
                    &self.projection,
                    1,
                    self.projection.cutoff_fee,
                    self.projection.cutoff_vsize,
                );
                return BlockProjectionTier::ContestedFloor {
                    block: 1,
                    through_block: through,
                };
            }
            NextBlockStatus::LaterBlock { blocked_by_parent } => {
                blocked_by_parent
            }
        };

        let (Some(fee), Some(vsize)) = (fee, vsize) else {
            return BlockProjectionTier::Pending;
        };
        if vsize == 0 {
            return BlockProjectionTier::Pending;
        }
        let key = exception_key(txid);

        for (summary, sets) in self
            .projection
            .upcoming_blocks
            .iter()
            .zip(self.upcoming_sets.iter())
        {
            if sets.included_cpfp.contains(key) {
                return BlockProjectionTier::InBlock {
                    block: summary.block_offset,
                    via_cpfp: true,
                };
            }
            if sets.included_tail.contains(key) {
                return BlockProjectionTier::InBlock {
                    block: summary.block_offset,
                    via_cpfp: false,
                };
            }
            if sets.excluded.contains(key) {
                continue;
            }
            if !summary.is_full_block {
                return BlockProjectionTier::InBlock {
                    block: summary.block_offset,
                    via_cpfp: false,
                };
            }
            match compare_fee_rate(
                fee,
                vsize,
                summary.cutoff_fee,
                summary.cutoff_vsize,
            ) {
                Ordering::Greater => {
                    return BlockProjectionTier::InBlock {
                        block: summary.block_offset,
                        via_cpfp: false,
                    };
                }
                Ordering::Equal => {
                    if summary.cutoff_contested {
                        let through = contested_through_block(
                            &self.projection,
                            summary.block_offset,
                            summary.cutoff_fee,
                            summary.cutoff_vsize,
                        );
                        return BlockProjectionTier::ContestedFloor {
                            block: summary.block_offset,
                            through_block: through,
                        };
                    }
                    return BlockProjectionTier::InBlock {
                        block: summary.block_offset,
                        via_cpfp: false,
                    };
                }
                Ordering::Less => {}
            }
        }

        BlockProjectionTier::Later { blocked_by_parent }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_full_projection(contested: bool) -> NextBlockProjection {
        NextBlockProjection {
            generation: 1,
            computed_at: 1_700_000_000,
            package_aware: true,
            is_full_block: true,
            cutoff_fee: 500,
            cutoff_vsize: 200, // exact 2.5 sat/vB
            cutoff_contested: contested,
            tied_at_cutoff_count: if contested { 1_200 } else { 0 },
            tied_slots_remaining_vb: if contested { 310_000 } else { 0 },
            projected_tx_count: 2_800,
            projected_vbytes: 998_000,
            projected_weight: 3_992_000,
            projected_total_fees: 4_100_000,
            median_fee_rate_x100: 410,
            cpfp_rescued_count: 1,
            parent_blocked_count: 1,
            included_exceptions: vec!["cpfp_parent".to_string()],
            included_tail_exceptions: vec!["dust_tail_win".to_string()],
            excluded_exceptions: vec!["blocked_child".to_string()],
            excluded_tail_exceptions: vec!["giant_tail_skip".to_string()],
            exceptions_truncated: false,
            recent_match_bps: Some(9740),
            recent_match_blocks: 8,
            upcoming_blocks: Vec::new(),
        }
    }

    #[test]
    fn classify_handles_pending_exceptions_non_full_and_exact_ties() {
        let idx = NextBlockIndex::new(sample_full_projection(true));
        assert_eq!(
            idx.classify("a", None, Some(140)),
            NextBlockStatus::Pending
        );
        assert_eq!(
            idx.classify("a", Some(100), Some(0)),
            NextBlockStatus::Pending
        );
        assert_eq!(
            idx.classify("cpfp_parent", Some(0), Some(150)),
            NextBlockStatus::LikelyIn { via_cpfp: true }
        );
        assert_eq!(
            idx.classify("dust_tail_win", Some(100), Some(150)),
            NextBlockStatus::LikelyIn { via_cpfp: false }
        );
        assert_eq!(
            idx.classify("blocked_child", Some(10_000), Some(150)),
            NextBlockStatus::LaterBlock {
                blocked_by_parent: true
            }
        );
        assert_eq!(
            idx.classify("giant_tail_skip", Some(10_000), Some(150)),
            NextBlockStatus::LaterBlock {
                blocked_by_parent: false
            }
        );
        // Strictly above 2.5 sat/vB -> LikelyIn
        assert_eq!(
            idx.classify("above", Some(251), Some(100)),
            NextBlockStatus::LikelyIn { via_cpfp: false }
        );
        // Exact 2.5 sat/vB on contested floor -> ContestedAtFloor
        assert_eq!(
            idx.classify("tie", Some(250), Some(100)),
            NextBlockStatus::ContestedAtFloor
        );
        // Strictly below 2.5 sat/vB -> LaterBlock
        assert_eq!(
            idx.classify("below", Some(249), Some(100)),
            NextBlockStatus::LaterBlock {
                blocked_by_parent: false
            }
        );

        // Non-contested exact cutoff counts as LikelyIn
        let uncontested = NextBlockIndex::new(sample_full_projection(false));
        assert_eq!(
            uncontested.classify("tie", Some(250), Some(100)),
            NextBlockStatus::LikelyIn { via_cpfp: false }
        );

        // Sub-block mempool marks every enriched tx LikelyIn
        let mut non_full = sample_full_projection(false);
        non_full.is_full_block = false;
        non_full.included_exceptions.clear();
        non_full.included_tail_exceptions.clear();
        non_full.excluded_exceptions.clear();
        non_full.excluded_tail_exceptions.clear();
        let nf_idx = NextBlockIndex::new(non_full);
        assert_eq!(
            nf_idx.classify("tiny", Some(0), Some(200)),
            NextBlockStatus::LikelyIn { via_cpfp: false }
        );
    }

    #[test]
    fn materiality_skips_tiny_noise_and_flags_real_changes() {
        let base = sample_full_projection(false);
        let mut noisy = base.clone();
        noisy.generation = 2;
        noisy.computed_at += 3;
        noisy.projected_tx_count += 3;
        noisy.projected_vbytes += 600;
        noisy.projected_total_fees += 500;
        assert!(!noisy.is_materially_different(&base));

        // Equivalent reduced cutoff ratio (250/100 == 500/200) is NOT a change
        let mut same_ratio = noisy.clone();
        same_ratio.cutoff_fee = 250;
        same_ratio.cutoff_vsize = 100;
        assert!(!same_ratio.is_materially_different(&base));

        // Real cutoff change triggers broadcast immediately
        let mut shifted_cutoff = base.clone();
        shifted_cutoff.cutoff_fee = 501;
        assert!(shifted_cutoff.is_materially_different(&base));

        // Exception change triggers broadcast immediately on small lists (causal or tail)
        let mut shifted_exc = base.clone();
        shifted_exc.included_exceptions.push("parent_2".to_string());
        assert!(shifted_exc.exceptions_differ(&base));
        assert!(shifted_exc.is_materially_different(&base));

        let mut shifted_tail = base.clone();
        shifted_tail
            .excluded_tail_exceptions
            .push("giant_2".to_string());
        assert!(shifted_tail.exceptions_differ(&base));
        assert!(shifted_tail.is_materially_different(&base));

        // Median fee rate shift (>= 2% / 0.10 sat/vB) triggers broadcast
        let mut shifted_median = base.clone();
        shifted_median.median_fee_rate_x100 += 15;
        assert!(shifted_median.is_materially_different(&base));

        // Contested floor remaining vB shift (>= 2% / 2,000 vB) triggers broadcast
        let contested_base = sample_full_projection(true);
        let mut shifted_tied_vb = contested_base.clone();
        shifted_tied_vb.tied_slots_remaining_vb -= 10_000;
        assert!(shifted_tied_vb.is_materially_different(&contested_base));

        // Large exception lists (> 64) coalesce 1-tx churn and tiny fractional
        // cutoff wiggles (< 2% and < 0.01 sat/vB) for 15s (20s when > 1,000),
        // while still pushing immediately on a real cutoff shift.
        let mut big = base.clone();
        big.cutoff_fee = 552;
        big.cutoff_vsize = 2_520; // 0.21905 sat/vB
        big.excluded_exceptions =
            (0..200u32).map(|i| format!("{i:016x}")).collect();
        let mut big_plus_1 = big.clone();
        big_plus_1.computed_at += 5;
        big_plus_1.cutoff_fee = 553; // 0.21944 sat/vB (+0.0004 sat/vB wiggle)
        big_plus_1.excluded_exceptions.push(format!("{:016x}", 201));
        assert!(!big_plus_1.is_materially_different(&big));
        big_plus_1.computed_at = big.computed_at + 15;
        assert!(big_plus_1.is_materially_different(&big));
        let mut big_real_shift = big.clone();
        big_real_shift.computed_at += 5;
        big_real_shift.cutoff_fee = 590; // 0.234 sat/vB (> 2% and > 0.01)
        assert!(big_real_shift.is_materially_different(&big));

        // 16-hex-char suffix key matches full 64-hex txids transparently.
        let full_id = format!("{:064x}", 0xdead_beef_cafe_1234u64);
        assert_eq!(exception_key(&full_id), "deadbeefcafe1234");
        let mut keyed = sample_full_projection(false);
        keyed.included_exceptions = vec![exception_key(&full_id).to_string()];
        let kidx = NextBlockIndex::new(keyed);
        assert_eq!(
            kidx.classify(&full_id, Some(100), Some(200)),
            NextBlockStatus::LikelyIn { via_cpfp: true }
        );
    }

    #[test]
    fn classify_block_handles_multi_block_waterfall_cpfp_and_contested_spans() {
        let mut proj = sample_full_projection(false);
        // Block 1 cutoff: 2.5 sat/vB (uncontested)
        // Block 2 cutoff: 1.5 sat/vB (contested, spilling into Block 3)
        // Block 3 cutoff: 1.0 sat/vB (uncontested)
        // Block 4 drains remaining mempool (is_full_block = false)
        proj.upcoming_blocks = vec![
            ProjectedBlockSummary {
                block_offset: 2,
                is_full_block: true,
                cutoff_fee: 150,
                cutoff_vsize: 100, // 1.5 sat/vB
                cutoff_contested: true,
                tied_at_cutoff_count: 500,
                tied_slots_remaining_vb: 200_000,
                tx_count: 2_600,
                vbytes: 998_000,
                weight: 3_992_000,
                total_fees: 2_000_000,
                median_fee_rate_x100: 190,
                cpfp_rescued_count: 1,
                included_exceptions: vec!["cpfp_into_b2".to_string()],
                included_tail_exceptions: Vec::new(),
                excluded_exceptions: vec!["blocked_past_b2".to_string()],
            },
            ProjectedBlockSummary {
                block_offset: 3,
                is_full_block: true,
                cutoff_fee: 100,
                cutoff_vsize: 100, // 1.0 sat/vB
                cutoff_contested: false,
                tied_at_cutoff_count: 0,
                tied_slots_remaining_vb: 0,
                tx_count: 2_400,
                vbytes: 998_000,
                weight: 3_992_000,
                total_fees: 1_200_000,
                median_fee_rate_x100: 120,
                cpfp_rescued_count: 0,
                included_exceptions: Vec::new(),
                included_tail_exceptions: Vec::new(),
                excluded_exceptions: Vec::new(),
            },
            ProjectedBlockSummary {
                block_offset: 4,
                is_full_block: true,
                cutoff_fee: 50,
                cutoff_vsize: 100, // 0.5 sat/vB
                cutoff_contested: false,
                tied_at_cutoff_count: 0,
                tied_slots_remaining_vb: 0,
                tx_count: 2_100,
                vbytes: 998_000,
                weight: 3_992_000,
                total_fees: 700_000,
                median_fee_rate_x100: 75,
                cpfp_rescued_count: 0,
                included_exceptions: Vec::new(),
                included_tail_exceptions: Vec::new(),
                excluded_exceptions: Vec::new(),
            },
        ];
        let idx = NextBlockIndex::new(proj);

        // Block 1 solid
        assert_eq!(
            idx.classify_block("b1", Some(300), Some(100)),
            BlockProjectionTier::InBlock {
                block: 1,
                via_cpfp: false
            }
        );
        // Block 2 solid (2.0 sat/vB)
        assert_eq!(
            idx.classify_block("b2", Some(200), Some(100)),
            BlockProjectionTier::InBlock {
                block: 2,
                via_cpfp: false
            }
        );
        // CPFP parent pulled into Block 2 despite 0.2 sat/vB solo rate
        assert_eq!(
            idx.classify_block("cpfp_into_b2", Some(20), Some(100)),
            BlockProjectionTier::InBlock {
                block: 2,
                via_cpfp: true
            }
        );
        // Contested floor at Block 2 (1.5 sat/vB) spans Blocks 2..=3
        let tie23 = idx.classify_block("tie_b2", Some(150), Some(100));
        assert_eq!(
            tie23,
            BlockProjectionTier::ContestedFloor {
                block: 2,
                through_block: 3
            }
        );
        assert_eq!(tie23.block_mask(), 0b0110);
        assert!(tie23.matches_block_mask(0b0010)); // +2
        assert!(tie23.matches_block_mask(0b0100)); // +3
        assert!(!tie23.matches_block_mask(0b0001)); // +1
        assert!(!tie23.matches_block_mask(0b1000)); // +4

        // Blocked past Block 2 (2.0 sat/vB) lands in Block 3
        assert_eq!(
            idx.classify_block("blocked_past_b2", Some(200), Some(100)),
            BlockProjectionTier::InBlock {
                block: 3,
                via_cpfp: false
            }
        );
        // Block 3 solid (1.2 sat/vB)
        assert_eq!(
            idx.classify_block("b3", Some(120), Some(100)),
            BlockProjectionTier::InBlock {
                block: 3,
                via_cpfp: false
            }
        );
        // Block 4 solid (0.7 sat/vB)
        assert_eq!(
            idx.classify_block("b4", Some(70), Some(100)),
            BlockProjectionTier::InBlock {
                block: 4,
                via_cpfp: false
            }
        );
        // Below Block 4 cutoff (0.2 sat/vB) -> Later
        assert_eq!(
            idx.classify_block("b5_plus", Some(20), Some(100)),
            BlockProjectionTier::Later {
                blocked_by_parent: false
            }
        );
    }
}
