//! Mining charts: Difficulty and Pool Distribution in a single scrollable list.
//!
//! Difficulty charts use the shared dashboard_data resource. Pool distribution
//! uses a separate mining_data fetch (miner dominance + empty blocks).

use leptos::prelude::*;
use leptos_meta::*;

use super::components::*;
use super::helpers::*;
use super::metric_tips::{
    CHARTS_MINING_PAGE, CHARTS_SEC_DIFFICULTY, CHARTS_SEC_MINING_POOLS,
};
use super::shared::*;
use crate::chart_memo;
#[cfg(feature = "hydrate")]
use crate::stats::server_fns::*;
#[cfg(feature = "hydrate")]
use crate::stats::types::uses_daily_aggregates;

/// Mining charts page: difficulty and pool distribution in one scrollable list.
#[component]
pub fn MiningChartsPage() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let range = state.range;
    let overlay_flags = state.overlay_flags;
    let dashboard_data = state.dashboard_data;
    let retargets = state.retargets;
    let custom_from = state.custom_from;
    let custom_to = state.custom_to;
    let merged_mining_res = use_merged_mining_series(&state, true);
    let merged_mining_option = merged_mining_chart_option(
        merged_mining_res,
        &state,
        crate::stats::charts::merged_mining_tags_chart,
    );

    // Mining-specific data (pool dominance + empty blocks), stamped with its
    // window and guarded by a monotonic request generation so rapid range
    // switches (e.g. 1W -> 2Y) can never flash stale data or let an older
    // slower response overwrite a newer window.
    type MiningPayload = (
        Vec<crate::stats::types::MinerShare>,
        Vec<crate::stats::types::HistogramBucket>,
        Vec<crate::stats::types::HistogramBucket>,
    );
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (mining_data, set_mining_data) =
        signal(Option::<(WindowStamp, Result<MiningPayload, String>)>::None);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (mining_retry, set_mining_retry) = signal(0u32);
    #[cfg(feature = "hydrate")]
    {
        let req_gen: StoredValue<u64> = StoredValue::new(0);
        Effect::new(move |_| {
            let _retry = mining_retry.get();
            let r = range.get();
            let cf = custom_from.get();
            let ct = custom_to.get();
            let stamp = (r.clone(), cf.clone(), ct.clone());
            let my_gen = req_gen.get_value().wrapping_add(1);
            req_gen.set_value(my_gen);
            leptos::task::spawn_local(async move {
                let out = async move {
                    let stats = fetch_stats_summary_cached().await?;
                    let (from, to, from_ts, to_ts) =
                        resolve_window(&r, cf, ct, &stats).await?;

                    // An empty window, so nothing is fetched. The endpoints reject a
                    // reversed range and a 500 would read as a server fault rather
                    // than as a window holding no blocks.
                    if from > to {
                        return Ok::<_, String>((
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                        ));
                    }

                    // Derive daily vs per-block resolution from the actual
                    // resolved block span so short custom windows (e.g. 2 days)
                    // query per-block dominance rather than daily aggregates.
                    let is_daily =
                        uses_daily_aggregates(to.saturating_sub(from) + 1);

                    // Both empty-block charts are groupings, so they are aggregated
                    // server-side regardless of mode. Only pool dominance differs
                    // between per-block and daily. Fire all three concurrently.
                    let (empty_monthly_res, empty_by_pool_res, miners_res) =
                        join3(
                            fetch_empty_blocks_monthly(from, to),
                            fetch_empty_blocks_by_pool(from, to),
                            async move {
                                if is_daily {
                                    fetch_miner_dominance_daily(from_ts, to_ts)
                                        .await
                                } else {
                                    fetch_miner_dominance(from, to).await
                                }
                            },
                        )
                        .await;
                    let empty_monthly =
                        empty_monthly_res.map_err(|e| e.to_string())?;
                    let empty_by_pool =
                        empty_by_pool_res.map_err(|e| e.to_string())?;
                    let miners = miners_res.map_err(|e| e.to_string())?;
                    Ok::<_, String>((miners, empty_monthly, empty_by_pool))
                }
                .await;
                if req_gen.try_get_value() == Some(my_gen) {
                    let _ = set_mining_data.try_set(Some((stamp, out)));
                }
            });
        });
    }

    view! {
        <Title text="Bitcoin Mining Charts: Difficulty & Pools | We Hodl BTC"/>
        <Meta name="description" content="Bitcoin mining charts: hash rate, difficulty adjustments, mining pool share, HHI diversity index, merged mining, and empty block history."/>
        <crate::extras::schema::SocialMeta
            title="Bitcoin Mining Charts: Difficulty & Pools | We Hodl BTC"
            description="Bitcoin mining charts: hash rate, difficulty adjustments, mining pool share, HHI diversity index, merged mining, and empty block history."
            url="https://www.wehodlbtc.com/observatory/charts/mining"
            image="https://www.wehodlbtc.com/api/stats/og/page/charts-mining.png"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/charts/mining"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::DATASET_MINING/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("Mining Charts", "")])/>
        <ChartPageLayout
            title="Mining"
            description="Difficulty adjustments and mining pool distribution"
            tip=CHARTS_MINING_PAGE
            seo_text="Monitor Bitcoin's mining landscape. The difficulty chart tracks the network's computational security as it adjusts every 2,016 blocks. Pool distribution shows which mining pools are producing blocks, with OCEAN template miners identified individually. Empty blocks are tracked historically: 78,800 of the over 89,900 coinbase-only blocks in the chain are from 2009 and 2010, and they are rare today. This data shows that a block carried no user transactions, not why."
        >
            // Error overlay when any primary or secondary mining fetch fails
            {move || {
                let want = (range.get(), custom_from.get(), custom_to.get());
                let dash_err = matches!(
                    dashboard_data.get(),
                    Some((ref stamp, Err(_))) if *stamp == want
                );
                let mining_err = matches!(
                    mining_data.get(),
                    Some((ref stamp, Err(_))) if *stamp == want
                );
                let merged_err = matches!(
                    merged_mining_res.get(),
                    Some((ref stamp, Err(ref msg))) if *stamp == want && !msg.is_empty()
                );
                (dash_err || mining_err || merged_err).then(|| view! {
                    <DataLoadError on_retry=Callback::new(move |_| {
                        if dash_err {
                            dashboard_data.refetch();
                        }
                        if merged_err {
                            merged_mining_res.refetch();
                        }
                        if mining_err {
                            set_mining_data.set(None);
                            set_mining_retry.update(|n| *n = n.wrapping_add(1));
                        }
                    })/>
                })
            }}

            {
                // All chart signals at component level (persist across refetches)
                let diff_option = chart_memo!(dashboard_data, range, overlay_flags,
                    |blocks| crate::stats::charts::difficulty_chart(blocks),
                    |days| crate::stats::charts::difficulty_chart_daily(days)
                );
                let diff_ribbon_option = chart_memo!(dashboard_data, range, overlay_flags,
                    |blocks| crate::stats::charts::difficulty_ribbon_chart(blocks),
                    |days| crate::stats::charts::difficulty_ribbon_chart_daily(days)
                );
                let hash_rate_option = chart_memo!(dashboard_data, range, overlay_flags,
                    |blocks| crate::stats::charts::hash_rate_chart(blocks),
                    |days| crate::stats::charts::hash_rate_chart_daily(days)
                );
                // The daily arm needs the window's retarget blocks, which the
                // daily rows cannot supply: a day's mean difficulty is a
                // blend wherever a retarget lands mid-day.
                //
                // The fourth argument puts those rows in the cache key, and
                // it is load-bearing. `retargets` is derived from the
                // resolved days, so it cannot fetch until they land, and a
                // resource holds its previous value while refetching. Coming
                // from a per-block range it resolves to an empty list, and a
                // chart built from new days plus that stale empty list draws
                // "No difficulty adjustment in this range", which is
                // non-null and so was cached and re-served for the whole
                // session. Keyed on the rows, that answer belongs to the
                // empty list and is replaced when the real rows arrive.
                //
                // A pending or failed fetch still returns null, so the card
                // keeps its loading state rather than asserting an absence.
                let diff_adjustment_option = chart_memo!(dashboard_data, range, overlay_flags,
                    // First and last height plus the count: the rows are
                    // ordered and at most ~480 of them, so this identifies a
                    // window's retargets without hashing the whole list.
                    match retargets.get().map(|(_, r)| r.ok()) {
                        Some(Some(rows)) => format!(
                            "r{}:{}:{}",
                            rows.len(),
                            rows.first().map(|r| r.height).unwrap_or(0),
                            rows.last().map(|r| r.height).unwrap_or(0),
                        ),
                        Some(None) => "r:failed".to_string(),
                        None => "r:pending".to_string(),
                    },
                    |blocks| crate::stats::charts::difficulty_adjustment_chart(blocks),
                    |days| match retargets.get().map(|(_, r)| r.ok()) {
                        Some(Some(rows)) => crate::stats::charts::difficulty_adjustment_chart_daily(days, &rows),
                        _ => serde_json::Value::Null,
                    }
                );

                let miner_chart_option = Signal::derive(move || {
                    let want = (range.get(), custom_from.get(), custom_to.get());
                    let Some((stamp, Ok((ref miners, _, _)))) = mining_data.get() else {
                        return String::new();
                    };
                    if stamp != want {
                        return String::new();
                    }
                    let value = crate::stats::charts::miner_dominance_chart(miners);
                    serde_json::to_string(&value).unwrap_or_default()
                });
                let empty_blocks_option = Signal::derive(move || {
                    let want = (range.get(), custom_from.get(), custom_to.get());
                    let flags = overlay_flags.get();
                    let Some((stamp, Ok((_, ref monthly, _)))) = mining_data.get() else {
                        return String::new();
                    };
                    if stamp != want {
                        return String::new();
                    }
                    let mut value = crate::stats::charts::empty_blocks_chart(monthly);
                    if value.is_null() { return String::new(); }
                    crate::stats::charts::apply_overlays(&mut value, &flags, true);
                    crate::stats::charts::apply_scales(&mut value, &flags);
                    serde_json::to_string(&value).unwrap_or_default()
                });
                let empty_by_pool_option = Signal::derive(move || {
                    let want = (range.get(), custom_from.get(), custom_to.get());
                    let Some((stamp, Ok((_, _, ref by_pool)))) = mining_data.get() else {
                        return String::new();
                    };
                    if stamp != want {
                        return String::new();
                    }
                    let value = crate::stats::charts::empty_blocks_by_pool_chart(by_pool);
                    serde_json::to_string(&value).unwrap_or_default()
                });
                let diversity_option = Signal::derive(move || {
                    let want = (range.get(), custom_from.get(), custom_to.get());
                    let Some((stamp, Ok((ref miners, _, _)))) = mining_data.get() else {
                        return String::new();
                    };
                    if stamp != want {
                        return String::new();
                    }
                    let value = crate::stats::charts::mining_diversity_chart(miners);
                    serde_json::to_string(&value).unwrap_or_default()
                });

                view! {
                    <div class="space-y-10">
                        <SectionHeading id="section-difficulty" title="Difficulty" tip=CHARTS_SEC_DIFFICULTY/>
                        <ChartCard title="Difficulty" description=chart_desc(range, "Mining difficulty per block, adjusts every 2,016 blocks (~2 weeks)", "Daily mining difficulty, adjusts every 2,016 blocks (~2 weeks)") chart_id="chart-difficulty" option=diff_option/>
                        <ChartCard title="Hash Rate" description=chart_desc(range, "Estimated hashes per second the network is computing, derived from difficulty", "Estimated daily hash rate, derived from difficulty") chart_id="chart-hash-rate" option=hash_rate_option/>
                        <ChartCard title="Difficulty Adjustment" description=chart_desc(range, "How much difficulty moved at each retarget, every 2,016 blocks", "How much difficulty moved at each retarget, every 2,016 blocks") chart_id="chart-diff-adjustment" option=diff_adjustment_option/>
                        <ChartCard title="Difficulty Ribbon" description=chart_desc(range, "Seven moving averages of difficulty, from 9 to 128 blocks. Every series here is a smoothed average", "Seven moving averages of difficulty, from 7 to 128 days. Every series here is a smoothed average") chart_id="chart-diff-ribbon" option=diff_ribbon_option/>

                        <SectionHeading id="section-pools" title="Mining Pools" tip=CHARTS_SEC_MINING_POOLS/>
                        <ChartCard title="Mining Pool Share" description="Share of blocks in the range by identified pool, with unattributed blocks kept separate" chart_id="chart-miner-dominance" option=miner_chart_option/>
                        <ChartCard title="Mining Diversity Index" description="Herfindahl-Hirschman Index (HHI) measuring mining concentration. Conventionally below 1,000 is competitive and above 1,800 is concentrated" chart_id="chart-diversity" option=diversity_option/>
                        <ChartCard title="Empty Blocks" description="Blocks carrying only the coinbase transaction, mostly from the early chain: 78,800 are from 2009 and 2010" chart_id="chart-empty-blocks" option=empty_blocks_option/>
                        <ChartCard title="Empty Blocks by Pool" description="Coinbase-only blocks in the range, grouped by the pool that mined them" chart_id="chart-empty-by-pool" option=empty_by_pool_option/>
                        <ChartCard title="Merged Mining Commitments" description=chart_desc(range, "Trailing 12-block (~2h) rolling count of blocks carrying merged-mining commitments in coinbase OP_RETURN outputs", "Daily blocks carrying merged-mining commitments in coinbase OP_RETURN outputs by protocol") chart_id="chart-merged-mining-tags" option=merged_mining_option/>
                    </div>
                }
            }
        </ChartPageLayout>
    }
}
