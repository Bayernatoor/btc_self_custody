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
        fee_diff >= fee_thresh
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

/// Indexed wrapper around [`NextBlockProjection`] held by `HeartbeatMirror` so
/// per-tx lookups stay O(1) across 50k+ transactions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextBlockIndex {
    projection: NextBlockProjection,
    included_cpfp: HashSet<String>,
    included_tail: HashSet<String>,
    excluded_parent: HashSet<String>,
    excluded_tail: HashSet<String>,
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
        Self {
            projection,
            included_cpfp,
            included_tail,
            excluded_parent,
            excluded_tail,
        }
    }

    pub fn projection(&self) -> &NextBlockProjection {
        &self.projection
    }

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
}
