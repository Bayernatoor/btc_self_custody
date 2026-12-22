//! Auto-generated `/llms-full.txt` reference document for AI search and tool agents.
//!
//! Built once at runtime (cached in a `OnceLock<String>`) strictly from compiled
//! registries and static assets, with zero SQLite queries or Bitcoin Core RPCs:
//! - Curated top-level guide (`assets/llms.txt`)
//! - All 71 registered Observatory charts grouped by category with curated descriptions
//! - Reconciled Post-Quantum UTXO snapshot breakdown (`utxo_snapshot_data`)
//! - All 11 Horizon consensus proposal briefs (`horizon_data::PROPOSALS`)
//! - All 78 curated Archives landmark blocks & transactions (`hall_of_fame_data`)
//!
//! Because every section is derived from the same Rust constants the UI renders,
//! `/llms-full.txt` cannot drift when charts, proposals, or archives are updated.

use std::fmt::Write;
use std::sync::OnceLock;

use crate::extras::schema::SITE;
use crate::routes::observatory::single_chart::meta_description;
use crate::stats::charts::registry::{Category, CHARTS};
use crate::stats::charts::utxo_snapshot_data as snap;
use crate::stats::hall_of_fame_data::HALL_OF_FAME;
use crate::stats::horizon_data::{LAST_REVIEWED, PROPOSALS};

const LLMS_TXT: &str = include_str!("../../assets/llms.txt");

static LLMS_FULL_CACHE: OnceLock<String> = OnceLock::new();

fn fmt_commas(n: u64) -> String {
    n.to_string()
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(|c| String::from_utf8_lossy(c).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Return the cached `/llms-full.txt` Markdown reference document.
pub fn llms_full_txt() -> &'static str {
    LLMS_FULL_CACHE.get_or_init(build_llms_full_txt).as_str()
}

fn build_llms_full_txt() -> String {
    let mut out = String::with_capacity(48 * 1024);

    // Lead with the curated summary from assets/llms.txt so agents reading only
    // llms-full.txt get the full site index plus every deep catalog below.
    out.push_str(LLMS_TXT.trim_end());
    out.push_str("\n\n---\n\n");

    // -------------------------------------------------------------------------
    // 1. Complete Chart Catalog (all 71 charts by category)
    // -------------------------------------------------------------------------
    let _ = writeln!(
        out,
        "## Complete Observatory Chart Catalog ({} Charts)\n",
        CHARTS.len()
    );
    out.push_str(
        "Every chart below has a dedicated standalone page with plain-English definitions, technical methodology formulas, CSV export, and a bespoke 1200x630 Open Graph card. Dataset license: CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/).\n",
    );

    const CATEGORIES: &[(Category, &str)] = &[
        (Category::Network, "Network Charts"),
        (Category::Fees, "Fee Charts"),
        (Category::Mining, "Mining Charts"),
        (Category::Embedded, "Embedded Data Charts"),
        (Category::PostQuantum, "Post-Quantum Charts"),
    ];

    for &(cat, heading) in CATEGORIES {
        let items: Vec<_> =
            CHARTS.iter().filter(|c| c.category == cat).collect();
        let _ = writeln!(
            out,
            "\n### {heading} ({} charts, {SITE}{})\n",
            items.len(),
            cat.page_path()
        );
        for meta in items {
            let desc = meta_description(meta);
            let _ = writeln!(
                out,
                "- [{}]({SITE}/observatory/chart/{}): {desc}",
                meta.title, meta.slug
            );
        }
    }

    // -------------------------------------------------------------------------
    // 2. Verified Post-Quantum UTXO Snapshot
    // -------------------------------------------------------------------------
    let exposed_utxos = snap::exposed_utxos();
    let exposed_btc = snap::exposed_sats() as f64 / 1e8;
    let total_btc = snap::TOTAL_SATS as f64 / 1e8;
    let exposed_pct = exposed_btc / total_btc * 100.0;

    let _ = writeln!(
        out,
        "\n## Verified Post-Quantum UTXO Snapshot (Block #{}, {})\n",
        fmt_commas(snap::BASE_HEIGHT),
        snap::TAKEN
    );
    let _ = writeln!(
        out,
        "Full Bitcoin Core `dumptxoutset` snapshot reconciled to the satoshi against `gettxoutsetinfo` ({SITE}/observatory/charts/post-quantum):\n"
    );
    let _ = writeln!(
        out,
        "- Total unspent outputs: {} ({:.2} BTC)",
        fmt_commas(snap::TOTAL_UTXOS),
        total_btc
    );
    let _ = writeln!(
        out,
        "- Unspent outputs exposing a public key at creation: {} ({} BTC, {:.1}% of supply)",
        fmt_commas(exposed_utxos),
        fmt_commas(snap::exposed_sats() as u64 / 100_000_000),
        exposed_pct
    );
    out.push_str("\nBreakdown by output script type:\n");
    for &(kind, count, sats) in snap::BY_KIND {
        let btc = sats as f64 / 1e8;
        let _ = writeln!(
            out,
            "- {kind}: {} UTXOs ({:.2} BTC)",
            fmt_commas(count),
            btc
        );
    }

    // -------------------------------------------------------------------------
    // 3. Horizon Consensus Proposals Reference (all 11 proposals)
    // -------------------------------------------------------------------------
    let _ = writeln!(
        out,
        "\n## Horizon Consensus Proposals ({} Proposals, Last Reviewed {LAST_REVIEWED})\n",
        PROPOSALS.len()
    );
    let _ = writeln!(
        out,
        "Neutral technical briefs published at {SITE}/observatory/horizon. Editorial statuses reflect upstream BIPs / Delving Bitcoin records rather than on-chain activation.\n"
    );
    for p in PROPOSALS {
        let _ = writeln!(
            out,
            "### {}: {} ({} | {})\n",
            p.bip, p.title, p.status, p.category
        );
        let _ = writeln!(out, "- Summary: {}", p.eli5);
        let _ = writeln!(out, "- Enables: {}", p.enables);
        let _ = writeln!(out, "- Trade-offs: {}", p.tradeoffs);
        let _ = writeln!(
            out,
            "- Primary spec: [{}]({})\n",
            p.spec_link.0, p.spec_link.1
        );
    }

    // -------------------------------------------------------------------------
    // 4. The Archives: All 78 Curated Landmark Blocks & Transactions
    // -------------------------------------------------------------------------
    let mut archives: Vec<_> = HALL_OF_FAME.iter().collect();
    archives.sort_by_key(|e| e.date);

    let _ = writeln!(
        out,
        "## The Archives ({} Curated Landmark Blocks & Transactions)\n",
        archives.len()
    );
    let _ = writeln!(
        out,
        "Full chronological catalog at {SITE}/observatory/archives:\n"
    );
    for entry in archives {
        let block_part = entry
            .block
            .map(|h| format!(", Block #{}", fmt_commas(h)))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "- **{}** [{}]({SITE}/observatory/archives#{}) ({}{}): {}",
            entry.date,
            entry.title,
            entry.slug,
            entry.category.label(),
            block_part,
            entry.description
        );
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llms_full_txt_covers_every_chart_proposal_archive_and_snapshot_figure() {
        let doc = llms_full_txt();
        assert!(
            doc.len() > 20_000 && doc.len() < 200_000,
            "unexpected llms-full.txt size: {} bytes",
            doc.len()
        );
        assert!(
            !doc.contains('\u{2014}'),
            "llms-full.txt must not contain emdash characters"
        );

        for chart in CHARTS {
            let url = format!("{SITE}/observatory/chart/{}", chart.slug);
            assert!(
                doc.contains(&url),
                "llms-full.txt missing chart URL {url}"
            );
        }

        for proposal in PROPOSALS {
            assert!(
                doc.contains(proposal.bip) && doc.contains(proposal.title),
                "llms-full.txt missing Horizon proposal {}",
                proposal.slug
            );
        }

        for entry in HALL_OF_FAME {
            let url = format!("{SITE}/observatory/archives#{}", entry.slug);
            assert!(
                doc.contains(&url),
                "llms-full.txt missing Archive entry {url}"
            );
        }

        for needle in ["55,611,217", "1,935,871", "975,464"] {
            assert!(
                doc.contains(needle),
                "llms-full.txt missing verified UTXO snapshot figure {needle}"
            );
        }
    }
}
