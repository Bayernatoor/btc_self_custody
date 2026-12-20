//! Empirical rolling accuracy tracker comparing pre-block projections
//! against actual mined blocks (`BlockMatchTracker`).

use std::collections::{HashSet, VecDeque};

use serde::Serialize;

use super::MAX_MATCH_HISTORY;

/// Empirical match record for one real mined block scored against the server's
/// last pre-block projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BlockMatchSample {
    pub hash: String,
    pub height: u64,
    /// Mined non-coinbase transactions that were present in our mempool before
    /// the block arrived.
    pub mined_known: u32,
    /// Mined non-coinbase transactions absent from our mempool (OOB or
    /// last-second propagation).
    pub mined_unknown: u32,
    /// Subset of `mined_known` present in our exact projected Block 1 set.
    pub matched_exact: u32,
    /// Subset of `mined_known` present in projected Block 1 OR the honest
    /// `ContestedAtFloor` cutoff tier.
    pub matched_with_floor: u32,
    /// `matched_with_floor * 10_000 / mined_known`.
    pub match_bps: u16,
    /// `matched_exact * 10_000 / mined_known`.
    pub exact_match_bps: u16,
}

/// Summary of Heartbeat's next-block projection engine exposed in `/ops` and
/// Prometheus `/metrics`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ProjectionOpsSummary {
    pub ready: bool,
    pub package_aware: bool,
    pub dag_nodes: usize,
    pub dag_edges: usize,
    pub last_build_ms: u64,
    pub projected_tx_count: u32,
    pub projected_vbytes: u32,
    pub cutoff_sat_per_vb_x100: u32,
    pub cutoff_contested: bool,
    pub included_exceptions: usize,
    pub excluded_exceptions: usize,
    pub rolling_match_bps: Option<u16>,
    pub rolling_exact_match_bps: Option<u16>,
    pub rolling_blocks: u8,
    pub last_block_height: Option<u64>,
    pub last_block_match_bps: Option<u16>,
}

/// Rolling 12-block empirical accuracy tracker comparing pre-block projections
/// against actual mined `BlockInclusion` txids.
#[derive(Clone, Debug, Default)]
pub struct BlockMatchTracker {
    samples: VecDeque<BlockMatchSample>,
}

impl BlockMatchTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Score a newly mined block (`mined_txids`, with coinbase at index 0)
    /// against the pre-block mempool membership and projection.
    pub fn record_block<F>(
        &mut self,
        hash: &str,
        height: u64,
        mined_txids: &[String],
        in_mempool: F,
        pre_block_included: &HashSet<String>,
        pre_block_contested_floor: &HashSet<String>,
    ) -> Option<BlockMatchSample>
    where
        F: Fn(&str) -> bool,
    {
        // Skip coinbase (`mined_txids[0]`) and empty blocks.
        if mined_txids.len() <= 1 || pre_block_included.is_empty() {
            return None;
        }
        // Ignore duplicate hash or active-height reports (reorged blocks are
        // revoked first via `revoke_block` before the canonical replacement lands).
        if self
            .samples
            .iter()
            .any(|s| s.hash == hash || s.height == height)
        {
            return None;
        }

        let mut mined_known: u32 = 0;
        let mut mined_unknown: u32 = 0;
        let mut matched_exact: u32 = 0;
        let mut matched_with_floor: u32 = 0;

        for txid in mined_txids.iter().skip(1) {
            if !in_mempool(txid) {
                mined_unknown = mined_unknown.saturating_add(1);
                continue;
            }
            mined_known = mined_known.saturating_add(1);
            let exact = pre_block_included.contains(txid);
            if exact {
                matched_exact = matched_exact.saturating_add(1);
                matched_with_floor = matched_with_floor.saturating_add(1);
            } else if pre_block_contested_floor.contains(txid) {
                matched_with_floor = matched_with_floor.saturating_add(1);
            }
        }

        if mined_known == 0 {
            return None;
        }

        let match_bps = ((u64::from(matched_with_floor) * 10_000
            + u64::from(mined_known) / 2)
            / u64::from(mined_known))
        .min(10_000) as u16;
        let exact_match_bps = ((u64::from(matched_exact) * 10_000
            + u64::from(mined_known) / 2)
            / u64::from(mined_known))
        .min(10_000) as u16;

        let sample = BlockMatchSample {
            hash: hash.to_string(),
            height,
            mined_known,
            mined_unknown,
            matched_exact,
            matched_with_floor,
            match_bps,
            exact_match_bps,
        };
        self.samples.push_back(sample.clone());
        while self.samples.len() > MAX_MATCH_HISTORY {
            self.samples.pop_front();
        }
        Some(sample)
    }

    /// Retract a previously scored block by hash when a chain reorg disconnects it
    /// so the canonical replacement at the same height can be scored cleanly.
    pub fn revoke_block(&mut self, hash: &str) -> bool {
        let before = self.samples.len();
        self.samples.retain(|s| s.hash != hash);
        self.samples.len() != before
    }

    /// Weighted rolling accuracy across all retained blocks:
    /// `(match_bps_including_contested_floor, exact_match_bps, block_count)`.
    pub fn rolling_summary(&self) -> (Option<u16>, Option<u16>, u8) {
        if self.samples.is_empty() {
            return (None, None, 0);
        }
        let mut total_known: u64 = 0;
        let mut total_floor: u64 = 0;
        let mut total_exact: u64 = 0;
        for s in &self.samples {
            total_known += u64::from(s.mined_known);
            total_floor += u64::from(s.matched_with_floor);
            total_exact += u64::from(s.matched_exact);
        }
        if total_known == 0 {
            return (None, None, 0);
        }
        let floor_bps = ((total_floor * 10_000 + total_known / 2) / total_known)
            .min(10_000) as u16;
        let exact_bps = ((total_exact * 10_000 + total_known / 2) / total_known)
            .min(10_000) as u16;
        (Some(floor_bps), Some(exact_bps), self.samples.len() as u8)
    }

    pub fn last_sample(&self) -> Option<&BlockMatchSample> {
        self.samples.back()
    }
}
