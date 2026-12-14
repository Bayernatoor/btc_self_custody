//! Deterministic daily BTC/USD price storage and fast in-memory lookup.
//!
//! Historical backfill and confirmed-block classification need reproducible
//! daily BTC/USD prices without hitting external HTTP APIs during sweeps.
//!
//! Policy:
//! - Pre-market era (before [`FIRST_MARKET_PRICE_DATE`], `2010-08-17`): price is
//!   `0.0` (no fabricated prices; BTC-native early-era rules govern cleanly).
//! - From `2010-08-17` onward: daily UTC close stored in SQLite `daily_prices`,
//!   with any internal missing days filled by carrying forward the previous
//!   known close so every date has a deterministic positive price.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{params, Connection};

use super::error::StatsError;
use super::rpc::BitcoinRpc;

/// First UTC date with a reliable daily BTC/USD market price series
/// (Mt. Gox / blockchain.info unsampled daily close). Dates strictly earlier
/// return `0.0`.
pub const FIRST_MARKET_PRICE_DATE: &str = "2010-08-18";

/// Summary returned by [`audit_daily_prices`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyPriceAudit {
    pub row_count: u64,
    pub min_date: Option<String>,
    pub max_date: Option<String>,
    /// Number of calendar days between `min_date` and `max_date` missing from
    /// `daily_prices` (should always be `0` after seeding).
    pub internal_gap_days: u64,
}

/// Fast in-memory price lookup indexed by UTC day number (`unix_secs / 86_400`).
/// ~6,000 entries (~96 KB RAM) covering 2010 through present.
#[derive(Debug, Clone, Default)]
pub struct PriceTable {
    by_day: BTreeMap<i64, f64>,
    first_market_day: i64,
}

impl PriceTable {
    /// Load all rows from `daily_prices` into memory.
    pub fn load(conn: &Connection) -> rusqlite::Result<Self> {
        let mut stmt = conn.prepare(
            "SELECT date, price_usd FROM daily_prices WHERE price_usd > 0.0 ORDER BY date ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
        })?;
        let mut by_day = BTreeMap::new();
        for row in rows {
            let (date_str, price) = row?;
            if let Some(day) = date_str_to_day(&date_str) {
                by_day.insert(day, price);
            }
        }
        Ok(Self {
            by_day,
            first_market_day: date_str_to_day(FIRST_MARKET_PRICE_DATE)
                .unwrap_or(14_838),
        })
    }

    /// Construct from explicit `(date_str, price_usd)` pairs (useful in tests).
    pub fn from_pairs(pairs: &[(&str, f64)]) -> Self {
        let mut by_day = BTreeMap::new();
        for &(date_str, price) in pairs {
            if price > 0.0 {
                if let Some(day) = date_str_to_day(date_str) {
                    by_day.insert(day, price);
                }
            }
        }
        Self {
            by_day,
            first_market_day: date_str_to_day(FIRST_MARKET_PRICE_DATE)
                .unwrap_or(14_838),
        }
    }

    /// Look up the BTC/USD price for a Unix timestamp (seconds).
    ///
    /// - Returns `0.0` for timestamps before [`FIRST_MARKET_PRICE_DATE`].
    /// - Returns the exact UTC day's price if present, otherwise carries
    ///   forward the most recent prior day's close (so today's live blocks
    ///   always have a price even before today's close is recorded).
    pub fn price_at(&self, unix_secs: u64) -> f64 {
        let day = (unix_secs / 86_400) as i64;
        if day < self.first_market_day {
            return 0.0;
        }
        if let Some(&p) = self.by_day.get(&day) {
            return p;
        }
        self.by_day
            .range(..=day)
            .next_back()
            .map(|(_, &p)| p)
            .unwrap_or(0.0)
    }

    /// Look up the starting BTC/USD price for a `[from_ts, to_ts]` range.
    ///
    /// If `from_ts` already falls in the market era (`>= FIRST_MARKET_PRICE_DATE`),
    /// returns `price_at(from_ts)`. Otherwise, if `to_ts` reaches into the market
    /// era, returns the earliest recorded daily price inside `[from_ts, to_ts]`
    /// (e.g. `$0.07` on `2010-08-18` for the `ALL` range), while a purely
    /// pre-market range (such as 2009) returns `0.0`.
    pub fn start_price_for_range(&self, from_ts: u64, to_ts: u64) -> f64 {
        let p = self.price_at(from_ts);
        if p > 0.0 {
            return p;
        }
        let from_day = (from_ts / 86_400) as i64;
        let to_day = (to_ts / 86_400) as i64;
        if from_day > to_day {
            return 0.0;
        }
        self.by_day
            .range(from_day..=to_day)
            .next()
            .map(|(_, &p)| p)
            .unwrap_or(0.0)
    }

    pub fn len(&self) -> usize {
        self.by_day.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_day.is_empty()
    }
}

/// Convert `unix_secs` to UTC `YYYY-MM-DD`.
pub fn unix_to_utc_date(unix_secs: u64) -> String {
    DateTime::<Utc>::from_timestamp(unix_secs as i64, 0)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".to_string())
}

/// Convert `YYYY-MM-DD` to days since Unix epoch (`1970-01-01` = 0).
pub fn date_str_to_day(date: &str) -> Option<i64> {
    let nd = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1)?;
    Some((nd - epoch).num_days())
}

/// Convert days since Unix epoch back to `YYYY-MM-DD`.
pub fn day_to_date_str(day: i64) -> Option<String> {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1)?;
    let delta = chrono::TimeDelta::try_days(day)?;
    let nd = epoch.checked_add_signed(delta)?;
    Some(nd.format("%Y-%m-%d").to_string())
}

/// Upsert a single UTC day's BTC/USD price into `daily_prices`.
pub fn upsert_daily_price(
    conn: &Connection,
    date: &str,
    price_usd: f64,
    source: &str,
) -> rusqlite::Result<()> {
    if price_usd <= 0.0 || !price_usd.is_finite() {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO daily_prices (date, price_usd, source)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(date) DO UPDATE SET
           price_usd = excluded.price_usd,
           source    = excluded.source",
        params![date, price_usd, source],
    )?;
    Ok(())
}

/// Normalize a raw `(timestamp_ms, price_usd)` history series into a gap-free
/// daily map starting at `FIRST_MARKET_PRICE_DATE`.
///
/// Any internal calendar-day gaps are filled by carrying forward the previous
/// positive close (tagged `"carry_forward"`), so backfills never encounter a
/// surprise `$0` hole in 2010–2026.
pub fn normalize_price_series(
    raw_points: &[(u64, f64)],
    source: &str,
) -> Vec<(String, f64, String)> {
    let first_day = date_str_to_day(FIRST_MARKET_PRICE_DATE).unwrap_or(14_838);
    let mut observed: BTreeMap<i64, f64> = BTreeMap::new();
    for &(ts_ms, price) in raw_points {
        if price <= 0.0 || !price.is_finite() {
            continue;
        }
        let day = ((ts_ms / 1000) / 86_400) as i64;
        if day >= first_day {
            observed.insert(day, price);
        }
    }

    let (Some((&min_day, _)), Some((&max_day, _))) =
        (observed.first_key_value(), observed.last_key_value())
    else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity((max_day - min_day + 1) as usize);
    let mut last_price = 0.0f64;
    for day in min_day..=max_day {
        let Some(date_str) = day_to_date_str(day) else {
            continue;
        };
        if let Some(&p) = observed.get(&day) {
            last_price = p;
            out.push((date_str, p, source.to_string()));
        } else if last_price > 0.0 {
            out.push((date_str, last_price, "carry_forward".to_string()));
        }
    }
    out
}

/// Fetch the **unsampled** daily BTC/USD close series from blockchain.info
/// (`&sampled=false`, ~5,946 daily points from `2010-08-18` through today).
///
/// NOTE: Without `&sampled=false`, blockchain.info downsamples `timespan=all`
/// to 4-day intervals (~1,487 points), causing 4-14% price errors on volatile
/// historic dates. Kept here instead of modifying `rpc::fetch_price_history_all`
/// so existing chart code stays untouched.
pub async fn fetch_unsampled_price_history(
) -> Result<Vec<(u64, f64)>, StatsError> {
    let url = "https://api.blockchain.info/charts/market-price?timespan=all&sampled=false&format=json";
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| StatsError::Rpc(e.to_string()))?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| StatsError::Rpc(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(StatsError::Rpc(format!(
            "blockchain.info unsampled market-price returned {}",
            resp.status()
        )));
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| StatsError::Rpc(format!("invalid price JSON: {e}")))?;
    let values = body["values"].as_array().ok_or_else(|| {
        StatsError::Rpc("blockchain.info JSON missing values array".into())
    })?;
    let result: Vec<(u64, f64)> = values
        .iter()
        .filter_map(|p| {
            let obj = p.as_object()?;
            let ts = obj.get("x")?.as_u64()?;
            let price = obj.get("y")?.as_f64()?;
            Some((ts * 1000, price))
        })
        .collect();
    Ok(result)
}

/// Fetch full **unsampled** historical daily BTC/USD prices from
/// `blockchain.info` (`&sampled=false`), gap-fill any rare missing days, and
/// persist into `daily_prices` inside a single SQLite transaction.
pub async fn seed_daily_prices(
    _rpc: &BitcoinRpc,
    conn: &Connection,
) -> Result<DailyPriceAudit, StatsError> {
    let raw = fetch_unsampled_price_history().await?;
    let rows = normalize_price_series(&raw, "blockchain.info:unsampled");

    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO daily_prices (date, price_usd, source)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(date) DO UPDATE SET
               price_usd = excluded.price_usd,
               source    = excluded.source",
        )?;
        for (date, price, source) in &rows {
            stmt.execute(params![date, price, source])?;
        }
    }
    tx.commit()?;

    Ok(audit_daily_prices(conn)?)
}

/// Audit `daily_prices` for coverage and internal calendar gaps.
pub fn audit_daily_prices(
    conn: &Connection,
) -> rusqlite::Result<DailyPriceAudit> {
    let mut stmt = conn.prepare(
        "SELECT date FROM daily_prices WHERE price_usd > 0.0 ORDER BY date ASC",
    )?;
    let dates: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let row_count = dates.len() as u64;
    let min_date = dates.first().cloned();
    let max_date = dates.last().cloned();
    let internal_gap_days = match (&min_date, &max_date) {
        (Some(a), Some(b)) => {
            let da = date_str_to_day(a).unwrap_or(0);
            let db = date_str_to_day(b).unwrap_or(0);
            let span = (db - da + 1).max(0) as u64;
            span.saturating_sub(row_count)
        }
        _ => 0,
    };

    Ok(DailyPriceAudit {
        row_count,
        min_date,
        max_date,
        internal_gap_days,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_fills_internal_gaps_and_skips_pre_market() {
        let day_pre =
            (date_str_to_day("2010-05-22").unwrap() as u64) * 86_400 * 1000;
        let d1 =
            (date_str_to_day("2010-08-18").unwrap() as u64) * 86_400 * 1000;
        let d4 =
            (date_str_to_day("2010-08-21").unwrap() as u64) * 86_400 * 1000;

        let out = normalize_price_series(
            &[(day_pre, 0.004), (d1, 0.07), (d4, 0.08)],
            "blockchain.info:unsampled",
        );
        assert_eq!(out.len(), 4);
        assert_eq!(
            out[0],
            (
                "2010-08-18".into(),
                0.07,
                "blockchain.info:unsampled".into()
            )
        );
        assert_eq!(out[1], ("2010-08-19".into(), 0.07, "carry_forward".into()));
        assert_eq!(out[2], ("2010-08-20".into(), 0.07, "carry_forward".into()));
        assert_eq!(
            out[3],
            (
                "2010-08-21".into(),
                0.08,
                "blockchain.info:unsampled".into()
            )
        );
    }

    #[test]
    fn price_table_returns_zero_pre_market_and_carries_forward() {
        let tbl = PriceTable::from_pairs(&[
            ("2010-08-18", 0.07),
            ("2024-04-20", 65_000.0),
        ]);
        // Pizza day (2010-05-22) -> pre-market -> 0.0
        let pizza_ts = (date_str_to_day("2010-05-22").unwrap() as u64) * 86_400;
        assert_eq!(tbl.price_at(pizza_ts), 0.0);

        // Exact hit
        let halving_ts =
            (date_str_to_day("2024-04-20").unwrap() as u64) * 86_400 + 3600;
        assert_eq!(tbl.price_at(halving_ts), 65_000.0);

        // Carry forward one day later
        let next_day = (date_str_to_day("2024-04-21").unwrap() as u64) * 86_400;
        assert_eq!(tbl.price_at(next_day), 65_000.0);
    }
}
