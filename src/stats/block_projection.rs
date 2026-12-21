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
    /// Exact highest projected block (`block_offset..=4`) spanned by this
    /// block's contested fee floor (`0` when not contested or legacy payload).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub contested_through_block: u8,
    /// Projected block (`block_offset..=contested_through_block`) holding the
    /// largest virtual-byte share of this contested fee floor (`0` when not
    /// contested or when this block itself holds the dominant share).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub contested_dominant_block: u8,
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
    /// (parent-blocked into a later projected block or tail-skipped).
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

    /// Total number of exception keys carried by this upcoming block.
    pub fn exception_count(&self) -> usize {
        self.included_exceptions
            .len()
            .saturating_add(self.included_tail_exceptions.len())
            .saturating_add(self.excluded_exceptions.len())
    }

    /// True if any exception list on this upcoming block differs from `prev`.
    pub fn exceptions_differ(&self, prev: &Self) -> bool {
        self.included_exceptions != prev.included_exceptions
            || self.included_tail_exceptions != prev.included_tail_exceptions
            || self.excluded_exceptions != prev.excluded_exceptions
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

    /// True if this block's summary shifted materially from `prev` under the
    /// unified projection-wide exception coalescing policy.
    pub fn is_materially_different_with_policy(
        &self,
        prev: &Self,
        small_exceptions: bool,
        very_large: bool,
    ) -> bool {
        if self.block_offset != prev.block_offset
            || self.is_full_block != prev.is_full_block
            || self.cutoff_contested != prev.cutoff_contested
            || self.contested_through_block != prev.contested_through_block
            || self.contested_dominant_block != prev.contested_dominant_block
        {
            return true;
        }
        if !self.same_cutoff_ratio(prev) {
            if small_exceptions {
                return true;
            }
            let cur = self.cutoff_sat_per_vb();
            let old = prev.cutoff_sat_per_vb();
            let diff = (cur - old).abs();
            let rel_pct = if very_large { 0.05 } else { 0.02 };
            if diff >= 0.01 || diff >= old * rel_pct {
                return true;
            }
        }
        if small_exceptions {
            if self.cpfp_rescued_count != prev.cpfp_rescued_count
                || self.exceptions_differ(prev)
            {
                return true;
            }
        } else {
            let (div, floor) = if very_large { (10, 50) } else { (50, 5) };
            let list_shifted = |a: &[String], b: &[String]| -> bool {
                a.len().abs_diff(b.len()) >= (b.len() / div).max(floor)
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
            ) {
                return true;
            }
        }
        let meta_div = if very_large { 12 } else { 25 };
        let tx_diff = self.tx_count.abs_diff(prev.tx_count);
        if tx_diff >= (prev.tx_count / meta_div).max(10) {
            return true;
        }
        let vb_diff = self.vbytes.abs_diff(prev.vbytes);
        if vb_diff >= (prev.vbytes / meta_div).max(5_000) {
            return true;
        }
        let med_diff = self
            .median_fee_rate_x100
            .abs_diff(prev.median_fee_rate_x100);
        if med_diff >= (prev.median_fee_rate_x100 / meta_div).max(10) {
            return true;
        }
        false
    }

    /// True if this block's summary shifted materially from `prev` in isolation.
    pub fn is_materially_different(&self, prev: &Self) -> bool {
        let small = self.included_exceptions.len() <= 64
            && prev.included_exceptions.len() <= 64
            && self.included_tail_exceptions.len() <= 64
            && prev.included_tail_exceptions.len() <= 64
            && self.excluded_exceptions.len() <= 64
            && prev.excluded_exceptions.len() <= 64;
        let very_large =
            self.exception_count() > 1_000 || prev.exception_count() > 1_000;
        self.is_materially_different_with_policy(prev, small, very_large)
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
    /// Exact highest projected block (`1..=4`) spanned by Block 1's contested
    /// fee floor (`0` when not contested or legacy payload).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub contested_through_block: u8,
    /// Projected block (`1..=contested_through_block`) holding the largest
    /// virtual-byte share of Block 1's contested fee floor (`0` when not
    /// contested or when Block 1 itself holds the dominant share).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub contested_dominant_block: u8,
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
    /// effective package rate below cutoff (`blocked_by_parent == true`),
    /// when the transaction still clears inside Blocks 2..=4.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_exceptions: Vec<String>,
    /// Exact 16-hex-char suffix keys for non-parent-blocked transactions held
    /// out despite solo fee rate `> cutoff` (tail-skipped giants or sub-vbyte
    /// weight rounding losses; `blocked_by_parent == false`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_tail_exceptions: Vec<String>,
    /// Deduplicated 16-hex-char suffix keys for transactions dragged past ALL
    /// projected blocks (`+1..=+4`) by a lower-fee unconfirmed ancestor despite
    /// solo fee rate beating at least one projected block's cutoff.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub later_parent_blocked_exceptions: Vec<String>,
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
            contested_through_block: 0,
            contested_dominant_block: 0,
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
            later_parent_blocked_exceptions: Vec::new(),
            exceptions_truncated: false,
            recent_match_bps: None,
            recent_match_blocks: 0,
            upcoming_blocks: Vec::new(),
        }
    }

    /// Highest projected block offset covered by this projection (`1..=4`).
    pub fn projected_horizon(&self) -> u8 {
        self.upcoming_blocks
            .iter()
            .filter(|b| {
                (2..=MAX_PROJECTED_BLOCKS as u8).contains(&b.block_offset)
            })
            .map(|b| b.block_offset)
            .max()
            .unwrap_or(1)
    }

    /// Total exception keys across Block 1, `later_parent_blocked_exceptions`,
    /// and all `upcoming_blocks`.
    pub fn total_exception_count(&self) -> usize {
        let b1 = self
            .included_exceptions
            .len()
            .saturating_add(self.included_tail_exceptions.len())
            .saturating_add(self.excluded_exceptions.len())
            .saturating_add(self.excluded_tail_exceptions.len())
            .saturating_add(self.later_parent_blocked_exceptions.len());
        self.upcoming_blocks
            .iter()
            .fold(b1, |acc, u| acc.saturating_add(u.exception_count()))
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

    /// True if the cutoff fee rate shifted by at least `rel_pct` (2% normally,
    /// 5% when `very_large`) OR at least 0.01 sat/vB. Used when large exception
    /// lists (> 64 entries) are active so fractional wiggles do not spam large
    /// SSE deltas every 5 seconds.
    fn cutoff_shifted_materially(&self, prev: &Self, very_large: bool) -> bool {
        if self.same_cutoff_ratio(prev) {
            return false;
        }
        let cur = self.cutoff_sat_per_vb();
        let old = prev.cutoff_sat_per_vb();
        let diff = (cur - old).abs();
        let rel_pct = if very_large { 0.05 } else { 0.02 };
        diff >= 0.01 || diff >= old * rel_pct
    }

    /// True if any Block 1 causal, tail, or projection-wide parent-blocked
    /// exception list differs from `prev`.
    pub fn exceptions_differ(&self, prev: &Self) -> bool {
        self.included_exceptions != prev.included_exceptions
            || self.included_tail_exceptions != prev.included_tail_exceptions
            || self.excluded_exceptions != prev.excluded_exceptions
            || self.excluded_tail_exceptions != prev.excluded_tail_exceptions
            || self.later_parent_blocked_exceptions
                != prev.later_parent_blocked_exceptions
    }

    /// True if any exception list across Block 1 or `upcoming_blocks` differs
    /// from `prev`.
    pub fn all_exceptions_differ(&self, prev: &Self) -> bool {
        if self.exceptions_differ(prev)
            || self.upcoming_blocks.len() != prev.upcoming_blocks.len()
        {
            return true;
        }
        self.upcoming_blocks
            .iter()
            .zip(prev.upcoming_blocks.iter())
            .any(|(cur, old)| cur.exceptions_differ(old))
    }

    /// True if Block 1 or any upcoming block changed its exact cutoff ratio.
    pub fn any_cutoff_differs(&self, prev: &Self) -> bool {
        if !self.same_cutoff_ratio(prev)
            || self.upcoming_blocks.len() != prev.upcoming_blocks.len()
        {
            return true;
        }
        self.upcoming_blocks
            .iter()
            .zip(prev.upcoming_blocks.iter())
            .any(|(cur, old)| !cur.same_cutoff_ratio(old))
    }

    /// Decide whether a newly computed projection differs materially from the
    /// previously broadcast one (suppressing noisy 1-tx SSE delta chatter while
    /// pushing immediately on any cutoff, tie, or >= 2% size shift).
    pub fn is_materially_different(&self, prev: &Self) -> bool {
        if self.package_aware != prev.package_aware
            || self.is_full_block != prev.is_full_block
            || self.cutoff_contested != prev.cutoff_contested
            || self.contested_through_block != prev.contested_through_block
            || self.contested_dominant_block != prev.contested_dominant_block
            || self.exceptions_truncated != prev.exceptions_truncated
            || self.recent_match_bps != prev.recent_match_bps
            || self.recent_match_blocks != prev.recent_match_blocks
            || self.upcoming_blocks.len() != prev.upcoming_blocks.len()
        {
            return true;
        }
        let total_exc = self.total_exception_count();
        let prev_total_exc = prev.total_exception_count();
        let b1_small = self.included_exceptions.len() <= 64
            && prev.included_exceptions.len() <= 64
            && self.included_tail_exceptions.len() <= 64
            && prev.included_tail_exceptions.len() <= 64
            && self.excluded_exceptions.len() <= 64
            && prev.excluded_exceptions.len() <= 64
            && self.excluded_tail_exceptions.len() <= 64
            && prev.excluded_tail_exceptions.len() <= 64
            && self.later_parent_blocked_exceptions.len() <= 64
            && prev.later_parent_blocked_exceptions.len() <= 64;
        let upcoming_small = self
            .upcoming_blocks
            .iter()
            .chain(prev.upcoming_blocks.iter())
            .all(|u| {
                u.included_exceptions.len() <= 64
                    && u.included_tail_exceptions.len() <= 64
                    && u.excluded_exceptions.len() <= 64
            });
        let small_exceptions = b1_small && upcoming_small;
        let very_large = total_exc > 1_000 || prev_total_exc > 1_000;
        if small_exceptions {
            if !self.same_cutoff_ratio(prev)
                || self.cpfp_rescued_count != prev.cpfp_rescued_count
                || self.parent_blocked_count != prev.parent_blocked_count
                || self.exceptions_differ(prev)
            {
                return true;
            }
        } else {
            if self.cutoff_shifted_materially(prev, very_large) {
                return true;
            }
            let (div, floor) = if very_large { (10, 50) } else { (50, 5) };
            let coalesce_secs = if very_large { 20 } else { 15 };
            let list_shifted = |a: &[String], b: &[String]| -> bool {
                let diff = a.len().abs_diff(b.len());
                let thresh = (b.len() / div).max(floor);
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
            ) || list_shifted(
                &self.later_parent_blocked_exceptions,
                &prev.later_parent_blocked_exceptions,
            ) {
                return true;
            }
            if self.computed_at
                >= prev.computed_at.saturating_add(coalesce_secs)
                && (self.all_exceptions_differ(prev)
                    || self.any_cutoff_differs(prev))
            {
                return true;
            }
        }
        let b1_div = if very_large { 15 } else { 50 };
        if self.cutoff_contested {
            if u64::from(
                self.tied_at_cutoff_count
                    .abs_diff(prev.tied_at_cutoff_count),
            ) * u64::from(b1_div)
                >= u64::from(prev.tied_at_cutoff_count).max(u64::from(b1_div))
            {
                return true;
            }
            let tied_vb_diff = self
                .tied_slots_remaining_vb
                .abs_diff(prev.tied_slots_remaining_vb);
            let tied_vb_thresh =
                (prev.tied_slots_remaining_vb / b1_div).max(2_000);
            if tied_vb_diff >= tied_vb_thresh {
                return true;
            }
        }
        let median_diff = self
            .median_fee_rate_x100
            .abs_diff(prev.median_fee_rate_x100);
        let median_thresh = (prev.median_fee_rate_x100 / b1_div).max(10);
        if median_diff >= median_thresh {
            return true;
        }
        let tx_diff = self.projected_tx_count.abs_diff(prev.projected_tx_count);
        let tx_thresh = (prev.projected_tx_count / b1_div).max(5);
        if tx_diff >= tx_thresh {
            return true;
        }
        let vb_diff = self.projected_vbytes.abs_diff(prev.projected_vbytes);
        let vb_thresh = (prev.projected_vbytes / b1_div).max(2_000);
        if vb_diff >= vb_thresh {
            return true;
        }
        let fee_diff = self
            .projected_total_fees
            .abs_diff(prev.projected_total_fees);
        let fee_thresh =
            (prev.projected_total_fees / u64::from(b1_div)).max(1_000);
        if fee_diff >= fee_thresh {
            return true;
        }
        self.upcoming_blocks
            .iter()
            .zip(prev.upcoming_blocks.iter())
            .any(|(cur, old)| {
                cur.is_materially_different_with_policy(
                    old,
                    small_exceptions,
                    very_large,
                )
            })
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
    let max_b = MAX_PROJECTED_BLOCKS as u8;
    let explicit = if start_block == 1 {
        proj.contested_through_block
    } else {
        proj.upcoming_blocks
            .iter()
            .find(|b| b.block_offset == start_block)
            .map_or(0, |b| b.contested_through_block)
    };
    if explicit >= start_block && explicit <= max_b {
        return explicit;
    }
    let mut through = start_block;
    for next_offset in start_block.saturating_add(1)..=max_b {
        let Some(b) = proj
            .upcoming_blocks
            .iter()
            .find(|u| u.block_offset == next_offset)
        else {
            break;
        };
        through = b.block_offset;
        let same_floor = b.is_full_block
            && b.cutoff_contested
            && compare_fee_rate(cf, cv, b.cutoff_fee, b.cutoff_vsize)
                == Ordering::Equal;
        if !same_floor {
            break;
        }
    }
    through.min(max_b)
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

/// Exception-free summary of an upcoming projected block (`+2..=+4`) for
/// reactive Leptos HUD signals (zero `Vec<String>` clones on projection ticks).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpcomingBlockHudSummary {
    pub block_offset: u8,
    pub is_full_block: bool,
    pub cutoff_fee: u64,
    pub cutoff_vsize: u32,
    pub cutoff_contested: bool,
    /// Resolved highest block (`block_offset..=4`) spanned by this block's
    /// contested fee floor (`0` when not contested).
    pub contested_through_block: u8,
    pub contested_dominant_block: u8,
    pub tied_at_cutoff_count: u32,
    pub tied_slots_remaining_vb: u32,
    pub tx_count: u32,
    pub vbytes: u32,
    pub weight: u32,
    pub total_fees: u64,
    pub median_fee_rate_x100: u32,
    pub cpfp_rescued_count: u32,
}

impl UpcomingBlockHudSummary {
    pub fn cutoff_sat_per_vb(&self) -> f64 {
        if !self.is_full_block || self.cutoff_vsize == 0 {
            0.0
        } else {
            self.cutoff_fee as f64 / f64::from(self.cutoff_vsize)
        }
    }

    pub fn median_sat_per_vb(&self) -> f64 {
        f64::from(self.median_fee_rate_x100) / 100.0
    }
}

/// Exception-free summary of [`NextBlockProjection`] held in reactive Leptos
/// HUD signals so 5-15s projection ticks never clone 16k+ exception strings
/// into UI state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextBlockHudSummary {
    pub generation: u64,
    pub computed_at: u64,
    pub package_aware: bool,
    pub is_full_block: bool,
    pub cutoff_fee: u64,
    pub cutoff_vsize: u32,
    pub cutoff_contested: bool,
    /// Resolved highest block (`1..=4`) spanned by Block 1's contested floor
    /// (`0` when not contested).
    pub contested_through_block: u8,
    pub contested_dominant_block: u8,
    pub tied_at_cutoff_count: u32,
    pub tied_slots_remaining_vb: u32,
    pub projected_tx_count: u32,
    pub projected_vbytes: u32,
    pub projected_weight: u32,
    pub projected_total_fees: u64,
    pub median_fee_rate_x100: u32,
    pub cpfp_rescued_count: u32,
    pub parent_blocked_count: u32,
    pub exceptions_truncated: bool,
    pub recent_match_bps: Option<u16>,
    pub recent_match_blocks: u8,
    pub upcoming_blocks: Vec<UpcomingBlockHudSummary>,
}

impl NextBlockHudSummary {
    pub fn cutoff_sat_per_vb(&self) -> f64 {
        if !self.is_full_block || self.cutoff_vsize == 0 {
            0.0
        } else {
            self.cutoff_fee as f64 / f64::from(self.cutoff_vsize)
        }
    }

    pub fn median_sat_per_vb(&self) -> f64 {
        f64::from(self.median_fee_rate_x100) / 100.0
    }

    pub fn recent_match_pct(&self) -> Option<f64> {
        self.recent_match_bps.map(|bps| f64::from(bps) / 100.0)
    }
}

impl NextBlockProjection {
    /// Extract a slim, exception-free [`NextBlockHudSummary`] with resolved
    /// `contested_through_block` spans for Leptos HUD signals.
    pub fn to_hud_summary(&self) -> NextBlockHudSummary {
        let b1_through = if self.cutoff_contested {
            contested_through_block(self, 1, self.cutoff_fee, self.cutoff_vsize)
        } else {
            0
        };
        let upcoming_blocks = self
            .upcoming_blocks
            .iter()
            .map(|b| {
                let through = if b.cutoff_contested {
                    contested_through_block(
                        self,
                        b.block_offset,
                        b.cutoff_fee,
                        b.cutoff_vsize,
                    )
                } else {
                    0
                };
                UpcomingBlockHudSummary {
                    block_offset: b.block_offset,
                    is_full_block: b.is_full_block,
                    cutoff_fee: b.cutoff_fee,
                    cutoff_vsize: b.cutoff_vsize,
                    cutoff_contested: b.cutoff_contested,
                    contested_through_block: through,
                    contested_dominant_block: b.contested_dominant_block,
                    tied_at_cutoff_count: b.tied_at_cutoff_count,
                    tied_slots_remaining_vb: b.tied_slots_remaining_vb,
                    tx_count: b.tx_count,
                    vbytes: b.vbytes,
                    weight: b.weight,
                    total_fees: b.total_fees,
                    median_fee_rate_x100: b.median_fee_rate_x100,
                    cpfp_rescued_count: b.cpfp_rescued_count,
                }
            })
            .collect();
        NextBlockHudSummary {
            generation: self.generation,
            computed_at: self.computed_at,
            package_aware: self.package_aware,
            is_full_block: self.is_full_block,
            cutoff_fee: self.cutoff_fee,
            cutoff_vsize: self.cutoff_vsize,
            cutoff_contested: self.cutoff_contested,
            contested_through_block: b1_through,
            contested_dominant_block: self.contested_dominant_block,
            tied_at_cutoff_count: self.tied_at_cutoff_count,
            tied_slots_remaining_vb: self.tied_slots_remaining_vb,
            projected_tx_count: self.projected_tx_count,
            projected_vbytes: self.projected_vbytes,
            projected_weight: self.projected_weight,
            projected_total_fees: self.projected_total_fees,
            median_fee_rate_x100: self.median_fee_rate_x100,
            cpfp_rescued_count: self.cpfp_rescued_count,
            parent_blocked_count: self.parent_blocked_count,
            exceptions_truncated: self.exceptions_truncated,
            recent_match_bps: self.recent_match_bps,
            recent_match_blocks: self.recent_match_blocks,
            upcoming_blocks,
        }
    }
}

/// Parse a 16-hex-char suffix key into a `u64` (case-insensitive, zero allocs).
/// Returns `None` for non-hex or shorter synthetic test keys.
#[inline]
fn parse_hex16_u64(key: &str) -> Option<u64> {
    let bytes = key.as_bytes();
    if bytes.len() != 16 {
        return None;
    }
    let mut acc = 0u64;
    for &b in bytes {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        acc = (acc << 4) | u64::from(digit);
    }
    Some(acc)
}

/// Compact exception key set storing 16-hex mainnet keys as `u64` (zero heap
/// `String` clones) with a `HashSet<String>` fallback for short test keys.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct ExceptionKeySet {
    u64_keys: HashSet<u64>,
    str_keys: HashSet<String>,
}

impl ExceptionKeySet {
    fn from_ids(
        ids: &[String],
        bloom: &mut Option<Box<[u64]>>,
        bloom_words: usize,
        bloom_shift: u32,
        bloom_mask: usize,
        bloom_valid: &mut bool,
        total_keys: &mut usize,
    ) -> Self {
        if ids.is_empty() {
            return Self::default();
        }
        let mut u64_keys = HashSet::with_capacity(ids.len());
        let mut str_keys = HashSet::new();
        for id in ids {
            let key = exception_key(id);
            *total_keys = total_keys.saturating_add(1);
            if let Some(v) = parse_hex16_u64(key) {
                u64_keys.insert(v);
                if *bloom_valid {
                    let bits = bloom.get_or_insert_with(|| {
                        vec![0u64; bloom_words].into_boxed_slice()
                    });
                    let h1 = ((v >> bloom_shift) as usize) & bloom_mask;
                    let h2 = (v as usize) & bloom_mask;
                    bits[h1 >> 6] |= 1u64 << (h1 & 63);
                    bits[h2 >> 6] |= 1u64 << (h2 & 63);
                }
            } else {
                str_keys.insert(key.to_string());
                *bloom_valid = false;
                *bloom = None;
            }
        }
        Self { u64_keys, str_keys }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.u64_keys.is_empty() && self.str_keys.is_empty()
    }

    #[inline]
    fn contains_parsed(&self, key: &str, parsed: Option<u64>) -> bool {
        if self.is_empty() {
            return false;
        }
        match parsed {
            Some(v) => self.u64_keys.contains(&v),
            None => self.str_keys.contains(key),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UpcomingBlockSets {
    included_cpfp: ExceptionKeySet,
    included_tail: ExceptionKeySet,
    excluded: ExceptionKeySet,
}

/// Indexed wrapper around [`NextBlockProjection`] held by `HeartbeatMirror` so
/// per-tx lookups stay O(1) across 50k+ transactions for Blocks `+1..=+4`.
/// Uses a dynamically sized 2-probe Bloom filter (64K bits for <= 2,048 keys,
/// 256K bits for larger CPFP waves) so >99% of non-exception transactions skip
/// all 14 `HashSet` lookups completely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextBlockIndex {
    projection: NextBlockProjection,
    included_cpfp: ExceptionKeySet,
    included_tail: ExceptionKeySet,
    excluded_parent: ExceptionKeySet,
    excluded_tail: ExceptionKeySet,
    later_parent_blocked: ExceptionKeySet,
    upcoming_sets: Vec<UpcomingBlockSets>,
    /// Precomputed `contested_through_block` for Blocks `1..=4` (`index = block - 1`)
    /// so `classify_block` never recomputes spans inside the 60k-tx mirror loop.
    contested_through: [u8; MAX_PROJECTED_BLOCKS],
    has_any_exceptions: bool,
    exc_bloom_valid: bool,
    exc_bloom_shift: u32,
    exc_bloom_mask: usize,
    exc_bloom: Option<Box<[u64]>>,
}

impl NextBlockIndex {
    pub fn new(mut projection: NextBlockProjection) -> Self {
        // Normalize `upcoming_blocks` to valid, sorted, unique offsets `2..=4`
        // so malformed/deserialized payloads cannot produce out-of-range blocks
        // or break consecutive contested-floor spans.
        projection.upcoming_blocks.retain(|b| {
            (2..=MAX_PROJECTED_BLOCKS as u8).contains(&b.block_offset)
        });
        projection.upcoming_blocks.sort_by_key(|b| b.block_offset);
        projection.upcoming_blocks.dedup_by_key(|b| b.block_offset);

        let est_keys = projection.total_exception_count();
        let (bloom_words, bloom_shift, bloom_mask) = if est_keys > 2_048 {
            // 256K-bit Bloom (32 KB, 18-bit probes) keeps false positives low
            // even during 8k-tx mainnet CPFP peel-chain waves.
            (4096usize, 46u32, 0x3ffffusize)
        } else {
            // 64K-bit Bloom (8 KB, 16-bit probes) for normal mempool states.
            (1024usize, 48u32, 0xffffusize)
        };

        let mut bloom: Option<Box<[u64]>> = None;
        let mut bloom_valid = true;
        let mut total_keys = 0usize;

        let included_cpfp = ExceptionKeySet::from_ids(
            &projection.included_exceptions,
            &mut bloom,
            bloom_words,
            bloom_shift,
            bloom_mask,
            &mut bloom_valid,
            &mut total_keys,
        );
        let included_tail = ExceptionKeySet::from_ids(
            &projection.included_tail_exceptions,
            &mut bloom,
            bloom_words,
            bloom_shift,
            bloom_mask,
            &mut bloom_valid,
            &mut total_keys,
        );
        let excluded_parent = ExceptionKeySet::from_ids(
            &projection.excluded_exceptions,
            &mut bloom,
            bloom_words,
            bloom_shift,
            bloom_mask,
            &mut bloom_valid,
            &mut total_keys,
        );
        let excluded_tail = ExceptionKeySet::from_ids(
            &projection.excluded_tail_exceptions,
            &mut bloom,
            bloom_words,
            bloom_shift,
            bloom_mask,
            &mut bloom_valid,
            &mut total_keys,
        );
        let later_parent_blocked = ExceptionKeySet::from_ids(
            &projection.later_parent_blocked_exceptions,
            &mut bloom,
            bloom_words,
            bloom_shift,
            bloom_mask,
            &mut bloom_valid,
            &mut total_keys,
        );
        let upcoming_sets = projection
            .upcoming_blocks
            .iter()
            .map(|b| UpcomingBlockSets {
                included_cpfp: ExceptionKeySet::from_ids(
                    &b.included_exceptions,
                    &mut bloom,
                    bloom_words,
                    bloom_shift,
                    bloom_mask,
                    &mut bloom_valid,
                    &mut total_keys,
                ),
                included_tail: ExceptionKeySet::from_ids(
                    &b.included_tail_exceptions,
                    &mut bloom,
                    bloom_words,
                    bloom_shift,
                    bloom_mask,
                    &mut bloom_valid,
                    &mut total_keys,
                ),
                excluded: ExceptionKeySet::from_ids(
                    &b.excluded_exceptions,
                    &mut bloom,
                    bloom_words,
                    bloom_shift,
                    bloom_mask,
                    &mut bloom_valid,
                    &mut total_keys,
                ),
            })
            .collect();
        let mut contested_through = [0u8; MAX_PROJECTED_BLOCKS];
        if projection.cutoff_contested {
            contested_through[0] = contested_through_block(
                &projection,
                1,
                projection.cutoff_fee,
                projection.cutoff_vsize,
            );
        }
        for b in &projection.upcoming_blocks {
            let slot = usize::from(b.block_offset).saturating_sub(1);
            if slot < MAX_PROJECTED_BLOCKS && b.cutoff_contested {
                contested_through[slot] = contested_through_block(
                    &projection,
                    b.block_offset,
                    b.cutoff_fee,
                    b.cutoff_vsize,
                );
            }
        }
        let has_any_exceptions = total_keys > 0;
        let exc_bloom_valid =
            has_any_exceptions && bloom_valid && bloom.is_some();
        Self {
            projection,
            included_cpfp,
            included_tail,
            excluded_parent,
            excluded_tail,
            later_parent_blocked,
            upcoming_sets,
            contested_through,
            has_any_exceptions,
            exc_bloom_valid,
            exc_bloom_shift: bloom_shift,
            exc_bloom_mask: bloom_mask,
            exc_bloom: if exc_bloom_valid { bloom } else { None },
        }
    }

    pub fn projection(&self) -> &NextBlockProjection {
        &self.projection
    }

    /// True if `other` produces identical per-tx `classify_block` outcomes
    /// (same cutoffs, contestation spans, and exception lists), so metadata-only
    /// updates can refresh in place without invalidating cached mirror counts.
    pub fn same_classification_rules(
        &self,
        other: &NextBlockProjection,
    ) -> bool {
        let cur = &self.projection;
        if cur.is_full_block != other.is_full_block
            || cur.cutoff_contested != other.cutoff_contested
            || cur.contested_through_block != other.contested_through_block
            || cur.contested_dominant_block != other.contested_dominant_block
            || !cur.same_cutoff_ratio(other)
            || cur.exceptions_differ(other)
            || cur.upcoming_blocks.len() != other.upcoming_blocks.len()
        {
            return false;
        }
        cur.upcoming_blocks
            .iter()
            .zip(other.upcoming_blocks.iter())
            .all(|(a, b)| {
                a.block_offset == b.block_offset
                    && a.is_full_block == b.is_full_block
                    && a.cutoff_contested == b.cutoff_contested
                    && a.contested_through_block == b.contested_through_block
                    && a.contested_dominant_block == b.contested_dominant_block
                    && a.same_cutoff_ratio(b)
                    && !a.exceptions_differ(b)
            })
    }

    /// Refresh metadata fields in place when [`Self::same_classification_rules`]
    /// holds, preserving pre-built exception sets and Bloom filter.
    pub fn refresh_metadata_in_place(&mut self, other: &NextBlockProjection) {
        let dst = &mut self.projection;
        dst.generation = other.generation;
        dst.computed_at = other.computed_at;
        dst.package_aware = other.package_aware;
        dst.tied_at_cutoff_count = other.tied_at_cutoff_count;
        dst.tied_slots_remaining_vb = other.tied_slots_remaining_vb;
        dst.projected_tx_count = other.projected_tx_count;
        dst.projected_vbytes = other.projected_vbytes;
        dst.projected_weight = other.projected_weight;
        dst.projected_total_fees = other.projected_total_fees;
        dst.median_fee_rate_x100 = other.median_fee_rate_x100;
        dst.cpfp_rescued_count = other.cpfp_rescued_count;
        dst.parent_blocked_count = other.parent_blocked_count;
        dst.exceptions_truncated = other.exceptions_truncated;
        dst.recent_match_bps = other.recent_match_bps;
        dst.recent_match_blocks = other.recent_match_blocks;
        for (a, b) in dst
            .upcoming_blocks
            .iter_mut()
            .zip(other.upcoming_blocks.iter())
        {
            a.tied_at_cutoff_count = b.tied_at_cutoff_count;
            a.tied_slots_remaining_vb = b.tied_slots_remaining_vb;
            a.tx_count = b.tx_count;
            a.vbytes = b.vbytes;
            a.weight = b.weight;
            a.total_fees = b.total_fees;
            a.median_fee_rate_x100 = b.median_fee_rate_x100;
            a.cpfp_rescued_count = b.cpfp_rescued_count;
        }
    }

    /// True when `parsed` may exist in any of the 14 exception sets. Returning
    /// `false` mathematically guarantees zero set membership.
    #[inline]
    fn may_hit_exception(&self, parsed: Option<u64>) -> bool {
        if !self.has_any_exceptions {
            return false;
        }
        if let (true, Some(bits), Some(v)) =
            (self.exc_bloom_valid, self.exc_bloom.as_deref(), parsed)
        {
            let h1 =
                ((v >> self.exc_bloom_shift) as usize) & self.exc_bloom_mask;
            let h2 = (v as usize) & self.exc_bloom_mask;
            return (bits[h1 >> 6] & (1u64 << (h1 & 63))) != 0
                && (bits[h2 >> 6] & (1u64 << (h2 & 63))) != 0;
        }
        true
    }

    #[inline]
    fn classify_b1_cutoff(&self, fee: u64, vsize: u32) -> NextBlockStatus {
        if !self.projection.is_full_block {
            return NextBlockStatus::LikelyIn { via_cpfp: false };
        }
        match compare_fee_rate(
            fee,
            vsize,
            self.projection.cutoff_fee,
            self.projection.cutoff_vsize,
        ) {
            Ordering::Greater => NextBlockStatus::LikelyIn { via_cpfp: false },
            Ordering::Equal => {
                if self.projection.cutoff_contested {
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

    /// Classify a transaction strictly for Block 1 (`NextBlockStatus`).
    pub fn classify(
        &self,
        txid: &str,
        fee: Option<u64>,
        vsize: Option<u32>,
    ) -> NextBlockStatus {
        let (Some(fee_val), Some(vsize_val)) = (fee, vsize) else {
            return NextBlockStatus::Pending;
        };
        if vsize_val == 0 {
            return NextBlockStatus::Pending;
        }
        if self.has_any_exceptions {
            let key = exception_key(txid);
            let parsed = parse_hex16_u64(key);
            if self.may_hit_exception(parsed) {
                if self.later_parent_blocked.contains_parsed(key, parsed) {
                    let beats_b1 = !self.projection.is_full_block
                        || compare_fee_rate(
                            fee_val,
                            vsize_val,
                            self.projection.cutoff_fee,
                            self.projection.cutoff_vsize,
                        ) != Ordering::Less;
                    return NextBlockStatus::LaterBlock {
                        blocked_by_parent: beats_b1,
                    };
                }
                if self.included_cpfp.contains_parsed(key, parsed) {
                    return NextBlockStatus::LikelyIn { via_cpfp: true };
                }
                if self.included_tail.contains_parsed(key, parsed) {
                    return NextBlockStatus::LikelyIn { via_cpfp: false };
                }
                if self.excluded_parent.contains_parsed(key, parsed) {
                    return NextBlockStatus::LaterBlock {
                        blocked_by_parent: true,
                    };
                }
                if self.excluded_tail.contains_parsed(key, parsed) {
                    return NextBlockStatus::LaterBlock {
                        blocked_by_parent: false,
                    };
                }
            }
        }
        self.classify_b1_cutoff(fee_val, vsize_val)
    }

    /// Classify a transaction across all projected blocks (`+1..=+4`, `Later`,
    /// or `Pending`) in O(1), mirroring JS `classifyBlipBlock` 1:1.
    pub fn classify_block(
        &self,
        txid: &str,
        fee: Option<u64>,
        vsize: Option<u32>,
    ) -> BlockProjectionTier {
        let (Some(fee), Some(vsize)) = (fee, vsize) else {
            return BlockProjectionTier::Pending;
        };
        if vsize == 0 {
            return BlockProjectionTier::Pending;
        }
        let (key, parsed, check_exc) = if self.has_any_exceptions {
            let k = exception_key(txid);
            let p = parse_hex16_u64(k);
            (k, p, self.may_hit_exception(p))
        } else {
            ("", None, false)
        };

        let b1_blocked_by_parent = if check_exc {
            if self.later_parent_blocked.contains_parsed(key, parsed) {
                return BlockProjectionTier::Later {
                    blocked_by_parent: true,
                };
            }
            if self.included_cpfp.contains_parsed(key, parsed) {
                return BlockProjectionTier::InBlock {
                    block: 1,
                    via_cpfp: true,
                };
            }
            if self.included_tail.contains_parsed(key, parsed) {
                return BlockProjectionTier::InBlock {
                    block: 1,
                    via_cpfp: false,
                };
            }
            if self.excluded_parent.contains_parsed(key, parsed) {
                true
            } else if self.excluded_tail.contains_parsed(key, parsed) {
                false
            } else {
                match self.classify_b1_cutoff(fee, vsize) {
                    NextBlockStatus::Pending => {
                        return BlockProjectionTier::Pending;
                    }
                    NextBlockStatus::LikelyIn { via_cpfp } => {
                        return BlockProjectionTier::InBlock {
                            block: 1,
                            via_cpfp,
                        };
                    }
                    NextBlockStatus::ContestedAtFloor => {
                        return BlockProjectionTier::ContestedFloor {
                            block: 1,
                            through_block: self.contested_through[0],
                        };
                    }
                    NextBlockStatus::LaterBlock { blocked_by_parent } => {
                        blocked_by_parent
                    }
                }
            }
        } else {
            match self.classify_b1_cutoff(fee, vsize) {
                NextBlockStatus::Pending => {
                    return BlockProjectionTier::Pending;
                }
                NextBlockStatus::LikelyIn { via_cpfp } => {
                    return BlockProjectionTier::InBlock { block: 1, via_cpfp };
                }
                NextBlockStatus::ContestedAtFloor => {
                    return BlockProjectionTier::ContestedFloor {
                        block: 1,
                        through_block: self.contested_through[0],
                    };
                }
                NextBlockStatus::LaterBlock { blocked_by_parent } => {
                    blocked_by_parent
                }
            }
        };

        if self.projection.upcoming_blocks.is_empty() {
            return BlockProjectionTier::Later {
                blocked_by_parent: b1_blocked_by_parent,
            };
        }

        for (summary, sets) in self
            .projection
            .upcoming_blocks
            .iter()
            .zip(self.upcoming_sets.iter())
        {
            if check_exc {
                if sets.included_cpfp.contains_parsed(key, parsed) {
                    return BlockProjectionTier::InBlock {
                        block: summary.block_offset,
                        via_cpfp: true,
                    };
                }
                if sets.included_tail.contains_parsed(key, parsed) {
                    return BlockProjectionTier::InBlock {
                        block: summary.block_offset,
                        via_cpfp: false,
                    };
                }
                if sets.excluded.contains_parsed(key, parsed) {
                    continue;
                }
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
                        let slot =
                            usize::from(summary.block_offset).saturating_sub(1);
                        let through = self
                            .contested_through
                            .get(slot)
                            .copied()
                            .unwrap_or(summary.block_offset);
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

        BlockProjectionTier::Later {
            blocked_by_parent: false,
        }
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
            contested_through_block: 0,
            contested_dominant_block: 0,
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
            later_parent_blocked_exceptions: Vec::new(),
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
                contested_through_block: 0,
                contested_dominant_block: 0,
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
                contested_through_block: 0,
                contested_dominant_block: 0,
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
                contested_through_block: 0,
                contested_dominant_block: 0,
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

    #[test]
    fn materiality_coalesces_across_upcoming_blocks_and_normalizes_index() {
        let mut base = sample_full_projection(false);
        base.upcoming_blocks = vec![ProjectedBlockSummary {
            block_offset: 2,
            is_full_block: true,
            cutoff_fee: 200,
            cutoff_vsize: 1000, // 0.200 sat/vB
            cutoff_contested: false,
            contested_through_block: 0,
            contested_dominant_block: 0,
            tied_at_cutoff_count: 0,
            tied_slots_remaining_vb: 0,
            tx_count: 3_000,
            vbytes: 998_000,
            weight: 3_992_000,
            total_fees: 900_000,
            median_fee_rate_x100: 25,
            cpfp_rescued_count: 150,
            included_exceptions: (0..150u32)
                .map(|i| format!("{i:016x}"))
                .collect(),
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
        }];

        // Large upcoming exception list (> 64 total) coalesces tiny 1-tx churn
        // and fractional cutoff wiggle (< 2% and < 0.01 sat/vB) for 15s.
        let mut wiggle = base.clone();
        wiggle.computed_at += 5;
        wiggle.upcoming_blocks[0].cutoff_fee = 201; // 0.201 sat/vB (+0.001)
        wiggle.upcoming_blocks[0]
            .included_exceptions
            .push(format!("{:016x}", 999));
        assert!(wiggle.all_exceptions_differ(&base));
        assert!(wiggle.any_cutoff_differs(&base));
        assert!(
            !wiggle.is_materially_different(&base),
            "tiny upcoming churn with >64 total exceptions must coalesce within 15s"
        );
        wiggle.computed_at = base.computed_at + 15;
        assert!(
            wiggle.is_materially_different(&base),
            "coalesced upcoming change must flush once coalesce window elapses"
        );

        // Changing later_parent_blocked_exceptions flips all_exceptions_differ.
        let mut lpb = base.clone();
        lpb.computed_at += 15;
        lpb.later_parent_blocked_exceptions
            .push("deadbeef00000001".to_string());
        assert!(lpb.all_exceptions_differ(&base));
        assert!(lpb.is_materially_different(&base));

        // NextBlockIndex::new drops out-of-range offsets (0, 1, 5), sorts, and dedups.
        let mut messy = sample_full_projection(false);
        let mk_sum = |offset: u8, cf: u64| ProjectedBlockSummary {
            block_offset: offset,
            is_full_block: true,
            cutoff_fee: cf,
            cutoff_vsize: 100,
            cutoff_contested: false,
            contested_through_block: 0,
            contested_dominant_block: 0,
            tied_at_cutoff_count: 0,
            tied_slots_remaining_vb: 0,
            tx_count: 10,
            vbytes: 1000,
            weight: 4000,
            total_fees: 1000,
            median_fee_rate_x100: 100,
            cpfp_rescued_count: 0,
            included_exceptions: Vec::new(),
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
        };
        messy.upcoming_blocks = vec![
            mk_sum(4, 50),
            mk_sum(0, 999),
            mk_sum(1, 999),
            mk_sum(2, 150),
            mk_sum(5, 10),
            mk_sum(2, 999),
        ];
        let norm = NextBlockIndex::new(messy);
        let offsets: Vec<u8> = norm
            .projection()
            .upcoming_blocks
            .iter()
            .map(|b| b.block_offset)
            .collect();
        assert_eq!(offsets, vec![2, 4]);
    }

    #[test]
    fn bloom_u64_index_matches_all_exception_classes_and_very_large_coalesces_b4_noise(
    ) {
        let mut proj = sample_full_projection(false);
        let mk_hex = |n: u64| format!("{n:064x}");
        let k_inc = mk_hex(0x0001_0000_0000_0001);
        let k_tail = mk_hex(0x0002_0000_0000_0002);
        let k_exc = mk_hex(0x0003_0000_0000_0003);
        let k_lpb = mk_hex(0x0004_0000_0000_0004);
        let k_b2_inc = mk_hex(0x0005_0000_0000_0005);
        let k_plain = mk_hex(0xdead_beef_cafe_babe);
        proj.included_exceptions = vec![exception_key(&k_inc).to_string()];
        proj.included_tail_exceptions =
            vec![exception_key(&k_tail).to_string()];
        proj.excluded_exceptions = vec![exception_key(&k_exc).to_string()];
        proj.excluded_tail_exceptions.clear();
        proj.later_parent_blocked_exceptions =
            vec![exception_key(&k_lpb).to_string()];
        proj.upcoming_blocks = vec![ProjectedBlockSummary {
            block_offset: 2,
            is_full_block: true,
            cutoff_fee: 100,
            cutoff_vsize: 100,
            cutoff_contested: false,
            contested_through_block: 0,
            contested_dominant_block: 0,
            tied_at_cutoff_count: 0,
            tied_slots_remaining_vb: 0,
            tx_count: 3_000,
            vbytes: 998_000,
            weight: 3_992_000,
            total_fees: 900_000,
            median_fee_rate_x100: 150,
            cpfp_rescued_count: 1,
            included_exceptions: vec![exception_key(&k_b2_inc).to_string()],
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
        }];
        let idx = NextBlockIndex::new(proj);
        assert!(idx.exc_bloom_valid);
        assert_eq!(
            idx.classify_block(&k_inc, Some(10), Some(100)),
            BlockProjectionTier::InBlock {
                block: 1,
                via_cpfp: true
            }
        );
        assert_eq!(
            idx.classify_block(&k_tail, Some(10), Some(100)),
            BlockProjectionTier::InBlock {
                block: 1,
                via_cpfp: false
            }
        );
        assert_eq!(
            idx.classify_block(&k_exc, Some(500), Some(100)),
            BlockProjectionTier::InBlock {
                block: 2,
                via_cpfp: false
            }
        );
        assert_eq!(
            idx.classify_block(&k_lpb, Some(500), Some(100)),
            BlockProjectionTier::Later {
                blocked_by_parent: true
            }
        );
        assert_eq!(
            idx.classify_block(&k_b2_inc, Some(10), Some(100)),
            BlockProjectionTier::InBlock {
                block: 2,
                via_cpfp: true
            }
        );
        assert_eq!(
            idx.classify_block(&k_plain, Some(150), Some(100)),
            BlockProjectionTier::InBlock {
                block: 2,
                via_cpfp: false
            }
        );

        // Very-large projection (> 1,000 total exceptions): a small 22-tx wiggle
        // on Block +4's exception list must coalesce for 20s instead of spamming
        // ~95 KB SSE frames every 5 seconds.
        let mut vl = sample_full_projection(false);
        vl.included_exceptions =
            (0..1_200u64).map(|i| format!("{i:016x}")).collect();
        vl.upcoming_blocks = vec![ProjectedBlockSummary {
            block_offset: 4,
            is_full_block: true,
            cutoff_fee: 434,
            cutoff_vsize: 2875,
            cutoff_contested: false,
            contested_through_block: 0,
            contested_dominant_block: 0,
            tied_at_cutoff_count: 0,
            tied_slots_remaining_vb: 0,
            tx_count: 4_876,
            vbytes: 997_000,
            weight: 3_988_000,
            total_fees: 158_000,
            median_fee_rate_x100: 16,
            cpfp_rescued_count: 110,
            included_exceptions: (2_000..2_110u64)
                .map(|i| format!("{i:016x}"))
                .collect(),
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
        }];
        let mut vl_next = vl.clone();
        vl_next.computed_at += 5;
        vl_next.upcoming_blocks[0].included_exceptions.truncate(88);
        assert!(
            !vl_next.is_materially_different(&vl),
            "22-tx Block +4 exception wiggle in >1,000-exception payload must coalesce"
        );
        vl_next.computed_at = vl.computed_at + 20;
        assert!(
            vl_next.is_materially_different(&vl),
            "coalesced very-large update must flush after 20s"
        );
    }

    #[test]
    fn wave2_dynamic_bloom_hud_summary_and_in_place_metadata_refresh() {
        // > 2,048 exceptions must dynamically size Bloom to 256K bits (4,096 u64 words)
        // and accurately classify both exception keys and non-exception keys.
        let mut big = sample_full_projection(false);
        big.cutoff_fee = 1_000;
        big.cutoff_vsize = 100; // 10 sat/vB
        big.included_tail_exceptions.clear();
        big.excluded_exceptions.clear();
        big.excluded_tail_exceptions.clear();
        big.included_exceptions =
            (0..2_400u64).map(|i| format!("{i:016x}")).collect();
        let idx = NextBlockIndex::new(big.clone());
        assert_eq!(idx.exc_bloom.as_deref().expect("bloom").len(), 4_096);
        assert_eq!(idx.exc_bloom_shift, 46);
        assert!(idx.has_any_exceptions);
        for probe in [0u64, 511, 1_999, 2_399] {
            let txid = format!("{:048x}{probe:016x}", 0u64);
            assert_eq!(
                idx.classify(&txid, Some(100), Some(100)),
                NextBlockStatus::LikelyIn { via_cpfp: true },
                "probe {probe} must hit 256K Bloom and included set"
            );
        }
        let miss_txid = format!("{:048x}{:016x}", 0u64, 999_999u64);
        assert_eq!(
            idx.classify(&miss_txid, Some(100), Some(100)),
            NextBlockStatus::LaterBlock {
                blocked_by_parent: false
            }
        );

        // Smaller projection (<= 2,048 hex exceptions) stays compact at 64K bits (1,024 words).
        let mut small = sample_full_projection(false);
        small.included_tail_exceptions.clear();
        small.excluded_exceptions.clear();
        small.excluded_tail_exceptions.clear();
        small.included_exceptions = vec![format!("{:016x}", 42u64)];
        let small_idx = NextBlockIndex::new(small);
        assert_eq!(small_idx.exc_bloom.as_deref().expect("bloom").len(), 1_024);
        assert_eq!(small_idx.exc_bloom_shift, 48);

        // `to_hud_summary` pre-resolves contested_through_block and preserves metrics.
        let mut contested = sample_full_projection(true);
        contested.cutoff_fee = 200;
        contested.cutoff_vsize = 100;
        contested.contested_through_block = 0; // legacy zero -> resolved from upcoming
        contested.upcoming_blocks = vec![ProjectedBlockSummary {
            block_offset: 2,
            is_full_block: true,
            cutoff_fee: 200,
            cutoff_vsize: 100,
            cutoff_contested: true,
            contested_through_block: 0,
            contested_dominant_block: 0,
            tied_at_cutoff_count: 500,
            tied_slots_remaining_vb: 400_000,
            tx_count: 2_200,
            vbytes: 998_000,
            weight: 3_992_000,
            total_fees: 1_996_000,
            median_fee_rate_x100: 200,
            cpfp_rescued_count: 5,
            included_exceptions: vec!["00000000000000aa".to_string()],
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
        }];
        let hud = contested.to_hud_summary();
        assert_eq!(hud.contested_through_block, 2);
        assert_eq!(hud.upcoming_blocks.len(), 1);
        assert_eq!(hud.upcoming_blocks[0].block_offset, 2);
        assert_eq!(hud.upcoming_blocks[0].tx_count, 2_200);

        // `same_classification_rules` + `refresh_metadata_in_place`
        let mut idx_a = NextBlockIndex::new(contested.clone());
        let mut meta_only = contested.clone();
        meta_only.generation += 1;
        meta_only.computed_at += 5;
        meta_only.projected_tx_count += 42;
        meta_only.recent_match_bps = Some(9_820);
        assert!(idx_a.same_classification_rules(&meta_only));
        idx_a.refresh_metadata_in_place(&meta_only);
        assert_eq!(idx_a.projection().generation, meta_only.generation);
        assert_eq!(
            idx_a.projection().projected_tx_count,
            meta_only.projected_tx_count
        );
        assert_eq!(idx_a.projection().recent_match_bps, Some(9_820));

        // Changing cutoff or exception set must return false for `same_classification_rules`.
        let mut cutoff_changed = meta_only.clone();
        cutoff_changed.cutoff_fee += 10;
        assert!(!idx_a.same_classification_rules(&cutoff_changed));

        let mut exc_changed = meta_only;
        exc_changed
            .included_exceptions
            .push("00000000000000ff".to_string());
        assert!(!idx_a.same_classification_rules(&exc_changed));
    }
}
