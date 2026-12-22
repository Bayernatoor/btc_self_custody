//! JSON-LD structured data (schema.org).
//!
//! Two reasons this exists: search engines use it for rich results and entity
//! resolution, and language models lean on it heavily when summarising a page,
//! which is increasingly how readers arrive.
//!
//! Two kinds of document live here. The functions below build schema from the guide data
//! at render time, so they cannot drift from the page they describe. [`static_docs`] holds
//! the hand-authored documents, embedded with `include_str!` from `assets/schema/`, each
//! rendered only on the page it is about.
//!
//! Emitted via `inner_html` rather than as `<script>` children on purpose. A text
//! node inside `<script>` in the `view!` macro breaks hydration, so the JSON has to
//! be set as raw HTML instead.
//!
//! Every string is escaped by `serde_json`, and `<` is additionally escaped to
//! `<` so no value can terminate the script element early.

use leptos::prelude::*;
use serde_json::{json, Value};

/// Canonical origin. Matches the `rel=canonical` hrefs, which must agree or the
//  structured data points at a different URL than the page claims to be.
pub const SITE: &str = "https://www.wehodlbtc.com";

const BRAND: &str = "We Hodl BTC";

/// Serialise and neutralise `<` so a value cannot close the script element.
fn render(v: Value) -> String {
    v.to_string().replace('<', "\\u003c")
}

/// Strip the inline markdown the guide data uses. Structured data wants plain
/// prose: `**bold**` and `[text](url)` would otherwise leak into snippets.
pub fn strip_md(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
            }
            '[' => {
                // Keep the label, drop the target.
                for lc in chars.by_ref() {
                    if lc == ']' {
                        break;
                    }
                    out.push(lc);
                }
                if chars.peek() == Some(&'(') {
                    for uc in chars.by_ref() {
                        if uc == ')' {
                            break;
                        }
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Default 1200x630 Open Graph / Twitter Card image for routes that do not pass
/// a route-specific preview image to [`SocialMeta`].
pub const DEFAULT_OG_IMAGE: &str =
    "https://www.wehodlbtc.com/img/og_site_v2.jpg";

/// Renders per-route OpenGraph and Twitter Card `<meta>` tags so every page
/// unfurls with its own type, title, description, canonical URL, preview image,
/// and image alt text rather than the homepage's static defaults.
#[component]
pub fn SocialMeta(
    #[prop(into)] title: String,
    #[prop(into)] description: String,
    #[prop(into)] url: String,
    #[prop(optional, into)] image: Option<String>,
    #[prop(optional, into)] og_type: Option<String>,
    #[prop(optional, into)] image_alt: Option<String>,
) -> impl IntoView {
    use leptos_meta::Meta;
    let og_type = og_type.unwrap_or_else(|| "website".to_string());
    let og_title = title.clone();
    let og_desc = description.clone();
    let og_url = url.clone();
    let og_image = image.unwrap_or_else(|| DEFAULT_OG_IMAGE.to_string());
    let tw_image = og_image.clone();
    let og_alt = image_alt.unwrap_or_else(|| title.clone());
    let tw_alt = og_alt.clone();
    view! {
        <Meta property="og:type" content=og_type/>
        <Meta property="og:title" content=og_title/>
        <Meta property="og:description" content=og_desc/>
        <Meta property="og:url" content=og_url/>
        <Meta property="og:image" content=og_image/>
        <Meta property="og:image:width" content="1200"/>
        <Meta property="og:image:height" content="630"/>
        <Meta property="og:image:alt" content=og_alt/>
        <Meta name="twitter:title" content=title/>
        <Meta name="twitter:description" content=description/>
        <Meta name="twitter:url" content=url/>
        <Meta name="twitter:image" content=tw_image/>
        <Meta name="twitter:image:alt" content=tw_alt/>
    }
}

/// Build a schema.org `Dataset` JSON-LD document for an individual Observatory
/// chart page (`/observatory/chart/:slug`).
pub fn chart_dataset_json_ld(
    title: &str,
    slug: &str,
    category: &str,
    description: &str,
) -> String {
    let url = format!("{SITE}/observatory/chart/{slug}");
    let name = if title.to_ascii_lowercase().starts_with("bitcoin ") {
        format!("{title} Chart")
    } else {
        format!("Bitcoin {title} Chart")
    };
    render(json!({
        "@context": "https://schema.org",
        "@type": "Dataset",
        "name": name,
        "description": strip_md(description),
        "url": url,
        "inLanguage": "en",
        "creator": {
            "@type": "Organization",
            "@id": format!("{SITE}/#org"),
            "name": BRAND,
            "url": SITE
        },
        "license": "https://creativecommons.org/licenses/by/4.0/",
        "isAccessibleForFree": true,
        "temporalCoverage": "2009-01-03/..",
        "variableMeasured": title,
        "keywords": ["Bitcoin", category, title, "blockchain analytics"],
        "includedInDataCatalog": {
            "@type": "DataCatalog",
            "name": "The Bitcoin Observatory",
            "url": format!("{SITE}/observatory")
        }
    }))
}

/// Renders a JSON-LD block. `data` must already be serialised.
#[component]
pub fn JsonLd(data: String) -> impl IntoView {
    view! { <script type="application/ld+json" inner_html=data></script> }
}

/// Renders a compile-time schema document from [`static_docs`].
#[component]
pub fn StaticJsonLd(doc: &'static str) -> impl IntoView {
    view! { <script type="application/ld+json" inner_html=doc></script> }
}

/// Hand-authored schema documents, embedded at compile time.
///
/// Each renders only on the page it describes, so no node claims something untrue of the
/// page carrying it. Server-rendered so consumers that do not execute JavaScript still
/// see them, and `include_str!` means the tests below can reject a malformed document at
/// build time.
pub mod static_docs {
    /// `Organization` + `WebSite`. Site-level identity belongs on the root only.
    pub const SITE: &str = include_str!("../../assets/schema/site.json");
    /// `WebApplication` + the blockchain-statistics `Dataset`.
    pub const OBSERVATORY: &str =
        include_str!("../../assets/schema/observatory.json");
    /// Network charts `Dataset`.
    pub const DATASET_NETWORK: &str =
        include_str!("../../assets/schema/dataset-network.json");
    /// Fee charts `Dataset`.
    pub const DATASET_FEES: &str =
        include_str!("../../assets/schema/dataset-fees.json");
    /// Mining charts `Dataset`.
    pub const DATASET_MINING: &str =
        include_str!("../../assets/schema/dataset-mining.json");
    /// Embedded-data `Dataset`, on the chart page it measures.
    pub const DATASET_EMBEDDED: &str =
        include_str!("../../assets/schema/dataset-embedded.json");
    /// BIP-signaling `Dataset`, on the signaling page.
    pub const DATASET_SIGNALING: &str =
        include_str!("../../assets/schema/dataset-signaling.json");
    /// Public-key-exposure `Dataset`, on the post-quantum chart page.
    pub const DATASET_POST_QUANTUM: &str =
        include_str!("../../assets/schema/dataset-post-quantum.json");
    /// Notable-transaction `Dataset`, on The Lookout page.
    pub const DATASET_LOOKOUT: &str =
        include_str!("../../assets/schema/dataset-lookout.json");
    /// Range-filtered summary `Dataset`, on The Logbook page.
    pub const DATASET_LOGBOOK: &str =
        include_str!("../../assets/schema/dataset-logbook.json");
    /// Year-by-year historical calendar `Dataset`, on the Almanac page.
    pub const DATASET_ALMANAC: &str =
        include_str!("../../assets/schema/dataset-almanac.json");
    /// `WebApplication` for Block Heartbeat.
    pub const HEARTBEAT: &str =
        include_str!("../../assets/schema/heartbeat.json");
    /// `CollectionPage` + `Dataset` for The Archives.
    pub const ARCHIVES: &str =
        include_str!("../../assets/schema/archives.json");
    /// `CollectionPage` + `ItemList` for Observatory Learn hub.
    pub const LEARN: &str = include_str!("../../assets/schema/learn.json");
    /// `Article` for the embedding-protocols guide.
    pub const ARTICLE_PROTOCOLS: &str =
        include_str!("../../assets/schema/article-protocols.json");
    /// `TechArticle` for the post-quantum & SHRINCS deep-dive guide.
    pub const ARTICLE_POST_QUANTUM: &str =
        include_str!("../../assets/schema/article-post-quantum.json");
    /// `Article` for the data-methodology write-up.
    pub const ARTICLE_METHODOLOGY: &str =
        include_str!("../../assets/schema/article-methodology.json");
    /// `FAQPage`, on `/faq` and nowhere else.
    pub const FAQ: &str = include_str!("../../assets/schema/faq.json");
    /// `AboutPage`, on `/about`.
    pub const ABOUT: &str = include_str!("../../assets/schema/about.json");
    /// `CollectionPage`, on `/guides`.
    pub const GUIDES: &str = include_str!("../../assets/schema/guides.json");

    /// Every document, for the validation tests.
    pub const ALL: &[(&str, &str)] = &[
        ("site", SITE),
        ("observatory", OBSERVATORY),
        ("dataset-network", DATASET_NETWORK),
        ("dataset-fees", DATASET_FEES),
        ("dataset-mining", DATASET_MINING),
        ("dataset-embedded", DATASET_EMBEDDED),
        ("dataset-signaling", DATASET_SIGNALING),
        ("dataset-post-quantum", DATASET_POST_QUANTUM),
        ("dataset-lookout", DATASET_LOOKOUT),
        ("dataset-logbook", DATASET_LOGBOOK),
        ("dataset-almanac", DATASET_ALMANAC),
        ("heartbeat", HEARTBEAT),
        ("archives", ARCHIVES),
        ("learn", LEARN),
        ("article-protocols", ARTICLE_PROTOCOLS),
        ("article-post-quantum", ARTICLE_POST_QUANTUM),
        ("article-methodology", ARTICLE_METHODOLOGY),
        ("faq", FAQ),
        ("about", ABOUT),
        ("guides", GUIDES),
    ];
}

fn publisher() -> Value {
    json!({
        "@type": "Organization",
        "@id": format!("{SITE}/#org"),
        "name": BRAND,
        "url": SITE,
        "logo": {
            "@type": "ImageObject",
            "url": DEFAULT_OG_IMAGE,
        },
        "sameAs": [
            "https://x.com/bayernatoor",
            "https://github.com/Bayernatoor/btc_self_custody",
            "https://primal.net/bayer",
        ],
    })
}

/// Breadcrumb trail for Observatory sub-pages: Home -> The Bitcoin Observatory -> ...
/// Empty hrefs mark the current page (omits `item`).
pub fn observatory_breadcrumbs(crumbs: &[(&str, &str)]) -> String {
    let mut items: Vec<Value> = vec![
        json!({
            "@type": "ListItem",
            "position": 1,
            "name": "Home",
            "item": format!("{SITE}/"),
        }),
        json!({
            "@type": "ListItem",
            "position": 2,
            "name": "The Bitcoin Observatory",
            "item": format!("{SITE}/observatory"),
        }),
    ];
    for (i, (label, href)) in crumbs.iter().enumerate() {
        let mut item = json!({
            "@type": "ListItem",
            "position": i + 3,
            "name": label,
        });
        if !href.is_empty() {
            item["item"] = json!(format!("{SITE}{href}"));
        }
        items.push(item);
    }
    render(json!({
        "@context": "https://schema.org",
        "@type": "BreadcrumbList",
        "itemListElement": items,
    }))
}

/// Breadcrumb trail. Takes the same `(label, href)` pairs the visual breadcrumbs
/// use, so the two cannot disagree. Empty hrefs mark the current page.
pub fn breadcrumbs(crumbs: &[(String, String)]) -> String {
    let mut items: Vec<Value> = vec![json!({
        "@type": "ListItem",
        "position": 1,
        "name": "Guides",
        "item": format!("{SITE}/guides"),
    })];
    for (i, (label, href)) in crumbs.iter().enumerate() {
        let mut item = json!({
            "@type": "ListItem",
            "position": i + 2,
            "name": label,
        });
        if !href.is_empty() {
            item["item"] = json!(format!("{SITE}{href}"));
        }
        items.push(item);
    }
    render(json!({
        "@context": "https://schema.org",
        "@type": "BreadcrumbList",
        "itemListElement": items,
    }))
}

/// A step for [`how_to`]: heading, the goal line, its ordered actions, and the
/// first screenshot if the step has one.
pub struct SchemaStep {
    pub name: String,
    pub goal: String,
    pub actions: Vec<String>,
    pub image: Option<String>,
}

/// `HowTo` for a wallet setup guide. This is the schema that actually matches what
/// these pages are, and it gives a model the ordered steps without having to infer
/// them from markup.
pub fn how_to(
    name: &str,
    description: &str,
    url: &str,
    minutes: Option<u32>,
    supplies: &[String],
    steps: &[SchemaStep],
) -> String {
    let step_items: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let text = if s.actions.is_empty() {
                s.goal.clone()
            } else {
                format!("{} {}", s.goal, s.actions.join(" "))
            };
            let mut v = json!({
                "@type": "HowToStep",
                "position": i + 1,
                "name": s.name,
                "text": text,
                "url": format!("{url}?step={}", i + 1),
            });
            if let Some(img) = &s.image {
                v["image"] = json!(format!("{SITE}{img}"));
            }
            v
        })
        .collect();

    let mut doc = json!({
        "@context": "https://schema.org",
        "@type": "HowTo",
        "name": name,
        "description": description,
        "url": url,
        "inLanguage": "en",
        "publisher": publisher(),
        "step": step_items,
    });
    if let Some(m) = minutes {
        doc["totalTime"] = json!(format!("PT{m}M"));
    }
    if !supplies.is_empty() {
        doc["supply"] = json!(supplies
            .iter()
            .map(|s| json!({ "@type": "HowToSupply", "name": s }))
            .collect::<Vec<_>>());
    }
    render(doc)
}

/// `Article` for a dated, evolving write-up such as the security advisory. The
/// dates matter most: readers and models both need to know how current it is.
pub fn article(
    headline: &str,
    description: &str,
    url: &str,
    published_iso: &str,
    modified_iso: &str,
) -> String {
    render(json!({
        "@context": "https://schema.org",
        "@type": "Article",
        "headline": headline,
        "description": description,
        "url": url,
        "image": DEFAULT_OG_IMAGE,
        "mainEntityOfPage": { "@type": "WebPage", "@id": url },
        "datePublished": published_iso,
        "dateModified": modified_iso,
        "inLanguage": "en",
        "author": publisher(),
        "publisher": publisher(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_bold_and_link_targets() {
        assert_eq!(strip_md("tap **Next** now"), "tap Next now");
        assert_eq!(
            strip_md("see [BDK](https://bitcoindevkit.org) docs"),
            "see BDK docs"
        );
        assert_eq!(
            strip_md("**[Bull's post](https://example.com)**"),
            "Bull's post"
        );
        assert_eq!(strip_md("no markup here"), "no markup here");
    }

    /// A stray `</script>` in guide copy would otherwise end the block early and
    /// let the rest of the JSON render as page text.
    #[test]
    fn escapes_angle_brackets() {
        let out = article("a</script>b", "d", "u", "2026-01-01", "2026-01-02");
        assert!(!out.contains("</script>"));
        assert!(out.contains("\\u003c"));
    }

    #[test]
    fn breadcrumbs_number_from_guides_root() {
        let out = breadcrumbs(&[
            ("Basic".into(), "/guides/basic".into()),
            ("Cove".into(), String::new()),
        ]);
        assert!(out.contains("\"position\":1"));
        assert!(out.contains("\"position\":3"));
        // The current page carries no `item` URL.
        assert!(out.contains("\"name\":\"Cove\""));
    }

    #[test]
    fn how_to_emits_ordered_steps_and_optional_fields() {
        let steps = vec![SchemaStep {
            name: "Install".into(),
            goal: "Get the app.".into(),
            actions: vec!["Tap Next.".into()],
            image: Some("/guide-images/x.png".into()),
        }];
        let out = how_to(
            "G",
            "d",
            "https://e/x",
            Some(20),
            &["Phone".into()],
            &steps,
        );
        assert!(out.contains("\"@type\":\"HowTo\""));
        assert!(out.contains("\"totalTime\":\"PT20M\""));
        assert!(out.contains("HowToSupply"));
        assert!(out.contains("Get the app. Tap Next."));
        assert!(out.contains("?step=1"));
    }

    #[test]
    fn how_to_omits_absent_optional_fields() {
        let out = how_to("G", "d", "https://e/x", None, &[], &[]);
        assert!(!out.contains("totalTime"));
        assert!(!out.contains("supply"));
    }

    /// Malformed JSON-LD is dropped whole by crawlers, so it must not reach a release.
    #[test]
    fn every_static_document_is_valid_json_ld() {
        for (name, doc) in static_docs::ALL {
            let v: Value = serde_json::from_str(doc)
                .unwrap_or_else(|e| panic!("{name}: invalid JSON: {e}"));
            assert_eq!(
                v["@context"], "https://schema.org",
                "{name}: missing @context"
            );
            let has_type = v.get("@type").is_some()
                || v["@graph"].as_array().is_some_and(|g| {
                    !g.is_empty() && g.iter().all(|n| n.get("@type").is_some())
                });
            assert!(
                has_type,
                "{name}: no @type on the node or its @graph members"
            );
        }
    }

    #[test]
    fn observatory_breadcrumbs_start_at_home_and_observatory() {
        let out = observatory_breadcrumbs(&[
            ("Network Charts", "/observatory/charts/network"),
            ("Block Size", ""),
        ]);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["@type"], "BreadcrumbList");
        let items = v["itemListElement"].as_array().unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0]["position"], 1);
        assert_eq!(items[0]["item"], format!("{SITE}/"));
        assert_eq!(items[1]["position"], 2);
        assert_eq!(items[1]["item"], format!("{SITE}/observatory"));
        assert_eq!(items[2]["position"], 3);
        assert_eq!(
            items[2]["item"],
            format!("{SITE}/observatory/charts/network")
        );
        assert_eq!(items[3]["position"], 4);
        assert_eq!(items[3]["name"], "Block Size");
        assert!(items[3].get("item").is_none());
    }

    /// Each document renders on exactly one page, so every top-level node (or
    /// `@graph` member) that names a URL must name the page it lives on.
    #[test]
    fn static_documents_point_at_their_own_page() {
        let expected = [
            ("observatory", "/observatory"),
            ("dataset-network", "/observatory/charts/network"),
            ("dataset-fees", "/observatory/charts/fees"),
            ("dataset-mining", "/observatory/charts/mining"),
            ("dataset-embedded", "/observatory/charts/embedded"),
            ("dataset-signaling", "/observatory/horizon"),
            ("dataset-post-quantum", "/observatory/charts/post-quantum"),
            ("dataset-lookout", "/observatory/lookout"),
            ("dataset-logbook", "/observatory/logbook"),
            ("dataset-almanac", "/observatory/almanac"),
            ("heartbeat", "/observatory/heartbeat"),
            ("archives", "/observatory/archives"),
            ("learn", "/observatory/learn"),
            ("article-protocols", "/observatory/learn/protocols"),
            ("article-post-quantum", "/observatory/learn/post-quantum"),
            ("article-methodology", "/observatory/learn/methodology"),
            ("faq", "/faq"),
            ("about", "/about"),
            ("guides", "/guides"),
        ];
        // Every non-site static doc must be covered above.
        assert_eq!(
            expected.len() + 1,
            static_docs::ALL.len(),
            "static_documents_point_at_their_own_page must cover every static_docs::ALL entry"
        );
        for (name, path) in expected {
            let doc =
                static_docs::ALL.iter().find(|(n, _)| *n == name).unwrap().1;
            let v: Value = serde_json::from_str(doc).unwrap();
            let want = format!("{SITE}{path}");
            if let Some(graph) = v["@graph"].as_array() {
                assert!(!graph.is_empty(), "{name}: empty @graph");
                for node in graph {
                    let url = node["url"].as_str().unwrap_or_default();
                    assert_eq!(
                        url, want,
                        "{name}: @graph node url does not match its page"
                    );
                }
            } else {
                let url = v["url"].as_str().unwrap_or_default();
                assert_eq!(url, want, "{name}: url does not match its page");
            }
        }
    }

    /// Exactly one document may *declare* the site as a top-level entity. Inline
    /// `provider`/`creator`/`publisher` objects are references, not declarations, and are
    /// expected on the pages that carry a Dataset or WebApplication.
    #[test]
    fn only_the_site_document_declares_website_identity() {
        for (name, doc) in static_docs::ALL {
            let v: Value = serde_json::from_str(doc).unwrap();
            let top: Vec<&str> = match v["@graph"].as_array() {
                Some(g) => {
                    g.iter().filter_map(|n| n["@type"].as_str()).collect()
                }
                None => v["@type"].as_str().into_iter().collect(),
            };
            let declares =
                top.iter().any(|t| *t == "WebSite" || *t == "Organization");
            assert_eq!(
                declares,
                *name == "site",
                "{name}: top-level types {top:?}; site identity belongs only in site.json"
            );
        }
    }

    #[test]
    fn chart_dataset_json_ld_is_valid_for_every_registered_chart() {
        for chart in crate::stats::charts::registry::CHARTS {
            let desc = if !chart.desc_daily.is_empty() {
                chart.desc_daily
            } else {
                chart.desc_per_block
            };
            let doc = chart_dataset_json_ld(
                chart.title,
                chart.slug,
                chart.category.label(),
                desc,
            );
            assert!(
                !doc.contains('<'),
                "{}: raw '<' must be escaped",
                chart.slug
            );
            let v: Value = serde_json::from_str(&doc).unwrap_or_else(|e| {
                panic!("{}: invalid JSON-LD: {e}", chart.slug)
            });
            assert_eq!(v["@type"], "Dataset");
            let name = v["name"].as_str().unwrap_or_default();
            assert!(
                !name.to_ascii_lowercase().contains("bitcoin bitcoin"),
                "{}: double Bitcoin prefix in dataset name: {name}",
                chart.slug
            );
            assert_eq!(
                v["url"],
                format!("{SITE}/observatory/chart/{}", chart.slug)
            );
            assert_eq!(v["creator"]["url"], SITE);
            assert_eq!(v["creator"]["@id"], format!("{SITE}/#org"));
            assert_eq!(
                v["license"],
                "https://creativecommons.org/licenses/by/4.0/"
            );
        }
        let stamps = chart_dataset_json_ld(
            "Bitcoin Stamps & Counterparty",
            "stamps-counterparty",
            "Embedded Data",
            "Counterparty and Bitcoin Stamps counts.",
        );
        let sv: Value = serde_json::from_str(&stamps).unwrap();
        assert_eq!(sv["name"], "Bitcoin Stamps & Counterparty Chart");
    }

    /// `SocialMeta` owns `og:type` per route so article routes do not receive a
    /// duplicate static `og:type="website"` from `shell()`.
    #[test]
    fn app_shell_does_not_hardcode_og_type() {
        let app_src = include_str!("../app.rs");
        let shell_fn = app_src
            .split("pub fn shell(")
            .nth(1)
            .and_then(|s| s.split("pub fn App()").next())
            .expect("shell() component in app.rs");
        assert!(
            !shell_fn.contains(r#"property="og:type""#),
            "shell() must not hardcode og:type; SocialMeta emits per-route og:type"
        );
    }

    /// Keep factual counts in `llms.txt`, static JSON-LD schemas, and Data
    /// Methodology synchronized with compiled registries and `pools_v2.json`.
    #[test]
    fn discovery_and_schema_counts_match_compiled_data() {
        let llms = include_str!("../../assets/llms.txt");
        let sitemap = include_str!("../../assets/sitemap.xml");
        let methodology =
            include_str!("../routes/observatory/learn/methodology.rs");
        let pools_raw = include_str!("../stats/pools_v2.json");

        let chart_count = crate::stats::charts::registry::CHARTS.len();
        let archive_count = crate::stats::hall_of_fame_data::HALL_OF_FAME.len();
        let proposal_count = crate::stats::horizon_data::PROPOSALS.len();

        let pools: Vec<Value> = serde_json::from_str(pools_raw).unwrap();
        let pool_count = pools.len();
        let tag_count: usize = pools
            .iter()
            .filter_map(|p| p["tags"].as_array().map(|a| a.len()))
            .sum();
        let addr_count: usize = pools
            .iter()
            .filter_map(|p| p["addresses"].as_array().map(|a| a.len()))
            .sum();

        let sitemap_urls = sitemap
            .lines()
            .filter(|l| l.trim().starts_with("<loc>"))
            .count();

        assert!(
            llms.contains(&format!("{chart_count} interactive charts")),
            "llms.txt chart count drift (expected {chart_count})"
        );
        assert!(
            static_docs::OBSERVATORY
                .contains(&format!("{chart_count} interactive charts")),
            "observatory.json chart count drift (expected {chart_count})"
        );
        assert!(
            llms.contains(&format!("{archive_count} remarkable Bitcoin")),
            "llms.txt archive count drift (expected {archive_count})"
        );
        assert!(
            static_docs::OBSERVATORY
                .contains(&format!("{archive_count} searchable curated")),
            "observatory.json archive count drift (expected {archive_count})"
        );
        assert!(
            static_docs::ARCHIVES
                .contains(&format!("{archive_count} searchable landmark")),
            "archives.json archive count drift (expected {archive_count})"
        );
        assert!(
            llms.contains(&format!("{proposal_count} consensus proposals")),
            "llms.txt proposal count drift (expected {proposal_count})"
        );
        assert!(
            static_docs::DATASET_SIGNALING
                .contains(&format!("{proposal_count} active Bitcoin consensus")),
            "dataset-signaling.json proposal count drift (expected {proposal_count})"
        );
        assert!(
            llms.contains(&format!("{pool_count} pools ({tag_count} coinbase tags, {addr_count} payout addresses")),
            "llms.txt mining pool count drift (expected {pool_count}/{tag_count}/{addr_count})"
        );
        assert!(
            methodology.contains(&format!("{pool_count} Pools"))
                && methodology.contains(&format!("{tag_count} tags"))
                && methodology.contains(&format!(
                    "{pool_count} pools, {tag_count} coinbase tags, {addr_count} payout addresses"
                )),
            "methodology.rs mining pool count drift (expected {pool_count}/{tag_count}/{addr_count})"
        );
        assert!(
            static_docs::DATASET_MINING.contains(&format!(
                "{pool_count} pools ({tag_count} coinbase tags, {addr_count} payout addresses"
            )),
            "dataset-mining.json mining pool count drift (expected {pool_count}/{tag_count}/{addr_count})"
        );
        assert!(
            llms.contains(&format!("{sitemap_urls} canonical indexable URLs")),
            "llms.txt sitemap URL count drift (expected {sitemap_urls})"
        );

        // No emdash characters in machine-readable discovery or schema files.
        assert!(
            !llms.contains('\u{2014}'),
            "emdash found in assets/llms.txt"
        );
        for (name, doc) in static_docs::ALL {
            assert!(
                !doc.contains('\u{2014}'),
                "emdash found in assets/schema/{name}.json"
            );
        }
    }
}
