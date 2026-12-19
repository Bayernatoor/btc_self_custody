//! Mempool unconfirmed package (ancestor/descendant DAG) analysis, topological
//! SVG layout, and researcher export builders.
//!
//! Shared cleanly between `ssr` (server-side analysis in `api.rs`) and `hydrate`
//! (interactive Package Tree Inspector modal in `package_inspector.rs` / `heartbeat/`).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

/// Bitcoin Core's default mempool ancestor count limit (`-limitancestorcount`).
pub const CORE_DEFAULT_ANCESTOR_LIMIT: u64 = 25;
/// Bitcoin Core's default mempool descendant count limit (`-limitdescendantcount`).
pub const CORE_DEFAULT_DESCENDANT_LIMIT: u64 = 25;
/// Bitcoin Core's default ancestor/descendant package virtual size limit (`101 kvB`).
pub const CORE_DEFAULT_PACKAGE_VSIZE_LIMIT: u64 = 101_000;

/// Deterministic structural classification of an unconfirmed mempool package.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PackageShape {
    CpfpRescue,
    PeelChain,
    FanOutTree,
    Consolidation,
    ParentChildPair,
    #[default]
    ComplexDag,
}

impl PackageShape {
    /// Short badge text suitable for compact pills in the Pinned TX Panel and modal.
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::CpfpRescue => "CPFP Rescue",
            Self::PeelChain => "Peel Chain",
            Self::FanOutTree => "Fan-Out Tree",
            Self::Consolidation => "Multi-Parent Merge",
            Self::ParentChildPair => "Parent-Child Pair",
            Self::ComplexDag => "Package DAG",
        }
    }
}

/// Per-transaction metadata inside an unconfirmed mempool lineage tree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LineageNode {
    pub txid: String,
    /// Signed hop distance from the inspected root transaction:
    /// `< 0` for ancestors (`-1` direct parent, `-2` grandparent, ...),
    /// `0` for the inspected transaction itself,
    /// `> 0` for descendants (`+1` direct child, `+2` grandchild, ...).
    pub hop: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vsize: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_sats: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ancestor_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<u64>,
    #[serde(default)]
    pub in_degree: u16,
    #[serde(default)]
    pub out_degree: u16,
}

/// Unconfirmed mempool ancestor/descendant package & CPFP lineage returned by
/// `/api/stats/tx/{txid}` when a transaction has linked unconfirmed relatives.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TxLineage {
    #[serde(default)]
    pub parents: Vec<String>,
    #[serde(default)]
    pub children: Vec<String>,
    #[serde(default)]
    pub ancestors: Vec<String>,
    #[serde(default)]
    pub descendants: Vec<String>,
    #[serde(default)]
    pub edges: Vec<(String, String)>,
    #[serde(default)]
    pub ancestor_count: u64,
    #[serde(default)]
    pub ancestor_vsize: u64,
    #[serde(default)]
    pub ancestor_fee_sats: u64,
    #[serde(default)]
    pub ancestor_fee_rate: f64,
    #[serde(default)]
    pub effective_fee_rate: f64,
    #[serde(default)]
    pub cpfp_boosted: bool,
    #[serde(default)]
    pub paying_for_parent: bool,
    #[serde(default)]
    pub descendant_count: u64,
    #[serde(default)]
    pub descendant_vsize: u64,
    #[serde(default)]
    pub descendant_fee_sats: u64,
    /// Rich per-node metadata retained from the same `getmempoolentry` BFS walk.
    #[serde(default)]
    pub nodes: Vec<LineageNode>,
    #[serde(default)]
    pub shape: PackageShape,
    #[serde(default)]
    pub shape_label: String,
    #[serde(default)]
    pub shape_detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck_txid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck_fee_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub booster_txid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub booster_fee_rate: Option<f64>,
    /// True when Bitcoin Core reports more ancestors or descendants than fit
    /// inside the bounded walk (`MAX_SIDE_LOOKUPS` / `MAX_PER_SIDE`).
    #[serde(default)]
    pub truncated: bool,
}

impl TxLineage {
    /// Total observed nodes in the walked subgraph (at least 1 for the root tx).
    pub fn walked_node_count(&self) -> usize {
        if !self.nodes.is_empty() {
            return self.nodes.len();
        }
        1 + self.ancestors.len() + self.descendants.len()
    }

    /// Total package size reported by Bitcoin Core across ancestor + descendant sets
    /// (avoiding double-counting the root tx itself when both sides are present).
    pub fn total_reported_txs(&self) -> u64 {
        self.ancestor_count
            .saturating_add(self.descendant_count)
            .saturating_sub(1)
            .max(1)
    }

    /// Largest of ancestor or descendant package vbytes (for Core's 101 kvB limit).
    pub fn peak_package_vsize(&self) -> u64 {
        self.ancestor_vsize.max(self.descendant_vsize)
    }

    /// True when either Core's 25-tx count limit or 101 kvB size limit is getting tight.
    pub fn near_core_limit(&self) -> bool {
        self.ancestor_count >= 15
            || self.descendant_count >= 15
            || self.peak_package_vsize() >= 60_000
    }

    /// Optional fee-effect overlay pill label, orthogonal to structural `shape`.
    /// Returns `CPFP Boost · Nx` from a rescued parent's perspective, or
    /// `Paying for Parent` from a high-fee child's perspective.
    pub fn cpfp_badge_label(&self) -> Option<String> {
        if self.cpfp_boosted {
            let own_rate = self
                .nodes
                .iter()
                .find(|n| n.hop == 0)
                .and_then(|n| n.fee_rate)
                .filter(|&r| r > 0.0 && r.is_finite())
                .map(|r| {
                    if self.ancestor_count > 1 && self.ancestor_fee_rate > 0.0 {
                        r.min(self.ancestor_fee_rate)
                    } else {
                        r
                    }
                })
                .unwrap_or(self.ancestor_fee_rate);
            if own_rate > 0.0 {
                let mult = self.effective_fee_rate / own_rate;
                if mult >= 1.15 && mult.is_finite() {
                    return Some(format!("CPFP Boost \u{b7} {mult:.1}x"));
                }
            }
            return Some("CPFP Boost".to_string());
        }
        if self.paying_for_parent {
            return Some("Paying for Parent".to_string());
        }
        None
    }

    /// Return the per-node metadata list, synthesizing topological fallback nodes
    /// from `ancestors`/`descendants`/`edges` if an older cached response omitted `nodes`.
    pub fn effective_nodes(&self, root_txid: &str) -> Vec<LineageNode> {
        if !self.nodes.is_empty() {
            self.nodes.clone()
        } else {
            synthesize_fallback_nodes(root_txid, self)
        }
    }
}

/// Raw per-node observation collected during `fetch_mempool_lineage` before
/// hop depths, degrees, and structural classification are computed.
#[derive(Clone, Debug, Default)]
pub struct RawLineageNodeInfo {
    pub vsize: Option<u64>,
    pub fee_sats: Option<u64>,
    pub fee_rate: Option<f64>,
    pub ancestor_rate: Option<f64>,
    pub first_seen: Option<u64>,
}

/// Output of deterministic package topology and fee-dynamics classification.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineageAnalysis {
    pub nodes: Vec<LineageNode>,
    pub shape: PackageShape,
    pub shape_label: String,
    pub shape_detail: String,
    pub bottleneck_txid: Option<String>,
    pub bottleneck_fee_rate: Option<f64>,
    pub booster_txid: Option<String>,
    pub booster_fee_rate: Option<f64>,
    pub truncated: bool,
}

/// Round a fee rate to 2 decimal places while guarding non-finite inputs.
pub fn round_fee_rate(rate: f64) -> f64 {
    if !rate.is_finite() || rate < 0.0 {
        0.0
    } else {
        (rate * 100.0).round() / 100.0
    }
}

/// Format a fee rate cleanly for badges, table cells, and exports.
pub fn format_fee_rate_compact(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        "0.00 sat/vB".to_string()
    } else if rate < 1.0 {
        format!("{rate:.2} sat/vB")
    } else if rate < 100.0 {
        format!("{rate:.1} sat/vB")
    } else {
        format!("{:.0} sat/vB", rate.round())
    }
}

/// Short txid display (`abcd1234...ef56`), safe for arbitrary UTF-8 input.
pub fn short_txid(txid: &str) -> String {
    let char_count = txid.chars().count();
    if char_count <= 16 {
        txid.to_string()
    } else {
        let prefix: String = txid.chars().take(8).collect();
        let suffix: String = txid.chars().skip(char_count - 6).collect();
        format!("{prefix}\u{2026}{suffix}")
    }
}

/// Fee-rate tier hex color matching Heartbeat's canvas palette.
pub const fn fee_rate_tier_color(rate: Option<f64>) -> &'static str {
    match rate {
        None => "#64748b",
        Some(r) if r < 1.0 => "#2864a8",
        Some(r) if r < 3.0 => "#3b96c8",
        Some(r) if r < 8.0 => "#34b37a",
        Some(r) if r < 20.0 => "#e5b83b",
        Some(r) if r < 50.0 => "#f7931a",
        Some(_) => "#d94f6b",
    }
}

/// Compute signed hop depths, per-node degrees, structural shape classification,
/// and bottleneck / CPFP booster callouts from a walked mempool subgraph.
#[allow(clippy::too_many_arguments)]
pub fn analyze_lineage(
    root_txid: &str,
    ancestors: &[String],
    descendants: &[String],
    edges: &[(String, String)],
    node_info: &HashMap<String, RawLineageNodeInfo>,
    ancestor_count: u64,
    ancestor_vsize: u64,
    descendant_count: u64,
    descendant_vsize: u64,
    own_effective_rate: f64,
    effective_fee_rate: f64,
    cpfp_boosted: bool,
    paying_for_parent: bool,
) -> LineageAnalysis {
    // Build adjacency lists on the walked subgraph (parent -> children, child -> parents).
    let mut parents_of: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut children_of: HashMap<&str, Vec<&str>> = HashMap::new();
    for (p, c) in edges {
        parents_of.entry(c.as_str()).or_default().push(p.as_str());
        children_of.entry(p.as_str()).or_default().push(c.as_str());
    }

    // BFS shortest hop distance upward (negative) and downward (positive) from root,
    // followed by bounded longest-path relaxation so diamond edges (`P1 -> P2 -> root`
    // alongside `P1 -> root`) always flow strictly left-to-right (`hop[p] < hop[c]`).
    let mut hops: HashMap<&str, i32> = HashMap::new();
    hops.insert(root_txid, 0);

    let mut q_up: VecDeque<&str> = VecDeque::new();
    q_up.push_back(root_txid);
    while let Some(cur) = q_up.pop_front() {
        let cur_hop = hops[cur];
        if let Some(ps) = parents_of.get(cur) {
            for &p in ps {
                if !hops.contains_key(p) {
                    hops.insert(p, cur_hop - 1);
                    q_up.push_back(p);
                }
            }
        }
    }

    let mut q_down: VecDeque<&str> = VecDeque::new();
    q_down.push_back(root_txid);
    while let Some(cur) = q_down.pop_front() {
        let cur_hop = hops[cur];
        if let Some(cs) = children_of.get(cur) {
            for &c in cs {
                if !hops.contains_key(c) {
                    hops.insert(c, cur_hop + 1);
                    q_down.push_back(c);
                }
            }
        }
    }

    let max_relax = (ancestors.len() + descendants.len()).clamp(1, 128);
    for _ in 0..max_relax {
        let mut changed = false;
        for (p, c) in edges {
            if let (Some(&ph), Some(&ch)) =
                (hops.get(p.as_str()), hops.get(c.as_str()))
            {
                if ph < 0 && ch <= 0 && ph >= ch {
                    hops.insert(p.as_str(), ch - 1);
                    changed = true;
                } else if ph >= 0 && ch > 0 && ch <= ph {
                    hops.insert(c.as_str(), ph + 1);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Collect deterministic set of all nodes in the walked subgraph.
    let mut all_ids: Vec<String> =
        Vec::with_capacity(1 + ancestors.len() + descendants.len());
    let mut seen_ids: HashSet<&str> = HashSet::new();
    if seen_ids.insert(root_txid) {
        all_ids.push(root_txid.to_string());
    }
    for a in ancestors {
        if seen_ids.insert(a.as_str()) {
            all_ids.push(a.clone());
        }
    }
    for d in descendants {
        if seen_ids.insert(d.as_str()) {
            all_ids.push(d.clone());
        }
    }

    let mut nodes: Vec<LineageNode> = Vec::with_capacity(all_ids.len());
    let mut max_in_deg: u16 = 0;
    let mut max_out_deg: u16 = 0;
    for txid in all_ids {
        let hop = hops.get(txid.as_str()).copied().unwrap_or_else(|| {
            if ancestors.iter().any(|a| a == &txid) {
                -1
            } else {
                1
            }
        });
        let in_deg = parents_of
            .get(txid.as_str())
            .map(|v| v.len().min(u16::MAX as usize) as u16)
            .unwrap_or(0);
        let out_deg = children_of
            .get(txid.as_str())
            .map(|v| v.len().min(u16::MAX as usize) as u16)
            .unwrap_or(0);
        max_in_deg = max_in_deg.max(in_deg);
        max_out_deg = max_out_deg.max(out_deg);

        let info = node_info.get(&txid);
        nodes.push(LineageNode {
            txid,
            hop,
            vsize: info.and_then(|i| i.vsize),
            fee_sats: info.and_then(|i| i.fee_sats),
            fee_rate: info.and_then(|i| i.fee_rate).map(round_fee_rate),
            ancestor_rate: info
                .and_then(|i| i.ancestor_rate)
                .map(round_fee_rate),
            first_seen: info.and_then(|i| i.first_seen).filter(|&ts| ts > 0),
            in_degree: in_deg,
            out_degree: out_deg,
        });
    }

    // Sort topologically: ascending hop, then higher fee rate first, then txid.
    nodes.sort_by(|a, b| {
        a.hop
            .cmp(&b.hop)
            .then_with(|| {
                let ra = a.fee_rate.unwrap_or(-1.0);
                let rb = b.fee_rate.unwrap_or(-1.0);
                rb.total_cmp(&ra)
            })
            .then_with(|| a.txid.cmp(&b.txid))
    });

    // Identify lowest-fee ancestor (only flagged as a bottleneck when it
    // meaningfully drags below the selected transaction's own fee rate) and
    // highest-ancestor-rate descendant (CPFP booster).
    let root_own_rate = node_info
        .get(root_txid)
        .and_then(|i| i.fee_rate)
        .filter(|r| r.is_finite() && *r >= 0.0)
        .unwrap_or(effective_fee_rate);
    let mut lowest_anc: Option<(&str, f64)> = None;
    let mut booster: Option<(&str, f64)> = None;
    for n in &nodes {
        if n.hop < 0 {
            if let Some(rate) = n.fee_rate {
                if rate >= 0.0 && lowest_anc.is_none_or(|(_, best)| rate < best)
                {
                    lowest_anc = Some((n.txid.as_str(), rate));
                }
            }
        } else if n.hop > 0 {
            let boost_metric = n.ancestor_rate.or(n.fee_rate);
            if let Some(rate) = boost_metric {
                if rate > 0.0 && booster.is_none_or(|(_, best)| rate > best) {
                    booster = Some((n.txid.as_str(), rate));
                }
            }
        }
    }
    let bottleneck = lowest_anc.filter(|&(_, rate)| {
        rate < root_own_rate
            && (paying_for_parent
                || (rate < root_own_rate * 0.95
                    && (root_own_rate - rate) >= 0.05))
    });

    let total_reported = ancestor_count
        .saturating_add(descendant_count)
        .saturating_sub(1)
        .max(nodes.len() as u64);
    let truncated = ancestor_count as usize > 1 + ancestors.len()
        || descendant_count as usize > 1 + descendants.len();
    let pkg_vb = ancestor_vsize.max(descendant_vsize);

    // Classify purely by graph topology so fee dynamics (CPFP boost / paying
    // for parent) can render alongside Peel Chain, Fan-Out Tree, etc.
    let shape = if nodes.len() <= 2 && total_reported <= 2 {
        PackageShape::ParentChildPair
    } else if max_in_deg <= 1 && max_out_deg <= 1 {
        PackageShape::PeelChain
    } else if max_out_deg >= 2 && max_in_deg <= 1 {
        PackageShape::FanOutTree
    } else if max_in_deg >= 2 && max_out_deg <= 1 {
        PackageShape::Consolidation
    } else {
        PackageShape::ComplexDag
    };

    let shape_label = match shape {
        PackageShape::CpfpRescue => "CPFP Rescue".to_string(),
        PackageShape::PeelChain => {
            format!("Peel Chain ({total_reported} txs)")
        }
        PackageShape::FanOutTree => {
            format!("Fan-Out Tree (1 -> {max_out_deg})")
        }
        PackageShape::Consolidation => {
            format!("Multi-Parent Merge ({max_in_deg} -> 1)")
        }
        PackageShape::ParentChildPair => "Parent-Child Pair".to_string(),
        PackageShape::ComplexDag => {
            format!("Package DAG ({total_reported} txs)")
        }
    };

    let eff_str = format_fee_rate_compact(effective_fee_rate);
    let mut shape_detail = match shape {
        PackageShape::PeelChain => {
            let mut msg = format!(
                "Linear unconfirmed chain of {} transactions ({} vB package) where each hop spends the previous output.",
                total_reported,
                format_u64_commas(pkg_vb),
            );
            if ancestor_count >= 20 || descendant_count >= 20 {
                msg.push_str(" Approaching Bitcoin Core's default 25-tx package limit.");
            }
            msg
        }
        PackageShape::FanOutTree => format!(
            "Branching tree where one unconfirmed transaction fans out to {} parallel children ({} vB package).",
            max_out_deg,
            format_u64_commas(pkg_vb),
        ),
        PackageShape::Consolidation => format!(
            "Convergence package combining {} unconfirmed parent transactions into a single child ({} vB package).",
            max_in_deg,
            format_u64_commas(pkg_vb),
        ),
        PackageShape::ParentChildPair => format!(
            "Direct two-transaction unconfirmed link ({} vB combined) scoring at {} effective.",
            format_u64_commas(pkg_vb),
            eff_str,
        ),
        PackageShape::ComplexDag | PackageShape::CpfpRescue => format!(
            "Multi-branch unconfirmed package of {} transactions ({} vB) with both fan-out and convergence links.",
            total_reported,
            format_u64_commas(pkg_vb),
        ),
    };

    if cpfp_boosted {
        let mult_txt = if own_effective_rate > 0.0 {
            let mult = effective_fee_rate / own_effective_rate;
            if mult >= 1.15 && mult.is_finite() {
                format!("{mult:.1}x ")
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let fee_note = if let Some((b_tx, b_rate)) = booster {
            format!(
                " Child {} ({} ancestor rate) lifts this transaction {}to {} effective via CPFP.",
                short_txid(b_tx),
                format_fee_rate_compact(b_rate),
                mult_txt,
                eff_str,
            )
        } else {
            format!(
                " A higher-fee descendant lifts this transaction {}to {} effective via CPFP.",
                mult_txt, eff_str,
            )
        };
        shape_detail.push_str(&fee_note);
    } else if paying_for_parent {
        let fee_note = if let Some((bn_tx, bn_rate)) = bottleneck {
            format!(
                " This transaction pays for lower-fee parent {} ({}), bringing the combined ancestor package to {}.",
                short_txid(bn_tx),
                format_fee_rate_compact(bn_rate),
                eff_str,
            )
        } else {
            format!(
                " This transaction spends a lower-fee unconfirmed parent, pulling its combined ancestor rate to {}.",
                eff_str,
            )
        };
        shape_detail.push_str(&fee_note);
    }

    let bottleneck_txid = bottleneck.map(|(id, _)| id.to_string());
    let bottleneck_fee_rate = bottleneck.map(|(_, r)| round_fee_rate(r));
    let booster_txid = if cpfp_boosted {
        booster.map(|(id, _)| id.to_string())
    } else {
        None
    };
    let booster_fee_rate = if cpfp_boosted {
        booster.map(|(_, r)| round_fee_rate(r))
    } else {
        None
    };

    LineageAnalysis {
        nodes,
        shape,
        shape_label,
        shape_detail,
        bottleneck_txid,
        bottleneck_fee_rate,
        booster_txid,
        booster_fee_rate,
        truncated,
    }
}

/// Human-readable role tag for a transaction inside the hop table and exports.
pub fn node_role_label(
    node: &LineageNode,
    root_txid: &str,
    parents: &[String],
    children: &[String],
    bottleneck: Option<&str>,
    booster: Option<&str>,
) -> String {
    if node.txid == root_txid {
        if node.in_degree == 0 && node.out_degree > 0 {
            return "Selected TX (chain root)".to_string();
        } else if node.out_degree == 0 && node.in_degree > 0 {
            return "Selected TX (leaf)".to_string();
        }
        return "Selected TX".to_string();
    }
    if booster == Some(node.txid.as_str()) {
        return "CPFP booster".to_string();
    }
    if bottleneck == Some(node.txid.as_str()) && node.hop < 0 {
        return if node.in_degree == 0 {
            "Chain root (lowest fee)".to_string()
        } else {
            "Bottleneck ancestor".to_string()
        };
    }
    if parents.iter().any(|p| p == &node.txid) {
        return if node.in_degree == 0 {
            "Direct parent (root)".to_string()
        } else {
            "Direct parent".to_string()
        };
    }
    if children.iter().any(|c| c == &node.txid) {
        return if node.out_degree == 0 {
            "Direct child (leaf)".to_string()
        } else {
            "Direct child".to_string()
        };
    }
    if node.hop < 0 {
        if node.in_degree == 0 {
            "Chain root".to_string()
        } else {
            "Ancestor".to_string()
        }
    } else if node.out_degree == 0 {
        "Descendant leaf".to_string()
    } else {
        "Descendant".to_string()
    }
}

// ---------------------------------------------------------------------------
// Layered topological SVG DAG layout (pure Rust, zero JS dependencies)
// ---------------------------------------------------------------------------

/// Positioned node box inside the layered topological SVG.
#[derive(Clone, Debug, PartialEq)]
pub struct DagNodeBox {
    pub txid: String,
    pub short_id: String,
    pub hop: i32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub fee_rate_label: String,
    pub vsize_label: String,
    pub tier_color: &'static str,
    pub is_root: bool,
    pub is_bottleneck: bool,
    pub is_booster: bool,
}

/// Directed cubic Bezier edge connecting a parent box to a child box.
#[derive(Clone, Debug, PartialEq)]
pub struct DagEdgePath {
    pub parent: String,
    pub child: String,
    pub d: String,
    pub is_ancestor_side: bool,
}

/// Hop column header label positioned above each DAG layer.
#[derive(Clone, Debug, PartialEq)]
pub struct DagColumnHeader {
    pub hop: i32,
    pub label: String,
    pub cx: f64,
}

/// Dashed edge cap shown when Bitcoin Core reports more ancestors or
/// descendants than fit in the bounded RPC walk.
#[derive(Clone, Debug, PartialEq)]
pub struct DagTruncationStub {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub count: u64,
    pub is_ancestor_side: bool,
    pub edge_d: String,
}

/// Complete pure-Rust SVG layout for an unconfirmed mempool package DAG.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DagLayout {
    pub width: f64,
    pub height: f64,
    pub columns: Vec<DagColumnHeader>,
    pub nodes: Vec<DagNodeBox>,
    pub edges: Vec<DagEdgePath>,
    pub left_stub: Option<DagTruncationStub>,
    pub right_stub: Option<DagTruncationStub>,
}

/// Compute a clean left-to-right layered topological SVG layout ordered by hop.
pub fn build_dag_layout(root_txid: &str, lineage: &TxLineage) -> DagLayout {
    const NODE_W: f64 = 172.0;
    const NODE_H: f64 = 48.0;
    const COL_GAP: f64 = 46.0;
    const ROW_GAP: f64 = 14.0;
    const STUB_W: f64 = 110.0;
    const STUB_H: f64 = 40.0;
    const STUB_GAP: f64 = 34.0;
    const PAD_X: f64 = 20.0;
    const PAD_TOP: f64 = 34.0;
    const PAD_BOTTOM: f64 = 18.0;

    // Fall back gracefully if a payload lacks `nodes` (e.g. older cached JSON).
    let fallback_nodes: Vec<LineageNode>;
    let source_nodes: &[LineageNode] = if !lineage.nodes.is_empty() {
        &lineage.nodes
    } else {
        fallback_nodes = synthesize_fallback_nodes(root_txid, lineage);
        &fallback_nodes
    };

    let mut by_hop: BTreeMap<i32, Vec<&LineageNode>> = BTreeMap::new();
    for n in source_nodes {
        by_hop.entry(n.hop).or_default().push(n);
    }
    if by_hop.is_empty() {
        return DagLayout {
            width: 320.0,
            height: 120.0,
            ..Default::default()
        };
    }

    let walked_anc = source_nodes.iter().filter(|n| n.hop < 0).count() as u64;
    let walked_desc = source_nodes.iter().filter(|n| n.hop > 0).count() as u64;
    let hidden_anc = lineage
        .ancestor_count
        .saturating_sub(1)
        .saturating_sub(walked_anc);
    let hidden_desc = lineage
        .descendant_count
        .saturating_sub(1)
        .saturating_sub(walked_desc);

    let max_rows = by_hop.values().map(Vec::len).max().unwrap_or(1);
    let col_count = by_hop.len();
    let max_col_h = max_rows as f64 * NODE_H
        + (max_rows.saturating_sub(1)) as f64 * ROW_GAP;
    let left_offset = if hidden_anc > 0 {
        STUB_W + STUB_GAP
    } else {
        0.0
    };
    let right_extra = if hidden_desc > 0 {
        STUB_GAP + STUB_W
    } else {
        0.0
    };
    let cols_width = col_count as f64 * NODE_W
        + col_count.saturating_sub(1) as f64 * COL_GAP;
    let width = PAD_X * 2.0 + left_offset + cols_width + right_extra;
    let height = (PAD_TOP + max_col_h + PAD_BOTTOM).max(110.0);

    let mut columns = Vec::with_capacity(col_count);
    let mut boxes = Vec::with_capacity(source_nodes.len());
    let mut pos_by_txid: HashMap<&str, (f64, f64, i32)> =
        HashMap::with_capacity(source_nodes.len());

    let bottleneck = lineage.bottleneck_txid.as_deref();
    let booster = lineage.booster_txid.as_deref();

    for (col_idx, (&hop, col_nodes)) in by_hop.iter().enumerate() {
        let x = PAD_X + left_offset + col_idx as f64 * (NODE_W + COL_GAP);
        let label = if hop == 0 {
            "THIS TX".to_string()
        } else if hop > 0 {
            format!("+{hop}")
        } else {
            format!("{hop}")
        };
        columns.push(DagColumnHeader {
            hop,
            label,
            cx: x + NODE_W * 0.5,
        });

        let col_h = col_nodes.len() as f64 * NODE_H
            + col_nodes.len().saturating_sub(1) as f64 * ROW_GAP;
        let start_y = PAD_TOP + (max_col_h - col_h) * 0.5;

        for (row_idx, n) in col_nodes.iter().enumerate() {
            let y = start_y + row_idx as f64 * (NODE_H + ROW_GAP);
            pos_by_txid.insert(n.txid.as_str(), (x, y, n.hop));
            let fee_rate_label = n
                .fee_rate
                .map(format_fee_rate_compact)
                .unwrap_or_else(|| "-- sat/vB".to_string());
            let vsize_label = n
                .vsize
                .map(|v| format!("{} vB", format_u64_commas(v)))
                .unwrap_or_else(|| "-- vB".to_string());
            boxes.push(DagNodeBox {
                txid: n.txid.clone(),
                short_id: short_txid(&n.txid),
                hop: n.hop,
                x,
                y,
                w: NODE_W,
                h: NODE_H,
                fee_rate_label,
                vsize_label,
                tier_color: fee_rate_tier_color(n.fee_rate),
                is_root: n.txid == root_txid,
                is_bottleneck: bottleneck == Some(n.txid.as_str()),
                is_booster: booster == Some(n.txid.as_str()),
            });
        }
    }

    let mid_y = PAD_TOP + max_col_h * 0.5;
    let left_stub = (hidden_anc > 0).then(|| {
        let sx = PAD_X;
        let sy = mid_y - STUB_H * 0.5;
        let x1 = sx + STUB_W;
        let x2 = PAD_X + left_offset;
        DagTruncationStub {
            x: sx,
            y: sy,
            w: STUB_W,
            h: STUB_H,
            count: hidden_anc,
            is_ancestor_side: true,
            edge_d: format!("M {x1:.1} {mid_y:.1} L {x2:.1} {mid_y:.1}"),
        }
    });
    let right_stub = (hidden_desc > 0).then(|| {
        let last_col_right = PAD_X + left_offset + cols_width;
        let sx = last_col_right + STUB_GAP;
        let sy = mid_y - STUB_H * 0.5;
        DagTruncationStub {
            x: sx,
            y: sy,
            w: STUB_W,
            h: STUB_H,
            count: hidden_desc,
            is_ancestor_side: false,
            edge_d: format!(
                "M {last_col_right:.1} {mid_y:.1} L {sx:.1} {mid_y:.1}"
            ),
        }
    });

    let mut edges = Vec::with_capacity(lineage.edges.len());
    for (p, c) in &lineage.edges {
        let (Some(&(px, py, phop)), Some(&(cx, cy, chop))) =
            (pos_by_txid.get(p.as_str()), pos_by_txid.get(c.as_str()))
        else {
            continue;
        };
        let x1 = px + NODE_W;
        let y1 = py + NODE_H * 0.5;
        let x2 = cx;
        let y2 = cy + NODE_H * 0.5;
        let d = if (px - cx).abs() < 1.0 {
            // Same-column fallback edge: bow gently out to the right of both boxes.
            let mid_x = x1 + 28.0;
            let right_x = cx + NODE_W;
            format!(
                "M {x1:.1} {y1:.1} C {mid_x:.1} {y1:.1}, {mid_x:.1} {y2:.1}, {right_x:.1} {y2:.1}"
            )
        } else {
            let span = (x2 - x1).abs();
            let ctrl = (span * 0.45).max(18.0);
            let cx1 = x1 + ctrl;
            let cx2 = x2 - ctrl;
            format!(
                "M {x1:.1} {y1:.1} C {cx1:.1} {y1:.1}, {cx2:.1} {y2:.1}, {x2:.1} {y2:.1}"
            )
        };
        edges.push(DagEdgePath {
            parent: p.clone(),
            child: c.clone(),
            d,
            is_ancestor_side: phop < 0 && chop <= 0,
        });
    }

    DagLayout {
        width,
        height,
        columns,
        nodes: boxes,
        edges,
        left_stub,
        right_stub,
    }
}

fn synthesize_fallback_nodes(
    root_txid: &str,
    lineage: &TxLineage,
) -> Vec<LineageNode> {
    let info = HashMap::new();
    analyze_lineage(
        root_txid,
        &lineage.ancestors,
        &lineage.descendants,
        &lineage.edges,
        &info,
        lineage.ancestor_count,
        lineage.ancestor_vsize,
        lineage.descendant_count,
        lineage.descendant_vsize,
        lineage.ancestor_fee_rate,
        lineage.effective_fee_rate,
        lineage.cpfp_boosted,
        lineage.paying_for_parent,
    )
    .nodes
}

// ---------------------------------------------------------------------------
// Researcher Export Builders (JSON, CSV, Graphviz DOT, Mermaid)
// ---------------------------------------------------------------------------

/// Export the package graph as structured pretty-printed JSON.
pub fn export_lineage_json(root_txid: &str, lineage: &TxLineage) -> String {
    let nodes = if !lineage.nodes.is_empty() {
        lineage.nodes.clone()
    } else {
        synthesize_fallback_nodes(root_txid, lineage)
    };
    let doc = serde_json::json!({
        "root_txid": root_txid,
        "shape": lineage.shape,
        "shape_label": lineage.shape_label,
        "shape_detail": lineage.shape_detail,
        "truncated": lineage.truncated,
        "summary": {
            "ancestor_count": lineage.ancestor_count,
            "ancestor_vsize": lineage.ancestor_vsize,
            "ancestor_fee_sats": lineage.ancestor_fee_sats,
            "ancestor_fee_rate_sat_vb": lineage.ancestor_fee_rate,
            "descendant_count": lineage.descendant_count,
            "descendant_vsize": lineage.descendant_vsize,
            "descendant_fee_sats": lineage.descendant_fee_sats,
            "effective_fee_rate_sat_vb": lineage.effective_fee_rate,
            "cpfp_boosted": lineage.cpfp_boosted,
            "paying_for_parent": lineage.paying_for_parent,
            "bottleneck_txid": lineage.bottleneck_txid,
            "bottleneck_fee_rate_sat_vb": lineage.bottleneck_fee_rate,
            "booster_txid": lineage.booster_txid,
            "booster_fee_rate_sat_vb": lineage.booster_fee_rate,
        },
        "core_limits": {
            "ancestor_count_limit": CORE_DEFAULT_ANCESTOR_LIMIT,
            "descendant_count_limit": CORE_DEFAULT_DESCENDANT_LIMIT,
            "package_vsize_limit_vb": CORE_DEFAULT_PACKAGE_VSIZE_LIMIT,
        },
        "nodes": nodes,
        "edges": lineage.edges,
    });
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".to_string())
}

fn csv_escape(field: &str) -> String {
    if field.contains(',')
        || field.contains('"')
        || field.contains('\n')
        || field.contains('\r')
    {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Export the package as a flat RFC-4180 CSV table for Excel / Python pandas.
pub fn export_lineage_csv(root_txid: &str, lineage: &TxLineage) -> String {
    let nodes = if !lineage.nodes.is_empty() {
        lineage.nodes.clone()
    } else {
        synthesize_fallback_nodes(root_txid, lineage)
    };
    let mut parents_map: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut children_map: HashMap<&str, Vec<&str>> = HashMap::new();
    for (p, c) in &lineage.edges {
        parents_map.entry(c.as_str()).or_default().push(p.as_str());
        children_map.entry(p.as_str()).or_default().push(c.as_str());
    }

    let mut out = String::from(
        "hop,txid,role,fee_sats,vsize,fee_rate_sat_vb,ancestor_rate_sat_vb,first_seen_unix,in_degree,out_degree,parents,children\n",
    );
    let bottleneck = lineage.bottleneck_txid.as_deref();
    let booster = lineage.booster_txid.as_deref();
    for n in &nodes {
        let role = node_role_label(
            n,
            root_txid,
            &lineage.parents,
            &lineage.children,
            bottleneck,
            booster,
        );
        let fee = n.fee_sats.map(|v| v.to_string()).unwrap_or_default();
        let vs = n.vsize.map(|v| v.to_string()).unwrap_or_default();
        let fr = n.fee_rate.map(|v| format!("{v:.2}")).unwrap_or_default();
        let ar = n
            .ancestor_rate
            .map(|v| format!("{v:.2}"))
            .unwrap_or_default();
        let fs = n.first_seen.map(|v| v.to_string()).unwrap_or_default();
        let ps = parents_map
            .get(n.txid.as_str())
            .map(|v| v.join(";"))
            .unwrap_or_default();
        let cs = children_map
            .get(n.txid.as_str())
            .map(|v| v.join(";"))
            .unwrap_or_default();
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{}\n",
            n.hop,
            csv_escape(&n.txid),
            csv_escape(&role),
            fee,
            vs,
            fr,
            ar,
            fs,
            n.in_degree,
            n.out_degree,
            csv_escape(&ps),
            csv_escape(&cs),
        ));
    }
    out
}

fn dot_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Export the package graph in Graphviz DOT format (`digraph mempool_package`).
pub fn export_lineage_dot(root_txid: &str, lineage: &TxLineage) -> String {
    let nodes = if !lineage.nodes.is_empty() {
        lineage.nodes.clone()
    } else {
        synthesize_fallback_nodes(root_txid, lineage)
    };
    let mut out = String::from(
        "digraph mempool_package {\n  rankdir=LR;\n  node [shape=box, style=\"rounded,filled\", fontname=\"monospace\", fontsize=10, fontcolor=\"#ffffff\"];\n  edge [color=\"#6897b8\"];\n",
    );
    let mut by_hop: BTreeMap<i32, Vec<&LineageNode>> = BTreeMap::new();
    for n in &nodes {
        by_hop.entry(n.hop).or_default().push(n);
        let rate_txt = n
            .fee_rate
            .map(format_fee_rate_compact)
            .unwrap_or_else(|| "-- sat/vB".to_string());
        let vs_txt = n
            .vsize
            .map(|v| format!("{v} vB"))
            .unwrap_or_else(|| "-- vB".to_string());
        let fill = if n.txid == root_txid {
            "#b45309"
        } else if n.hop < 0 {
            "#0c4a6e"
        } else {
            "#065f46"
        };
        let border = if n.txid == root_txid {
            "#f7931a"
        } else if n.hop < 0 {
            "#3b96c8"
        } else {
            "#34b37a"
        };
        let hop_tag = if n.hop > 0 {
            format!("+{}", n.hop)
        } else {
            format!("{}", n.hop)
        };
        let line1 =
            dot_escape(&format!("[{}] {}", hop_tag, short_txid(&n.txid)));
        let line2 = dot_escape(&format!("{rate_txt} | {vs_txt}"));
        out.push_str(&format!(
            "  \"{}\" [label=\"{line1}\\n{line2}\", fillcolor=\"{}\", color=\"{}\"];\n",
            dot_escape(&n.txid),
            fill,
            border,
        ));
    }
    for col in by_hop.values() {
        if col.len() > 1 {
            out.push_str("  { rank=same;");
            for n in col {
                out.push_str(&format!(" \"{}\";", dot_escape(&n.txid)));
            }
            out.push_str(" }\n");
        }
    }
    for (p, c) in &lineage.edges {
        out.push_str(&format!(
            "  \"{}\" -> \"{}\";\n",
            dot_escape(p),
            dot_escape(c),
        ));
    }
    out.push_str("}\n");
    out
}

/// Export the package graph as a Mermaid `flowchart LR` snippet for Markdown docs.
pub fn export_lineage_mermaid(root_txid: &str, lineage: &TxLineage) -> String {
    let nodes = if !lineage.nodes.is_empty() {
        lineage.nodes.clone()
    } else {
        synthesize_fallback_nodes(root_txid, lineage)
    };
    let mut id_map: HashMap<&str, String> = HashMap::with_capacity(nodes.len());
    let mut out = String::from("flowchart LR\n");
    for (i, n) in nodes.iter().enumerate() {
        let mid = format!("tx{i}");
        id_map.insert(n.txid.as_str(), mid.clone());
        let hop_tag = if n.hop > 0 {
            format!("+{}", n.hop)
        } else {
            format!("{}", n.hop)
        };
        let rate_txt = n
            .fee_rate
            .map(format_fee_rate_compact)
            .unwrap_or_else(|| "-- sat/vB".to_string());
        let label = format!("[{hop_tag}] {} ({rate_txt})", short_txid(&n.txid))
            .replace('"', "'");
        let cls = if n.txid == root_txid {
            ":::selected"
        } else if n.hop < 0 {
            ":::ancestor"
        } else {
            ":::descendant"
        };
        out.push_str(&format!("  {mid}[\"{label}\"]{cls}\n"));
    }
    for (p, c) in &lineage.edges {
        if let (Some(pid), Some(cid)) =
            (id_map.get(p.as_str()), id_map.get(c.as_str()))
        {
            out.push_str(&format!("  {pid} --> {cid}\n"));
        }
    }
    out.push_str(
        "  classDef selected fill:#b45309,stroke:#f7931a,color:#fff\n  classDef ancestor fill:#0c4a6e,stroke:#6897b8,color:#fff\n  classDef descendant fill:#065f46,stroke:#6eaa8b,color:#fff\n",
    );
    out
}

fn format_u64_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_id(seed: u8) -> String {
        format!("{seed:02x}").repeat(32)
    }

    fn info(vsize: u64, fee_sats: u64, anc_rate: f64) -> RawLineageNodeInfo {
        RawLineageNodeInfo {
            vsize: Some(vsize),
            fee_sats: Some(fee_sats),
            fee_rate: Some(fee_sats as f64 / vsize as f64),
            ancestor_rate: Some(anc_rate),
            first_seen: Some(1_700_000_000 + vsize),
        }
    }

    #[test]
    fn linear_peel_chain_computes_exact_signed_hops_and_shape() {
        let a2 = hex_id(1);
        let a1 = hex_id(2);
        let root = hex_id(3);
        let c1 = hex_id(4);
        let edges = vec![
            (a2.clone(), a1.clone()),
            (a1.clone(), root.clone()),
            (root.clone(), c1.clone()),
        ];
        let mut map = HashMap::new();
        map.insert(a2.clone(), info(140, 140, 1.0));
        map.insert(a1.clone(), info(140, 140, 1.0));
        map.insert(root.clone(), info(140, 140, 1.0));
        map.insert(c1.clone(), info(140, 140, 1.0));

        let res = analyze_lineage(
            &root,
            &[a1.clone(), a2.clone()],
            std::slice::from_ref(&c1),
            &edges,
            &map,
            3,
            420,
            2,
            280,
            1.0,
            1.0,
            false,
            false,
        );

        assert_eq!(res.shape, PackageShape::PeelChain);
        assert_eq!(res.shape_label, "Peel Chain (4 txs)");
        let hop_map: HashMap<&str, i32> =
            res.nodes.iter().map(|n| (n.txid.as_str(), n.hop)).collect();
        assert_eq!(hop_map[a2.as_str()], -2);
        assert_eq!(hop_map[a1.as_str()], -1);
        assert_eq!(hop_map[root.as_str()], 0);
        assert_eq!(hop_map[c1.as_str()], 1);
        assert!(!res.truncated);
    }

    #[test]
    fn cpfp_rescue_identifies_booster_and_multiplier() {
        let root = hex_id(0x10);
        let child = hex_id(0x11);
        let edges = vec![(root.clone(), child.clone())];
        let mut map = HashMap::new();
        map.insert(root.clone(), info(200, 200, 1.0));
        map.insert(child.clone(), info(200, 1_800, 5.0));

        let res = analyze_lineage(
            &root,
            &[],
            std::slice::from_ref(&child),
            &edges,
            &map,
            1,
            200,
            2,
            400,
            1.0,
            5.0,
            true,
            false,
        );

        assert_eq!(res.shape, PackageShape::ParentChildPair);
        assert_eq!(res.shape_label, "Parent-Child Pair");
        assert!(res.shape_detail.contains("5.0x"));
        assert!(res.shape_detail.contains("CPFP"));
        assert_eq!(res.booster_txid.as_deref(), Some(child.as_str()));
        assert_eq!(res.booster_fee_rate, Some(5.0));

        let lineage = TxLineage {
            children: vec![child.clone()],
            descendants: vec![child],
            edges,
            ancestor_count: 1,
            ancestor_vsize: 200,
            ancestor_fee_rate: 1.0,
            effective_fee_rate: 5.0,
            cpfp_boosted: true,
            descendant_count: 2,
            descendant_vsize: 400,
            nodes: res.nodes,
            shape: res.shape,
            shape_label: res.shape_label,
            shape_detail: res.shape_detail,
            booster_txid: res.booster_txid,
            booster_fee_rate: res.booster_fee_rate,
            ..Default::default()
        };
        assert_eq!(
            lineage.cpfp_badge_label().as_deref(),
            Some("CPFP Boost \u{b7} 5.0x")
        );

        // Rescued multi-hop peel chain preserves PeelChain topology alongside CPFP boost.
        let p0 = hex_id(0x12);
        let p1 = hex_id(0x13);
        let p2 = hex_id(0x14);
        let peel_edges =
            vec![(p0.clone(), p1.clone()), (p1.clone(), p2.clone())];
        let mut peel_map = HashMap::new();
        peel_map.insert(p0.clone(), info(150, 150, 1.0));
        peel_map.insert(p1.clone(), info(150, 150, 1.0));
        peel_map.insert(p2.clone(), info(150, 1_950, 5.0));
        let peel_res = analyze_lineage(
            &p0,
            &[],
            &[p1, p2.clone()],
            &peel_edges,
            &peel_map,
            1,
            150,
            3,
            450,
            1.0,
            5.0,
            true,
            false,
        );
        assert_eq!(peel_res.shape, PackageShape::PeelChain);
        assert_eq!(peel_res.shape_label, "Peel Chain (3 txs)");
        assert_eq!(peel_res.booster_txid.as_deref(), Some(p2.as_str()));
        assert!(peel_res.shape_detail.contains("Linear unconfirmed chain"));
        assert!(peel_res.shape_detail.contains("CPFP"));
    }

    #[test]
    fn fan_out_tree_and_consolidation_classify_distinctly() {
        let root = hex_id(0x20);
        let kids: Vec<String> = (1..=4).map(|i| hex_id(0x20 + i)).collect();
        let edges: Vec<(String, String)> =
            kids.iter().map(|k| (root.clone(), k.clone())).collect();
        let fan = analyze_lineage(
            &root,
            &[],
            &kids,
            &edges,
            &HashMap::new(),
            1,
            200,
            5,
            1000,
            2.0,
            2.0,
            false,
            false,
        );
        assert_eq!(fan.shape, PackageShape::FanOutTree);
        assert_eq!(fan.shape_label, "Fan-Out Tree (1 -> 4)");

        let parents: Vec<String> = (1..=3).map(|i| hex_id(0x30 + i)).collect();
        let merge_edges: Vec<(String, String)> =
            parents.iter().map(|p| (p.clone(), root.clone())).collect();
        let merge = analyze_lineage(
            &root,
            &parents,
            &[],
            &merge_edges,
            &HashMap::new(),
            4,
            800,
            1,
            200,
            2.0,
            2.0,
            false,
            false,
        );
        assert_eq!(merge.shape, PackageShape::Consolidation);
        assert_eq!(merge.shape_label, "Multi-Parent Merge (3 -> 1)");
    }

    #[test]
    fn dag_layout_and_all_four_exporters_emit_valid_structured_output() {
        let p = hex_id(0xa1);
        let r = hex_id(0xa2);
        let c = hex_id(0xa3);
        let edges = vec![(p.clone(), r.clone()), (r.clone(), c.clone())];
        let mut map = HashMap::new();
        map.insert(p.clone(), info(150, 150, 1.0));
        map.insert(r.clone(), info(200, 400, 1.57));
        map.insert(c.clone(), info(150, 1500, 4.1));

        let analysis = analyze_lineage(
            &r,
            std::slice::from_ref(&p),
            std::slice::from_ref(&c),
            &edges,
            &map,
            2,
            350,
            2,
            350,
            1.57,
            4.1,
            true,
            false,
        );
        let lineage = TxLineage {
            parents: vec![p.clone()],
            children: vec![c.clone()],
            ancestors: vec![p.clone()],
            descendants: vec![c.clone()],
            edges,
            ancestor_count: 2,
            ancestor_vsize: 350,
            ancestor_fee_sats: 550,
            ancestor_fee_rate: 1.57,
            effective_fee_rate: 4.1,
            cpfp_boosted: true,
            paying_for_parent: false,
            descendant_count: 2,
            descendant_vsize: 350,
            descendant_fee_sats: 1900,
            nodes: analysis.nodes,
            shape: analysis.shape,
            shape_label: analysis.shape_label,
            shape_detail: analysis.shape_detail,
            bottleneck_txid: analysis.bottleneck_txid,
            bottleneck_fee_rate: analysis.bottleneck_fee_rate,
            booster_txid: analysis.booster_txid,
            booster_fee_rate: analysis.booster_fee_rate,
            truncated: analysis.truncated,
        };

        let layout = build_dag_layout(&r, &lineage);
        assert_eq!(layout.columns.len(), 3);
        assert_eq!(layout.nodes.len(), 3);
        assert_eq!(layout.edges.len(), 2);
        assert!(layout.width > 0.0 && layout.height > 0.0);
        assert!(layout.nodes.iter().any(|n| n.is_root && n.txid == r));
        assert!(layout.nodes.iter().any(|n| n.is_booster && n.txid == c));

        let json_str = export_lineage_json(&r, &lineage);
        let parsed: serde_json::Value =
            serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["root_txid"].as_str(), Some(r.as_str()));
        assert_eq!(parsed["nodes"].as_array().unwrap().len(), 3);
        assert_eq!(parsed["edges"].as_array().unwrap().len(), 2);

        let csv_str = export_lineage_csv(&r, &lineage);
        let lines: Vec<&str> = csv_str.lines().collect();
        assert_eq!(lines.len(), 4); // header + 3 nodes
        assert!(lines[0].starts_with("hop,txid,role,fee_sats,vsize,"));
        assert!(csv_str.contains("CPFP booster"));

        let dot_str = export_lineage_dot(&r, &lineage);
        assert!(dot_str.starts_with("digraph mempool_package {"));
        assert!(dot_str.contains(&format!("\"{p}\" -> \"{r}\"")));
        assert!(
            dot_str.contains("\\n") && !dot_str.contains("\\\\n"),
            "DOT label must contain single-escaped \\n newline"
        );

        let mmd_str = export_lineage_mermaid(&r, &lineage);
        assert!(mmd_str.starts_with("flowchart LR"));
        assert!(mmd_str.contains("tx0 --> tx1"));
    }

    #[test]
    fn diamond_dag_relaxes_hops_left_to_right_and_flags_zero_fee_bottleneck() {
        let p1 = hex_id(0xb1);
        let p2 = hex_id(0xb2);
        let root = hex_id(0xb3);
        let edges = vec![
            (p1.clone(), root.clone()),
            (p2.clone(), root.clone()),
            (p1.clone(), p2.clone()),
        ];
        let mut map = HashMap::new();
        map.insert(p1.clone(), info(150, 0, 0.0));
        map.insert(p2.clone(), info(150, 300, 1.0));
        map.insert(root.clone(), info(150, 1500, 4.0));

        let res = analyze_lineage(
            &root,
            &[p1.clone(), p2.clone()],
            &[],
            &edges,
            &map,
            3,
            450,
            1,
            150,
            4.0,
            4.0,
            false,
            true,
        );
        let hop_map: HashMap<&str, i32> =
            res.nodes.iter().map(|n| (n.txid.as_str(), n.hop)).collect();
        assert_eq!(hop_map[p1.as_str()], -2);
        assert_eq!(hop_map[p2.as_str()], -1);
        assert_eq!(hop_map[root.as_str()], 0);
        assert_eq!(res.bottleneck_txid.as_deref(), Some(p1.as_str()));
        assert_eq!(res.bottleneck_fee_rate, Some(0.0));
    }

    #[test]
    fn flat_fee_peel_chain_has_no_bottleneck_and_truncated_emits_stubs() {
        let a1 = hex_id(0xc1);
        let root = hex_id(0xc2);
        let c1 = hex_id(0xc3);
        let edges =
            vec![(a1.clone(), root.clone()), (root.clone(), c1.clone())];
        let mut map = HashMap::new();
        map.insert(a1.clone(), info(125, 15, 0.12));
        map.insert(root.clone(), info(125, 15, 0.12));
        map.insert(c1.clone(), info(125, 15, 0.12));

        let res = analyze_lineage(
            &root,
            std::slice::from_ref(&a1),
            std::slice::from_ref(&c1),
            &edges,
            &map,
            18, // 17 ancestors total, 1 walked -> 16 hidden
            2250,
            6, // 5 descendants total, 1 walked -> 4 hidden
            750,
            0.12,
            0.12,
            false,
            false,
        );
        assert_eq!(res.bottleneck_txid, None);
        assert_eq!(res.booster_txid, None);
        assert!(res.truncated);

        let lineage = TxLineage {
            parents: vec![a1.clone()],
            children: vec![c1.clone()],
            ancestors: vec![a1],
            descendants: vec![c1],
            edges,
            ancestor_count: 18,
            ancestor_vsize: 2250,
            ancestor_fee_sats: 270,
            ancestor_fee_rate: 0.12,
            effective_fee_rate: 0.12,
            cpfp_boosted: false,
            paying_for_parent: false,
            descendant_count: 6,
            descendant_vsize: 750,
            descendant_fee_sats: 90,
            nodes: res.nodes,
            shape: res.shape,
            shape_label: res.shape_label,
            shape_detail: res.shape_detail,
            bottleneck_txid: res.bottleneck_txid,
            bottleneck_fee_rate: res.bottleneck_fee_rate,
            booster_txid: res.booster_txid,
            booster_fee_rate: res.booster_fee_rate,
            truncated: res.truncated,
        };
        let layout = build_dag_layout(&root, &lineage);
        let left = layout.left_stub.expect("expected left truncation stub");
        let right = layout.right_stub.expect("expected right truncation stub");
        assert_eq!(left.count, 16);
        assert!(left.is_ancestor_side);
        assert_eq!(right.count, 4);
        assert!(!right.is_ancestor_side);
    }

    #[test]
    fn zero_fee_root_does_not_misflag_zero_fee_ancestor_as_bottleneck() {
        let parent = hex_id(0xd1);
        let root = hex_id(0xd2);
        let edges = vec![(parent.clone(), root.clone())];
        let mut map = HashMap::new();
        map.insert(parent.clone(), info(150, 0, 0.0));
        map.insert(root.clone(), info(150, 0, 0.0));

        let res = analyze_lineage(
            &root,
            std::slice::from_ref(&parent),
            &[],
            &edges,
            &map,
            2,
            300,
            1,
            150,
            0.0,
            0.0,
            false,
            false,
        );
        assert_eq!(
            res.bottleneck_txid, None,
            "0-fee root must not flag equal 0-fee ancestor as bottleneck"
        );
    }
}
