//! Fee charts: total fees per block, avg fee per tx, median fee rate, fee rate
//! bands (10th/50th/90th percentiles), and subsidy-vs-fees breakdown.
//!
//! Shows how miners are compensated and the long-term transition from block
//! subsidy to fee-based security as each halving cuts the subsidy in half.

use leptos::prelude::*;
use leptos_meta::*;

use super::components::*;
use super::helpers::{chart_desc, extended_chart_option, use_extended_series};
use super::metric_tips::CHARTS_FEES_PAGE;
use super::shared::*;
use crate::chart_memo;

/// Fee charts page showing miner revenue composition and fee pressure over time.
#[component]
pub fn FeeChartsPage() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let range = state.range;
    let overlay_flags = state.overlay_flags;
    let dashboard_data = state.dashboard_data;
    let extended_res = use_extended_series(&state, true);
    let sub1_zerofee_option = extended_chart_option(
        extended_res,
        &state,
        crate::stats::charts::sub1_zerofee_txs_chart,
    );
    let unclaimed_rewards_option = extended_chart_option(
        extended_res,
        &state,
        crate::stats::charts::unclaimed_rewards_chart,
    );

    // Fee unit toggle: created OUTSIDE the reactive closure
    let fee_unit = Signal::derive(|| "btc".to_string());

    // All chart signals at component level (persist across refetches).
    let fees_option = Signal::derive(move || {
        let _r = range.get();
        let unit = fee_unit.get();
        let flags = overlay_flags.get();
        dashboard_data
            .get()
            .and_then(|(_, r)| r.ok())
            .map(|data| {
                let (mut value, is_daily) = match data {
                    DashboardData::PerBlock(ref blocks) => (
                        crate::stats::charts::fees_chart_unit(blocks, &unit),
                        false,
                    ),
                    DashboardData::Daily(ref days) => (
                        crate::stats::charts::fees_chart_daily_unit(
                            days, &unit,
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

    let subsidy_fees_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::subsidy_vs_fees_chart(blocks),
        |days| crate::stats::charts::subsidy_vs_fees_chart_daily(days)
    );

    let avg_fee_tx_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::avg_fee_per_tx_chart(blocks),
        |days| crate::stats::charts::avg_fee_per_tx_chart_daily(days)
    );

    let median_rate_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::median_fee_rate_chart(blocks),
        |days| crate::stats::charts::median_fee_rate_chart_daily(days)
    );

    let fee_revenue_share_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::fee_revenue_share_chart(blocks),
        |days| crate::stats::charts::fee_revenue_share_chart_daily(days)
    );

    let btc_volume_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::btc_volume_chart(blocks),
        |days| crate::stats::charts::btc_volume_chart_daily(days)
    );

    let fee_pressure_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::fee_pressure_chart(blocks),
        |_days| crate::stats::charts::no_daily_builder_chart(
            "Fee Pressure vs Block Space"
        )
    );
    let halving_era_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::halving_era_chart(blocks),
        |days| crate::stats::charts::halving_era_chart_daily(days)
    );
    let fee_heatmap_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::fee_rate_heatmap_chart(blocks),
        |_days| crate::stats::charts::no_daily_builder_chart("Fee Rate Bands")
    );
    let max_tx_fee_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::max_tx_fee_chart(blocks),
        |_days| crate::stats::charts::no_daily_builder_chart(
            "Max Transaction Fee"
        )
    );
    let protocol_fees_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::protocol_fee_breakdown_chart(blocks),
        |days| crate::stats::charts::protocol_fee_breakdown_chart_daily(days)
    );

    view! {
        <Title text="Bitcoin Fee Charts: Rates & Miner Revenue | We Hodl BTC"/>
        <Meta name="description" content="Bitcoin fee charts from genesis to present: median fee rates, fee percentiles, total fees per block, subsidy vs fee share, and protocol fees."/>
        <crate::extras::schema::SocialMeta
            title="Bitcoin Fee Charts: Rates & Miner Revenue | We Hodl BTC"
            description="Bitcoin fee charts from genesis to present: median fee rates, fee percentiles, total fees per block, subsidy vs fee share, and protocol fees."
            url="https://www.wehodlbtc.com/observatory/charts/fees"
            image="https://www.wehodlbtc.com/api/stats/og/page/charts-fees.png"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/charts/fees"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::DATASET_FEES/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("Fee Charts", "")])/>
        <ChartPageLayout
            title="Fees"
            description="Transaction fees earned by miners and the block reward breakdown"
            tip=CHARTS_FEES_PAGE
            seo_text="Track how Bitcoin miners are compensated. Total fees per block show the demand for block space in real time, while the subsidy versus fees breakdown reveals the long-term transition from block reward to fee-based security as each halving cuts the subsidy in half."
        >
            // Error overlay (only for the active window)
            {move || {
                let want = (
                    range.get(),
                    state.custom_from.get(),
                    state.custom_to.get(),
                );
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
                <ChartCard
                    title="Total Fees per Block"
                    description=chart_desc(range, "Total transaction fees earned by miners in each block", "Average daily transaction fees earned by miners per block")
                                chart_id="chart-fees"
                                option=fees_option
                            />
                            <ChartCard
                                title="Median Fee Rate"
                                description=chart_desc(range, "Median fee rate across all transactions in each block", "Each block's median fee rate, averaged over the day")
                                chart_id="chart-median-rate"
                                option=median_rate_option
                            />
                            <ChartCard
                                title="Fee Rate Bands"
                                description="Fee rate percentiles from p10 to p90, the central 80% of each block's transactions. Click legend items to toggle lines"
                                chart_id="chart-fee-heatmap"
                                option=fee_heatmap_option
                            />
                            <ChartCard
                                title="Avg Fee per Transaction"
                                description=chart_desc(range, "Average fee paid per transaction in satoshis (excludes coinbase)", "Daily average fee per transaction in satoshis")
                                chart_id="chart-avg-fee-tx"
                                option=avg_fee_tx_option
                            />
                            <ChartCard
                                title="Subsidy vs Fees"
                                description=chart_desc(range, "The two parts of what a miner collects per block: the subsidy, which halves on a fixed schedule, and fees, which do not", "The two parts of what a miner collects, averaged per block over each day: the subsidy, which halves on a fixed schedule, and fees, which do not")
                                chart_id="chart-subsidy-fees"
                                option=subsidy_fees_option
                            />
                            <ChartCard
                                title="Fee Revenue Share"
                                description=chart_desc(range, "Percentage of total block reward that comes from fees rather than subsidy", "Each day's fee revenue as a percentage of that day's total block reward")
                                chart_id="chart-fee-revenue-share"
                                option=fee_revenue_share_option
                            />
                            <ChartCard
                                title="BTC Transferred Volume"
                                description=chart_desc(range, "Total non-coinbase output value per block in BTC", "Daily total non-coinbase output value in BTC")
                                chart_id="chart-btc-volume"
                                option=btc_volume_option
                            />
                            <ChartCard
                                title="Halving Era Comparison"
                                description="Four block metrics compared across the halving eras present in the selected range, each normalized to its own highest era"
                                chart_id="chart-halving-era"
                                option=halving_era_option
                            />
                            <ChartCard
                                title="Fee Pressure vs Block Space"
                                description="Each block placed by how full it was against its median fee rate"
                                chart_id="chart-fee-pressure"
                                option=fee_pressure_option
                            />
                            <ChartCard
                                title="Max Transaction Fee"
                                description="The highest single transaction fee in each block, in BTC"
                                chart_id="chart-max-tx-fee"
                                option=max_tx_fee_option

                            />
                            <ChartCard
                                title="Inscription and Runes Fees"
                                description=chart_desc(range, "Fees paid by transactions carrying inscription data and by transactions carrying Runes data. A transaction carrying both counts in both lines", "Each day's fees from transactions carrying inscription data and from transactions carrying Runes data, averaged per block. A transaction carrying both counts in both lines")
                                chart_id="chart-protocol-fees"
                                option=protocol_fees_option

                            />
                            <ChartCard
                                title="Sub-1 sat/vB & Zero-Fee Transactions"
                                description=chart_desc(range, "Non-coinbase transactions paying strictly under 1 sat/vB and transactions paying exactly 0 sats per block", "Daily totals of sub-1 sat/vB and zero-fee non-coinbase transactions")
                                chart_id="chart-sub1-zerofee-txs"
                                option=sub1_zerofee_option
                            />
                            <ChartCard
                                title="Cumulative Unclaimed Block Rewards"
                                description=chart_desc(range, "Running total of BTC permanently left unclaimed when miners under-paid their own coinbase outputs", "Cumulative BTC permanently left unclaimed in block coinbase outputs at the end of each UTC day")
                                chart_id="chart-unclaimed-rewards"
                                option=unclaimed_rewards_option
                            />

                            <div class="rounded-xl border border-white/10 bg-[#0d2137] px-5 py-3.5 text-xs sm:text-sm text-white/70 leading-relaxed">
                                "New to sat/vB fee estimation or choosing a fee rate in your wallet? Read "
                                <a href="/faq#what-are-transaction-fees" class="text-[#f7931a] hover:underline">
                                    "What are transaction fees?"
                                </a>
                                " in the Help Desk, or follow a "
                                <a href="/guides" class="text-[#f7931a] hover:underline">
                                    "Self-Custody Wallet Guide"
                                </a>
                                " with live fee estimates built in."
                            </div>
            </div>
        </ChartPageLayout>
    }
}
