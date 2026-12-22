//! Server-side package-aware Bitcoin block template builder, mempool dependency
//! DAG, and empirical mined-block accuracy tracker.
//!
//! Pure SSR-only domain module with zero RPC, SQLite, Axum, or ZMQ coupling.
//! Designed behind [`TemplatePacker`] so v1 ships Bitcoin Core's greedy
//! ancestor-feerate algorithm (`GreedyAncestorPacker`, matching Core <= 30 and
//! over 99.5% of Core 31 packages) while v2 can drop in Core 31 Cluster Mempool
//! chunk linearization or multi-block projections (`max_blocks > 1`) without
//! touching `HeartbeatStore`, SSE wire types, WASM, or JS.

mod dag;
mod greedy;
mod match_tracker;
mod projection;
#[cfg(test)]
mod tests;

pub use dag::{DagNodeMeta, DagSnapshot, MempoolDag, StashedDagNode};
pub use greedy::GreedyAncestorPacker;
pub use match_tracker::{
    BlockMatchSample, BlockMatchTracker, ProjectionOpsSummary,
};
pub use projection::{build_next_block_projection, BuiltNextBlockProjection};
#[cfg(test)]
pub use tests::assert_client_parity;

/// Bitcoin consensus maximum block weight (4,000,000 WU).
pub const DEFAULT_BLOCK_MAX_WEIGHT: u32 = 4_000_000;

/// Bitcoin Core 29+ default `-blockreservedweight` (8,000 WU reserved for block
/// header, transaction count varint, and coinbase transaction).
pub const DEFAULT_BLOCK_RESERVED_WEIGHT: u32 = 8_000;

/// Default transaction weight budget for Block 1 (`3,992,000 WU` = `998,000 vB`).
pub const DEFAULT_TX_WEIGHT_BUDGET: u32 =
    DEFAULT_BLOCK_MAX_WEIGHT - DEFAULT_BLOCK_RESERVED_WEIGHT;

/// Maximum consecutive oversized candidates skipped near the end of a block
/// (matching Bitcoin Core's `MAX_CONSECUTIVE_FAILED` tail-packing cap).
pub const MAX_CONSECUTIVE_TAIL_SKIPS: usize = 50;

/// Safety cap per exception list (`included_exceptions`, `excluded_exceptions`)
/// so a pathological synthetic spam burst can never bloat SSE frames. Each entry
/// is a 16-hex-char suffix (~19 bytes in JSON); 16,384 covers even a full
/// 3.992 MWU block composed 100% of tiny CPFP peel-chain transactions (e.g.
/// 6k-8k live mainnet CPFP waves) with zero truncation and 100% chip/spotlight
/// parity.
pub const MAX_PROJECTION_EXCEPTIONS: usize = 16_384;

/// Safety cap per exception list on each upcoming block (`Block +2..=+4`) and
/// `later_parent_blocked_exceptions`. Matches [`MAX_PROJECTION_EXCEPTIONS`]
/// (`16,384`) because real mainnet CPFP peel-chain waves routinely place
/// 7,000-8,000 rescued transactions into a single 3.992 MWU upcoming block.
pub const MAX_UPCOMING_PROJECTION_EXCEPTIONS: usize = 16_384;

/// Maximum number of recently mined blocks retained by [`BlockMatchTracker`].
pub const MAX_MATCH_HISTORY: usize = 12;

/// Packing configuration shared by all [`TemplatePacker`] implementations.
#[derive(Clone, Copy, Debug)]
pub struct PackOptions {
    /// Number of sequential projected blocks to assemble (`1` in v1; `4+` in v2).
    pub max_blocks: usize,
    /// Transaction weight budget per block in weight units (`3,992,000 WU` default).
    pub block_weight_budget: u32,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            max_blocks: 1,
            block_weight_budget: DEFAULT_TX_WEIGHT_BUDGET,
        }
    }
}

/// Single assembled projected block in valid topological inclusion order.
#[derive(Clone, Debug)]
pub struct PackedBlock {
    pub block_index: usize,
    pub tx_indices: Vec<u32>,
    pub total_weight: u32,
    pub total_vbytes: u32,
    pub total_fees: u64,
    /// vSize-weighted median effective fee rate (`sat/vB * 100`) across the
    /// packed block (matches how miners and mempool.space measure block median
    /// fee rate so it stays monotonic with the clearing cutoff).
    pub median_fee_rate_x100: u32,
    /// Effective `(fee, vbytes)` of the package (or standalone tx) that
    /// admitted each `tx_indices[k]` into this block.
    pub tx_eff_rates: Vec<(u64, u32)>,
    /// Client-comparable `(fee, vsize)` of the last standalone transaction
    /// packed before the first tail-skip (the true clearing fee rate).
    pub marginal_standalone_rate: Option<(u64, u32)>,
    /// Client-comparable `(fee, vsize)` of the last standalone transaction
    /// packed while at least ~0.4% (`<= 16,000 WU`) block weight remained
    /// (prevents a single skipped giant consolidation tx from inflating
    /// standalone exceptions across hundreds of subsequent normal txs).
    pub body_standalone_rate: Option<(u64, u32)>,
    /// Lowest effective `(fee, vbytes)` of any standalone tx or package packed
    /// while at least `tail_guard_wu` weight remained (handles blocks whose
    /// lower half is filled by package chains below the last standalone tx).
    pub body_effective_rate: Option<(u64, u32)>,
    /// Effective `(fee, vsize)` of the last package or standalone entry packed
    /// before the first tail-skip (fallback when Block 1 is 100% packages).
    pub marginal_any_rate: Option<(u64, u32)>,
}

/// Full output of [`TemplatePacker::pack`].
#[derive(Clone, Debug)]
pub struct PackedTemplate {
    pub blocks: Vec<PackedBlock>,
}

/// Pluggable block-template strategy boundary.
///
/// v1 implements [`GreedyAncestorPacker`] (Bitcoin Core <= 30 ancestor-feerate
/// algorithm); v2 can plug in a Core 31 Cluster Mempool linearizer behind this
/// exact trait with zero store, wire, or UI changes.
pub trait TemplatePacker: Send + Sync {
    fn pack(&self, snapshot: &DagSnapshot, opts: PackOptions)
        -> PackedTemplate;
}
