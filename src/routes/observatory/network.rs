//! Network charts page: Blocks, Adoption, and Transactions in a single scrollable list.
//!
//! All charts render in one flat page with section headings. IntersectionObserver
//! lazy-inits ECharts so offscreen charts don't compute until scrolled into view.

use leptos::prelude::*;
use leptos_meta::*;

use super::components::*;
use super::helpers::{
    chart_desc, extended_chart_option, use_extended_series, WindowStamp,
};
use super::shared::*;
use crate::chart_memo;
#[cfg(feature = "hydrate")]
use crate::stats::types::uses_daily_aggregates;

/// Network charts page: blocks, adoption, and transaction metrics in one scrollable list.
#[component]
pub fn NetworkChartsPage() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let range = state.range;
    let custom_from = state.custom_from;
    let custom_to = state.custom_to;
    let overlay_flags = state.overlay_flags;
    let dashboard_data = state.dashboard_data;
    let extended_res = use_extended_series(&state, true);
    let coinjoin_option = extended_chart_option(
        extended_res,
        &state,
        crate::stats::charts::coinjoin_activity_chart,
    );
    let timelocks_option = extended_chart_option(
        extended_res,
        &state,
        crate::stats::charts::timelocks_spending_chart,
    );
    let witness_split_option = extended_chart_option(
        extended_res,
        &state,
        crate::stats::charts::witness_split_chart,
    );
    let utxo_value_option = extended_chart_option(
        extended_res,
        &state,
        crate::stats::charts::utxo_value_by_type_chart,
    );

    // All chart signals created at component level so they persist across data refetches.
    // chart_memo! returns empty string when data is None (loading), individual charts
    // show their own skeleton. This prevents unmounting during range changes, preserving
    // fullscreen and toggle state.

    // ── Blocks ────────────────────────────────────────
    let size_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::block_size_chart(blocks),
        |days| crate::stats::charts::block_size_chart_daily(days)
    );
    let weight_util_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::weight_utilization_chart(blocks),
        |days| crate::stats::charts::weight_utilization_chart_daily(days)
    );
    let tx_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::tx_count_chart(blocks),
        |days| crate::stats::charts::tx_count_chart_daily(days)
    );
    let avg_tx_size_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::avg_tx_size_chart(blocks),
        |days| crate::stats::charts::avg_tx_size_chart_daily(days)
    );
    let interval_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::block_interval_chart(blocks),
        |days| crate::stats::charts::block_interval_chart_daily(days)
    );
    let tps_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::tps_chart(blocks),
        |days| crate::stats::charts::tps_chart_daily(days)
    );

    // Tracked through a `Memo` rather than read untracked. The live stats
    // arrive after the first render, so an untracked read left the disk series
    // permanently absent here too; a memo rebuilds when the number moves
    // rather than on every live tick. Same fix as the single-chart view.
    let disk_size_gb = Memo::new(move |_| {
        state
            .cached_live
            .get()
            .map(|s| s.network.chain_size_gb)
            .unwrap_or(0.0)
    });

    let chain_size_option = Signal::derive(move || {
        let _r = range.get();
        let flags = overlay_flags.get();
        let disk_gb = disk_size_gb.get();
        let offset = state.chain_size_offset.get().map(|(_, b)| b).unwrap_or(0);
        let chain_total = state.chain_size_total.get().unwrap_or(0);
        dashboard_data
            .get()
            .and_then(|(_, r)| r.ok())
            .map(|data| {
                let (mut value, is_daily) = match data {
                    DashboardData::PerBlock(ref blocks) => (
                        crate::stats::charts::chain_size_chart(
                            blocks,
                            disk_gb,
                            offset,
                            chain_total,
                        ),
                        false,
                    ),
                    DashboardData::Daily(ref days) => (
                        crate::stats::charts::chain_size_chart_daily(
                            days,
                            disk_gb,
                            offset,
                            chain_total,
                        ),
                        true,
                    ),
                };
                if value.is_null() {
                    return String::new();
                }
                crate::stats::charts::apply_overlays(
                    &mut value, &flags, is_daily,
                );
                crate::stats::charts::apply_scales(&mut value, &flags);
                serde_json::to_string(&value).unwrap_or_default()
            })
            .unwrap_or_default()
    });

    // Shared server-side histogram fetch for daily/long ranges: one
    // fetch_stats_summary + one resolve_window + two parallel histogram calls,
    // stamped with its window and guarded by a monotonic generation so rapid
    // range switches never flash or overwrite with stale range data.
    type HistogramPair = (
        Option<Vec<crate::stats::types::HistogramBucket>>,
        Option<Vec<crate::stats::types::HistogramBucket>>,
    );
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (histograms_server, set_histograms_server) =
        signal(Option::<(WindowStamp, Option<HistogramPair>)>::None);
    #[cfg(feature = "hydrate")]
    {
        let req_gen: StoredValue<u64> = StoredValue::new(0);
        Effect::new(move |_| {
            let r = range.get();
            let cf = custom_from.get();
            let ct = custom_to.get();
            let stamp = (r.clone(), cf.clone(), ct.clone());
            let my_gen = req_gen.get_value().wrapping_add(1);
            req_gen.set_value(my_gen);
            leptos::task::spawn_local(async move {
                let res = async move {
                    let n =
                        crate::routes::observatory::helpers::range_to_blocks(&r);
                    if r != "custom" && !uses_daily_aggregates(n) {
                        return None;
                    }
                    let stats = crate::routes::observatory::helpers::fetch_stats_summary_cached()
                        .await
                        .ok()?;
                    let (from, to, from_ts, to_ts) =
                        crate::routes::observatory::helpers::resolve_window(
                            &r, cf, ct, &stats,
                        )
                        .await
                        .ok()?;
                    if from > to || from_ts > to_ts {
                        return Some((Some(Vec::new()), Some(Vec::new())));
                    }
                    // Short custom windows use PerBlock dashboard data and
                    // build histograms client-side without server bucket queries.
                    if !uses_daily_aggregates(to.saturating_sub(from) + 1) {
                        return None;
                    }
                    let (fullness_res, time_res) =
                        crate::routes::observatory::helpers::join2(
                            crate::stats::server_fns::fetch_fullness_histogram(
                                from_ts, to_ts,
                            ),
                            crate::stats::server_fns::fetch_block_time_histogram(
                                from_ts, to_ts,
                            ),
                        )
                        .await;
                    Some((fullness_res.ok(), time_res.ok()))
                }
                .await;
                if req_gen.try_get_value() == Some(my_gen) {
                    let _ = set_histograms_server.try_set(Some((stamp, res)));
                }
            });
        });
    }

    let fullness_dist_option = Signal::derive(move || {
        let _r = range.get();
        dashboard_data
            .get()
            .and_then(|(_, r)| r.ok())
            .map(|data| {
                let value = match data {
                    DashboardData::PerBlock(ref blocks) => {
                        crate::stats::charts::block_fullness_distribution_chart(
                            blocks,
                        )
                    }
                    DashboardData::Daily(_) => return String::new(),
                };
                serde_json::to_string(&value).unwrap_or_default()
            })
            .unwrap_or_default()
    });
    let fullness_combined = Signal::derive(move || {
        let want = (range.get(), custom_from.get(), custom_to.get());
        let local = fullness_dist_option.get();
        if !local.is_empty() {
            return local;
        }
        histograms_server
            .get()
            .filter(|(stamp, _)| *stamp == want)
            .and_then(|(_, pair)| pair)
            .and_then(|(f, _)| f)
            .map(|buckets| {
                let value =
                    crate::stats::charts::block_fullness_histogram_from_buckets(
                        &buckets,
                    );
                serde_json::to_string(&value).unwrap_or_default()
            })
            .unwrap_or_default()
    });

    let fullness_dist_pct_option = Signal::derive(move || {
        let _r = range.get();
        dashboard_data.get().and_then(|(_, r)| r.ok()).map(|data| {
            let value = match data {
                DashboardData::PerBlock(ref blocks) =>
                    crate::stats::charts::block_fullness_distribution_pct_chart(blocks),
                DashboardData::Daily(_) => return String::new(),
            };
            serde_json::to_string(&value).unwrap_or_default()
        }).unwrap_or_default()
    });
    let fullness_combined_pct = Signal::derive(move || {
        let want = (range.get(), custom_from.get(), custom_to.get());
        let local = fullness_dist_pct_option.get();
        if !local.is_empty() {
            return local;
        }
        histograms_server
            .get()
            .filter(|(stamp, _)| *stamp == want)
            .and_then(|(_, pair)| pair)
            .and_then(|(f, _)| f)
            .map(|buckets| {
                let value =
                    crate::stats::charts::block_fullness_histogram_from_buckets_pct(
                        &buckets,
                    );
                serde_json::to_string(&value).unwrap_or_default()
            })
            .unwrap_or_default()
    });
    let (fullness_pct_mode, set_fullness_pct_mode) = signal(true);
    let fullness_toggled = Signal::derive(move || {
        if fullness_pct_mode.get() {
            fullness_combined_pct.get()
        } else {
            fullness_combined.get()
        }
    });

    let time_dist_option = Signal::derive(move || {
        let _r = range.get();
        dashboard_data
            .get()
            .and_then(|(_, r)| r.ok())
            .map(|data| {
                let value = match data {
                    DashboardData::PerBlock(ref blocks) => {
                        crate::stats::charts::block_time_distribution_chart(
                            blocks,
                        )
                    }
                    DashboardData::Daily(_) => return String::new(),
                };
                serde_json::to_string(&value).unwrap_or_default()
            })
            .unwrap_or_default()
    });
    let time_combined = Signal::derive(move || {
        let want = (range.get(), custom_from.get(), custom_to.get());
        let local = time_dist_option.get();
        if !local.is_empty() {
            return local;
        }
        histograms_server
            .get()
            .filter(|(stamp, _)| *stamp == want)
            .and_then(|(_, pair)| pair)
            .and_then(|(_, t)| t)
            .map(|buckets| {
                let value =
                    crate::stats::charts::block_time_histogram_from_buckets(
                        &buckets,
                    );
                serde_json::to_string(&value).unwrap_or_default()
            })
            .unwrap_or_default()
    });

    let time_dist_pct_option = Signal::derive(move || {
        let _r = range.get();
        dashboard_data
            .get()
            .and_then(|(_, r)| r.ok())
            .map(|data| {
                let value = match data {
                    DashboardData::PerBlock(ref blocks) => {
                        crate::stats::charts::block_time_distribution_pct_chart(
                            blocks,
                        )
                    }
                    DashboardData::Daily(_) => return String::new(),
                };
                serde_json::to_string(&value).unwrap_or_default()
            })
            .unwrap_or_default()
    });
    let time_combined_pct = Signal::derive(move || {
        let want = (range.get(), custom_from.get(), custom_to.get());
        let local = time_dist_pct_option.get();
        if !local.is_empty() {
            return local;
        }
        histograms_server
            .get()
            .filter(|(stamp, _)| *stamp == want)
            .and_then(|(_, pair)| pair)
            .and_then(|(_, t)| t)
            .map(|buckets| {
                let value =
                    crate::stats::charts::block_time_histogram_from_buckets_pct(
                        &buckets,
                    );
                serde_json::to_string(&value).unwrap_or_default()
            })
            .unwrap_or_default()
    });
    let (time_pct_mode, set_time_pct_mode) = signal(true);
    let time_toggled = Signal::derive(move || {
        if time_pct_mode.get() {
            time_combined_pct.get()
        } else {
            time_combined.get()
        }
    });

    let propagation_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::block_propagation_chart(blocks),
        |_days| crate::stats::charts::no_daily_builder_chart(
            "Rapid Consecutive Blocks"
        )
    );

    let weekday_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::weekday_activity_chart(blocks),
        |days| crate::stats::charts::weekday_activity_chart_daily(days)
    );

    // ── Adoption ──────────────────────────────────────
    let segwit_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::segwit_adoption_chart(blocks),
        |days| crate::stats::charts::segwit_adoption_chart_daily(days)
    );
    let taproot_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::taproot_chart(blocks),
        |days| crate::stats::charts::taproot_chart_daily(days)
    );
    let witness_version_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::witness_version_chart(blocks),
        |days| crate::stats::charts::witness_version_chart_daily(days)
    );
    let witness_pct_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::witness_version_pct_chart(blocks),
        |days| crate::stats::charts::witness_version_pct_chart_daily(days)
    );
    let witness_tx_pct_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::witness_version_tx_pct_chart(blocks),
        |days| crate::stats::charts::witness_version_tx_pct_chart_daily(days)
    );
    let address_type_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::address_type_chart(blocks),
        |days| crate::stats::charts::address_type_chart_daily(days)
    );
    let address_type_pct_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::address_type_pct_chart(blocks),
        |days| crate::stats::charts::address_type_pct_chart_daily(days)
    );
    let taproot_spend_type_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::taproot_spend_type_chart(blocks),
        |days| crate::stats::charts::taproot_spend_type_chart_daily(days)
    );
    let witness_share_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::witness_share_chart(blocks),
        |days| crate::stats::charts::witness_share_chart_daily(days)
    );
    let cumulative_adoption_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::cumulative_adoption_chart(blocks),
        |days| crate::stats::charts::cumulative_adoption_chart_daily(days)
    );
    let multi_velocity_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::multi_velocity_chart(blocks),
        |days| crate::stats::charts::multi_velocity_chart_daily(days)
    );
    let sunset_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::address_sunset_chart(blocks),
        |days| crate::stats::charts::address_sunset_chart_daily(days)
    );

    // ── Transactions ──────────────────────────────────
    let rbf_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::rbf_chart(blocks),
        |days| crate::stats::charts::rbf_chart_daily(days)
    );
    let utxo_flow_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::utxo_flow_chart(blocks),
        |days| crate::stats::charts::utxo_flow_chart_daily(days)
    );
    let batching_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::batching_chart(blocks),
        |days| crate::stats::charts::batching_chart_daily(days)
    );
    let largest_tx_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::largest_tx_chart(blocks),
        |days| crate::stats::charts::largest_tx_chart_daily(days)
    );
    let tx_density_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::tx_density_chart(blocks),
        |days| crate::stats::charts::tx_density_chart_daily(days)
    );
    let utxo_growth_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::utxo_growth_chart(blocks),
        |days| crate::stats::charts::utxo_growth_chart_daily(days)
    );
    let tx_type_evolution_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::tx_type_evolution_chart(blocks),
        |_days| crate::stats::charts::no_daily_builder_chart(
            "Transaction Type Share"
        )
    );

    view! {
        <Title text="Bitcoin Network Charts: Blocks, Adoption & Transactions | We Hodl BTC"/>
        <Meta name="description" content="Bitcoin network analytics: block size, weight utilization, transaction count, chain size growth, SegWit and Taproot adoption, UTXO set value by script type, witness split, CoinJoin activity, timelocks, and RBF trends."/>
        <crate::extras::schema::SocialMeta
            title="Bitcoin Network Charts: Blocks, Adoption & Transactions | We Hodl BTC"
            description="Bitcoin network analytics: block size, weight utilization, transaction count, chain size growth, SegWit and Taproot adoption, UTXO set value by script type, witness split, CoinJoin activity, timelocks, and RBF trends."
            url="https://www.wehodlbtc.com/observatory/charts/network"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/charts/network"/>
        <ChartPageLayout
            title="Network"
            description="Block size, weight, intervals, adoption trends, and transaction metrics"
            seo_text="Explore Bitcoin's network fundamentals from the genesis block to the latest tip. Block size and weight utilization show how full blocks are relative to the 4 million weight unit consensus limit. Transaction counts and block intervals reveal network throughput and how widely block intervals scatter around their ten-minute average. Chain size growth charts the cumulative blockchain footprint since 2009. Adoption and transaction charts track the shift from legacy P2PKH to SegWit and Taproot, continuous UTXO set value across every script type, SegWit v0 versus Taproot witness bytes, CoinJoin activity, timelocks, and RBF signaling."
        >
            // Error overlay (only on actual errors for the active window, not during refetch)
            {move || {
                let want = (range.get(), custom_from.get(), custom_to.get());
                let dash_err = matches!(
                    dashboard_data.get(),
                    Some((ref stamp, Err(_))) if *stamp == want
                );
                let ext_err = matches!(
                    extended_res.get(),
                    Some((ref stamp, Err(ref msg))) if *stamp == want && !msg.is_empty()
                );
                (dash_err || ext_err).then(|| view! {
                    <DataLoadError on_retry=Callback::new(move |_| {
                        if dash_err {
                            dashboard_data.refetch();
                        }
                        if ext_err {
                            extended_res.refetch();
                        }
                    })/>
                })
            }}

            <div class="space-y-10">
                // ── Blocks ───────────────────────────────
                <SectionHeading id="section-blocks" title="Blocks"/>
                <ChartCard title="Transaction Count" description=chart_desc(range, "Number of transactions included in each block", "Average number of transactions per block each day") chart_id="chart-txcount" option=tx_option/>
                <ChartCard title="Transactions per Second" description=chart_desc(range, "Transactions in each block over the seconds since the previous one", "Each day's transactions over the 86,400 seconds in a day") chart_id="chart-tps" option=tps_option/>
                <ChartCard title="Block Size" description=chart_desc(range, "How large each block is in megabytes", "Average block size per day in megabytes") chart_id="chart-size" option=size_option/>
                <ChartCard title="Weight Utilization" description=chart_desc(range, "How full each block is, as a percentage of the 4 million weight unit limit", "Average daily weight utilization as a percentage of the 4 million weight unit limit") chart_id="chart-weight-util" option=weight_util_option/>
                <ChartCard title="Block Interval" description=chart_desc(range, "Minutes between consecutive blocks. Target is 10 minutes", "Each day's 1,440 minutes divided by the blocks it produced. Target is 10 minutes") chart_id="chart-interval" option=interval_option/>
                <ChartCard title="Avg Transaction Size" description=chart_desc(range, "Average serialized size of a transaction in bytes, including header and coinbase", "Daily average serialized transaction size in bytes (block bytes over transactions)") chart_id="chart-avg-tx-size" option=avg_tx_size_option/>
                <ChartCard title="Chain Size Growth" description="Total blockchain size over time, showing how fast the chain is growing" chart_id="chart-chain-size" option=chain_size_option/>
                <ChartCard title="Weekday Activity" description="Average transaction count and fees per block, grouped by UTC day of the week" chart_id="chart-weekday" option=weekday_option/>
                <ChartCard title="Block Fullness Distribution" description="Distribution of blocks by weight utilization percentage, from near-empty to full" chart_id="chart-fullness-dist" option=fullness_toggled>
                    <button
                        class=move || if fullness_pct_mode.get() { "text-xs px-2 py-1 rounded-md cursor-pointer transition-colors bg-[#f7931a]/20 text-[#f7931a]" } else { "text-xs px-2 py-1 rounded-md cursor-pointer transition-colors bg-white/10 text-white/50" }
                        on:click=move |_| set_fullness_pct_mode.update(|v| *v = !*v)
                    >
                        {move || if fullness_pct_mode.get() { "%" } else { "#" }}
                    </button>
                </ChartCard>
                <ChartCard title="Block Time Distribution" description="How long each block waited for the one before it. Ten minutes is the average, not the typical gap" chart_id="chart-time-dist" option=time_toggled>
                    <button
                        class=move || if time_pct_mode.get() { "text-xs px-2 py-1 rounded-md cursor-pointer transition-colors bg-[#f7931a]/20 text-[#f7931a]" } else { "text-xs px-2 py-1 rounded-md cursor-pointer transition-colors bg-white/10 text-white/50" }
                        on:click=move |_| set_time_pct_mode.update(|v| *v = !*v)
                    >
                        {move || if time_pct_mode.get() { "%" } else { "#" }}
                    </button>
                </ChartCard>
                <ChartCard title="Rapid Consecutive Blocks" description="Consecutive blocks whose header timestamps are less than 60 seconds apart. Miners set these timestamps, so this does not measure network propagation" chart_id="chart-propagation" option=propagation_option/>

                // ── Adoption ─────────────────────────────
                <SectionHeading id="section-adoption" title="Adoption"/>
                <ChartCard title="SegWit Adoption" description=chart_desc(range, "Percentage of transactions using Segregated Witness", "Daily share of transactions using Segregated Witness") chart_id="chart-segwit" option=segwit_option/>
                <ChartCard title="Taproot Outputs" description=chart_desc(range, "New Taproot (P2TR) outputs created per block", "Average Taproot (P2TR) outputs created per block each day") chart_id="chart-taproot" option=taproot_option/>
                <ChartCard title="Address Type Count" description=chart_desc(range, "Counts of outputs by script type in each block, one band per type", "Daily totals of outputs by script type, one band per type") chart_id="chart-address-types" option=address_type_option/>
                <ChartCard title="Address Type Share" description="Each of the six payment output types as a percentage of their combined total" chart_id="chart-address-types-pct" option=address_type_pct_option/>
                <ChartCard title="Output Type Breakdown" description="SegWit v0, Taproot and other outputs as a percentage of all outputs" chart_id="chart-witness-tx-pct" option=witness_tx_pct_option/>
                <ChartCard title="Witness Version Count" description=chart_desc(range, "SegWit v0 (P2WPKH + P2WSH) against Taproot (P2TR) output counts per block", "Daily average SegWit v0 against Taproot output counts") chart_id="chart-witness-versions" option=witness_version_option/>
                <ChartCard title="Witness Version Share" description="Native SegWit v0 against Taproot as a percentage of those two witness output types" chart_id="chart-witness-pct" option=witness_pct_option/>
                <ChartCard title="Taproot Spend Types" description=chart_desc(range, "Key-path against script-path spends per block. Which spends revealed a script and which revealed nothing", "Daily average key-path against script-path spends. Which spends revealed a script and which revealed nothing") chart_id="chart-taproot-spend-types" option=taproot_spend_type_option/>
                <ChartCard title="Witness Data Share" description="Witness data as a percentage of serialized block size" chart_id="chart-witness-share" option=witness_share_option/>
                <ChartCard title="Cumulative Adoption" description=chart_desc(range, "Running total of native SegWit v0 and Taproot outputs created within this range. Select ALL for the full stored history", "Running total of native SegWit v0 and Taproot outputs created within this range. Select ALL for the full stored history") chart_id="chart-cumulative-adoption" option=cumulative_adoption_option/>
                <ChartCard title="Adoption Velocity" description=chart_desc(range, "Change in each output type's share of outputs, in percentage points: a 144-block average against the same average 144 blocks earlier", "Change in each output type's share of outputs, in percentage points: a 30-day average against the same average 30 days earlier") chart_id="chart-multi-velocity" option=multi_velocity_option/>
                <ChartCard title="P2PKH Sunset Tracker" description=chart_desc(range, "Share of outputs paying the legacy '1...' address type, with reference lines at 10% and 5%", "Share of outputs paying the legacy '1...' address type, with a 90-day average and reference lines at 10% and 5%") chart_id="chart-p2pkh-sunset" option=sunset_option/>

                // ── Transactions ─────────────────────────
                <SectionHeading id="section-tx-metrics" title="Transactions"/>
                <ChartCard title="Explicit RBF Signaling" description=chart_desc(range, "Share of each block's transactions whose inputs signal replaceability under BIP 125", "Daily share of transactions signaling replaceability under BIP 125") chart_id="chart-rbf" option=rbf_option/>
                <ChartCard title="UTXO Flow" description=chart_desc(range, "Inputs spent against outputs created per block. The gap includes unspendable outputs like OP_RETURN", "Daily average inputs spent against outputs created per block. The gap includes unspendable outputs like OP_RETURN") chart_id="chart-utxo-flow" option=utxo_flow_option/>
                <ChartCard title="Transaction Batching" description=chart_desc(range, "Average inputs and outputs per transaction in each block", "Daily average inputs and outputs per transaction") chart_id="chart-batching" option=batching_option/>
                <ChartCard title="Largest Transaction" description=chart_desc(range, "Size of the largest transaction in each block, in kilobytes", "Largest transaction (per-block ranges only)") chart_id="chart-largest-tx" option=largest_tx_option/>
                <ChartCard title="Transaction Density" description=chart_desc(range, "Transactions per 1,000 serialized bytes of block space", "Daily transaction density (total transactions over total serialized kilobytes)") chart_id="chart-tx-density" option=tx_density_option/>
                <ChartCard title="UTXO Growth Rate" description=chart_desc(range, "Net change in the spendable output set per block: every output created, less unspendable outputs, less inputs consumed (coinbase included)", "Net change in the spendable output set per day: every output created, less unspendable outputs, less inputs consumed (coinbase included)") chart_id="chart-utxo-growth" option=utxo_growth_option/>
                <ChartCard title="UTXO Set Value by Script Type" description=chart_desc(range, "Total unspent BTC held across every Bitcoin script type, tracked block by block from cumulative UTXO deltas", "Total unspent BTC held across every Bitcoin script type at the end of each UTC day") chart_id="chart-utxo-value-by-type" option=utxo_value_option/>
                <ChartCard title="Transaction Type Share" description="Breakdown of transactions by input type: Legacy (non-witness), SegWit v0, and Taproot" chart_id="chart-tx-type-evolution" option=tx_type_evolution_option/>
                <ChartCard title="CoinJoin Activity" description=chart_desc(range, "Detected equal-output collaborative transactions per block with a 144-block moving average", "Daily totals of detected equal-output collaborative transactions with a 7-day moving average") chart_id="chart-coinjoin-activity" option=coinjoin_option/>
                <ChartCard title="Timelocks & Spending Features" description=chart_desc(range, "Block-height nLockTime, timestamp nLockTime, CSV relative timelock inputs, and non-SIGHASH_ALL inputs per block", "Daily totals of nLockTime transactions, CSV relative timelock inputs, and non-SIGHASH_ALL inputs") chart_id="chart-timelocks-spending" option=timelocks_option/>
                <ChartCard title="SegWit v0 vs Taproot Witness Data" description=chart_desc(range, "Per-input witness stack bytes split between SegWit v0 and Taproot (P2TR), in decimal megabytes", "Daily per-input witness stack bytes split between SegWit v0 and Taproot, in decimal megabytes") chart_id="chart-witness-split" option=witness_split_option/>
            </div>
        </ChartPageLayout>
    }
}
