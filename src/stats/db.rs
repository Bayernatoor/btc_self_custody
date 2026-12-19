//! SQLite database: schema, migrations, and query functions.
//!
//! ## Schema
//!
//! The primary table is `blocks` with `height` as the primary key and one column
//! per metric extracted during ingestion. A secondary `mempool_txs` table tracks
//! unconfirmed transactions for the heartbeat SSE feature.
//!
//! ## Migrations
//!
//! Schema evolves via ALTER TABLE migrations checked on startup. Each migration
//! probes for a column's existence with a dummy `SELECT ... LIMIT 0` and adds it
//! if missing. This is safe to run repeatedly and handles any upgrade path.
//!
//! ## Backfill Versioning
//!
//! When new metrics are added (new columns), existing blocks need to be re-fetched
//! from RPC to populate them. The `backfill_version` column tracks which version
//! each block was last processed at. Blocks with `backfill_version < BACKFILL_VERSION`
//! are queued for re-processing by the extras backfill task.
//!
//! ## WAL Mode
//!
//! The database uses WAL (Write-Ahead Logging) journal mode for concurrent
//! read/write access. This allows API queries to run simultaneously with
//! background ingestion without blocking.
//!
//! Genesis block (height 0) is intentionally excluded from backfill since its
//! 50 BTC output is unspendable and has no meaningful fee data.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use super::rpc::Block;

/// Bump this when adding new columns that require re-fetching existing blocks.
/// The backfill loop processes all blocks with backfill_version < BACKFILL_VERSION.
///
/// v11: recompute max_tx_fee, inscription_fees, runes_fees, inscription_envelope_bytes
/// v12: ten raw-parser columns, plus op_return_count reachable by a sweep at last
/// v13: coinbase outputs classified, so output_count and every script-type count
///      include them
///
/// **v13 exists because v12 leaked.** On 2026-10-11 the binary was started while
/// the constant already read 12, and `backfill_extras` runs at startup with no
/// pacing, so it swept 17,220 blocks (953,677 to 970,899) before being stopped.
/// Those rows were written by the parser as it stood mid-change, before coinbase
/// outputs were classified: `output_count` matched the non-coinbase total exactly
/// at 960,000, 969,000 and 970,800. They were stamped 12 regardless, and
/// `count_needs_backfill` selects `backfill_version < BACKFILL_VERSION`, so a
/// full v12 sweep would have skipped every one and left them looking current.
///
/// That is the shape of the defect this whole sweep exists to repair, so the
/// answer is a new version rather than a repair of the old one: at 13 all
/// ~970,000 rows are eligible again and nothing stale can survive.
///
/// **The lesson is procedural.** Bumping this makes *any* start of the app begin
/// a full sweep, including a local `cargo leptos watch` or a debug binary run for
/// an unrelated reason. Between a bump and a deliberate sweep, do not start the
/// app.
/// v16: Sweep 16 unified backfill (exact BIP-341 Taproot multi-envelope
///      inscriptions, BRC-20 envelope bytes, Counterparty RC4 + cleartext,
///      Classic + SRC-20 Stamps RC4, 4 coinbase OP_RETURN columns, vendored
///      mempool.space pools-v2.json addresses+tags, weight-weighted fee rate
///      percentiles, protocol_overlap_fees, and 1:1 block_extended_stats).
pub const BACKFILL_VERSION: u64 = 16;

/// Type alias for the connection pool used throughout the stats module.
pub type DbPool = r2d2::Pool<r2d2_sqlite::SqliteConnectionManager>;

/// Open an `IMMEDIATE` write transaction on a shared `&Connection` so SQLite
/// acquires the write lock upfront under `busy_timeout` instead of failing
/// immediately with `SQLITE_BUSY` on a deferred read-to-write upgrade (D5).
#[inline]
fn immediate_tx(
    conn: &Connection,
) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(
        conn,
        rusqlite::TransactionBehavior::Immediate,
    )
}

/// Run a blocking SQLite closure on Tokio's blocking thread pool so heavy
/// queries and `r2d2::Pool::get()` never stall the async runtime workers (S5).
/// Outer `Err` reports pool checkout or blocking-task join failure; inner
/// `Result` carries the closure's own outcome.
pub async fn run_db<T, E, F>(
    pool: &DbPool,
    f: F,
) -> Result<Result<T, E>, String>
where
    T: Send + 'static,
    E: Send + 'static,
    F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
{
    let pool = pool.clone();
    tokio::task::spawn_blocking(move || {
        let mut conn = pool.get().map_err(|e| format!("DB pool: {e}"))?;
        Ok(f(&mut conn))
    })
    .await
    .map_err(|e| format!("DB task join: {e}"))?
}

/// Create an r2d2 connection pool with 5s busy timeout set BEFORE WAL mode,
/// memory temp store, 16 MiB page cache per conn, and foreign keys enabled.
/// Runs all schema migrations on one connection before returning (D5).
pub fn open_pool(
    path: &Path,
    pool_size: u32,
) -> Result<DbPool, Box<dyn std::error::Error>> {
    let manager =
        r2d2_sqlite::SqliteConnectionManager::file(path).with_init(|conn| {
            // Set busy_timeout FIRST so any lock wait during PRAGMA/query
            // setup honors the 5s timeout instead of failing immediately.
            conn.execute_batch(
                "PRAGMA busy_timeout = 5000;
                 PRAGMA synchronous = NORMAL;
                 PRAGMA foreign_keys = ON;
                 PRAGMA temp_store = MEMORY;
                 PRAGMA cache_size = -16384;",
            )?;
            Ok(())
        });

    let pool = r2d2::Pool::builder().max_size(pool_size).build(manager)?;

    // Enable WAL mode once on the migration connection (after busy_timeout is
    // already active), then run schema migrations.
    {
        let conn = pool.get()?;
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        init_schema(&conn)?;
    }

    Ok(pool)
}

/// Run all schema creation and migrations on a connection.
pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    // Create table if not exists (original schema)
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS blocks (
            height              INTEGER PRIMARY KEY,
            hash                TEXT    NOT NULL UNIQUE,
            timestamp           INTEGER NOT NULL,
            tx_count            INTEGER NOT NULL,
            size                INTEGER NOT NULL,
            weight              INTEGER NOT NULL,
            difficulty          REAL    NOT NULL,
            op_return_count     INTEGER NOT NULL DEFAULT 0,
            op_return_bytes     INTEGER NOT NULL DEFAULT 0,
            runes_count         INTEGER NOT NULL DEFAULT 0,
            runes_bytes         INTEGER NOT NULL DEFAULT 0,
            data_carrier_count  INTEGER NOT NULL DEFAULT 0,
            data_carrier_bytes  INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_blocks_timestamp ON blocks(timestamp);
        CREATE INDEX IF NOT EXISTS idx_blocks_empty_height ON blocks(height DESC) WHERE tx_count <= 1;",
    )?;

    // Collect existing column names with a single PRAGMA query (replaces 15+ SELECT probes)
    let cols: std::collections::HashSet<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(blocks)")?;
        let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
        names.filter_map(|r| r.ok()).collect()
    };
    let has = |col: &str| cols.contains(col);

    if !has("version") {
        tracing::info!("Migrating: adding version, total_fees, miner columns");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN total_fees INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN miner TEXT NOT NULL DEFAULT '';",
        )?;
    }
    if !has("median_fee") {
        tracing::info!("Migrating: adding median_fee, median_fee_rate columns");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN median_fee INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN median_fee_rate REAL NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("coinbase_locktime") {
        tracing::info!("Migrating: adding coinbase_locktime column");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN coinbase_locktime INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("coinbase_sequence") {
        tracing::info!("Migrating: adding coinbase_sequence column");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN coinbase_sequence INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("segwit_spend_count") {
        tracing::info!(
            "Migrating: adding segwit_spend_count, taproot_spend_count columns"
        );
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN segwit_spend_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN taproot_spend_count INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("omni_count") {
        tracing::info!("Migrating: adding omni/counterparty protocol columns");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN omni_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN omni_bytes INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN counterparty_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN counterparty_bytes INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("p2pkh_count") {
        tracing::info!("Migrating: adding output type counts, input/output counts, rbf_count, witness_bytes");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN p2pk_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN p2pkh_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN p2sh_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN p2wpkh_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN p2wsh_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN p2tr_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN unknown_script_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN input_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN output_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN rbf_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN witness_bytes INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("multisig_count") {
        tracing::info!("Migrating: adding multisig_count column");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN multisig_count INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("inscription_count") {
        tracing::info!(
            "Migrating: adding inscription_count, inscription_bytes columns"
        );
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN inscription_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN inscription_bytes INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("brc20_count") {
        tracing::info!("Migrating: adding brc20_count column");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN brc20_count INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("backfill_version") {
        tracing::info!("Migrating: adding backfill_version column");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN backfill_version INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("taproot_keypath_count") {
        tracing::info!("Migrating: adding taproot_keypath_count, taproot_scriptpath_count columns");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN taproot_keypath_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN taproot_scriptpath_count INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("total_output_value") {
        tracing::info!("Migrating: adding total_output_value column");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN total_output_value INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has("total_input_value") {
        tracing::info!("Migrating: adding total_input_value, fee percentiles, stamps_count, largest_tx_size");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN total_input_value INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN fee_rate_p10 REAL NOT NULL DEFAULT 0.0;
             ALTER TABLE blocks ADD COLUMN fee_rate_p90 REAL NOT NULL DEFAULT 0.0;
             ALTER TABLE blocks ADD COLUMN stamps_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN largest_tx_size INTEGER NOT NULL DEFAULT 0;",
        )?;
    }

    // Ensure indexes exist (safe to run every startup).
    // The 6 single-column extremes indexes (`idx_blocks_size`,
    // `idx_blocks_total_fees`, `idx_blocks_tx_count`, `idx_blocks_median_fee_rate`,
    // `idx_blocks_input_count`, `idx_blocks_output_count`) were superseded by
    // single-pass winning-height lookup in `query_extremes_with_heights` and
    // dropped here to reclaim ~120+ MB of disk/WAL space (Batch 2).
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_blocks_backfill ON blocks(backfill_version);
         CREATE INDEX IF NOT EXISTS idx_blocks_month_day ON blocks(strftime('%m-%d', datetime(timestamp, 'unixepoch')));
         DROP INDEX IF EXISTS idx_blocks_size;
         DROP INDEX IF EXISTS idx_blocks_total_fees;
         DROP INDEX IF EXISTS idx_blocks_tx_count;
         DROP INDEX IF EXISTS idx_blocks_median_fee_rate;
         DROP INDEX IF EXISTS idx_blocks_input_count;
         DROP INDEX IF EXISTS idx_blocks_output_count;",
    )?;

    // Mempool transactions table for heartbeat ZMQ data
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS mempool_txs (
            txid            TEXT    PRIMARY KEY,
            fee             INTEGER NOT NULL,
            vsize           INTEGER NOT NULL,
            value           INTEGER NOT NULL,
            first_seen      INTEGER NOT NULL,
            confirmed_height INTEGER,
            confirmed_at    INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_mempool_first_seen ON mempool_txs(first_seen);
        CREATE INDEX IF NOT EXISTS idx_mempool_unconfirmed ON mempool_txs(confirmed_height)
            WHERE confirmed_height IS NULL;
        CREATE INDEX IF NOT EXISTS idx_mempool_confirmed_at ON mempool_txs(confirmed_at)
            WHERE confirmed_height IS NOT NULL;",
    )?;

    // Migration: add notable_type and value_usd to mempool_txs for whale watch
    {
        let has_notable: bool = conn
            .prepare("SELECT notable_type FROM mempool_txs LIMIT 0")
            .is_ok();
        if !has_notable {
            tracing::info!(
                "Migrating: adding notable_type, value_usd to mempool_txs"
            );
            conn.execute_batch(
                "ALTER TABLE mempool_txs ADD COLUMN notable_type TEXT;
                 ALTER TABLE mempool_txs ADD COLUMN value_usd REAL;
                 CREATE INDEX IF NOT EXISTS idx_mempool_notable ON mempool_txs(notable_type)
                     WHERE notable_type IS NOT NULL;",
            )?;
        }
    }

    // Migration: add input_count and output_count for SSE history replay.
    // Without these, notable txs replayed on reconnect show "0 in / 0 out"
    // in the tooltip even when the server-side detection used the real counts.
    {
        let has_io_counts: bool = conn
            .prepare("SELECT input_count FROM mempool_txs LIMIT 0")
            .is_ok();
        if !has_io_counts {
            tracing::info!(
                "Migrating: adding input_count, output_count to mempool_txs"
            );
            conn.execute_batch(
                "ALTER TABLE mempool_txs ADD COLUMN input_count INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE mempool_txs ADD COLUMN output_count INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
    }

    // Migration: add op_return_text for tooltip display on history replay.
    // Without this, OP_RETURN message txs replayed via SSE history show
    // "OP_RETURN MESSAGE" label but no actual text content.
    {
        let has_op_return_text: bool = conn
            .prepare("SELECT op_return_text FROM mempool_txs LIMIT 0")
            .is_ok();
        if !has_op_return_text {
            tracing::info!("Migrating: adding op_return_text to mempool_txs");
            conn.execute_batch(
                "ALTER TABLE mempool_txs ADD COLUMN op_return_text TEXT;",
            )?;
        }
    }

    // Persistent RBF replacement edges observed live via ZMQ so searching an
    // evicted/replaced txid (or inspecting its replacement) surfaces the full
    // fee-bump chain even after Bitcoin Core drops the original from mempool.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS rbf_replacements (
            replaced_txid       TEXT    PRIMARY KEY,
            replacing_txid      TEXT    NOT NULL,
            replaced_fee        INTEGER,
            replaced_vsize      INTEGER,
            replacing_fee       INTEGER,
            replacing_vsize     INTEGER,
            replaced_first_seen INTEGER NOT NULL DEFAULT 0,
            replaced_at         INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_rbf_replacing_txid ON rbf_replacements(replacing_txid);
        CREATE INDEX IF NOT EXISTS idx_rbf_replaced_at ON rbf_replacements(replaced_at);",
    )?;

    // Persistent notable transactions table (separate from mempool_txs).
    // Holds all notable txs regardless of confirmation status, indefinitely
    // (until manually pruned). This powers the dedicated whale-watch page
    // with historical browsing, leaderboards, and aggregations.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS notable_txs (
            txid                TEXT    PRIMARY KEY,
            notable_type        TEXT    NOT NULL,
            fee                 INTEGER NOT NULL,
            vsize               INTEGER NOT NULL,
            value               INTEGER NOT NULL,
            max_output_value    INTEGER NOT NULL DEFAULT 0,
            value_usd           REAL    NOT NULL DEFAULT 0,
            input_count         INTEGER NOT NULL DEFAULT 0,
            output_count        INTEGER NOT NULL DEFAULT 0,
            witness_bytes       INTEGER NOT NULL DEFAULT 0,
            op_return_text      TEXT,
            first_seen          INTEGER NOT NULL,
            confirmed_height    INTEGER,
            confirmed_at        INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_notable_first_seen ON notable_txs(first_seen DESC);
        CREATE INDEX IF NOT EXISTS idx_notable_confirmed_height ON notable_txs(confirmed_height);
        DROP INDEX IF EXISTS idx_notable_type;
        DROP INDEX IF EXISTS idx_notable_value_usd;",
    )?;

    // Lookout v2 schema evolution (ALTER TABLE only, never DROP TABLE).
    {
        let has_flags = conn
            .prepare("SELECT flags FROM notable_txs LIMIT 0")
            .is_ok();
        if !has_flags {
            tracing::info!(
                "Migrating: adding Lookout v2 columns to notable_txs"
            );
            conn.execute_batch(
                "ALTER TABLE notable_txs ADD COLUMN flags INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE notable_txs ADD COLUMN effective_value INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE notable_txs ADD COLUMN effective_value_usd REAL NOT NULL DEFAULT 0;
                 ALTER TABLE notable_txs ADD COLUMN matched_output_value INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE notable_txs ADD COLUMN inscription_bytes INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE notable_txs ADD COLUMN inscription_mime TEXT;
                 ALTER TABLE notable_txs ADD COLUMN classifier_version INTEGER NOT NULL DEFAULT 0;
                 UPDATE notable_txs SET
                   flags = CASE notable_type
                     WHEN 'whale'             THEN 1
                     WHEN 'fee_outlier'       THEN 2
                     WHEN 'consolidation'     THEN 4
                     WHEN 'fan_out'           THEN 8
                     WHEN 'large_inscription' THEN 16
                     WHEN 'round_number'      THEN 32
                     WHEN 'op_return_msg'     THEN 64
                     ELSE 0
                   END,
                   effective_value = value,
                   effective_value_usd = value_usd,
                   matched_output_value = CASE
                     WHEN notable_type = 'round_number' THEN max_output_value
                     ELSE 0
                   END,
                   inscription_bytes = CASE
                     WHEN notable_type = 'large_inscription' THEN witness_bytes
                     ELSE 0
                   END
                 WHERE flags = 0;",
            )?;
        }
        // Individual column guards in case an earlier partial migration ran.
        for (col, def) in [
            ("effective_value", "INTEGER NOT NULL DEFAULT 0"),
            ("effective_value_usd", "REAL NOT NULL DEFAULT 0"),
            ("matched_output_value", "INTEGER NOT NULL DEFAULT 0"),
            ("inscription_bytes", "INTEGER NOT NULL DEFAULT 0"),
            ("inscription_mime", "TEXT"),
            ("classifier_version", "INTEGER NOT NULL DEFAULT 0"),
            // Lookout v3 additive columns (Dormant Coins, Non-Standard, Quantum-Safe).
            ("coin_age_blocks", "INTEGER NOT NULL DEFAULT 0"),
            ("nonstandard_reason", "TEXT"),
            ("detail_meta", "TEXT"),
        ] {
            if conn
                .prepare(&format!("SELECT {col} FROM notable_txs LIMIT 0"))
                .is_err()
            {
                conn.execute_batch(&format!(
                    "ALTER TABLE notable_txs ADD COLUMN {col} {def}"
                ))?;
            }
        }
        // Ten partial indexes matching literal bitmask predicates in
        // query_notable_txs / count_notable_txs for sub-ms category seeks,
        // plus effective_value_usd and dormant coin-age leaderboard indexes.
        // (`idx_notable_flag_round` for retired bit 5 is dropped by the startup
        // background purge once all historical round_number rows are removed.)
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_notable_flag_whale        ON notable_txs(first_seen DESC) WHERE (flags & 1)       != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_fee_outlier  ON notable_txs(first_seen DESC) WHERE (flags & 2)       != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_consol       ON notable_txs(first_seen DESC) WHERE (flags & 4)       != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_fan_out      ON notable_txs(first_seen DESC) WHERE (flags & 8)       != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_inscription  ON notable_txs(first_seen DESC) WHERE (flags & 16)      != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_op_return    ON notable_txs(first_seen DESC) WHERE (flags & 64)      != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_dormant      ON notable_txs(first_seen DESC) WHERE (flags & 1048576) != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_non_standard ON notable_txs(first_seen DESC) WHERE (flags & 2097152) != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_quantum_safe ON notable_txs(first_seen DESC) WHERE (flags & 4194304) != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_flag_tapscript_vm ON notable_txs(first_seen DESC) WHERE (flags & 67108864) != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_dormant_age       ON notable_txs(coin_age_blocks DESC, first_seen DESC) WHERE (flags & 1048576) != 0;
             CREATE INDEX IF NOT EXISTS idx_notable_eff_value_usd     ON notable_txs(effective_value_usd DESC, first_seen DESC);
             CREATE TABLE IF NOT EXISTS daily_prices (
                 date      TEXT PRIMARY KEY,
                 price_usd REAL NOT NULL,
                 source    TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS notable_backfill_state (
                 id                 INTEGER PRIMARY KEY CHECK (id = 1),
                 classifier_version INTEGER NOT NULL,
                 tip_at_start       INTEGER NOT NULL,
                 next_chunk_end     INTEGER NOT NULL,
                 updated_at         INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS schema_migrations (
                 name       TEXT PRIMARY KEY,
                 applied_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS script_templates (
                 template_hash       TEXT    PRIMARY KEY,
                 fingerprint_version INTEGER NOT NULL DEFAULT 1,
                 context             TEXT    NOT NULL,
                 family              TEXT    NOT NULL,
                 script_bytes        INTEGER NOT NULL,
                 max_script_bytes    INTEGER NOT NULL,
                 op_count            INTEGER NOT NULL,
                 hash_ops            INTEGER NOT NULL,
                 checksig_ops        INTEGER NOT NULL,
                 commitments         INTEGER NOT NULL,
                 skeleton_summary    TEXT    NOT NULL,
                 first_seen_txid     TEXT    NOT NULL,
                 first_seen_height   INTEGER,
                 first_seen_at       INTEGER NOT NULL,
                 last_seen_txid      TEXT    NOT NULL,
                 last_seen_height    INTEGER,
                 last_seen_at        INTEGER NOT NULL,
                 seen_count          INTEGER NOT NULL DEFAULT 0,
                 confirmed_count     INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_script_templates_family_first_seen
                 ON script_templates(family, first_seen_at DESC);
             CREATE TABLE IF NOT EXISTS script_template_txs (
                 template_hash    TEXT    NOT NULL,
                 txid             TEXT    NOT NULL,
                 confirmed_height INTEGER,
                 seen_at          INTEGER NOT NULL,
                 script_bytes     INTEGER NOT NULL,
                 PRIMARY KEY (template_hash, txid)
             );
             CREATE INDEX IF NOT EXISTS idx_script_template_txs_txid
                 ON script_template_txs(txid);
             CREATE INDEX IF NOT EXISTS idx_script_template_txs_tpl_recent
                 ON script_template_txs(template_hash, seen_at DESC);",
        )?;

        // One-shot migration: reclassify pre-split Tapscript BitVM2 / Winternitz
        // hash-ladder rows from `quantum_safe` (bit 22) to `tapscript_vm` (bit 26).
        // Gated by `schema_migrations` so future large non-Taproot bare/P2WSH
        // PQ spends are never reclassified on subsequent restarts.
        const PQ_SPLIT_MIGRATION: &str = "split_pq_and_tapscript_vm_v1";
        let already_migrated: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE name = ?1)",
                params![PQ_SPLIT_MIGRATION],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            != 0;
        if !already_migrated {
            conn.execute_batch(
                "SAVEPOINT pq_split_migration;
                 UPDATE notable_txs
                 SET
                     flags = (flags & ~4194304) | 67108864,
                     notable_type = CASE
                         WHEN notable_type = 'quantum_safe' THEN 'tapscript_vm'
                         ELSE notable_type
                     END,
                     detail_meta = CASE
                         WHEN detail_meta IS NOT NULL AND json_valid(detail_meta)
                         THEN json_set(detail_meta, '$.pq_family', 'tapscript_hash_ladder')
                         ELSE detail_meta
                     END
                 WHERE (flags & 4194304) != 0
                   AND detail_meta IS NOT NULL
                   AND json_valid(detail_meta)
                   AND (
                       CAST(json_extract(detail_meta, '$.pq_op_count') AS INTEGER) > 1000
                       OR CAST(json_extract(detail_meta, '$.pq_script_bytes') AS INTEGER) > 10000
                   );
                 INSERT OR IGNORE INTO schema_migrations (name, applied_at)
                 VALUES ('split_pq_and_tapscript_vm_v1', strftime('%s','now'));
                 RELEASE pq_split_migration;",
            )?;
        }
    }

    // A height alone cannot identify which branch confirmed a historical row.
    // NULL preserves those claims without attributing them to today's chain.
    for table in ["mempool_txs", "notable_txs"] {
        if conn
            .prepare(&format!("SELECT confirmed_hash FROM {table} LIMIT 0"))
            .is_err()
        {
            conn.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN confirmed_hash TEXT"
            ))?;
        }
        conn.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS idx_{table}_confirmed_hash ON {table}(confirmed_hash)
             WHERE confirmed_hash IS NOT NULL"
        ))?;
    }
    if conn
        .prepare("SELECT awaiting_readmission FROM mempool_txs LIMIT 0")
        .is_err()
    {
        conn.execute_batch("ALTER TABLE mempool_txs ADD COLUMN awaiting_readmission INTEGER NOT NULL DEFAULT 0")?;
    }
    if conn
        .prepare("SELECT tx_flags FROM mempool_txs LIMIT 0")
        .is_err()
    {
        tracing::info!("Migrating: adding tx_flags to mempool_txs");
        conn.execute_batch(
            "ALTER TABLE mempool_txs ADD COLUMN tx_flags INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_mempool_admitted ON mempool_txs(first_seen DESC)
         WHERE confirmed_height IS NULL AND awaiting_readmission = 0",
    )?;

    // Pre-computed daily aggregates table. Populated incrementally on new
    // blocks so queries read directly instead of re-aggregating 940k+ rows.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS daily_blocks (
            day                        TEXT PRIMARY KEY,
            block_count                INTEGER NOT NULL,
            avg_size                   REAL NOT NULL,
            avg_weight                 REAL NOT NULL,
            avg_tx_count               REAL NOT NULL,
            avg_difficulty             REAL NOT NULL,
            total_op_return_count      INTEGER NOT NULL DEFAULT 0,
            total_runes_count          INTEGER NOT NULL DEFAULT 0,
            total_omni_count           INTEGER NOT NULL DEFAULT 0,
            total_counterparty_count   INTEGER NOT NULL DEFAULT 0,
            total_data_carrier_count   INTEGER NOT NULL DEFAULT 0,
            total_op_return_bytes      INTEGER NOT NULL DEFAULT 0,
            total_runes_bytes          INTEGER NOT NULL DEFAULT 0,
            total_omni_bytes           INTEGER NOT NULL DEFAULT 0,
            total_counterparty_bytes   INTEGER NOT NULL DEFAULT 0,
            total_data_carrier_bytes   INTEGER NOT NULL DEFAULT 0,
            total_fees                 INTEGER NOT NULL DEFAULT 0,
            avg_segwit_spend_count     REAL NOT NULL DEFAULT 0,
            avg_taproot_spend_count    REAL NOT NULL DEFAULT 0,
            avg_p2pk_count             REAL NOT NULL DEFAULT 0,
            avg_p2pkh_count            REAL NOT NULL DEFAULT 0,
            avg_p2sh_count             REAL NOT NULL DEFAULT 0,
            avg_p2wpkh_count           REAL NOT NULL DEFAULT 0,
            avg_p2wsh_count            REAL NOT NULL DEFAULT 0,
            avg_p2tr_count             REAL NOT NULL DEFAULT 0,
            avg_multisig_count         REAL NOT NULL DEFAULT 0,
            avg_unknown_script_count   REAL NOT NULL DEFAULT 0,
            avg_p2a_count              REAL NOT NULL DEFAULT 0,
            avg_coinbase_output_count  REAL NOT NULL DEFAULT 0,
            avg_unspendable_output_count REAL NOT NULL DEFAULT 0,
            avg_brc20_bytes            REAL NOT NULL DEFAULT 0,
            total_p2pk_value           INTEGER NOT NULL DEFAULT 0,
            total_p2tr_value           INTEGER NOT NULL DEFAULT 0,
            total_multisig_value       INTEGER NOT NULL DEFAULT 0,
            total_subsidy              INTEGER NOT NULL DEFAULT 0,
            avg_input_count            REAL NOT NULL DEFAULT 0,
            avg_output_count           REAL NOT NULL DEFAULT 0,
            avg_rbf_count              REAL NOT NULL DEFAULT 0,
            avg_witness_bytes          REAL NOT NULL DEFAULT 0,
            avg_inscription_count      REAL NOT NULL DEFAULT 0,
            avg_inscription_bytes      REAL NOT NULL DEFAULT 0,
            avg_brc20_count            REAL NOT NULL DEFAULT 0,
            avg_taproot_keypath_count  REAL NOT NULL DEFAULT 0,
            avg_taproot_scriptpath_count REAL NOT NULL DEFAULT 0,
            avg_fee_rate_p10           REAL NOT NULL DEFAULT 0,
            avg_fee_rate_p90           REAL NOT NULL DEFAULT 0,
            avg_stamps_count           REAL NOT NULL DEFAULT 0,
            avg_median_fee_rate        REAL NOT NULL DEFAULT 0,
            total_output_value         INTEGER NOT NULL DEFAULT 0,
            total_input_value          INTEGER NOT NULL DEFAULT 0
        );",
    )?;

    // Reorgs log table
    init_reorgs_table(conn)?;
    init_stale_blocks_table(conn)?;
    init_block_extended_stats_table(conn)?;

    // Track whether the total_subsidy migration triggered a daily rebuild;
    // execute the rebuild ONLY after all `blocks` and `daily_blocks` ALTERs
    // finish so REBUILD_DAILY_SQL never hits a missing column on old DBs.
    let mut needs_daily_rebuild = false;

    // Migration: add value columns to daily_blocks if missing
    {
        let daily_cols: std::collections::HashSet<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(daily_blocks)")?;
            let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
            names.filter_map(|r| r.ok()).collect()
        };
        if !daily_cols.contains("total_output_value") {
            tracing::info!("Migrating daily_blocks: adding value columns");
            conn.execute_batch(
                "ALTER TABLE daily_blocks ADD COLUMN total_output_value INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN total_input_value INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
        // The daily arm of the address-type charts needs anchors in its
        // denominator too, or promoting them out of `unknown_script_count`
        // shrinks it and inflates every other share.
        if !daily_cols.contains("avg_p2a_count") {
            tracing::info!("Migrating daily_blocks: adding avg_p2a_count");
            conn.execute_batch(
                "ALTER TABLE daily_blocks ADD COLUMN avg_p2a_count REAL NOT NULL DEFAULT 0;",
            )?;
        }
        // Tested independently of `avg_p2a_count`, not nested under it.
        //
        // These were added inside that block, and any database that had
        // already taken the P2A migration therefore skipped them forever:
        // the reader then failed with "no such column" and ingestion failed
        // on the daily refresh. Found by an independent review against the
        // schema actually on disk, which is the only way to see it, since a
        // freshly created database takes the CREATE TABLE path instead.
        if !daily_cols.contains("avg_coinbase_output_count")
            || !daily_cols.contains("avg_unspendable_output_count")
        {
            tracing::info!(
                "Migrating daily_blocks: adding coinbase/unspendable columns"
            );
            conn.execute_batch(
                "ALTER TABLE daily_blocks ADD COLUMN avg_coinbase_output_count REAL NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN avg_unspendable_output_count REAL NOT NULL DEFAULT 0;",
            )?;
        }
        if !daily_cols.contains("avg_inscription_envelope_bytes") {
            tracing::info!("Migrating daily_blocks: adding v11 columns");
            conn.execute_batch(
                "ALTER TABLE daily_blocks ADD COLUMN avg_inscription_envelope_bytes REAL NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN total_inscription_fees INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN total_runes_fees INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN avg_legacy_tx_count REAL NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN avg_segwit_tx_count REAL NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN avg_taproot_tx_count REAL NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN avg_fee_rate_p25 REAL NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN avg_fee_rate_p75 REAL NOT NULL DEFAULT 0;",
            )?;
        }
        // Tested on its own rather than nested under the v11 block, so a
        // database that already took those columns still gets this one.
        //
        // Adding the column is not enough to populate it: every historical
        // row keeps its `DEFAULT 0` until something re-aggregates the day.
        // `rebuild_all_daily_blocks_force` is the repair path for that, and
        // `cargo run --bin rebuild_daily_blocks` runs it.
        // A value share must divide by every satoshi created, and
        // `total_output_value` is non-coinbase only. `daily_blocks` carries
        // no height, so the subsidy is summed in SQL here rather than
        // derived by the caller.
        if !daily_cols.contains("total_subsidy") {
            tracing::info!("Migrating daily_blocks: adding script-type values");
            conn.execute_batch(
                "ALTER TABLE daily_blocks ADD COLUMN total_p2pk_value INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN total_p2tr_value INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN total_multisig_value INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE daily_blocks ADD COLUMN total_subsidy INTEGER NOT NULL DEFAULT 0;",
            )?;
            needs_daily_rebuild = true;
        }
        if !daily_cols.contains("avg_brc20_bytes") {
            tracing::info!("Migrating daily_blocks: adding avg_brc20_bytes");
            conn.execute_batch(
                "ALTER TABLE daily_blocks ADD COLUMN avg_brc20_bytes REAL NOT NULL DEFAULT 0;",
            )?;
        }
        // Sweep 16 daily_blocks columns: BRC-20 envelope bytes, protocol fee
        // overlap, and weight-weighted fee rate percentiles. Checked per-column
        // so partial migrations self-heal.
        for (col, ddl) in [
            (
                "avg_brc20_envelope_bytes",
                "ALTER TABLE daily_blocks ADD COLUMN avg_brc20_envelope_bytes REAL NOT NULL DEFAULT 0;",
            ),
            (
                "total_protocol_overlap_fees",
                "ALTER TABLE daily_blocks ADD COLUMN total_protocol_overlap_fees INTEGER NOT NULL DEFAULT 0;",
            ),
            (
                "avg_weighted_fee_rate_p10",
                "ALTER TABLE daily_blocks ADD COLUMN avg_weighted_fee_rate_p10 REAL NOT NULL DEFAULT 0;",
            ),
            (
                "avg_weighted_fee_rate_p25",
                "ALTER TABLE daily_blocks ADD COLUMN avg_weighted_fee_rate_p25 REAL NOT NULL DEFAULT 0;",
            ),
            (
                "avg_weighted_median_fee_rate",
                "ALTER TABLE daily_blocks ADD COLUMN avg_weighted_median_fee_rate REAL NOT NULL DEFAULT 0;",
            ),
            (
                "avg_weighted_fee_rate_p75",
                "ALTER TABLE daily_blocks ADD COLUMN avg_weighted_fee_rate_p75 REAL NOT NULL DEFAULT 0;",
            ),
            (
                "avg_weighted_fee_rate_p90",
                "ALTER TABLE daily_blocks ADD COLUMN avg_weighted_fee_rate_p90 REAL NOT NULL DEFAULT 0;",
            ),
        ] {
            if !daily_cols.contains(col) {
                tracing::info!("Migrating daily_blocks: adding {col}");
                conn.execute_batch(ddl)?;
            }
        }
    }

    if !has("max_tx_fee") {
        tracing::info!("Migrating: adding v10 columns (max_tx_fee, protocol fees, tx types, coinbase_text, fee percentiles)");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN max_tx_fee INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN inscription_fees INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN runes_fees INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN legacy_tx_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN segwit_tx_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN taproot_tx_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN coinbase_text TEXT NOT NULL DEFAULT '';
             ALTER TABLE blocks ADD COLUMN fee_rate_p25 REAL NOT NULL DEFAULT 0.0;
             ALTER TABLE blocks ADD COLUMN fee_rate_p75 REAL NOT NULL DEFAULT 0.0;",
        )?;
    }
    if !has("inscription_envelope_bytes") {
        tracing::info!("Migrating: adding inscription_envelope_bytes column");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN inscription_envelope_bytes INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    // v12. Ten columns derived by the raw-block parser, justified by node
    // measurements in `notes/backfill-scope-2026-09-30.md` section 9. Every
    // one defaults to 0, so existing rows read as "not yet swept" rather than
    // as a measurement of zero, which is the same convention every column
    // above uses and the reason `backfill_version` exists.
    if !has("p2a_count") || !has("brc20_bytes") {
        tracing::info!(
            "Migrating: adding v12 columns (p2a, OP_RETURN sizes, tx versions, exposed values, brc20_bytes)"
        );
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN p2a_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN op_return_max_bytes INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN op_return_over_80_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN tx_v1_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN tx_v2_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN tx_v3_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN p2pk_value INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN p2tr_value INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN multisig_value INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN brc20_bytes INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    // v13. The coinbase's share of the output tally, which `output_count`
    // no longer separates. Both are unrecoverable after a sweep: nothing
    // else stored distinguishes coinbase outputs from the rest.
    // Tests both columns, not just the first. `execute_batch` is not atomic
    // across ALTERs, so an interruption between them leaves the second column
    // missing and a first-column-only check would never repair it.
    if !has("coinbase_output_count") || !has("unspendable_output_count") {
        tracing::info!("Migrating: adding v13 coinbase output columns");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN coinbase_output_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE blocks ADD COLUMN unspendable_output_count INTEGER NOT NULL DEFAULT 0;",
        )?;
    }

    // v14. The coinbase's largest output address, which is how a pool is
    // identified
    // when it does not tag its coinbase. F2Pool tagged 2015 blocks
    // "Mined by <username>", so the tag matcher only caught the ones whose
    // username happened to contain "f2pool" and left the rest Unknown; every
    // one of them paid the same address. Stored rather than resolved into a
    // pool name here, so the mapping stays a question the database can be
    // re-asked as the address list improves, without another chain sweep.
    if !has("coinbase_payout_address") {
        tracing::info!("Migrating: adding v14 coinbase payout address");
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN coinbase_payout_address TEXT NOT NULL DEFAULT '';",
        )?;
    }

    // v16. Eleven columns on `blocks` for Sweep 16: exact BRC-20 envelope bytes,
    // inscription+Runes fee overlap, four coinbase OP_RETURN columns (merge-mining
    // & witness commitment visibility), and five weight-weighted fee rate percentiles
    // matching Bitcoin Core `getblockstats` weighting with decimal precision.
    // Checked individually so an interrupted migration self-heals cleanly.
    for (col, ddl) in [
        (
            "brc20_envelope_bytes",
            "ALTER TABLE blocks ADD COLUMN brc20_envelope_bytes INTEGER NOT NULL DEFAULT 0;",
        ),
        (
            "protocol_overlap_fees",
            "ALTER TABLE blocks ADD COLUMN protocol_overlap_fees INTEGER NOT NULL DEFAULT 0;",
        ),
        (
            "coinbase_op_return_count",
            "ALTER TABLE blocks ADD COLUMN coinbase_op_return_count INTEGER NOT NULL DEFAULT 0;",
        ),
        (
            "coinbase_op_return_bytes",
            "ALTER TABLE blocks ADD COLUMN coinbase_op_return_bytes INTEGER NOT NULL DEFAULT 0;",
        ),
        (
            "coinbase_has_witness_commitment",
            "ALTER TABLE blocks ADD COLUMN coinbase_has_witness_commitment INTEGER NOT NULL DEFAULT 0;",
        ),
        (
            "coinbase_op_return_tags",
            "ALTER TABLE blocks ADD COLUMN coinbase_op_return_tags TEXT NOT NULL DEFAULT '';",
        ),
        (
            "weighted_fee_rate_p10",
            "ALTER TABLE blocks ADD COLUMN weighted_fee_rate_p10 REAL NOT NULL DEFAULT 0.0;",
        ),
        (
            "weighted_fee_rate_p25",
            "ALTER TABLE blocks ADD COLUMN weighted_fee_rate_p25 REAL NOT NULL DEFAULT 0.0;",
        ),
        (
            "weighted_median_fee_rate",
            "ALTER TABLE blocks ADD COLUMN weighted_median_fee_rate REAL NOT NULL DEFAULT 0.0;",
        ),
        (
            "weighted_fee_rate_p75",
            "ALTER TABLE blocks ADD COLUMN weighted_fee_rate_p75 REAL NOT NULL DEFAULT 0.0;",
        ),
        (
            "weighted_fee_rate_p90",
            "ALTER TABLE blocks ADD COLUMN weighted_fee_rate_p90 REAL NOT NULL DEFAULT 0.0;",
        ),
    ] {
        if !has(col) {
            tracing::info!("Migrating: adding v16 column {col}");
            conn.execute_batch(ddl)?;
        }
    }

    // Last, after every ALTER above. These read and rewrite data rather than
    // shaping the schema, and their rollup rebuild SELECTs all columns added
    // above, so running them earlier fails with "no such column" on any
    // database that predates them. Schema first, then data.
    if needs_daily_rebuild {
        let days = rebuild_daily_blocks_force(conn)?;
        tracing::info!(
            "Rebuilt all {days} daily_blocks rows after daily_blocks migration"
        );
    }
    derive_missing_input_values(conn)?;

    Ok(())
}

/// Repair `total_input_value` for rows that never had it.
///
/// The column was read from `vin.prevout.value`, which Core only returns at
/// `getblock` verbosity 3; ingestion calls verbosity 2, so the field silently
/// never matched and the column was 0 for every block ever stored, while the
/// Input vs Output Value chart plotted it as data.
///
/// Repaired from the accounting identity rather than from RPC: every satoshi
/// entering the non-coinbase transactions either leaves as an output or is the
/// fee, and both of those are already stored. That avoids a `BACKFILL_VERSION`
/// bump, which would re-fetch 965k blocks to recompute something two existing
/// columns already imply.
///
/// One caveat on precision: `total_fees` is the coinbase output minus the
/// subsidy, i.e. the fees the miner *claimed*. A miner who under-claims leaves
/// the difference unspendable, and for those blocks this understates the true
/// input value by the unclaimed amount. Immaterial at chart resolution, but it
/// is why this is an identity over claimed fees rather than over actual ones.
///
/// Repairs exactly the rows that need it, on every startup, rather than
/// running once behind a whole-table guard.
///
/// The obvious guard is "skip if any row is already populated". It is cheap and
/// it is not self-healing, which matters here: any row that arrives with a zero
/// *after* the one-shot has run is never repaired, because the guard sees the
/// column as populated and returns. That is reachable in production, because
/// `deploy-remote.sh` rolls back to the previous binary when the health check
/// fails, and the previous binary writes zeros again. It is also reachable
/// locally just by running an older build against the same database: this was
/// found that way, with 62 blocks between heights 966,089 and 966,165 sitting
/// at zero while every other row was correct.
///
/// So the condition is the defect itself, which makes it idempotent by
/// construction. The partial index keeps that affordable: matching rows are
/// normally none, so the index is empty, costs nothing to maintain, and turns
/// the check from a 1.6-second scan of the whole table into 3 milliseconds
/// (measured on 966k rows). `INDEXED BY` is not decoration; without it the
/// planner has no statistics for a partial index and picks an existing
/// `tx_count` index instead, scanning the 876k rows with more than one
/// transaction and taking the full 1.6 seconds.
///
/// Empty blocks are skipped: with no non-coinbase transactions their input
/// value is genuinely 0. The `> 0` term means a row whose identity also yields
/// zero is left alone rather than rewritten to the same value, so the returned
/// count is exactly the number of rows actually changed.
pub fn derive_missing_input_values(
    conn: &Connection,
) -> rusqlite::Result<usize> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_blocks_input_value_missing
             ON blocks(height)
             WHERE tx_count > 1 AND total_input_value = 0;",
    )?;

    // Which days the repair will touch, read before the UPDATE removes the
    // rows from the index. Needed to scope the rollup refresh below.
    let affected_days: Vec<u64> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT timestamp FROM blocks
                 INDEXED BY idx_blocks_input_value_missing
               WHERE tx_count > 1
                 AND total_input_value = 0
                 AND total_output_value + total_fees > 0",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, u64>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };

    let n = conn.execute(
        "UPDATE blocks INDEXED BY idx_blocks_input_value_missing
            SET total_input_value = total_output_value + total_fees
          WHERE tx_count > 1
            AND total_input_value = 0
            AND total_output_value + total_fees > 0",
        [],
    )?;
    if n == 0 {
        return Ok(0);
    }
    tracing::info!("Derived total_input_value for {n} blocks");

    // The rollup is refreshed by insert_blocks/update_block_extras, and this
    // UPDATE goes round both of them, so daily_blocks would keep summing the
    // old zeros. That matters: every range above MAX_PER_BLOCK_RANGE renders
    // from the rollup, so the per-block charts would be repaired while 3M
    // through ALL stayed wrong, with nothing in the code enforcing that the
    // repair bin gets run afterwards. Refresh here so the migration is
    // self-contained rather than half of an undocumented two-step.
    //
    // Scoped to the days that changed, because this now also runs for small
    // incremental repairs. The one-shot backfill of the whole chain touches
    // every day and is cheaper as a single bulk rebuild; a 62-block repair
    // after a rollback touches one or two days and must not trigger a
    // 6,400-day rebuild. BULK_REBUILD_DAYS is where the per-day path stops
    // being the cheaper one.
    const BULK_REBUILD_DAYS: usize = 500;
    let unique_days = affected_days
        .iter()
        .map(|ts| day_start(*ts))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if unique_days >= BULK_REBUILD_DAYS {
        let days = rebuild_daily_blocks_force(conn)?;
        tracing::info!(
            "Rebuilt all {days} daily_blocks rows so daily-mode ranges pick up the derived input value"
        );
    } else {
        let days = refresh_daily_blocks_for_timestamps(conn, affected_days)?;
        tracing::info!(
            "Refreshed {days} daily_blocks row(s) so daily-mode ranges pick up the derived input value"
        );
    }
    Ok(n)
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    init_schema(&conn)?;
    Ok(conn)
}

/// Return the highest block height in the database, or None if empty.
pub fn max_height(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    conn.query_row("SELECT MAX(height) FROM blocks", [], |row| {
        row.get::<_, Option<u64>>(0)
    })
}

/// Return the lowest block height in the database, or None if empty.
pub fn min_height(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    conn.query_row("SELECT MIN(height) FROM blocks", [], |row| {
        row.get::<_, Option<u64>>(0)
    })
}

/// Batch insert blocks within a single transaction. Uses INSERT OR IGNORE
/// so duplicate heights are silently skipped. Sets backfill_version to the
/// current BACKFILL_VERSION.
/// Insert blocks into `blocks` inside an existing connection or active
/// transaction (single source of truth for the 84-column INSERT statement).
pub fn insert_blocks_in_conn(
    conn: &Connection,
    blocks: &[Block],
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT OR IGNORE INTO blocks
         (height, hash, timestamp, tx_count, size, weight, difficulty,
          op_return_count, op_return_bytes, runes_count, runes_bytes,
          omni_count, omni_bytes, counterparty_count, counterparty_bytes,
          data_carrier_count, data_carrier_bytes, version, total_fees, miner,
          median_fee, median_fee_rate, coinbase_locktime, coinbase_sequence,
          segwit_spend_count, taproot_spend_count,
          taproot_keypath_count, taproot_scriptpath_count,
          p2pk_count, p2pkh_count, p2sh_count, p2wpkh_count, p2wsh_count,
          p2tr_count, multisig_count, unknown_script_count,
          input_count, output_count, rbf_count, witness_bytes,
          inscription_count, inscription_bytes, inscription_envelope_bytes, brc20_count,
          total_output_value, total_input_value,
          fee_rate_p10, fee_rate_p90, stamps_count, largest_tx_size,
          max_tx_fee, inscription_fees, runes_fees,
          legacy_tx_count, segwit_tx_count, taproot_tx_count,
          coinbase_text, fee_rate_p25, fee_rate_p75,
          p2a_count, op_return_max_bytes, op_return_over_80_count,
          tx_v1_count, tx_v2_count, tx_v3_count,
          p2pk_value, p2tr_value, multisig_value, brc20_bytes,
          coinbase_output_count, unspendable_output_count,
          coinbase_payout_address,
          brc20_envelope_bytes, protocol_overlap_fees,
          coinbase_op_return_count, coinbase_op_return_bytes,
          coinbase_has_witness_commitment, coinbase_op_return_tags,
          weighted_fee_rate_p10, weighted_fee_rate_p25,
          weighted_median_fee_rate, weighted_fee_rate_p75,
          weighted_fee_rate_p90,
          backfill_version)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38,?39,?40,?41,?42,?43,?44,?45,?46,?47,?48,?49,?50,?51,?52,?53,?54,?55,?56,?57,?58,?59,?60,?61,?62,?63,?64,?65,?66,?67,?68,?69,?70,?71,?72,?73,?74,?75,?76,?77,?78,?79,?80,?81,?82,?83,?84)",
    )?;
    for block in blocks {
        stmt.execute(params![
            block.height,
            block.hash,
            block.time,
            block.n_tx,
            block.size,
            block.weight,
            block.difficulty,
            block.op_return_count,
            block.op_return_bytes,
            block.runes_count,
            block.runes_bytes,
            block.omni_count,
            block.omni_bytes,
            block.counterparty_count,
            block.counterparty_bytes,
            block.data_carrier_count,
            block.data_carrier_bytes,
            block.version,
            block.total_fees,
            block.miner,
            block.median_fee,
            block.median_fee_rate,
            block.coinbase_locktime,
            block.coinbase_sequence,
            block.segwit_spend_count,
            block.taproot_spend_count,
            block.taproot_keypath_count,
            block.taproot_scriptpath_count,
            block.p2pk_count,
            block.p2pkh_count,
            block.p2sh_count,
            block.p2wpkh_count,
            block.p2wsh_count,
            block.p2tr_count,
            block.multisig_count,
            block.unknown_script_count,
            block.input_count,
            block.output_count,
            block.rbf_count,
            block.witness_bytes,
            block.inscription_count,
            block.inscription_bytes,
            block.inscription_envelope_bytes,
            block.brc20_count,
            block.total_output_value,
            block.total_input_value,
            block.fee_rate_p10,
            block.fee_rate_p90,
            block.stamps_count,
            block.largest_tx_size,
            block.max_tx_fee,
            block.inscription_fees,
            block.runes_fees,
            block.legacy_tx_count,
            block.segwit_tx_count,
            block.taproot_tx_count,
            block.coinbase_text,
            block.fee_rate_p25,
            block.fee_rate_p75,
            block.p2a_count,
            block.op_return_max_bytes,
            block.op_return_over_80_count,
            block.tx_v1_count,
            block.tx_v2_count,
            block.tx_v3_count,
            block.p2pk_value,
            block.p2tr_value,
            block.multisig_value,
            block.brc20_bytes,
            block.coinbase_output_count,
            block.unspendable_output_count,
            block.coinbase_payout_address,
            block.brc20_envelope_bytes,
            block.protocol_overlap_fees,
            block.coinbase_op_return_count,
            block.coinbase_op_return_bytes,
            block.coinbase_has_witness_commitment,
            block.coinbase_op_return_tags,
            block.weighted_fee_rate_p10,
            block.weighted_fee_rate_p25,
            block.weighted_median_fee_rate,
            block.weighted_fee_rate_p75,
            block.weighted_fee_rate_p90,
            BACKFILL_VERSION,
        ])?;
    }
    Ok(())
}

/// Insert a batch of blocks and refresh their daily rollups in one transaction.
pub fn insert_blocks(
    conn: &Connection,
    blocks: &[Block],
) -> rusqlite::Result<()> {
    let tx = immediate_tx(conn)?;
    insert_blocks_in_conn(&tx, blocks)?;
    // Roll the affected days up inside the same transaction as the insert.
    // This lives here rather than at the call sites because there are six
    // writers (poller, initial ingest, gap fill, backward backfill, extras
    // backfill, reorg replace) and the ones that forgot are exactly why the
    // table drifted: a day is only ever correct if whoever wrote its blocks
    // re-aggregated it. Same reasoning as the cache registry's "cannot ship
    // without an invalidation contract".
    refresh_daily_blocks_for_timestamps(&tx, blocks.iter().map(|b| b.time))?;
    refresh_daily_extended_for_timestamps(&tx, blocks.iter().map(|b| b.time))?;
    tx.commit()?;
    Ok(())
}

/// Atomically persist a newly ingested live block across `blocks`,
/// `block_extended_stats`, `notable_txs` (flagged upserts + false-tentative
/// deletions), `daily_blocks`, and `daily_extended_stats` in ONE single
/// `BEGIN IMMEDIATE` transaction.
/// Recorded `(tx_index, fp_index, outcome)` tuple returned from atomic block
/// template persistence so callers can mirror into RAM `TemplateRegistry`.
pub type RecordedBlockTemplate = (usize, usize, TemplateObservationOutcome);

/// Record all confirmed script template observations for a block inside an
/// open SQLite transaction and stamp each tx's rarest headline `template_hash`
/// into `notable_txs.detail_meta`.
///
/// Returns the recorded `(tx_index, fp_index, outcome)` tuples so callers can
/// mirror the committed observations into RAM `TemplateRegistry` after commit.
pub fn record_block_script_templates_in_conn(
    conn: &Connection,
    height: u64,
    timestamp: u64,
    tx_templates: &[(&str, &[super::script_parse::ScriptFingerprint])],
) -> rusqlite::Result<Vec<RecordedBlockTemplate>> {
    let mut recorded = Vec::new();
    for (tx_idx, &(txid, fps)) in tx_templates.iter().enumerate() {
        if fps.is_empty() {
            continue;
        }
        let mut best_headline: Option<(
            &super::script_parse::ScriptFingerprint,
            u64,
        )> = None;
        for (fp_idx, fp) in fps.iter().enumerate() {
            let outcome = record_script_template_observation(
                conn,
                fp,
                txid,
                Some(height),
                timestamp,
            )?;
            let is_better = match best_headline {
                None => true,
                Some((cur_fp, cur_seen)) => {
                    (
                        outcome.seen_count,
                        !fp.pq_match.family.is_quantum_safe(),
                        std::cmp::Reverse(fp.pq_match.script_bytes),
                    ) < (
                        cur_seen,
                        !cur_fp.pq_match.family.is_quantum_safe(),
                        std::cmp::Reverse(cur_fp.pq_match.script_bytes),
                    )
                }
            };
            if is_better {
                best_headline = Some((fp, outcome.seen_count));
            }
            recorded.push((tx_idx, fp_idx, outcome));
        }
        if let Some((headline, _)) = best_headline {
            stamp_notable_template_hash(conn, txid, &headline.template_hash)?;
        }
    }
    Ok(recorded)
}

/// Atomically persist a newly polled live block (`blocks` +
/// `block_extended_stats` + `notable_txs` + `script_templates` +
/// `daily_blocks` + `daily_extended_stats`) in ONE single `BEGIN IMMEDIATE`
/// transaction.
///
/// Eliminates transaction splits and double `daily_extended_stats` refreshes
/// so crashes or concurrent readers can never observe a half-ingested block.
/// Returns `(notable_upserted, tentative_removed, recorded_templates)`.
pub fn commit_live_block_atomic(
    conn: &Connection,
    block: &Block,
    extended: Option<&BlockExtendedStats>,
    notable_inserts: &[NotableTxInsert<'_>],
    non_flagged_txids: &[&str],
    tx_templates: &[(&str, &[super::script_parse::ScriptFingerprint])],
) -> rusqlite::Result<(u64, u64, Vec<RecordedBlockTemplate>)> {
    let tx = immediate_tx(conn)?;
    insert_blocks_in_conn(&tx, std::slice::from_ref(block))?;
    if let Some(ext) = extended {
        upsert_block_extended_stats_in_conn(&tx, std::slice::from_ref(ext))?;
    }
    let mut notable_upserted = 0u64;
    for ins in notable_inserts {
        upsert_notable_tx(&tx, ins)?;
        notable_upserted += 1;
    }
    let mut tentative_removed = 0u64;
    if !non_flagged_txids.is_empty() {
        let mut del_stmt =
            tx.prepare_cached("DELETE FROM notable_txs WHERE txid = ?1")?;
        for txid in non_flagged_txids {
            tentative_removed += del_stmt.execute(params![txid])? as u64;
        }
    }
    let recorded_templates = record_block_script_templates_in_conn(
        &tx,
        block.height,
        block.time,
        tx_templates,
    )?;
    refresh_daily_blocks_for_timestamps(&tx, std::iter::once(block.time))?;
    refresh_daily_extended_for_timestamps(&tx, std::iter::once(block.time))?;
    tx.commit()?;
    Ok((notable_upserted, tentative_removed, recorded_templates))
}

/// Atomically persist `block_extended_stats`, `notable_txs`,
/// `script_templates`, and the affected UTC day's `daily_extended_stats`
/// rollup for an already-inserted block (used by reorg reconciliation and
/// gap/startup healing).
/// Returns `(notable_upserted, tentative_removed, recorded_templates)`.
pub fn commit_reconciled_block_atomic(
    conn: &Connection,
    block_height: u64,
    block_timestamp: u64,
    extended: Option<&BlockExtendedStats>,
    notable_inserts: &[NotableTxInsert<'_>],
    non_flagged_txids: &[&str],
    tx_templates: &[(&str, &[super::script_parse::ScriptFingerprint])],
) -> rusqlite::Result<(u64, u64, Vec<RecordedBlockTemplate>)> {
    let tx = immediate_tx(conn)?;
    if let Some(ext) = extended {
        upsert_block_extended_stats_in_conn(&tx, std::slice::from_ref(ext))?;
        if block_timestamp > 0 {
            refresh_daily_extended_for_timestamps(
                &tx,
                std::iter::once(block_timestamp),
            )?;
        }
    }
    let mut notable_upserted = 0u64;
    for ins in notable_inserts {
        upsert_notable_tx(&tx, ins)?;
        notable_upserted += 1;
    }
    let mut tentative_removed = 0u64;
    if !non_flagged_txids.is_empty() {
        let mut del_stmt =
            tx.prepare_cached("DELETE FROM notable_txs WHERE txid = ?1")?;
        for txid in non_flagged_txids {
            tentative_removed += del_stmt.execute(params![txid])? as u64;
        }
    }
    let recorded_templates = record_block_script_templates_in_conn(
        &tx,
        block_height,
        block_timestamp,
        tx_templates,
    )?;
    tx.commit()?;
    Ok((notable_upserted, tentative_removed, recorded_templates))
}

/// Count blocks needing backfill (backfill_version below current)
pub fn count_needs_backfill(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM blocks WHERE backfill_version < ?1",
        params![BACKFILL_VERSION],
        |row| row.get(0),
    )
}

/// Get heights of blocks needing backfill, ordered by height DESC (newest first).
pub fn heights_needing_backfill(
    conn: &Connection,
    limit: u64,
) -> rusqlite::Result<Vec<u64>> {
    let mut stmt = conn.prepare(
        "SELECT height FROM blocks WHERE backfill_version < ?1 ORDER BY height DESC LIMIT ?2",
    )?;
    let rows =
        stmt.query_map(params![BACKFILL_VERSION, limit], |row| row.get(0))?;
    rows.collect()
}

/// O(1) gating check: how many heights in [MIN(height), MAX(height)]
/// have no row in `blocks`. Cheap because it's just a row count.
/// Pair with `find_missing_heights` to enumerate them only when this
/// returns non-zero.
pub fn count_missing_heights(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT IFNULL(MAX(height) - MIN(height) + 1 - COUNT(*), 0) \
         FROM blocks",
        [],
        |row| row.get::<_, i64>(0).map(|n| n.max(0) as u64),
    )
}

/// Up to `limit` heights between 0 and MAX(height) that have no row
/// in `blocks`, in ascending order. Recursive CTE walks the range
/// once and anti-joins against the `blocks` table; cheap on a few-
/// hundred-thousand-row table. Used by `ingest::backfill_gaps` to
/// fill forward-ingestion misses that the version-based and
/// contiguous-from-min backfill paths don't see.
pub fn find_missing_heights(
    conn: &Connection,
    limit: u64,
) -> rusqlite::Result<Vec<u64>> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE r(n) AS (\
            SELECT 0 \
            UNION ALL \
            SELECT n + 1 FROM r WHERE n < (SELECT MAX(height) FROM blocks)\
         ) \
         SELECT n FROM r WHERE n NOT IN (SELECT height FROM blocks) \
         ORDER BY n LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |row| {
        row.get::<_, i64>(0).map(|n| n as u64)
    })?;
    rows.collect()
}

/// The sweep's writer: every column a raw block can produce, and no others.
///
/// **Matched on height *and* hash, which is what makes it safe to run beside
/// live ingestion.** The sweep fetches a block by height and writes it back
/// minutes later. If that height reorgs in between, `verify_recent_blocks`
/// deletes the row and re-inserts the canonical block, and a height-only
/// WHERE would then paste stale-fork metrics onto a canonical row: correct
/// hash, correct fees, wrong everything else, stamped as swept so no later
/// pass revisits it, and invisible to the hash check because the hash was
/// never wrong.
///
/// Adding the hash makes the write a no-op instead. `backfill_version` is not
/// bumped either, so the block stays eligible and the next pass picks it up
/// with the canonical data. The failure mode becomes "retried once" rather
/// than "silently corrupt forever".
///
/// **The nine fee-derived columns are absent on purpose.** Core computes
/// per-transaction fees from its undo data, which a raw block does not carry,
/// so `get_block_raw` leaves them zero. Writing them through the full
/// statement would overwrite ~970,000 rows of correct fee data with zeros,
/// which is the most destructive thing this sweep could do. Omitting them
/// from the SET list leaves the stored values untouched.
///
/// `total_fees` and `total_input_value` are deliberately *not* in that group
/// and are written here: both come from the coinbase and the subsidy, so a
/// raw block produces them. `raw_matches_json` confirms exactly nine fields
/// differ between the two paths.
///
/// `the_raw_writer_omits_exactly_the_fee_columns` holds this, so a column
/// added later cannot silently join the wrong list.
pub fn update_block_extras_raw(
    conn: &Connection,
    blocks: &[Block],
) -> rusqlite::Result<usize> {
    let tx = immediate_tx(conn)?;
    let mut updated = 0usize;
    {
        let mut stmt = tx.prepare_cached(
            "UPDATE blocks SET version = ?1, total_fees = ?2, miner = ?3, coinbase_locktime = ?4, coinbase_sequence = ?5, segwit_spend_count = ?6, taproot_spend_count = ?7, omni_count = ?8, omni_bytes = ?9, counterparty_count = ?10, counterparty_bytes = ?11, runes_count = ?12, runes_bytes = ?13, data_carrier_count = ?14, data_carrier_bytes = ?15, p2pk_count = ?16, p2pkh_count = ?17, p2sh_count = ?18, p2wpkh_count = ?19, p2wsh_count = ?20, p2tr_count = ?21, multisig_count = ?22, unknown_script_count = ?23, input_count = ?24, output_count = ?25, rbf_count = ?26, witness_bytes = ?27, inscription_count = ?28, inscription_bytes = ?29, inscription_envelope_bytes = ?30, brc20_count = ?31, taproot_keypath_count = ?32, taproot_scriptpath_count = ?33, total_output_value = ?34, total_input_value = ?35, stamps_count = ?36, largest_tx_size = ?37, legacy_tx_count = ?38, segwit_tx_count = ?39, taproot_tx_count = ?40, coinbase_text = ?41, op_return_count = ?42, op_return_bytes = ?43, p2a_count = ?44, op_return_max_bytes = ?45, op_return_over_80_count = ?46, tx_v1_count = ?47, tx_v2_count = ?48, tx_v3_count = ?49, p2pk_value = ?50, p2tr_value = ?51, multisig_value = ?52, brc20_bytes = ?53, coinbase_output_count = ?54, unspendable_output_count = ?55, coinbase_payout_address = ?56, brc20_envelope_bytes = ?57, coinbase_op_return_count = ?58, coinbase_op_return_bytes = ?59, coinbase_has_witness_commitment = ?60, coinbase_op_return_tags = ?61, backfill_version = ?62 WHERE height = ?63 AND hash = ?64",
        )?;
        for block in blocks {
            updated += stmt.execute(params![
                block.version,
                block.total_fees,
                block.miner,
                block.coinbase_locktime,
                block.coinbase_sequence,
                block.segwit_spend_count,
                block.taproot_spend_count,
                block.omni_count,
                block.omni_bytes,
                block.counterparty_count,
                block.counterparty_bytes,
                block.runes_count,
                block.runes_bytes,
                block.data_carrier_count,
                block.data_carrier_bytes,
                block.p2pk_count,
                block.p2pkh_count,
                block.p2sh_count,
                block.p2wpkh_count,
                block.p2wsh_count,
                block.p2tr_count,
                block.multisig_count,
                block.unknown_script_count,
                block.input_count,
                block.output_count,
                block.rbf_count,
                block.witness_bytes,
                block.inscription_count,
                block.inscription_bytes,
                block.inscription_envelope_bytes,
                block.brc20_count,
                block.taproot_keypath_count,
                block.taproot_scriptpath_count,
                block.total_output_value,
                block.total_input_value,
                block.stamps_count,
                block.largest_tx_size,
                block.legacy_tx_count,
                block.segwit_tx_count,
                block.taproot_tx_count,
                block.coinbase_text,
                block.op_return_count,
                block.op_return_bytes,
                block.p2a_count,
                block.op_return_max_bytes,
                block.op_return_over_80_count,
                block.tx_v1_count,
                block.tx_v2_count,
                block.tx_v3_count,
                block.p2pk_value,
                block.p2tr_value,
                block.multisig_value,
                block.brc20_bytes,
                block.coinbase_output_count,
                block.unspendable_output_count,
                block.coinbase_payout_address,
                block.brc20_envelope_bytes,
                block.coinbase_op_return_count,
                block.coinbase_op_return_bytes,
                block.coinbase_has_witness_commitment,
                block.coinbase_op_return_tags,
                BACKFILL_VERSION,
                block.height,
                block.hash
            ])?;
        }
    }
    refresh_daily_blocks_for_timestamps(&tx, blocks.iter().map(|b| b.time))?;
    refresh_daily_extended_for_timestamps(&tx, blocks.iter().map(|b| b.time))?;
    tx.commit()?;
    Ok(updated)
}

/// Re-write all computed columns for existing blocks and bump their
/// backfill_version to BACKFILL_VERSION. Used by the extras backfill task.
pub fn update_block_extras(
    conn: &Connection,
    blocks: &[Block],
) -> rusqlite::Result<()> {
    let tx = immediate_tx(conn)?;
    {
        let mut stmt = tx.prepare_cached(
            "UPDATE blocks SET version = ?1, total_fees = ?2, miner = ?3, median_fee = ?4, median_fee_rate = ?5, coinbase_locktime = ?6, coinbase_sequence = ?7, segwit_spend_count = ?8, taproot_spend_count = ?9, omni_count = ?10, omni_bytes = ?11, counterparty_count = ?12, counterparty_bytes = ?13, runes_count = ?14, runes_bytes = ?15, data_carrier_count = ?16, data_carrier_bytes = ?17, p2pk_count = ?18, p2pkh_count = ?19, p2sh_count = ?20, p2wpkh_count = ?21, p2wsh_count = ?22, p2tr_count = ?23, multisig_count = ?24, unknown_script_count = ?25, input_count = ?26, output_count = ?27, rbf_count = ?28, witness_bytes = ?29, inscription_count = ?30, inscription_bytes = ?31, inscription_envelope_bytes = ?32, brc20_count = ?33, taproot_keypath_count = ?34, taproot_scriptpath_count = ?35, total_output_value = ?36, total_input_value = ?37, fee_rate_p10 = ?38, fee_rate_p90 = ?39, stamps_count = ?40, largest_tx_size = ?41, max_tx_fee = ?42, inscription_fees = ?43, runes_fees = ?44, legacy_tx_count = ?45, segwit_tx_count = ?46, taproot_tx_count = ?47, coinbase_text = ?48, fee_rate_p25 = ?49, fee_rate_p75 = ?50, op_return_count = ?51, op_return_bytes = ?52, p2a_count = ?53, op_return_max_bytes = ?54, op_return_over_80_count = ?55, tx_v1_count = ?56, tx_v2_count = ?57, tx_v3_count = ?58, p2pk_value = ?59, p2tr_value = ?60, multisig_value = ?61, brc20_bytes = ?62, coinbase_output_count = ?63, unspendable_output_count = ?64, coinbase_payout_address = ?65, brc20_envelope_bytes = ?66, protocol_overlap_fees = ?67, coinbase_op_return_count = ?68, coinbase_op_return_bytes = ?69, coinbase_has_witness_commitment = ?70, coinbase_op_return_tags = ?71, weighted_fee_rate_p10 = ?72, weighted_fee_rate_p25 = ?73, weighted_median_fee_rate = ?74, weighted_fee_rate_p75 = ?75, weighted_fee_rate_p90 = ?76, backfill_version = ?77 WHERE height = ?78 AND hash = ?79",
        )?;
        for block in blocks {
            stmt.execute(params![
                block.version,
                block.total_fees,
                block.miner,
                block.median_fee,
                block.median_fee_rate,
                block.coinbase_locktime,
                block.coinbase_sequence,
                block.segwit_spend_count,
                block.taproot_spend_count,
                block.omni_count,
                block.omni_bytes,
                block.counterparty_count,
                block.counterparty_bytes,
                block.runes_count,
                block.runes_bytes,
                block.data_carrier_count,
                block.data_carrier_bytes,
                block.p2pk_count,
                block.p2pkh_count,
                block.p2sh_count,
                block.p2wpkh_count,
                block.p2wsh_count,
                block.p2tr_count,
                block.multisig_count,
                block.unknown_script_count,
                block.input_count,
                block.output_count,
                block.rbf_count,
                block.witness_bytes,
                block.inscription_count,
                block.inscription_bytes,
                block.inscription_envelope_bytes,
                block.brc20_count,
                block.taproot_keypath_count,
                block.taproot_scriptpath_count,
                block.total_output_value,
                block.total_input_value,
                block.fee_rate_p10,
                block.fee_rate_p90,
                block.stamps_count,
                block.largest_tx_size,
                block.max_tx_fee,
                block.inscription_fees,
                block.runes_fees,
                block.legacy_tx_count,
                block.segwit_tx_count,
                block.taproot_tx_count,
                block.coinbase_text,
                block.fee_rate_p25,
                block.fee_rate_p75,
                block.op_return_count,
                block.op_return_bytes,
                block.p2a_count,
                block.op_return_max_bytes,
                block.op_return_over_80_count,
                block.tx_v1_count,
                block.tx_v2_count,
                block.tx_v3_count,
                block.p2pk_value,
                block.p2tr_value,
                block.multisig_value,
                block.brc20_bytes,
                block.coinbase_output_count,
                block.unspendable_output_count,
                block.coinbase_payout_address,
                block.brc20_envelope_bytes,
                block.protocol_overlap_fees,
                block.coinbase_op_return_count,
                block.coinbase_op_return_bytes,
                block.coinbase_has_witness_commitment,
                block.coinbase_op_return_tags,
                block.weighted_fee_rate_p10,
                block.weighted_fee_rate_p25,
                block.weighted_median_fee_rate,
                block.weighted_fee_rate_p75,
                block.weighted_fee_rate_p90,
                BACKFILL_VERSION,
                block.height,
                block.hash
            ])?;
        }
    }
    // The extras backfill is the single largest source of drift: it populates
    // columns added by a later ALTER TABLE, and without this every day it
    // touches keeps the DEFAULT 0 that the ALTER wrote into daily_blocks.
    refresh_daily_blocks_for_timestamps(&tx, blocks.iter().map(|b| b.time))?;
    refresh_daily_extended_for_timestamps(&tx, blocks.iter().map(|b| b.time))?;
    tx.commit()?;
    Ok(())
}

/// Execute the full v16 `blocks` UPDATE on an existing connection or active
/// transaction without opening a nested transaction. Returns the exact number
/// of rows updated (`WHERE height = ? AND hash = ?`) so callers can assert
/// zero hash mismatches.
pub fn update_block_extras_in_conn(
    conn: &Connection,
    blocks: &[Block],
    target_version: u64,
) -> rusqlite::Result<usize> {
    let mut updated = 0usize;
    let mut stmt = conn.prepare_cached(
        "UPDATE blocks SET version = ?1, total_fees = ?2, miner = ?3, median_fee = ?4, median_fee_rate = ?5, coinbase_locktime = ?6, coinbase_sequence = ?7, segwit_spend_count = ?8, taproot_spend_count = ?9, omni_count = ?10, omni_bytes = ?11, counterparty_count = ?12, counterparty_bytes = ?13, runes_count = ?14, runes_bytes = ?15, data_carrier_count = ?16, data_carrier_bytes = ?17, p2pk_count = ?18, p2pkh_count = ?19, p2sh_count = ?20, p2wpkh_count = ?21, p2wsh_count = ?22, p2tr_count = ?23, multisig_count = ?24, unknown_script_count = ?25, input_count = ?26, output_count = ?27, rbf_count = ?28, witness_bytes = ?29, inscription_count = ?30, inscription_bytes = ?31, inscription_envelope_bytes = ?32, brc20_count = ?33, taproot_keypath_count = ?34, taproot_scriptpath_count = ?35, total_output_value = ?36, total_input_value = ?37, fee_rate_p10 = ?38, fee_rate_p90 = ?39, stamps_count = ?40, largest_tx_size = ?41, max_tx_fee = ?42, inscription_fees = ?43, runes_fees = ?44, legacy_tx_count = ?45, segwit_tx_count = ?46, taproot_tx_count = ?47, coinbase_text = ?48, fee_rate_p25 = ?49, fee_rate_p75 = ?50, op_return_count = ?51, op_return_bytes = ?52, p2a_count = ?53, op_return_max_bytes = ?54, op_return_over_80_count = ?55, tx_v1_count = ?56, tx_v2_count = ?57, tx_v3_count = ?58, p2pk_value = ?59, p2tr_value = ?60, multisig_value = ?61, brc20_bytes = ?62, coinbase_output_count = ?63, unspendable_output_count = ?64, coinbase_payout_address = ?65, brc20_envelope_bytes = ?66, protocol_overlap_fees = ?67, coinbase_op_return_count = ?68, coinbase_op_return_bytes = ?69, coinbase_has_witness_commitment = ?70, coinbase_op_return_tags = ?71, weighted_fee_rate_p10 = ?72, weighted_fee_rate_p25 = ?73, weighted_median_fee_rate = ?74, weighted_fee_rate_p75 = ?75, weighted_fee_rate_p90 = ?76, backfill_version = ?77 WHERE height = ?78 AND hash = ?79",
    )?;
    for block in blocks {
        updated += stmt.execute(params![
            block.version,
            block.total_fees,
            block.miner,
            block.median_fee,
            block.median_fee_rate,
            block.coinbase_locktime,
            block.coinbase_sequence,
            block.segwit_spend_count,
            block.taproot_spend_count,
            block.omni_count,
            block.omni_bytes,
            block.counterparty_count,
            block.counterparty_bytes,
            block.runes_count,
            block.runes_bytes,
            block.data_carrier_count,
            block.data_carrier_bytes,
            block.p2pk_count,
            block.p2pkh_count,
            block.p2sh_count,
            block.p2wpkh_count,
            block.p2wsh_count,
            block.p2tr_count,
            block.multisig_count,
            block.unknown_script_count,
            block.input_count,
            block.output_count,
            block.rbf_count,
            block.witness_bytes,
            block.inscription_count,
            block.inscription_bytes,
            block.inscription_envelope_bytes,
            block.brc20_count,
            block.taproot_keypath_count,
            block.taproot_scriptpath_count,
            block.total_output_value,
            block.total_input_value,
            block.fee_rate_p10,
            block.fee_rate_p90,
            block.stamps_count,
            block.largest_tx_size,
            block.max_tx_fee,
            block.inscription_fees,
            block.runes_fees,
            block.legacy_tx_count,
            block.segwit_tx_count,
            block.taproot_tx_count,
            block.coinbase_text,
            block.fee_rate_p25,
            block.fee_rate_p75,
            block.op_return_count,
            block.op_return_bytes,
            block.p2a_count,
            block.op_return_max_bytes,
            block.op_return_over_80_count,
            block.tx_v1_count,
            block.tx_v2_count,
            block.tx_v3_count,
            block.p2pk_value,
            block.p2tr_value,
            block.multisig_value,
            block.brc20_bytes,
            block.coinbase_output_count,
            block.unspendable_output_count,
            block.coinbase_payout_address,
            block.brc20_envelope_bytes,
            block.protocol_overlap_fees,
            block.coinbase_op_return_count,
            block.coinbase_op_return_bytes,
            block.coinbase_has_witness_commitment,
            block.coinbase_op_return_tags,
            block.weighted_fee_rate_p10,
            block.weighted_fee_rate_p25,
            block.weighted_median_fee_rate,
            block.weighted_fee_rate_p75,
            block.weighted_fee_rate_p90,
            target_version,
            block.height,
            block.hash
        ])?;
    }
    Ok(updated)
}

/// Same as [`update_block_extras`], but stamps an explicit `target_version` and
/// optionally skips per-batch `daily_blocks` refresh (for bulk offline sweeps
/// that run `rebuild_daily_blocks_force` once at the end).
pub fn update_block_extras_bulk(
    conn: &Connection,
    blocks: &[Block],
    target_version: u64,
    refresh_daily: bool,
) -> rusqlite::Result<usize> {
    let tx = immediate_tx(conn)?;
    let updated = update_block_extras_in_conn(&tx, blocks, target_version)?;
    if refresh_daily {
        refresh_daily_blocks_for_timestamps(
            &tx,
            blocks.iter().map(|b| b.time),
        )?;
        refresh_daily_extended_for_timestamps(
            &tx,
            blocks.iter().map(|b| b.time),
        )?;
    }
    tx.commit()?;
    Ok(updated)
}

// === Query types ===

/// Row returned by `query_blocks` and `query_blocks_by_ts` - per-block summary data.
#[derive(serde::Serialize)]
pub struct BlockRow {
    pub height: u64,
    pub hash: String,
    pub timestamp: u64,
    pub tx_count: u64,
    pub size: u64,
    pub weight: u64,
    pub difficulty: f64,
    pub total_fees: u64,
    pub median_fee: u64,
    pub median_fee_rate: f64,
    pub segwit_spend_count: u64,
    pub taproot_spend_count: u64,
    pub p2pk_count: u64,
    pub p2pkh_count: u64,
    pub p2sh_count: u64,
    pub p2wpkh_count: u64,
    pub p2wsh_count: u64,
    pub p2tr_count: u64,
    pub multisig_count: u64,
    pub unknown_script_count: u64,
    pub input_count: u64,
    pub output_count: u64,
    pub rbf_count: u64,
    pub witness_bytes: u64,
    pub inscription_count: u64,
    pub inscription_bytes: u64,
    pub inscription_envelope_bytes: u64,
    pub brc20_count: u64,
    pub op_return_count: u64,
    pub op_return_bytes: u64,
    pub runes_count: u64,
    pub runes_bytes: u64,
    pub omni_count: u64,
    pub omni_bytes: u64,
    pub counterparty_count: u64,
    pub counterparty_bytes: u64,
    pub data_carrier_count: u64,
    pub data_carrier_bytes: u64,
    pub taproot_keypath_count: u64,
    pub taproot_scriptpath_count: u64,
    pub total_output_value: u64,
    pub total_input_value: u64,
    pub fee_rate_p10: f64,
    pub fee_rate_p90: f64,
    pub stamps_count: u64,
    pub largest_tx_size: u64,
    // --- Backfill v10 fields ---
    pub max_tx_fee: u64,
    pub inscription_fees: u64,
    pub runes_fees: u64,
    pub legacy_tx_count: u64,
    pub segwit_tx_count: u64,
    pub taproot_tx_count: u64,
    pub coinbase_text: String,
    pub fee_rate_p25: f64,
    pub fee_rate_p75: f64,
    pub p2a_count: u64,
    pub coinbase_output_count: u64,
    pub unspendable_output_count: u64,
    /// Estimated BRC-20 payload bytes, a subset of `inscription_bytes`.
    pub brc20_bytes: u64,
    pub p2pk_value: u64,
    pub p2tr_value: u64,
    pub multisig_value: u64,
    pub miner: String,
    pub brc20_envelope_bytes: u64,
    pub protocol_overlap_fees: u64,
    pub weighted_fee_rate_p10: f64,
    pub weighted_fee_rate_p25: f64,
    pub weighted_median_fee_rate: f64,
    pub weighted_fee_rate_p75: f64,
    pub weighted_fee_rate_p90: f64,
}

impl From<DailyRow> for super::types::DailyAggregate {
    fn from(r: DailyRow) -> Self {
        Self {
            date: r.date,
            block_count: r.block_count,
            avg_size: r.avg_size,
            avg_weight: r.avg_weight,
            avg_tx_count: r.avg_tx_count,
            avg_difficulty: r.avg_difficulty,
            total_op_return_count: r.total_op_return_count,
            total_runes_count: r.total_runes_count,
            total_omni_count: r.total_omni_count,
            total_counterparty_count: r.total_counterparty_count,
            total_data_carrier_count: r.total_data_carrier_count,
            total_op_return_bytes: r.total_op_return_bytes,
            total_runes_bytes: r.total_runes_bytes,
            total_omni_bytes: r.total_omni_bytes,
            total_counterparty_bytes: r.total_counterparty_bytes,
            total_data_carrier_bytes: r.total_data_carrier_bytes,
            total_fees: r.total_fees,
            avg_segwit_spend_count: r.avg_segwit_spend_count,
            avg_taproot_spend_count: r.avg_taproot_spend_count,
            avg_p2pk_count: r.avg_p2pk_count,
            avg_p2pkh_count: r.avg_p2pkh_count,
            avg_p2sh_count: r.avg_p2sh_count,
            avg_p2wpkh_count: r.avg_p2wpkh_count,
            avg_p2wsh_count: r.avg_p2wsh_count,
            avg_p2tr_count: r.avg_p2tr_count,
            avg_multisig_count: r.avg_multisig_count,
            avg_unknown_script_count: r.avg_unknown_script_count,
            avg_p2a_count: r.avg_p2a_count,
            avg_coinbase_output_count: r.avg_coinbase_output_count,
            avg_unspendable_output_count: r.avg_unspendable_output_count,
            avg_input_count: r.avg_input_count,
            avg_output_count: r.avg_output_count,
            avg_rbf_count: r.avg_rbf_count,
            avg_witness_bytes: r.avg_witness_bytes,
            avg_inscription_count: r.avg_inscription_count,
            avg_inscription_bytes: r.avg_inscription_bytes,
            avg_brc20_count: r.avg_brc20_count,
            avg_taproot_keypath_count: r.avg_taproot_keypath_count,
            avg_taproot_scriptpath_count: r.avg_taproot_scriptpath_count,
            avg_fee_rate_p10: r.avg_fee_rate_p10,
            avg_fee_rate_p90: r.avg_fee_rate_p90,
            avg_stamps_count: r.avg_stamps_count,
            avg_median_fee_rate: r.avg_median_fee_rate,
            total_output_value: r.total_output_value,
            total_input_value: r.total_input_value,
            avg_inscription_envelope_bytes: r.avg_inscription_envelope_bytes,
            total_inscription_fees: r.total_inscription_fees,
            total_runes_fees: r.total_runes_fees,
            avg_legacy_tx_count: r.avg_legacy_tx_count,
            avg_segwit_tx_count: r.avg_segwit_tx_count,
            avg_taproot_tx_count: r.avg_taproot_tx_count,
            avg_brc20_bytes: r.avg_brc20_bytes,
            total_p2pk_value: r.total_p2pk_value,
            total_p2tr_value: r.total_p2tr_value,
            total_multisig_value: r.total_multisig_value,
            total_subsidy: r.total_subsidy,
            avg_fee_rate_p25: r.avg_fee_rate_p25,
            avg_fee_rate_p75: r.avg_fee_rate_p75,
            avg_brc20_envelope_bytes: r.avg_brc20_envelope_bytes,
            total_protocol_overlap_fees: r.total_protocol_overlap_fees,
            avg_weighted_fee_rate_p10: r.avg_weighted_fee_rate_p10,
            avg_weighted_fee_rate_p25: r.avg_weighted_fee_rate_p25,
            avg_weighted_median_fee_rate: r.avg_weighted_median_fee_rate,
            avg_weighted_fee_rate_p75: r.avg_weighted_fee_rate_p75,
            avg_weighted_fee_rate_p90: r.avg_weighted_fee_rate_p90,
        }
    }
}

impl From<BlockRow> for super::types::BlockSummary {
    fn from(r: BlockRow) -> Self {
        Self {
            height: r.height,
            hash: r.hash,
            timestamp: r.timestamp,
            tx_count: r.tx_count,
            size: r.size,
            weight: r.weight,
            difficulty: r.difficulty,
            total_fees: r.total_fees,
            median_fee: r.median_fee,
            median_fee_rate: r.median_fee_rate,
            segwit_spend_count: r.segwit_spend_count,
            taproot_spend_count: r.taproot_spend_count,
            p2pk_count: r.p2pk_count,
            p2pkh_count: r.p2pkh_count,
            p2sh_count: r.p2sh_count,
            p2wpkh_count: r.p2wpkh_count,
            p2wsh_count: r.p2wsh_count,
            p2tr_count: r.p2tr_count,
            multisig_count: r.multisig_count,
            unknown_script_count: r.unknown_script_count,
            input_count: r.input_count,
            output_count: r.output_count,
            rbf_count: r.rbf_count,
            witness_bytes: r.witness_bytes,
            inscription_count: r.inscription_count,
            inscription_bytes: r.inscription_bytes,
            inscription_envelope_bytes: r.inscription_envelope_bytes,
            brc20_count: r.brc20_count,
            op_return_count: r.op_return_count,
            op_return_bytes: r.op_return_bytes,
            runes_count: r.runes_count,
            runes_bytes: r.runes_bytes,
            omni_count: r.omni_count,
            omni_bytes: r.omni_bytes,
            counterparty_count: r.counterparty_count,
            counterparty_bytes: r.counterparty_bytes,
            data_carrier_count: r.data_carrier_count,
            data_carrier_bytes: r.data_carrier_bytes,
            taproot_keypath_count: r.taproot_keypath_count,
            taproot_scriptpath_count: r.taproot_scriptpath_count,
            total_output_value: r.total_output_value,
            total_input_value: r.total_input_value,
            fee_rate_p10: r.fee_rate_p10,
            fee_rate_p90: r.fee_rate_p90,
            stamps_count: r.stamps_count,
            largest_tx_size: r.largest_tx_size,
            max_tx_fee: r.max_tx_fee,
            inscription_fees: r.inscription_fees,
            runes_fees: r.runes_fees,
            legacy_tx_count: r.legacy_tx_count,
            segwit_tx_count: r.segwit_tx_count,
            taproot_tx_count: r.taproot_tx_count,
            coinbase_text: r.coinbase_text,
            fee_rate_p25: r.fee_rate_p25,
            fee_rate_p75: r.fee_rate_p75,
            p2a_count: r.p2a_count,
            coinbase_output_count: r.coinbase_output_count,
            unspendable_output_count: r.unspendable_output_count,
            brc20_bytes: r.brc20_bytes,
            p2pk_value: r.p2pk_value,
            p2tr_value: r.p2tr_value,
            multisig_value: r.multisig_value,
            miner: r.miner,
            brc20_envelope_bytes: r.brc20_envelope_bytes,
            protocol_overlap_fees: r.protocol_overlap_fees,
            weighted_fee_rate_p10: r.weighted_fee_rate_p10,
            weighted_fee_rate_p25: r.weighted_fee_rate_p25,
            weighted_median_fee_rate: r.weighted_median_fee_rate,
            weighted_fee_rate_p75: r.weighted_fee_rate_p75,
            weighted_fee_rate_p90: r.weighted_fee_rate_p90,
        }
    }
}

/// Query blocks by height range [from, to] inclusive, ordered by height ASC.
pub fn query_blocks(
    conn: &Connection,
    from: u64,
    to: u64,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT height, hash, timestamp, tx_count, size, weight, difficulty,
                total_fees, median_fee, median_fee_rate,
                segwit_spend_count, taproot_spend_count,
                p2pk_count, p2pkh_count, p2sh_count, p2wpkh_count, p2wsh_count,
                p2tr_count, multisig_count, unknown_script_count,
                input_count, output_count, rbf_count, witness_bytes,
                inscription_count, inscription_bytes, inscription_envelope_bytes, brc20_count,
                op_return_count, op_return_bytes,
                runes_count, runes_bytes, omni_count, omni_bytes,
                counterparty_count, counterparty_bytes,
                data_carrier_count, data_carrier_bytes,
                taproot_keypath_count, taproot_scriptpath_count,
                total_output_value, total_input_value,
                fee_rate_p10, fee_rate_p90, stamps_count, largest_tx_size,
                max_tx_fee, inscription_fees, runes_fees,
                legacy_tx_count, segwit_tx_count, taproot_tx_count,
                coinbase_text, fee_rate_p25, fee_rate_p75,
                coinbase_output_count, unspendable_output_count, p2a_count,
                brc20_bytes, p2pk_value, p2tr_value, multisig_value, miner,
                brc20_envelope_bytes, protocol_overlap_fees,
                weighted_fee_rate_p10, weighted_fee_rate_p25,
                weighted_median_fee_rate, weighted_fee_rate_p75,
                weighted_fee_rate_p90
         FROM blocks WHERE height >= ?1 AND height <= ?2 ORDER BY height ASC",
    )?;
    let rows = stmt.query_map(params![from, to], |row| {
        Ok(BlockRow {
            height: row.get(0)?,
            hash: row.get(1)?,
            timestamp: row.get(2)?,
            tx_count: row.get(3)?,
            size: row.get(4)?,
            weight: row.get(5)?,
            difficulty: row.get(6)?,
            total_fees: row.get(7)?,
            median_fee: row.get(8)?,
            median_fee_rate: row.get(9)?,
            segwit_spend_count: row.get(10)?,
            taproot_spend_count: row.get(11)?,
            p2pk_count: row.get(12)?,
            p2pkh_count: row.get(13)?,
            p2sh_count: row.get(14)?,
            p2wpkh_count: row.get(15)?,
            p2wsh_count: row.get(16)?,
            p2tr_count: row.get(17)?,
            multisig_count: row.get(18)?,
            unknown_script_count: row.get(19)?,
            input_count: row.get(20)?,
            output_count: row.get(21)?,
            rbf_count: row.get(22)?,
            witness_bytes: row.get(23)?,
            inscription_count: row.get(24)?,
            inscription_bytes: row.get(25)?,
            inscription_envelope_bytes: row.get(26)?,
            brc20_count: row.get(27)?,
            op_return_count: row.get(28)?,
            op_return_bytes: row.get(29)?,
            runes_count: row.get(30)?,
            runes_bytes: row.get(31)?,
            omni_count: row.get(32)?,
            omni_bytes: row.get(33)?,
            counterparty_count: row.get(34)?,
            counterparty_bytes: row.get(35)?,
            data_carrier_count: row.get(36)?,
            data_carrier_bytes: row.get(37)?,
            taproot_keypath_count: row.get(38)?,
            taproot_scriptpath_count: row.get(39)?,
            total_output_value: row.get(40)?,
            total_input_value: row.get(41)?,
            fee_rate_p10: row.get(42)?,
            fee_rate_p90: row.get(43)?,
            stamps_count: row.get(44)?,
            largest_tx_size: row.get(45)?,
            max_tx_fee: row.get(46)?,
            inscription_fees: row.get(47)?,
            runes_fees: row.get(48)?,
            legacy_tx_count: row.get(49)?,
            segwit_tx_count: row.get(50)?,
            taproot_tx_count: row.get(51)?,
            coinbase_text: row.get(52)?,
            fee_rate_p25: row.get(53)?,
            fee_rate_p75: row.get(54)?,
            coinbase_output_count: row.get(55)?,
            unspendable_output_count: row.get(56)?,
            brc20_bytes: row.get(58)?,
            p2pk_value: row.get(59)?,
            p2tr_value: row.get(60)?,
            multisig_value: row.get(61)?,
            p2a_count: row.get(57)?,
            miner: row.get::<_, Option<String>>(62)?.unwrap_or_default(),
            brc20_envelope_bytes: row.get::<_, Option<u64>>(63)?.unwrap_or(0),
            protocol_overlap_fees: row.get::<_, Option<u64>>(64)?.unwrap_or(0),
            weighted_fee_rate_p10: row
                .get::<_, Option<f64>>(65)?
                .unwrap_or(0.0),
            weighted_fee_rate_p25: row
                .get::<_, Option<f64>>(66)?
                .unwrap_or(0.0),
            weighted_median_fee_rate: row
                .get::<_, Option<f64>>(67)?
                .unwrap_or(0.0),
            weighted_fee_rate_p75: row
                .get::<_, Option<f64>>(68)?
                .unwrap_or(0.0),
            weighted_fee_rate_p90: row
                .get::<_, Option<f64>>(69)?
                .unwrap_or(0.0),
        })
    })?;
    rows.collect()
}

/// Query blocks by timestamp range (for custom date ranges).
/// Query blocks by timestamp range, bounded by `limit` rows.
///
/// The limit is not optional: this is reachable as a public POST endpoint and
/// the range is entirely caller-controlled, so an unbounded form could be asked
/// for all 965k rows across ~55 columns. Callers pass one more than they intend
/// to accept, so a full result is distinguishable from a truncated one.
pub fn query_blocks_by_ts(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
    limit: u64,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT height, hash, timestamp, tx_count, size, weight, difficulty,
                total_fees, median_fee, median_fee_rate,
                segwit_spend_count, taproot_spend_count,
                p2pk_count, p2pkh_count, p2sh_count, p2wpkh_count, p2wsh_count,
                p2tr_count, multisig_count, unknown_script_count,
                input_count, output_count, rbf_count, witness_bytes,
                inscription_count, inscription_bytes, inscription_envelope_bytes, brc20_count,
                op_return_count, op_return_bytes,
                runes_count, runes_bytes, omni_count, omni_bytes,
                counterparty_count, counterparty_bytes,
                data_carrier_count, data_carrier_bytes,
                taproot_keypath_count, taproot_scriptpath_count,
                total_output_value, total_input_value,
                fee_rate_p10, fee_rate_p90, stamps_count, largest_tx_size,
                max_tx_fee, inscription_fees, runes_fees,
                legacy_tx_count, segwit_tx_count, taproot_tx_count,
                coinbase_text, fee_rate_p25, fee_rate_p75,
                coinbase_output_count, unspendable_output_count, p2a_count,
                brc20_bytes, p2pk_value, p2tr_value, multisig_value, miner,
                brc20_envelope_bytes, protocol_overlap_fees,
                weighted_fee_rate_p10, weighted_fee_rate_p25,
                weighted_median_fee_rate, weighted_fee_rate_p75,
                weighted_fee_rate_p90
         FROM blocks WHERE timestamp >= ?1 AND timestamp <= ?2 ORDER BY height ASC LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![from_ts, to_ts, limit], |row| {
        Ok(BlockRow {
            height: row.get(0)?,
            hash: row.get(1)?,
            timestamp: row.get(2)?,
            tx_count: row.get(3)?,
            size: row.get(4)?,
            weight: row.get(5)?,
            difficulty: row.get(6)?,
            total_fees: row.get(7)?,
            median_fee: row.get(8)?,
            median_fee_rate: row.get(9)?,
            segwit_spend_count: row.get(10)?,
            taproot_spend_count: row.get(11)?,
            p2pk_count: row.get(12)?,
            p2pkh_count: row.get(13)?,
            p2sh_count: row.get(14)?,
            p2wpkh_count: row.get(15)?,
            p2wsh_count: row.get(16)?,
            p2tr_count: row.get(17)?,
            multisig_count: row.get(18)?,
            unknown_script_count: row.get(19)?,
            input_count: row.get(20)?,
            output_count: row.get(21)?,
            rbf_count: row.get(22)?,
            witness_bytes: row.get(23)?,
            inscription_count: row.get(24)?,
            inscription_bytes: row.get(25)?,
            inscription_envelope_bytes: row.get(26)?,
            brc20_count: row.get(27)?,
            op_return_count: row.get(28)?,
            op_return_bytes: row.get(29)?,
            runes_count: row.get(30)?,
            runes_bytes: row.get(31)?,
            omni_count: row.get(32)?,
            omni_bytes: row.get(33)?,
            counterparty_count: row.get(34)?,
            counterparty_bytes: row.get(35)?,
            data_carrier_count: row.get(36)?,
            data_carrier_bytes: row.get(37)?,
            taproot_keypath_count: row.get(38)?,
            taproot_scriptpath_count: row.get(39)?,
            total_output_value: row.get(40)?,
            total_input_value: row.get(41)?,
            fee_rate_p10: row.get(42)?,
            fee_rate_p90: row.get(43)?,
            stamps_count: row.get(44)?,
            largest_tx_size: row.get(45)?,
            max_tx_fee: row.get(46)?,
            inscription_fees: row.get(47)?,
            runes_fees: row.get(48)?,
            legacy_tx_count: row.get(49)?,
            segwit_tx_count: row.get(50)?,
            taproot_tx_count: row.get(51)?,
            coinbase_text: row.get(52)?,
            fee_rate_p25: row.get(53)?,
            fee_rate_p75: row.get(54)?,
            coinbase_output_count: row.get(55)?,
            unspendable_output_count: row.get(56)?,
            brc20_bytes: row.get(58)?,
            p2pk_value: row.get(59)?,
            p2tr_value: row.get(60)?,
            multisig_value: row.get(61)?,
            p2a_count: row.get(57)?,
            miner: row.get::<_, Option<String>>(62)?.unwrap_or_default(),
            brc20_envelope_bytes: row.get::<_, Option<u64>>(63)?.unwrap_or(0),
            protocol_overlap_fees: row.get::<_, Option<u64>>(64)?.unwrap_or(0),
            weighted_fee_rate_p10: row
                .get::<_, Option<f64>>(65)?
                .unwrap_or(0.0),
            weighted_fee_rate_p25: row
                .get::<_, Option<f64>>(66)?
                .unwrap_or(0.0),
            weighted_median_fee_rate: row
                .get::<_, Option<f64>>(67)?
                .unwrap_or(0.0),
            weighted_fee_rate_p75: row
                .get::<_, Option<f64>>(68)?
                .unwrap_or(0.0),
            weighted_fee_rate_p90: row
                .get::<_, Option<f64>>(69)?
                .unwrap_or(0.0),
        })
    })?;
    rows.collect()
}

/// Full block detail row returned by `query_block_by_height`.
/// Includes coinbase metadata (version, miner, locktime, sequence).
#[derive(serde::Serialize)]
pub struct FullBlockRow {
    pub height: u64,
    pub hash: String,
    pub timestamp: u64,
    pub tx_count: u64,
    pub size: u64,
    pub weight: u64,
    pub difficulty: f64,
    pub op_return_count: u64,
    pub op_return_bytes: u64,
    pub runes_count: u64,
    pub runes_bytes: u64,
    pub data_carrier_count: u64,
    pub data_carrier_bytes: u64,
    pub inscription_count: u64,
    pub inscription_bytes: u64,
    pub inscription_envelope_bytes: u64,
    pub version: u32,
    pub total_fees: u64,
    pub median_fee: u64,
    pub median_fee_rate: f64,
    pub coinbase_locktime: u64,
    pub coinbase_sequence: u64,
    pub miner: String,
    pub segwit_spend_count: u64,
    /// Misnamed: counts created P2TR outputs. Kept because it is serialized
    /// and consumers may still read it; `p2tr_count` is the same value under
    /// the right name.
    pub taproot_spend_count: u64,
    /// Added 2026-09-16. The block detail modal reads all three of these and
    /// the endpoint did not send them, so `p2tr_count` was `undefined` and
    /// threw on `.toLocaleString()`, and the Inputs / Outputs row was silently
    /// skipped by its own `> 0` guard and had never rendered. All three
    /// columns were already stored; only this DTO omitted them.
    pub p2tr_count: u64,
    pub input_count: u64,
    pub output_count: u64,
    pub weighted_median_fee_rate: f64,
    pub brc20_count: u64,
    pub counterparty_count: u64,
    pub counterparty_bytes: u64,
    pub stamps_count: u64,
    pub omni_count: u64,
    pub omni_bytes: u64,
}

/// Query a single block by height. Returns None if not found.
pub fn query_block_by_height(
    conn: &Connection,
    height: u64,
) -> rusqlite::Result<Option<FullBlockRow>> {
    conn.query_row(
        "SELECT height, hash, timestamp, tx_count, size, weight, difficulty,
                op_return_count, op_return_bytes, runes_count, runes_bytes,
                data_carrier_count, data_carrier_bytes, inscription_count, inscription_bytes,
                inscription_envelope_bytes,
                version, total_fees, miner,
                median_fee, median_fee_rate, coinbase_locktime, coinbase_sequence,
                segwit_spend_count, taproot_spend_count,
                p2tr_count, input_count, output_count,
                weighted_median_fee_rate, brc20_count,
                counterparty_count, counterparty_bytes, stamps_count,
                omni_count, omni_bytes
         FROM blocks WHERE height = ?1",
        params![height],
        |row| {
            Ok(Some(FullBlockRow {
                height: row.get(0)?,
                hash: row.get(1)?,
                timestamp: row.get(2)?,
                tx_count: row.get(3)?,
                size: row.get(4)?,
                weight: row.get(5)?,
                difficulty: row.get(6)?,
                op_return_count: row.get(7)?,
                op_return_bytes: row.get(8)?,
                runes_count: row.get(9)?,
                runes_bytes: row.get(10)?,
                data_carrier_count: row.get(11)?,
                data_carrier_bytes: row.get(12)?,
                inscription_count: row.get(13)?,
                inscription_bytes: row.get(14)?,
                inscription_envelope_bytes: row.get(15)?,
                version: row.get::<_, u32>(16)?,
                total_fees: row.get(17)?,
                miner: row.get(18)?,
                median_fee: row.get(19)?,
                median_fee_rate: row.get(20)?,
                coinbase_locktime: row.get(21)?,
                coinbase_sequence: row.get(22)?,
                segwit_spend_count: row.get(23)?,
                taproot_spend_count: row.get(24)?,
                p2tr_count: row.get(25)?,
                input_count: row.get(26)?,
                output_count: row.get(27)?,
                weighted_median_fee_rate: row.get(28)?,
                brc20_count: row.get(29)?,
                counterparty_count: row.get(30)?,
                counterparty_bytes: row.get(31)?,
                stamps_count: row.get(32)?,
                omni_count: row.get(33)?,
                omni_bytes: row.get(34)?,
            }))
        },
    )
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(other),
    })
}

/// Total block data size (in bytes) for all blocks below a given height.
pub fn query_cumulative_size(
    conn: &Connection,
    below_height: u64,
) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COALESCE(SUM(size), 0) FROM blocks WHERE height < ?1",
        params![below_height],
        |row| row.get(0),
    )
}

/// Cumulative block size before a given timestamp (for custom date ranges).
pub fn query_cumulative_size_before_ts(
    conn: &Connection,
    before_ts: u64,
) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COALESCE(SUM(size), 0) FROM blocks WHERE timestamp < ?1",
        params![before_ts],
        |row| row.get(0),
    )
}

/// One year's aggregates for a calendar date, as returned by [`query_on_this_day`]:
/// year, blocks, txs, fees, avg size, avg weight, inscriptions, runes, segwit txs,
/// taproot outputs, total inputs, total outputs.
pub type OnThisDayRow = (
    u32,
    u64,
    u64,
    u64,
    f64,
    f64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
);

/// "On This Day": aggregate block data grouped by year for a given month+day.
pub fn query_on_this_day(
    conn: &Connection,
    month_day: &str, // "04-01" format
) -> rusqlite::Result<Vec<OnThisDayRow>> {
    let mut stmt = conn.prepare(
        "SELECT CAST(strftime('%Y', datetime(timestamp, 'unixepoch')) AS INTEGER) as year,
                COUNT(*) as block_count,
                SUM(tx_count), SUM(total_fees),
                AVG(size), AVG(weight),
                SUM(inscription_count), SUM(runes_count),
                SUM(segwit_spend_count), SUM(taproot_spend_count),
                MIN(height), MAX(height),
                SUM(counterparty_count), SUM(stamps_count)
         FROM blocks
         WHERE strftime('%m-%d', datetime(timestamp, 'unixepoch')) = ?1
         GROUP BY year
         ORDER BY year DESC",
    )?;
    let rows = stmt.query_map(params![month_day], |row| {
        Ok((
            row.get::<_, u32>(0)?,                       // year
            row.get::<_, u64>(1)?,                       // block_count
            row.get::<_, u64>(2)?,                       // total_tx
            row.get::<_, u64>(3)?,                       // total_fees
            row.get::<_, f64>(4)?,                       // avg_size
            row.get::<_, f64>(5)?,                       // avg_weight
            row.get::<_, u64>(6)?,                       // inscriptions
            row.get::<_, u64>(7)?,                       // runes
            row.get::<_, u64>(8)?,                       // segwit_txs
            row.get::<_, u64>(9)?,                       // taproot_outputs
            row.get::<_, u64>(10)?,                      // first_block
            row.get::<_, u64>(11)?,                      // last_block
            row.get::<_, Option<u64>>(12)?.unwrap_or(0), // counterparty
            row.get::<_, Option<u64>>(13)?.unwrap_or(0), // stamps
        ))
    })?;
    rows.collect()
}

/// Single UTC calendar day aggregate for Almanac OG card rendering.
/// Queries `[day_start_ts, day_end_ts)` directly on `idx_blocks_timestamp`
/// (~144 rows) rather than scanning every year on that `MM-DD`.
pub fn query_almanac_day(
    conn: &Connection,
    day_start_ts: u64,
    day_end_ts: u64,
    year: u32,
) -> rusqlite::Result<Option<OnThisDayRow>> {
    let start = day_start_ts.min(i64::MAX as u64) as i64;
    let end = day_end_ts.min(i64::MAX as u64) as i64;
    let mut stmt = conn.prepare(
        "SELECT COUNT(*) as block_count,
                COALESCE(SUM(tx_count), 0), COALESCE(SUM(total_fees), 0),
                COALESCE(AVG(size), 0.0), COALESCE(AVG(weight), 0.0),
                COALESCE(SUM(inscription_count), 0), COALESCE(SUM(runes_count), 0),
                COALESCE(SUM(segwit_spend_count), 0), COALESCE(SUM(taproot_spend_count), 0),
                MIN(height), MAX(height),
                COALESCE(SUM(counterparty_count), 0), COALESCE(SUM(stamps_count), 0)
         FROM blocks
         WHERE timestamp >= ?1 AND timestamp < ?2",
    )?;
    stmt.query_row(params![start, end], |row| {
        let block_count = row.get::<_, u64>(0)?;
        if block_count == 0 {
            return Ok(None);
        }
        Ok(Some((
            year,
            block_count,
            row.get::<_, u64>(1)?,
            row.get::<_, u64>(2)?,
            row.get::<_, f64>(3)?,
            row.get::<_, f64>(4)?,
            row.get::<_, u64>(5)?,
            row.get::<_, u64>(6)?,
            row.get::<_, u64>(7)?,
            row.get::<_, u64>(8)?,
            row.get::<_, u64>(9)?,
            row.get::<_, u64>(10)?,
            row.get::<_, u64>(11)?,
            row.get::<_, u64>(12)?,
        )))
    })
}

/// Query top notable transactions confirmed inside a single Almanac day's
/// block height range `[first_block, last_block]` (uses `idx_notable_confirmed_height`).
pub fn query_almanac_notable_txs(
    conn: &Connection,
    first_block: u64,
    last_block: u64,
    limit: usize,
) -> rusqlite::Result<Vec<super::types::AlmanacNotableTx>> {
    let cap = limit.clamp(1, 10) as i64;
    let mut stmt = conn.prepare(
        "SELECT txid, notable_type, value, effective_value, effective_value_usd,
                matched_output_value, fee, vsize,
                coin_age_blocks, nonstandard_reason, op_return_text
         FROM notable_txs
         WHERE confirmed_height >= ?1 AND confirmed_height <= ?2
           AND (flags & ~32) != 0
         ORDER BY
            CASE
                WHEN (flags & 4194304) != 0 THEN 0
                WHEN (flags & 67108864) != 0 THEN 1
                WHEN (flags & 1048576) != 0 THEN 2
                WHEN (flags & 2097152) != 0 THEN 3
                WHEN (flags & 2) != 0 THEN 4
                ELSE 5
            END ASC,
            effective_value_usd DESC,
            value DESC
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![first_block, last_block, cap], |r| {
        Ok(super::types::AlmanacNotableTx {
            txid: r.get(0)?,
            notable_type: r.get(1)?,
            value: r.get::<_, i64>(2)?.max(0) as u64,
            effective_value: r.get::<_, i64>(3)?.max(0) as u64,
            effective_value_usd: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
            matched_output_value: r
                .get::<_, Option<i64>>(5)?
                .unwrap_or(0)
                .max(0) as u64,
            fee: r.get::<_, Option<i64>>(6)?.unwrap_or(0).max(0) as u64,
            vsize: r.get::<_, Option<i64>>(7)?.unwrap_or(0).max(0) as u64,
            coin_age_blocks: r.get::<_, Option<i64>>(8)?.unwrap_or(0).max(0)
                as u64,
            nonstandard_reason: r.get(9)?,
            op_return_text: r.get(10)?,
        })
    })?;
    rows.collect()
}

/// Per-block OP_RETURN data returned by `query_op_returns`.
#[derive(serde::Serialize)]
pub struct OpReturnRow {
    pub height: u64,
    pub timestamp: u64,
    pub tx_count: u64,
    pub size: u64,
    pub op_return_count: u64,
    pub op_return_bytes: u64,
    pub runes_count: u64,
    pub runes_bytes: u64,
    pub omni_count: u64,
    pub omni_bytes: u64,
    pub counterparty_count: u64,
    pub counterparty_bytes: u64,
    pub data_carrier_count: u64,
    pub data_carrier_bytes: u64,
}

/// Query OP_RETURN protocol breakdown by height range [from, to] inclusive.
pub fn query_op_returns(
    conn: &Connection,
    from: u64,
    to: u64,
) -> rusqlite::Result<Vec<OpReturnRow>> {
    let mut stmt = conn.prepare(
        "SELECT height, timestamp, tx_count, size, op_return_count, op_return_bytes,
                runes_count, runes_bytes, omni_count, omni_bytes,
                counterparty_count, counterparty_bytes,
                data_carrier_count, data_carrier_bytes
         FROM blocks WHERE height >= ?1 AND height <= ?2
         ORDER BY height ASC",
    )?;
    let rows = stmt.query_map(params![from, to], |row| {
        Ok(OpReturnRow {
            height: row.get(0)?,
            timestamp: row.get(1)?,
            tx_count: row.get(2)?,
            size: row.get(3)?,
            op_return_count: row.get(4)?,
            op_return_bytes: row.get(5)?,
            runes_count: row.get(6)?,
            runes_bytes: row.get(7)?,
            omni_count: row.get(8)?,
            omni_bytes: row.get(9)?,
            counterparty_count: row.get(10)?,
            counterparty_bytes: row.get(11)?,
            data_carrier_count: row.get(12)?,
            data_carrier_bytes: row.get(13)?,
        })
    })?;
    rows.collect()
}

/// Daily aggregated row returned by `query_daily_aggregates`.
/// avg_ fields are per-block averages; total_ fields are day-wide sums.
#[derive(serde::Serialize)]
pub struct DailyRow {
    pub date: String,
    pub block_count: u64,
    pub avg_size: f64,
    pub avg_weight: f64,
    pub avg_tx_count: f64,
    pub avg_difficulty: f64,
    pub total_op_return_count: u64,
    pub total_runes_count: u64,
    pub total_omni_count: u64,
    pub total_counterparty_count: u64,
    pub total_data_carrier_count: u64,
    pub total_op_return_bytes: u64,
    pub total_runes_bytes: u64,
    pub total_omni_bytes: u64,
    pub total_counterparty_bytes: u64,
    pub total_data_carrier_bytes: u64,
    pub total_fees: u64,
    pub avg_segwit_spend_count: f64,
    pub avg_taproot_spend_count: f64,
    pub avg_p2pk_count: f64,
    pub avg_p2pkh_count: f64,
    pub avg_p2sh_count: f64,
    pub avg_p2wpkh_count: f64,
    pub avg_p2wsh_count: f64,
    pub avg_p2tr_count: f64,
    pub avg_multisig_count: f64,
    pub avg_unknown_script_count: f64,
    pub avg_p2a_count: f64,
    pub avg_coinbase_output_count: f64,
    pub avg_unspendable_output_count: f64,
    pub avg_input_count: f64,
    pub avg_output_count: f64,
    pub avg_rbf_count: f64,
    pub avg_witness_bytes: f64,
    pub avg_inscription_count: f64,
    pub avg_inscription_bytes: f64,
    pub avg_brc20_count: f64,
    pub avg_taproot_keypath_count: f64,
    pub avg_taproot_scriptpath_count: f64,
    pub avg_fee_rate_p10: f64,
    pub avg_fee_rate_p90: f64,
    pub avg_stamps_count: f64,
    pub avg_median_fee_rate: f64,
    pub total_output_value: u64,
    pub total_input_value: u64,
    // --- v11 fields ---
    pub avg_inscription_envelope_bytes: f64,
    pub total_inscription_fees: u64,
    pub total_runes_fees: u64,
    pub avg_legacy_tx_count: f64,
    pub avg_segwit_tx_count: f64,
    pub avg_taproot_tx_count: f64,
    pub avg_brc20_bytes: f64,
    pub total_p2pk_value: u64,
    pub total_p2tr_value: u64,
    pub total_multisig_value: u64,
    pub total_subsidy: u64,
    pub avg_fee_rate_p25: f64,
    pub avg_fee_rate_p75: f64,
    pub avg_brc20_envelope_bytes: f64,
    pub total_protocol_overlap_fees: u64,
    pub avg_weighted_fee_rate_p10: f64,
    pub avg_weighted_fee_rate_p25: f64,
    pub avg_weighted_median_fee_rate: f64,
    pub avg_weighted_fee_rate_p75: f64,
    pub avg_weighted_fee_rate_p90: f64,
}

/// Rebuild a single day's row in the daily_blocks table by re-aggregating
/// from the raw blocks table. Called after new block ingestion.
/// Unix timestamp of the start of the UTC day containing `ts`.
///
/// UTC days align exactly to 86,400-second boundaries in Unix time, so this is
/// integer arithmetic rather than calendar math. Used to turn a block's own
/// timestamp into the identity of the `daily_blocks` row it belongs to.
pub fn day_start(ts: u64) -> u64 {
    ts - (ts % 86_400)
}

/// Re-aggregate the single UTC day containing `day_start_ts` from `blocks`.
///
/// Filters on a timestamp RANGE rather than `date(datetime(timestamp, ...)) = ?`.
/// The expression form is not sargable: it forces a full scan of every block for
/// each day refreshed (measured 502ms against 965k rows, versus 0.0ms for the
/// range form using `idx_blocks_timestamp`, identical results). That cost was
/// tolerable when only "today" was ever refreshed once per block, but this is now
/// called for every day touched by ingestion and backfill, where thousands of
/// full scans would be untenable.
///
/// `HAVING COUNT(*) > 0` keeps a day with no blocks from writing a row: the
/// aggregate-without-GROUP-BY would otherwise yield a single row with a NULL day
/// and a zero count, and `day` is the primary key.
pub fn refresh_daily_day(
    conn: &Connection,
    day_start_ts: u64,
) -> rusqlite::Result<()> {
    let start = day_start(day_start_ts);
    let end = start + 86_400;
    let day = timestamp_to_date(start);
    // Delete any stale row for `day` first so a cross-midnight reorg that
    // empties a UTC day never leaves a phantom `daily_blocks` row behind (D4).
    // SAVEPOINT works both standalone and nested inside an outer transaction.
    conn.execute_batch("SAVEPOINT sp_refresh_daily_day")?;
    let res = (|| -> rusqlite::Result<()> {
        conn.execute("DELETE FROM daily_blocks WHERE day = ?1", params![day])?;
        conn.execute(
            "INSERT OR REPLACE INTO daily_blocks
            (day, block_count, avg_size, avg_weight, avg_tx_count, avg_difficulty,
             total_op_return_count, total_runes_count, total_omni_count,
             total_counterparty_count, total_data_carrier_count,
             total_op_return_bytes, total_runes_bytes, total_omni_bytes,
             total_counterparty_bytes, total_data_carrier_bytes,
             total_fees, avg_segwit_spend_count, avg_taproot_spend_count,
             avg_p2pk_count, avg_p2pkh_count, avg_p2sh_count,
             avg_p2wpkh_count, avg_p2wsh_count, avg_p2tr_count,
             avg_multisig_count, avg_unknown_script_count, avg_p2a_count,
             avg_coinbase_output_count, avg_unspendable_output_count,
             avg_input_count, avg_output_count, avg_rbf_count, avg_witness_bytes,
             avg_inscription_count, avg_inscription_bytes, avg_brc20_count,
             avg_taproot_keypath_count, avg_taproot_scriptpath_count,
             avg_fee_rate_p10, avg_fee_rate_p90, avg_stamps_count, avg_median_fee_rate,
             total_output_value, total_input_value,
             avg_inscription_envelope_bytes, total_inscription_fees, total_runes_fees,
             avg_legacy_tx_count, avg_segwit_tx_count, avg_taproot_tx_count,
             avg_fee_rate_p25, avg_fee_rate_p75,
             avg_brc20_bytes, total_p2pk_value, total_p2tr_value,
             total_multisig_value, total_subsidy,
             avg_brc20_envelope_bytes, total_protocol_overlap_fees,
             avg_weighted_fee_rate_p10, avg_weighted_fee_rate_p25,
             avg_weighted_median_fee_rate, avg_weighted_fee_rate_p75,
             avg_weighted_fee_rate_p90)
         SELECT ?1,
                COUNT(*), AVG(size), AVG(weight), AVG(tx_count), AVG(difficulty),
                SUM(op_return_count), SUM(runes_count), SUM(omni_count),
                SUM(counterparty_count), SUM(data_carrier_count),
                SUM(op_return_bytes), SUM(runes_bytes), SUM(omni_bytes),
                SUM(counterparty_bytes), SUM(data_carrier_bytes),
                SUM(total_fees),
                AVG(segwit_spend_count), AVG(taproot_spend_count),
                AVG(p2pk_count), AVG(p2pkh_count), AVG(p2sh_count),
                AVG(p2wpkh_count), AVG(p2wsh_count), AVG(p2tr_count),
                AVG(multisig_count), AVG(unknown_script_count), AVG(p2a_count),
                AVG(coinbase_output_count), AVG(unspendable_output_count),
                AVG(input_count), AVG(output_count), AVG(rbf_count), AVG(witness_bytes),
                AVG(inscription_count), AVG(inscription_bytes), AVG(brc20_count),
                AVG(taproot_keypath_count), AVG(taproot_scriptpath_count),
                COALESCE(AVG(fee_rate_p10) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(fee_rate_p90) FILTER (WHERE tx_count > 1), 0.0),
                AVG(stamps_count),
                COALESCE(AVG(median_fee_rate) FILTER (WHERE tx_count > 1), 0.0),
                SUM(total_output_value), SUM(total_input_value),
                AVG(inscription_envelope_bytes), SUM(inscription_fees), SUM(runes_fees),
                AVG(legacy_tx_count), AVG(segwit_tx_count), AVG(taproot_tx_count),
                COALESCE(AVG(fee_rate_p25) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(fee_rate_p75) FILTER (WHERE tx_count > 1), 0.0),
                AVG(brc20_bytes),
                SUM(p2pk_value), SUM(p2tr_value), SUM(multisig_value),
                SUM(CASE WHEN height / 210000 >= 64 THEN 0 ELSE 5000000000 >> (height / 210000) END),
                AVG(brc20_envelope_bytes),
                SUM(protocol_overlap_fees),
                COALESCE(AVG(weighted_fee_rate_p10) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p25) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_median_fee_rate) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p75) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p90) FILTER (WHERE tx_count > 1), 0.0)
         FROM blocks
         WHERE timestamp >= ?2 AND timestamp < ?3
         HAVING COUNT(*) > 0",
            params![day, start, end],
        )?;
        Ok(())
    })();
    match res {
        Ok(()) => {
            if let Err(e) =
                conn.execute_batch("RELEASE SAVEPOINT sp_refresh_daily_day")
            {
                let _ = conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT sp_refresh_daily_day; \
                     RELEASE SAVEPOINT sp_refresh_daily_day",
                );
                return Err(e);
            }
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute_batch(
                "ROLLBACK TO SAVEPOINT sp_refresh_daily_day; \
                 RELEASE SAVEPOINT sp_refresh_daily_day",
            );
            Err(e)
        }
    }
}

/// Re-aggregate every distinct UTC day covered by `timestamps`.
///
/// This is the function every writer to `blocks` must call. A block's day is
/// derived from the block's OWN timestamp, never from the system clock: a block
/// mined at 23:59 and ingested at 00:00 belongs to the day it was mined, and
/// refreshing "today" instead left the previous day permanently short (50 such
/// days in the local database before this shipped).
///
/// Returns the number of distinct days refreshed. Days are de-duplicated, so a
/// 100-block batch spanning one day costs one refresh, not 100.
pub fn refresh_daily_blocks_for_timestamps(
    conn: &Connection,
    timestamps: impl IntoIterator<Item = u64>,
) -> rusqlite::Result<usize> {
    let days: std::collections::BTreeSet<u64> =
        timestamps.into_iter().map(day_start).collect();
    for day in &days {
        refresh_daily_day(conn, *day)?;
    }
    Ok(days.len())
}

/// Column list and aggregate shared by the full-table rebuild paths.
const REBUILD_DAILY_SQL: &str = "INSERT OR REPLACE INTO daily_blocks
            (day, block_count, avg_size, avg_weight, avg_tx_count, avg_difficulty,
             total_op_return_count, total_runes_count, total_omni_count,
             total_counterparty_count, total_data_carrier_count,
             total_op_return_bytes, total_runes_bytes, total_omni_bytes,
             total_counterparty_bytes, total_data_carrier_bytes,
             total_fees, avg_segwit_spend_count, avg_taproot_spend_count,
             avg_p2pk_count, avg_p2pkh_count, avg_p2sh_count,
             avg_p2wpkh_count, avg_p2wsh_count, avg_p2tr_count,
             avg_multisig_count, avg_unknown_script_count, avg_p2a_count,
             avg_coinbase_output_count, avg_unspendable_output_count,
             avg_input_count, avg_output_count, avg_rbf_count, avg_witness_bytes,
             avg_inscription_count, avg_inscription_bytes, avg_brc20_count,
             avg_taproot_keypath_count, avg_taproot_scriptpath_count,
             avg_fee_rate_p10, avg_fee_rate_p90, avg_stamps_count, avg_median_fee_rate,
             total_output_value, total_input_value,
             avg_inscription_envelope_bytes, total_inscription_fees, total_runes_fees,
             avg_legacy_tx_count, avg_segwit_tx_count, avg_taproot_tx_count,
             avg_fee_rate_p25, avg_fee_rate_p75,
             avg_brc20_bytes, total_p2pk_value, total_p2tr_value,
             total_multisig_value, total_subsidy,
             avg_brc20_envelope_bytes, total_protocol_overlap_fees,
             avg_weighted_fee_rate_p10, avg_weighted_fee_rate_p25,
             avg_weighted_median_fee_rate, avg_weighted_fee_rate_p75,
             avg_weighted_fee_rate_p90)
         SELECT date(datetime(timestamp, 'unixepoch')),
                COUNT(*), AVG(size), AVG(weight), AVG(tx_count), AVG(difficulty),
                SUM(op_return_count), SUM(runes_count), SUM(omni_count),
                SUM(counterparty_count), SUM(data_carrier_count),
                SUM(op_return_bytes), SUM(runes_bytes), SUM(omni_bytes),
                SUM(counterparty_bytes), SUM(data_carrier_bytes),
                SUM(total_fees),
                AVG(segwit_spend_count), AVG(taproot_spend_count),
                AVG(p2pk_count), AVG(p2pkh_count), AVG(p2sh_count),
                AVG(p2wpkh_count), AVG(p2wsh_count), AVG(p2tr_count),
                AVG(multisig_count), AVG(unknown_script_count), AVG(p2a_count),
                AVG(coinbase_output_count), AVG(unspendable_output_count),
                AVG(input_count), AVG(output_count), AVG(rbf_count), AVG(witness_bytes),
                AVG(inscription_count), AVG(inscription_bytes), AVG(brc20_count),
                AVG(taproot_keypath_count), AVG(taproot_scriptpath_count),
                COALESCE(AVG(fee_rate_p10) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(fee_rate_p90) FILTER (WHERE tx_count > 1), 0.0),
                AVG(stamps_count),
                COALESCE(AVG(median_fee_rate) FILTER (WHERE tx_count > 1), 0.0),
                SUM(total_output_value), SUM(total_input_value),
                AVG(inscription_envelope_bytes), SUM(inscription_fees), SUM(runes_fees),
                AVG(legacy_tx_count), AVG(segwit_tx_count), AVG(taproot_tx_count),
                COALESCE(AVG(fee_rate_p25) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(fee_rate_p75) FILTER (WHERE tx_count > 1), 0.0),
                AVG(brc20_bytes),
                SUM(p2pk_value), SUM(p2tr_value), SUM(multisig_value),
                SUM(CASE WHEN height / 210000 >= 64 THEN 0 ELSE 5000000000 >> (height / 210000) END),
                AVG(brc20_envelope_bytes),
                SUM(protocol_overlap_fees),
                COALESCE(AVG(weighted_fee_rate_p10) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p25) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_median_fee_rate) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p75) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p90) FILTER (WHERE tx_count > 1), 0.0)
         FROM blocks
         GROUP BY date(datetime(timestamp, 'unixepoch'))";

/// Rebuild every `daily_blocks` row from `blocks`, unconditionally.
///
/// The maintenance counterpart to [`rebuild_all_daily_blocks`], which refuses to
/// run once the table has any rows. That guard is right for startup and wrong for
/// repair: columns added by a later `ALTER TABLE` keep their `DEFAULT 0` in every
/// pre-existing daily row, because nothing re-aggregates a historical day after
/// the extras backfill populates it in `blocks`. Run via
/// `cargo run --bin rebuild_daily_blocks --features ssr`.
///
/// One grouped scan over `blocks` rather than a seek per day: cheaper than the
/// equivalent loop once more than a handful of days need repair.
pub fn rebuild_daily_blocks_force(conn: &Connection) -> rusqlite::Result<u64> {
    conn.execute_batch(REBUILD_DAILY_SQL)?;
    conn.query_row("SELECT COUNT(*) FROM daily_blocks", [], |r| r.get(0))
}

/// Count days present in `blocks` that have no `daily_blocks` row.
///
/// Cheap enough to run at startup as a health probe. A non-zero result means the
/// rollup has fallen behind and daily-mode charts (every range above 5,000
/// blocks) are rendering incomplete data.
pub fn daily_blocks_missing_days(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM (
             SELECT DISTINCT date(datetime(timestamp, 'unixepoch')) AS d FROM blocks
             EXCEPT SELECT day FROM daily_blocks
         )",
        [],
        |r| r.get(0),
    )
}

/// Populate the entire daily_blocks table from scratch. Used on first run
/// when the table is empty but blocks already exist.
pub fn rebuild_all_daily_blocks(conn: &Connection) -> rusqlite::Result<u64> {
    let count: u64 =
        conn.query_row("SELECT COUNT(*) FROM daily_blocks", [], |r| r.get(0))?;
    let block_count: u64 =
        conn.query_row("SELECT COUNT(*) FROM blocks", [], |r| r.get(0))?;

    // Only rebuild if blocks exist but daily_blocks is empty
    if count > 0 || block_count == 0 {
        return Ok(count);
    }

    tracing::info!(
        "Building daily_blocks table from {} blocks...",
        block_count
    );
    conn.execute_batch(REBUILD_DAILY_SQL)?;
    let new_count: u64 =
        conn.query_row("SELECT COUNT(*) FROM daily_blocks", [], |r| r.get(0))?;
    tracing::info!("Built {} daily_blocks rows", new_count);
    Ok(new_count)
}

/// Query pre-computed daily aggregates from the daily_blocks table.
/// Falls back to raw aggregation if the table is empty.
pub fn query_daily_aggregates_fast(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Vec<DailyRow>> {
    // Convert timestamps to date strings for the pre-computed table
    let from_day = timestamp_to_date(from_ts);
    let to_day = timestamp_to_date(to_ts);

    let mut stmt = conn.prepare(
        "SELECT day, block_count, avg_size, avg_weight, avg_tx_count, avg_difficulty,
                total_op_return_count, total_runes_count, total_omni_count,
                total_counterparty_count, total_data_carrier_count,
                total_op_return_bytes, total_runes_bytes, total_omni_bytes,
                total_counterparty_bytes, total_data_carrier_bytes,
                total_fees, avg_segwit_spend_count, avg_taproot_spend_count,
                avg_p2pk_count, avg_p2pkh_count, avg_p2sh_count,
                avg_p2wpkh_count, avg_p2wsh_count, avg_p2tr_count,
                avg_multisig_count, avg_unknown_script_count,
                avg_input_count, avg_output_count, avg_rbf_count, avg_witness_bytes,
                avg_inscription_count, avg_inscription_bytes, avg_brc20_count,
                avg_taproot_keypath_count, avg_taproot_scriptpath_count,
                avg_fee_rate_p10, avg_fee_rate_p90, avg_stamps_count, avg_median_fee_rate,
                total_output_value, total_input_value,
                avg_inscription_envelope_bytes, total_inscription_fees, total_runes_fees,
                avg_legacy_tx_count, avg_segwit_tx_count, avg_taproot_tx_count,
                avg_fee_rate_p25, avg_fee_rate_p75,
                -- Appended rather than placed beside the other script-type
                -- columns on purpose: these rows are read positionally, so a
                -- mid-list insertion would shift every index after it.
                avg_p2a_count, avg_coinbase_output_count,
                avg_unspendable_output_count, avg_brc20_bytes,
                total_p2pk_value, total_p2tr_value, total_multisig_value,
                total_subsidy,
                avg_brc20_envelope_bytes, total_protocol_overlap_fees,
                avg_weighted_fee_rate_p10, avg_weighted_fee_rate_p25,
                avg_weighted_median_fee_rate, avg_weighted_fee_rate_p75,
                avg_weighted_fee_rate_p90
         FROM daily_blocks
         WHERE day >= ?1 AND day <= ?2
         ORDER BY day ASC",
    )?;
    let rows = stmt.query_map(params![from_day, to_day], |row| {
        Ok(DailyRow {
            date: row.get(0)?,
            block_count: row.get(1)?,
            avg_size: row.get(2)?,
            avg_weight: row.get(3)?,
            avg_tx_count: row.get(4)?,
            avg_difficulty: row.get(5)?,
            total_op_return_count: row.get(6)?,
            total_runes_count: row.get(7)?,
            total_omni_count: row.get(8)?,
            total_counterparty_count: row.get(9)?,
            total_data_carrier_count: row.get(10)?,
            total_op_return_bytes: row.get(11)?,
            total_runes_bytes: row.get(12)?,
            total_omni_bytes: row.get(13)?,
            total_counterparty_bytes: row.get(14)?,
            total_data_carrier_bytes: row.get(15)?,
            total_fees: row.get(16)?,
            avg_segwit_spend_count: row.get(17)?,
            avg_taproot_spend_count: row.get(18)?,
            avg_p2pk_count: row.get(19)?,
            avg_p2pkh_count: row.get(20)?,
            avg_p2sh_count: row.get(21)?,
            avg_p2wpkh_count: row.get(22)?,
            avg_p2wsh_count: row.get(23)?,
            avg_p2tr_count: row.get(24)?,
            avg_multisig_count: row.get(25)?,
            avg_unknown_script_count: row.get(26)?,
            avg_input_count: row.get(27)?,
            avg_output_count: row.get(28)?,
            avg_rbf_count: row.get(29)?,
            avg_witness_bytes: row.get(30)?,
            avg_inscription_count: row.get(31)?,
            avg_inscription_bytes: row.get(32)?,
            avg_brc20_count: row.get(33)?,
            avg_taproot_keypath_count: row.get(34)?,
            avg_taproot_scriptpath_count: row.get(35)?,
            avg_fee_rate_p10: row.get(36)?,
            avg_fee_rate_p90: row.get(37)?,
            avg_stamps_count: row.get(38)?,
            avg_median_fee_rate: row.get(39)?,
            total_output_value: row.get::<_, Option<u64>>(40)?.unwrap_or(0),
            total_input_value: row.get::<_, Option<u64>>(41)?.unwrap_or(0),
            avg_inscription_envelope_bytes: row
                .get::<_, Option<f64>>(42)?
                .unwrap_or(0.0),
            total_inscription_fees: row.get::<_, Option<u64>>(43)?.unwrap_or(0),
            total_runes_fees: row.get::<_, Option<u64>>(44)?.unwrap_or(0),
            avg_legacy_tx_count: row.get::<_, Option<f64>>(45)?.unwrap_or(0.0),
            avg_segwit_tx_count: row.get::<_, Option<f64>>(46)?.unwrap_or(0.0),
            avg_taproot_tx_count: row.get::<_, Option<f64>>(47)?.unwrap_or(0.0),
            avg_fee_rate_p25: row.get::<_, Option<f64>>(48)?.unwrap_or(0.0),
            avg_fee_rate_p75: row.get::<_, Option<f64>>(49)?.unwrap_or(0.0),
            avg_p2a_count: row.get::<_, Option<f64>>(50)?.unwrap_or(0.0),
            avg_coinbase_output_count: row
                .get::<_, Option<f64>>(51)?
                .unwrap_or(0.0),
            avg_unspendable_output_count: row
                .get::<_, Option<f64>>(52)?
                .unwrap_or(0.0),
            avg_brc20_bytes: row.get::<_, Option<f64>>(53)?.unwrap_or(0.0),
            total_p2pk_value: row.get::<_, Option<i64>>(54)?.unwrap_or(0)
                as u64,
            total_p2tr_value: row.get::<_, Option<i64>>(55)?.unwrap_or(0)
                as u64,
            total_multisig_value: row.get::<_, Option<i64>>(56)?.unwrap_or(0)
                as u64,
            total_subsidy: row.get::<_, Option<i64>>(57)?.unwrap_or(0) as u64,
            avg_brc20_envelope_bytes: row
                .get::<_, Option<f64>>(58)?
                .unwrap_or(0.0),
            total_protocol_overlap_fees: row
                .get::<_, Option<i64>>(59)?
                .unwrap_or(0) as u64,
            avg_weighted_fee_rate_p10: row
                .get::<_, Option<f64>>(60)?
                .unwrap_or(0.0),
            avg_weighted_fee_rate_p25: row
                .get::<_, Option<f64>>(61)?
                .unwrap_or(0.0),
            avg_weighted_median_fee_rate: row
                .get::<_, Option<f64>>(62)?
                .unwrap_or(0.0),
            avg_weighted_fee_rate_p75: row
                .get::<_, Option<f64>>(63)?
                .unwrap_or(0.0),
            avg_weighted_fee_rate_p90: row
                .get::<_, Option<f64>>(64)?
                .unwrap_or(0.0),
        })
    })?;

    // Propagate row errors rather than dropping them. `filter_map(Result::ok)`
    // turned a single decode failure into silently truncated chart data, and
    // an all-rows failure into a full-table rescan via the fallback below.
    let result: Vec<DailyRow> = rows.collect::<rusqlite::Result<_>>()?;

    // Fall back to raw aggregation only when the pre-computed table has never
    // been built. Keying this on "no rows for the requested range" conflated
    // that with a range that legitimately has no days (a future window, or one
    // before genesis) and triggered a 965k-row GROUP BY on every such call.
    if result.is_empty() {
        let table_is_empty: bool = conn.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM daily_blocks)",
            [],
            |r| r.get(0),
        )?;
        if table_is_empty {
            return query_daily_aggregates(conn, from_ts, to_ts);
        }
    }

    Ok(result)
}

/// Convert a unix timestamp to a "YYYY-MM-DD" date string (UTC).
pub fn timestamp_to_date(ts: u64) -> String {
    let secs = ts as i64;
    let days = secs / 86400;
    // Compute date from days since epoch using civil calendar algorithm
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}", y, m, d)
}

/// Aggregate block data by UTC date within a timestamp range (raw scan).
/// Groups by `date(datetime(timestamp, 'unixepoch'))` and computes AVG/SUM.
/// Prefer `query_daily_aggregates_fast` which reads from the pre-computed table.
pub fn query_daily_aggregates(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Vec<DailyRow>> {
    let mut stmt = conn.prepare(
        "SELECT date(datetime(timestamp, 'unixepoch')) as day,
                COUNT(*) as block_count,
                AVG(size), AVG(weight), AVG(tx_count), AVG(difficulty),
                SUM(op_return_count), SUM(runes_count), SUM(omni_count),
                SUM(counterparty_count), SUM(data_carrier_count),
                SUM(op_return_bytes), SUM(runes_bytes), SUM(omni_bytes),
                SUM(counterparty_bytes), SUM(data_carrier_bytes),
                SUM(total_fees),
                AVG(segwit_spend_count), AVG(taproot_spend_count),
                AVG(p2pk_count), AVG(p2pkh_count), AVG(p2sh_count),
                AVG(p2wpkh_count), AVG(p2wsh_count), AVG(p2tr_count),
                AVG(multisig_count), AVG(unknown_script_count),
                AVG(input_count), AVG(output_count), AVG(rbf_count),
                AVG(witness_bytes),
                AVG(inscription_count), AVG(inscription_bytes),
                AVG(brc20_count),
                AVG(taproot_keypath_count), AVG(taproot_scriptpath_count),
                COALESCE(AVG(fee_rate_p10) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(fee_rate_p90) FILTER (WHERE tx_count > 1), 0.0),
                AVG(stamps_count),
                COALESCE(AVG(median_fee_rate) FILTER (WHERE tx_count > 1), 0.0),
                SUM(total_output_value), SUM(total_input_value),
                AVG(inscription_envelope_bytes), SUM(inscription_fees), SUM(runes_fees),
                AVG(legacy_tx_count), AVG(segwit_tx_count), AVG(taproot_tx_count),
                COALESCE(AVG(fee_rate_p25) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(fee_rate_p75) FILTER (WHERE tx_count > 1), 0.0),
                -- Appended, not placed with the other script types: this row
                -- is read positionally, so a mid-list insertion would shift
                -- every index after it.
                AVG(p2a_count), AVG(coinbase_output_count),
                AVG(unspendable_output_count), AVG(brc20_bytes),
                SUM(p2pk_value), SUM(p2tr_value), SUM(multisig_value),
                SUM(CASE WHEN height / 210000 >= 64 THEN 0 ELSE 5000000000 >> (height / 210000) END),
                AVG(brc20_envelope_bytes),
                SUM(protocol_overlap_fees),
                COALESCE(AVG(weighted_fee_rate_p10) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p25) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_median_fee_rate) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p75) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(AVG(weighted_fee_rate_p90) FILTER (WHERE tx_count > 1), 0.0)
         FROM blocks
         WHERE timestamp >= ?1 AND timestamp <= ?2
         GROUP BY day
         ORDER BY day ASC",
    )?;
    let rows = stmt.query_map(params![from_ts, to_ts], |row| {
        Ok(DailyRow {
            date: row.get(0)?,
            block_count: row.get(1)?,
            avg_size: row.get(2)?,
            avg_weight: row.get(3)?,
            avg_tx_count: row.get(4)?,
            avg_difficulty: row.get(5)?,
            total_op_return_count: row.get(6)?,
            total_runes_count: row.get(7)?,
            total_omni_count: row.get(8)?,
            total_counterparty_count: row.get(9)?,
            total_data_carrier_count: row.get(10)?,
            total_op_return_bytes: row.get(11)?,
            total_runes_bytes: row.get(12)?,
            total_omni_bytes: row.get(13)?,
            total_counterparty_bytes: row.get(14)?,
            total_data_carrier_bytes: row.get(15)?,
            total_fees: row.get(16)?,
            avg_segwit_spend_count: row.get(17)?,
            avg_taproot_spend_count: row.get(18)?,
            avg_p2pk_count: row.get(19)?,
            avg_p2pkh_count: row.get(20)?,
            avg_p2sh_count: row.get(21)?,
            avg_p2wpkh_count: row.get(22)?,
            avg_p2wsh_count: row.get(23)?,
            avg_p2tr_count: row.get(24)?,
            avg_multisig_count: row.get(25)?,
            avg_unknown_script_count: row.get(26)?,
            avg_input_count: row.get(27)?,
            avg_output_count: row.get(28)?,
            avg_rbf_count: row.get(29)?,
            avg_witness_bytes: row.get(30)?,
            avg_inscription_count: row.get(31)?,
            avg_inscription_bytes: row.get(32)?,
            avg_brc20_count: row.get(33)?,
            avg_taproot_keypath_count: row.get(34)?,
            avg_taproot_scriptpath_count: row.get(35)?,
            avg_fee_rate_p10: row.get(36)?,
            avg_fee_rate_p90: row.get(37)?,
            avg_stamps_count: row.get(38)?,
            avg_median_fee_rate: row.get(39)?,
            total_output_value: row.get::<_, Option<u64>>(40)?.unwrap_or(0),
            total_input_value: row.get::<_, Option<u64>>(41)?.unwrap_or(0),
            avg_inscription_envelope_bytes: row
                .get::<_, Option<f64>>(42)?
                .unwrap_or(0.0),
            total_inscription_fees: row.get::<_, Option<u64>>(43)?.unwrap_or(0),
            total_runes_fees: row.get::<_, Option<u64>>(44)?.unwrap_or(0),
            avg_legacy_tx_count: row.get::<_, Option<f64>>(45)?.unwrap_or(0.0),
            avg_segwit_tx_count: row.get::<_, Option<f64>>(46)?.unwrap_or(0.0),
            avg_taproot_tx_count: row.get::<_, Option<f64>>(47)?.unwrap_or(0.0),
            avg_fee_rate_p25: row.get::<_, Option<f64>>(48)?.unwrap_or(0.0),
            avg_fee_rate_p75: row.get::<_, Option<f64>>(49)?.unwrap_or(0.0),
            avg_p2a_count: row.get::<_, Option<f64>>(50)?.unwrap_or(0.0),
            avg_coinbase_output_count: row
                .get::<_, Option<f64>>(51)?
                .unwrap_or(0.0),
            avg_unspendable_output_count: row
                .get::<_, Option<f64>>(52)?
                .unwrap_or(0.0),
            avg_brc20_bytes: row.get::<_, Option<f64>>(53)?.unwrap_or(0.0),
            total_p2pk_value: row.get::<_, Option<i64>>(54)?.unwrap_or(0)
                as u64,
            total_p2tr_value: row.get::<_, Option<i64>>(55)?.unwrap_or(0)
                as u64,
            total_multisig_value: row.get::<_, Option<i64>>(56)?.unwrap_or(0)
                as u64,
            total_subsidy: row.get::<_, Option<i64>>(57)?.unwrap_or(0) as u64,
            avg_brc20_envelope_bytes: row
                .get::<_, Option<f64>>(58)?
                .unwrap_or(0.0),
            total_protocol_overlap_fees: row
                .get::<_, Option<i64>>(59)?
                .unwrap_or(0) as u64,
            avg_weighted_fee_rate_p10: row
                .get::<_, Option<f64>>(60)?
                .unwrap_or(0.0),
            avg_weighted_fee_rate_p25: row
                .get::<_, Option<f64>>(61)?
                .unwrap_or(0.0),
            avg_weighted_median_fee_rate: row
                .get::<_, Option<f64>>(62)?
                .unwrap_or(0.0),
            avg_weighted_fee_rate_p75: row
                .get::<_, Option<f64>>(63)?
                .unwrap_or(0.0),
            avg_weighted_fee_rate_p90: row
                .get::<_, Option<f64>>(64)?
                .unwrap_or(0.0),
        })
    })?;
    rows.collect()
}

/// Latest block timestamp via the `height` primary-key endpoint (`< 0.05 ms`).
pub fn latest_block_timestamp(
    conn: &Connection,
) -> rusqlite::Result<Option<u64>> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT timestamp FROM blocks ORDER BY height DESC LIMIT 1",
        [],
        |r| r.get::<_, u64>(0),
    )
    .optional()
}

/// Single-row aggregate summary for an arbitrary timestamp range.
///
/// Pass `(0, u64::MAX)` to take the unfiltered full-chain `ALL` fast path
/// (O(1) PK height endpoints + sequential PK scans, never binding `u64::MAX`
/// into SQLite).
pub fn query_range_summary(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<super::types::RangeSummary> {
    // Single deferred read transaction so height bounds, extended aggregates,
    // and main block sums all observe one consistent snapshot.
    let tx = conn.unchecked_transaction()?;
    let conn = &*tx;

    let is_all = from_ts == 0 && to_ts == u64::MAX;
    if !is_all && (from_ts > to_ts || from_ts > i64::MAX as u64) {
        return Ok(super::types::RangeSummary::default());
    }
    let to_ts = if is_all {
        to_ts
    } else {
        to_ts.min(i64::MAX as u64)
    };

    // Aggregate extended block-level metrics from `block_extended_stats`.
    // For full-chain ALL, use O(1) PK endpoints + unfiltered PK scan; for wide
    // bounded ranges (>25k blocks), use a contiguous PK range scan; for
    // narrower ranges, join directly on `blocks.timestamp`.
    let height_bounds: Option<(u64, u64)> = if is_all {
        conn.query_row(
            "SELECT (SELECT MIN(height) FROM blocks),
                    (SELECT MAX(height) FROM blocks)",
            [],
            |r| Ok((r.get::<_, Option<u64>>(0)?, r.get::<_, Option<u64>>(1)?)),
        )
        .ok()
        .and_then(|(lo, hi)| Some((lo?, hi?)))
    } else {
        conn.query_row(
            "SELECT MIN(height), MAX(height) FROM blocks
             WHERE timestamp >= ?1 AND timestamp <= ?2",
            params![from_ts, to_ts],
            |r| Ok((r.get::<_, Option<u64>>(0)?, r.get::<_, Option<u64>>(1)?)),
        )
        .ok()
        .and_then(|(lo, hi)| Some((lo?, hi?)))
    };

    let parse_ext_summary = |r: &rusqlite::Row<'_>| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?.max(0) as u64,
            r.get::<_, i64>(2)?.max(0) as u64,
            r.get::<_, i64>(3)?.max(0) as u64,
            r.get::<_, i64>(4)?.max(0) as u64,
            r.get::<_, i64>(5)?.max(0) as u64,
            r.get::<_, i64>(6)?.max(0) as u64,
            r.get::<_, i64>(7)?.max(0) as u64,
            r.get::<_, i64>(8)?.max(0) as u64,
            r.get::<_, i64>(9)?.max(0) as u64,
            r.get::<_, i64>(10)?.max(0) as u64,
        ))
    };

    let (
        net_utxo_change,
        total_same_tx_reuse_txs,
        total_same_tx_reuse_value,
        total_coinjoin_txs,
        total_coinjoin_value,
        total_uncompressed_pubkeys,
        total_p2a_spends,
        total_timelock_txs,
        total_csv_inputs,
        total_taproot_witness_bytes,
        total_segwit_v0_witness_bytes,
    ): (i64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) =
        match height_bounds {
            Some(_) if is_all => conn
                .query_row(
                    "SELECT
                        COALESCE(SUM(
                            net_p2pk_count + net_p2pkh_count + net_p2sh_count
                            + net_p2wpkh_count + net_p2wsh_count + net_p2tr_count
                            + net_multisig_count + net_p2a_count + net_other_count
                        ), 0),
                        COALESCE(SUM(same_tx_reuse_tx_count), 0),
                        COALESCE(SUM(same_tx_reuse_value), 0),
                        COALESCE(SUM(coinjoin_tx_count), 0),
                        COALESCE(SUM(coinjoin_value), 0),
                        COALESCE(SUM(uncompressed_pubkey_count), 0),
                        COALESCE(SUM(p2a_spend_count), 0),
                        COALESCE(SUM(timelock_height_count + timelock_time_count), 0),
                        COALESCE(SUM(csv_input_count), 0),
                        COALESCE(SUM(taproot_witness_bytes), 0),
                        COALESCE(SUM(segwit_v0_witness_bytes), 0)
                     FROM block_extended_stats",
                    [],
                    parse_ext_summary,
                )
                .unwrap_or((0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)),
            Some((min_h, max_h)) if max_h.saturating_sub(min_h) > 25_000 => {
                conn.query_row(
                    "SELECT
                        COALESCE(SUM(
                            net_p2pk_count + net_p2pkh_count + net_p2sh_count
                            + net_p2wpkh_count + net_p2wsh_count + net_p2tr_count
                            + net_multisig_count + net_p2a_count + net_other_count
                        ), 0),
                        COALESCE(SUM(same_tx_reuse_tx_count), 0),
                        COALESCE(SUM(same_tx_reuse_value), 0),
                        COALESCE(SUM(coinjoin_tx_count), 0),
                        COALESCE(SUM(coinjoin_value), 0),
                        COALESCE(SUM(uncompressed_pubkey_count), 0),
                        COALESCE(SUM(p2a_spend_count), 0),
                        COALESCE(SUM(timelock_height_count + timelock_time_count), 0),
                        COALESCE(SUM(csv_input_count), 0),
                        COALESCE(SUM(taproot_witness_bytes), 0),
                        COALESCE(SUM(segwit_v0_witness_bytes), 0)
                     FROM block_extended_stats
                     WHERE height >= ?1 AND height <= ?2",
                    params![min_h, max_h],
                    parse_ext_summary,
                )
                .unwrap_or((0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))
            }
            Some(_) => conn
                .query_row(
                    "SELECT
                        COALESCE(SUM(
                            e.net_p2pk_count + e.net_p2pkh_count + e.net_p2sh_count
                            + e.net_p2wpkh_count + e.net_p2wsh_count + e.net_p2tr_count
                            + e.net_multisig_count + e.net_p2a_count + e.net_other_count
                        ), 0),
                        COALESCE(SUM(e.same_tx_reuse_tx_count), 0),
                        COALESCE(SUM(e.same_tx_reuse_value), 0),
                        COALESCE(SUM(e.coinjoin_tx_count), 0),
                        COALESCE(SUM(e.coinjoin_value), 0),
                        COALESCE(SUM(e.uncompressed_pubkey_count), 0),
                        COALESCE(SUM(e.p2a_spend_count), 0),
                        COALESCE(SUM(e.timelock_height_count + e.timelock_time_count), 0),
                        COALESCE(SUM(e.csv_input_count), 0),
                        COALESCE(SUM(e.taproot_witness_bytes), 0),
                        COALESCE(SUM(e.segwit_v0_witness_bytes), 0)
                     FROM blocks b
                     JOIN block_extended_stats e ON e.height = b.height
                     WHERE b.timestamp >= ?1 AND b.timestamp <= ?2",
                    params![from_ts, to_ts],
                    parse_ext_summary,
                )
                .unwrap_or((0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)),
            None => (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
        };

    // Short-circuit `coinbase_op_return_tags != ''` before the 5 GLOB checks so
    // ~72% of historical rows skip string allocation (~2x faster scan on ALL).
    let summary_select = "SELECT COUNT(*),
                SUM(tx_count), SUM(size), SUM(weight),
                SUM(total_fees),
                COALESCE(AVG(weighted_median_fee_rate) FILTER (WHERE tx_count > 1), 0.0),
                MIN(timestamp), MAX(timestamp),
                SUM(segwit_spend_count), SUM(taproot_spend_count),
                SUM(taproot_keypath_count), SUM(taproot_scriptpath_count),
                SUM(p2pkh_count), SUM(p2sh_count),
                SUM(p2wpkh_count), SUM(p2wsh_count), SUM(p2tr_count),
                SUM(input_count), SUM(output_count), SUM(rbf_count),
                SUM(witness_bytes),
                SUM(inscription_count), SUM(inscription_bytes), SUM(brc20_count),
                SUM(op_return_count), SUM(op_return_bytes),
                SUM(runes_count), SUM(runes_bytes),
                SUM(omni_count), SUM(counterparty_count), SUM(data_carrier_count),
                SUM(total_output_value),
                MAX(size), MAX(total_fees),
                SUM(CASE WHEN tx_count <= 1 THEN 1 ELSE 0 END),
                COALESCE(AVG(median_fee) FILTER (WHERE tx_count > 1), 0.0),
                MAX(weighted_median_fee_rate),
                SUM(inscription_envelope_bytes),
                SUM(stamps_count),
                SUM(CASE WHEN coinbase_op_return_tags != '' AND (
                              (',' || coinbase_op_return_tags || ',') GLOB '*,RSKBLOCK,*'
                           OR (',' || coinbase_op_return_tags || ',') GLOB '*,CORE,*'
                           OR (',' || coinbase_op_return_tags || ',') GLOB '*,EXSAT,*'
                           OR (',' || coinbase_op_return_tags || ',') GLOB '*,Hathor,*'
                           OR (',' || coinbase_op_return_tags || ',') GLOB '*,Syscoin,*'
                         ) THEN 1 ELSE 0 END)
         FROM blocks";

    let parse_main = |row: &rusqlite::Row<'_>| {
        let block_count: u64 = row.get(0)?;
        let min_ts: u64 = row.get::<_, Option<u64>>(6)?.unwrap_or(0);
        let max_ts: u64 = row.get::<_, Option<u64>>(7)?.unwrap_or(0);
        let avg_block_time = if block_count > 1 {
            (max_ts - min_ts) as f64 / (block_count - 1) as f64 / 60.0
        } else {
            0.0
        };
        let total_tx: u64 = row.get::<_, Option<u64>>(1)?.unwrap_or(0);
        let total_size: u64 = row.get::<_, Option<u64>>(2)?.unwrap_or(0);
        let total_fees: u64 = row.get::<_, Option<u64>>(4)?.unwrap_or(0);
        let total_witness_bytes: u64 =
            row.get::<_, Option<u64>>(20)?.unwrap_or(0);
        let user_tx = total_tx.saturating_sub(block_count);
        Ok(super::types::RangeSummary {
            block_count,
            total_tx,
            total_size,
            total_weight: row.get::<_, Option<u64>>(3)?.unwrap_or(0),
            total_fees,
            avg_fee_rate: row.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
            avg_fee_per_tx: if user_tx > 0 {
                total_fees as f64 / user_tx as f64
            } else {
                0.0
            },
            avg_median_fee: row.get::<_, Option<f64>>(35)?.unwrap_or(0.0),
            median_fee_per_block: 0,
            avg_block_time,
            min_timestamp: min_ts,
            max_timestamp: max_ts,
            total_segwit_txs: row.get::<_, Option<u64>>(8)?.unwrap_or(0),
            total_taproot_outputs: row.get::<_, Option<u64>>(9)?.unwrap_or(0),
            total_taproot_keypath: row.get::<_, Option<u64>>(10)?.unwrap_or(0),
            total_taproot_scriptpath: row
                .get::<_, Option<u64>>(11)?
                .unwrap_or(0),
            total_p2pkh: row.get::<_, Option<u64>>(12)?.unwrap_or(0),
            total_p2sh: row.get::<_, Option<u64>>(13)?.unwrap_or(0),
            total_p2wpkh: row.get::<_, Option<u64>>(14)?.unwrap_or(0),
            total_p2wsh: row.get::<_, Option<u64>>(15)?.unwrap_or(0),
            total_p2tr: row.get::<_, Option<u64>>(16)?.unwrap_or(0),
            total_inputs: row.get::<_, Option<u64>>(17)?.unwrap_or(0),
            total_outputs: row.get::<_, Option<u64>>(18)?.unwrap_or(0),
            total_rbf: row.get::<_, Option<u64>>(19)?.unwrap_or(0),
            total_witness_bytes,
            total_inscriptions: row.get::<_, Option<u64>>(21)?.unwrap_or(0),
            total_inscription_bytes: row
                .get::<_, Option<u64>>(22)?
                .unwrap_or(0),
            total_inscription_envelope_bytes: row
                .get::<_, Option<u64>>(37)?
                .unwrap_or(0),
            total_brc20: row.get::<_, Option<u64>>(23)?.unwrap_or(0),
            total_op_return_count: row.get::<_, Option<u64>>(24)?.unwrap_or(0),
            total_op_return_bytes: row.get::<_, Option<u64>>(25)?.unwrap_or(0),
            total_runes: row.get::<_, Option<u64>>(26)?.unwrap_or(0),
            total_runes_bytes: row.get::<_, Option<u64>>(27)?.unwrap_or(0),
            total_omni: row.get::<_, Option<u64>>(28)?.unwrap_or(0),
            total_counterparty: row.get::<_, Option<u64>>(29)?.unwrap_or(0),
            total_stamps: row.get::<_, Option<u64>>(38)?.unwrap_or(0),
            total_data_carrier: row.get::<_, Option<u64>>(30)?.unwrap_or(0),
            total_output_value: row.get::<_, Option<u64>>(31)?.unwrap_or(0),
            max_block_size: row.get::<_, Option<u64>>(32)?.unwrap_or(0),
            max_block_fees: row.get::<_, Option<u64>>(33)?.unwrap_or(0),
            empty_block_count: row.get::<_, Option<u64>>(34)?.unwrap_or(0),
            max_fee_rate: row.get::<_, Option<f64>>(36)?.unwrap_or(0.0),
            witness_pct: if total_size > 0 {
                total_witness_bytes as f64 / total_size as f64 * 100.0
            } else {
                0.0
            },
            net_utxo_change,
            total_same_tx_reuse_txs,
            total_same_tx_reuse_value,
            total_coinjoin_txs,
            total_coinjoin_value,
            total_uncompressed_pubkeys,
            total_p2a_spends,
            total_timelock_txs,
            total_csv_inputs,
            total_taproot_witness_bytes,
            total_segwit_v0_witness_bytes,
            merged_mining_blocks: row.get::<_, Option<u64>>(39)?.unwrap_or(0),
        })
    };

    if is_all {
        conn.query_row(summary_select, [], parse_main)
    } else {
        let sql = format!(
            "{summary_select} WHERE timestamp >= ?1 AND timestamp <= ?2"
        );
        conn.query_row(&sql, params![from_ts, to_ts], parse_main)
    }
}

/// Per-block signaling status returned by signaling queries.
#[derive(serde::Serialize)]
pub struct SignalingBlock {
    pub height: u64,
    pub timestamp: u64,
    pub signaled: bool,
    pub miner: String,
}

/// Query per-block BIP9 version bit signaling status for a height range.
/// Checks whether `version & (1 << bit)` is set in each block.
pub fn query_signaling_bit(
    conn: &Connection,
    bit: u32,
    from: u64,
    to: u64,
) -> rusqlite::Result<Vec<SignalingBlock>> {
    // `checked_shl` rather than `<<`: callers are validated at the API
    // boundary, but a panic here takes the whole connection down, so this must
    // not depend on that having happened. An out-of-range bit matches nothing.
    let mask = 1i64.checked_shl(bit).unwrap_or(0);
    let mut stmt = conn.prepare(
        "SELECT height, timestamp, (version & ?1) != 0 as signaled, miner
         FROM blocks WHERE height >= ?2 AND height <= ?3
         ORDER BY height ASC",
    )?;
    let rows = stmt.query_map(params![mask, from, to], |row| {
        Ok(SignalingBlock {
            height: row.get(0)?,
            timestamp: row.get(1)?,
            signaled: row.get(2)?,
            miner: row.get(3)?,
        })
    })?;
    rows.collect()
}

/// BIP-54 signaling: coinbase locktime == height - 1 AND sequence != 0xffffffff
pub fn query_signaling_locktime(
    conn: &Connection,
    from: u64,
    to: u64,
) -> rusqlite::Result<Vec<SignalingBlock>> {
    let mut stmt = conn.prepare(
        "SELECT height, timestamp, (coinbase_locktime = height - 1 AND coinbase_sequence != 4294967295) as signaled, miner
         FROM blocks WHERE height >= ?1 AND height <= ?2
         ORDER BY height ASC",
    )?;
    let rows = stmt.query_map(params![from, to], |row| {
        Ok(SignalingBlock {
            height: row.get(0)?,
            timestamp: row.get(1)?,
            signaled: row.get(2)?,
            miner: row.get(3)?,
        })
    })?;
    rows.collect()
}

/// Per-retarget-period signaling summary.
#[derive(Clone, serde::Serialize)]
pub struct SignalingPeriod {
    pub period: u64,
    pub start_height: u64,
    pub end_height: u64,
    pub signaled_count: u64,
    pub total_blocks: u64,
    pub signaled_pct: f64,
}

/// Aggregate BIP9 version bit signaling by 2016-block retarget period.
pub fn query_signaling_periods_bit(
    conn: &Connection,
    bit: u32,
) -> rusqlite::Result<Vec<SignalingPeriod>> {
    let mask = 1i64.checked_shl(bit).unwrap_or(0);
    let mut stmt = conn.prepare(
        "SELECT height / 2016 as period,
                MIN(height), MAX(height),
                SUM(CASE WHEN (version & ?1) != 0 THEN 1 ELSE 0 END),
                COUNT(*)
         FROM blocks
         GROUP BY period
         ORDER BY period ASC",
    )?;
    let rows = stmt.query_map(params![mask], |row| {
        let signaled: u64 = row.get(3)?;
        let total: u64 = row.get(4)?;
        Ok(SignalingPeriod {
            period: row.get(0)?,
            start_height: row.get(1)?,
            end_height: row.get(2)?,
            signaled_count: signaled,
            total_blocks: total,
            signaled_pct: if total > 0 {
                signaled as f64 / total as f64 * 100.0
            } else {
                0.0
            },
        })
    })?;
    rows.collect()
}

/// Aggregate BIP-54 locktime signaling by 2016-block retarget period.
/// A block signals if coinbase_locktime == height - 1 AND coinbase_sequence != 0xFFFFFFFF.
pub fn query_signaling_periods_locktime(
    conn: &Connection,
) -> rusqlite::Result<Vec<SignalingPeriod>> {
    let mut stmt = conn.prepare(
        "SELECT height / 2016 as period,
                MIN(height), MAX(height),
                SUM(CASE WHEN coinbase_locktime = height - 1 AND coinbase_sequence != 4294967295 THEN 1 ELSE 0 END),
                COUNT(*)
         FROM blocks
         GROUP BY period
         ORDER BY period ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        let signaled: u64 = row.get(3)?;
        let total: u64 = row.get(4)?;
        Ok(SignalingPeriod {
            period: row.get(0)?,
            start_height: row.get(1)?,
            end_height: row.get(2)?,
            signaled_count: signaled,
            total_blocks: total,
            signaled_pct: if total > 0 {
                signaled as f64 / total as f64 * 100.0
            } else {
                0.0
            },
        })
    })?;
    rows.collect()
}

/// Database summary stats returned by `query_stats`.
#[derive(serde::Serialize)]
pub struct Stats {
    pub block_count: u64,
    pub min_height: u64,
    pub max_height: u64,
    pub latest_timestamp: u64,
}

/// Miner block counts for a height range
#[derive(serde::Serialize)]
pub struct MinerCount {
    pub miner: String,
    pub count: u64,
}

/// Query mining pool block counts for a height range, ordered by count DESC.
pub fn query_miner_dominance(
    conn: &Connection,
    from: u64,
    to: u64,
) -> rusqlite::Result<Vec<MinerCount>> {
    let mut stmt = conn.prepare(
        "SELECT miner, COUNT(*) as cnt FROM blocks
         WHERE height >= ?1 AND height <= ?2 AND miner != ''
         GROUP BY miner ORDER BY cnt DESC",
    )?;
    let rows = stmt.query_map(params![from, to], |row| {
        Ok(MinerCount {
            miner: row.get(0)?,
            count: row.get(1)?,
        })
    })?;
    rows.collect()
}

/// Query mining pool block counts for a timestamp range, ordered by count DESC.
///
/// Pass `(0, u64::MAX)` to take the unfiltered full-chain `ALL` PK scan fast
/// path (never binding `u64::MAX` into SQLite).
pub fn query_miner_dominance_daily(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Vec<MinerCount>> {
    let parse_miner = |row: &rusqlite::Row<'_>| {
        Ok(MinerCount {
            miner: row.get(0)?,
            count: row.get(1)?,
        })
    };
    if from_ts == 0 && to_ts == u64::MAX {
        let mut stmt = conn.prepare(
            "SELECT miner, COUNT(*) as cnt FROM blocks
             WHERE miner != ''
             GROUP BY miner ORDER BY cnt DESC",
        )?;
        let rows = stmt.query_map([], parse_miner)?;
        rows.collect()
    } else {
        if from_ts > to_ts || from_ts > i64::MAX as u64 {
            return Ok(Vec::new());
        }
        let to_ts = to_ts.min(i64::MAX as u64);
        let mut stmt = conn.prepare(
            "SELECT miner, COUNT(*) as cnt FROM blocks
             WHERE timestamp >= ?1 AND timestamp <= ?2 AND miner != ''
             GROUP BY miner ORDER BY cnt DESC",
        )?;
        let rows = stmt.query_map(params![from_ts, to_ts], parse_miner)?;
        rows.collect()
    }
}

/// Check whether `daily_blocks` currently accounts for every row in `blocks`.
///
/// Used as a fast guard (~6 ms on 980k blocks) before reading `daily_blocks`
/// for range aggregates so tests or partially rebuilt databases that insert
/// directly into `blocks` fall back cleanly to raw `blocks` scans.
fn daily_blocks_matches_blocks_count(
    conn: &Connection,
) -> rusqlite::Result<bool> {
    let blocks_count: u64 =
        conn.query_row("SELECT COUNT(*) FROM blocks", [], |r| r.get(0))?;
    if blocks_count == 0 {
        return Ok(false);
    }
    let daily_count: u64 = conn.query_row(
        "SELECT COALESCE(SUM(block_count), 0) FROM daily_blocks",
        [],
        |r| r.get(0),
    )?;
    Ok(daily_count == blocks_count)
}

/// Direct `blocks` fallback for [`query_daily_output_volumes`], grouping
/// non-coinbase output satoshis by UTC day number (`timestamp / 86400`).
fn query_daily_output_volumes_from_blocks(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Vec<(i64, u64)>> {
    let parse_row = |row: &rusqlite::Row<'_>| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<u64>>(1)?.unwrap_or(0),
        ))
    };
    if from_ts == 0 && to_ts == u64::MAX {
        let mut stmt = conn.prepare(
            "SELECT timestamp / 86400 AS day_num, SUM(total_output_value)
             FROM blocks
             WHERE total_output_value > 0
             GROUP BY day_num",
        )?;
        let rows = stmt.query_map([], parse_row)?;
        rows.collect()
    } else {
        let to_clamped = to_ts.min(i64::MAX as u64);
        let mut stmt = conn.prepare(
            "SELECT timestamp / 86400 AS day_num, SUM(total_output_value)
             FROM blocks
             WHERE timestamp >= ?1 AND timestamp <= ?2 AND total_output_value > 0
             GROUP BY day_num",
        )?;
        let rows = stmt.query_map(params![from_ts, to_clamped], parse_row)?;
        rows.collect()
    }
}

/// Query per-UTC-day non-coinbase output volume `(utc_day_num, sats)` for a
/// timestamp range so callers can value each day's volume at that day's
/// historical BTC/USD close.
///
/// Exact to the individual block:
/// - Short ranges (`<= 31` days) query `blocks` directly via the timestamp index.
/// - `ALL` (`(0, u64::MAX)`) reads `daily_blocks` directly when in sync (~2 ms).
/// - Longer bounded ranges split into partial boundary UTC days on `blocks`
///   plus full interior UTC days on `daily_blocks`.
pub fn query_daily_output_volumes(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Vec<(i64, u64)>> {
    if from_ts > to_ts || from_ts > i64::MAX as u64 {
        return Ok(Vec::new());
    }
    let is_all = from_ts == 0 && to_ts == u64::MAX;
    let to_clamped = to_ts.min(i64::MAX as u64);

    // Short windows hit only a few thousand indexed rows on `blocks` directly.
    if !is_all && to_clamped.saturating_sub(from_ts) <= 31 * 86_400 {
        return query_daily_output_volumes_from_blocks(
            conn, from_ts, to_clamped,
        );
    }

    if !daily_blocks_matches_blocks_count(conn)? {
        return query_daily_output_volumes_from_blocks(conn, from_ts, to_ts);
    }

    if is_all {
        let mut stmt = conn.prepare(
            "SELECT day, total_output_value
             FROM daily_blocks
             WHERE total_output_value > 0",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (day_str, sats) = row?;
            if let Some(day_num) =
                super::daily_prices::date_str_to_day(&day_str)
            {
                out.push((day_num, sats));
            }
        }
        return Ok(out);
    }

    let from_day = from_ts / 86_400;
    let to_day = to_clamped / 86_400;
    let leading_partial = !from_ts.is_multiple_of(86_400);
    let trailing_partial = to_clamped % 86_400 != 86_399;
    let first_full_day = if leading_partial {
        from_day + 1
    } else {
        from_day
    };
    let last_full_day = if trailing_partial {
        to_day.saturating_sub(1)
    } else {
        to_day
    };

    // Guard against far-future timestamps outside 4-digit `YYYY-MM-DD`
    // lexicographical order (`1970-01-01`..=`9999-12-31`) or `NaiveDate`
    // bounds; five-digit years like `+11476-09-09` sort before `2024-...`.
    let interior_bounds = if first_full_day <= last_full_day {
        match (
            super::daily_prices::day_to_date_str(first_full_day as i64),
            super::daily_prices::day_to_date_str(last_full_day as i64),
        ) {
            (Some(s), Some(e)) if s.len() == 10 && e.len() == 10 => {
                Some((s, e))
            }
            _ => {
                return query_daily_output_volumes_from_blocks(
                    conn, from_ts, to_clamped,
                );
            }
        }
    } else {
        None
    };

    let mut out = Vec::new();

    if leading_partial {
        let first_day_end = from_day
            .saturating_mul(86_400)
            .saturating_add(86_399)
            .min(to_clamped);
        let sats: u64 = conn.query_row(
            "SELECT COALESCE(SUM(total_output_value), 0)
                 FROM blocks
                 WHERE timestamp >= ?1 AND timestamp <= ?2",
            params![from_ts, first_day_end],
            |r| r.get(0),
        )?;
        if sats > 0 {
            out.push((from_day as i64, sats));
        }
    }

    if let Some((start_str, end_str)) = interior_bounds {
        let mut stmt = conn.prepare(
            "SELECT day, total_output_value
             FROM daily_blocks
             WHERE day >= ?1 AND day <= ?2 AND total_output_value > 0",
        )?;
        let rows = stmt.query_map(params![start_str, end_str], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
        })?;
        for row in rows {
            let (day_str, sats) = row?;
            if let Some(day_num) =
                super::daily_prices::date_str_to_day(&day_str)
            {
                out.push((day_num, sats));
            }
        }
    }

    if trailing_partial && to_day > from_day {
        let last_day_start = to_day.saturating_mul(86_400).max(from_ts);
        let sats: u64 = conn.query_row(
            "SELECT COALESCE(SUM(total_output_value), 0)
                 FROM blocks
                 WHERE timestamp >= ?1 AND timestamp <= ?2",
            params![last_day_start, to_clamped],
            |r| r.get(0),
        )?;
        if sats > 0 {
            out.push((to_day as i64, sats));
        }
    }

    Ok(out)
}

/// The lowest and highest block height inside a timestamp window.
///
/// Exists because the mining queries take heights while the range picker deals
/// in dates, and the conversion cannot be done arithmetically. Dividing a
/// window's duration by the 600-second target and counting back from the tip
/// gives a *length* in blocks, not a *position*, which is how a request for
/// April 2024 came back holding the most recent 61 days. Even anchored
/// correctly, 600 seconds per block is only true on average: the interval has
/// run from seconds to hours, so an estimate drifts by thousands of blocks
/// over historical windows.
///
/// `None` when no block falls in the window, which a date range entirely
/// before the first block or after the tip produces. That is a real answer and
/// the caller shows an empty chart rather than substituting the tip.
///
/// `idx_blocks_timestamp` covers this, so it is an index scan of the window's
/// two ends rather than a table scan.
pub fn query_height_range_for_window(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Option<(u64, u64)>> {
    conn.query_row(
        "SELECT MIN(height), MAX(height) FROM blocks \
         WHERE timestamp >= ?1 AND timestamp <= ?2",
        params![from_ts, to_ts],
        |row| {
            // Both are NULL together when the window holds nothing, since
            // SQLite's MIN and MAX skip NULLs and there are no rows at all.
            Ok(match (row.get::<_, Option<u64>>(0)?, row.get(1)?) {
                (Some(lo), Some(hi)) => Some((lo, hi)),
                _ => None,
            })
        },
    )
}

/// The difficulty retargets a timestamp window can draw, plus the one before
/// it.
///
/// Every multiple of 2,016 is a retarget block and its stored difficulty is
/// the new epoch's difficulty exactly, so an adjustment is two consecutive
/// rows of this and no reconstruction. The window's first retarget needs the
/// epoch before it to have a percentage at all, which is what the inner
/// subquery fetches: the highest retarget block stamped before the window
/// starts. Its own adjustment happened outside the window and is not drawn.
///
/// **Generated rather than scanned.** `WHERE height % 2016 = 0` cannot use an
/// index, so it reads every row: 19.3ms warm against 2.1ms for this, measured
/// read-only over the live 967,000-row database on 2026-09-16. The recursive
/// term produces the ~480 candidate heights and each one is a primary-key
/// lookup.
///
/// Rows come back in height order, which is also timestamp order across
/// retargets, so the caller can walk consecutive pairs.
pub fn query_retargets_for_window(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Vec<super::types::Retarget>> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE r(h) AS (
           SELECT 0
           UNION ALL SELECT h + 2016 FROM r
           WHERE h + 2016 <= (SELECT MAX(height) FROM blocks)
         )
         SELECT b.height, b.timestamp, b.difficulty
         FROM r JOIN blocks b ON b.height = r.h
         WHERE b.timestamp <= ?2
           AND b.height >= (SELECT COALESCE(MAX(b2.height), 0)
                            FROM r r2 JOIN blocks b2 ON b2.height = r2.h
                            WHERE b2.timestamp < ?1)
         ORDER BY b.height",
    )?;
    let rows = stmt.query_map(params![from_ts, to_ts], |row| {
        Ok(super::types::Retarget {
            height: row.get(0)?,
            timestamp: row.get(1)?,
            difficulty: row.get(2)?,
        })
    })?;
    rows.collect()
}

/// Empty blocks (tx_count == 1, coinbase only) for a height range
/// Empty blocks (coinbase-only) per calendar month, as (YYYY-MM, count).
///
/// Aggregated in SQL rather than by shipping rows. Both empty-block charts only
/// ever group: one by month, one by pool. The previous per-row query returned
/// 89,926 rows for the ALL range so the client could fold them into ~210 bars.
/// Measured 0.58s for the full chain against a ~4MB payload and a client-side
/// group-by.
pub fn query_empty_blocks_monthly(
    conn: &Connection,
    from: u64,
    to: u64,
) -> rusqlite::Result<Vec<(String, u64)>> {
    let mut stmt = conn.prepare(
        "SELECT strftime('%Y-%m', datetime(timestamp, 'unixepoch')) AS month,
                COUNT(*)
         FROM blocks
         WHERE height >= ?1 AND height <= ?2 AND tx_count <= 1
         GROUP BY month
         ORDER BY month ASC",
    )?;
    let rows = stmt
        .query_map(params![from, to], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

/// Empty blocks per mining pool, as (pool, count), highest first.
///
/// Blank miner strings become "Unknown". Note that the early chain dominates
/// this at wide ranges: 86,656 of 89,926 all-time empty blocks are unattributed,
/// because pool identification depends on coinbase patterns that did not exist
/// in 2009-2010.
pub fn query_empty_blocks_by_pool(
    conn: &Connection,
    from: u64,
    to: u64,
) -> rusqlite::Result<Vec<(String, u64)>> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(NULLIF(miner, ''), 'Unknown') AS pool, COUNT(*) AS c
         FROM blocks
         WHERE height >= ?1 AND height <= ?2 AND tx_count <= 1
         GROUP BY pool
         ORDER BY c DESC, pool ASC",
    )?;
    let rows = stmt
        .query_map(params![from, to], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

/// Get database summary (block count, height range, latest timestamp).
/// Uses MIN/MAX on the primary key (instant B-tree lookup) instead of COUNT(*)
/// to avoid a full table scan on 900k+ rows.
pub fn query_stats(conn: &Connection) -> rusqlite::Result<Option<Stats>> {
    // Use MIN/MAX on primary key (instant B-tree lookup) and derive count.
    // Avoids COUNT(*) which forces a full table scan on 900k+ rows.
    // timestamp uses idx_blocks_timestamp index for MAX.
    conn.query_row(
        "SELECT COALESCE(MIN(height),0), COALESCE(MAX(height),0),
                (SELECT timestamp FROM blocks ORDER BY height DESC LIMIT 1)
         FROM blocks",
        [],
        |row| {
            let min_h: u64 = row.get(0)?;
            let max_h: u64 = row.get(1)?;
            let latest_ts: Option<u64> = row.get(2)?;
            match latest_ts {
                Some(ts) => Ok(Some(Stats {
                    block_count: max_h - min_h + 1,
                    min_height: min_h,
                    max_height: max_h,
                    latest_timestamp: ts,
                })),
                None => Ok(None),
            }
        },
    )
}

/// Get the timestamp of a block at a specific height.
pub fn query_block_timestamp(
    conn: &Connection,
    height: u64,
) -> rusqlite::Result<Option<u64>> {
    conn.query_row(
        "SELECT timestamp FROM blocks WHERE height = ?1",
        params![height],
        |row| row.get(0),
    )
    .optional()
}

// === Mempool transaction functions ===

/// Input data for [`insert_mempool_tx`]. Use `..Default::default()` to skip
/// fields you don't care about (useful in tests). Required fields have no
/// meaningful defaults but the struct still derives `Default` so tests can
/// skip unrelated fields.
#[derive(Debug, Clone, Default)]
pub struct MempoolTxInsert<'a> {
    pub txid: &'a str,
    pub fee: u64,
    pub vsize: u32,
    pub value: u64,
    pub first_seen: u64,
    pub notable_type: Option<&'a str>,
    pub value_usd: Option<f64>,
    pub input_count: u64,
    pub output_count: u64,
    pub op_return_text: Option<&'a str>,
    pub tx_flags: u32,
}

/// Record positive mempool evidence. Only clear `awaiting_readmission` when no
/// active block confirmation claim is stamped, so a delayed pre-block write
/// cannot prime a double-spent row to resurrect upon a subsequent `Revoke`.
pub fn insert_mempool_tx(
    conn: &Connection,
    tx: &MempoolTxInsert<'_>,
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO mempool_txs
             (txid, fee, vsize, value, first_seen, notable_type, value_usd,
              input_count, output_count, op_return_text, tx_flags)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(txid) DO UPDATE SET
             awaiting_readmission = CASE
                 WHEN awaiting_readmission = 1 AND confirmed_height IS NULL THEN 0
                 ELSE awaiting_readmission
             END,
             tx_flags = tx_flags | excluded.tx_flags",
    )?;
    stmt.execute(params![
        tx.txid,
        tx.fee,
        tx.vsize,
        tx.value,
        tx.first_seen,
        tx.notable_type,
        tx.value_usd,
        tx.input_count,
        tx.output_count,
        tx.op_return_text,
        tx.tx_flags
    ])?;
    Ok(())
}

/// Persist backfilled `tx_flags`, `value` (when previously 0), and
/// `op_return_text` for a small batch of unconfirmed mempool transactions in a
/// single SQLite transaction so script X-Ray flags survive restarts.
pub fn update_mempool_tx_flags_batch(
    conn: &mut Connection,
    updates: &[(String, u64, u32, Option<String>)],
) -> rusqlite::Result<usize> {
    if updates.is_empty() {
        return Ok(0);
    }
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut updated = 0usize;
    {
        let mut stmt = tx.prepare_cached(
            "UPDATE mempool_txs
             SET tx_flags = tx_flags | ?1,
                 value = CASE WHEN value = 0 THEN ?2 ELSE value END,
                 op_return_text = COALESCE(op_return_text, ?3)
             WHERE txid = ?4",
        )?;
        for (txid, value, flags, op_return_text) in updates {
            updated += stmt.execute(params![
                flags,
                value,
                op_return_text.as_deref(),
                txid
            ])?;
        }
    }
    tx.commit()?;
    Ok(updated)
}

/// Stamp both tables atomically. The writer reservation must precede the
/// generation check: otherwise a delayed writer can stamp a row re-added
/// after D while waiting for SQLite. Never overwrite a legacy hashless claim.
pub(crate) fn confirm_heartbeat_txs(
    conn: &mut Connection,
    txids: &[String],
    hash: &str,
    height: u64,
    confirmed_at: u64,
    current: impl FnOnce() -> bool,
) -> rusqlite::Result<(u64, u64)> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !current() {
        return Ok((0, 0));
    }
    let (mut count, mut fees) = (0, 0);
    for chunk in txids.chunks(100) {
        let ids = vec!["?"; chunk.len()].join(",");
        let claim =
            "confirmed_hash = ?1, confirmed_height = ?2, confirmed_at = ?3";
        let matches = format!(
            "txid IN ({ids}) AND (confirmed_height IS NULL OR confirmed_hash != ?1)"
        );
        for (is_mempool, sql) in [
            (true, format!("UPDATE mempool_txs SET {claim}, awaiting_readmission = 1 WHERE {matches} RETURNING fee")),
            (false, format!("UPDATE notable_txs SET {claim} WHERE {matches}")),
        ] {
            let mut stmt = tx.prepare_cached(&sql)?;
            stmt.raw_bind_parameter(1, hash)?;
            stmt.raw_bind_parameter(2, height)?;
            stmt.raw_bind_parameter(3, confirmed_at)?;
            for (i, id) in chunk.iter().enumerate() {
                stmt.raw_bind_parameter(i + 4, id)?;
            }
            if is_mempool {
                let mut rows = stmt.raw_query();
                while let Some(row) = rows.next()? {
                    count += 1;
                    fees += row.get::<_, u64>(0)?;
                }
            } else {
                stmt.raw_execute()?;
            }
        }
    }
    tx.commit()?;
    Ok((count, fees))
}

/// A D removes only this block's evidence. It does not supply the positive
/// observation needed to clear `awaiting_readmission` on the mempool row.
pub(crate) fn revoke_heartbeat_claims(
    conn: &mut Connection,
    hash: &str,
) -> rusqlite::Result<()> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for table in ["mempool_txs", "notable_txs"] {
        tx.execute(&format!(
            "UPDATE {table} SET confirmed_hash = NULL, confirmed_height = NULL, confirmed_at = NULL
             WHERE confirmed_hash = ?1"
        ), [hash])?;
    }
    tx.commit()
}

/// Reconcile mempool_txs against the node's live mempool: delete unconfirmed rows
/// whose txid is no longer in the mempool (RBF-replaced, fee-evicted, or confirmed
/// in a block we never marked). Keeps the table ≈ the node's real mempool so the
/// heartbeat brick count reflects reality, not accumulated ghosts. `current` is
/// the node's getrawmempool txid set. Returns the number of rows deleted.
pub fn prune_departed_mempool_txs(
    conn: &Connection,
    current: &std::collections::HashSet<String>,
    max_delete: usize,
) -> rusqlite::Result<u64> {
    // SAFETY: never prune against an empty set: an empty getrawmempool means the
    // node is restarting / mempool not loaded, and deleting everything would wipe
    // the table. The caller also guards this, belt-and-suspenders here.
    if current.is_empty() {
        return Ok(0);
    }
    // Currently-unconfirmed txids in the table (uses idx_mempool_unconfirmed).
    let table_txids: Vec<String> = {
        let mut stmt = conn.prepare_cached(
            "SELECT txid FROM mempool_txs WHERE confirmed_height IS NULL",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    // Departed = unconfirmed in the table but gone from the node's mempool.
    let mut departed: Vec<&str> = table_txids
        .iter()
        .filter(|t| !current.contains(*t))
        .map(|s| s.as_str())
        .collect();
    if departed.is_empty() {
        return Ok(0);
    }
    // Bound work per call: a large first-time backlog deleted in one shot would
    // hold a long write lock, back up ZMQ inserts, and exhaust the connection
    // pool. Trim to max_delete; the rest clears over subsequent cycles.
    if departed.len() > max_delete {
        departed.truncate(max_delete);
    }
    let tx = immediate_tx(conn)?;
    let mut deleted = 0u64;
    for chunk in departed.chunks(100) {
        let placeholders: Vec<&str> = chunk.iter().map(|_| "?").collect();
        let sql = format!(
            "DELETE FROM mempool_txs WHERE confirmed_height IS NULL AND txid IN ({})",
            placeholders.join(",")
        );
        let mut stmt = tx.prepare(&sql)?;
        for (i, txid) in chunk.iter().enumerate() {
            stmt.raw_bind_parameter(i + 1, *txid)?;
        }
        deleted += stmt.raw_execute()? as u64;
    }
    tx.commit()?;
    Ok(deleted)
}

/// Insert txs that are in the node's mempool (`entries`, from getrawmempool
/// verbose) but MISSING from the table. The reconcile's counterpart to
/// [`prune_departed_mempool_txs`]: ZMQ `rawtx` can miss txs (send high-water-mark
/// drops under load, a reconnect gap while the subscriber was down, or a
/// `getmempoolentry` failure that drops the tx) and nothing else re-adds them, so
/// the table drifts BELOW the node's real mempool. This backfills that gap so the
/// heartbeat brick count tracks the node instead of under-reporting.
///
/// Only txid/fee/vsize/time are known from the verbose mempool, so backfilled
/// rows carry no notable enrichment (value_usd / notable_type / op_return_text),
/// identical to how the startup seed inserts. Each entry's `time` is used as
/// `first_seen` when non-zero, falling back to `fallback_first_seen` otherwise.
/// Capped at `max_insert` per call so a large first-time backlog can't hold a
/// long write lock or exhaust the pool; the remainder clears over subsequent
/// reconcile cycles. Returns the number of rows inserted.
pub fn insert_missing_mempool_txs(
    conn: &Connection,
    entries: &[super::rpc::VerboseMempoolEntry],
    fallback_first_seen: u64,
    max_insert: usize,
) -> rusqlite::Result<u64> {
    if entries.is_empty() {
        return Ok(0);
    }
    // Currently-unconfirmed txids already in the table (uses idx_mempool_unconfirmed).
    // Filtering against this up front means the max_insert cap counts real inserts,
    // not no-op INSERT OR IGNOREs against rows we already have.
    let existing: std::collections::HashSet<String> = {
        let mut stmt = conn.prepare_cached(
            "SELECT txid FROM mempool_txs WHERE confirmed_height IS NULL AND awaiting_readmission = 0",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    let tx = immediate_tx(conn)?;
    let mut inserted = 0u64;
    for entry in entries {
        if existing.contains(&entry.txid) {
            continue;
        }
        let first_seen = if entry.time > 0 {
            entry.time
        } else {
            fallback_first_seen
        };
        // Clears awaiting_readmission only once any revoked block claim has
        // cleared confirmed_height (see insert_mempool_tx).
        insert_mempool_tx(
            &tx,
            &MempoolTxInsert {
                txid: &entry.txid,
                fee: entry.fee,
                vsize: entry.vsize,
                first_seen,
                tx_flags: super::heartbeat_sync::TxFlags::from_mempool_entry(
                    entry.is_rbf,
                    entry.is_segwit,
                    entry.is_package,
                    entry.is_1p1c,
                    entry.is_cpfp,
                    entry.is_chain,
                ),
                ..Default::default()
            },
        )?;
        inserted += 1;
        if inserted as usize >= max_insert {
            break;
        }
    }
    tx.commit()?;
    Ok(inserted)
}

/// Delete a bounded batch of CONFIRMED mempool_txs rows older than
/// `confirmed_before`. Confirmed txs have left the mempool and are never shown as
/// bricks (the history query filters confirmed_height IS NULL), so keeping them
/// (previously 7 days) just bloated the table to millions of rows. Capped per
/// call to avoid a long write lock. Unconfirmed rows are handled separately by
/// prune_departed_mempool_txs (the reconcile). Returns rows deleted.
/// Delete `notable_txs` rows that were announced but never confirmed and are
/// older than `first_seen_before`. Returns the number deleted.
///
/// `notable_txs` had no prune path at all (204,021 rows accumulated in five
/// months locally, ~40k/month, unbounded). It is deliberately narrower than the
/// mempool pruners: **confirmed rows are never deleted**, because they are the
/// historical record the Lookout page is built on and their retention is a
/// product decision, not a housekeeping one. What this removes is only the
/// ghosts: transactions that entered the mempool, were flagged notable, and
/// then vanished via RBF replacement or fee eviction without ever landing in a
/// block. Those are not events that happened, and 72,436 of the local rows are
/// in that state.
pub fn prune_unconfirmed_notable_txs(
    conn: &Connection,
    first_seen_before: u64,
    max_delete: usize,
) -> rusqlite::Result<u64> {
    let deleted = conn.execute(
        "DELETE FROM notable_txs
         WHERE txid IN (
             SELECT txid FROM notable_txs
             WHERE confirmed_height IS NULL AND first_seen < ?1
             LIMIT ?2
         )",
        params![first_seen_before as i64, max_delete as i64],
    )?;
    Ok(deleted as u64)
}

pub fn prune_confirmed_mempool_txs(
    conn: &Connection,
    confirmed_before: u64,
    max_delete: usize,
) -> rusqlite::Result<u64> {
    // A select followed by a separate delete-by-txid could erase a readmission.
    let deleted = conn.execute(
        "DELETE FROM mempool_txs WHERE txid IN (
             SELECT txid FROM mempool_txs
             WHERE confirmed_height IS NOT NULL AND confirmed_at < ?1 LIMIT ?2
         )",
        params![confirmed_before, max_delete],
    )?;
    Ok(deleted as u64)
}

/// Query recent unconfirmed mempool transactions (for SSE history).
pub fn query_recent_mempool_txs(
    conn: &Connection,
    since: u64,
    limit: u64,
) -> rusqlite::Result<Vec<MempoolTxRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT txid, fee, vsize, value, first_seen, notable_type, value_usd,
                input_count, output_count, op_return_text, tx_flags
         FROM mempool_txs
         WHERE confirmed_height IS NULL AND awaiting_readmission = 0 AND first_seen >= ?1
         ORDER BY first_seen DESC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![since, limit], |row| {
        Ok(MempoolTxRow {
            txid: row.get(0)?,
            fee: row.get(1)?,
            vsize: row.get(2)?,
            value: row.get(3)?,
            first_seen: row.get(4)?,
            notable_type: row.get(5)?,
            value_usd: row.get(6)?,
            input_count: row.get(7)?,
            output_count: row.get(8)?,
            op_return_text: row.get(9)?,
            tx_flags: row.get::<_, Option<u32>>(10)?.unwrap_or(0),
        })
    })?;
    rows.collect()
}

/// Prune old transactions (confirmed + stale unconfirmed). Keep last N days.
pub fn prune_mempool_txs(
    conn: &Connection,
    older_than: u64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM mempool_txs WHERE first_seen < ?1",
        params![older_than],
    )
}

/// Parameters for persisting one observed RBF replacement edge.
pub struct RbfReplacementInsert<'a> {
    pub replaced_txid: &'a str,
    pub replacing_txid: &'a str,
    pub replaced_fee: Option<u64>,
    pub replaced_vsize: Option<u32>,
    pub replacing_fee: Option<u64>,
    pub replacing_vsize: Option<u32>,
    pub replaced_first_seen: u64,
    pub replaced_at: u64,
}

/// Persist one observed RBF replacement edge (`replaced_txid -> replacing_txid`).
pub fn insert_rbf_replacement(
    conn: &Connection,
    r: &RbfReplacementInsert<'_>,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO rbf_replacements (
             replaced_txid, replacing_txid,
             replaced_fee, replaced_vsize,
             replacing_fee, replacing_vsize,
             replaced_first_seen, replaced_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(replaced_txid) DO UPDATE SET
             replacing_txid      = excluded.replacing_txid,
             replaced_fee        = COALESCE(rbf_replacements.replaced_fee, excluded.replaced_fee),
             replaced_vsize      = COALESCE(rbf_replacements.replaced_vsize, excluded.replaced_vsize),
             replacing_fee       = COALESCE(excluded.replacing_fee, rbf_replacements.replacing_fee),
             replacing_vsize     = COALESCE(excluded.replacing_vsize, rbf_replacements.replacing_vsize),
             replaced_first_seen = CASE
                 WHEN rbf_replacements.replaced_first_seen > 0 THEN rbf_replacements.replaced_first_seen
                 ELSE excluded.replaced_first_seen
             END,
             replaced_at         = excluded.replaced_at",
        params![
            r.replaced_txid,
            r.replacing_txid,
            r.replaced_fee,
            r.replaced_vsize,
            r.replacing_fee,
            r.replacing_vsize,
            r.replaced_first_seen,
            r.replaced_at,
        ],
    )?;
    Ok(())
}

/// Prune RBF replacement records older than `older_than` (Unix seconds).
pub fn prune_rbf_replacements(
    conn: &Connection,
    older_than: u64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM rbf_replacements WHERE replaced_at < ?1",
        params![older_than],
    )
}

#[derive(Clone, Debug)]
struct RbfEdgeRow {
    replaced_txid: String,
    replacing_txid: String,
    replaced_fee: Option<u64>,
    replaced_vsize: Option<u32>,
    replacing_fee: Option<u64>,
    replacing_vsize: Option<u32>,
    replaced_first_seen: u64,
    replaced_at: u64,
}

fn fetch_rbf_outgoing(
    conn: &Connection,
    txid: &str,
) -> rusqlite::Result<Option<RbfEdgeRow>> {
    conn.query_row(
        "SELECT replaced_txid, replacing_txid, replaced_fee, replaced_vsize,
                replacing_fee, replacing_vsize, replaced_first_seen, replaced_at
         FROM rbf_replacements
         WHERE replaced_txid = ?1",
        params![txid],
        |row| {
            Ok(RbfEdgeRow {
                replaced_txid: row.get(0)?,
                replacing_txid: row.get(1)?,
                replaced_fee: row.get(2)?,
                replaced_vsize: row.get(3)?,
                replacing_fee: row.get(4)?,
                replacing_vsize: row.get(5)?,
                replaced_first_seen: row.get::<_, Option<u64>>(6)?.unwrap_or(0),
                replaced_at: row.get(7)?,
            })
        },
    )
    .optional()
}

fn fetch_rbf_incoming(
    conn: &Connection,
    txid: &str,
) -> rusqlite::Result<Option<RbfEdgeRow>> {
    conn.query_row(
        "SELECT replaced_txid, replacing_txid, replaced_fee, replaced_vsize,
                replacing_fee, replacing_vsize, replaced_first_seen, replaced_at
         FROM rbf_replacements
         WHERE replacing_txid = ?1
         ORDER BY replaced_at DESC, COALESCE(replaced_fee, 0) DESC, replaced_txid ASC
         LIMIT 1",
        params![txid],
        |row| {
            Ok(RbfEdgeRow {
                replaced_txid: row.get(0)?,
                replacing_txid: row.get(1)?,
                replaced_fee: row.get(2)?,
                replaced_vsize: row.get(3)?,
                replacing_fee: row.get(4)?,
                replacing_vsize: row.get(5)?,
                replaced_first_seen: row.get::<_, Option<u64>>(6)?.unwrap_or(0),
                replaced_at: row.get(7)?,
            })
        },
    )
    .optional()
}

/// Reconstruct the full ordered RBF replacement timeline containing `txid`
/// (whether `txid` is the original broadcast, an intermediate bump, or the
/// final replacing transaction). Returns `Ok(None)` when `txid` has no
/// recorded RBF edges.
pub fn query_rbf_chain(
    conn: &Connection,
    txid: &str,
) -> rusqlite::Result<Option<super::heartbeat_sync::RbfTimelineInfo>> {
    use super::heartbeat_sync::{RbfTimelineHop, RbfTimelineInfo};
    use std::collections::HashSet;

    const MAX_HOPS: usize = 32;
    let needle = txid.to_ascii_lowercase();

    let direct_out = fetch_rbf_outgoing(conn, &needle)?;
    let direct_in = fetch_rbf_incoming(conn, &needle)?;
    if direct_out.is_none() && direct_in.is_none() {
        return Ok(None);
    }

    let mut visited = HashSet::new();
    visited.insert(needle.clone());

    // Walk backward from `needle` to earliest ancestor.
    let mut back_edges: Vec<RbfEdgeRow> = Vec::new();
    let mut cur_back = direct_in.clone();
    while let Some(edge) = cur_back {
        if back_edges.len() >= MAX_HOPS
            || !visited.insert(edge.replaced_txid.clone())
        {
            break;
        }
        let prev_id = edge.replaced_txid.clone();
        back_edges.push(edge);
        cur_back = fetch_rbf_incoming(conn, &prev_id)?;
    }
    back_edges.reverse();

    // Walk forward from `needle` to final active replacement.
    let mut fwd_edges: Vec<RbfEdgeRow> = Vec::new();
    let mut cur_fwd = direct_out.clone();
    while let Some(edge) = cur_fwd {
        if fwd_edges.len() >= MAX_HOPS
            || !visited.insert(edge.replacing_txid.clone())
        {
            break;
        }
        let next_id = edge.replacing_txid.clone();
        fwd_edges.push(edge);
        cur_fwd = fetch_rbf_outgoing(conn, &next_id)?;
    }

    // Combine edges oldest -> newest: every edge contributes its `replaced_txid`
    // hop, and the very last edge also contributes the final `replacing_txid` hop.
    let mut all_edges = back_edges;
    all_edges.extend(fwd_edges);
    if all_edges.is_empty() {
        return Ok(None);
    }

    let mut timeline: Vec<RbfTimelineHop> =
        Vec::with_capacity(all_edges.len() + 1);
    for (idx, edge) in all_edges.iter().enumerate() {
        let first_seen = if edge.replaced_first_seen > 0 {
            edge.replaced_first_seen
        } else if idx > 0 {
            all_edges[idx - 1].replaced_at
        } else {
            0
        };
        timeline.push(RbfTimelineHop {
            txid: edge.replaced_txid.clone(),
            fee: edge.replaced_fee,
            vsize: edge.replaced_vsize,
            first_seen,
            replaced_at: Some(edge.replaced_at),
        });
    }
    let last_edge = all_edges.last().expect("all_edges checked non-empty");
    timeline.push(RbfTimelineHop {
        txid: last_edge.replacing_txid.clone(),
        fee: last_edge.replacing_fee,
        vsize: last_edge.replacing_vsize,
        first_seen: last_edge.replaced_at,
        replaced_at: None,
    });

    let is_replaced = direct_out.is_some();
    let is_replacement = direct_in.is_some();
    let replaced_by = direct_out.as_ref().map(|e| e.replacing_txid.clone());
    let final_txid = last_edge.replacing_txid.clone();
    let replaced_at = direct_out
        .as_ref()
        .map(|e| e.replaced_at)
        .or_else(|| direct_in.as_ref().map(|e| e.replaced_at));

    Ok(Some(RbfTimelineInfo {
        is_replaced,
        is_replacement,
        replaced_by,
        final_txid,
        final_status: "unknown".to_string(),
        final_block_height: None,
        replaced_at,
        timeline,
    }))
}

/// Row from the mempool_txs table, used for SSE history on connect.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MempoolTxRow {
    pub txid: String,
    /// Transaction fee in satoshis.
    pub fee: u64,
    /// Virtual size in vbytes.
    pub vsize: u32,
    /// Total output value in satoshis.
    pub value: u64,
    /// Unix timestamp when the transaction was first observed via ZMQ.
    pub first_seen: u64,
    /// Notable transaction type (matches notable::primary_type): "whale",
    /// "round_number", "large_inscription", "consolidation", "fan_out",
    /// "fee_outlier", "op_return_msg", or null for normal transactions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notable_type: Option<String>,
    /// Estimated USD value at time of detection (for whale txs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_usd: Option<f64>,
    /// Number of inputs in the transaction.
    pub input_count: u64,
    /// Number of outputs in the transaction.
    pub output_count: u64,
    /// Decoded OP_RETURN text, if the tx contains a readable message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op_return_text: Option<String>,
    /// Persisted `TxFlags` bitmask (notable + protocol/X-Ray bits).
    #[serde(default)]
    pub tx_flags: u32,
}

// ═══════════════════════════════════════════════════════════════════════════
// Notable Transactions (Whale Watch): persistent, long-lived table
// ═══════════════════════════════════════════════════════════════════════════

/// A notable transaction record used for the Whale Watch / Lookout feature.
/// Derives Default so filters and partial queries are easy.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct NotableTx {
    pub txid: String,
    pub notable_type: String,
    pub flags: u32,
    pub fee: u64,
    pub vsize: u32,
    pub value: u64,
    pub max_output_value: u64,
    pub value_usd: f64,
    pub effective_value: u64,
    pub effective_value_usd: f64,
    pub matched_output_value: u64,
    pub input_count: u64,
    pub output_count: u64,
    pub witness_bytes: u64,
    pub inscription_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inscription_mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op_return_text: Option<String>,
    pub first_seen: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_height: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_hash: Option<String>,
    pub classifier_version: u32,
    pub coin_age_blocks: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonstandard_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_meta: Option<String>,
}

/// Input data for [`insert_notable_tx`] and [`upsert_notable_tx`].
/// Use `..Default::default()` in tests.
#[derive(Debug, Clone, Default)]
pub struct NotableTxInsert<'a> {
    pub txid: &'a str,
    pub notable_type: &'a str,
    pub flags: u32,
    pub fee: u64,
    pub vsize: u32,
    pub value: u64,
    pub max_output_value: u64,
    pub value_usd: f64,
    pub effective_value: u64,
    pub effective_value_usd: f64,
    pub matched_output_value: u64,
    pub input_count: u64,
    pub output_count: u64,
    pub witness_bytes: u64,
    pub inscription_bytes: u64,
    pub inscription_mime: Option<&'a str>,
    pub op_return_text: Option<&'a str>,
    pub first_seen: u64,
    pub confirmed_height: Option<u64>,
    pub confirmed_at: Option<u64>,
    pub confirmed_hash: Option<&'a str>,
    pub classifier_version: u32,
    pub coin_age_blocks: u64,
    pub nonstandard_reason: Option<&'a str>,
    pub detail_meta: Option<&'a str>,
}

const NOTABLE_SELECT_COLS: &str =
    "txid, notable_type, flags, fee, vsize, value, max_output_value, value_usd,
     effective_value, effective_value_usd, matched_output_value,
     input_count, output_count, witness_bytes, inscription_bytes,
     inscription_mime, op_return_text, first_seen, confirmed_height,
     confirmed_at, confirmed_hash, classifier_version,
     coin_age_blocks, nonstandard_reason, detail_meta";

fn notable_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NotableTx> {
    Ok(NotableTx {
        txid: row.get(0)?,
        notable_type: row.get(1)?,
        flags: row.get::<_, i64>(2)? as u32,
        fee: row.get(3)?,
        vsize: row.get(4)?,
        value: row.get(5)?,
        max_output_value: row.get(6)?,
        value_usd: row.get(7)?,
        effective_value: row.get(8)?,
        effective_value_usd: row.get(9)?,
        matched_output_value: row.get(10)?,
        input_count: row.get(11)?,
        output_count: row.get(12)?,
        witness_bytes: row.get(13)?,
        inscription_bytes: row.get(14)?,
        inscription_mime: row.get(15)?,
        op_return_text: row.get(16)?,
        first_seen: row.get(17)?,
        confirmed_height: row.get(18)?,
        confirmed_at: row.get(19)?,
        confirmed_hash: row.get(20)?,
        classifier_version: row.get::<_, i64>(21)? as u32,
        coin_age_blocks: row.get::<_, i64>(22)?.max(0) as u64,
        nonstandard_reason: row.get(23)?,
        detail_meta: row.get(24)?,
    })
}

fn resolved_flags_for_insert(tx: &NotableTxInsert<'_>) -> u32 {
    if tx.flags != 0 {
        tx.flags
    } else {
        super::notable::flag_bit_for_slug(tx.notable_type).unwrap_or(0)
    }
}

fn resolved_effective_for_insert(tx: &NotableTxInsert<'_>) -> (u64, f64) {
    if tx.effective_value > 0
        || tx.effective_value_usd > 0.0
        || tx.classifier_version >= 2
    {
        (tx.effective_value, tx.effective_value_usd)
    } else {
        (tx.value, tx.value_usd)
    }
}

/// Insert a tentative notable tx (mempool arrival). Uses INSERT OR IGNORE so
/// duplicates on reconnect never overwrite an existing canonical row.
pub fn insert_notable_tx(
    conn: &Connection,
    tx: &NotableTxInsert<'_>,
) -> rusqlite::Result<()> {
    let flags = resolved_flags_for_insert(tx);
    let (eff_val, eff_usd) = resolved_effective_for_insert(tx);
    conn.execute(
        "INSERT OR IGNORE INTO notable_txs
         (txid, notable_type, flags, fee, vsize, value, max_output_value, value_usd,
          effective_value, effective_value_usd, matched_output_value,
          input_count, output_count, witness_bytes, inscription_bytes,
          inscription_mime, op_return_text, first_seen,
          confirmed_height, confirmed_at, confirmed_hash, classifier_version,
          coin_age_blocks, nonstandard_reason, detail_meta)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
        params![
            tx.txid,
            tx.notable_type,
            flags as i64,
            tx.fee,
            tx.vsize,
            tx.value,
            tx.max_output_value,
            tx.value_usd,
            eff_val,
            eff_usd,
            tx.matched_output_value,
            tx.input_count,
            tx.output_count,
            tx.witness_bytes,
            tx.inscription_bytes,
            tx.inscription_mime,
            tx.op_return_text,
            tx.first_seen,
            tx.confirmed_height,
            tx.confirmed_at,
            tx.confirmed_hash,
            tx.classifier_version as i64,
            tx.coin_age_blocks as i64,
            tx.nonstandard_reason,
            tx.detail_meta,
        ],
    )?;
    Ok(())
}

/// Canonical upsert used by confirmed-block reconciliation (`getblock(..., 3)`)
/// and historical backfill. Preserves an earlier mempool `first_seen` timestamp
/// when reconciling a tentative live row, and overwrites all classification
/// fields with the canonical confirmed values.
pub fn upsert_notable_tx(
    conn: &Connection,
    tx: &NotableTxInsert<'_>,
) -> rusqlite::Result<()> {
    let flags = resolved_flags_for_insert(tx);
    let (eff_val, eff_usd) = resolved_effective_for_insert(tx);
    conn.execute(
        "INSERT INTO notable_txs
         (txid, notable_type, flags, fee, vsize, value, max_output_value, value_usd,
          effective_value, effective_value_usd, matched_output_value,
          input_count, output_count, witness_bytes, inscription_bytes,
          inscription_mime, op_return_text, first_seen,
          confirmed_height, confirmed_at, confirmed_hash, classifier_version,
          coin_age_blocks, nonstandard_reason, detail_meta)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
         ON CONFLICT(txid) DO UPDATE SET
           notable_type         = excluded.notable_type,
           flags                = excluded.flags,
           fee                  = excluded.fee,
           vsize                = excluded.vsize,
           value                = excluded.value,
           max_output_value     = excluded.max_output_value,
           value_usd            = excluded.value_usd,
           effective_value      = excluded.effective_value,
           effective_value_usd  = excluded.effective_value_usd,
           matched_output_value = excluded.matched_output_value,
           input_count          = excluded.input_count,
           output_count         = excluded.output_count,
           witness_bytes        = excluded.witness_bytes,
           inscription_bytes    = excluded.inscription_bytes,
           inscription_mime     = excluded.inscription_mime,
           op_return_text       = excluded.op_return_text,
           first_seen           = MIN(notable_txs.first_seen, excluded.first_seen),
           confirmed_height     = COALESCE(excluded.confirmed_height, notable_txs.confirmed_height),
           confirmed_at         = COALESCE(excluded.confirmed_at, notable_txs.confirmed_at),
           confirmed_hash       = COALESCE(excluded.confirmed_hash, notable_txs.confirmed_hash),
           classifier_version   = excluded.classifier_version,
           coin_age_blocks      = excluded.coin_age_blocks,
           nonstandard_reason   = excluded.nonstandard_reason,
           detail_meta          = excluded.detail_meta",
        params![
            tx.txid,
            tx.notable_type,
            flags as i64,
            tx.fee,
            tx.vsize,
            tx.value,
            tx.max_output_value,
            tx.value_usd,
            eff_val,
            eff_usd,
            tx.matched_output_value,
            tx.input_count,
            tx.output_count,
            tx.witness_bytes,
            tx.inscription_bytes,
            tx.inscription_mime,
            tx.op_return_text,
            tx.first_seen,
            tx.confirmed_height,
            tx.confirmed_at,
            tx.confirmed_hash,
            tx.classifier_version as i64,
            tx.coin_age_blocks as i64,
            tx.nonstandard_reason,
            tx.detail_meta,
        ],
    )?;
    Ok(())
}

/// Delete a single unconfirmed (or false-tentative) `notable_txs` row by txid.
pub fn delete_unconfirmed_notable_tx(
    conn: &Connection,
    txid: &str,
) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM notable_txs WHERE txid = ?1 AND confirmed_height IS NULL",
        params![txid],
    )
}

/// Delete unconfirmed `notable_txs` rows older than `first_seen_before` that
/// are no longer present in `live_mempool_txids` (RBF-replaced or fee-evicted
/// ghosts). Confirmed rows are never touched.
pub fn prune_evicted_unconfirmed_notable_txs(
    conn: &Connection,
    live_mempool_txids: &std::collections::HashSet<String>,
    first_seen_before: u64,
    max_delete: usize,
) -> rusqlite::Result<u64> {
    let mut stmt = conn.prepare(
        "SELECT txid FROM notable_txs
         WHERE confirmed_height IS NULL AND first_seen < ?1
         LIMIT ?2",
    )?;
    let candidates: Vec<String> = stmt
        .query_map(
            params![first_seen_before as i64, (max_delete * 4).max(200) as i64],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut deleted = 0u64;
    let tx = immediate_tx(conn)?;
    {
        let mut del = tx.prepare(
            "DELETE FROM notable_txs WHERE txid = ?1 AND confirmed_height IS NULL",
        )?;
        for txid in candidates {
            if !live_mempool_txids.contains(&txid) {
                deleted += del.execute(params![txid])? as u64;
                if deleted as usize >= max_delete {
                    break;
                }
            }
        }
    }
    tx.commit()?;
    Ok(deleted)
}

/// Returns `true` when the legacy partial index for the retired `round_number`
/// category (`flags & 32`) still exists on `notable_txs`.
pub fn has_retired_round_number_index(
    conn: &Connection,
) -> rusqlite::Result<bool> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_notable_flag_round'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}

/// Purge up to `limit` historical `round_number` (`flags & 32`) rows:
/// - Pure `round_number` rows (`(flags & ~32) == 0`) are deleted.
/// - Multi-tag rows that also carry another active category have bit 5 cleared,
///   `matched_output_value` zeroed, and `notable_type` promoted when it was
///   `'round_number'`.
///
/// Returns `(deleted, updated)`. Uses `idx_notable_flag_round` for sub-ms seeks.
pub fn purge_retired_round_number_chunk(
    conn: &Connection,
    limit: usize,
) -> rusqlite::Result<(u64, u64)> {
    const RETIRED_ROUND_BIT: u32 = 1 << 5;
    let mut stmt = conn.prepare(
        "SELECT txid, flags, notable_type
         FROM notable_txs
         WHERE (flags & 32) != 0
         LIMIT ?1",
    )?;
    let batch: Vec<(String, u32, String)> = stmt
        .query_map(params![limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?.max(0) as u32,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if batch.is_empty() {
        return Ok((0, 0));
    }

    let mut deleted = 0u64;
    let mut updated = 0u64;
    let tx = immediate_tx(conn)?;
    {
        let mut del = tx.prepare("DELETE FROM notable_txs WHERE txid = ?1")?;
        let mut upd = tx.prepare(
            "UPDATE notable_txs
             SET flags = ?1, notable_type = ?2, matched_output_value = 0
             WHERE txid = ?3",
        )?;
        for (txid, flags, notable_type) in batch {
            let new_flags = flags & !RETIRED_ROUND_BIT;
            if let Some(primary) =
                super::notable::primary_type_from_flags(new_flags)
            {
                let next_type = if notable_type == "round_number" {
                    primary
                } else {
                    notable_type.as_str()
                };
                updated +=
                    upd.execute(params![new_flags as i64, next_type, txid])?
                        as u64;
            } else {
                deleted += del.execute(params![txid])? as u64;
            }
        }
    }
    tx.commit()?;
    Ok((deleted, updated))
}

/// Drop the legacy `idx_notable_flag_round` partial index after all retired
/// `round_number` rows have been purged.
pub fn drop_retired_round_number_index(
    conn: &Connection,
) -> rusqlite::Result<()> {
    conn.execute_batch("DROP INDEX IF EXISTS idx_notable_flag_round;")
}

/// Number of recent tip blocks for which `notable_txs.confirmed_hash` is kept
/// populated (and therefore indexed in `idx_notable_txs_confirmed_hash`) to
/// support O(1) tip-reorg revocation via `revoke_heartbeat_claims`.
///
/// Older historical rows retain `confirmed_height` and `confirmed_at` (and can
/// always join `blocks.hash` on `height`), shrinking the partial index from
/// ~447 MB (4.5M rows) down to ~1.4 MB (~14k rows).
pub const NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS: u64 = 1_000;

/// Clear `confirmed_hash = NULL` on up to `limit` historical `notable_txs` rows
/// whose `confirmed_height <= tip_height - NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS`.
///
/// Forces SQLite to walk `idx_notable_txs_confirmed_hash` (`WHERE confirmed_hash IS NOT NULL`)
/// so every trimmed row is immediately evicted from the partial index (O(N)
/// total sweep, and ~2ms daily steady-state scans over only the ~14k recent rows).
pub fn prune_old_notable_confirmed_hashes_chunk(
    conn: &Connection,
    tip_height: u64,
    limit: usize,
) -> rusqlite::Result<u64> {
    if tip_height <= NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS || limit == 0 {
        return Ok(0);
    }
    let cutoff = tip_height - NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS;
    let mut stmt = conn.prepare(
        "SELECT txid FROM notable_txs INDEXED BY idx_notable_txs_confirmed_hash
         WHERE confirmed_hash IS NOT NULL
           AND confirmed_height IS NOT NULL
           AND confirmed_height <= ?1
         LIMIT ?2",
    )?;
    let txids: Vec<String> = stmt
        .query_map(params![cutoff as i64, limit as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if txids.is_empty() {
        return Ok(0);
    }
    let mut trimmed = 0u64;
    let tx = immediate_tx(conn)?;
    {
        let mut upd = tx.prepare(
            "UPDATE notable_txs
             SET confirmed_hash = NULL
             WHERE txid = ?1
               AND confirmed_height IS NOT NULL
               AND confirmed_height <= ?2",
        )?;
        for txid in &txids {
            trimmed += upd.execute(params![txid, cutoff as i64])? as u64;
        }
    }
    tx.commit()?;
    Ok(trimmed)
}

/// Compact `idx_notable_txs_confirmed_hash` after a bulk trim so freed B-tree
/// pages return to SQLite's freelist immediately.
pub fn reindex_notable_confirmed_hash(
    conn: &Connection,
) -> rusqlite::Result<()> {
    conn.execute_batch("REINDEX idx_notable_txs_confirmed_hash;")
}

/// Read-only helper: compute the median `blocks.median_fee_rate` over the
/// preceding `window` blocks (`[height.saturating_sub(window), height)`),
/// excluding empty (coinbase-only) blocks.
pub fn query_rolling_median_fee_rate(
    conn: &Connection,
    height: u64,
    window: u64,
) -> rusqlite::Result<f64> {
    if height == 0 || window == 0 {
        return Ok(0.0);
    }
    let start = height.saturating_sub(window);
    let end = height - 1;
    let mut stmt = conn.prepare_cached(
        "SELECT median_fee_rate FROM blocks
         WHERE height BETWEEN ?1 AND ?2 AND tx_count > 1
         ORDER BY median_fee_rate ASC",
    )?;
    let rates: Vec<f64> = stmt
        .query_map(params![start as i64, end as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rates.is_empty() {
        Ok(0.0)
    } else {
        Ok(rates[rates.len() / 2])
    }
}

/// Resumable descending-chunk backfill cursor for Lookout v2 (`notable_backfill_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotableBackfillState {
    pub classifier_version: u32,
    pub tip_at_start: u64,
    /// Exclusive upper bound of the next descending chunk to process.
    /// Reaches `0` when the full `0..=tip_at_start` sweep is complete.
    pub next_chunk_end: u64,
    pub updated_at: u64,
}

pub fn get_notable_backfill_state(
    conn: &Connection,
) -> rusqlite::Result<Option<NotableBackfillState>> {
    match conn.query_row(
        "SELECT classifier_version, tip_at_start, next_chunk_end, updated_at
         FROM notable_backfill_state WHERE id = 1",
        [],
        |r| {
            Ok(NotableBackfillState {
                classifier_version: r.get::<_, i64>(0)? as u32,
                tip_at_start: r.get::<_, i64>(1)? as u64,
                next_chunk_end: r.get::<_, i64>(2)? as u64,
                updated_at: r.get::<_, i64>(3)? as u64,
            })
        },
    ) {
        Ok(s) => Ok(Some(s)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn set_notable_backfill_state(
    conn: &Connection,
    state: NotableBackfillState,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO notable_backfill_state
         (id, classifier_version, tip_at_start, next_chunk_end, updated_at)
         VALUES (1, ?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET
           classifier_version = excluded.classifier_version,
           tip_at_start       = excluded.tip_at_start,
           next_chunk_end     = excluded.next_chunk_end,
           updated_at         = excluded.updated_at",
        params![
            state.classifier_version as i64,
            state.tip_at_start as i64,
            state.next_chunk_end as i64,
            state.updated_at as i64,
        ],
    )?;
    Ok(())
}

/// Static literal SQL predicate matching one of the 9 partial indexes on
/// `notable_txs.flags`. Using a literal bit constant (not a bound parameter)
/// is required for SQLite's query planner to use the corresponding partial
/// index.
fn notable_type_predicate(notable_type: &str) -> Option<&'static str> {
    match notable_type {
        "whale" => Some("(flags & 1) != 0"),
        "fee_outlier" => Some("(flags & 2) != 0"),
        "consolidation" => Some("(flags & 4) != 0"),
        "fan_out" => Some("(flags & 8) != 0"),
        "large_inscription" => Some("(flags & 16) != 0"),
        "op_return_msg" => Some("(flags & 64) != 0"),
        "dormant_coin" => Some("(flags & 1048576) != 0"),
        "non_standard" => Some("(flags & 2097152) != 0"),
        "quantum_safe" => Some("(flags & 4194304) != 0"),
        "tapscript_vm" => Some("(flags & 67108864) != 0"),
        _ => None,
    }
}

/// Filter parameters for notable tx queries.
#[derive(Debug, Clone, Default)]
pub struct NotableFilter {
    pub notable_type: Option<String>,
    pub since: Option<u64>, // first_seen >= since
    pub until: Option<u64>, // first_seen <= until
    pub min_value_usd: Option<f64>,
    pub confirmed_only: bool,
    pub unconfirmed_only: bool,
    /// Lowercase hex TXID prefix (4..=64 chars) or exact 64-char TXID.
    pub txid_prefix: Option<String>,
    /// Exact confirmed block height lookup via `idx_notable_confirmed_height`.
    pub block_height: Option<u64>,
    /// Exact 32-char structural script template hash (`script_template_txs`).
    pub template_hash: Option<String>,
}

/// Normalize a TXID search input (4..=64 ASCII hex chars) into an exact match
/// (`(exact, None)`) or a half-open `[lower, upper)` B-tree range bound for
/// `notable_txs.txid` (`PRIMARY KEY`, `COLLATE BINARY`).
///
/// Every lowercase hex byte (`'0'..'9'`, `'a'..'f'`) has an immediate ASCII
/// successor (`b + 1` -> `':'` after `'9'`, `'g'` after `'f'`), so incrementing
/// the final byte gives a tight exclusive upper bound with no carry edge cases.
fn txid_prefix_bounds(raw: &str) -> Option<(String, Option<String>)> {
    let norm = raw.trim().to_ascii_lowercase();
    if !(4..=64).contains(&norm.len())
        || !norm.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    if norm.len() == 64 {
        return Some((norm, None));
    }
    let mut upper = norm.as_bytes().to_vec();
    if let Some(last) = upper.last_mut() {
        *last = last.saturating_add(1);
    }
    let upper = String::from_utf8(upper).ok()?;
    Some((norm, Some(upper)))
}

/// Query notable txs with optional filters and pagination.
pub fn query_notable_txs(
    conn: &Connection,
    filter: &NotableFilter,
    limit: u64,
    offset: u64,
) -> rusqlite::Result<Vec<NotableTx>> {
    let mut conditions: Vec<String> = Vec::new();
    let mut idx = 1usize;

    if let Some(ref t) = filter.notable_type {
        if let Some(flag_pred) = notable_type_predicate(t) {
            conditions.push(flag_pred.to_string());
        } else {
            // Unknown category slug: reject immediately instead of falling back
            // to an unindexed `WHERE notable_type = ?1` full-table scan.
            return Ok(Vec::new());
        }
    } else {
        conditions.push("(flags & ~32) != 0".to_string());
    }
    let effective_since = filter.since.filter(|&s| s > 0);
    if effective_since.is_some() {
        conditions.push(format!("first_seen >= ?{idx}"));
        idx += 1;
    }
    if filter.until.is_some() {
        conditions.push(format!("first_seen <= ?{idx}"));
        idx += 1;
    }
    if filter.min_value_usd.is_some() {
        conditions.push(format!("effective_value_usd >= ?{idx}"));
        idx += 1;
    }
    if filter.confirmed_only {
        conditions.push("confirmed_height IS NOT NULL".to_string());
    }
    if filter.unconfirmed_only {
        conditions.push("confirmed_height IS NULL".to_string());
    }
    let txid_bounds =
        filter.txid_prefix.as_deref().and_then(txid_prefix_bounds);
    if let Some((_, ref upper)) = txid_bounds {
        if upper.is_some() {
            let lo = idx;
            let hi = idx + 1;
            conditions.push(format!("txid >= ?{lo} AND txid < ?{hi}"));
            idx += 2;
        } else {
            conditions.push(format!("txid = ?{idx}"));
            idx += 1;
        }
    }
    if filter.block_height.is_some() {
        conditions.push(format!("confirmed_height = ?{idx}"));
        idx += 1;
    }
    let resolved_template = filter.template_hash.as_deref().and_then(|raw| {
        resolve_script_template_prefix(conn, raw).ok().flatten()
    });
    if filter.template_hash.is_some() && resolved_template.is_none() {
        return Ok(Vec::new());
    }
    if resolved_template.is_some() {
        conditions.push(format!(
            "txid IN (SELECT txid FROM script_template_txs WHERE template_hash = ?{idx})"
        ));
        idx += 1;
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };

    let limit_idx = idx;
    let offset_idx = idx + 1;
    let sql = format!(
        "SELECT {NOTABLE_SELECT_COLS}
         FROM notable_txs {where_clause}
         ORDER BY first_seen DESC
         LIMIT ?{limit_idx} OFFSET ?{offset_idx}"
    );

    let mut stmt = conn.prepare(&sql)?;
    let mut param_idx = 1usize;
    if let Some(s) = effective_since {
        stmt.raw_bind_parameter(param_idx, s as i64)?;
        param_idx += 1;
    }
    if let Some(u) = filter.until {
        stmt.raw_bind_parameter(param_idx, u as i64)?;
        param_idx += 1;
    }
    if let Some(m) = filter.min_value_usd {
        stmt.raw_bind_parameter(param_idx, m)?;
        param_idx += 1;
    }
    if let Some((ref lower, ref upper)) = txid_bounds {
        stmt.raw_bind_parameter(param_idx, lower.as_str())?;
        param_idx += 1;
        if let Some(ref hi) = upper {
            stmt.raw_bind_parameter(param_idx, hi.as_str())?;
            param_idx += 1;
        }
    }
    if let Some(h) = filter.block_height {
        stmt.raw_bind_parameter(param_idx, h as i64)?;
        param_idx += 1;
    }
    if let Some(ref tpl) = resolved_template {
        stmt.raw_bind_parameter(param_idx, tpl.as_str())?;
        param_idx += 1;
    }
    stmt.raw_bind_parameter(param_idx, limit as i64)?;
    stmt.raw_bind_parameter(param_idx + 1, offset as i64)?;

    let mut rows = stmt.raw_query();
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(notable_from_row(row)?);
    }
    Ok(result)
}

/// Count notable txs matching a filter (for pagination).
pub fn count_notable_txs(
    conn: &Connection,
    filter: &NotableFilter,
) -> rusqlite::Result<u64> {
    if filter.confirmed_only && filter.unconfirmed_only {
        return Ok(0);
    }
    let effective_since = filter.since.filter(|&s| s > 0);
    // Avoid SQLite's `idx_notable_confirmed_height (confirmed_height>?)` trap
    // on ALL-time confirmed category counts (which scans 4.56M table rows and
    // takes ~6.5s for Consolidations): compute `all_in_category - unconfirmed_in_category`,
    // which scans only the category's partial index minus a <0.2ms NULL seek.
    if filter.confirmed_only
        && !filter.unconfirmed_only
        && filter.notable_type.is_some()
        && effective_since.is_none()
        && filter.until.is_none()
        && filter.min_value_usd.is_none()
        && filter.txid_prefix.is_none()
        && filter.block_height.is_none()
        && filter.template_hash.is_none()
    {
        let Some(flag_pred) = filter
            .notable_type
            .as_deref()
            .and_then(notable_type_predicate)
        else {
            return Ok(0);
        };
        let all_sql =
            format!("SELECT COUNT(*) FROM notable_txs WHERE {flag_pred}");
        let unconf_sql = format!(
            "SELECT COUNT(*) FROM notable_txs WHERE {flag_pred} AND confirmed_height IS NULL"
        );
        let all_count: i64 = conn.query_row(&all_sql, [], |r| r.get(0))?;
        let unconf_count: i64 =
            conn.query_row(&unconf_sql, [], |r| r.get(0))?;
        return Ok((all_count.max(0) as u64)
            .saturating_sub(unconf_count.max(0) as u64));
    }

    let mut conditions: Vec<String> = Vec::new();
    let mut idx = 1usize;

    if let Some(ref t) = filter.notable_type {
        if let Some(flag_pred) = notable_type_predicate(t) {
            conditions.push(flag_pred.to_string());
        } else {
            return Ok(0);
        }
    }
    if effective_since.is_some() {
        conditions.push(format!("first_seen >= ?{idx}"));
        idx += 1;
    }
    if filter.until.is_some() {
        conditions.push(format!("first_seen <= ?{idx}"));
        idx += 1;
    }
    if filter.min_value_usd.is_some() {
        conditions.push(format!("effective_value_usd >= ?{idx}"));
        idx += 1;
    }
    if filter.confirmed_only {
        conditions.push("confirmed_height IS NOT NULL".to_string());
    }
    if filter.unconfirmed_only {
        conditions.push("confirmed_height IS NULL".to_string());
    }
    let txid_bounds =
        filter.txid_prefix.as_deref().and_then(txid_prefix_bounds);
    if let Some((_, ref upper)) = txid_bounds {
        if upper.is_some() {
            let lo = idx;
            let hi = idx + 1;
            conditions.push(format!("txid >= ?{lo} AND txid < ?{hi}"));
            idx += 2;
        } else {
            conditions.push(format!("txid = ?{idx}"));
            idx += 1;
        }
    }
    if filter.block_height.is_some() {
        conditions.push(format!("confirmed_height = ?{idx}"));
        idx += 1;
    }
    let resolved_template = filter.template_hash.as_deref().and_then(|raw| {
        resolve_script_template_prefix(conn, raw).ok().flatten()
    });
    if filter.template_hash.is_some() && resolved_template.is_none() {
        return Ok(0);
    }
    if resolved_template.is_some() {
        conditions.push(format!(
            "txid IN (SELECT txid FROM script_template_txs WHERE template_hash = ?{idx})"
        ));
        #[allow(unused_assignments)]
        {
            idx += 1;
        }
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };

    let sql = format!("SELECT COUNT(*) FROM notable_txs {where_clause}");
    let mut stmt = conn.prepare(&sql)?;
    let mut param_idx = 1usize;
    if let Some(s) = effective_since {
        stmt.raw_bind_parameter(param_idx, s as i64)?;
        param_idx += 1;
    }
    if let Some(u) = filter.until {
        stmt.raw_bind_parameter(param_idx, u as i64)?;
        param_idx += 1;
    }
    if let Some(m) = filter.min_value_usd {
        stmt.raw_bind_parameter(param_idx, m)?;
        param_idx += 1;
    }
    if let Some((ref lower, ref upper)) = txid_bounds {
        stmt.raw_bind_parameter(param_idx, lower.as_str())?;
        param_idx += 1;
        if let Some(ref hi) = upper {
            stmt.raw_bind_parameter(param_idx, hi.as_str())?;
            param_idx += 1;
        }
    }
    if let Some(h) = filter.block_height {
        stmt.raw_bind_parameter(param_idx, h as i64)?;
        param_idx += 1;
    }
    if let Some(ref tpl) = resolved_template {
        stmt.raw_bind_parameter(param_idx, tpl.as_str())?;
    }

    let mut rows = stmt.raw_query();
    if let Some(row) = rows.next()? {
        Ok(row.get::<_, i64>(0)? as u64)
    } else {
        Ok(0)
    }
}

/// Aggregate statistics for notable txs in a time window.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct NotableStats {
    pub total_count: u64,
    pub total_value_usd: f64,
    pub by_type: Vec<(String, u64, f64)>, // (type, count, total_effective_usd)
    pub top_value_usd: f64,
    pub top_txid: Option<String>,
}

/// Mirrors the existing `From<BlockRow> for BlockSummary`. Written as a `From`
/// rather than field-by-field at the call site so adding a column to
/// `NotableTx` fails to compile here instead of silently dropping the field
/// from the API response.
impl From<NotableTx> for super::types::NotableTxInfo {
    fn from(r: NotableTx) -> Self {
        Self {
            txid: r.txid,
            notable_type: r.notable_type,
            flags: r.flags,
            fee: r.fee,
            vsize: r.vsize,
            value: r.value,
            max_output_value: r.max_output_value,
            value_usd: r.value_usd,
            effective_value: r.effective_value,
            effective_value_usd: r.effective_value_usd,
            matched_output_value: r.matched_output_value,
            input_count: r.input_count,
            output_count: r.output_count,
            witness_bytes: r.witness_bytes,
            inscription_bytes: r.inscription_bytes,
            inscription_mime: r.inscription_mime,
            op_return_text: r.op_return_text,
            first_seen: r.first_seen,
            confirmed_height: r.confirmed_height,
            confirmed_at: r.confirmed_at,
            coin_age_blocks: r.coin_age_blocks,
            nonstandard_reason: r.nonstandard_reason,
            detail_meta: r.detail_meta,
            template_hash: None,
            template_seen_count: None,
            template_is_origin: false,
        }
    }
}

/// Top notable txs in a time window, optionally filtered by category and
/// confirmation status.
///
/// Each category ranks by the metric that defines it:
/// - `None` / `"whale"`: `effective_value_usd DESC`
/// - `"consolidation"`: `input_count DESC`
/// - `"fan_out"`: `output_count DESC`
/// - `"large_inscription"`: `inscription_bytes DESC`
/// - `"fee_outlier"`: `fee DESC`
/// - `"op_return_msg"`: returns empty (messages have no numeric leaderboard)
///
/// For `since == 0` (All time), only global (`None`), `"whale"`, and
/// `unconfirmed_only` queries run; other categories would require full scans
/// across millions of historical rows without dedicated per-metric indexes.
pub fn query_notable_top(
    conn: &Connection,
    since: u64,
    limit: u64,
    notable_type: Option<&str>,
    confirmed_only: bool,
    unconfirmed_only: bool,
) -> rusqlite::Result<Vec<NotableTx>> {
    if confirmed_only && unconfirmed_only {
        return Ok(Vec::new());
    }

    let (type_pred, order_by, allows_all_time) = match notable_type {
        None | Some("") | Some("all") => {
            (Some("(flags & ~32) != 0"), "effective_value_usd DESC", true)
        }
        Some("whale") => (
            notable_type_predicate("whale"),
            "effective_value_usd DESC",
            true,
        ),
        Some("consolidation") => (
            notable_type_predicate("consolidation"),
            "input_count DESC, effective_value_usd DESC",
            false,
        ),
        Some("fan_out") => (
            notable_type_predicate("fan_out"),
            "output_count DESC, effective_value_usd DESC",
            false,
        ),
        Some("large_inscription") => (
            notable_type_predicate("large_inscription"),
            "inscription_bytes DESC, effective_value_usd DESC",
            false,
        ),
        Some("fee_outlier") => (
            notable_type_predicate("fee_outlier"),
            "fee DESC, effective_value_usd DESC",
            false,
        ),
        Some("dormant_coin") => (
            notable_type_predicate("dormant_coin"),
            "coin_age_blocks DESC, first_seen DESC",
            true,
        ),
        Some("non_standard") => (
            notable_type_predicate("non_standard"),
            "effective_value_usd DESC, first_seen DESC",
            false,
        ),
        Some("quantum_safe") => (
            notable_type_predicate("quantum_safe"),
            "effective_value_usd DESC, first_seen DESC",
            true,
        ),
        Some("tapscript_vm") => (
            notable_type_predicate("tapscript_vm"),
            "effective_value_usd DESC, first_seen DESC",
            true,
        ),
        // op_return_msg and unknown categories do not have a numeric leaderboard.
        _ => return Ok(Vec::new()),
    };

    if since == 0 && !allows_all_time && !unconfirmed_only {
        return Ok(Vec::new());
    }

    let mut conditions: Vec<String> = Vec::new();
    let mut param_idx = 1usize;
    if let Some(pred) = type_pred {
        conditions.push(pred.to_string());
    }
    if since > 0 {
        conditions.push(format!("first_seen >= ?{param_idx}"));
        param_idx += 1;
    }
    if confirmed_only {
        conditions.push("confirmed_height IS NOT NULL".to_string());
    } else if unconfirmed_only {
        conditions.push("confirmed_height IS NULL".to_string());
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    let limit_idx = param_idx;
    // For bounded windows (`since > 0`), prefix indexed sort columns with unary
    // `+` so SQLite ALWAYS seeks `idx_notable_first_seen (first_seen >= ?1)`
    // instead of scanning millions of historical rows down `idx_notable_eff_value_usd`
    // or `idx_notable_dormant_age` looking for recent matches.
    // Also force `+effective_value_usd DESC` on rare partial-indexed categories
    // (`quantum_safe`, `tapscript_vm`) even when `since == 0`, so SQLite scans
    // the tiny partial index instead of 4.5M rows on `idx_notable_eff_value_usd`.
    let force_partial_index =
        matches!(notable_type, Some("quantum_safe" | "tapscript_vm"));
    let effective_order = if since > 0 || force_partial_index {
        match order_by {
            "effective_value_usd DESC" => "+effective_value_usd DESC",
            "effective_value_usd DESC, first_seen DESC" => {
                "+effective_value_usd DESC, first_seen DESC"
            }
            "coin_age_blocks DESC, first_seen DESC" => {
                "+coin_age_blocks DESC, first_seen DESC"
            }
            other => other,
        }
    } else {
        order_by
    };
    let sql = format!(
        "SELECT {NOTABLE_SELECT_COLS}
         FROM notable_txs {where_clause}
         ORDER BY {effective_order}
         LIMIT ?{limit_idx}"
    );
    let mut stmt = conn.prepare(&sql)?;
    if since > 0 {
        let rows = stmt
            .query_map(params![since as i64, limit as i64], notable_from_row)?;
        rows.collect()
    } else {
        let rows = stmt.query_map(params![limit as i64], notable_from_row)?;
        rows.collect()
    }
}

/// Get aggregate stats for notable txs in a time window.
/// Counts multi-tag transactions in every category bit they carry.
///
/// Combines total count, total USD, and all 7 bitmask category sums into a
/// **single** scan, and omits `WHERE first_seen >= 0` when `since == 0` so
/// SQLite uses a sequential table scan instead of ~5M random index lookups.
pub fn query_notable_stats(
    conn: &Connection,
    since: u64,
) -> rusqlite::Result<NotableStats> {
    let agg_sql = if since == 0 {
        "SELECT
           COALESCE(SUM(CASE WHEN (flags & ~32) != 0 THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN (flags & ~32) != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 1)       != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 1)       != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 2)       != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 2)       != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 4)       != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 4)       != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 8)       != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 8)       != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 16)      != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 16)      != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 64)      != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 64)      != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 1048576) != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 1048576) != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 2097152) != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 2097152) != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 4194304) != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 4194304) != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 67108864) != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 67108864) != 0 THEN effective_value_usd ELSE 0 END), 0)
         FROM notable_txs"
    } else {
        "SELECT
           COALESCE(SUM(CASE WHEN (flags & ~32) != 0 THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN (flags & ~32) != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 1)       != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 1)       != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 2)       != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 2)       != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 4)       != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 4)       != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 8)       != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 8)       != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 16)      != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 16)      != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 64)      != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 64)      != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 1048576) != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 1048576) != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 2097152) != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 2097152) != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 4194304) != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 4194304) != 0 THEN effective_value_usd ELSE 0 END), 0),
           SUM(CASE WHEN (flags & 67108864) != 0 THEN 1 ELSE 0 END),
           COALESCE(SUM(CASE WHEN (flags & 67108864) != 0 THEN effective_value_usd ELSE 0 END), 0)
         FROM notable_txs WHERE first_seen >= ?1"
    };

    let map_agg = |r: &rusqlite::Row| {
        let total_count = r.get::<_, i64>(0)? as u64;
        let total_value_usd = r.get::<_, f64>(1)?;
        let slugs = [
            "whale",
            "fee_outlier",
            "consolidation",
            "fan_out",
            "large_inscription",
            "op_return_msg",
            "dormant_coin",
            "non_standard",
            "quantum_safe",
            "tapscript_vm",
        ];
        let mut by_type = Vec::new();
        for (i, slug) in slugs.iter().enumerate() {
            let cnt = r.get::<_, Option<i64>>(2 + i * 2)?.unwrap_or(0) as u64;
            let usd = r.get::<_, Option<f64>>(3 + i * 2)?.unwrap_or(0.0);
            if cnt > 0 {
                by_type.push(((*slug).to_string(), cnt, usd));
            }
        }
        Ok((total_count, total_value_usd, by_type))
    };

    let (total_count, total_value_usd, mut by_type) = if since == 0 {
        conn.query_row(agg_sql, [], map_agg)?
    } else {
        conn.query_row(agg_sql, params![since as i64], map_agg)?
    };
    by_type.sort_by_key(|b| std::cmp::Reverse(b.1));

    // Top single tx by effective USD value (indexed via idx_notable_eff_value_usd).
    let top: Option<(String, f64)> = if since == 0 {
        conn.query_row(
            "SELECT txid, effective_value_usd FROM notable_txs
             ORDER BY effective_value_usd DESC LIMIT 1",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
        )
        .ok()
    } else {
        conn.query_row(
            "SELECT txid, effective_value_usd FROM notable_txs
             WHERE first_seen >= ?1
             ORDER BY +effective_value_usd DESC LIMIT 1",
            params![since as i64],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
        )
        .ok()
    };

    Ok(NotableStats {
        total_count,
        total_value_usd,
        by_type,
        top_value_usd: top.as_ref().map(|(_, v)| *v).unwrap_or(0.0),
        top_txid: top.map(|(t, _)| t),
    })
}

/// Fast PK lookup for a single `notable_txs` row (used by `/api/stats/tx/{txid}`
/// to surface Lookout badges and v3 metadata regardless of where the modal was opened).
pub fn query_notable_tx_by_txid(
    conn: &Connection,
    txid: &str,
) -> rusqlite::Result<Option<NotableTx>> {
    let sql = format!(
        "SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE txid = ?1"
    );
    match conn.query_row(&sql, params![txid], notable_from_row) {
        Ok(row) => Ok(Some(row)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Fast count of detected script-level post-quantum transactions in `notable_txs`
/// using the `idx_notable_flag_quantum_safe` partial index (`flags & 4194304`).
pub fn count_quantum_safe_notables(conn: &Connection) -> rusqlite::Result<u64> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM notable_txs WHERE (flags & 4194304) != 0",
        [],
        |r| r.get(0),
    )?;
    Ok(count.max(0) as u64)
}

// ---------------------------------------------------------------------------
// Structural Script Fingerprinting (`script_templates` + `script_template_txs`)
// ---------------------------------------------------------------------------

/// `schema_migrations.name` sentinel written once the targeted historical
/// backfill over existing `quantum_safe` + `tapscript_vm` rows completes.
/// Live novelty badges and webhooks remain muted until this row exists so
/// deploy #1 never fires false alarms against boilerplate historical templates.
pub const SCRIPT_TEMPLATES_BACKFILL_MIGRATION: &str =
    "script_templates_backfill_v1";

pub fn is_schema_migration_applied(
    conn: &Connection,
    name: &str,
) -> rusqlite::Result<bool> {
    let exists: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE name = ?1)",
        params![name],
        |r| r.get(0),
    )?;
    Ok(exists != 0)
}

pub fn mark_schema_migration_applied(
    conn: &Connection,
    name: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (name, applied_at)
         VALUES (?1, strftime('%s','now'))",
        params![name],
    )?;
    Ok(())
}

/// Result of recording one `(template_hash, txid)` observation into SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateObservationOutcome {
    /// True iff `(template_hash, txid)` was newly inserted into `script_template_txs`.
    pub inserted_new_tx: bool,
    /// True iff this observation transitioned an existing mempool-only row to confirmed
    /// (or inserted a brand-new already-confirmed row).
    pub newly_confirmed: bool,
    /// Updated exact `seen_count` for `template_hash`.
    pub seen_count: u64,
    /// Updated exact `confirmed_count` for `template_hash`.
    pub confirmed_count: u64,
    /// True iff this was the very first transaction ever recorded for `template_hash`.
    pub is_first_sighting: bool,
}

fn script_template_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<super::types::ScriptTemplateInfo> {
    Ok(super::types::ScriptTemplateInfo {
        template_hash: row.get(0)?,
        context: row.get(1)?,
        family: row.get(2)?,
        script_bytes: row.get::<_, i64>(3)?.max(0) as u64,
        max_script_bytes: row.get::<_, i64>(4)?.max(0) as u64,
        op_count: row.get::<_, i64>(5)?.max(0) as u32,
        hash_ops: row.get::<_, i64>(6)?.max(0) as u32,
        checksig_ops: row.get::<_, i64>(7)?.max(0) as u32,
        commitments: row.get::<_, i64>(8)?.max(0) as u32,
        skeleton_summary: row.get(9)?,
        first_seen_txid: row.get(10)?,
        first_seen_height: row
            .get::<_, Option<i64>>(11)?
            .map(|h| h.max(0) as u64),
        first_seen_at: row.get::<_, i64>(12)?.max(0) as u64,
        last_seen_txid: row.get(13)?,
        last_seen_height: row
            .get::<_, Option<i64>>(14)?
            .map(|h| h.max(0) as u64),
        last_seen_at: row.get::<_, i64>(15)?.max(0) as u64,
        seen_count: row.get::<_, i64>(16)?.max(0) as u64,
        confirmed_count: row.get::<_, i64>(17)?.max(0) as u64,
    })
}

const SCRIPT_TEMPLATE_SELECT_COLS: &str = "template_hash, context, family, \
    script_bytes, max_script_bytes, op_count, hash_ops, checksig_ops, \
    commitments, skeleton_summary, first_seen_txid, first_seen_height, \
    first_seen_at, last_seen_txid, last_seen_height, last_seen_at, \
    seen_count, confirmed_count";

/// True if `(new_height, new_at)` is strictly earlier than `(cur_height, cur_at)`.
/// Confirmed sightings always supersede mempool-only sightings for `first_seen_height`,
/// and lower block heights always win so out-of-order/descending backfill converges
/// to the true chronological first appearance.
fn is_earlier_sighting(
    new_height: Option<u64>,
    new_at: u64,
    cur_height: Option<u64>,
    cur_at: u64,
) -> bool {
    match (new_height, cur_height) {
        (Some(nh), Some(ch)) => nh < ch || (nh == ch && new_at < cur_at),
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => new_at < cur_at,
    }
}

/// True if `(new_height, new_at)` is strictly later than `(cur_height, cur_at)`.
fn is_later_sighting(
    new_height: Option<u64>,
    new_at: u64,
    cur_height: Option<u64>,
    cur_at: u64,
) -> bool {
    match (new_height, cur_height) {
        (Some(nh), Some(ch)) => nh > ch || (nh == ch && new_at > cur_at),
        (Some(_), None) => new_at >= cur_at,
        (None, Some(_)) => new_at > cur_at,
        (None, None) => new_at > cur_at,
    }
}

/// Idempotently record one `(template_hash, txid)` observation in SQLite.
///
/// Guarantees:
/// - Re-recording the same mempool tx is a strict no-op.
/// - Transitioning a previously mempool-seen tx to confirmed increments
///   `confirmed_count` by 1 without double-incrementing `seen_count`.
/// - Re-reconciling an already confirmed block is a strict no-op.
/// - Out-of-order/descending backfill converges `first_seen_*` to the true
///   earliest confirmed block height and `last_seen_*` to the newest sighting.
pub fn record_script_template_observation(
    conn: &Connection,
    fp: &super::script_parse::ScriptFingerprint,
    txid: &str,
    confirmed_height: Option<u64>,
    seen_at: u64,
) -> rusqlite::Result<TemplateObservationOutcome> {
    let ch_i64 = confirmed_height.map(|h| h as i64);
    let sb_i64 = fp.pq_match.script_bytes as i64;
    let seen_at_i64 = seen_at as i64;

    let inserted = conn.execute(
        "INSERT OR IGNORE INTO script_template_txs
             (template_hash, txid, confirmed_height, seen_at, script_bytes)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![fp.template_hash, txid, ch_i64, seen_at_i64, sb_i64],
    )?;

    let newly_confirmed = if inserted > 0 {
        confirmed_height.is_some()
    } else if let Some(h) = ch_i64 {
        let updated = conn.execute(
            "UPDATE script_template_txs
             SET confirmed_height = ?3, seen_at = ?4
             WHERE template_hash = ?1 AND txid = ?2 AND confirmed_height IS NULL",
            params![fp.template_hash, txid, h, seen_at_i64],
        )?;
        updated > 0
    } else {
        false
    };

    let existing = query_script_template_by_hash(conn, &fp.template_hash)?;

    if inserted == 0 && !newly_confirmed {
        if let Some(cur) = existing {
            return Ok(TemplateObservationOutcome {
                inserted_new_tx: false,
                newly_confirmed: false,
                seen_count: cur.seen_count,
                confirmed_count: cur.confirmed_count,
                is_first_sighting: false,
            });
        }
    }

    match existing {
        None => {
            let conf_cnt = if confirmed_height.is_some() {
                1i64
            } else {
                0i64
            };
            conn.execute(
                "INSERT INTO script_templates (
                     template_hash, fingerprint_version, context, family,
                     script_bytes, max_script_bytes, op_count, hash_ops,
                     checksig_ops, commitments, skeleton_summary,
                     first_seen_txid, first_seen_height, first_seen_at,
                     last_seen_txid, last_seen_height, last_seen_at,
                     seen_count, confirmed_count
                 ) VALUES (
                     ?1, ?2, ?3, ?4,
                     ?5, ?5, ?6, ?7,
                     ?8, ?9, ?10,
                     ?11, ?12, ?13,
                     ?11, ?12, ?13,
                     1, ?14
                 )",
                params![
                    fp.template_hash,
                    super::script_parse::SCRIPT_FINGERPRINT_VERSION as i64,
                    fp.context.slug(),
                    fp.pq_match.family.slug(),
                    sb_i64,
                    fp.pq_match.opcodes as i64,
                    fp.pq_match.hash_ops as i64,
                    fp.pq_match.checksig_ops as i64,
                    fp.pq_match.commitments as i64,
                    fp.skeleton_summary,
                    txid,
                    ch_i64,
                    seen_at_i64,
                    conf_cnt,
                ],
            )?;
            Ok(TemplateObservationOutcome {
                inserted_new_tx: true,
                newly_confirmed: confirmed_height.is_some(),
                seen_count: 1,
                confirmed_count: conf_cnt as u64,
                is_first_sighting: true,
            })
        }
        Some(mut cur) => {
            if inserted > 0 {
                cur.seen_count = cur.seen_count.saturating_add(1);
            }
            if newly_confirmed {
                cur.confirmed_count = cur.confirmed_count.saturating_add(1);
            }
            let sb = fp.pq_match.script_bytes as u64;
            if sb < cur.script_bytes {
                cur.script_bytes = sb;
            }
            if sb > cur.max_script_bytes {
                cur.max_script_bytes = sb;
            }
            if is_earlier_sighting(
                confirmed_height,
                seen_at,
                cur.first_seen_height,
                cur.first_seen_at,
            ) {
                cur.first_seen_txid = txid.to_string();
                cur.first_seen_height = confirmed_height;
                cur.first_seen_at = seen_at;
            }
            if is_later_sighting(
                confirmed_height,
                seen_at,
                cur.last_seen_height,
                cur.last_seen_at,
            ) || (cur.last_seen_txid == txid
                && cur.last_seen_height.is_none()
                && confirmed_height.is_some())
            {
                cur.last_seen_txid = txid.to_string();
                cur.last_seen_height = confirmed_height;
                cur.last_seen_at = seen_at;
            }
            conn.execute(
                "UPDATE script_templates
                 SET script_bytes = ?2,
                     max_script_bytes = ?3,
                     first_seen_txid = ?4,
                     first_seen_height = ?5,
                     first_seen_at = ?6,
                     last_seen_txid = ?7,
                     last_seen_height = ?8,
                     last_seen_at = ?9,
                     seen_count = ?10,
                     confirmed_count = ?11
                 WHERE template_hash = ?1",
                params![
                    fp.template_hash,
                    cur.script_bytes as i64,
                    cur.max_script_bytes as i64,
                    cur.first_seen_txid,
                    cur.first_seen_height.map(|h| h as i64),
                    cur.first_seen_at as i64,
                    cur.last_seen_txid,
                    cur.last_seen_height.map(|h| h as i64),
                    cur.last_seen_at as i64,
                    cur.seen_count as i64,
                    cur.confirmed_count as i64,
                ],
            )?;
            Ok(TemplateObservationOutcome {
                inserted_new_tx: inserted > 0,
                newly_confirmed,
                seen_count: cur.seen_count,
                confirmed_count: cur.confirmed_count,
                is_first_sighting: false,
            })
        }
    }
}

/// Stamp `$.template_hash` into `notable_txs.detail_meta` without rewriting the row.
pub fn stamp_notable_template_hash(
    conn: &Connection,
    txid: &str,
    template_hash: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE notable_txs
         SET detail_meta = json_set(
             CASE
                 WHEN detail_meta IS NOT NULL AND json_valid(detail_meta) THEN detail_meta
                 ELSE '{}'
             END,
             '$.template_hash',
             ?2
         )
         WHERE txid = ?1",
        params![txid, template_hash],
    )?;
    Ok(())
}

/// Fetch one structural script template by exact 32-char lowercase hex hash.
pub fn query_script_template_by_hash(
    conn: &Connection,
    template_hash: &str,
) -> rusqlite::Result<Option<super::types::ScriptTemplateInfo>> {
    let sql = format!(
        "SELECT {SCRIPT_TEMPLATE_SELECT_COLS}
         FROM script_templates
         WHERE template_hash = ?1"
    );
    match conn.query_row(&sql, params![template_hash], script_template_from_row)
    {
        Ok(row) => Ok(Some(row)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Resolve an exact 32-char template hash or an 8..=31-char lowercase hex
/// prefix to a canonical 32-char `template_hash` in `script_templates`.
pub fn resolve_script_template_prefix(
    conn: &Connection,
    raw: &str,
) -> rusqlite::Result<Option<String>> {
    let norm = raw.trim().trim_start_matches('#').to_ascii_lowercase();
    if !(8..=32).contains(&norm.len())
        || !norm.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Ok(None);
    }
    if norm.len() == 32 {
        return Ok(Some(norm));
    }
    let mut upper = norm.as_bytes().to_vec();
    if let Some(last) = upper.last_mut() {
        *last = last.saturating_add(1);
    }
    let Ok(upper_str) = String::from_utf8(upper) else {
        return Ok(None);
    };
    match conn.query_row(
        "SELECT template_hash FROM script_templates
         WHERE template_hash >= ?1 AND template_hash < ?2
         ORDER BY seen_count DESC
         LIMIT 1",
        params![norm, upper_str],
        |r| r.get::<_, String>(0),
    ) {
        Ok(h) => Ok(Some(h)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Load all structural script templates into memory at startup.
pub fn load_all_script_templates(
    conn: &Connection,
) -> rusqlite::Result<Vec<super::types::ScriptTemplateInfo>> {
    let sql = format!(
        "SELECT {SCRIPT_TEMPLATE_SELECT_COLS}
         FROM script_templates
         ORDER BY first_seen_at DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], script_template_from_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Query distinct structural script templates for The Lookout Unique Templates view.
/// Returns `(page_items, total_distinct_templates, total_sightings)`.
pub fn query_script_templates(
    conn: &Connection,
    notable_type: Option<&str>,
    sort: &str,
    limit: u64,
    offset: u64,
) -> rusqlite::Result<(Vec<super::types::ScriptTemplateInfo>, u64, u64)> {
    let where_clause = match notable_type {
        Some("quantum_safe") => "WHERE family != 'tapscript_hash_ladder'",
        Some("tapscript_vm") => "WHERE family = 'tapscript_hash_ladder'",
        _ => "",
    };
    let order_clause = match sort {
        "rarest" => "ORDER BY seen_count ASC, first_seen_at DESC",
        "most_seen" => "ORDER BY seen_count DESC, first_seen_at DESC",
        "recent" => "ORDER BY last_seen_at DESC, template_hash ASC",
        _ => "ORDER BY first_seen_at DESC, template_hash ASC",
    };

    let (total, total_sightings): (i64, i64) = conn.query_row(
        &format!(
            "SELECT COUNT(*), COALESCE(SUM(seen_count), 0)
             FROM script_templates {where_clause}"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    let sql = format!(
        "SELECT {SCRIPT_TEMPLATE_SELECT_COLS}
         FROM script_templates {where_clause}
         {order_clause}
         LIMIT ?1 OFFSET ?2"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        params![limit as i64, offset as i64],
        script_template_from_row,
    )?;
    let mut items = Vec::new();
    for r in rows {
        items.push(r?);
    }
    Ok((items, total.max(0) as u64, total_sightings.max(0) as u64))
}

/// Fetch `(txid, confirmed_height, effective_timestamp)` for all `quantum_safe`
/// and `tapscript_vm` rows in `notable_txs` not yet recorded in `script_template_txs`.
///
/// Runs two separate partial-index queries (`idx_notable_flag_quantum_safe` and
/// `idx_notable_flag_tapscript_vm`) and deduplicates + sorts in Rust so SQLite
/// never falls back to a full-table scan via `UNION` merge sorting.
pub fn query_pq_notable_txs_for_template_backfill(
    conn: &Connection,
) -> rusqlite::Result<Vec<(String, Option<u64>, u64)>> {
    let mut seen_txids = std::collections::HashSet::new();
    let mut out: Vec<(String, Option<u64>, u64, u64)> = Vec::new();

    for sql in [
        "SELECT n.txid, n.confirmed_height, COALESCE(n.confirmed_at, n.first_seen) AS eff_ts, n.first_seen
         FROM notable_txs n
         WHERE (n.flags & 4194304) != 0
           AND NOT EXISTS (
               SELECT 1 FROM script_template_txs st WHERE st.txid = n.txid
           )",
        "SELECT n.txid, n.confirmed_height, COALESCE(n.confirmed_at, n.first_seen) AS eff_ts, n.first_seen
         FROM notable_txs n
         WHERE (n.flags & 67108864) != 0
           AND NOT EXISTS (
               SELECT 1 FROM script_template_txs st WHERE st.txid = n.txid
           )",
    ] {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?.map(|h| h.max(0) as u64),
                r.get::<_, i64>(2)?.max(0) as u64,
                r.get::<_, i64>(3)?.max(0) as u64,
            ))
        })?;
        for r in rows {
            let row = r?;
            if seen_txids.insert(row.0.clone()) {
                out.push(row);
            }
        }
    }

    out.sort_by_key(|(_, h, _, first_seen)| {
        (h.unwrap_or(u64::MAX), *first_seen)
    });
    Ok(out
        .into_iter()
        .map(|(txid, h, eff_ts, _)| (txid, h, eff_ts))
        .collect())
}

/// Maximum unconfirmed-only (`confirmed_count == 0`) script templates retained
/// in SQLite. Confirmed templates are never evicted.
pub const MAX_UNCONFIRMED_SCRIPT_TEMPLATES_DB: usize = 4_000;

/// Remove unconfirmed (mempool-only) `script_template_txs` rows older than
/// `cutoff_ts`, enforce the unconfirmed-only template ceiling, recompute
/// `seen_count`, `confirmed_count`, and `first_seen_*` / `last_seen_*` pointers
/// for affected templates, and delete orphaned templates — all inside a single
/// `BEGIN IMMEDIATE` transaction so concurrent writers cannot interleave.
pub fn prune_stale_unconfirmed_script_templates(
    conn: &mut Connection,
    cutoff_ts: u64,
) -> rusqlite::Result<usize> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

    let mut affected: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT template_hash FROM script_template_txs
             WHERE confirmed_height IS NULL AND seen_at < ?1",
        )?;
        let rows = stmt
            .query_map(params![cutoff_ts as i64], |r| r.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>()?
    };

    let mut removed = if affected.is_empty() {
        0usize
    } else {
        tx.execute(
            "DELETE FROM script_template_txs
             WHERE confirmed_height IS NULL AND seen_at < ?1",
            params![cutoff_ts as i64],
        )?
    };

    // Enforce hard ceiling on unconfirmed-only templates so adversarial mempool
    // churn cannot grow `script_templates` or RAM unboundedly on the 4 GB host.
    let overflow_hashes: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT template_hash FROM script_templates
             WHERE confirmed_count = 0
             ORDER BY last_seen_at DESC
             LIMIT -1 OFFSET ?1",
        )?;
        let rows = stmt.query_map(
            params![MAX_UNCONFIRMED_SCRIPT_TEMPLATES_DB as i64],
            |r| r.get::<_, String>(0),
        )?;
        rows.collect::<Result<_, _>>()?
    };
    for h in overflow_hashes {
        removed += tx.execute(
            "DELETE FROM script_template_txs
             WHERE template_hash = ?1 AND confirmed_height IS NULL",
            params![h],
        )?;
        affected.push(h);
    }

    affected.sort();
    affected.dedup();

    for tpl in affected {
        let (seen, conf): (i64, i64) = tx.query_row(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN confirmed_height IS NOT NULL THEN 1 ELSE 0 END), 0)
             FROM script_template_txs WHERE template_hash = ?1",
            params![tpl],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if seen <= 0 && conf <= 0 {
            tx.execute(
                "DELETE FROM script_templates WHERE template_hash = ?1",
                params![tpl],
            )?;
        } else {
            // Recompute first_seen_* and last_seen_* from surviving sightings so
            // pruning an expired mempool tx never leaves a dangling txid pointer.
            let (first_txid, first_h, first_at): (String, Option<i64>, i64) = tx
                .query_row(
                    "SELECT txid, confirmed_height, seen_at
                     FROM script_template_txs
                     WHERE template_hash = ?1
                     ORDER BY COALESCE(confirmed_height, 999999999) ASC, seen_at ASC
                     LIMIT 1",
                    params![tpl],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
            // Recompute last_seen_* using the exact `is_later_sighting` rule:
            // latest confirmed by height first (immune to non-monotonic block
            // timestamps), compared against latest surviving unconfirmed by seen_at.
            let latest_conf: Option<(String, Option<i64>, i64)> = tx
                .query_row(
                    "SELECT txid, confirmed_height, seen_at
                     FROM script_template_txs
                     WHERE template_hash = ?1 AND confirmed_height IS NOT NULL
                     ORDER BY confirmed_height DESC, seen_at DESC
                     LIMIT 1",
                    params![tpl],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let latest_unconf: Option<(String, Option<i64>, i64)> = tx
                .query_row(
                    "SELECT txid, confirmed_height, seen_at
                     FROM script_template_txs
                     WHERE template_hash = ?1 AND confirmed_height IS NULL
                     ORDER BY seen_at DESC
                     LIMIT 1",
                    params![tpl],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let (last_txid, last_h, last_at) =
                match (latest_conf, latest_unconf) {
                    (Some(c), Some(u)) => {
                        if is_later_sighting(
                            None,
                            u.2.max(0) as u64,
                            c.1.map(|h| h.max(0) as u64),
                            c.2.max(0) as u64,
                        ) {
                            u
                        } else {
                            c
                        }
                    }
                    (Some(c), None) => c,
                    (None, Some(u)) => u,
                    (None, None) => (first_txid.clone(), first_h, first_at),
                };
            tx.execute(
                "UPDATE script_templates
                 SET seen_count = ?2,
                     confirmed_count = ?3,
                     first_seen_txid = ?4,
                     first_seen_height = ?5,
                     first_seen_at = ?6,
                     last_seen_txid = ?7,
                     last_seen_height = ?8,
                     last_seen_at = ?9
                 WHERE template_hash = ?1",
                params![
                    tpl, seen, conf, first_txid, first_h, first_at, last_txid,
                    last_h, last_at,
                ],
            )?;
        }
    }

    tx.commit()?;
    Ok(removed)
}

/// Query txids that are still unconfirmed (survived block confirmation).
pub fn query_unconfirmed_txids(
    conn: &Connection,
    limit: u64,
) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT txid FROM mempool_txs
         WHERE confirmed_height IS NULL AND awaiting_readmission = 0
         ORDER BY first_seen DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |row| row.get(0))?;
    rows.collect()
}

/// Count currently-unconfirmed rows in mempool_txs. Cheap (uses
/// idx_mempool_unconfirmed). The reconcile compares this against the node's
/// mempool size to measure how far the table has drifted below the node before
/// deciding whether to run the heavier verbose backfill.
pub fn count_unconfirmed_mempool_txs(
    conn: &Connection,
) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM mempool_txs WHERE confirmed_height IS NULL AND awaiting_readmission = 0",
        [],
        |row| row.get(0),
    )
}

/// Query extreme records with the earliest block heights where each MAX occurred.
///
/// Uses a two-pass approach inside a single read snapshot: Pass 1 computes all
/// 14 MAX values over `timestamp BETWEEN ?1 AND ?2`, Pass 2 finds every winning
/// earliest height in one conditional-`MIN` pass over the same range, and final
/// details are fetched by primary key (`height`).
pub fn query_extremes_with_heights(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<super::types::ExtremesData> {
    use super::types::{ExtremeRecord, ExtremeRecordF64, ExtremesData};

    // One read transaction across both passes.
    //
    // This finds each maximum, then looks up the block holding it. Without a
    // transaction those are two snapshots: a sweep committing in between can
    // change the column the maximum came from, so the lookup finds no match
    // and the record reads back as value 0, height 0 for a block that plainly
    // exists. Reproduced during the backfill work by committing between the
    // two passes.
    //
    // Deferred rather than immediate, so this still takes no write lock and
    // the sweep continues to commit freely beside it; WAL gives this reader a
    // consistent snapshot for the duration.
    let tx = conn.unchecked_transaction()?;
    let conn = &*tx;

    let is_all = from_ts == 0 && to_ts == u64::MAX;
    if !is_all && (from_ts > to_ts || from_ts > i64::MAX as u64) {
        return Ok(ExtremesData::default());
    }
    let to_ts = if is_all {
        to_ts
    } else {
        to_ts.min(i64::MAX as u64)
    };

    // Pass 1: single scan to get all MAX values + counts + height bounds.
    // Uses Core vbyte-weighted `weighted_median_fee_rate` / `weighted_fee_rate_p90`
    // to match `query_range_summary` and Sweep 16 methodology.
    let pass1_select = "SELECT
            MAX(size), MAX(total_fees), MAX(weighted_median_fee_rate), MAX(weighted_fee_rate_p90),
            MAX(tx_count), MAX(largest_tx_size), MAX(input_count), MAX(output_count),
            MAX(inscription_count), MAX(runes_count), MAX(op_return_count),
            MAX(rbf_count), MAX(taproot_spend_count), MAX(total_output_value),
            SUM(CASE WHEN tx_count <= 1 THEN 1 ELSE 0 END), COUNT(*),
            MIN(height), MAX(height)
         FROM blocks";
    let parse_pass1 = |row: &rusqlite::Row<'_>| {
        Ok((
            row.get::<_, Option<u64>>(0)?.unwrap_or(0), // max_size
            row.get::<_, Option<u64>>(1)?.unwrap_or(0), // max_fees
            row.get::<_, Option<f64>>(2)?.unwrap_or(0.0), // max_median_fee_rate
            row.get::<_, Option<f64>>(3)?.unwrap_or(0.0), // max_p90_fee_rate
            row.get::<_, Option<u64>>(4)?.unwrap_or(0), // max_tx_count
            row.get::<_, Option<u64>>(5)?.unwrap_or(0), // max_largest_tx
            row.get::<_, Option<u64>>(6)?.unwrap_or(0), // max_inputs
            row.get::<_, Option<u64>>(7)?.unwrap_or(0), // max_outputs
            row.get::<_, Option<u64>>(8)?.unwrap_or(0), // max_inscriptions
            row.get::<_, Option<u64>>(9)?.unwrap_or(0), // max_runes
            row.get::<_, Option<u64>>(10)?.unwrap_or(0), // max_op_returns
            row.get::<_, Option<u64>>(11)?.unwrap_or(0), // max_rbf
            row.get::<_, Option<u64>>(12)?.unwrap_or(0), // max_taproot
            row.get::<_, Option<u64>>(13)?.unwrap_or(0), // max_output_value
            row.get::<_, Option<u64>>(14)?.unwrap_or(0), // empty_count
            row.get::<_, Option<u64>>(15)?.unwrap_or(0), // block_count
            row.get::<_, Option<u64>>(16)?,             // min_height
            row.get::<_, Option<u64>>(17)?,             // max_height
        ))
    };
    let row = if is_all {
        conn.query_row(pass1_select, [], parse_pass1)?
    } else {
        let sql =
            format!("{pass1_select} WHERE timestamp >= ?1 AND timestamp <= ?2");
        conn.query_row(&sql, params![from_ts, to_ts], parse_pass1)?
    };

    let (
        max_size,
        max_fees,
        max_mfr,
        max_p90,
        max_txs,
        max_ltx,
        max_in,
        max_out,
        max_ins,
        max_run,
        max_opr,
        max_rbf,
        max_tap,
        max_val,
        empty_count,
        block_count,
        min_height,
        max_height,
    ) = row;

    // Pass 2: single scan over `blocks` to find the earliest winning height
    // (`MIN(CASE WHEN col = ? THEN height END)`) for all 14 main extremes at
    // once, replacing 14 separate `WHERE col = ? ORDER BY height LIMIT 1`
    // queries (8 of which were unindexed full-table scans on ALL) and removing
    // the need for 6 single-column extremes indexes (Batch 2).
    let (
        h_size,
        h_fees,
        h_mfr,
        h_p90,
        h_txs,
        h_ltx,
        h_in,
        h_out,
        h_ins,
        h_run,
        h_opr,
        h_rbf,
        h_tap,
        h_val,
    ) = if block_count > 0 {
        let parse_pass2 = |r: &rusqlite::Row<'_>| {
            Ok((
                r.get::<_, Option<u64>>(0)?,
                r.get::<_, Option<u64>>(1)?,
                r.get::<_, Option<u64>>(2)?,
                r.get::<_, Option<u64>>(3)?,
                r.get::<_, Option<u64>>(4)?,
                r.get::<_, Option<u64>>(5)?,
                r.get::<_, Option<u64>>(6)?,
                r.get::<_, Option<u64>>(7)?,
                r.get::<_, Option<u64>>(8)?,
                r.get::<_, Option<u64>>(9)?,
                r.get::<_, Option<u64>>(10)?,
                r.get::<_, Option<u64>>(11)?,
                r.get::<_, Option<u64>>(12)?,
                r.get::<_, Option<u64>>(13)?,
            ))
        };
        if is_all {
            conn.query_row(
                "SELECT
                    MIN(CASE WHEN size = ?1 THEN height END),
                    MIN(CASE WHEN total_fees = ?2 THEN height END),
                    MIN(CASE WHEN weighted_median_fee_rate = ?3 THEN height END),
                    MIN(CASE WHEN weighted_fee_rate_p90 = ?4 THEN height END),
                    MIN(CASE WHEN tx_count = ?5 THEN height END),
                    MIN(CASE WHEN largest_tx_size = ?6 THEN height END),
                    MIN(CASE WHEN input_count = ?7 THEN height END),
                    MIN(CASE WHEN output_count = ?8 THEN height END),
                    MIN(CASE WHEN inscription_count = ?9 THEN height END),
                    MIN(CASE WHEN runes_count = ?10 THEN height END),
                    MIN(CASE WHEN op_return_count = ?11 THEN height END),
                    MIN(CASE WHEN rbf_count = ?12 THEN height END),
                    MIN(CASE WHEN taproot_spend_count = ?13 THEN height END),
                    MIN(CASE WHEN total_output_value = ?14 THEN height END)
                 FROM blocks",
                params![
                    max_size, max_fees, max_mfr, max_p90, max_txs, max_ltx,
                    max_in, max_out, max_ins, max_run, max_opr, max_rbf,
                    max_tap, max_val
                ],
                parse_pass2,
            )?
        } else {
            conn.query_row(
                "SELECT
                    MIN(CASE WHEN size = ?3 THEN height END),
                    MIN(CASE WHEN total_fees = ?4 THEN height END),
                    MIN(CASE WHEN weighted_median_fee_rate = ?5 THEN height END),
                    MIN(CASE WHEN weighted_fee_rate_p90 = ?6 THEN height END),
                    MIN(CASE WHEN tx_count = ?7 THEN height END),
                    MIN(CASE WHEN largest_tx_size = ?8 THEN height END),
                    MIN(CASE WHEN input_count = ?9 THEN height END),
                    MIN(CASE WHEN output_count = ?10 THEN height END),
                    MIN(CASE WHEN inscription_count = ?11 THEN height END),
                    MIN(CASE WHEN runes_count = ?12 THEN height END),
                    MIN(CASE WHEN op_return_count = ?13 THEN height END),
                    MIN(CASE WHEN rbf_count = ?14 THEN height END),
                    MIN(CASE WHEN taproot_spend_count = ?15 THEN height END),
                    MIN(CASE WHEN total_output_value = ?16 THEN height END)
                 FROM blocks WHERE timestamp >= ?1 AND timestamp <= ?2",
                params![
                    from_ts, to_ts, max_size, max_fees, max_mfr, max_p90,
                    max_txs, max_ltx, max_in, max_out, max_ins, max_run,
                    max_opr, max_rbf, max_tap, max_val
                ],
                parse_pass2,
            )?
        }
    } else {
        (
            None, None, None, None, None, None, None, None, None, None, None,
            None, None, None,
        )
    };

    fn lookup_block_record_allow_zero(
        conn: &Connection,
        val: u64,
        height: Option<u64>,
    ) -> rusqlite::Result<ExtremeRecord> {
        let Some(h) = height else {
            return Ok(ExtremeRecord::default());
        };
        conn.query_row(
            "SELECT height, timestamp, miner FROM blocks WHERE height = ?1",
            params![h],
            |r| {
                Ok(ExtremeRecord {
                    value: val,
                    height: r.get(0)?,
                    timestamp: r.get(1)?,
                    miner: r.get(2)?,
                })
            },
        )
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                Ok(ExtremeRecord::default())
            }
            other => Err(other),
        })
    }

    fn lookup_block_record_f64(
        conn: &Connection,
        val: f64,
        height: Option<u64>,
    ) -> rusqlite::Result<ExtremeRecordF64> {
        let Some(h) = height.filter(|_| val.is_finite() && val > 0.0) else {
            return Ok(ExtremeRecordF64::default());
        };
        conn.query_row(
            "SELECT height, timestamp, miner FROM blocks WHERE height = ?1",
            params![h],
            |r| {
                Ok(ExtremeRecordF64 {
                    value: val,
                    height: r.get(0)?,
                    timestamp: r.get(1)?,
                    miner: r.get(2)?,
                })
            },
        )
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                Ok(ExtremeRecordF64::default())
            }
            other => Err(other),
        })
    }

    fn lookup_block_record(
        conn: &Connection,
        val: u64,
        height: Option<u64>,
    ) -> rusqlite::Result<ExtremeRecord> {
        let Some(h) = height.filter(|_| val > 0) else {
            return Ok(ExtremeRecord::default());
        };
        lookup_block_record_allow_zero(conn, val, Some(h))
    }

    type ExtMaxima = [u64; 5];
    type ExtWinners = [Option<u64>; 5];

    // Extended block records: compute all 5 maxima in one pass and find all 5
    // earliest winning heights in a single second pass (avoiding 5 separate
    // full-range JOIN scans over `block_extended_stats`).
    let (
        [max_unclaimed, max_sub1, max_zerofee, max_cj, max_dust],
        [h_unclaimed, h_sub1, h_zerofee, h_cj, h_dust],
    ): (ExtMaxima, ExtWinners) = match (min_height, max_height) {
        (Some(_), Some(_)) if is_all => {
            let maxes = conn
                .query_row(
                    "SELECT
                        MAX(unclaimed_reward_sats),
                        MAX(sub1_satvb_tx_count),
                        MAX(zero_fee_tx_count),
                        MAX(coinjoin_tx_count),
                        MAX(dust_output_count)
                     FROM block_extended_stats",
                    [],
                    |r| {
                        Ok([
                            r.get::<_, Option<u64>>(0)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(1)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(2)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(3)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(4)?.unwrap_or(0),
                        ])
                    },
                )
                .unwrap_or([0; 5]);
            let winners = conn
                .query_row(
                    "SELECT
                        MIN(CASE WHEN unclaimed_reward_sats = ?1 AND ?1 > 0 THEN height END),
                        MIN(CASE WHEN sub1_satvb_tx_count = ?2 AND ?2 > 0 THEN height END),
                        MIN(CASE WHEN zero_fee_tx_count = ?3 AND ?3 > 0 THEN height END),
                        MIN(CASE WHEN coinjoin_tx_count = ?4 AND ?4 > 0 THEN height END),
                        MIN(CASE WHEN dust_output_count = ?5 AND ?5 > 0 THEN height END)
                     FROM block_extended_stats",
                    params![
                        maxes[0], maxes[1], maxes[2], maxes[3], maxes[4]
                    ],
                    |r| {
                        Ok([
                            r.get::<_, Option<u64>>(0)?,
                            r.get::<_, Option<u64>>(1)?,
                            r.get::<_, Option<u64>>(2)?,
                            r.get::<_, Option<u64>>(3)?,
                            r.get::<_, Option<u64>>(4)?,
                        ])
                    },
                )
                .unwrap_or([None; 5]);
            (maxes, winners)
        }
        (Some(min_h), Some(max_h)) if max_h.saturating_sub(min_h) > 25_000 => {
            let maxes = conn
                .query_row(
                    "SELECT
                        MAX(unclaimed_reward_sats),
                        MAX(sub1_satvb_tx_count),
                        MAX(zero_fee_tx_count),
                        MAX(coinjoin_tx_count),
                        MAX(dust_output_count)
                     FROM block_extended_stats
                     WHERE height >= ?1 AND height <= ?2",
                    params![min_h, max_h],
                    |r| {
                        Ok([
                            r.get::<_, Option<u64>>(0)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(1)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(2)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(3)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(4)?.unwrap_or(0),
                        ])
                    },
                )
                .unwrap_or([0; 5]);
            let winners = conn
                .query_row(
                    "SELECT
                        MIN(CASE WHEN unclaimed_reward_sats = ?3 AND ?3 > 0 THEN height END),
                        MIN(CASE WHEN sub1_satvb_tx_count = ?4 AND ?4 > 0 THEN height END),
                        MIN(CASE WHEN zero_fee_tx_count = ?5 AND ?5 > 0 THEN height END),
                        MIN(CASE WHEN coinjoin_tx_count = ?6 AND ?6 > 0 THEN height END),
                        MIN(CASE WHEN dust_output_count = ?7 AND ?7 > 0 THEN height END)
                     FROM block_extended_stats
                     WHERE height >= ?1 AND height <= ?2",
                    params![
                        min_h, max_h, maxes[0], maxes[1], maxes[2], maxes[3],
                        maxes[4]
                    ],
                    |r| {
                        Ok([
                            r.get::<_, Option<u64>>(0)?,
                            r.get::<_, Option<u64>>(1)?,
                            r.get::<_, Option<u64>>(2)?,
                            r.get::<_, Option<u64>>(3)?,
                            r.get::<_, Option<u64>>(4)?,
                        ])
                    },
                )
                .unwrap_or([None; 5]);
            (maxes, winners)
        }
        (Some(_), Some(_)) => {
            let maxes = conn
                .query_row(
                    "SELECT
                        MAX(e.unclaimed_reward_sats),
                        MAX(e.sub1_satvb_tx_count),
                        MAX(e.zero_fee_tx_count),
                        MAX(e.coinjoin_tx_count),
                        MAX(e.dust_output_count)
                     FROM blocks b
                     JOIN block_extended_stats e ON e.height = b.height
                     WHERE b.timestamp >= ?1 AND b.timestamp <= ?2",
                    params![from_ts, to_ts],
                    |r| {
                        Ok([
                            r.get::<_, Option<u64>>(0)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(1)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(2)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(3)?.unwrap_or(0),
                            r.get::<_, Option<u64>>(4)?.unwrap_or(0),
                        ])
                    },
                )
                .unwrap_or([0; 5]);
            let winners = conn
                .query_row(
                    "SELECT
                        MIN(CASE WHEN e.unclaimed_reward_sats = ?3 AND ?3 > 0 THEN b.height END),
                        MIN(CASE WHEN e.sub1_satvb_tx_count = ?4 AND ?4 > 0 THEN b.height END),
                        MIN(CASE WHEN e.zero_fee_tx_count = ?5 AND ?5 > 0 THEN b.height END),
                        MIN(CASE WHEN e.coinjoin_tx_count = ?6 AND ?6 > 0 THEN b.height END),
                        MIN(CASE WHEN e.dust_output_count = ?7 AND ?7 > 0 THEN b.height END)
                     FROM blocks b
                     JOIN block_extended_stats e ON e.height = b.height
                     WHERE b.timestamp >= ?1 AND b.timestamp <= ?2",
                    params![
                        from_ts, to_ts, maxes[0], maxes[1], maxes[2], maxes[3],
                        maxes[4]
                    ],
                    |r| {
                        Ok([
                            r.get::<_, Option<u64>>(0)?,
                            r.get::<_, Option<u64>>(1)?,
                            r.get::<_, Option<u64>>(2)?,
                            r.get::<_, Option<u64>>(3)?,
                            r.get::<_, Option<u64>>(4)?,
                        ])
                    },
                )
                .unwrap_or([None; 5]);
            (maxes, winners)
        }
        _ => ([0; 5], [None; 5]),
    };

    // Oldest confirmed dormant coin wake recorded in `notable_txs` inside this
    // block window. Unary `+` on `confirmed_height` keeps SQLite on partial
    // index `idx_notable_dormant_age` with zero temp B-tree sort (< 1 ms on ALL).
    let oldest_dormant: Option<super::types::OldestDormantRecord> =
        match (min_height, max_height) {
            (Some(min_h), Some(max_h)) => conn
                .query_row(
                    "SELECT txid, coin_age_blocks,
                            CASE WHEN effective_value > 0 THEN effective_value ELSE value END,
                            confirmed_height,
                            COALESCE(confirmed_at, first_seen),
                            detail_meta
                     FROM notable_txs
                     WHERE (flags & 1048576) != 0
                       AND coin_age_blocks > 0
                       AND confirmed_height IS NOT NULL
                       AND +confirmed_height >= ?1
                       AND +confirmed_height <= ?2
                     ORDER BY coin_age_blocks DESC, first_seen DESC
                     LIMIT 1",
                    params![min_h, max_h],
                    |r| {
                        let txid: String = r.get(0)?;
                        let coin_age_blocks: u64 =
                            r.get::<_, i64>(1)?.max(0) as u64;
                        let value_sats: u64 = r.get::<_, i64>(2)?.max(0) as u64;
                        let height: u64 = r.get::<_, i64>(3)?.max(0) as u64;
                        let timestamp: u64 = r.get::<_, i64>(4)?.max(0) as u64;
                        let meta: Option<String> = r.get(5)?;
                        let origin_height = meta
                            .as_deref()
                            .and_then(|s| {
                                serde_json::from_str::<serde_json::Value>(s)
                                    .ok()
                            })
                            .and_then(|v| {
                                v.get("origin_height").and_then(|x| x.as_u64())
                            })
                            .unwrap_or(0);
                        Ok(super::types::OldestDormantRecord {
                            coin_age_blocks,
                            value_sats,
                            txid,
                            height,
                            timestamp,
                            origin_height,
                        })
                    },
                )
                .ok(),
            _ => None,
        };

    Ok(ExtremesData {
        largest_block: lookup_block_record_allow_zero(conn, max_size, h_size)?,
        highest_fee_block: lookup_block_record_allow_zero(
            conn, max_fees, h_fees,
        )?,
        peak_fee_rate: lookup_block_record_f64(conn, max_mfr, h_mfr)?,
        peak_p90_fee_rate: lookup_block_record_f64(conn, max_p90, h_p90)?,
        most_txs: lookup_block_record_allow_zero(conn, max_txs, h_txs)?,
        largest_tx: lookup_block_record_allow_zero(conn, max_ltx, h_ltx)?,
        most_inputs: lookup_block_record_allow_zero(conn, max_in, h_in)?,
        most_outputs: lookup_block_record_allow_zero(conn, max_out, h_out)?,
        most_inscriptions: lookup_block_record_allow_zero(
            conn, max_ins, h_ins,
        )?,
        most_runes: lookup_block_record_allow_zero(conn, max_run, h_run)?,
        most_op_returns: lookup_block_record_allow_zero(conn, max_opr, h_opr)?,
        most_rbf: lookup_block_record_allow_zero(conn, max_rbf, h_rbf)?,
        most_taproot: lookup_block_record_allow_zero(conn, max_tap, h_tap)?,
        highest_value: lookup_block_record_allow_zero(conn, max_val, h_val)?,
        highest_unclaimed_reward: lookup_block_record(
            conn,
            max_unclaimed,
            h_unclaimed,
        )?,
        most_sub1_satvb: lookup_block_record(conn, max_sub1, h_sub1)?,
        most_zero_fee: lookup_block_record(conn, max_zerofee, h_zerofee)?,
        most_coinjoins: lookup_block_record(conn, max_cj, h_cj)?,
        most_dust_outputs: lookup_block_record(conn, max_dust, h_dust)?,
        oldest_dormant,
        empty_block_count: empty_count,
        block_count,
    })
}

/// Query the newest empty (coinbase-only) blocks in a timestamp window for the
/// Logbook's clickable Empty Blocks inspector.
pub fn query_empty_blocks_in_range(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
    limit: u64,
) -> rusqlite::Result<Vec<super::types::EmptyBlockEntry>> {
    if from_ts > to_ts || from_ts > i64::MAX as u64 {
        return Ok(Vec::new());
    }
    let to_ts = to_ts.min(i64::MAX as u64);
    let cap = limit.clamp(1, 200) as i64;
    // Prefix timestamp bounds with unary `+` so SQLite ALWAYS uses the partial
    // index `idx_blocks_empty_height` (ordered by height) instead of scanning
    // up to 980k rows down `idx_blocks_timestamp` on wide/ALL windows.
    let mut stmt = conn.prepare(
        "SELECT height, timestamp, miner
         FROM blocks
         WHERE tx_count <= 1 AND +timestamp >= ?1 AND +timestamp <= ?2
         ORDER BY height DESC
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![from_ts, to_ts, cap], |r| {
        Ok(super::types::EmptyBlockEntry {
            height: r.get(0)?,
            timestamp: r.get(1)?,
            miner: r.get(2)?,
        })
    })?;
    rows.collect()
}

/// Get the stored hash for a block at a given height. Returns None if not found.
pub fn query_block_hash(
    conn: &Connection,
    height: u64,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT hash FROM blocks WHERE height = ?1",
        params![height],
        |row| row.get(0),
    )
    .optional()
}

/// Compact per-block row returned by [`query_heartbeat_block_range`] and
/// [`query_heartbeat_block_window`] for on-demand historical block spike
/// rendering and infinite lazy-loading in Heartbeat.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeartbeatBlockWindowRow {
    pub height: u64,
    pub hash: String,
    pub timestamp: u64,
    pub tx_count: u64,
    pub total_fees: u64,
    pub size: u64,
    pub weight: u64,
    pub inter_block_seconds: Option<i64>,
    #[serde(default)]
    pub miner: String,
}

/// Look up a block height by its 64-character hex hash (case-insensitive).
/// Uses the existing `UNIQUE` index on `blocks.hash`.
pub fn query_block_height_by_hash(
    conn: &Connection,
    hash: &str,
) -> Result<Option<u64>, rusqlite::Error> {
    let lower = hash.to_ascii_lowercase();
    conn.query_row(
        "SELECT height FROM blocks WHERE hash = ?1 LIMIT 1",
        params![lower],
        |row| row.get(0),
    )
    .optional()
}

/// Query an inclusive range `[from ..= to]` of compact block rows for Heartbeat
/// historical spike rendering and infinite lazy-loading.
///
/// Fetches the immediate parent (`from - 1`) when `from > 0` so the first
/// returned block carries its true parent-derived `inter_block_seconds` delta
/// (preserving `0` and negative MTP header deltas rather than substituting
/// `600`). The extra parent row is excluded from the returned vector.
pub fn query_heartbeat_block_range(
    conn: &Connection,
    from: u64,
    to: u64,
) -> Result<Vec<HeartbeatBlockWindowRow>, rusqlite::Error> {
    if from > to || from > i64::MAX as u64 {
        return Ok(Vec::new());
    }
    let to = to.min(i64::MAX as u64);
    let fetch_from = from.saturating_sub(1);

    let mut stmt = conn.prepare_cached(
        "SELECT height, hash, timestamp, tx_count, total_fees, size, weight, miner
         FROM blocks
         WHERE height >= ?1 AND height <= ?2
         ORDER BY height ASC",
    )?;

    let mut rows = stmt.query(params![fetch_from, to])?;
    let mut result = Vec::new();
    let mut prev: Option<(u64, u64)> = None;

    while let Some(row) = rows.next()? {
        let height: u64 = row.get(0)?;
        let hash: String = row.get(1)?;
        let timestamp: u64 = row.get(2)?;
        let tx_count: u64 = row.get(3)?;
        let total_fees: u64 = row.get(4)?;
        let size: u64 = row.get(5)?;
        let weight: u64 = row.get(6)?;
        let miner: String =
            row.get::<_, Option<String>>(7)?.unwrap_or_default();

        let inter_block_seconds = prev.and_then(|(prev_height, prev_ts)| {
            if prev_height.checked_add(1) == Some(height) {
                Some((timestamp as i64).saturating_sub(prev_ts as i64))
            } else {
                None
            }
        });

        prev = Some((height, timestamp));

        if height >= from {
            result.push(HeartbeatBlockWindowRow {
                height,
                hash,
                timestamp,
                tx_count,
                total_fees,
                size,
                weight,
                inter_block_seconds,
                miner,
            });
        }
    }

    Ok(result)
}

/// Query a centered window `[center_height - radius ..= center_height + radius]`
/// of compact block rows for Heartbeat historical spike rendering.
pub fn query_heartbeat_block_window(
    conn: &Connection,
    center_height: u64,
    radius: u64,
) -> Result<Vec<HeartbeatBlockWindowRow>, rusqlite::Error> {
    let from = center_height.saturating_sub(radius);
    let to = center_height.saturating_add(radius).min(i64::MAX as u64);
    query_heartbeat_block_range(conn, from, to)
}

/// Delete a block (and its 1:1 `block_extended_stats` row) atomically at a
/// specific height (for reorg correction), refreshing both daily rollups.
pub fn delete_block(conn: &Connection, height: u64) -> rusqlite::Result<usize> {
    let tx = immediate_tx(conn)?;
    let ts: Option<u64> = tx
        .query_row(
            "SELECT timestamp FROM blocks WHERE height = ?1",
            params![height as i64],
            |r| r.get::<_, i64>(0).map(|v| v as u64),
        )
        .optional()?;
    tx.execute(
        "DELETE FROM block_extended_stats WHERE height = ?1",
        params![height as i64],
    )?;
    let deleted = tx.execute(
        "DELETE FROM blocks WHERE height = ?1",
        params![height as i64],
    )?;
    if let Some(t) = ts {
        refresh_daily_blocks_for_timestamps(&tx, std::iter::once(t))?;
        refresh_daily_extended_day(&tx, &timestamp_to_date(t))?;
    }
    tx.commit()?;
    Ok(deleted)
}

// ---------------------------------------------------------------------------
// Satellite table: block_extended_stats (1:1 per-block PQ & protocol quirks)
// ---------------------------------------------------------------------------

/// Per-block extended post-quantum, UTXO-stock delta, and protocol-quirk stats
/// stored in the 1:1 `block_extended_stats` satellite table so `blocks` and
/// `BlockSummary` stay lean.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct BlockExtendedStats {
    pub height: u64,
    // PQ & address output value (sats, coinbase included for script-type value)
    pub same_tx_reuse_tx_count: u64,
    pub same_tx_reuse_value: u64,
    pub p2pkh_value: u64,
    pub p2sh_value: u64,
    pub p2wpkh_value: u64,
    pub p2wsh_value: u64,
    pub uncompressed_pubkey_count: u64,
    // Real-time UTXO stock deltas (created spendable minus spent prevout;
    // Genesis and BIP-30 duplicate coinbases excluded so SUM(0..=H) matches
    // `dumptxoutset` to the exact UTXO and satoshi).
    pub net_p2pk_count: i64,
    pub net_p2pk_value: i64,
    pub net_p2tr_count: i64,
    pub net_p2tr_value: i64,
    pub net_multisig_count: i64,
    pub net_multisig_value: i64,
    pub net_p2pkh_count: i64,
    pub net_p2pkh_value: i64,
    pub net_p2sh_count: i64,
    pub net_p2sh_value: i64,
    pub net_p2wpkh_count: i64,
    pub net_p2wpkh_value: i64,
    pub net_p2wsh_count: i64,
    pub net_p2wsh_value: i64,
    pub net_p2a_count: i64,
    pub net_p2a_value: i64,
    pub net_other_count: i64,
    pub net_other_value: i64,
    // Protocol, script & privacy quirks
    pub timelock_height_count: u64,
    pub timelock_time_count: u64,
    pub csv_input_count: u64,
    pub sighash_non_all_count: u64,
    pub taproot_annex_count: u64,
    pub p2a_spend_count: u64,
    pub coinjoin_tx_count: u64,
    pub coinjoin_value: u64,
    pub dust_output_count: u64,
    pub sub1_satvb_tx_count: u64,
    pub zero_fee_tx_count: u64,
    pub unclaimed_reward_sats: u64,
    pub taproot_witness_bytes: u64,
    pub segwit_v0_witness_bytes: u64,
}

/// Real-time unspent UTXO count and satoshi balance by script type, computed
/// by summing `block_extended_stats.net_*` over `0..=max_height`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct PqLiveStock {
    pub max_height: u64,
    pub row_count: u64,
    pub p2pk_count: i64,
    pub p2pk_value: i64,
    pub p2tr_count: i64,
    pub p2tr_value: i64,
    pub multisig_count: i64,
    pub multisig_value: i64,
    pub p2pkh_count: i64,
    pub p2pkh_value: i64,
    pub p2sh_count: i64,
    pub p2sh_value: i64,
    pub p2wpkh_count: i64,
    pub p2wpkh_value: i64,
    pub p2wsh_count: i64,
    pub p2wsh_value: i64,
    pub p2a_count: i64,
    pub p2a_value: i64,
    pub other_count: i64,
    pub other_value: i64,
}

pub fn init_block_extended_stats_table(
    conn: &Connection,
) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS block_extended_stats (
            height                    INTEGER PRIMARY KEY,
            same_tx_reuse_tx_count    INTEGER NOT NULL DEFAULT 0,
            same_tx_reuse_value       INTEGER NOT NULL DEFAULT 0,
            p2pkh_value               INTEGER NOT NULL DEFAULT 0,
            p2sh_value                INTEGER NOT NULL DEFAULT 0,
            p2wpkh_value              INTEGER NOT NULL DEFAULT 0,
            p2wsh_value               INTEGER NOT NULL DEFAULT 0,
            uncompressed_pubkey_count INTEGER NOT NULL DEFAULT 0,
            net_p2pk_count            INTEGER NOT NULL DEFAULT 0,
            net_p2pk_value            INTEGER NOT NULL DEFAULT 0,
            net_p2tr_count            INTEGER NOT NULL DEFAULT 0,
            net_p2tr_value            INTEGER NOT NULL DEFAULT 0,
            net_multisig_count        INTEGER NOT NULL DEFAULT 0,
            net_multisig_value        INTEGER NOT NULL DEFAULT 0,
            net_p2pkh_count           INTEGER NOT NULL DEFAULT 0,
            net_p2pkh_value           INTEGER NOT NULL DEFAULT 0,
            net_p2sh_count            INTEGER NOT NULL DEFAULT 0,
            net_p2sh_value            INTEGER NOT NULL DEFAULT 0,
            net_p2wpkh_count          INTEGER NOT NULL DEFAULT 0,
            net_p2wpkh_value          INTEGER NOT NULL DEFAULT 0,
            net_p2wsh_count           INTEGER NOT NULL DEFAULT 0,
            net_p2wsh_value           INTEGER NOT NULL DEFAULT 0,
            net_p2a_count             INTEGER NOT NULL DEFAULT 0,
            net_p2a_value             INTEGER NOT NULL DEFAULT 0,
            net_other_count           INTEGER NOT NULL DEFAULT 0,
            net_other_value           INTEGER NOT NULL DEFAULT 0,
            timelock_height_count     INTEGER NOT NULL DEFAULT 0,
            timelock_time_count       INTEGER NOT NULL DEFAULT 0,
            csv_input_count           INTEGER NOT NULL DEFAULT 0,
            sighash_non_all_count     INTEGER NOT NULL DEFAULT 0,
            taproot_annex_count       INTEGER NOT NULL DEFAULT 0,
            p2a_spend_count           INTEGER NOT NULL DEFAULT 0,
            coinjoin_tx_count         INTEGER NOT NULL DEFAULT 0,
            coinjoin_value            INTEGER NOT NULL DEFAULT 0,
            dust_output_count         INTEGER NOT NULL DEFAULT 0,
            sub1_satvb_tx_count       INTEGER NOT NULL DEFAULT 0,
            zero_fee_tx_count         INTEGER NOT NULL DEFAULT 0,
            unclaimed_reward_sats     INTEGER NOT NULL DEFAULT 0,
            taproot_witness_bytes     INTEGER NOT NULL DEFAULT 0,
            segwit_v0_witness_bytes   INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS daily_extended_stats (
            date                        TEXT PRIMARY KEY,
            block_count                 INTEGER NOT NULL DEFAULT 0,
            min_height                  INTEGER NOT NULL DEFAULT 0,
            max_height                  INTEGER NOT NULL DEFAULT 0,
            timestamp                   INTEGER NOT NULL DEFAULT 0,
            same_tx_reuse_tx_count      INTEGER NOT NULL DEFAULT 0,
            same_tx_reuse_value         INTEGER NOT NULL DEFAULT 0,
            uncompressed_pubkey_count   INTEGER NOT NULL DEFAULT 0,
            net_p2pk_value              INTEGER NOT NULL DEFAULT 0,
            net_multisig_value          INTEGER NOT NULL DEFAULT 0,
            net_p2tr_value              INTEGER NOT NULL DEFAULT 0,
            net_p2pkh_value             INTEGER NOT NULL DEFAULT 0,
            net_p2sh_value              INTEGER NOT NULL DEFAULT 0,
            net_p2wpkh_value            INTEGER NOT NULL DEFAULT 0,
            net_p2wsh_value             INTEGER NOT NULL DEFAULT 0,
            net_p2a_value               INTEGER NOT NULL DEFAULT 0,
            net_other_value             INTEGER NOT NULL DEFAULT 0,
            timelock_height_count       INTEGER NOT NULL DEFAULT 0,
            timelock_time_count         INTEGER NOT NULL DEFAULT 0,
            csv_input_count             INTEGER NOT NULL DEFAULT 0,
            sighash_non_all_count       INTEGER NOT NULL DEFAULT 0,
            coinjoin_tx_count           INTEGER NOT NULL DEFAULT 0,
            coinjoin_value              INTEGER NOT NULL DEFAULT 0,
            dust_output_count           INTEGER NOT NULL DEFAULT 0,
            sub1_satvb_tx_count         INTEGER NOT NULL DEFAULT 0,
            zero_fee_tx_count           INTEGER NOT NULL DEFAULT 0,
            unclaimed_reward_sats       INTEGER NOT NULL DEFAULT 0,
            segwit_v0_witness_bytes     INTEGER NOT NULL DEFAULT 0,
            taproot_witness_bytes       INTEGER NOT NULL DEFAULT 0,
            rsk_blocks                  INTEGER NOT NULL DEFAULT 0,
            core_dao_blocks             INTEGER NOT NULL DEFAULT 0,
            exsat_blocks                INTEGER NOT NULL DEFAULT 0,
            hathor_blocks               INTEGER NOT NULL DEFAULT 0,
            syscoin_blocks              INTEGER NOT NULL DEFAULT 0
        );",
    )
}

/// Insert or replace a batch of `block_extended_stats` rows using an existing
/// connection or active transaction (for atomic unified batch commits).
pub fn upsert_block_extended_stats_in_conn(
    conn: &Connection,
    rows: &[BlockExtendedStats],
) -> rusqlite::Result<usize> {
    if rows.is_empty() {
        return Ok(0);
    }
    let mut written = 0usize;
    let mut stmt = conn.prepare_cached(
        "INSERT OR REPLACE INTO block_extended_stats (
            height,
            same_tx_reuse_tx_count, same_tx_reuse_value,
            p2pkh_value, p2sh_value, p2wpkh_value, p2wsh_value,
            uncompressed_pubkey_count,
            net_p2pk_count, net_p2pk_value,
            net_p2tr_count, net_p2tr_value,
            net_multisig_count, net_multisig_value,
            net_p2pkh_count, net_p2pkh_value,
            net_p2sh_count, net_p2sh_value,
            net_p2wpkh_count, net_p2wpkh_value,
            net_p2wsh_count, net_p2wsh_value,
            net_p2a_count, net_p2a_value,
            net_other_count, net_other_value,
            timelock_height_count, timelock_time_count,
            csv_input_count, sighash_non_all_count,
            taproot_annex_count, p2a_spend_count,
            coinjoin_tx_count, coinjoin_value,
            dust_output_count, sub1_satvb_tx_count,
            zero_fee_tx_count, unclaimed_reward_sats,
            taproot_witness_bytes, segwit_v0_witness_bytes
         ) VALUES (
            ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,
            ?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,
            ?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,
            ?31,?32,?33,?34,?35,?36,?37,?38,?39,?40
         )",
    )?;
    for r in rows {
        written += stmt.execute(params![
            r.height as i64,
            r.same_tx_reuse_tx_count as i64,
            r.same_tx_reuse_value as i64,
            r.p2pkh_value as i64,
            r.p2sh_value as i64,
            r.p2wpkh_value as i64,
            r.p2wsh_value as i64,
            r.uncompressed_pubkey_count as i64,
            r.net_p2pk_count,
            r.net_p2pk_value,
            r.net_p2tr_count,
            r.net_p2tr_value,
            r.net_multisig_count,
            r.net_multisig_value,
            r.net_p2pkh_count,
            r.net_p2pkh_value,
            r.net_p2sh_count,
            r.net_p2sh_value,
            r.net_p2wpkh_count,
            r.net_p2wpkh_value,
            r.net_p2wsh_count,
            r.net_p2wsh_value,
            r.net_p2a_count,
            r.net_p2a_value,
            r.net_other_count,
            r.net_other_value,
            r.timelock_height_count as i64,
            r.timelock_time_count as i64,
            r.csv_input_count as i64,
            r.sighash_non_all_count as i64,
            r.taproot_annex_count as i64,
            r.p2a_spend_count as i64,
            r.coinjoin_tx_count as i64,
            r.coinjoin_value as i64,
            r.dust_output_count as i64,
            r.sub1_satvb_tx_count as i64,
            r.zero_fee_tx_count as i64,
            r.unclaimed_reward_sats as i64,
            r.taproot_witness_bytes as i64,
            r.segwit_v0_witness_bytes as i64,
        ])?;
    }
    Ok(written)
}

/// Insert or replace a batch of `block_extended_stats` rows in one transaction,
/// and incrementally refresh any affected UTC days in `daily_extended_stats`.
pub fn upsert_block_extended_stats(
    conn: &Connection,
    rows: &[BlockExtendedStats],
) -> rusqlite::Result<usize> {
    if rows.is_empty() {
        return Ok(0);
    }
    let tx = immediate_tx(conn)?;
    let written = upsert_block_extended_stats_in_conn(&tx, rows)?;
    let mut dates: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    for r in rows {
        if let Ok(d) = tx.query_row(
            "SELECT date(timestamp, 'unixepoch') FROM blocks WHERE height = ?1",
            params![r.height as i64],
            |row| row.get::<_, String>(0),
        ) {
            dates.insert(d);
        }
    }
    for d in &dates {
        refresh_daily_extended_day(&tx, d)?;
    }
    tx.commit()?;
    Ok(written)
}

/// Count heights in `blocks` within `[from, to]` missing a matching row in
/// `block_extended_stats`.
pub fn count_missing_extended_stats(
    conn: &Connection,
    from: u64,
    to: u64,
) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM blocks b
         LEFT JOIN block_extended_stats e ON e.height = b.height
         WHERE b.height >= ?1 AND b.height <= ?2 AND e.height IS NULL",
        params![from as i64, to as i64],
        |r| r.get::<_, i64>(0).map(|v| v as u64),
    )
}

/// Return heights in `blocks` within `[from, to]` missing a matching row in
/// `block_extended_stats` (used by startup warmup to heal catch-up gaps with
/// zero extra RPC calls).
pub fn query_missing_extended_stats_heights(
    conn: &Connection,
    from: u64,
    to: u64,
) -> rusqlite::Result<std::collections::HashSet<u64>> {
    let mut stmt = conn.prepare(
        "SELECT b.height FROM blocks b
         LEFT JOIN block_extended_stats e ON e.height = b.height
         WHERE b.height >= ?1 AND b.height <= ?2 AND e.height IS NULL",
    )?;
    let rows = stmt.query_map(params![from as i64, to as i64], |r| {
        r.get::<_, i64>(0).map(|v| v as u64)
    })?;
    rows.collect()
}

/// Sum real-time UTXO stock by script type up to `max_height` (inclusive).
pub fn query_pq_live_stock(
    conn: &Connection,
    max_height: Option<u64>,
) -> rusqlite::Result<PqLiveStock> {
    let sql = match max_height {
        Some(_) => {
            "SELECT COALESCE(MAX(height), 0), COUNT(*),
                    COALESCE(SUM(net_p2pk_count), 0), COALESCE(SUM(net_p2pk_value), 0),
                    COALESCE(SUM(net_p2tr_count), 0), COALESCE(SUM(net_p2tr_value), 0),
                    COALESCE(SUM(net_multisig_count), 0), COALESCE(SUM(net_multisig_value), 0),
                    COALESCE(SUM(net_p2pkh_count), 0), COALESCE(SUM(net_p2pkh_value), 0),
                    COALESCE(SUM(net_p2sh_count), 0), COALESCE(SUM(net_p2sh_value), 0),
                    COALESCE(SUM(net_p2wpkh_count), 0), COALESCE(SUM(net_p2wpkh_value), 0),
                    COALESCE(SUM(net_p2wsh_count), 0), COALESCE(SUM(net_p2wsh_value), 0),
                    COALESCE(SUM(net_p2a_count), 0), COALESCE(SUM(net_p2a_value), 0),
                    COALESCE(SUM(net_other_count), 0), COALESCE(SUM(net_other_value), 0)
             FROM block_extended_stats WHERE height <= ?1"
        }
        None => {
            "SELECT COALESCE(MAX(height), 0), COUNT(*),
                    COALESCE(SUM(net_p2pk_count), 0), COALESCE(SUM(net_p2pk_value), 0),
                    COALESCE(SUM(net_p2tr_count), 0), COALESCE(SUM(net_p2tr_value), 0),
                    COALESCE(SUM(net_multisig_count), 0), COALESCE(SUM(net_multisig_value), 0),
                    COALESCE(SUM(net_p2pkh_count), 0), COALESCE(SUM(net_p2pkh_value), 0),
                    COALESCE(SUM(net_p2sh_count), 0), COALESCE(SUM(net_p2sh_value), 0),
                    COALESCE(SUM(net_p2wpkh_count), 0), COALESCE(SUM(net_p2wpkh_value), 0),
                    COALESCE(SUM(net_p2wsh_count), 0), COALESCE(SUM(net_p2wsh_value), 0),
                    COALESCE(SUM(net_p2a_count), 0), COALESCE(SUM(net_p2a_value), 0),
                    COALESCE(SUM(net_other_count), 0), COALESCE(SUM(net_other_value), 0)
             FROM block_extended_stats"
        }
    };
    let map_row = |row: &rusqlite::Row| -> rusqlite::Result<PqLiveStock> {
        Ok(PqLiveStock {
            max_height: row.get::<_, i64>(0)? as u64,
            row_count: row.get::<_, i64>(1)? as u64,
            p2pk_count: row.get(2)?,
            p2pk_value: row.get(3)?,
            p2tr_count: row.get(4)?,
            p2tr_value: row.get(5)?,
            multisig_count: row.get(6)?,
            multisig_value: row.get(7)?,
            p2pkh_count: row.get(8)?,
            p2pkh_value: row.get(9)?,
            p2sh_count: row.get(10)?,
            p2sh_value: row.get(11)?,
            p2wpkh_count: row.get(12)?,
            p2wpkh_value: row.get(13)?,
            p2wsh_count: row.get(14)?,
            p2wsh_value: row.get(15)?,
            p2a_count: row.get(16)?,
            p2a_value: row.get(17)?,
            other_count: row.get(18)?,
            other_value: row.get(19)?,
        })
    };
    match max_height {
        Some(h) => conn.query_row(sql, params![h as i64], map_row),
        None => conn.query_row(sql, [], map_row),
    }
}

/// Rebuild the entire `daily_extended_stats` rollup from `blocks` joined with
/// `block_extended_stats`. Takes ~1.2s across 978k blocks on NVMe.
pub fn rebuild_daily_extended_stats(
    conn: &Connection,
) -> rusqlite::Result<usize> {
    let tx = immediate_tx(conn)?;
    tx.execute("DELETE FROM daily_extended_stats", [])?;
    let written = tx.execute(
        "INSERT INTO daily_extended_stats (
            date, block_count, min_height, max_height, timestamp,
            same_tx_reuse_tx_count, same_tx_reuse_value, uncompressed_pubkey_count,
            net_p2pk_value, net_multisig_value, net_p2tr_value,
            net_p2pkh_value, net_p2sh_value, net_p2wpkh_value,
            net_p2wsh_value, net_p2a_value, net_other_value,
            timelock_height_count, timelock_time_count, csv_input_count, sighash_non_all_count,
            coinjoin_tx_count, coinjoin_value, dust_output_count,
            sub1_satvb_tx_count, zero_fee_tx_count, unclaimed_reward_sats,
            segwit_v0_witness_bytes, taproot_witness_bytes,
            rsk_blocks, core_dao_blocks, exsat_blocks, hathor_blocks, syscoin_blocks
        )
        SELECT
            date(b.timestamp, 'unixepoch') AS d,
            COUNT(*),
            MIN(b.height),
            MAX(b.height),
            MAX(b.timestamp),
            SUM(COALESCE(e.same_tx_reuse_tx_count, 0)),
            SUM(COALESCE(e.same_tx_reuse_value, 0)),
            SUM(COALESCE(e.uncompressed_pubkey_count, 0)),
            SUM(COALESCE(e.net_p2pk_value, 0)),
            SUM(COALESCE(e.net_multisig_value, 0)),
            SUM(COALESCE(e.net_p2tr_value, 0)),
            SUM(COALESCE(e.net_p2pkh_value, 0)),
            SUM(COALESCE(e.net_p2sh_value, 0)),
            SUM(COALESCE(e.net_p2wpkh_value, 0)),
            SUM(COALESCE(e.net_p2wsh_value, 0)),
            SUM(COALESCE(e.net_p2a_value, 0)),
            SUM(COALESCE(e.net_other_value, 0)),
            SUM(COALESCE(e.timelock_height_count, 0)),
            SUM(COALESCE(e.timelock_time_count, 0)),
            SUM(COALESCE(e.csv_input_count, 0)),
            SUM(COALESCE(e.sighash_non_all_count, 0)),
            SUM(COALESCE(e.coinjoin_tx_count, 0)),
            SUM(COALESCE(e.coinjoin_value, 0)),
            SUM(COALESCE(e.dust_output_count, 0)),
            SUM(COALESCE(e.sub1_satvb_tx_count, 0)),
            SUM(COALESCE(e.zero_fee_tx_count, 0)),
            SUM(COALESCE(e.unclaimed_reward_sats, 0)),
            SUM(COALESCE(e.segwit_v0_witness_bytes, 0)),
            SUM(COALESCE(e.taproot_witness_bytes, 0)),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,RSKBLOCK,*' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,CORE,*' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,EXSAT,*' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,Hathor,*' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,Syscoin,*' THEN 1 ELSE 0 END)
        FROM blocks b
        LEFT JOIN block_extended_stats e ON e.height = b.height
        GROUP BY d",
        [],
    )?;
    tx.commit()?;
    Ok(written)
}

/// Refresh `daily_extended_stats` for every distinct UTC date covered by `timestamps`.
fn refresh_daily_extended_for_timestamps<I: IntoIterator<Item = u64>>(
    conn: &Connection,
    timestamps: I,
) -> rusqlite::Result<()> {
    let mut dates: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    for ts in timestamps {
        dates.insert(timestamp_to_date(ts));
    }
    for d in &dates {
        refresh_daily_extended_day(conn, d)?;
    }
    Ok(())
}

/// Refresh a single UTC day (`YYYY-MM-DD`) in `daily_extended_stats`.
pub fn refresh_daily_extended_day(
    conn: &Connection,
    date_str: &str,
) -> rusqlite::Result<()> {
    let Some(day_start) =
        chrono::NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|dt| dt.and_utc().timestamp())
    else {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "invalid UTC date: {date_str}"
        )));
    };
    let day_end = day_start + 86_399;
    conn.execute(
        "DELETE FROM daily_extended_stats WHERE date = ?1",
        params![date_str],
    )?;
    conn.execute(
        "INSERT INTO daily_extended_stats (
            date, block_count, min_height, max_height, timestamp,
            same_tx_reuse_tx_count, same_tx_reuse_value, uncompressed_pubkey_count,
            net_p2pk_value, net_multisig_value, net_p2tr_value,
            net_p2pkh_value, net_p2sh_value, net_p2wpkh_value,
            net_p2wsh_value, net_p2a_value, net_other_value,
            timelock_height_count, timelock_time_count, csv_input_count, sighash_non_all_count,
            coinjoin_tx_count, coinjoin_value, dust_output_count,
            sub1_satvb_tx_count, zero_fee_tx_count, unclaimed_reward_sats,
            segwit_v0_witness_bytes, taproot_witness_bytes,
            rsk_blocks, core_dao_blocks, exsat_blocks, hathor_blocks, syscoin_blocks
        )
        SELECT
            ?1,
            COUNT(*),
            MIN(b.height),
            MAX(b.height),
            MAX(b.timestamp),
            SUM(COALESCE(e.same_tx_reuse_tx_count, 0)),
            SUM(COALESCE(e.same_tx_reuse_value, 0)),
            SUM(COALESCE(e.uncompressed_pubkey_count, 0)),
            SUM(COALESCE(e.net_p2pk_value, 0)),
            SUM(COALESCE(e.net_multisig_value, 0)),
            SUM(COALESCE(e.net_p2tr_value, 0)),
            SUM(COALESCE(e.net_p2pkh_value, 0)),
            SUM(COALESCE(e.net_p2sh_value, 0)),
            SUM(COALESCE(e.net_p2wpkh_value, 0)),
            SUM(COALESCE(e.net_p2wsh_value, 0)),
            SUM(COALESCE(e.net_p2a_value, 0)),
            SUM(COALESCE(e.net_other_value, 0)),
            SUM(COALESCE(e.timelock_height_count, 0)),
            SUM(COALESCE(e.timelock_time_count, 0)),
            SUM(COALESCE(e.csv_input_count, 0)),
            SUM(COALESCE(e.sighash_non_all_count, 0)),
            SUM(COALESCE(e.coinjoin_tx_count, 0)),
            SUM(COALESCE(e.coinjoin_value, 0)),
            SUM(COALESCE(e.dust_output_count, 0)),
            SUM(COALESCE(e.sub1_satvb_tx_count, 0)),
            SUM(COALESCE(e.zero_fee_tx_count, 0)),
            SUM(COALESCE(e.unclaimed_reward_sats, 0)),
            SUM(COALESCE(e.segwit_v0_witness_bytes, 0)),
            SUM(COALESCE(e.taproot_witness_bytes, 0)),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,RSKBLOCK,*' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,CORE,*' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,EXSAT,*' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,Hathor,*' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (',' || b.coinbase_op_return_tags || ',') GLOB '*,Syscoin,*' THEN 1 ELSE 0 END)
        FROM blocks b
        LEFT JOIN block_extended_stats e ON e.height = b.height
        WHERE b.timestamp >= ?2 AND b.timestamp <= ?3
          AND date(b.timestamp, 'unixepoch') = ?1
        HAVING COUNT(*) > 0",
        params![date_str, day_start, day_end],
    )?;
    Ok(())
}

/// Process-wide serializer for `ensure_daily_extended_stats_populated` so
/// concurrent cold-start requests wait cleanly instead of colliding on
/// `SQLITE_BUSY` with back-to-back 978k-row table rebuilds.
static DAILY_EXT_REBUILD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Populate `daily_extended_stats` if empty or missing historical coverage,
/// or incrementally refresh only lagging UTC days when behind `block_extended_stats`.
pub fn ensure_daily_extended_stats_populated(
    conn: &Connection,
) -> rusqlite::Result<bool> {
    let _guard = DAILY_EXT_REBUILD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Separate MIN and MAX queries so SQLite uses O(log N) B-tree endpoint
    // lookups (~0.5 ms) instead of scanning all 978k rows (~120 ms).
    // Fall back to `blocks` when `block_extended_stats` is empty so merged-mining
    // daily rollups still populate cleanly from `blocks.coinbase_op_return_tags`.
    let ext_max: Option<i64> = conn
        .query_row("SELECT MAX(height) FROM block_extended_stats", [], |r| {
            r.get(0)
        })
        .ok()
        .flatten()
        .or_else(|| {
            conn.query_row("SELECT MAX(height) FROM blocks", [], |r| r.get(0))
                .ok()
                .flatten()
        });
    let Some(ext_tip) = ext_max else {
        return Ok(false);
    };
    let ext_min: i64 = conn
        .query_row("SELECT MIN(height) FROM block_extended_stats", [], |r| {
            r.get::<_, Option<i64>>(0)
        })
        .ok()
        .flatten()
        .or_else(|| {
            conn.query_row("SELECT MIN(height) FROM blocks", [], |r| {
                r.get::<_, Option<i64>>(0)
            })
            .ok()
            .flatten()
        })
        .unwrap_or(0);
    let (daily_count, daily_min, daily_max, daily_block_sum): (
        i64,
        i64,
        i64,
        i64,
    ) = conn
        .query_row(
            "SELECT COUNT(*),
                    COALESCE(MIN(min_height), -1),
                    COALESCE(MAX(max_height), -1),
                    COALESCE(SUM(block_count), 0)
             FROM daily_extended_stats",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((0, -1, -1, 0));

    // A live block arriving before the initial rollup can insert only today's
    // UTC row (`daily_count > 0` and `daily_max == ext_tip`) while leaving all
    // historical days missing (`daily_min > ext_min`). Rebuild whenever the
    // table is empty, starts after `ext_min`, or has a severe interior gap.
    let needs_full_rebuild = daily_count == 0
        || daily_min > ext_min
        || (daily_max - daily_min >= 2_000
            && daily_block_sum < (daily_max - daily_min) / 2
            && conn
                .query_row(
                    "SELECT COUNT(*) FROM block_extended_stats",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                != daily_block_sum);

    if needs_full_rebuild {
        rebuild_daily_extended_stats(conn)?;
        return Ok(true);
    }
    if daily_max < ext_tip {
        // Refresh only the UTC days spanning `(daily_max..=ext_tip)` inside one
        // transaction instead of rewriting all 6,500+ historical days.
        let mut stmt = conn.prepare(
            "SELECT DISTINCT date(timestamp, 'unixepoch')
             FROM blocks WHERE height >= ?1 AND height <= ?2",
        )?;
        let dates: Vec<String> = stmt
            .query_map(params![daily_max.max(0), ext_tip], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let tx = immediate_tx(conn)?;
        for d in &dates {
            refresh_daily_extended_day(&tx, d)?;
        }
        tx.commit()?;
        return Ok(true);
    }
    Ok(false)
}

fn sum_stock_from_daily_before(
    conn: &Connection,
    before_date: &str,
) -> rusqlite::Result<super::types::ExtendedStock> {
    conn.query_row(
        "SELECT COALESCE(SUM(net_p2pk_value), 0),
                COALESCE(SUM(net_multisig_value), 0),
                COALESCE(SUM(net_p2tr_value), 0),
                COALESCE(SUM(net_p2pkh_value), 0),
                COALESCE(SUM(net_p2sh_value), 0),
                COALESCE(SUM(net_p2wpkh_value), 0),
                COALESCE(SUM(net_p2wsh_value), 0),
                COALESCE(SUM(net_p2a_value), 0),
                COALESCE(SUM(net_other_value), 0),
                COALESCE(SUM(unclaimed_reward_sats), 0)
         FROM daily_extended_stats
         WHERE date < ?1",
        params![before_date],
        |r| {
            Ok(super::types::ExtendedStock {
                p2pk_value: r.get(0)?,
                multisig_value: r.get(1)?,
                p2tr_value: r.get(2)?,
                p2pkh_value: r.get(3)?,
                p2sh_value: r.get(4)?,
                p2wpkh_value: r.get(5)?,
                p2wsh_value: r.get(6)?,
                p2a_value: r.get(7)?,
                other_value: r.get(8)?,
                unclaimed_reward_sats: r.get::<_, i64>(9)? as u64,
            })
        },
    )
}

/// Query daily extended statistics over `[from_ts, to_ts]` along with exact
/// cumulative UTXO stock strictly before the first returned UTC date.
pub fn query_extended_series_daily(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<super::types::ExtendedSeriesData> {
    let from_date = timestamp_to_date(from_ts);
    let to_date = timestamp_to_date(to_ts);
    let mut stmt = conn.prepare(
        "SELECT date, max_height, timestamp, block_count,
                same_tx_reuse_tx_count, same_tx_reuse_value, uncompressed_pubkey_count,
                net_p2pk_value, net_multisig_value, net_p2tr_value,
                net_p2pkh_value, net_p2sh_value, net_p2wpkh_value,
                net_p2wsh_value, net_p2a_value, net_other_value,
                timelock_height_count, timelock_time_count, csv_input_count, sighash_non_all_count,
                coinjoin_tx_count, coinjoin_value, dust_output_count,
                sub1_satvb_tx_count, zero_fee_tx_count, unclaimed_reward_sats,
                segwit_v0_witness_bytes, taproot_witness_bytes
         FROM daily_extended_stats
         WHERE date >= ?1 AND date <= ?2
         ORDER BY date ASC",
    )?;
    let points: Vec<super::types::ExtendedPoint> = stmt
        .query_map(params![from_date, to_date], |r| {
            Ok(super::types::ExtendedPoint {
                date: r.get(0)?,
                height: r.get::<_, i64>(1)? as u64,
                timestamp: r.get::<_, i64>(2)? as u64,
                block_count: r.get::<_, i64>(3)? as u64,
                same_tx_reuse_tx_count: r.get::<_, i64>(4)? as u64,
                same_tx_reuse_value: r.get::<_, i64>(5)? as u64,
                uncompressed_pubkey_count: r.get::<_, i64>(6)? as u64,
                net_p2pk_value: r.get(7)?,
                net_multisig_value: r.get(8)?,
                net_p2tr_value: r.get(9)?,
                net_p2pkh_value: r.get(10)?,
                net_p2sh_value: r.get(11)?,
                net_p2wpkh_value: r.get(12)?,
                net_p2wsh_value: r.get(13)?,
                net_p2a_value: r.get(14)?,
                net_other_value: r.get(15)?,
                timelock_height_count: r.get::<_, i64>(16)? as u64,
                timelock_time_count: r.get::<_, i64>(17)? as u64,
                csv_input_count: r.get::<_, i64>(18)? as u64,
                sighash_non_all_count: r.get::<_, i64>(19)? as u64,
                coinjoin_tx_count: r.get::<_, i64>(20)? as u64,
                coinjoin_value: r.get::<_, i64>(21)? as u64,
                dust_output_count: r.get::<_, i64>(22)? as u64,
                sub1_satvb_tx_count: r.get::<_, i64>(23)? as u64,
                zero_fee_tx_count: r.get::<_, i64>(24)? as u64,
                unclaimed_reward_sats: r.get::<_, i64>(25)? as u64,
                segwit_v0_witness_bytes: r.get::<_, i64>(26)? as u64,
                taproot_witness_bytes: r.get::<_, i64>(27)? as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let stock_before = match points.first() {
        Some(first) => sum_stock_from_daily_before(conn, &first.date)?,
        None => super::types::ExtendedStock::default(),
    };

    Ok(super::types::ExtendedSeriesData {
        is_daily: true,
        stock_before,
        points,
    })
}

/// Query per-block extended statistics over a contiguous height range
/// `[from_h, to_h]` (capped at `MAX_PER_BLOCK_RANGE` blocks) along with exact
/// cumulative UTXO stock strictly before `from_h`.
///
/// Queries by contiguous height rather than timestamp so out-of-order block
/// timestamps around UTC midnight never leave holes in cumulative UTXO curves.
pub fn query_extended_series_blocks(
    conn: &Connection,
    from_h: u64,
    to_h: u64,
) -> rusqlite::Result<super::types::ExtendedSeriesData> {
    let limit = (super::types::MAX_PER_BLOCK_RANGE + 1) as i64;
    let mut stmt = conn.prepare(
        "SELECT b.height, b.timestamp,
                e.same_tx_reuse_tx_count, e.same_tx_reuse_value, e.uncompressed_pubkey_count,
                e.net_p2pk_value, e.net_multisig_value, e.net_p2tr_value,
                e.net_p2pkh_value, e.net_p2sh_value, e.net_p2wpkh_value,
                e.net_p2wsh_value, e.net_p2a_value, e.net_other_value,
                e.timelock_height_count, e.timelock_time_count, e.csv_input_count, e.sighash_non_all_count,
                e.coinjoin_tx_count, e.coinjoin_value, e.dust_output_count,
                e.sub1_satvb_tx_count, e.zero_fee_tx_count, e.unclaimed_reward_sats,
                e.segwit_v0_witness_bytes, e.taproot_witness_bytes
         FROM blocks b
         JOIN block_extended_stats e ON e.height = b.height
         WHERE b.height >= ?1 AND b.height <= ?2
         ORDER BY b.height ASC
         LIMIT ?3",
    )?;
    let points: Vec<super::types::ExtendedPoint> = stmt
        .query_map(params![from_h as i64, to_h as i64, limit], |r| {
            Ok(super::types::ExtendedPoint {
                date: String::new(),
                height: r.get::<_, i64>(0)? as u64,
                timestamp: r.get::<_, i64>(1)? as u64,
                block_count: 1,
                same_tx_reuse_tx_count: r.get::<_, i64>(2)? as u64,
                same_tx_reuse_value: r.get::<_, i64>(3)? as u64,
                uncompressed_pubkey_count: r.get::<_, i64>(4)? as u64,
                net_p2pk_value: r.get(5)?,
                net_multisig_value: r.get(6)?,
                net_p2tr_value: r.get(7)?,
                net_p2pkh_value: r.get(8)?,
                net_p2sh_value: r.get(9)?,
                net_p2wpkh_value: r.get(10)?,
                net_p2wsh_value: r.get(11)?,
                net_p2a_value: r.get(12)?,
                net_other_value: r.get(13)?,
                timelock_height_count: r.get::<_, i64>(14)? as u64,
                timelock_time_count: r.get::<_, i64>(15)? as u64,
                csv_input_count: r.get::<_, i64>(16)? as u64,
                sighash_non_all_count: r.get::<_, i64>(17)? as u64,
                coinjoin_tx_count: r.get::<_, i64>(18)? as u64,
                coinjoin_value: r.get::<_, i64>(19)? as u64,
                dust_output_count: r.get::<_, i64>(20)? as u64,
                sub1_satvb_tx_count: r.get::<_, i64>(21)? as u64,
                zero_fee_tx_count: r.get::<_, i64>(22)? as u64,
                unclaimed_reward_sats: r.get::<_, i64>(23)? as u64,
                segwit_v0_witness_bytes: r.get::<_, i64>(24)? as u64,
                taproot_witness_bytes: r.get::<_, i64>(25)? as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    // Disjoint exact partition of `{height < first_height}`:
    //   Set A: daily_extended_stats strictly before `safe_date` (guaranteed height < first_height)
    //   Set B: blocks with `date >= safe_date AND height < first_height` (~1-300 rows)
    let stock_before = match points.first() {
        Some(first) if first.height > 0 => {
            // Find the earliest UTC day touched by any block >= first.height (stepping back 1 day
            // guarantees out-of-order midnight timestamps can never land in Set A).
            let safe_date =
                timestamp_to_date(first.timestamp.saturating_sub(86_400));
            let safe_ts_floor =
                chrono::NaiveDate::parse_from_str(&safe_date, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .map(|dt| dt.and_utc().timestamp())
                    .unwrap_or(0);
            // Upper timestamp bound prevents scanning idx_blocks_timestamp all
            // the way to tip (~978k rows) for historical per-block windows.
            // +86,400s comfortably covers consensus's +2h future-timestamp drift.
            let safe_ts_ceil = (first.timestamp as i64).saturating_add(86_400);
            let mut stock = sum_stock_from_daily_before(conn, &safe_date)?;
            let tail = conn.query_row(
                "SELECT COALESCE(SUM(e.net_p2pk_value), 0),
                        COALESCE(SUM(e.net_multisig_value), 0),
                        COALESCE(SUM(e.net_p2tr_value), 0),
                        COALESCE(SUM(e.net_p2pkh_value), 0),
                        COALESCE(SUM(e.net_p2sh_value), 0),
                        COALESCE(SUM(e.net_p2wpkh_value), 0),
                        COALESCE(SUM(e.net_p2wsh_value), 0),
                        COALESCE(SUM(e.net_p2a_value), 0),
                        COALESCE(SUM(e.net_other_value), 0),
                        COALESCE(SUM(e.unclaimed_reward_sats), 0)
                 FROM blocks b
                 JOIN block_extended_stats e ON e.height = b.height
                 WHERE b.timestamp >= ?1 AND b.timestamp <= ?2
                   AND date(b.timestamp, 'unixepoch') >= ?3 AND b.height < ?4",
                params![
                    safe_ts_floor,
                    safe_ts_ceil,
                    safe_date,
                    first.height as i64
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, i64>(9)? as u64,
                    ))
                },
            )?;
            stock.p2pk_value += tail.0;
            stock.multisig_value += tail.1;
            stock.p2tr_value += tail.2;
            stock.p2pkh_value += tail.3;
            stock.p2sh_value += tail.4;
            stock.p2wpkh_value += tail.5;
            stock.p2wsh_value += tail.6;
            stock.p2a_value += tail.7;
            stock.other_value += tail.8;
            stock.unclaimed_reward_sats += tail.9;
            stock
        }
        _ => super::types::ExtendedStock::default(),
    };

    Ok(super::types::ExtendedSeriesData {
        is_daily: false,
        stock_before,
        points,
    })
}

/// Query daily merged-mining commitment counts from `daily_extended_stats`.
pub fn query_merged_mining_series_daily(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<super::types::MergedMiningSeriesData> {
    let from_date = timestamp_to_date(from_ts);
    let to_date = timestamp_to_date(to_ts);
    let mut stmt = conn.prepare(
        "SELECT date, max_height, timestamp, block_count,
                rsk_blocks, core_dao_blocks, exsat_blocks, hathor_blocks, syscoin_blocks
         FROM daily_extended_stats
         WHERE date >= ?1 AND date <= ?2
         ORDER BY date ASC",
    )?;
    let points = stmt
        .query_map(params![from_date, to_date], |r| {
            Ok(super::types::MergedMiningPoint {
                date: r.get(0)?,
                height: r.get::<_, i64>(1)? as u64,
                timestamp: r.get::<_, i64>(2)? as u64,
                block_count: r.get::<_, i64>(3)? as u64,
                rsk: r.get::<_, i64>(4)? as u64,
                core_dao: r.get::<_, i64>(5)? as u64,
                exsat: r.get::<_, i64>(6)? as u64,
                hathor: r.get::<_, i64>(7)? as u64,
                syscoin: r.get::<_, i64>(8)? as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(super::types::MergedMiningSeriesData {
        is_daily: true,
        points,
    })
}

/// Query per-block merged-mining commitment flags over a contiguous height
/// range `[from_h, to_h]` from `blocks.coinbase_op_return_tags`.
pub fn query_merged_mining_series_blocks(
    conn: &Connection,
    from_h: u64,
    to_h: u64,
) -> rusqlite::Result<super::types::MergedMiningSeriesData> {
    let limit = (super::types::MAX_PER_BLOCK_RANGE + 1) as i64;
    let mut stmt = conn.prepare(
        "SELECT height, timestamp, coinbase_op_return_tags
         FROM blocks
         WHERE height >= ?1 AND height <= ?2
         ORDER BY height ASC
         LIMIT ?3",
    )?;
    let points = stmt
        .query_map(params![from_h as i64, to_h as i64, limit], |r| {
            let tags: String =
                r.get::<_, Option<String>>(2)?.unwrap_or_default();
            let has = |tok: &str| tags.split(',').any(|t| t == tok);
            Ok(super::types::MergedMiningPoint {
                date: String::new(),
                height: r.get::<_, i64>(0)? as u64,
                timestamp: r.get::<_, i64>(1)? as u64,
                block_count: 1,
                rsk: u64::from(has("RSKBLOCK")),
                core_dao: u64::from(has("CORE")),
                exsat: u64::from(has("EXSAT")),
                hathor: u64::from(has("Hathor")),
                syscoin: u64::from(has("Syscoin")),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(super::types::MergedMiningSeriesData {
        is_daily: false,
        points,
    })
}

/// Scan all 29 BIP-9 version bits across the current 2,016-block retarget window.
/// Distinguishes BIP-320 Overt ASICBoost rolling bits (13..=28) from signaling
/// bits (0..=12) so Horizon can honestly report when nothing is actively signaling.
pub fn query_horizon_bit_scan(
    conn: &Connection,
) -> rusqlite::Result<super::types::HorizonBitScan> {
    let latest_height = max_height(conn)?.unwrap_or(0);
    let period = latest_height / 2016;
    let start_height = period * 2016;
    let end_height = start_height + 2015;

    let mut stmt = conn.prepare(
        "SELECT version FROM blocks WHERE height >= ?1 AND height <= ?2",
    )?;
    let versions: Vec<i64> = stmt
        .query_map(params![start_height as i64, end_height as i64], |r| {
            r.get(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let blocks_mined = versions.len() as u64;
    let mut bit_counts = [0u64; 29];
    for v in &versions {
        // BIP-9 requires top three bits == 001 (0x2000_0000).
        let vu = *v as u32;
        if (vu & 0xE000_0000) == 0x2000_0000 {
            for (bit, slot) in bit_counts.iter_mut().enumerate() {
                if (vu & (1u32 << bit)) != 0 {
                    *slot += 1;
                }
            }
        }
    }

    let mut signaling_bits = Vec::with_capacity(13);
    let mut active_bits = Vec::new();
    for (bit_idx, &cnt) in bit_counts.iter().enumerate().take(13) {
        let pct = if blocks_mined > 0 {
            (cnt as f64 / blocks_mined as f64 * 10_000.0).round() / 100.0
        } else {
            0.0
        };
        let entry = super::types::HorizonBitEntry {
            bit: bit_idx as u32,
            signaled_count: cnt,
            signaled_pct: pct,
            is_asicboost_bit: false,
            known_proposal: None,
        };
        if pct >= 1.0 {
            active_bits.push(entry.clone());
        }
        signaling_bits.push(entry);
    }

    Ok(super::types::HorizonBitScan {
        period,
        start_height,
        end_height,
        blocks_mined,
        latest_height,
        active_bits,
        signaling_bits,
    })
}

/// Reconstruct historical soft-fork and failed-proposal activation curves
/// directly from stored `blocks` rows (grouped by 2,016-block retarget periods).
pub fn query_horizon_activation_curves(
    conn: &Connection,
) -> rusqlite::Result<Vec<super::types::HorizonActivationCurve>> {
    struct Spec {
        id: &'static str,
        name: &'static str,
        bip: &'static str,
        mechanism: &'static str,
        outcome: &'static str,
        threshold_pct: f64,
        activation_height: Option<u64>,
        activation_date: &'static str,
        start_h: u64,
        end_h: u64,
        cond_sql: &'static str,
        summary: &'static str,
    }

    const SPECS: &[Spec] = &[
        Spec {
            id: "bip34",
            name: "Block Height in Coinbase",
            bip: "BIP-34",
            mechanism: "ISM v2 (rolling 1,000-block)",
            outcome: "Activated",
            threshold_pct: 95.0,
            activation_height: Some(227_931),
            activation_date: "2013-03-25",
            start_h: 189_504,
            end_h: 231_839,
            cond_sql: "version >= 2",
            summary: "Required every coinbase scriptSig to push its block height, closing the duplicate-TXID bug exposed by blocks 91,842 and 91,880. Activated via IsSuperMajority (950 of 1,000 rolling blocks; grouped here by 2,016-block epochs for comparison).",
        },
        Spec {
            id: "bip66",
            name: "Strict DER Signatures",
            bip: "BIP-66",
            mechanism: "ISM v3 (rolling 1,000-block)",
            outcome: "Activated",
            threshold_pct: 95.0,
            activation_height: Some(363_725),
            activation_date: "2015-07-04",
            start_h: 340_704,
            end_h: 366_911,
            cond_sql: "version >= 3",
            summary: "Removed OpenSSL signature-parsing quirks by requiring strict DER encoding (IsSuperMajority 950/1,000 rolling window). A brief post-activation fork caused by non-validating miners prompted BIP-9 version bits.",
        },
        Spec {
            id: "bip65",
            name: "OP_CHECKLOCKTIMEVERIFY",
            bip: "BIP-65",
            mechanism: "ISM v4 (rolling 1,000-block)",
            outcome: "Activated",
            threshold_pct: 95.0,
            activation_height: Some(388_381),
            activation_date: "2015-12-14",
            start_h: 368_928,
            end_h: 393_119,
            cond_sql: "version >= 4",
            summary: "Added script-level absolute timelocks via IsSuperMajority (950/1,000 rolling window), preventing outputs from being spent until a chosen block height or Unix timestamp.",
        },
        Spec {
            id: "csv",
            name: "Relative Timelocks (CSV)",
            bip: "BIP-68 / 112 / 113",
            mechanism: "BIP-9 (bit 0)",
            outcome: "Activated",
            threshold_pct: 95.0,
            activation_height: Some(419_328),
            activation_date: "2016-07-04",
            start_h: 409_248,
            end_h: 423_359,
            cond_sql: "(version & -536870912) = 536870912 AND (version & 1) != 0",
            summary: "First soft fork deployed with BIP-9 version bits. Added relative locktimes and Median Time Past, locking in across three retarget periods after its May 2016 start.",
        },
        Spec {
            id: "segwit",
            name: "Segregated Witness",
            bip: "BIP-141",
            mechanism: "BIP-9 (bit 1)",
            outcome: "Activated",
            threshold_pct: 95.0,
            activation_height: Some(481_824),
            activation_date: "2017-08-24",
            start_h: 439_488,
            end_h: 485_855,
            cond_sql: "(version & -536870912) = 536870912 AND (version & 2) != 0",
            summary: "Moved witness data out of the TXID hash, fixing third-party malleability and raising the block limit to 4 million weight units after 20 retarget periods of signaling.",
        },
        Spec {
            id: "segwit2x",
            name: "SegWit2x (NYA)",
            bip: "New York Agreement",
            mechanism: "Coinbase text ('NYA')",
            outcome: "Cancelled",
            threshold_pct: 80.0,
            activation_height: None,
            activation_date: "2017-11-08",
            start_h: 467_712,
            end_h: 501_983,
            cond_sql: "coinbase_text GLOB '*NYA*'",
            summary: "Miner-signaled 2 MB base-block hard fork proposal that exceeded 80% hashpower signaling in coinbase strings but was called off before activation due to lack of user and node consensus.",
        },
        Spec {
            id: "taproot",
            name: "Taproot (Schnorr & MAST)",
            bip: "BIP-341 / 342",
            mechanism: "Speedy Trial (bit 2)",
            outcome: "Activated",
            threshold_pct: 90.0,
            activation_height: Some(709_632),
            activation_date: "2021-11-14",
            start_h: 681_408,
            end_h: 711_647,
            cond_sql: "(version & -536870912) = 536870912 AND (version & 4) != 0",
            summary: "Introduced Schnorr signatures, key-path/script-path spending (P2TR), and Tapscript. Locked in on its third retarget window (#685,440-#687,455) at 98.4% against a 90% threshold.",
        },
        Spec {
            id: "bip110",
            name: "Reduced Data Softfork",
            bip: "BIP-110",
            mechanism: "Modified BIP-9 (bit 4)",
            outcome: "Failed",
            threshold_pct: 55.0,
            activation_height: None,
            activation_date: "2026-08-08",
            start_h: 947_520,
            end_h: 965_663,
            cond_sql: "(version & -536870912) = 536870912 AND (version & 16) != 0",
            summary: "Proposed capping transaction outputs at 34 bytes via mandatory bit-4 signaling at block 961,632. Support peaked near 2.5% and enforcing nodes split onto a minority chain.",
        },
    ];

    let mut curves = Vec::with_capacity(SPECS.len());
    for spec in SPECS {
        let sql = format!(
            "SELECT (height / 2016) AS period,
                    (height / 2016) * 2016 AS start_h,
                    (height / 2016) * 2016 + 2015 AS end_h,
                    SUM(CASE WHEN {} THEN 1 ELSE 0 END) AS sig,
                    COUNT(*) AS total,
                    MAX(timestamp) AS end_ts
             FROM blocks
             WHERE height >= ?1 AND height <= ?2
             GROUP BY period
             ORDER BY period ASC",
            spec.cond_sql
        );
        let mut stmt = conn.prepare(&sql)?;
        let periods: Vec<super::types::HorizonHistoryPeriod> = stmt
            .query_map(params![spec.start_h as i64, spec.end_h as i64], |r| {
                let sig = r.get::<_, i64>(3)? as u64;
                let total = r.get::<_, i64>(4)? as u64;
                let pct = if total > 0 {
                    (sig as f64 / total as f64 * 10_000.0).round() / 100.0
                } else {
                    0.0
                };
                Ok(super::types::HorizonHistoryPeriod {
                    period: r.get::<_, i64>(0)? as u64,
                    start_height: r.get::<_, i64>(1)? as u64,
                    end_height: r.get::<_, i64>(2)? as u64,
                    signaled_count: sig,
                    total_blocks: total,
                    signaled_pct: pct,
                    end_timestamp: r.get::<_, i64>(5)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let total_signaling_blocks: u64 =
            periods.iter().map(|p| p.signaled_count).sum();
        let first_sig_idx = periods.iter().position(|p| p.signaled_count > 0);
        let lockin_idx = periods
            .iter()
            .position(|p| p.signaled_pct >= spec.threshold_pct);
        let periods_to_lockin =
            match (first_sig_idx, lockin_idx, spec.activation_height) {
                (Some(f), Some(l), Some(_)) if l >= f => {
                    Some((l - f + 1) as u64)
                }
                _ => None,
            };

        curves.push(super::types::HorizonActivationCurve {
            id: spec.id.to_string(),
            name: spec.name.to_string(),
            bip: spec.bip.to_string(),
            mechanism: spec.mechanism.to_string(),
            outcome: spec.outcome.to_string(),
            threshold_pct: spec.threshold_pct,
            activation_height: spec.activation_height,
            activation_date: spec.activation_date.to_string(),
            total_signaling_blocks,
            periods_to_lockin,
            summary: spec.summary.to_string(),
            periods,
        });
    }

    Ok(curves)
}

/// Blocks that were mined, propagated and then lost a race.
///
/// Kept in its own table and **never** mixed into `blocks`. Every chart, every
/// aggregate and the whole backfill assume one row per height; a stale block
/// shares a height with a canonical one, so putting it in `blocks` would
/// corrupt every count on the site.
///
/// The block facts are nullable because `getchaintips` reports three kinds of
/// non-active tip and only two of them have data. Measured 2026-10-18 against
/// the node: `valid-fork` and `valid-headers` both answer `getblock`, while
/// `headers-only` returns "Block not available (not fully downloaded)". Those
/// are still recorded, because the fact that a fork existed at that height is
/// itself unreconstructable once the node forgets the tip.
///
/// `first_seen` is when we recorded it, never when it was mined, and the name
/// should keep saying so.
pub fn init_stale_blocks_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS stale_blocks (
            hash            TEXT PRIMARY KEY,
            height          INTEGER NOT NULL,
            canonical_hash  TEXT,
            timestamp       INTEGER,
            tx_count        INTEGER,
            size            INTEGER,
            weight          INTEGER,
            miner           TEXT,
            total_fees      INTEGER,
            branch_len      INTEGER NOT NULL,
            chaintip_status TEXT NOT NULL,
            first_seen      INTEGER NOT NULL,
            source          TEXT NOT NULL
        );
         CREATE INDEX IF NOT EXISTS idx_stale_height ON stale_blocks(height);",
    )
}

/// Insert a stale block, keeping whichever row already has more detail.
///
/// Idempotent on `hash`, so a harvest can run as often as you like. A tip can
/// also be upgraded in place: a `headers-only` tip recorded with no facts
/// becomes a full row once the node finishes downloading it, which is why this
/// fills nulls rather than ignoring the conflict.
#[allow(clippy::too_many_arguments)]
pub fn insert_stale_block(
    conn: &Connection,
    hash: &str,
    height: u64,
    canonical_hash: Option<&str>,
    timestamp: Option<u64>,
    tx_count: Option<u64>,
    size: Option<u64>,
    weight: Option<u64>,
    miner: Option<&str>,
    total_fees: Option<u64>,
    branch_len: u64,
    chaintip_status: &str,
    first_seen: u64,
    source: &str,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO stale_blocks (hash, height, canonical_hash, timestamp,
             tx_count, size, weight, miner, total_fees, branch_len,
             chaintip_status, first_seen, source)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         ON CONFLICT(hash) DO UPDATE SET
             canonical_hash  = COALESCE(stale_blocks.canonical_hash, excluded.canonical_hash),
             timestamp       = COALESCE(stale_blocks.timestamp, excluded.timestamp),
             tx_count        = COALESCE(stale_blocks.tx_count, excluded.tx_count),
             size            = COALESCE(stale_blocks.size, excluded.size),
             weight          = COALESCE(stale_blocks.weight, excluded.weight),
             miner           = COALESCE(stale_blocks.miner, excluded.miner),
             total_fees      = COALESCE(stale_blocks.total_fees, excluded.total_fees),
             chaintip_status = excluded.chaintip_status,
             first_seen      = MIN(stale_blocks.first_seen, excluded.first_seen)",
        params![
            hash,
            height,
            canonical_hash,
            timestamp,
            tx_count,
            size,
            weight,
            miner,
            total_fees,
            branch_len,
            chaintip_status,
            first_seen,
            source
        ],
    )
}

/// Create the reorgs table to log detected chain reorganizations.
pub fn init_reorgs_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS reorgs (
            height          INTEGER NOT NULL,
            stale_hash      TEXT NOT NULL,
            canonical_hash  TEXT NOT NULL,
            detected_at     INTEGER NOT NULL,
            PRIMARY KEY (height, stale_hash)
        );",
    )
}

/// Log a detected reorg (stale block replaced by canonical block).
pub fn insert_reorg(
    conn: &Connection,
    height: u64,
    stale_hash: &str,
    canonical_hash: &str,
) -> rusqlite::Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    conn.execute(
        "INSERT OR IGNORE INTO reorgs (height, stale_hash, canonical_hash, detected_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![height, stale_hash, canonical_hash, now],
    )?;
    Ok(())
}

/// Bucket counts for block weight fullness distribution (10 buckets: 0-10% .. 90-100%).
/// Computed server-side so ALL range doesn't send 940k rows to the client.
pub fn query_fullness_histogram(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Vec<(String, u64)>> {
    let labels = [
        "0-10%", "10-20%", "20-30%", "30-40%", "40-50%", "50-60%", "60-70%",
        "70-80%", "80-90%", "90-100%",
    ];
    let mut result = [0u64; 10];
    let full_chain = from_ts == 0 && to_ts >= i64::MAX as u64;
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, u64>(1)?))
    };
    if full_chain {
        let mut stmt = conn.prepare(
            "SELECT CAST(CASE
                WHEN weight * 100.0 / 4000000.0 >= 100 THEN 9
                ELSE weight * 100.0 / 4000000.0 / 10
             END AS INT) AS bucket, COUNT(*)
             FROM blocks
             GROUP BY bucket
             ORDER BY bucket ASC",
        )?;
        let rows = stmt.query_map([], map_row)?;
        for (bucket, count) in rows.flatten() {
            let idx = (bucket as usize).min(9);
            result[idx] = count;
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT CAST(CASE
                WHEN weight * 100.0 / 4000000.0 >= 100 THEN 9
                ELSE weight * 100.0 / 4000000.0 / 10
             END AS INT) AS bucket, COUNT(*)
             FROM blocks
             WHERE timestamp >= ?1 AND timestamp <= ?2
             GROUP BY bucket
             ORDER BY bucket ASC",
        )?;
        let rows = stmt.query_map(params![from_ts, to_ts], map_row)?;
        for (bucket, count) in rows.flatten() {
            let idx = (bucket as usize).min(9);
            result[idx] = count;
        }
    }
    Ok(labels
        .iter()
        .zip(result.iter())
        .map(|(l, c)| (l.to_string(), *c))
        .collect())
}

/// Bucket counts for inter-block time distribution (61 buckets: 0-1min .. 59-60min, 60+).
/// Uses LAG window function so the entire computation runs in SQL.
pub fn query_block_time_histogram(
    conn: &Connection,
    from_ts: u64,
    to_ts: u64,
) -> rusqlite::Result<Vec<(String, u64)>> {
    let mut labels: Vec<String> =
        (0..60).map(|i| format!("{}-{}", i, i + 1)).collect();
    labels.push("60+".to_string());
    let mut result = vec![0u64; 61];
    let full_chain = from_ts == 0 && to_ts >= i64::MAX as u64;
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, u64>(1)?))
    };
    if full_chain {
        let mut stmt = conn.prepare(
            "WITH intervals AS (
                SELECT timestamp - LAG(timestamp) OVER (ORDER BY height) AS gap
                FROM blocks
            )
            SELECT CAST(CASE
                WHEN gap IS NULL THEN -1
                WHEN gap / 60 >= 60 THEN 60
                ELSE gap / 60
            END AS INT) AS bucket, COUNT(*)
            FROM intervals
            WHERE gap IS NOT NULL AND gap >= 0
            GROUP BY bucket
            ORDER BY bucket ASC",
        )?;
        let rows = stmt.query_map([], map_row)?;
        for (bucket, count) in rows.flatten() {
            if bucket >= 0 {
                let idx = (bucket as usize).min(60);
                result[idx] = count;
            }
        }
    } else {
        let clamped_to = to_ts.min(i64::MAX as u64);
        let mut stmt = conn.prepare(
            "WITH intervals AS (
                SELECT timestamp - LAG(timestamp) OVER (ORDER BY height) AS gap
                FROM blocks
                WHERE timestamp >= ?1 AND timestamp <= ?2
            )
            SELECT CAST(CASE
                WHEN gap IS NULL THEN -1
                WHEN gap / 60 >= 60 THEN 60
                ELSE gap / 60
            END AS INT) AS bucket, COUNT(*)
            FROM intervals
            WHERE gap IS NOT NULL AND gap >= 0
            GROUP BY bucket
            ORDER BY bucket ASC",
        )?;
        let rows = stmt.query_map(params![from_ts, clamped_to], map_row)?;
        for (bucket, count) in rows.flatten() {
            if bucket >= 0 {
                let idx = (bucket as usize).min(60);
                result[idx] = count;
            }
        }
    }
    Ok(labels.into_iter().zip(result).collect())
}

/// Re-classify recent blocks still labeled `"Unknown"` using the current
/// `pools_v2.json` registry and each block's stored `coinbase_text` and
/// `coinbase_payout_address`. Runs locally against SQLite with zero RPC calls
/// so newly added pools (like 2Miners) self-heal on startup without a backfill.
pub fn reattribute_unknown_miners(
    conn: &Connection,
    min_height: u64,
) -> rusqlite::Result<usize> {
    let mut stmt = conn.prepare(
        "SELECT height, coinbase_text, coinbase_payout_address
         FROM blocks
         WHERE height >= ?1 AND miner = 'Unknown'",
    )?;
    let updates: Vec<(String, i64)> = stmt
        .query_map(params![min_height as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1).unwrap_or_default(),
                row.get::<_, String>(2).unwrap_or_default(),
            ))
        })?
        .filter_map(|r| r.ok())
        .filter_map(|(height, text, addr)| {
            let addrs: Vec<&str> = if addr.is_empty() {
                Vec::new()
            } else {
                vec![addr.as_str()]
            };
            let identified = super::classifier::identify_miner_from_bytes(
                text.as_bytes(),
                &addrs,
            );
            if identified != "Unknown" {
                Some((identified, height))
            } else {
                None
            }
        })
        .collect();
    drop(stmt);

    if updates.is_empty() {
        return Ok(0);
    }

    let tx = immediate_tx(conn)?;
    {
        let mut upd =
            tx.prepare("UPDATE blocks SET miner = ?1 WHERE height = ?2")?;
        for (miner, height) in &updates {
            upd.execute(params![miner, height])?;
        }
    }
    tx.commit()?;
    Ok(updates.len())
}

/// Fetch a compact page of confirmed blocks strictly below `before_height`
/// (descending order) for lazy horizontal scrolling on `/observatory` Readings.
/// Uses the primary-key index on `blocks(height)` (<0.1 ms).
pub fn query_readings_blocks_before(
    conn: &Connection,
    before_height: u64,
    limit: u32,
) -> rusqlite::Result<Vec<super::types::ReadingsBlock>> {
    use super::types::ReadingsBlock;
    let clamped = i64::from(limit.clamp(1, 24));
    let mut stmt = conn.prepare(
        "SELECT height, timestamp, miner, tx_count, total_fees, weight
         FROM blocks
         WHERE height < ?1
         ORDER BY height DESC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![before_height as i64, clamped], |row| {
            Ok(ReadingsBlock {
                height: row.get::<_, i64>(0)? as u64,
                timestamp: row.get::<_, i64>(1)? as u64,
                miner: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                tx_count: row.get::<_, i64>(3)? as u64,
                total_fees: row.get::<_, i64>(4)? as u64,
                weight: row.get::<_, i64>(5)? as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Build the unified snapshot for `/observatory` (Readings) in one SQLite pass:
/// recent 12 blocks, retarget epoch anchor timestamps, rolling 24h chain rollup,
/// live key-exposed UTXO stock, 4 recent high-signal notables, Horizon status,
/// and current UTC day Almanac counts.
pub fn query_readings_snapshot(
    conn: &Connection,
) -> rusqlite::Result<super::types::ReadingsSnapshot> {
    use super::types::{
        NotableTxInfo, Readings24h, ReadingsBlock, ReadingsSnapshot,
    };

    // 1. Most recent 12 confirmed blocks (primary-key DESC scan) so even wide
    //    monitors have immediate scroll depth before the first lazy-load batch.
    let mut blk_stmt = conn.prepare(
        "SELECT height, timestamp, miner, tx_count, total_fees, weight
         FROM blocks
         ORDER BY height DESC
         LIMIT 12",
    )?;
    let recent_blocks: Vec<ReadingsBlock> = blk_stmt
        .query_map([], |row| {
            Ok(ReadingsBlock {
                height: row.get::<_, i64>(0)? as u64,
                timestamp: row.get::<_, i64>(1)? as u64,
                miner: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                tx_count: row.get::<_, i64>(3)? as u64,
                total_fees: row.get::<_, i64>(4)? as u64,
                weight: row.get::<_, i64>(5)? as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let Some(tip) = recent_blocks.first() else {
        return Ok(ReadingsSnapshot::default());
    };
    let tip_height = tip.height;
    let tip_timestamp = tip.timestamp;

    // 2. Retarget epoch start timestamps & exact last-retarget difficulty delta (PK lookups)
    let period_start_height = (tip_height / 2016) * 2016;
    let period_start_ts =
        query_block_timestamp(conn, period_start_height)?.unwrap_or(0);
    let prev_period_start_ts = if period_start_height >= 2016 {
        query_block_timestamp(conn, period_start_height - 2016)?.unwrap_or(0)
    } else {
        0
    };
    let last_retarget_pct = if period_start_height >= 2016 {
        let curr_diff: Option<f64> = conn
            .query_row(
                "SELECT difficulty FROM blocks WHERE height = ?1",
                params![period_start_height as i64],
                |r| r.get(0),
            )
            .ok();
        let prev_diff: Option<f64> = conn
            .query_row(
                "SELECT difficulty FROM blocks WHERE height = ?1",
                params![(period_start_height - 1) as i64],
                |r| r.get(0),
            )
            .ok();
        match (curr_diff, prev_diff) {
            (Some(c), Some(p)) if c > 0.0 && p > 0.0 => {
                Some((c / p - 1.0) * 100.0)
            }
            _ => None,
        }
    } else {
        None
    };

    // 3. Rolling 24-hour chain rollup (indexed on blocks.timestamp)
    struct Rollup24hRow {
        block_count: u64,
        tx_count: u64,
        total_fees_sats: u64,
        avg_weight: f64,
        median_fee_rate: f64,
        segwit_spends: u64,
        rbf_count: u64,
        taproot_outputs: u64,
        op_return_count: u64,
        runes_count: u64,
        inscription_count: u64,
        min_h: u64,
        max_h: u64,
    }
    let day_ago = tip_timestamp.saturating_sub(86_400);
    let r24 = conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(tx_count), 0),
                COALESCE(SUM(total_fees), 0),
                COALESCE(AVG(weight), 0.0),
                COALESCE(AVG(weighted_median_fee_rate) FILTER (WHERE tx_count > 1), 0.0),
                COALESCE(SUM(segwit_spend_count), 0),
                COALESCE(SUM(rbf_count), 0),
                COALESCE(SUM(p2tr_count), 0),
                COALESCE(SUM(op_return_count), 0),
                COALESCE(SUM(runes_count), 0),
                COALESCE(SUM(inscription_count), 0),
                COALESCE(MIN(height), 0),
                COALESCE(MAX(height), 0)
         FROM blocks
         WHERE timestamp >= ?1 AND timestamp <= ?2",
        params![day_ago as i64, tip_timestamp as i64],
        |row| {
            Ok(Rollup24hRow {
                block_count: row.get::<_, i64>(0)? as u64,
                tx_count: row.get::<_, i64>(1)? as u64,
                total_fees_sats: row.get::<_, i64>(2)? as u64,
                avg_weight: row.get::<_, f64>(3)?,
                median_fee_rate: row.get::<_, f64>(4)?,
                segwit_spends: row.get::<_, i64>(5)? as u64,
                rbf_count: row.get::<_, i64>(6)? as u64,
                taproot_outputs: row.get::<_, i64>(7)? as u64,
                op_return_count: row.get::<_, i64>(8)? as u64,
                runes_count: row.get::<_, i64>(9)? as u64,
                inscription_count: row.get::<_, i64>(10)? as u64,
                min_h: row.get::<_, i64>(11)? as u64,
                max_h: row.get::<_, i64>(12)? as u64,
            })
        },
    )?;

    let total_subsidy_sats = if r24.block_count == 0 {
        0
    } else if r24.min_h / 210_000 == r24.max_h / 210_000 {
        r24.block_count
            .saturating_mul(super::classifier::block_subsidy(r24.max_h))
    } else {
        (r24.min_h..=r24.max_h)
            .map(super::classifier::block_subsidy)
            .sum()
    };

    let user_txs = r24.tx_count.saturating_sub(r24.block_count);
    let segwit_pct = if user_txs > 0 {
        (r24.segwit_spends as f64 / user_txs as f64 * 100.0).min(100.0)
    } else {
        0.0
    };
    let rbf_pct = if user_txs > 0 {
        (r24.rbf_count as f64 / user_txs as f64 * 100.0).min(100.0)
    } else {
        0.0
    };
    let avg_weight_pct =
        (r24.avg_weight / 4_000_000.0 * 100.0).clamp(0.0, 100.0);

    let mut pool_stmt = conn.prepare(
        "SELECT CASE WHEN miner IS NULL OR miner = '' THEN 'Unknown' ELSE miner END AS m,
                COUNT(*) AS c
         FROM blocks
         WHERE timestamp >= ?1 AND timestamp <= ?2
         GROUP BY m
         ORDER BY c DESC, m ASC
         LIMIT 3",
    )?;
    let top_pools: Vec<(String, u64)> = pool_stmt
        .query_map(params![day_ago as i64, tip_timestamp as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let pulse_24h = Readings24h {
        block_count: r24.block_count,
        tx_count: r24.tx_count,
        total_fees_sats: r24.total_fees_sats,
        total_subsidy_sats,
        avg_weight_pct,
        median_fee_rate: r24.median_fee_rate,
        segwit_pct,
        rbf_pct,
        taproot_outputs: r24.taproot_outputs,
        op_return_count: r24.op_return_count,
        runes_count: r24.runes_count,
        inscription_count: r24.inscription_count,
        top_pools,
    };

    // 4. Live key-exposed UTXO stock (daily_extended_stats cumulative sum,
    //    falling back to Core dumptxoutset baseline if table is empty).
    let live_exposed: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(net_p2pk_value), 0)
                  + COALESCE(SUM(net_multisig_value), 0)
                  + COALESCE(SUM(net_p2tr_value), 0)
             FROM daily_extended_stats",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let exposed_sats = if live_exposed > 0 {
        live_exposed as u64
    } else {
        super::charts::utxo_snapshot_data::exposed_sats() as u64
    };

    // 5. Recent high-signal notable transactions (up to 4, skipping routine
    //    consolidations unless no high-signal entries exist).
    //
    //    IMPORTANT: Do NOT write `WHERE notable_type IN (...) ORDER BY first_seen DESC LIMIT 4`!
    //    SQLite picks `idx_notable_type` and builds a TEMP B-TREE across millions of rows (~1.5s+).
    //    Instead, pull the top 4 from each of the 6 dedicated partial indexes on
    //    `(first_seen DESC) WHERE (flags & bit) != 0` — at most 24 index entries total (<1ms)
    //    even on a 5M+ row table or during a streak of routine consolidations.
    let high_signal_sql = format!(
        "SELECT {NOTABLE_SELECT_COLS}
         FROM (
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 1)  != 0 ORDER BY first_seen DESC LIMIT 4)
             UNION ALL
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 2)  != 0 ORDER BY first_seen DESC LIMIT 4)
             UNION ALL
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 8)  != 0 ORDER BY first_seen DESC LIMIT 4)
             UNION ALL
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 16) != 0 ORDER BY first_seen DESC LIMIT 4)
             UNION ALL
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 64) != 0 ORDER BY first_seen DESC LIMIT 4)
             UNION ALL
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 1048576) != 0 ORDER BY first_seen DESC LIMIT 4)
             UNION ALL
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 2097152) != 0 ORDER BY first_seen DESC LIMIT 4)
             UNION ALL
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 4194304) != 0 ORDER BY first_seen DESC LIMIT 4)
             UNION ALL
             SELECT * FROM (SELECT {NOTABLE_SELECT_COLS} FROM notable_txs WHERE (flags & 67108864) != 0 ORDER BY first_seen DESC LIMIT 4)
         )
         GROUP BY txid
         ORDER BY first_seen DESC
         LIMIT 4"
    );
    let mut nt_stmt = conn.prepare(&high_signal_sql)?;
    let mut notable_rows: Vec<NotableTx> = nt_stmt
        .query_map([], notable_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if notable_rows.is_empty() {
        let fallback_sql = format!(
            "SELECT {NOTABLE_SELECT_COLS}
             FROM notable_txs
             WHERE (flags & ~32) != 0
             ORDER BY first_seen DESC
             LIMIT 4"
        );
        let mut fb_stmt = conn.prepare(&fallback_sql)?;
        notable_rows = fb_stmt
            .query_map([], notable_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    }
    let recent_notables: Vec<NotableTxInfo> =
        notable_rows.into_iter().map(NotableTxInfo::from).collect();

    // 6. Horizon summary: active BIP-9 version bits + BIP-54 coinbase compatibility
    let bit_scan = query_horizon_bit_scan(conn)?;
    let horizon_active_bits = bit_scan.active_bits.len() as u32;
    let (bip54_compatible, bip54_total): (u64, u64) = conn.query_row(
        "SELECT COALESCE(SUM(CASE WHEN coinbase_locktime = height - 1 AND coinbase_sequence != 4294967295 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM blocks
         WHERE height >= ?1",
        params![period_start_height as i64],
        |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64)),
    )?;

    // 7. Current UTC day Almanac hook (anchored to tip UTC day)
    let (
        almanac_date_label,
        almanac_today_blocks,
        almanac_today_txs,
        almanac_years,
    ) = if let Some(dt) =
        chrono::DateTime::from_timestamp(tip_timestamp as i64, 0)
    {
        let label = dt.format("%b %-d").to_string();
        let md_like = dt.format("%%-%m-%d").to_string();
        let day_start = dt
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .map(|ndt| ndt.and_utc().timestamp() as u64)
            .unwrap_or(day_ago);
        let (today_blocks, today_txs): (u64, u64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(tx_count), 0)
                 FROM blocks
                 WHERE timestamp >= ?1 AND timestamp < ?2",
            params![day_start as i64, (day_start + 86_400) as i64],
            |row| {
                Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64))
            },
        )?;
        let distinct_years: u64 = conn
            .query_row(
                "SELECT COUNT(DISTINCT substr(day, 1, 4))
                     FROM daily_blocks
                     WHERE day LIKE ?1",
                params![md_like],
                |row| row.get::<_, i64>(0).map(|v| v as u64),
            )
            .unwrap_or(0)
            .max(u64::from(today_blocks > 0));
        (label, today_blocks, today_txs, distinct_years)
    } else {
        (String::new(), 0, 0, 0)
    };

    Ok(ReadingsSnapshot {
        tip_height,
        tip_timestamp,
        recent_blocks,
        period_start_height,
        period_start_ts,
        prev_period_start_ts,
        last_retarget_pct,
        pulse_24h,
        exposed_sats,
        recent_notables,
        horizon_active_bits,
        bip54_compatible,
        bip54_total,
        almanac_date_label,
        almanac_today_blocks,
        almanac_today_txs,
        almanac_years,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn
    }

    /// This file, read back, so the column-order guard below checks the real
    /// statements rather than a copy of them that can drift.
    const SELF_SRC: &str = include_str!("db.rs");

    /// Two struct fields are not named after their column. Listed explicitly
    /// so the guard cannot be "fixed" by loosening it: anything not in here
    /// must match exactly.
    const FIELD_TO_COLUMN: &[(&str, &str)] =
        &[("time", "timestamp"), ("n_tx", "tx_count"), ("date", "day")];

    fn column_for(field: &str) -> &str {
        FIELD_TO_COLUMN
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, c)| *c)
            .unwrap_or(field)
    }

    /// The source of one function, from its signature to its closing brace.
    fn fn_body<'a>(src: &'a str, sig: &str) -> &'a str {
        let start = src
            .find(sig)
            .unwrap_or_else(|| panic!("{sig} not found in db.rs"));
        let rest = &src[start..];
        &rest[..rest.find("\n}\n").unwrap_or(rest.len())]
    }

    /// Comma-separated column names between two markers, ignoring layout.
    fn columns_between(body: &str, from: &str, to: &str) -> Vec<String> {
        let s = body.find(from).expect("start marker");
        let e = body[s..].find(to).expect("end marker") + s;
        // Strip `--` comments before anything else. The daily reader
        // documents its appended columns inline, and those lines were being
        // counted as columns, which shifted every index after them and made
        // the function look misbound in four places. A comment containing a
        // paren would also have truncated the list below.
        let decommented: String = body[s + from.len()..e]
            .lines()
            .map(|l| l.split("--").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join(" ");
        let mut seg = decommented.as_str();
        // The INSERT wraps its list in parentheses; a SELECT does not.
        if let Some((_, after)) = seg.split_once('(') {
            seg = after;
        }
        seg.split(',')
            .map(|c| c.trim().trim_end_matches(')').trim().to_string())
            .filter(|c| !c.is_empty())
            .collect()
    }

    /// `block.<field>` bindings inside a `params!` list, in order.
    fn params_fields(body: &str) -> Vec<String> {
        let s = body.find("params![").expect("params! list");
        body[s..]
            .lines()
            .map_while(|l| {
                let t = l.trim();
                if t.starts_with("])") || t == "]" {
                    return None;
                }
                Some(t)
            })
            .filter_map(|t| t.strip_prefix("block."))
            .map(|f| f.trim_end_matches(',').to_string())
            .collect()
    }

    /// Columns of an `UPDATE ... SET col = ?n` clause, ordered by `n`.
    ///
    /// Its own parser because the SET form names each column beside its own
    /// placeholder rather than listing them all up front.
    fn update_set_columns(body: &str) -> Vec<String> {
        let s = body.find("SET ").expect("SET clause");
        let e = body[s..].find(" WHERE ").expect("WHERE clause") + s;
        let mut pairs: Vec<(usize, String)> = body[s + 4..e]
            .split(',')
            .filter_map(|a| {
                let (col, ph) = a.split_once('=')?;
                let idx = ph.trim().trim_start_matches('?').parse().ok()?;
                Some((idx, col.trim().to_string()))
            })
            .collect();
        pairs.sort_by_key(|(i, _)| *i);
        pairs.into_iter().map(|(_, c)| c).collect()
    }

    /// `field: row.get(N)` bindings, as (field, index) pairs.
    fn row_get_fields(body: &str) -> Vec<(String, usize)> {
        // Normalised rather than read line by line, because the daily readers
        // bind through `row.get::<_, Option<f64>>(51)?` and rustfmt splits
        // that across three lines. The old line-based form saw neither shape,
        // so it reported 40 bindings for a 54-column select and those two
        // functions sat outside this guard entirely.
        let flat = body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace(" .", ".");
        let mut out = Vec::new();
        for (i, _) in flat.match_indices("row.get") {
            let Some(colon) = flat[..i].rfind(':') else {
                continue;
            };
            let field: String = flat[..colon]
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect::<Vec<char>>()
                .into_iter()
                .rev()
                .collect();
            if field.is_empty() {
                continue;
            }
            // The first paren after the token, which is the index whether or
            // not a turbofish sits between. Bounded so a malformed binding
            // cannot silently pair with a paren far down the function.
            let after = &flat[i + "row.get".len()..];
            let Some(open) = after.find('(').filter(|o| *o < 40) else {
                continue;
            };
            let digits: String = after[open + 1..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(idx) = digits.parse() {
                out.push((field, idx));
            }
        }
        out
    }

    /// The daily reader returns what the rollup stores, read through Rust.
    ///
    /// `wide_statements_bind_each_column_to_its_own_field` pairs columns to
    /// bindings by reading the source, which is a strong check and still a
    /// check on text. This one observes a value coming out of
    /// `query_daily_aggregates_fast` and compares it to the same day computed
    /// straight from `blocks`.
    ///
    /// Written because `avg_brc20_bytes` was added by hand at an index I
    /// verified by counting columns, which is the kind of verification that
    /// feels like evidence and is not.
    ///
    /// Ignored: needs the real database.
    #[test]
    #[ignore]
    fn the_daily_reader_returns_what_the_rollup_stores() {
        let conn = Connection::open_with_flags(
            "bitcoin_stats.db",
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("bitcoin_stats.db in the working directory");

        // A day late enough to carry BRC-20 activity, read both ways.
        let (day, from_ts, to_ts): (String, u64, u64) = conn
            .query_row(
                "SELECT date(timestamp,'unixepoch'),
                        MIN(timestamp), MAX(timestamp)
                 FROM blocks
                 GROUP BY date(timestamp,'unixepoch')
                 HAVING AVG(brc20_bytes) > 0
                 ORDER BY 1 DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("a day with BRC-20 bytes");

        let rows = query_daily_aggregates_fast(&conn, from_ts, to_ts)
            .expect("the fast reader");
        let got = rows
            .iter()
            .find(|r| r.date == day)
            .unwrap_or_else(|| panic!("{day} missing from the fast reader"));

        let (want_brc20, want_insc, want_blocks): (f64, f64, u64) = conn
            .query_row(
                "SELECT AVG(brc20_bytes), AVG(inscription_bytes), COUNT(*)
                 FROM blocks WHERE date(timestamp,'unixepoch') = ?1",
                rusqlite::params![day],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("the same day from blocks");

        assert_eq!(got.block_count, want_blocks, "{day}: block count");
        assert!(
            (got.avg_brc20_bytes - want_brc20).abs() < 0.001,
            "{day}: avg_brc20_bytes read {} but blocks say {want_brc20}. A \
             slipped index reads a neighbouring column, which is wrong data \
             rather than an error.",
            got.avg_brc20_bytes
        );
        // A neighbour, so the test fails if the two columns were swapped
        // rather than passing because both happened to be plausible.
        assert!(
            (got.avg_inscription_bytes - want_insc).abs() < 0.001,
            "{day}: avg_inscription_bytes read {} but blocks say {want_insc}",
            got.avg_inscription_bytes
        );
        assert!(
            want_brc20 > 0.0 && (want_brc20 - want_insc).abs() > 0.001,
            "the chosen day must have BRC-20 bytes and must not have them \
             equal to inscription bytes, or a swap would pass"
        );
    }

    /// The binding parser must see both shapes, or widening its reach is a
    /// no-op that reads as coverage.
    #[test]
    fn the_binding_parser_reads_turbofish_and_wrapped_bindings() {
        let got = row_get_fields(
            "height: row.get(0)?,
             avg_p2a_count: row.get::<_, Option<f64>>(50)?.unwrap_or(0.0),
             avg_coinbase_output_count: row
                 .get::<_, Option<f64>>(51)?
                 .unwrap_or(0.0),",
        );
        assert_eq!(
            got,
            vec![
                ("height".to_string(), 0),
                ("avg_p2a_count".to_string(), 50),
                ("avg_coinbase_output_count".to_string(), 51),
            ],
            "a shape this parser cannot see is a column nothing checks"
        );
    }

    /// Split on commas that are not inside parentheses.
    ///
    /// The rollup's day expression is `date(datetime(timestamp, 'unixepoch'))`,
    /// which carries a comma of its own, so a plain split would cut it in half
    /// and shift every column after it.
    fn split_top_level(s: &str) -> Vec<String> {
        let (mut out, mut depth, mut cur) = (Vec::new(), 0usize, String::new());
        for ch in s.chars() {
            match ch {
                '(' => {
                    depth += 1;
                    cur.push(ch);
                }
                ')' => {
                    depth = depth.saturating_sub(1);
                    cur.push(ch);
                }
                ',' if depth == 0 => {
                    out.push(cur.trim().to_string());
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
        if !cur.trim().is_empty() {
            out.push(cur.trim().to_string());
        }
        out.retain(|c| !c.is_empty());
        out
    }

    /// The target columns and the SELECT expressions of one
    /// `INSERT ... SELECT` into `daily_blocks`, in order.
    fn daily_rollup_parts(
        src: &str,
        marker: &str,
    ) -> (Vec<String>, Vec<String>) {
        let at = src
            .find(marker)
            .unwrap_or_else(|| panic!("{marker} not found in db.rs"));
        let seg = &src[at..];
        let t = seg
            .find("INTO daily_blocks")
            .expect("INTO daily_blocks target");
        let sel = seg.find("SELECT").expect("SELECT");
        let end = seg.find("FROM blocks").expect("FROM blocks");

        let cols = split_top_level(
            seg[t..sel].split_once('(').expect("column list").1,
        )
        .into_iter()
        .map(|c| c.trim_end_matches(')').trim().to_string())
        .collect();
        let exprs = split_top_level(&seg[sel + "SELECT".len()..end])
            .into_iter()
            .map(|e| e.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        (cols, exprs)
    }

    /// Why one rollup column cannot be filled by the expression beside it.
    ///
    /// The naming carries the aggregation: an `avg_` column must come from
    /// `AVG` and a `total_` column from `SUM`. The inner name may be the stem
    /// or the whole column, because three source columns already carry
    /// `total_` themselves (`total_fees`, `total_output_value`,
    /// `total_input_value`).
    fn rollup_problem(col: &str, expr: &str) -> Option<String> {
        match col {
            // Computed by the rebuild, bound as `?1` by the per-day refresh.
            "day" => {
                return (expr != "?1" && !expr.starts_with("date("))
                    .then(|| format!("`day` is filled from `{expr}`"))
            }
            "block_count" => {
                return (expr != "COUNT(*)")
                    .then(|| format!("`block_count` is filled from `{expr}`"))
            }
            // Derived from height rather than summed from a column, because
            // there is no `subsidy` column: the schedule is consensus, and
            // `daily_blocks` has no height for a caller to derive it from.
            // Uses integer right-shift by halving era (matching Bitcoin Core's
            // `GetBlockSubsidy` across all 33+ halvings, never capping at era 4).
            "total_subsidy" => {
                let required =
                    ["210000", ">= 64", "5000000000 >> (height / 210000)"];
                let missing: Vec<&str> = required
                    .iter()
                    .copied()
                    .filter(|h| !expr.contains(h))
                    .collect();
                return (!expr.starts_with("SUM(CASE WHEN height")
                    || !missing.is_empty())
                .then(|| {
                    format!(
                        "`total_subsidy` must sum the consensus halving shift by \
                             height; `{expr}` is missing {missing:?}"
                    )
                });
            }
            _ => {}
        }
        let (agg, stem) = if let Some(s) = col.strip_prefix("avg_") {
            ("AVG", s)
        } else if let Some(s) = col.strip_prefix("total_") {
            ("SUM", s)
        } else {
            return Some(format!(
                "`{col}` has neither an `avg_` nor a `total_` prefix, so the \
                 aggregation it wants cannot be read off its name"
            ));
        };
        // Unwrap `COALESCE(AVG(x) FILTER (WHERE tx_count > 1), 0.0)` while
        // still asserting exact aggregation function and source column name.
        let unwrapped = expr
            .strip_prefix("COALESCE(")
            .and_then(|r| r.strip_suffix(", 0.0)"))
            .map(|r| r.trim())
            .unwrap_or(expr);
        let unwrapped = unwrapped
            .strip_suffix(" FILTER (WHERE tx_count > 1)")
            .unwrap_or(unwrapped);
        let inner = unwrapped
            .strip_prefix(agg)
            .and_then(|r| r.strip_prefix('('))
            .and_then(|r| r.strip_suffix(')'));
        match inner {
            None => Some(format!(
                "`{col}` names {agg}, but is filled from `{expr}`"
            )),
            Some(x) if x != stem && x != col => Some(format!(
                "`{col}` is filled from {agg}(`{x}`), expected `{stem}`"
            )),
            Some(_) => None,
        }
    }

    /// Every wide statement binds columns to fields **by position**, so
    /// transposing two same-typed entries is silent.
    ///
    /// `insert_blocks` binds 60 columns through a flat `params!` tuple, and
    /// the two widest readers map 55 columns through `row.get(N)`. Nothing
    /// else in this suite would notice a swap, because the fixtures are almost
    /// entirely zeros and any two zero fields are interchangeable. On the
    /// write path that corrupts the database permanently, and no read-side fix
    /// recovers it: it needs a re-ingest.
    ///
    /// **A round-trip test cannot close this.** If the writer puts field A
    /// into column B and the reader reads column B back into field A, the
    /// round trip is self-consistent and passes, while every other consumer of
    /// that column gets the wrong number. So this checks the correspondence in
    /// the source directly, which also names the offending pair instead of
    /// reporting that some value came back wrong.
    ///
    /// **A parse failure has to fail the test rather than pass it vacuously**,
    /// which is what the count assertions are for: these parsers are
    /// line-based, so reflowing a statement leaves them matching nothing.
    ///
    /// Mutation-tested when written, because a guard nobody has watched fail
    /// is a guard nobody should trust. Four planted faults, all caught:
    /// swapping `inscription_fees` with `runes_fees` in `insert_blocks`, the
    /// same swap in `update_block_extras`, swapping two `row.get` indices in
    /// `query_blocks`, and collapsing a `params!` list onto one line, which
    /// trips the count assertion rather than passing empty.
    ///
    /// What this does **not** cover: a wrong cast, a struct/schema type
    /// mismatch, or a semantically wrong value computed upstream. Position is
    /// the silent failure; those are not.
    /// The raw writer omits exactly the nine fee-derived columns.
    ///
    /// Two wide statements now write the same table, and they must differ in
    /// precisely one way. A column added to the full statement and forgotten
    /// in the raw one would simply never be swept, which is the stranded
    /// column defect that cost a 14-hour pass; a fee column leaking into the
    /// raw one would zero ~970,000 rows of correct data.
    ///
    /// Derived from the two statements rather than listing their columns, so
    /// it moves when they do.
    #[test]
    fn the_raw_writer_omits_exactly_the_fee_columns() {
        const FEE_DERIVED: &[&str] = &[
            "median_fee",
            "median_fee_rate",
            "fee_rate_p10",
            "fee_rate_p90",
            "fee_rate_p25",
            "fee_rate_p75",
            "max_tx_fee",
            "inscription_fees",
            "runes_fees",
            "protocol_overlap_fees",
            "weighted_fee_rate_p10",
            "weighted_fee_rate_p25",
            "weighted_median_fee_rate",
            "weighted_fee_rate_p75",
            "weighted_fee_rate_p90",
        ];

        let full = update_set_columns(fn_body(
            SELF_SRC,
            "pub fn update_block_extras(",
        ));
        let raw = update_set_columns(fn_body(
            SELF_SRC,
            "pub fn update_block_extras_raw(",
        ));
        assert!(
            full.len() > 60 && raw.len() > 50,
            "parsed {} full and {} raw columns; the parser broke",
            full.len(),
            raw.len()
        );

        let missing: Vec<&String> =
            full.iter().filter(|c| !raw.contains(c)).collect();
        let mut want: Vec<&str> = FEE_DERIVED.to_vec();
        let mut got: Vec<&str> = missing.iter().map(|s| s.as_str()).collect();
        want.sort_unstable();
        got.sort_unstable();
        assert_eq!(
            got, want,
            "the raw writer must omit the fee-derived columns and nothing \
             else. A column here that is not a fee column will never be \
             swept; a fee column absent from this list will be zeroed."
        );

        let extra: Vec<&String> =
            raw.iter().filter(|c| !full.contains(c)).collect();
        assert!(
            extra.is_empty(),
            "the raw writer sets columns the full one does not: {extra:?}"
        );
    }

    /// The extremes reader takes one snapshot for both of its passes.
    ///
    /// It finds each maximum, then looks up the block holding it. Without a
    /// transaction those are two snapshots, and a sweep committing between
    /// them makes an existing block read back as value 0, height 0. Static
    /// rather than concurrent because the failure needs a write landing in a
    /// specific microsecond; what can be held cheaply is that the
    /// transaction is still there.
    #[test]
    fn the_extremes_reader_reads_one_snapshot() {
        let body = fn_body(SELF_SRC, "pub fn query_extremes_with_heights(");
        assert!(
            body.contains("unchecked_transaction"),
            "query_extremes_with_heights no longer opens a transaction, so \
             its two passes can straddle a sweep commit and report an \
             existing block as value 0, height 0"
        );
        let tx_at = body.find("unchecked_transaction").unwrap();
        let first_query = body.find("query_row").unwrap_or(usize::MAX);
        assert!(
            tx_at < first_query,
            "the transaction must open before the first read, or the first \
             pass is outside it"
        );
    }

    #[test]
    fn wide_statements_bind_each_column_to_its_own_field() {
        let mut problems = Vec::new();

        // ---- write path -------------------------------------------------
        let body = fn_body(SELF_SRC, "pub fn insert_blocks_in_conn(");
        let cols = columns_between(body, "INTO blocks", "VALUES");
        let fields = params_fields(body);

        assert_eq!(
            cols.len(),
            84,
            "parsed {} columns for the block insert, expected 84. The parser \
             broke, which must not read as a pass.",
            cols.len()
        );
        assert_eq!(
            fields.len(),
            83,
            "parsed {} block.* params, expected 83 (the 84th column, \
             backfill_version, is bound to a constant). The parser broke.",
            fields.len()
        );

        for (i, (col, field)) in cols.iter().zip(&fields).enumerate() {
            if column_for(field) != col {
                problems.push(format!(
                    "insert_blocks ?{}: column `{col}` is bound to \
                     `block.{field}`",
                    i + 1
                ));
            }
        }
        if cols[fields.len()] != "backfill_version" {
            problems.push(format!(
                "insert_blocks: last column is `{}`, expected \
                 `backfill_version`",
                cols[fields.len()]
            ));
        }

        // ---- the backfill's write path ------------------------------------
        // Separate from the insert and just as wide. This is what a
        // BACKFILL_VERSION sweep rewrites ~966k rows through, so a
        // transposition here is the expensive one.
        let body = fn_body(SELF_SRC, "pub fn update_block_extras(");
        let cols = update_set_columns(body);
        let fields = params_fields(body);

        assert_eq!(
            cols.len(),
            77,
            "parsed {} SET columns for the extras update, expected 77. The \
             parser broke, which must not read as a pass.",
            cols.len()
        );
        assert_eq!(
            fields.len(),
            78,
            "parsed {} block.* params for the extras update, expected 78: 76 \
             in the SET, plus `block.height` and `block.hash` for the WHERE, \
             with BACKFILL_VERSION bound to the 77th column. The parser broke.",
            fields.len()
        );

        // All but the last pair up. The last SET column is backfill_version,
        // bound to a constant, which shifts `block.height` into the final param
        // slot where it serves the WHERE clause instead. Both are asserted
        // by name below.
        //
        // Derived from `cols.len()` rather than hardcoded. It was `take(52)`,
        // and when the statement grew to 63 columns on 2026-10-11 the guard
        // kept passing while silently checking none of the ten new ones. A
        // bound that does not move with the thing it bounds is the same
        // defect as a sample that exercises nothing.
        let paired = cols.len().saturating_sub(1);
        for (i, (col, field)) in
            cols.iter().zip(&fields).take(paired).enumerate()
        {
            if column_for(field) != col {
                problems.push(format!(
                    "update_block_extras ?{}: column `{col}` is bound to \
                     `block.{field}`",
                    i + 1
                ));
            }
        }
        if cols.last().map(String::as_str) != Some("backfill_version") {
            problems.push(format!(
                "update_block_extras: last SET column is `{:?}`, expected \
                 `backfill_version`",
                cols.last()
            ));
        }
        if fields.last().map(String::as_str) != Some("hash") {
            problems.push(format!(
                "update_block_extras: last param is `block.{:?}`, expected \
                 `block.hash`: the WHERE matches height AND hash so a reorg \
                 cannot graft stale-fork data onto a canonical row",
                fields.last()
            ));
        }

        // ---- the sweep's writer ------------------------------------------
        // Added 2026-10-11 after a dry run hit InvalidParameterCount(58, 57)
        // on this statement. The omission guard beside this one compares
        // column *names* and cannot see a binding count, so the sweep would
        // have failed on its first batch after a 14-hour build-up.
        let body = fn_body(SELF_SRC, "pub fn update_block_extras_raw(");
        let cols = update_set_columns(body);
        let fields = params_fields(body);
        assert_eq!(
            cols.len(),
            62,
            "parsed {} SET columns for the raw writer, expected 62. The \
             parser broke, which must not read as a pass.",
            cols.len()
        );
        assert_eq!(
            fields.len(),
            63,
            "parsed {} block.* params for the raw writer, expected 63: 61 in \
             the SET, plus `block.height` and `block.hash` for the WHERE, \
             with BACKFILL_VERSION bound to the 62nd column. The parser broke.",
            fields.len()
        );
        let paired = cols.len().saturating_sub(1);
        for (i, (col, field)) in
            cols.iter().zip(&fields).take(paired).enumerate()
        {
            if column_for(field) != col {
                problems.push(format!(
                    "update_block_extras_raw ?{}: column `{col}` is bound to \
                     `block.{field}`",
                    i + 1
                ));
            }
        }
        if fields.last().map(String::as_str) != Some("hash") {
            problems.push(format!(
                "update_block_extras_raw: last param is `block.{:?}`, \
                 expected `block.hash`: the WHERE matches height AND hash so \
                 a reorg cannot graft stale-fork data onto a canonical row",
                fields.last()
            ));
        }

        // ---- read paths ---------------------------------------------------
        //
        // `query_daily_aggregates_fast` reads the rollup rather than `blocks`,
        // so it needs its own terminator. It was outside this guard until
        // 2026-10-24, which is how `avg_brc20_bytes` came to be bound by hand
        // at an index nothing checked: every chart above MAX_PER_BLOCK_RANGE
        // reads through here, so a slipped index is wrong data on every long
        // range rather than a crash.
        for (sig, min_cols, from) in [
            ("pub fn query_blocks(", 55, "FROM blocks"),
            ("pub fn query_blocks_by_ts(", 55, "FROM blocks"),
            ("pub fn query_block_by_height(", 27, "FROM blocks"),
            (
                "pub fn query_daily_aggregates_fast(",
                50,
                "FROM daily_blocks",
            ),
        ] {
            let body = fn_body(SELF_SRC, sig);
            let cols = columns_between(body, "\"SELECT", from);
            let binds = row_get_fields(body);

            assert!(
                cols.len() >= min_cols,
                "{sig}: parsed {} columns, expected at least {min_cols}. The \
                 parser broke, which must not read as a pass.",
                cols.len()
            );
            // **Equality, not a floor.** A floor let a parser that could not
            // see wrapped bindings report 51 of 54 and still pass, which is
            // how the daily readers went unguarded. Every selected column
            // must be read by exactly one binding, or the index of every
            // column after the gap is a guess.
            assert_eq!(
                cols.len(),
                binds.len(),
                "{sig}: {} columns selected but {} bindings read them",
                cols.len(),
                binds.len()
            );

            for (field, idx) in binds {
                match cols.get(idx) {
                    None => problems.push(format!(
                        "{sig}{field}: row.get({idx}) is past the end of a \
                         {}-column select",
                        cols.len()
                    )),
                    Some(col) if column_for(&field) != col => {
                        problems.push(format!(
                            "{sig}row.get({idx}) reads column `{col}` into \
                             field `{field}`"
                        ));
                    }
                    Some(_) => {}
                }
            }
        }

        assert!(
            problems.is_empty(),
            "a wide statement binds a column to the wrong field. This is the \
             silent corruption case, so fix the statement rather than the \
             test:\n  {}",
            problems.join("\n  ")
        );
    }

    /// Test helper: insert a minimal mempool tx with the given txid, fee, vsize,
    /// value, and timestamp. All other fields use sensible defaults. Tests that
    /// need to set specific notable_type/value_usd/etc. should call insert_mempool_tx
    /// directly with a full MempoolTxInsert struct.
    fn insert_test_tx(
        conn: &Connection,
        txid: &str,
        fee: u64,
        vsize: u32,
        value: u64,
        first_seen: u64,
    ) {
        insert_mempool_tx(
            conn,
            &MempoolTxInsert {
                txid,
                fee,
                vsize,
                value,
                first_seen,
                ..Default::default()
            },
        )
        .unwrap();
    }

    /// A date window has to resolve to the heights that are actually inside
    /// it, at both ends.
    ///
    /// Written against fixed dates rather than against the implementation: the
    /// April 2024 window must return the April blocks and nothing else. The
    /// bug this replaces divided the window's duration by 600 and counted back
    /// from the tip, which returns a correctly sized window in the wrong
    /// period, and no assertion about a length would have caught it.
    #[test]
    fn a_date_window_resolves_to_the_heights_inside_it() {
        let conn = setup_db();
        let mk = |h: u64, ts: u64| {
            conn.execute(
                "INSERT INTO blocks (height, hash, timestamp, tx_count, size,
                 weight, difficulty) VALUES (?1,?2,?3,1,0,0,1.0)",
                rusqlite::params![h as i64, format!("h{h}"), ts as i64],
            )
            .unwrap();
        };
        // 2024-03-31, three in 2024-04, then 2024-05-02.
        mk(100, 1711843200);
        mk(101, 1711929600);
        mk(102, 1711940000);
        mk(103, 1714435200);
        mk(104, 1714608000);

        // The whole of April 2024.
        assert_eq!(
            query_height_range_for_window(&conn, 1711929600, 1714521599)
                .unwrap(),
            Some((101, 103)),
            "the window's own blocks, not the most recent three"
        );

        // A single block's timestamp at both ends is a window of one.
        assert_eq!(
            query_height_range_for_window(&conn, 1711940000, 1711940000)
                .unwrap(),
            Some((102, 102))
        );

        // Before the first block and after the last: real answers, and the
        // caller must not substitute the tip for either.
        assert_eq!(
            query_height_range_for_window(&conn, 0, 1_000_000).unwrap(),
            None
        );
        assert_eq!(
            query_height_range_for_window(&conn, 1_900_000_000, 2_000_000_000)
                .unwrap(),
            None
        );
    }

    /// A retarget window has to carry the epoch before it, and nothing from
    /// further back.
    ///
    /// The Difficulty Adjustment chart needs the predecessor to have a
    /// percentage at all, which is why the query reaches one retarget behind
    /// the window. Reaching further would draw bars on days the range is not
    /// showing; reaching no further would lose the first bar in every window,
    /// which is the boundary defect this replaced.
    #[test]
    fn a_retarget_window_reaches_back_exactly_one_epoch() {
        let conn = setup_db();
        let mk = |h: u64, ts: u64, d: f64| {
            conn.execute(
                "INSERT INTO blocks (height, hash, timestamp, tx_count, size,
                 weight, difficulty) VALUES (?1,?2,?3,1,0,0,?4)",
                rusqlite::params![h as i64, format!("h{h}"), ts as i64, d],
            )
            .unwrap();
        };
        // Five retarget blocks two weeks apart, plus ordinary blocks
        // between them that must never be returned. 1,000,000 is a Monday in
        // 1970 arithmetic; only the ordering matters here.
        const FORTNIGHT: u64 = 14 * 86_400;
        for i in 0..5u64 {
            mk(i * 2016, 1_000_000 + i * FORTNIGHT, 100.0 + i as f64);
            mk(
                i * 2016 + 7,
                1_000_000 + i * FORTNIGHT + 4_000,
                100.0 + i as f64,
            );
        }

        let heights = |from: u64, to: u64| -> Vec<u64> {
            query_retargets_for_window(&conn, from, to)
                .unwrap()
                .into_iter()
                .map(|r| r.height)
                .collect()
        };

        // A window around the third retarget: it comes back with the second
        // as its denominator, and the first is not included.
        let third = 1_000_000 + 2 * FORTNIGHT;
        assert_eq!(
            heights(third - 86_400, third + 86_400),
            vec![2016, 4032],
            "one retarget behind the window, no further"
        );

        // A window starting before the chain starts has no predecessor, and
        // the first retarget is then the first row rather than a missing one.
        assert_eq!(heights(0, third), vec![0, 2016, 4032]);

        // Nothing after the window's end, however far past the last retarget
        // it runs.
        assert_eq!(heights(third, 9_999_999_999), vec![2016, 4032, 6048, 8064]);

        // Values come from the retarget block itself, not from a neighbour.
        let rows = query_retargets_for_window(&conn, third, third).unwrap();
        let last = rows.last().expect("a retarget");
        assert_eq!(last.height, 4032);
        assert_eq!(last.timestamp, third);
        assert!((last.difficulty - 102.0).abs() < 1e-9);
    }

    /// The block detail modal reads fields off this endpoint's response, and
    /// every one of them has to be in it.
    ///
    /// This is the check that was missing when `assets/js/stats.js` was moved
    /// from `taproot_spend_count` to `p2tr_count`. The chart builders use a
    /// different DTO that does have `p2tr_count`, and a Rust test against them
    /// passed; the modal's endpoint returns `FullBlockRow`, which did not, so
    /// `b.p2tr_count.toLocaleString()` threw and the modal never opened.
    /// Evaluating the module's top level does not exercise a callback, so that
    /// passed too.
    ///
    /// Reading the field list out of the JavaScript rather than restating it
    /// here is the point: a new `b.something` in the modal fails this test
    /// until the endpoint sends it.
    #[test]
    fn the_block_detail_response_carries_every_field_the_modal_reads() {
        let row = FullBlockRow {
            height: 840_655,
            hash: "a".repeat(64),
            timestamp: 1_713_962_889,
            tx_count: 186,
            size: 1_400_000,
            weight: 3_900_000,
            difficulty: 8.8e13,
            op_return_count: 3,
            op_return_bytes: 120,
            runes_count: 1,
            runes_bytes: 40,
            data_carrier_count: 2,
            data_carrier_bytes: 80,
            inscription_count: 5,
            inscription_bytes: 2_048,
            inscription_envelope_bytes: 3_048,
            version: 0x2000_0000,
            total_fees: 12_345_678,
            median_fee: 2_000,
            median_fee_rate: 7.5,
            coinbase_locktime: 0,
            coinbase_sequence: 0xffff_ffff,
            miner: "F2Pool".to_string(),
            segwit_spend_count: 120,
            taproot_spend_count: 22_367,
            p2tr_count: 22_367,
            input_count: 327,
            output_count: 22_679,
            weighted_median_fee_rate: 8.2,
            brc20_count: 2,
            counterparty_count: 1,
            counterparty_bytes: 40,
            stamps_count: 1,
            omni_count: 0,
            omni_bytes: 0,
        };
        let json = serde_json::to_value(&row).expect("serialisable");
        let obj = json.as_object().expect("an object");

        // Every `b.<field>` the shipped JavaScript reads, taken from the file
        // rather than restated here so the two cannot drift.
        //
        // Scanning the whole file is correct rather than lazy: `b` is bound
        // exactly once, in the `.then` of the block-detail fetch, so every
        // `b.<field>` in the module belongs to this response.
        let js = include_str!("../../assets/js/stats.js");
        let mut wanted: Vec<String> = Vec::new();
        for part in js.split("b.").skip(1) {
            let name: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            // `error` is the endpoint's failure branch; `landmarks` is attached
            // by `api::get_block_detail` from `HALL_OF_FAME` (verified in
            // `api_integration_tests::block_detail_returns_inserted_block`).
            if name.is_empty()
                || name == "error"
                || name == "landmarks"
                || wanted.contains(&name)
            {
                continue;
            }
            wanted.push(name);
        }
        assert!(
            wanted.len() > 20,
            "only found {wanted:?}; the scan has stopped matching and this \
             test is no longer checking anything"
        );

        let missing: Vec<&String> = wanted
            .iter()
            .filter(|f| !obj.contains_key(f.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "the modal reads {missing:?} off the block detail response and \
             FullBlockRow does not serialise them, so those rows are either \
             skipped by a guard or throw on a method call"
        );
    }

    #[test]
    fn test_mempool_insert_and_query() {
        let conn = setup_db();
        insert_test_tx(&conn, "abc123", 500, 200, 1_000_000, 1700000000);

        let txs = query_recent_mempool_txs(&conn, 0, 100).unwrap();
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0].txid, "abc123");
        assert_eq!(txs[0].fee, 500);
        assert_eq!(txs[0].vsize, 200);
        assert_eq!(txs[0].value, 1_000_000);
        assert_eq!(txs[0].first_seen, 1700000000);
    }

    #[test]
    fn test_mempool_insert_duplicate_ignored() {
        let conn = setup_db();
        insert_test_tx(&conn, "dup_tx", 100, 150, 500_000, 1700000000);
        insert_test_tx(&conn, "dup_tx", 200, 250, 600_000, 1700000001);

        let count: u64 = conn
            .query_row("SELECT COUNT(*) FROM mempool_txs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);

        // Original values preserved (INSERT OR IGNORE)
        let txs = query_recent_mempool_txs(&conn, 0, 100).unwrap();
        assert_eq!(txs[0].fee, 100);
    }

    #[test]
    fn test_mempool_confirm() {
        let mut conn = setup_db();
        insert_test_tx(&conn, "tx1", 100, 150, 500_000, 1700000000);
        insert_test_tx(&conn, "tx2", 200, 250, 600_000, 1700000001);
        insert_test_tx(&conn, "tx3", 300, 350, 700_000, 1700000002);

        let txids = vec!["tx1".to_string(), "tx2".to_string()];
        let (confirmed, fees) = confirm_heartbeat_txs(
            &mut conn,
            &txids,
            "block",
            800_000,
            1700001000,
            || true,
        )
        .unwrap();
        assert_eq!(confirmed, 2);
        assert_eq!(fees, 300); // tx1=100 + tx2=200

        // Verify confirmed_height is set
        let height: Option<u64> = conn
            .query_row(
                "SELECT confirmed_height FROM mempool_txs WHERE txid = 'tx1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(height, Some(800_000));
    }

    #[test]
    fn test_mempool_query_unconfirmed_only() {
        let mut conn = setup_db();
        insert_test_tx(&conn, "tx1", 100, 150, 500_000, 1700000000);
        insert_test_tx(&conn, "tx2", 200, 250, 600_000, 1700000001);
        insert_test_tx(&conn, "tx3", 300, 350, 700_000, 1700000002);

        // Confirm tx1
        confirm_heartbeat_txs(
            &mut conn,
            &["tx1".to_string()],
            "block",
            800_000,
            1700001000,
            || true,
        )
        .unwrap();

        // query_recent_mempool_txs only returns unconfirmed
        let txs = query_recent_mempool_txs(&conn, 0, 100).unwrap();
        assert_eq!(txs.len(), 2);
        let txids: Vec<&str> = txs.iter().map(|t| t.txid.as_str()).collect();
        assert!(txids.contains(&"tx2"));
        assert!(txids.contains(&"tx3"));
        assert!(!txids.contains(&"tx1"));
    }

    #[test]
    fn test_mempool_prune() {
        let conn = setup_db();
        // Old tx (timestamp 1000)
        insert_test_tx(&conn, "old_tx", 100, 150, 500_000, 1000);
        // Recent tx (timestamp 2000)
        insert_test_tx(&conn, "new_tx", 200, 250, 600_000, 2000);

        // Prune anything older than 1500
        let pruned = prune_mempool_txs(&conn, 1500).unwrap();
        assert_eq!(pruned, 1);

        let txs = query_recent_mempool_txs(&conn, 0, 100).unwrap();
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0].txid, "new_tx");
    }

    #[test]
    fn test_mempool_query_unconfirmed_txids() {
        let mut conn = setup_db();
        insert_test_tx(&conn, "tx1", 100, 150, 500_000, 1700000000);
        insert_test_tx(&conn, "tx2", 200, 250, 600_000, 1700000001);
        insert_test_tx(&conn, "tx3", 300, 350, 700_000, 1700000002);

        // Confirm tx2
        confirm_heartbeat_txs(
            &mut conn,
            &["tx2".to_string()],
            "block",
            800_000,
            1700001000,
            || true,
        )
        .unwrap();

        let unconfirmed = query_unconfirmed_txids(&conn, 100).unwrap();
        assert_eq!(unconfirmed.len(), 2);
        assert!(unconfirmed.contains(&"tx1".to_string()));
        assert!(unconfirmed.contains(&"tx3".to_string()));
        assert!(!unconfirmed.contains(&"tx2".to_string()));
    }

    #[test]
    fn test_insert_missing_mempool_txs() {
        let conn = setup_db();
        // tx1 already in the table (simulates a tx ZMQ did capture).
        insert_test_tx(&conn, "tx1", 100, 150, 500_000, 1700000000);

        // Node's mempool (getrawmempool verbose) has tx1, tx2, tx3, tx2 and tx3
        // are the ones ZMQ missed.
        let entries = vec![
            crate::stats::rpc::VerboseMempoolEntry {
                txid: "tx1".to_string(),
                fee: 100,
                vsize: 150,
                weight: 600,
                time: 1700000000,
                is_rbf: false,
                is_segwit: true,
                is_package: false,
                is_1p1c: false,
                is_cpfp: false,
                is_chain: false,
                depends: Vec::new(),
            },
            crate::stats::rpc::VerboseMempoolEntry {
                txid: "tx2".to_string(),
                fee: 200,
                vsize: 250,
                weight: 1000,
                time: 1700000500,
                is_rbf: true,
                is_segwit: true,
                is_package: true,
                is_1p1c: false,
                is_cpfp: false,
                is_chain: false,
                depends: Vec::new(),
            },
            crate::stats::rpc::VerboseMempoolEntry {
                txid: "tx3".to_string(),
                fee: 300,
                vsize: 350,
                weight: 1400,
                time: 0,
                is_rbf: false,
                is_segwit: false,
                is_package: false,
                is_1p1c: false,
                is_cpfp: false,
                is_chain: false,
                depends: Vec::new(),
            },
        ];
        let inserted =
            insert_missing_mempool_txs(&conn, &entries, 1700009999, 5000)
                .unwrap();
        assert_eq!(inserted, 2); // only the two missing txs, tx1 skipped

        let unconfirmed = query_unconfirmed_txids(&conn, 100).unwrap();
        assert_eq!(unconfirmed.len(), 3);
        assert!(unconfirmed.contains(&"tx2".to_string()));
        assert!(unconfirmed.contains(&"tx3".to_string()));

        // tx2 keeps its real Core admission time; tx3 (time == 0) falls back to fallback_first_seen.
        let rows = query_recent_mempool_txs(&conn, 0, 100).unwrap();
        assert_eq!(
            rows.iter().find(|r| r.txid == "tx2").unwrap().first_seen,
            1700000500
        );
        assert_eq!(
            rows.iter().find(|r| r.txid == "tx3").unwrap().first_seen,
            1700009999
        );

        // Idempotent: a second pass with the same node set inserts nothing.
        let again =
            insert_missing_mempool_txs(&conn, &entries, 1700009999, 5000)
                .unwrap();
        assert_eq!(again, 0);

        // Cap is respected: only max_insert new rows per call.
        let big: Vec<crate::stats::rpc::VerboseMempoolEntry> = (0..10)
            .map(|i| crate::stats::rpc::VerboseMempoolEntry {
                txid: format!("new{i}"),
                fee: 10,
                vsize: 20,
                weight: 80,
                time: 1700000100 + i,
                is_rbf: false,
                is_segwit: true,
                is_package: false,
                is_1p1c: false,
                is_cpfp: false,
                is_chain: false,
                depends: Vec::new(),
            })
            .collect();
        let capped =
            insert_missing_mempool_txs(&conn, &big, 1700009999, 4).unwrap();
        assert_eq!(capped, 4);
    }

    #[test]
    fn test_mempool_insert_notable_fields() {
        // Verify the struct-based API supports notable fields via Default spread
        let conn = setup_db();
        insert_mempool_tx(
            &conn,
            &MempoolTxInsert {
                txid: "whale_tx",
                fee: 1000,
                vsize: 200,
                value: 100_000_000_000, // 1000 BTC
                first_seen: 1700000000,
                notable_type: Some("whale"),
                value_usd: Some(5_000_000.0),
                input_count: 5,
                output_count: 2,
                ..Default::default()
            },
        )
        .unwrap();

        let txs = query_recent_mempool_txs(&conn, 0, 100).unwrap();
        assert_eq!(txs[0].notable_type.as_deref(), Some("whale"));
        assert_eq!(txs[0].value_usd, Some(5_000_000.0));
        assert_eq!(txs[0].input_count, 5);
        assert_eq!(txs[0].output_count, 2);
    }

    /// Helper: insert a minimal test block with key fields.
    fn insert_test_block(
        conn: &Connection,
        height: u64,
        timestamp: u64,
        weight: u64,
        tx_count: u64,
        total_fees: u64,
    ) {
        let size = weight / 4;
        conn.execute(
            "INSERT OR REPLACE INTO blocks (
                height, hash, timestamp, tx_count, size, weight, difficulty,
                op_return_count, op_return_bytes, runes_count, runes_bytes,
                data_carrier_count, data_carrier_bytes,
                total_fees, median_fee_rate, segwit_spend_count, taproot_spend_count,
                input_count, output_count, total_output_value, total_input_value
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, 1.0,
                0, 0, 0, 0, 0, 0,
                ?7, 1.0, ?8, 0, ?9, ?10, 50000000, 50100000
            )",
            rusqlite::params![
                height as i64,
                format!("hash_{}", height),
                timestamp as i64,
                tx_count as i64,
                size as i64,
                weight as i64,
                total_fees as i64,
                (tx_count / 2) as i64,
                (tx_count * 2) as i64,
                (tx_count * 3) as i64,
            ],
        ).unwrap();
    }

    #[test]
    fn test_timestamp_to_date() {
        assert_eq!(timestamp_to_date(0), "1970-01-01");
        assert_eq!(timestamp_to_date(1231006505), "2009-01-03"); // genesis block
        assert_eq!(timestamp_to_date(1713571200), "2024-04-20"); // 4th halving
    }

    // -----------------------------------------------------------------------
    // daily_blocks rollup integrity
    // -----------------------------------------------------------------------

    fn daily_row(conn: &Connection, day: &str) -> Option<(u64, f64)> {
        conn.query_row(
            "SELECT block_count, avg_size FROM daily_blocks WHERE day = ?1",
            rusqlite::params![day],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap()
    }

    #[test]
    fn day_start_snaps_to_utc_midnight() {
        // 2024-04-20 12:00:00 UTC -> 2024-04-20 00:00:00 UTC
        assert_eq!(day_start(1713614400), 1713571200);
        // Already midnight: unchanged (idempotent)
        assert_eq!(day_start(1713571200), 1713571200);
        // One second before midnight belongs to the previous day
        assert_eq!(timestamp_to_date(day_start(1713571199)), "2024-04-19");
    }

    #[test]
    fn refresh_daily_day_aggregates_only_that_day() {
        let conn = setup_db();
        // Two blocks on 2024-04-20, one on 2024-04-21.
        insert_test_block(&conn, 1, 1713571200, 2_000_000, 100, 1000);
        insert_test_block(&conn, 2, 1713600000, 4_000_000, 200, 2000);
        insert_test_block(&conn, 3, 1713657600, 1_000_000, 50, 500);

        refresh_daily_day(&conn, 1713571200).unwrap();

        let (count, avg_size) = daily_row(&conn, "2024-04-20").unwrap();
        assert_eq!(count, 2, "only the two blocks on 04-20");
        // sizes are weight/4: 500,000 and 1,000,000 -> mean 750,000
        assert_eq!(avg_size, 750_000.0);
        assert!(
            daily_row(&conn, "2024-04-21").is_none(),
            "refreshing one day must not write another"
        );
    }

    #[test]
    fn refresh_daily_day_writes_no_row_for_an_empty_day() {
        let conn = setup_db();
        // No blocks at all. The aggregate-without-GROUP-BY would otherwise
        // yield one row with a NULL day and a zero count, and `day` is the PK.
        refresh_daily_day(&conn, 1713571200).unwrap();
        let rows: u64 = conn
            .query_row("SELECT COUNT(*) FROM daily_blocks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    /// The bug that produced 50 wrong `block_count` values in production: a
    /// block mined at 23:59 and ingested after midnight was rolled into the
    /// ingesting day rather than the day it was mined, leaving the previous
    /// day permanently short. Keying on the block's own timestamp fixes it.
    #[test]
    fn insert_across_utc_midnight_rolls_up_both_days() {
        let conn = setup_db();
        let block = |height: u64, time: u64| Block {
            height,
            hash: format!("hash_{height}"),
            time,
            n_tx: 10,
            size: 500_000,
            weight: 2_000_000,
            ..Default::default()
        };

        // 2024-04-20 23:59:00 and 2024-04-21 00:01:00, inserted together.
        insert_blocks(&conn, &[block(1, 1713657540), block(2, 1713657660)])
            .unwrap();

        assert_eq!(
            daily_row(&conn, "2024-04-20").map(|(c, _)| c),
            Some(1),
            "the 23:59 block belongs to the day it was mined"
        );
        assert_eq!(
            daily_row(&conn, "2024-04-21").map(|(c, _)| c),
            Some(1),
            "the 00:01 block belongs to the following day"
        );
        assert_eq!(daily_blocks_missing_days(&conn).unwrap(), 0);
    }

    /// A migration that adds a column must populate it.
    ///
    /// `DEFAULT 0` is not a value, it is the absence of one, and the only
    /// thing that turned the four script-type value columns into real
    /// numbers was a human remembering to run the repair bin. Value Exposed
    /// by Construction defaults to ALL, which reads the daily rollup, so a
    /// deploy without the rebuild would have published a chart reading 0%
    /// exposed for the whole of history.
    ///
    /// Proved against a copy of the production database on 2026-11-16:
    /// columns absent, migration run, 6,522 days rebuilt in 5.7 seconds.
    #[test]
    fn adding_the_value_columns_also_fills_them() {
        let conn = setup_db();
        insert_test_block(&conn, 1, 1713571200, 2_000_000, 100, 1000);
        insert_test_block(&conn, 2, 1713600000, 4_000_000, 200, 2000);
        refresh_daily_day(&conn, 1713571200).unwrap();

        // `setup_db` has already migrated, so put the table back the way a
        // droplet that has never seen this release would have it.
        conn.execute_batch(
            "ALTER TABLE daily_blocks DROP COLUMN total_p2pk_value;
             ALTER TABLE daily_blocks DROP COLUMN total_p2tr_value;
             ALTER TABLE daily_blocks DROP COLUMN total_multisig_value;
             ALTER TABLE daily_blocks DROP COLUMN total_subsidy;",
        )
        .expect("drop the columns this release adds");

        init_schema(&conn).expect("re-run the migration");

        let subsidy: i64 = conn
            .query_row(
                "SELECT total_subsidy FROM daily_blocks WHERE day = '2024-04-20'",
                [],
                |r| r.get(0),
            )
            .expect("the day survived the migration");
        assert!(
            subsidy > 0,
            "the migration added total_subsidy and left it at DEFAULT 0, so \
             every daily-mode share divides by a denominator missing the \
             block reward"
        );
    }

    #[test]
    fn batch_insert_refreshes_each_day_once() {
        let conn = setup_db();
        // 5 blocks spread over 2 days -> 2 distinct day refreshes, not 5.
        let ts: Vec<u64> = vec![
            1713571200, 1713600000, 1713620000, // 04-20
            1713657600, 1713660000, // 04-21
        ];
        assert_eq!(
            refresh_daily_blocks_for_timestamps(&conn, ts.clone()).unwrap(),
            2
        );
    }

    #[test]
    fn force_rebuild_repairs_a_stale_row() {
        let conn = setup_db();
        insert_test_block(&conn, 1, 1713571200, 2_000_000, 100, 1000);
        insert_test_block(&conn, 2, 1713600000, 4_000_000, 200, 2000);
        refresh_daily_day(&conn, 1713571200).unwrap();

        // Simulate the drift: a day row that predates a later ALTER TABLE and
        // still carries the DEFAULT 0 the migration wrote.
        conn.execute(
            "UPDATE daily_blocks SET avg_size = 0, block_count = 0 WHERE day = '2024-04-20'",
            [],
        )
        .unwrap();
        assert_eq!(daily_row(&conn, "2024-04-20"), Some((0, 0.0)));

        // The startup rebuild refuses to touch a non-empty table...
        rebuild_all_daily_blocks(&conn).unwrap();
        assert_eq!(
            daily_row(&conn, "2024-04-20"),
            Some((0, 0.0)),
            "rebuild_all_daily_blocks must stay a first-run-only guard"
        );

        // ...the maintenance path repairs it.
        rebuild_daily_blocks_force(&conn).unwrap();
        assert_eq!(daily_row(&conn, "2024-04-20"), Some((2, 750_000.0)));
    }

    #[test]
    fn missing_days_probe_counts_unrolled_days() {
        let conn = setup_db();
        insert_test_block(&conn, 1, 1713571200, 2_000_000, 100, 1000);
        insert_test_block(&conn, 2, 1713657600, 2_000_000, 100, 1000);
        // Nothing rolled up yet: both days are missing.
        assert_eq!(daily_blocks_missing_days(&conn).unwrap(), 2);

        refresh_daily_day(&conn, 1713571200).unwrap();
        assert_eq!(daily_blocks_missing_days(&conn).unwrap(), 1);

        refresh_daily_day(&conn, 1713657600).unwrap();
        assert_eq!(daily_blocks_missing_days(&conn).unwrap(), 0);
    }

    #[test]
    fn input_value_is_derived_from_outputs_plus_fees() {
        let conn = setup_db();
        // Rows as they exist today: a real block with outputs and fees, and an
        // empty (coinbase-only) block.
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, tx_count, size, weight,
             difficulty, total_output_value, total_fees, total_input_value)
             VALUES (1,'h1',1700000000,10,0,0,1.0,500000000,1000000,0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, tx_count, size, weight,
             difficulty, total_output_value, total_fees, total_input_value)
             VALUES (2,'h2',1700000600,1,0,0,1.0,0,0,0)",
            [],
        )
        .unwrap();

        assert_eq!(derive_missing_input_values(&conn).unwrap(), 1);

        let get = |h: u64| -> u64 {
            conn.query_row(
                "SELECT total_input_value FROM blocks WHERE height = ?1",
                rusqlite::params![h],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(get(1), 501_000_000, "outputs 5 BTC + fees 0.01 BTC");
        assert_eq!(get(2), 0, "an empty block really has no input value");

        // Idempotent by construction: the WHERE clause is the defect itself,
        // so a repaired row no longer matches and a restart cannot
        // double-apply or overwrite real data.
        assert_eq!(derive_missing_input_values(&conn).unwrap(), 0);
        assert_eq!(get(1), 501_000_000);
    }

    /// The repair must fix a row that arrives zeroed *after* an earlier run,
    /// not just do one pass over a wholly unpopulated column.
    ///
    /// Guarding on "some row is already populated" is cheaper and is not
    /// self-healing, and the gap is reachable in production: deploy-remote.sh
    /// rolls back to the previous binary on a failed health check, and that
    /// binary writes zeros again. Found for real, as 62 blocks between heights
    /// 966,089 and 966,165 left at zero by an older local build while every
    /// other row was correct.
    #[test]
    fn input_value_repair_is_self_healing_after_a_later_zero() {
        let conn = setup_db();
        let insert = |h: u64, ts: u64, out: u64, fees: u64| {
            conn.execute(
                "INSERT INTO blocks (height, hash, timestamp, tx_count, size, weight,
                 difficulty, total_output_value, total_fees, total_input_value)
                 VALUES (?1, 'h' || ?1, ?2, 10, 0, 0, 1.0, ?3, ?4, 0)",
                rusqlite::params![h, ts, out, fees],
            )
            .unwrap();
        };

        insert(1, 1_700_000_000, 500_000_000, 1_000_000);
        assert_eq!(derive_missing_input_values(&conn).unwrap(), 1);

        // An older binary then writes a zeroed row on a different day.
        insert(2, 1_700_200_000, 700_000_000, 2_000_000);
        assert_eq!(
            derive_missing_input_values(&conn).unwrap(),
            1,
            "a zero arriving after the first run must still be repaired"
        );

        let got: u64 = conn
            .query_row(
                "SELECT total_input_value FROM blocks WHERE height = 2",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(got, 702_000_000);

        // And its day's rollup reflects the repair, not the zero it replaced.
        let rolled: u64 = conn
            .query_row(
                "SELECT total_input_value FROM daily_blocks
                   WHERE day = date(datetime(1700200000, 'unixepoch'))",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rolled, 702_000_000);
    }

    /// The migration writes `blocks` directly, going round the rollup hook in
    /// insert_blocks, so without an explicit rebuild every range above
    /// MAX_PER_BLOCK_RANGE would keep summing the old zeros: per-block charts
    /// repaired, daily charts still wrong, and nothing in the code enforcing
    /// that the repair bin runs afterwards.
    #[test]
    fn input_value_migration_also_refreshes_the_daily_rollup() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, tx_count, size, weight,
             difficulty, total_output_value, total_fees, total_input_value)
             VALUES (1,'h1',1700000000,10,0,0,1.0,500000000,1000000,0)",
            [],
        )
        .unwrap();
        // Roll the day up first, so it holds the pre-migration zero.
        refresh_daily_day(&conn, 1_700_000_000).unwrap();
        let rolled = |c: &Connection| -> u64 {
            c.query_row(
                "SELECT total_input_value FROM daily_blocks WHERE day = '2023-11-14'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(rolled(&conn), 0, "precondition: rollup holds the zero");

        derive_missing_input_values(&conn).unwrap();

        assert_eq!(
            rolled(&conn),
            501_000_000,
            "the rollup must be rebuilt by the migration, not left for an ops step"
        );
    }

    #[test]
    fn rbf_replacements_roundtrip_multi_hop_cycle_guard_and_prune() {
        let conn = setup_db();
        let a = "aa".repeat(32);
        let b = "bb".repeat(32);
        let c = "cc".repeat(32);

        insert_rbf_replacement(
            &conn,
            &RbfReplacementInsert {
                replaced_txid: &a,
                replacing_txid: &b,
                replaced_fee: Some(200),
                replaced_vsize: Some(200),
                replacing_fee: Some(500),
                replacing_vsize: Some(200),
                replaced_first_seen: 1_700_000_000,
                replaced_at: 1_700_000_060,
            },
        )
        .unwrap();
        insert_rbf_replacement(
            &conn,
            &RbfReplacementInsert {
                replaced_txid: &b,
                replacing_txid: &c,
                replaced_fee: Some(500),
                replaced_vsize: Some(200),
                replacing_fee: Some(1_200),
                replacing_vsize: Some(200),
                replaced_first_seen: 1_700_000_060,
                replaced_at: 1_700_000_120,
            },
        )
        .unwrap();

        // Querying original A, middle B, or final C all reconstruct the full 3-hop chain.
        let from_a = query_rbf_chain(&conn, &a).unwrap().expect("chain for A");
        assert!(from_a.is_replaced);
        assert!(!from_a.is_replacement);
        assert_eq!(from_a.replaced_by.as_deref(), Some(b.as_str()));
        assert_eq!(from_a.final_txid, c);
        assert_eq!(from_a.timeline.len(), 3);
        assert_eq!(from_a.timeline[0].txid, a);
        assert_eq!(from_a.timeline[1].txid, b);
        assert_eq!(from_a.timeline[2].txid, c);
        assert_eq!(from_a.timeline[2].fee, Some(1_200));

        let from_b = query_rbf_chain(&conn, &b).unwrap().expect("chain for B");
        assert!(from_b.is_replaced);
        assert!(from_b.is_replacement);
        assert_eq!(from_b.final_txid, c);
        assert_eq!(from_b.timeline.len(), 3);

        let from_c = query_rbf_chain(&conn, &c).unwrap().expect("chain for C");
        assert!(!from_c.is_replaced);
        assert!(from_c.is_replacement);
        assert_eq!(from_c.replaced_by, None);
        assert_eq!(from_c.final_txid, c);
        assert_eq!(from_c.timeline.len(), 3);

        // Unrelated tx returns None.
        assert!(query_rbf_chain(&conn, &"dd".repeat(32)).unwrap().is_none());

        // Cycle guard: corrupt edge C -> A terminates cleanly without looping.
        insert_rbf_replacement(
            &conn,
            &RbfReplacementInsert {
                replaced_txid: &c,
                replacing_txid: &a,
                replaced_fee: Some(1_200),
                replaced_vsize: Some(200),
                replacing_fee: Some(1_500),
                replacing_vsize: Some(200),
                replaced_first_seen: 1_700_000_120,
                replaced_at: 1_700_000_180,
            },
        )
        .unwrap();
        let cyclic = query_rbf_chain(&conn, &a).unwrap().expect("cyclic chain");
        assert!(cyclic.timeline.len() <= 4);

        // Pruning drops older edges while keeping newer ones.
        let pruned = prune_rbf_replacements(&conn, 1_700_000_100).unwrap();
        assert_eq!(pruned, 1);
    }

    /// Opening a database that predates the v10/v11 columns must still work.
    ///
    /// `derive_missing_input_values` rewrites data and rebuilds the rollup, and
    /// `REBUILD_DAILY_SQL` SELECTs `inscription_fees`, `fee_rate_p25`,
    /// `legacy_tx_count` and five more columns that `init_schema` adds near its
    /// end. Running the derivation before those ALTERs failed with "no such
    /// column" and, because `open()` propagates it, stopped the app from
    /// starting at all against an older database (a restored backup, another
    /// machine, a dev box on older code). Every existing test used a
    /// current-schema `setup_db()`, so none of them could see it.
    #[test]
    fn init_schema_succeeds_on_a_pre_v10_database() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, tx_count, size, weight,
             difficulty, total_output_value, total_fees, total_input_value)
             VALUES (1,'h1',1700000000,10,0,0,1.0,500000000,1000000,0)",
            [],
        )
        .unwrap();

        // Wind the schema back to before the v10 and v11 block columns.
        for col in [
            "max_tx_fee",
            "inscription_fees",
            "runes_fees",
            "legacy_tx_count",
            "segwit_tx_count",
            "taproot_tx_count",
            "coinbase_text",
            "fee_rate_p25",
            "fee_rate_p75",
            "inscription_envelope_bytes",
        ] {
            conn.execute_batch(&format!(
                "ALTER TABLE blocks DROP COLUMN {col};"
            ))
            .unwrap_or_else(|e| panic!("dropping {col}: {e}"));
        }

        init_schema(&conn).expect("init_schema must migrate then derive");

        // And the derivation still ran, rather than being skipped to dodge it.
        let derived: u64 = conn
            .query_row(
                "SELECT total_input_value FROM blocks WHERE height = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(derived, 501_000_000);
    }

    /// An out-of-range bit must not panic here. Callers are validated at the
    /// API boundary, but a panic in a query takes the whole connection down
    /// with no response at all, so this cannot depend on that.
    #[test]
    fn signaling_bit_beyond_the_word_does_not_panic() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, tx_count, size, weight,
             difficulty, version) VALUES (1,'h1',1700000000,1,0,0,1.0,536870914)",
            [],
        )
        .unwrap();

        // bit 1 is set in 0x20000002, so it signals.
        let signaled = query_signaling_bit(&conn, 1, 0, 10).unwrap();
        assert_eq!(signaled.len(), 1);
        assert!(signaled[0].signaled);

        // 99 would overflow `1i64 << bit`. Must return rows, none signaling.
        let over = query_signaling_bit(&conn, 99, 0, 10).unwrap();
        assert_eq!(over.len(), 1);
        assert!(!over[0].signaled, "an impossible bit cannot be set");

        // Same for the per-period query.
        let periods = query_signaling_periods_bit(&conn, 99).unwrap();
        assert!(periods.iter().all(|p| p.signaled_count == 0));
    }

    #[test]
    fn empty_block_aggregates_group_in_sql() {
        let conn = setup_db();
        // tx_count <= 1 is the empty-block definition.
        let mk = |h: u64, ts: u64, txs: u64, miner: &str| {
            conn.execute(
                "INSERT INTO blocks (height, hash, timestamp, tx_count, size,
                 weight, difficulty, miner) VALUES (?1,?2,?3,?4,0,0,1.0,?5)",
                rusqlite::params![
                    h as i64,
                    format!("h{h}"),
                    ts as i64,
                    txs as i64,
                    miner
                ],
            )
            .unwrap();
        };
        // 2024-04: two empty (one unattributed), one non-empty.
        mk(1, 1711929600, 1, "AntPool");
        mk(2, 1711933200, 0, "");
        mk(3, 1711936800, 2500, "AntPool");
        // 2024-05: one empty.
        mk(4, 1714608000, 1, "AntPool");

        let monthly = query_empty_blocks_monthly(&conn, 0, 100).unwrap();
        assert_eq!(
            monthly,
            vec![("2024-04".to_string(), 2), ("2024-05".to_string(), 1)],
            "non-empty blocks must not be counted"
        );

        let by_pool = query_empty_blocks_by_pool(&conn, 0, 100).unwrap();
        assert_eq!(
            by_pool,
            vec![("AntPool".to_string(), 2), ("Unknown".to_string(), 1)],
            "blank miner becomes Unknown, ordered by count descending"
        );
    }

    #[test]
    fn blocks_by_ts_honours_its_row_limit() {
        let conn = setup_db();
        for h in 1..=10u64 {
            insert_test_block(&conn, h, 1_700_000_000 + h * 600, 1000, 5, 10);
        }
        let capped = query_blocks_by_ts(&conn, 0, 9_999_999_999, 4).unwrap();
        assert_eq!(capped.len(), 4, "must not return more than the limit");
        let all = query_blocks_by_ts(&conn, 0, 9_999_999_999, 100).unwrap();
        assert_eq!(all.len(), 10);
    }

    /// A date window returns exactly the days asked for.
    ///
    /// 1 January to 31 March 2020 is 91 days, 2020 being a leap year. The UI
    /// used to advance its end boundary by a whole day to "include the entire
    /// end day", which is right against a half-open query and wrong against
    /// both of these, since one compares `day <= date(to_ts)` and the other
    /// `timestamp <= to_ts`. The result was 92 rows ending on 1 April, in the
    /// chart, the key figures and the CSV export alike.
    ///
    /// Asserted against a calendar count rather than against either query's
    /// expression, and on both twins, because the pre-computed table and the
    /// raw scan are chosen by whether the table has been built and a reader
    /// cannot tell which one answered.
    #[test]
    fn a_date_window_returns_exactly_the_days_asked_for() {
        let conn = setup_db();
        // One block a day from 2019-12-30 to 2020-04-03, so the boundaries
        // have real days on both sides to wrongly include.
        let start = 1_577_664_000; // 2019-12-30 00:00:00 UTC
        for i in 0..96u64 {
            insert_test_block(
                &conn,
                i + 1,
                start + i * 86_400 + 43_200,
                2_000_000,
                100,
                1_000,
            );
        }
        rebuild_daily_blocks_force(&conn).unwrap();

        let from_ts = 1_577_836_800; // 2020-01-01 00:00:00
                                     // What `date_to_ts_end("2020-03-31")` produces.
        let to_ts = 1_585_612_800 + 86_399; // 2020-03-31 23:59:59

        for (label, rows) in [
            ("fast", query_daily_aggregates_fast(&conn, from_ts, to_ts)),
            ("raw", query_daily_aggregates(&conn, from_ts, to_ts)),
        ] {
            let rows = rows.unwrap();
            assert_eq!(
                rows.len(),
                91,
                "{label}: 31 + 29 + 31 days in Jan-Mar 2020, got {} ending {}",
                rows.len(),
                rows.last().map(|r| r.date.clone()).unwrap_or_default()
            );
            assert_eq!(
                rows.first().unwrap().date,
                "2020-01-01",
                "{label} start"
            );
            assert_eq!(rows.last().unwrap().date, "2020-03-31", "{label} end");
        }
    }

    #[test]
    fn daily_fallback_only_fires_when_the_table_was_never_built() {
        let conn = setup_db();
        insert_test_block(&conn, 1, 1_700_000_000, 2_000_000, 100, 1000);

        // Table empty: fall back to the raw scan so a fresh DB still renders.
        let built =
            query_daily_aggregates_fast(&conn, 0, 9_999_999_999).unwrap();
        assert_eq!(built.len(), 1, "empty table must fall back to raw scan");

        // Populate it, then ask for a range with no days in it. Previously the
        // empty result was read as "table not built" and triggered a full
        // GROUP BY over every block.
        refresh_daily_day(&conn, 1_700_000_000).unwrap();
        let future =
            query_daily_aggregates_fast(&conn, 4_000_000_000, 4_000_086_400)
                .unwrap();
        assert!(
            future.is_empty(),
            "a range with no days must return empty, not rescan the table"
        );
    }

    #[test]
    fn notable_prune_spares_confirmed_rows() {
        let conn = setup_db();
        let mk = |txid: &str, first_seen: u64, height: Option<u64>| {
            conn.execute(
                "INSERT INTO notable_txs (txid, notable_type, fee, vsize, value,
                 first_seen, confirmed_height) VALUES (?1,'whale',1,1,1,?2,?3)",
                rusqlite::params![txid, first_seen as i64, height.map(|h| h as i64)],
            )
            .unwrap();
        };
        mk("old_ghost", 1000, None);
        mk("old_confirmed", 1000, Some(500));
        mk("recent_ghost", 9000, None);

        let deleted = prune_unconfirmed_notable_txs(&conn, 5000, 100).unwrap();
        assert_eq!(deleted, 1, "only the old never-confirmed row");

        let remaining: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT txid FROM notable_txs ORDER BY txid")
                .unwrap();
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        assert_eq!(remaining, vec!["old_confirmed", "recent_ghost"]);
    }

    #[test]
    fn test_fullness_histogram() {
        let conn = setup_db();
        // Block at 50% weight (2M of 4M)
        insert_test_block(&conn, 1, 1700000000, 2_000_000, 100, 1000);
        // Block at 99% weight (3.96M of 4M)
        insert_test_block(&conn, 2, 1700000600, 3_960_000, 200, 2000);
        // Block at 10% weight
        insert_test_block(&conn, 3, 1700001200, 400_000, 50, 500);

        let hist = query_fullness_histogram(&conn, 0, 9_999_999_999).unwrap();
        assert_eq!(hist.len(), 10);
        // 10% block should be in bucket "10-20%"  (index 1)
        assert_eq!(hist[1].1, 1);
        // 50% block should be in bucket "50-60%" (index 5)
        assert_eq!(hist[5].1, 1);
        // 99% block should be in bucket "90-100%" (index 9)
        assert_eq!(hist[9].1, 1);
        // Other buckets should be 0
        assert_eq!(hist[0].1, 0);
    }

    #[test]
    fn test_block_time_histogram() {
        let conn = setup_db();
        // 3 blocks: 10 min apart, then 30 sec apart
        insert_test_block(&conn, 1, 1700000000, 3_900_000, 100, 1000);
        insert_test_block(&conn, 2, 1700000600, 3_900_000, 100, 1000); // +600s = 10 min
        insert_test_block(&conn, 3, 1700000630, 3_900_000, 100, 1000); // +30s = 0.5 min

        let hist = query_block_time_histogram(&conn, 0, 9_999_999_999).unwrap();
        assert_eq!(hist.len(), 61);
        // 30s interval -> bucket "0-1" (index 0)
        assert_eq!(hist[0].1, 1);
        // 600s interval -> bucket "9-10" (index 9, since 600/60 = 10, but integer division gives 10 which maps to "10-11")
        // Actually 600/60 = 10, CAST(10 AS INT) = 10 -> bucket index 10
        assert_eq!(hist[10].1, 1);
    }

    #[test]
    fn test_daily_blocks_rebuild_and_query() {
        let conn = setup_db();
        // Two blocks on same day
        insert_test_block(&conn, 1, 1700000000, 3_000_000, 100, 1000);
        insert_test_block(&conn, 2, 1700000600, 3_500_000, 200, 2000);
        // One block on next day
        insert_test_block(&conn, 3, 1700086400, 2_000_000, 50, 500);

        let count = rebuild_all_daily_blocks(&conn).unwrap();
        assert_eq!(count, 2); // 2 distinct days

        let rows =
            query_daily_aggregates_fast(&conn, 0, 9_999_999_999).unwrap();
        assert_eq!(rows.len(), 2);
        // First day: 2 blocks
        assert_eq!(rows[0].block_count, 2);
        assert_eq!(rows[0].total_fees, 3000); // 1000 + 2000
                                              // Second day: 1 block
        assert_eq!(rows[1].block_count, 1);
        assert_eq!(rows[1].total_fees, 500);
    }

    #[test]
    fn test_daily_blocks_value_columns() {
        let conn = setup_db();
        insert_test_block(&conn, 1, 1700000000, 3_000_000, 100, 1000);
        insert_test_block(&conn, 2, 1700000600, 3_000_000, 200, 2000);

        rebuild_all_daily_blocks(&conn).unwrap();
        let rows =
            query_daily_aggregates_fast(&conn, 0, 9_999_999_999).unwrap();
        assert_eq!(rows.len(), 1);
        // Each block has total_output_value=50000000, so day total = 100000000
        assert_eq!(rows[0].total_output_value, 100_000_000);
        assert_eq!(rows[0].total_input_value, 100_200_000);
    }

    #[test]
    fn test_reorg_detection_functions() {
        let conn = setup_db();
        insert_test_block(&conn, 100, 1700000000, 3_000_000, 100, 1000);

        // Verify stored hash
        let hash = query_block_hash(&conn, 100).unwrap();
        assert_eq!(hash, Some("hash_100".to_string()));

        // Non-existent block returns None
        let missing = query_block_hash(&conn, 999).unwrap();
        assert!(missing.is_none());

        // Delete block
        let deleted = delete_block(&conn, 100).unwrap();
        assert_eq!(deleted, 1);
        assert!(query_block_hash(&conn, 100).unwrap().is_none());

        // Insert reorg record
        insert_reorg(&conn, 100, "stale_hash", "canonical_hash").unwrap();
        let reorg_count: u64 = conn
            .query_row("SELECT COUNT(*) FROM reorgs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(reorg_count, 1);
    }

    #[test]
    fn test_refresh_daily_block() {
        let conn = setup_db();
        insert_test_block(&conn, 1, 1700000000, 3_000_000, 100, 1000);
        rebuild_all_daily_blocks(&conn).unwrap();

        // Add another block on the same day
        insert_test_block(&conn, 2, 1700000600, 3_500_000, 200, 5000);
        refresh_daily_day(&conn, 1700000000).unwrap();

        let rows =
            query_daily_aggregates_fast(&conn, 0, 9_999_999_999).unwrap();
        assert_eq!(rows[0].block_count, 2);
        assert_eq!(rows[0].total_fees, 6000); // 1000 + 5000
    }

    /// Insert just enough columns to satisfy NOT NULL constraints; the
    /// missing-heights queries care only about presence and `height`.
    fn seed_height(conn: &Connection, h: u64) {
        conn.execute(
            "INSERT INTO blocks \
             (height, hash, timestamp, tx_count, size, weight, difficulty) \
             VALUES (?1, ?2, 0, 0, 0, 0, 0.0)",
            params![h, format!("h{:016x}", h)],
        )
        .unwrap();
    }

    #[test]
    fn count_missing_heights_zero_when_contiguous() {
        let conn = setup_db();
        for h in 100..=110u64 {
            seed_height(&conn, h);
        }
        assert_eq!(count_missing_heights(&conn).unwrap(), 0);
    }

    #[test]
    fn count_missing_heights_zero_when_table_empty() {
        let conn = setup_db();
        assert_eq!(count_missing_heights(&conn).unwrap(), 0);
    }

    #[test]
    fn count_and_find_missing_heights_with_gaps() {
        let conn = setup_db();
        // [100, 101, _, _, 104, _, 106], 3 missing inside [min, max].
        // count_missing_heights is anchored on MIN(height), so it
        // reports only the in-range gaps (3), not the 0..=99 pre-min
        // gap.
        for h in [100u64, 101, 104, 106] {
            seed_height(&conn, h);
        }
        assert_eq!(count_missing_heights(&conn).unwrap(), 3);

        // find_missing_heights walks from 0, so we need a limit large
        // enough that the mid-range gaps survive the cutoff. Filter to
        // the ones above min for the assertion since those are the
        // ones the helper exists to surface (forward-ingestion misses
        // near tip).
        let missing = find_missing_heights(&conn, 1000).unwrap();
        let mid_range_missing: Vec<u64> =
            missing.into_iter().filter(|&h| h > 100).collect();
        assert_eq!(mid_range_missing, vec![102, 103, 105]);
    }

    #[test]
    fn find_missing_heights_respects_limit() {
        let conn = setup_db();
        seed_height(&conn, 100);
        seed_height(&conn, 110); // 9 missing in [100, 110]
        let missing = find_missing_heights(&conn, 3).unwrap();
        assert_eq!(missing.len(), 3, "limit caps the result");
        // Returned in ascending order
        assert!(missing.windows(2).all(|w| w[0] < w[1]));
    }

    /// The daily rollup fills each column from its own source, with the
    /// aggregation its name promises.
    ///
    /// `daily_blocks` is 50 columns written by an `INSERT ... SELECT`, so the
    /// correspondence is a column list against a list of aggregate
    /// expressions. Nothing else checks it, and everything the site draws
    /// above `MAX_PER_BLOCK_RANGE` reads this table: a transposition here
    /// corrupts every long range while per-block ranges stay right, which
    /// presents as "the chart changes when I change the range" rather than as
    /// an obvious fault.
    ///
    /// Two rules, because the column names encode both halves:
    ///
    /// - **Source.** `avg_size` must come from `size`, not from a neighbour.
    /// - **Aggregation.** An `avg_` column must come from `AVG` and a `total_`
    ///   column from `SUM`. This is the `MeanOfPerBlockValues` versus
    ///   `DailyTotal` distinction the registry declares, and summing a column
    ///   of means is the error that distinction exists to prevent. Nothing
    ///   else ties the SQL to it.
    ///
    /// The two writers are also asserted to agree. `REBUILD_DAILY_SQL` and
    /// `refresh_daily_day` carry independent copies of the same 50 columns,
    /// identical today by discipline alone, and a rebuild that disagrees with
    /// the incremental refresh would make a row's meaning depend on which one
    /// last touched it.
    ///
    /// Mutation-tested when written: swapping two sources, changing an `AVG`
    /// to a `SUM`, and dropping a column from one copy each fail it.
    #[test]
    fn the_daily_rollup_aggregates_each_column_from_its_own_source() {
        let (rb_cols, rb_exprs) =
            daily_rollup_parts(SELF_SRC, "const REBUILD_DAILY_SQL");
        let (rd_cols, rd_exprs) =
            daily_rollup_parts(SELF_SRC, "pub fn refresh_daily_day");

        for (label, cols, exprs) in [
            ("REBUILD_DAILY_SQL", &rb_cols, &rb_exprs),
            ("refresh_daily_day", &rd_cols, &rd_exprs),
        ] {
            assert_eq!(
                cols.len(),
                65,
                "{label}: parsed {} target columns, expected 65. The parser \
                 broke, which must not read as a pass.",
                cols.len()
            );
            assert_eq!(
                exprs.len(),
                65,
                "{label}: parsed {} select expressions, expected 65. The \
                 parser broke.",
                exprs.len()
            );
        }

        assert_eq!(
            rb_cols, rd_cols,
            "the two daily_blocks writers disagree about the column list, so \
             a row's meaning would depend on whether it was last written by a \
             full rebuild or an incremental refresh"
        );

        let mut problems = Vec::new();
        for (label, cols, exprs) in [
            ("REBUILD_DAILY_SQL", &rb_cols, &rb_exprs),
            ("refresh_daily_day", &rd_cols, &rd_exprs),
        ] {
            for (col, expr) in cols.iter().zip(exprs.iter()) {
                if let Some(why) = rollup_problem(col, expr) {
                    problems.push(format!("{label}: {why}"));
                }
            }
        }
        assert!(
            problems.is_empty(),
            "the daily rollup fills a column from the wrong source or with \
             the wrong aggregation. Every chart above MAX_PER_BLOCK_RANGE \
             reads this table, so fix the statement rather than the \
             test:\n  {}",
            problems.join("\n  ")
        );
    }

    /// Columns a sweep may leave alone, because their value is a property of
    /// the block rather than of how we parse it. A block's timestamp cannot be
    /// re-derived differently next year. Everything else can.
    ///
    /// The five beyond the primary key were verified exact against an
    /// independent node on 2026-09-30, across 22 blocks from 2009 to 2026.
    const BLOCK_FACTS: &[&str] = &[
        "height",
        "hash",
        "timestamp",
        "tx_count",
        "size",
        "weight",
        "difficulty",
    ];

    /// A column whose value depends on our parser must be reachable by a
    /// `BACKFILL_VERSION` sweep.
    ///
    /// `insert_blocks` writes a column once, when the block first arrives.
    /// `update_block_extras` is the only statement a sweep writes through, so
    /// a column missing from it is frozen at whatever the parser said on the
    /// day that block was ingested, and **no version bump can ever repair
    /// it**.
    ///
    /// This is not hypothetical. `655e222` on 2026-03-23 consolidated three
    /// per-transaction loops into one; two skipped the coinbase and the
    /// OP_RETURN loop did not, so the consolidated loop silently stopped
    /// counting coinbase OP_RETURN outputs. `op_return_count` and
    /// `op_return_bytes` were not in the update statement, so the two later
    /// version bumps re-derived every neighbouring column and left those two
    /// holding March-era values. The result was one database carrying two
    /// different definitions, split at block ~942,000, with every row stamped
    /// `backfill_version = 11` and therefore looking uniform.
    ///
    /// Found by re-deriving from the node and comparing, six months later.
    /// This guard is what makes that a build failure instead.
    /// A header-only tip is recorded with no facts, then upgraded in place
    /// once the node finishes downloading the block.
    ///
    /// This is the case the harvest exists to survive: `getchaintips` reports
    /// three kinds of non-active tip and only two answer `getblock`. Writing
    /// the dataless ones is the point, because the node forgetting a fork is
    /// what destroys the evidence, and `INSERT OR IGNORE` would then refuse
    /// the later row that actually has the block in it.
    #[test]
    fn a_dataless_stale_tip_is_upgraded_rather_than_ignored() {
        let conn = Connection::open_in_memory().unwrap();
        init_stale_blocks_table(&conn).unwrap();
        let h = "00000000000000000000deadbeef";

        // As a headers-only tip: existence only.
        insert_stale_block(
            &conn,
            h,
            900_000,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            1,
            "headers-only",
            1_700_000_100,
            "harvest",
        )
        .unwrap();

        // Later, with the block downloaded.
        insert_stale_block(
            &conn,
            h,
            900_000,
            Some("canon"),
            Some(1_600_000_000),
            Some(2_500),
            Some(1_400_000),
            Some(3_900_000),
            Some("Foundry USA"),
            Some(12_345),
            1,
            "valid-fork",
            1_700_000_200,
            "harvest",
        )
        .unwrap();

        let (n, tx, miner, status, seen): (
            u64,
            Option<u64>,
            Option<String>,
            String,
            u64,
        ) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM stale_blocks), tx_count, miner,
                        chaintip_status, first_seen
                 FROM stale_blocks WHERE hash = ?1",
                params![h],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();

        assert_eq!(n, 1, "the upgrade must not create a second row");
        assert_eq!(tx, Some(2_500), "block facts must fill in");
        assert_eq!(miner.as_deref(), Some("Foundry USA"));
        assert_eq!(status, "valid-fork", "status reflects the latest reading");
        assert_eq!(
            seen, 1_700_000_100,
            "first_seen keeps the EARLIER sighting: it records when we first \
             knew the fork existed, not when we filled in its details"
        );

        // And the reverse order must not wipe what is already known.
        insert_stale_block(
            &conn,
            h,
            900_000,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            1,
            "valid-headers",
            1_700_000_300,
            "live",
        )
        .unwrap();
        let tx2: Option<u64> = conn
            .query_row(
                "SELECT tx_count FROM stale_blocks WHERE hash = ?1",
                params![h],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            tx2,
            Some(2_500),
            "a later dataless sighting must not null out known facts"
        );
    }

    #[test]
    fn a_column_derived_by_the_parser_is_reachable_by_a_sweep() {
        let ins_body = fn_body(SELF_SRC, "pub fn insert_blocks_in_conn(");
        let inserted = columns_between(ins_body, "INTO blocks", "VALUES");
        let upd_body = fn_body(SELF_SRC, "pub fn update_block_extras(");
        let swept = update_set_columns(upd_body);

        assert!(
            inserted.len() >= 55 && swept.len() >= 50,
            "parsed {} inserted and {} swept columns. The parser broke, which \
             must not read as a pass.",
            inserted.len(),
            swept.len()
        );

        let stranded: Vec<&String> = inserted
            .iter()
            .filter(|c| {
                !swept.contains(c) && !BLOCK_FACTS.contains(&c.as_str())
            })
            .collect();

        assert!(
            stranded.is_empty(),
            "these columns are written once at insert and can never be \
             corrected by a BACKFILL_VERSION sweep, because \
             `update_block_extras` does not write them. Either add them to \
             that statement, or add them to BLOCK_FACTS with a reason: \
             {stranded:?}"
        );
    }

    #[test]
    fn test_query_block_height_by_hash() {
        let conn = setup_db();
        let hash_42 = format!("{:064x}", 0x42u64);
        let hash_99 = format!("{:064x}", 0xdeadbeefu64);
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, tx_count, size, weight, difficulty)
             VALUES (?1, ?2, 1700000000, 10, 500, 2000, 1.0)",
            params![42i64, hash_42],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, tx_count, size, weight, difficulty)
             VALUES (?1, ?2, 1700000600, 20, 1000, 4000, 1.0)",
            params![99i64, hash_99],
        )
        .unwrap();

        assert_eq!(
            query_block_height_by_hash(&conn, &hash_42).unwrap(),
            Some(42)
        );
        assert_eq!(
            query_block_height_by_hash(&conn, &hash_99.to_ascii_uppercase())
                .unwrap(),
            Some(99),
            "lookup must normalize mixed/uppercase hex hashes"
        );
        assert_eq!(
            query_block_height_by_hash(&conn, &format!("{:064x}", 0x1234u64))
                .unwrap(),
            None
        );
    }

    #[test]
    fn test_query_heartbeat_block_window() {
        let conn = setup_db();
        // Genesis + blocks 1..=5 with genesis, normal, 0-second, and negative MTP deltas.
        insert_test_block(&conn, 0, 1_231_006_505, 1_140, 1, 0);
        insert_test_block(&conn, 1, 1_231_469_665, 860, 1, 0);
        insert_test_block(&conn, 2, 1_231_469_665, 860, 2, 1_000); // 0s delta
        insert_test_block(&conn, 3, 1_231_469_653, 1_200, 3, 2_500); // -12s MTP delta
        insert_test_block(&conn, 4, 1_231_470_253, 4_000, 10, 5_000); // +600s delta
        insert_test_block(&conn, 5, 1_231_470_853, 8_000, 25, 12_000); // +600s delta

        // Genesis window: height 0 must have inter_block_seconds = None (never 600).
        let genesis_win = query_heartbeat_block_window(&conn, 0, 3).unwrap();
        assert_eq!(genesis_win.len(), 4);
        assert_eq!(genesis_win[0].height, 0);
        assert_eq!(genesis_win[0].inter_block_seconds, None);
        assert_eq!(
            genesis_win[1].inter_block_seconds,
            Some(1_231_469_665 - 1_231_006_505)
        );
        assert_eq!(genesis_win[2].inter_block_seconds, Some(0));
        assert_eq!(genesis_win[3].inter_block_seconds, Some(-12));

        // Window with from > 0: fetches parent (from - 1 = 1) to compute exact
        // inter_block_seconds for block 2, and excludes block 1 from output.
        let mid_win = query_heartbeat_block_window(&conn, 3, 1).unwrap();
        assert_eq!(
            mid_win.iter().map(|r| r.height).collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
        assert_eq!(mid_win[0].inter_block_seconds, Some(0));
        assert_eq!(mid_win[1].inter_block_seconds, Some(-12));
        assert_eq!(mid_win[2].inter_block_seconds, Some(600));
        assert_eq!(mid_win[1].hash, "hash_3");
        assert_eq!(mid_win[1].tx_count, 3);
        assert_eq!(mid_win[1].total_fees, 2_500);
        assert_eq!(mid_win[1].size, 300);
        assert_eq!(mid_win[1].weight, 1_200);

        // Missing parent (gap between 5 and 20): height 20 must have None, height 21 gets exact delta.
        insert_test_block(&conn, 20, 1_700_000_000, 4_000, 5, 500);
        insert_test_block(&conn, 21, 1_700_000_321, 4_000, 6, 600);
        let gap_win = query_heartbeat_block_window(&conn, 20, 1).unwrap();
        assert_eq!(gap_win.len(), 2);
        assert_eq!(gap_win[0].height, 20);
        assert_eq!(gap_win[0].inter_block_seconds, None);
        assert_eq!(gap_win[1].height, 21);
        assert_eq!(gap_win[1].inter_block_seconds, Some(321));

        // Direct range query: reversed range returns empty without error.
        assert!(query_heartbeat_block_range(&conn, 5, 2).unwrap().is_empty());
        let exact_range = query_heartbeat_block_range(&conn, 2, 4).unwrap();
        assert_eq!(exact_range, mid_win);
    }

    #[test]
    fn ensure_daily_extended_stats_rebuilds_when_only_recent_days_exist() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();

        // Seed 3 blocks across 3 distinct UTC days in both blocks and block_extended_stats.
        let days = [
            (0u64, 1_700_000_000u64, "2023-11-14"),
            (1u64, 1_700_086_400u64, "2023-11-15"),
            (2u64, 1_700_172_800u64, "2023-11-16"),
        ];
        for (h, ts, _) in days {
            insert_test_block(&conn, h, ts, 4_000, 10, 1_000);
            let ext = BlockExtendedStats {
                height: h,
                timelock_height_count: (h + 1) * 5,
                ..Default::default()
            };
            conn.execute(
                "INSERT INTO block_extended_stats (height, timelock_height_count) VALUES (?1, ?2)",
                params![ext.height as i64, ext.timelock_height_count as i64],
            )
            .unwrap();
        }

        // Simulate the startup ingestion race: live ingest populated ONLY the
        // latest day (`daily_count == 1`, `daily_max == ext_tip == 2`), leaving
        // earlier days missing (`daily_min == 2 > ext_min == 0`).
        refresh_daily_extended_day(&conn, "2023-11-16").unwrap();
        let before: i64 = conn
            .query_row("SELECT COUNT(*) FROM daily_extended_stats", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(before, 1);

        // Must detect the missing historical span and rebuild all 3 days.
        assert!(ensure_daily_extended_stats_populated(&conn).unwrap());
        let after: i64 = conn
            .query_row("SELECT COUNT(*) FROM daily_extended_stats", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(after, 3);

        // Second call is a fast no-op once fully populated.
        assert!(!ensure_daily_extended_stats_populated(&conn).unwrap());
    }

    #[test]
    fn test_query_readings_snapshot_empty_and_populated() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();

        // Empty DB returns default snapshot cleanly with no error.
        let empty = query_readings_snapshot(&conn).unwrap();
        assert_eq!(empty.tip_height, 0);
        assert!(empty.recent_blocks.is_empty());
        assert!(empty.recent_notables.is_empty());

        // Seed previous epoch anchor (0), current epoch anchor (2016),
        // and 3 blocks inside the 24h window around tip 2018.
        insert_test_block(&conn, 0, 1_700_000_000, 4_000_000, 100, 10_000);
        insert_test_block(&conn, 2016, 1_701_209_600, 4_000_000, 100, 10_000);
        insert_test_block(&conn, 2017, 1_701_210_200, 3_600_000, 201, 50_000);
        insert_test_block(&conn, 2018, 1_701_210_800, 4_000_000, 301, 70_000);

        conn.execute(
            "UPDATE blocks SET miner = 'AntPool', segwit_spend_count = 150, rbf_count = 100, p2tr_count = 40, op_return_count = 20, runes_count = 12, inscription_count = 3, weighted_median_fee_rate = 2.0, coinbase_locktime = height - 1, coinbase_sequence = 0 WHERE height = 2017",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE blocks SET miner = 'AntPool', segwit_spend_count = 250, rbf_count = 200, p2tr_count = 60, op_return_count = 30, runes_count = 18, inscription_count = 7, weighted_median_fee_rate = 4.0, coinbase_locktime = height - 1, coinbase_sequence = 0 WHERE height = 2018",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE blocks SET miner = 'Foundry USA' WHERE height = 2016",
            [],
        )
        .unwrap();

        // Seed 1 routine consolidation (newest) + 2 high-signal notables (whale + op_return_msg).
        conn.execute(
            "INSERT INTO notable_txs (txid, notable_type, value, value_usd, fee, vsize, input_count, output_count, first_seen, confirmed_height, flags)
             VALUES (?1, 'consolidation', 50000, 30.0, 200, 200, 50, 1, 1701210900, NULL, 4)",
            params!["cc".repeat(32)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notable_txs (txid, notable_type, value, value_usd, fee, vsize, input_count, output_count, first_seen, confirmed_height, flags)
             VALUES (?1, 'whale', 50000000000, 30000000.0, 2000, 220, 1, 2, 1701210850, 2018, 1)",
            params!["aa".repeat(32)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notable_txs (txid, notable_type, value, value_usd, fee, vsize, input_count, output_count, op_return_text, first_seen, confirmed_height, flags)
             VALUES (?1, 'op_return_msg', 10000, 6.0, 400, 180, 1, 2, 'Hello Bitcoin', 1701210800, NULL, 64)",
            params!["bb".repeat(32)],
        )
        .unwrap();

        let snap = query_readings_snapshot(&conn).unwrap();
        assert_eq!(snap.tip_height, 2018);
        assert_eq!(snap.tip_timestamp, 1_701_210_800);
        assert_eq!(snap.recent_blocks.len(), 4);
        assert_eq!(snap.recent_blocks[0].height, 2018);
        assert_eq!(snap.recent_blocks[0].miner, "AntPool");
        assert_eq!(snap.period_start_height, 2016);
        assert_eq!(snap.period_start_ts, 1_701_209_600);
        assert_eq!(snap.prev_period_start_ts, 1_700_000_000);

        // 24h rollup covers blocks 2016..=2018 (3 blocks)
        assert_eq!(snap.pulse_24h.block_count, 3);
        assert_eq!(snap.pulse_24h.tx_count, 602);
        assert_eq!(snap.pulse_24h.total_fees_sats, 130_000);
        assert_eq!(snap.pulse_24h.taproot_outputs, 100);
        assert_eq!(snap.pulse_24h.op_return_count, 50);
        assert_eq!(snap.pulse_24h.runes_count, 30);
        assert_eq!(snap.pulse_24h.inscription_count, 10);
        assert_eq!(snap.pulse_24h.top_pools[0], ("AntPool".to_string(), 2));
        assert_eq!(snap.pulse_24h.top_pools[1], ("Foundry USA".to_string(), 1));

        // High-signal wire skips the routine consolidation and keeps whale + op_return_msg.
        assert_eq!(snap.recent_notables.len(), 2);
        assert_eq!(snap.recent_notables[0].notable_type, "whale");

        // Paginated lazy-load helper walks strictly below `before_height` DESC.
        let older = query_readings_blocks_before(&conn, 2018, 2).unwrap();
        assert_eq!(older.len(), 2);
        assert_eq!(older[0].height, 2017);
        assert_eq!(older[1].height, 2016);
        let tail = query_readings_blocks_before(&conn, 2016, 10).unwrap();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].height, 0);
        assert!(query_readings_blocks_before(&conn, 0, 10)
            .unwrap()
            .is_empty());
        assert_eq!(snap.recent_notables[1].notable_type, "op_return_msg");

        // Horizon BIP-54 count (blocks 2017 & 2018 of 3 blocks in period 2016..)
        assert_eq!(snap.bip54_compatible, 2);
        assert_eq!(snap.bip54_total, 3);

        // Exposed stock falls back to Core snapshot baseline when daily_extended_stats is empty.
        assert!(snap.exposed_sats > 0);
        assert!(!snap.almanac_date_label.is_empty());
        assert!(snap.almanac_today_blocks >= 3);
    }

    #[test]
    fn test_query_notable_top_category_rankings_and_guards() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();

        let insert = |txid: &str,
                      ty: &str,
                      flags: u32,
                      eff_usd: f64,
                      fee: u64,
                      ins: u64,
                      outs: u64,
                      inscr_bytes: u64,
                      first_seen: u64,
                      confirmed: Option<u64>| {
            conn.execute(
                "INSERT INTO notable_txs
                    (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                     fee, vsize, input_count, output_count, inscription_bytes, first_seen, confirmed_height)
                 VALUES (?1, ?2, ?3, 100000000, ?4, 100000000, ?4, ?5, 500, ?6, ?7, ?8, ?9, ?10)",
                params![
                    txid,
                    ty,
                    flags,
                    eff_usd,
                    fee as i64,
                    ins as i64,
                    outs as i64,
                    inscr_bytes as i64,
                    first_seen as i64,
                    confirmed.map(|h| h as i64)
                ],
            )
            .unwrap();
        };

        // Whales
        insert(
            "w1",
            "whale",
            1,
            50_000_000.0,
            2000,
            1,
            2,
            0,
            1_700_000_100,
            Some(800_000),
        );
        insert(
            "w2",
            "whale",
            1,
            80_000_000.0,
            3000,
            1,
            2,
            0,
            1_700_000_200,
            None,
        );
        // Consolidations (c_high_inputs has lower USD than c_low_inputs)
        insert(
            "c_low_inputs",
            "consolidation",
            4,
            2_000_000.0,
            5000,
            150,
            1,
            0,
            1_700_000_150,
            Some(800_001),
        );
        insert(
            "c_high_inputs",
            "consolidation",
            4,
            100_000.0,
            9000,
            1400,
            1,
            0,
            1_700_000_160,
            Some(800_002),
        );
        // Fan-outs
        insert(
            "f_small",
            "fan_out",
            8,
            5_000_000.0,
            4000,
            2,
            200,
            0,
            1_700_000_170,
            Some(800_003),
        );
        insert(
            "f_big",
            "fan_out",
            8,
            50_000.0,
            6000,
            2,
            950,
            0,
            1_700_000_180,
            Some(800_004),
        );
        // Inscriptions
        insert(
            "i_small",
            "large_inscription",
            16,
            100.0,
            20_000,
            1,
            1,
            120_000,
            1_700_000_190,
            Some(800_005),
        );
        insert(
            "i_big",
            "large_inscription",
            16,
            50.0,
            10_000,
            1,
            1,
            380_000,
            1_700_000_195,
            Some(800_006),
        );
        // Fee outliers
        insert(
            "fee_low",
            "fee_outlier",
            2,
            10_000.0,
            1_000_000,
            1,
            2,
            0,
            1_700_000_200,
            Some(800_007),
        );
        insert(
            "fee_high",
            "fee_outlier",
            2,
            5_000.0,
            9_500_000,
            1,
            2,
            0,
            1_700_000_210,
            Some(800_008),
        );
        // OP_RETURN message
        insert(
            "msg1",
            "op_return_msg",
            64,
            500.0,
            1000,
            1,
            2,
            0,
            1_700_000_220,
            None,
        );

        // Global all-time ranks by effective_value_usd DESC
        let all = query_notable_top(&conn, 0, 10, None, false, false).unwrap();
        assert_eq!(all[0].txid, "w2");
        assert_eq!(all[1].txid, "w1");

        // Confirmed-only excludes mempool w2
        let conf = query_notable_top(&conn, 0, 10, Some("whale"), true, false)
            .unwrap();
        assert_eq!(conf.len(), 1);
        assert_eq!(conf[0].txid, "w1");

        // Unconfirmed-only returns only mempool rows
        let mem = query_notable_top(&conn, 0, 10, Some("whale"), false, true)
            .unwrap();
        assert_eq!(mem.len(), 1);
        assert_eq!(mem[0].txid, "w2");

        // Consolidations rank by input_count DESC on bounded windows
        let cons = query_notable_top(
            &conn,
            1_700_000_000,
            10,
            Some("consolidation"),
            false,
            false,
        )
        .unwrap();
        assert_eq!(cons.len(), 2);
        assert_eq!(cons[0].txid, "c_high_inputs");

        // Fan-outs rank by output_count DESC
        let fans = query_notable_top(
            &conn,
            1_700_000_000,
            10,
            Some("fan_out"),
            false,
            false,
        )
        .unwrap();
        assert_eq!(fans[0].txid, "f_big");

        // Inscriptions rank by inscription_bytes DESC
        let inscr = query_notable_top(
            &conn,
            1_700_000_000,
            10,
            Some("large_inscription"),
            false,
            false,
        )
        .unwrap();
        assert_eq!(inscr[0].txid, "i_big");

        // Fee outliers rank by fee DESC
        let fees = query_notable_top(
            &conn,
            1_700_000_000,
            10,
            Some("fee_outlier"),
            false,
            false,
        )
        .unwrap();
        assert_eq!(fees[0].txid, "fee_high");

        // Messages have no numeric leaderboard
        let msgs = query_notable_top(
            &conn,
            1_700_000_000,
            10,
            Some("op_return_msg"),
            false,
            false,
        )
        .unwrap();
        assert!(msgs.is_empty());

        // Non-whale categories guarded on since == 0 when not unconfirmed_only
        let guarded = query_notable_top(
            &conn,
            0,
            10,
            Some("consolidation"),
            false,
            false,
        )
        .unwrap();
        assert!(guarded.is_empty());
    }

    #[test]
    fn test_query_notable_txs_by_txid_and_block_height() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();

        let tx_a = format!("77d321a9{}", "0".repeat(56));
        let tx_b = format!("77d321aa{}", "0".repeat(56));
        let tx_f = format!("ffff{}", "1".repeat(60));
        let insert = |txid: &str, height: Option<u64>, ts: u64| {
            conn.execute(
                "INSERT INTO notable_txs
                    (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                     fee, vsize, input_count, output_count, first_seen, confirmed_height)
                 VALUES (?1, 'whale', 1, 100000000, 10000000.0, 100000000, 10000000.0, 2000, 250, 1, 2, ?2, ?3)",
                params![txid, ts as i64, height.map(|h| h as i64)],
            )
            .unwrap();
        };
        insert(&tx_a, Some(840_000), 1_700_000_100);
        insert(&tx_b, Some(840_000), 1_700_000_200);
        insert(&tx_f, Some(840_001), 1_700_000_300);

        // 8-char prefix ending in '9' matches '77d321a9...' and excludes '77d321aa...'
        let f_9 = NotableFilter {
            txid_prefix: Some("77D321A9".to_string()),
            ..Default::default()
        };
        let rows_9 = query_notable_txs(&conn, &f_9, 10, 0).unwrap();
        assert_eq!(rows_9.len(), 1);
        assert_eq!(rows_9[0].txid, tx_a);
        assert_eq!(count_notable_txs(&conn, &f_9).unwrap(), 1);

        // 4-char all-'f' boundary prefix works cleanly
        let f_fff = NotableFilter {
            txid_prefix: Some("ffff".to_string()),
            ..Default::default()
        };
        let rows_f = query_notable_txs(&conn, &f_fff, 10, 0).unwrap();
        assert_eq!(rows_f.len(), 1);
        assert_eq!(rows_f[0].txid, tx_f);

        // Exact 64-char TXID lookup
        let f_exact = NotableFilter {
            txid_prefix: Some(tx_b.clone()),
            ..Default::default()
        };
        let rows_exact = query_notable_txs(&conn, &f_exact, 10, 0).unwrap();
        assert_eq!(rows_exact.len(), 1);
        assert_eq!(rows_exact[0].txid, tx_b);

        // Block height lookup returns both notable txs in block 840,000
        let f_blk = NotableFilter {
            block_height: Some(840_000),
            ..Default::default()
        };
        let rows_blk = query_notable_txs(&conn, &f_blk, 10, 0).unwrap();
        assert_eq!(rows_blk.len(), 2);
        assert_eq!(count_notable_txs(&conn, &f_blk).unwrap(), 2);
    }

    #[test]
    fn test_logbook_extended_summary_extremes_and_empty_blocks() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();

        // Block 1: normal block with extended stats + merged mining tag
        conn.execute(
            "INSERT INTO blocks
                (height, hash, timestamp, tx_count, size, weight, difficulty, total_fees,
                 median_fee, median_fee_rate, miner, output_count, input_count,
                 op_return_count, unspendable_output_count, coinbase_op_return_tags)
             VALUES (900001, 'hash1', 1700000000, 3000, 1800000, 3990000, 80e12, 50000000,
                     2000, 12.5, 'Foundry USA', 6000, 5000, 100, 2, 'RSKBLOCK')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO block_extended_stats
                (height, sub1_satvb_tx_count, zero_fee_tx_count, unclaimed_reward_sats,
                 coinjoin_tx_count, coinjoin_value, same_tx_reuse_tx_count,
                 same_tx_reuse_value, uncompressed_pubkey_count, p2a_spend_count,
                 timelock_height_count, timelock_time_count, csv_input_count,
                 dust_output_count, taproot_witness_bytes, segwit_v0_witness_bytes,
                 net_p2wpkh_count, net_p2tr_count)
             VALUES (900001, 450, 2, 0, 14, 1200000000, 35, 900000000, 11, 4,
                     2100, 30, 80, 900, 120000, 480000, 600, 298)",
            [],
        )
        .unwrap();

        // Block 2: empty block (tx_count = 1) with unclaimed subsidy
        conn.execute(
            "INSERT INTO blocks
                (height, hash, timestamp, tx_count, size, weight, difficulty, total_fees,
                 median_fee, median_fee_rate, miner, output_count, input_count,
                 op_return_count, unspendable_output_count, coinbase_op_return_tags)
             VALUES (900002, 'hash2', 1700000600, 1, 250, 1000, 80e12, 0,
                     0, 0.0, 'AntPool', 1, 1, 0, 0, '')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO block_extended_stats
                (height, sub1_satvb_tx_count, zero_fee_tx_count, unclaimed_reward_sats,
                 coinjoin_tx_count, coinjoin_value, same_tx_reuse_tx_count,
                 same_tx_reuse_value, uncompressed_pubkey_count, p2a_spend_count,
                 timelock_height_count, timelock_time_count, csv_input_count,
                 dust_output_count, taproot_witness_bytes, segwit_v0_witness_bytes,
                 net_p2wpkh_count, net_p2tr_count)
             VALUES (900002, 0, 0, 312500000, 0, 0, 0, 0, 0, 0,
                     0, 0, 0, 0, 0, 0, 0, 0)",
            [],
        )
        .unwrap();

        // Dormant coin wake confirmed in block 900001
        let dorm_txid = format!("dd{}", "a".repeat(62));
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height,
                 confirmed_at, coin_age_blocks, detail_meta)
             VALUES (?1, 'dormant_coin', ?2, 5000000000, 4500000.0, 5000000000, 4500000.0,
                     5000, 220, 1, 2, 1700000000, 900001, 1700000000, 720000,
                     '{\"origin_height\":180001}')",
            params![
                dorm_txid,
                crate::stats::heartbeat_sync::TxFlags::DORMANT_COIN as i64
            ],
        )
        .unwrap();

        let summary =
            query_range_summary(&conn, 1_699_999_000, 1_700_001_000).unwrap();
        assert_eq!(summary.block_count, 2);
        assert_eq!(summary.empty_block_count, 1);
        assert_eq!(summary.merged_mining_blocks, 1);
        assert_eq!(summary.total_coinjoin_txs, 14);
        assert_eq!(summary.total_coinjoin_value, 1_200_000_000);
        assert_eq!(summary.total_same_tx_reuse_txs, 35);
        assert_eq!(summary.total_same_tx_reuse_value, 900_000_000);
        assert_eq!(summary.total_uncompressed_pubkeys, 11);
        assert_eq!(summary.total_p2a_spends, 4);
        assert_eq!(summary.total_timelock_txs, 2130);
        assert_eq!(summary.total_csv_inputs, 80);
        assert_eq!(summary.total_taproot_witness_bytes, 120_000);
        assert_eq!(summary.total_segwit_v0_witness_bytes, 480_000);
        assert_eq!(summary.net_utxo_change, 898);

        let extremes =
            query_extremes_with_heights(&conn, 1_699_999_000, 1_700_001_000)
                .unwrap();
        assert_eq!(extremes.highest_unclaimed_reward.height, 900_002);
        assert_eq!(extremes.highest_unclaimed_reward.value, 312_500_000);
        assert_eq!(extremes.most_sub1_satvb.height, 900_001);
        assert_eq!(extremes.most_zero_fee.height, 900_001);
        assert_eq!(extremes.most_coinjoins.height, 900_001);
        assert_eq!(extremes.most_dust_outputs.height, 900_001);
        let dorm = extremes.oldest_dormant.as_ref().unwrap();
        assert_eq!(dorm.txid, dorm_txid);
        assert_eq!(dorm.coin_age_blocks, 720_000);
        assert_eq!(dorm.height, 900_001);
        assert_eq!(dorm.origin_height, 180_001);

        let empties = query_empty_blocks_in_range(
            &conn,
            1_699_999_000,
            1_700_001_000,
            10,
        )
        .unwrap();
        assert_eq!(empties.len(), 1);
        assert_eq!(empties[0].height, 900_002);
        assert_eq!(empties[0].miner, "AntPool");

        // Verify full-chain ALL fast path `(0, u64::MAX)` produces bit-for-bit
        // identical results to bounded `(0, latest_ts)` without binding u64::MAX.
        assert_eq!(latest_block_timestamp(&conn).unwrap(), Some(1_700_000_600));
        let summary_all = query_range_summary(&conn, 0, u64::MAX).unwrap();
        assert_eq!(summary_all.block_count, summary.block_count);
        assert_eq!(summary_all.total_tx, summary.total_tx);
        assert_eq!(summary_all.empty_block_count, summary.empty_block_count);
        assert_eq!(
            summary_all.merged_mining_blocks,
            summary.merged_mining_blocks
        );
        assert_eq!(summary_all.net_utxo_change, summary.net_utxo_change);
        assert_eq!(summary_all.total_coinjoin_txs, summary.total_coinjoin_txs);
        assert_eq!(summary_all.median_fee_per_block, 0);

        let extremes_all =
            query_extremes_with_heights(&conn, 0, u64::MAX).unwrap();
        assert_eq!(
            extremes_all.highest_unclaimed_reward.height,
            extremes.highest_unclaimed_reward.height
        );
        assert_eq!(
            extremes_all.most_coinjoins.height,
            extremes.most_coinjoins.height
        );
        assert_eq!(
            extremes_all.oldest_dormant.as_ref().map(|d| d.height),
            extremes.oldest_dormant.as_ref().map(|d| d.height)
        );

        let miners_bounded =
            query_miner_dominance_daily(&conn, 0, 1_700_001_000).unwrap();
        let miners_all =
            query_miner_dominance_daily(&conn, 0, u64::MAX).unwrap();
        assert_eq!(miners_all.len(), miners_bounded.len());
        assert_eq!(miners_all[0].count, miners_bounded[0].count);

        // Verify weighted fee-rate extremes use Core vbyte-weighted columns
        // rather than unweighted `median_fee_rate` / `fee_rate_p90`.
        conn.execute(
            "UPDATE blocks
             SET median_fee_rate = 999.0, fee_rate_p90 = 1500.0,
                 weighted_median_fee_rate = 12.5, weighted_fee_rate_p90 = 25.0
             WHERE height = 900001",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE blocks
             SET median_fee_rate = 5.0, fee_rate_p90 = 10.0,
                 weighted_median_fee_rate = 44.0, weighted_fee_rate_p90 = 88.0
             WHERE height = 900002",
            [],
        )
        .unwrap();
        let ext_weighted =
            query_extremes_with_heights(&conn, 0, u64::MAX).unwrap();
        assert_eq!(ext_weighted.peak_fee_rate.height, 900_002);
        assert!((ext_weighted.peak_fee_rate.value - 44.0).abs() < 1e-9);
        assert_eq!(ext_weighted.peak_p90_fee_rate.height, 900_002);
        assert!((ext_weighted.peak_p90_fee_rate.value - 88.0).abs() < 1e-9);

        // Regression: u64 > i64::MAX (under rusqlite `fallible_uint`) must
        // never fail with ToSqlConversionFailure across any Logbook query.
        let overflow_ts = i64::MAX as u64 + 1;
        assert_eq!(
            query_range_summary(&conn, 1, u64::MAX).unwrap().block_count,
            2
        );
        assert_eq!(
            query_range_summary(&conn, overflow_ts, u64::MAX)
                .unwrap()
                .block_count,
            0
        );
        assert_eq!(
            query_extremes_with_heights(&conn, 1, u64::MAX)
                .unwrap()
                .block_count,
            2
        );
        assert_eq!(
            query_extremes_with_heights(&conn, overflow_ts, u64::MAX)
                .unwrap()
                .block_count,
            0
        );
        assert!(!query_miner_dominance_daily(&conn, 1, u64::MAX)
            .unwrap()
            .is_empty());
        assert!(query_miner_dominance_daily(&conn, overflow_ts, u64::MAX)
            .unwrap()
            .is_empty());
        assert_eq!(
            query_empty_blocks_in_range(&conn, 0, u64::MAX, 10)
                .unwrap()
                .len(),
            1
        );
        assert!(
            query_empty_blocks_in_range(&conn, overflow_ts, u64::MAX, 10)
                .unwrap()
                .is_empty()
        );

        // Regression: 0.0 fee-rate blocks must not attach a real block height
        // in `lookup_block_record_f64`.
        conn.execute(
            "UPDATE blocks SET weighted_median_fee_rate = 0.0, weighted_fee_rate_p90 = 0.0",
            [],
        )
        .unwrap();
        let ext_zero = query_extremes_with_heights(&conn, 0, u64::MAX).unwrap();
        assert_eq!(ext_zero.peak_fee_rate.height, 0);
        assert_eq!(ext_zero.peak_p90_fee_rate.height, 0);
    }

    #[test]
    fn test_query_almanac_notable_txs() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();

        let tx_whale = format!("11{}", "0".repeat(62));
        let tx_pq = format!("22{}", "0".repeat(62));
        let tx_unconf = format!("33{}", "0".repeat(62));

        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, coin_age_blocks)
             VALUES (?1, 'whale', 1, 50000000000, 45000000.0, 50000000000, 45000000.0,
                     10000, 250, 1, 2, 1700000000, 840005, 0)",
            params![tx_whale],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, coin_age_blocks)
             VALUES (?1, 'quantum_safe', ?2, 1000000, 900.0, 1000000, 900.0,
                     3400, 1130, 1, 1, 1700000100, 840010, 0)",
            params![
                tx_pq,
                crate::stats::heartbeat_sync::TxFlags::QUANTUM_SAFE as i64
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, coin_age_blocks)
             VALUES (?1, 'whale', 1, 90000000000, 80000000.0, 90000000000, 80000000.0,
                     10000, 250, 1, 2, 1700000200, NULL, 0)",
            params![tx_unconf],
        )
        .unwrap();

        let rows =
            query_almanac_notable_txs(&conn, 840_000, 840_144, 3).unwrap();
        assert_eq!(rows.len(), 2);
        // quantum_safe ranks ahead of whale in Almanac notable highlights
        assert_eq!(rows[0].txid, tx_pq);
        assert_eq!(rows[1].txid, tx_whale);
    }

    #[test]
    fn init_schema_migrates_legacy_tapscript_pq_rows_idempotently() {
        let conn = setup_db();
        let tx_pqsb = "11".repeat(32);
        let tx_pqb_bare = "22".repeat(32);
        let tx_bitvm_ops = "33".repeat(32);
        let tx_bitvm_bytes = "44".repeat(32);
        let q_bit = crate::stats::heartbeat_sync::TxFlags::QUANTUM_SAFE as i64;
        let t_bit = crate::stats::heartbeat_sync::TxFlags::TAPSCRIPT_VM as i64;
        let ns_bit = crate::stats::heartbeat_sync::TxFlags::NON_STANDARD as i64;

        // Genuine Grind-PQ P2WSH (<=1000 ops & <=10KB)
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, detail_meta)
             VALUES (?1, 'quantum_safe', ?2, 30066, 28.0, 30066, 28.0, 2384, 1191, 1, 1, 1700000001, 979436,
                     '{\"pq_family\":\"grind_pq_p2wsh\",\"pq_script_bytes\":2686,\"pq_op_count\":636}')",
            params![tx_pqsb, q_bit],
        )
        .unwrap();
        // Genuine bare PQB v1 (<=1000 ops & <=10KB)
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, detail_meta)
             VALUES (?1, 'quantum_safe', ?2, 100000, 90.0, 100000, 90.0, 1500, 700, 1, 1, 1700000002, 979115,
                     '{\"pq_family\":\"pqb_v1\",\"pq_script_bytes\":2500,\"pq_op_count\":880}')",
            params![tx_pqb_bare, q_bit | ns_bit],
        )
        .unwrap();
        // Legacy-flagged BitVM2 Tapscript (3285 ops, 4679 B)
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, detail_meta)
             VALUES (?1, 'quantum_safe', ?2, 11056800, 11700.0, 11056800, 11700.0, 15000, 2000, 378, 1, 1700000003, 899722,
                     '{\"pq_family\":\"hash_sig_pq\",\"pq_script_bytes\":4679,\"pq_op_count\":3285}')",
            params![tx_bitvm_ops, q_bit | ns_bit],
        )
        .unwrap();
        // Legacy-flagged oversized Tapscript (>10KB)
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, detail_meta)
             VALUES (?1, 'quantum_safe', ?2, 2898400, 3200.0, 2898400, 3200.0, 8000, 4000, 2, 2, 1700000004, 898457,
                     '{\"pq_family\":\"hash_sig_pq\",\"pq_script_bytes\":15000,\"pq_op_count\":900}')",
            params![tx_bitvm_bytes, q_bit],
        )
        .unwrap();

        // Simulate a pre-migration DB (before `split_pq_and_tapscript_vm_v1` ran).
        conn.execute(
            "DELETE FROM schema_migrations WHERE name = 'split_pq_and_tapscript_vm_v1'",
            [],
        )
        .unwrap();

        // Run init_schema twice to verify migration + idempotency.
        init_schema(&conn).unwrap();
        init_schema(&conn).unwrap();

        // A future large non-Taproot bare/P2WSH PQ spend inserted AFTER the
        // one-shot migration must stay `quantum_safe` across restarts.
        let tx_future_large_pq = "55".repeat(32);
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, detail_meta)
             VALUES (?1, 'quantum_safe', ?2, 500000, 450.0, 500000, 450.0, 4000, 3500, 1, 1, 1700000005, 985000,
                     '{\"pq_family\":\"hash_sig_pq\",\"pq_script_bytes\":12000,\"pq_op_count\":1500}')",
            params![tx_future_large_pq, q_bit],
        )
        .unwrap();
        init_schema(&conn).unwrap();

        let fetch = |txid: &str| -> (String, i64, String) {
            conn.query_row(
                "SELECT notable_type, flags, detail_meta FROM notable_txs WHERE txid = ?1",
                params![txid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };

        let (nt1, fl1, dm1) = fetch(&tx_pqsb);
        assert_eq!(nt1, "quantum_safe");
        assert_eq!(fl1, q_bit);
        assert!(dm1.contains("\"grind_pq_p2wsh\""));

        let (nt2, fl2, dm2) = fetch(&tx_pqb_bare);
        assert_eq!(nt2, "quantum_safe");
        assert_eq!(fl2, q_bit | ns_bit);
        assert!(dm2.contains("\"pqb_v1\""));

        let (nt3, fl3, dm3) = fetch(&tx_bitvm_ops);
        assert_eq!(nt3, "tapscript_vm");
        assert_eq!(fl3, t_bit | ns_bit);
        assert_eq!(fl3 & q_bit, 0);
        assert!(dm3.contains("\"tapscript_hash_ladder\""));

        let (nt4, fl4, dm4) = fetch(&tx_bitvm_bytes);
        assert_eq!(nt4, "tapscript_vm");
        assert_eq!(fl4, t_bit);
        assert_eq!(fl4 & q_bit, 0);
        assert!(dm4.contains("\"tapscript_hash_ladder\""));

        let (nt5, fl5, dm5) = fetch(&tx_future_large_pq);
        assert_eq!(nt5, "quantum_safe");
        assert_eq!(fl5, q_bit);
        assert!(dm5.contains("\"hash_sig_pq\""));

        // Verify counts & top leaderboards stay completely separated.
        assert_eq!(count_quantum_safe_notables(&conn).unwrap(), 3);
        let pq_top =
            query_notable_top(&conn, 0, 10, Some("quantum_safe"), false, false)
                .unwrap();
        assert_eq!(pq_top.len(), 3);
        let vm_top =
            query_notable_top(&conn, 0, 10, Some("tapscript_vm"), false, false)
                .unwrap();
        assert_eq!(vm_top.len(), 2);
        assert_eq!(vm_top[0].txid, tx_bitvm_ops);
    }

    #[test]
    fn daily_blocks_subsidy_matches_consensus_past_fifth_halving() {
        let conn = setup_db();
        // One block per distinct UTC day across eras 0, 1, 2, 3, 4, 5, 6, 32, 33, 64.
        let cases: &[(u64, u64, u64)] = &[
            (0, 1_700_000_000, 5_000_000_000),
            (210_000, 1_700_086_400, 2_500_000_000),
            (420_000, 1_700_172_800, 1_250_000_000),
            (630_000, 1_700_259_200, 625_000_000),
            (840_000, 1_700_345_600, 312_500_000),
            (1_050_000, 1_700_432_000, 156_250_000),
            (1_260_000, 1_700_518_400, 78_125_000),
            (6_720_000, 1_700_604_800, 1),
            (6_930_000, 1_700_691_200, 0),
            (13_440_000, 1_700_777_600, 0),
        ];
        for &(height, ts, _) in cases {
            insert_test_block(&conn, height, ts, 3_000_000, 100, 1000);
        }
        rebuild_daily_blocks_force(&conn).unwrap();

        let fast =
            query_daily_aggregates_fast(&conn, 0, 9_999_999_999).unwrap();
        let slow = query_daily_aggregates(&conn, 0, 9_999_999_999).unwrap();
        assert_eq!(fast.len(), cases.len());
        assert_eq!(slow.len(), cases.len());
        for (i, &(height, _, expected)) in cases.iter().enumerate() {
            assert_eq!(
                fast[i].total_subsidy, expected,
                "daily_blocks fast subsidy mismatch at height {height}"
            );
            assert_eq!(
                slow[i].total_subsidy, expected,
                "daily_blocks direct query subsidy mismatch at height {height}"
            );
        }
    }

    #[test]
    fn refresh_daily_day_removes_phantom_row_when_day_becomes_empty() {
        let conn = setup_db();
        let day_ts = 1_700_006_400; // 2023-11-15 UTC
        insert_test_block(&conn, 816_000, day_ts, 3_000_000, 200, 50_000);
        refresh_daily_day(&conn, day_ts).unwrap();

        let count_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM daily_blocks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count_before, 1);

        // Simulate a reorg deleting the only block on that UTC day.
        delete_block(&conn, 816_000).unwrap();
        refresh_daily_day(&conn, day_ts).unwrap();

        let count_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM daily_blocks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            count_after, 0,
            "refresh_daily_day must delete stale daily_blocks row when day becomes empty"
        );
    }

    #[test]
    fn unknown_notable_type_returns_empty_immediately() {
        let conn = setup_db();
        let txid = "ab".repeat(32);
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, coin_age_blocks)
             VALUES (?1, 'whale', 1, 100000000, 90000.0, 100000000, 90000.0,
                     1000, 200, 1, 2, 1700000000, 840000, 0)",
            params![txid],
        )
        .unwrap();

        let filter = NotableFilter {
            notable_type: Some("nonexistent_category".to_string()),
            ..Default::default()
        };
        assert!(query_notable_txs(&conn, &filter, 50, 0).unwrap().is_empty());
        assert_eq!(count_notable_txs(&conn, &filter).unwrap(), 0);
    }

    #[test]
    fn purge_retired_round_number_deletes_pure_and_promotes_multitag() {
        let conn = setup_db();
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_notable_flag_round
             ON notable_txs(first_seen DESC) WHERE (flags & 32) != 0;",
        )
        .unwrap();
        assert!(has_retired_round_number_index(&conn).unwrap());

        let pure_txid = "11".repeat(32);
        let multi_txid = "22".repeat(32);
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 matched_output_value, fee, vsize, input_count, output_count, first_seen, confirmed_height, coin_age_blocks)
             VALUES (?1, 'round_number', 32, 500000000, 250000.0, 500000000, 250000.0,
                     500000000, 1000, 200, 1, 2, 1700000001, 840000, 0)",
            params![pure_txid],
        )
        .unwrap();
        // Multi-tag: whale (1) | round_number (32) = 33, with primary stored as 'round_number'
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 matched_output_value, fee, vsize, input_count, output_count, first_seen, confirmed_height, coin_age_blocks)
             VALUES (?1, 'round_number', 33, 100000000000, 50000000.0, 100000000000, 50000000.0,
                     100000000000, 2000, 220, 1, 2, 1700000002, 840000, 0)",
            params![multi_txid],
        )
        .unwrap();

        // Even before purge, default query_notable_txs hides pure round_number rows.
        let before =
            query_notable_txs(&conn, &NotableFilter::default(), 50, 0).unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].txid, multi_txid);

        let (deleted, updated) =
            purge_retired_round_number_chunk(&conn, 100).unwrap();
        assert_eq!((deleted, updated), (1, 1));
        assert_eq!(
            purge_retired_round_number_chunk(&conn, 100).unwrap(),
            (0, 0)
        );

        let kept = query_notable_tx_by_txid(&conn, &multi_txid)
            .unwrap()
            .expect("multi-tag whale row preserved");
        assert_eq!(kept.flags, 1);
        assert_eq!(kept.notable_type, "whale");
        assert_eq!(kept.matched_output_value, 0);
        assert!(query_notable_tx_by_txid(&conn, &pure_txid)
            .unwrap()
            .is_none());

        drop_retired_round_number_index(&conn).unwrap();
        assert!(!has_retired_round_number_index(&conn).unwrap());
    }

    #[test]
    fn prune_old_notable_confirmed_hashes_keeps_recent_and_preserves_reorg_revocation(
    ) {
        let mut conn = setup_db();
        let tip = 980_000u64;
        let old_height = tip - NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS; // exactly at cutoff -> trimmed
        let recent_height = old_height + 1; // strictly newer -> kept
        let old_txid = "33".repeat(32);
        let recent_txid = "44".repeat(32);
        let mempool_txid = "55".repeat(32);
        let old_hash = "aa".repeat(32);
        let recent_hash = "bb".repeat(32);

        for (txid, h, hash_opt) in [
            (&old_txid, Some(old_height as i64), Some(old_hash.as_str())),
            (
                &recent_txid,
                Some(recent_height as i64),
                Some(recent_hash.as_str()),
            ),
            (&mempool_txid, None, None),
        ] {
            conn.execute(
                "INSERT INTO notable_txs
                    (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                     fee, vsize, input_count, output_count, first_seen, confirmed_height, confirmed_at, confirmed_hash, coin_age_blocks)
                 VALUES (?1, 'whale', 1, 100000000, 90000.0, 100000000, 90000.0,
                         1000, 200, 1, 2, 1700000000, ?2, 1700000100, ?3, 0)",
                params![txid, h, hash_opt],
            )
            .unwrap();
        }

        let trimmed =
            prune_old_notable_confirmed_hashes_chunk(&conn, tip, 100).unwrap();
        assert_eq!(trimmed, 1);
        assert_eq!(
            prune_old_notable_confirmed_hashes_chunk(&conn, tip, 100).unwrap(),
            0
        );

        let old_row =
            query_notable_tx_by_txid(&conn, &old_txid).unwrap().unwrap();
        assert_eq!(old_row.confirmed_height, Some(old_height));
        assert_eq!(old_row.confirmed_at, Some(1_700_000_100));
        assert_eq!(old_row.confirmed_hash, None);

        let recent_row = query_notable_tx_by_txid(&conn, &recent_txid)
            .unwrap()
            .unwrap();
        assert_eq!(recent_row.confirmed_height, Some(recent_height));
        assert_eq!(
            recent_row.confirmed_hash.as_deref(),
            Some(recent_hash.as_str())
        );

        // Reorg revocation on the recent tip block still works via idx_notable_txs_confirmed_hash.
        revoke_heartbeat_claims(&mut conn, &recent_hash).unwrap();
        let revoked = query_notable_tx_by_txid(&conn, &recent_txid)
            .unwrap()
            .unwrap();
        assert_eq!(revoked.confirmed_height, None);
        assert_eq!(revoked.confirmed_hash, None);

        reindex_notable_confirmed_hash(&conn).unwrap();
    }

    #[test]
    fn commit_live_block_atomic_writes_all_tables_and_rollups_in_one_tx() {
        let conn = setup_db();
        let false_tentative_txid = "cc".repeat(32);
        let flagged_txid = "dd".repeat(32);
        // Seed a false-tentative mempool row that should be pruned on commit.
        conn.execute(
            "INSERT INTO notable_txs
                (txid, notable_type, flags, value, value_usd, effective_value, effective_value_usd,
                 fee, vsize, input_count, output_count, first_seen, confirmed_height, coin_age_blocks)
             VALUES (?1, 'whale', 1, 100000000, 90000.0, 100000000, 90000.0,
                     1000, 200, 1, 2, 1750000000, NULL, 0)",
            params![false_tentative_txid],
        )
        .unwrap();

        let block = Block {
            hash: "ee".repeat(32),
            height: 900_000,
            time: 1_750_000_000,
            n_tx: 3,
            size: 1000,
            weight: 3000,
            difficulty: 100.0,
            ..Default::default()
        };
        let ext = BlockExtendedStats {
            height: 900_000,
            p2a_spend_count: 2,
            coinjoin_tx_count: 1,
            ..Default::default()
        };
        let ins = NotableTxInsert {
            txid: &flagged_txid,
            notable_type: "whale",
            flags: 1,
            fee: 5_000,
            vsize: 200,
            value: 50_000_000_000,
            max_output_value: 50_000_000_000,
            value_usd: 25_000_000.0,
            effective_value: 50_000_000_000,
            effective_value_usd: 25_000_000.0,
            matched_output_value: 0,
            input_count: 1,
            output_count: 2,
            witness_bytes: 100,
            inscription_bytes: 0,
            inscription_mime: None,
            op_return_text: None,
            first_seen: 1_750_000_000,
            confirmed_height: Some(900_000),
            confirmed_at: Some(1_750_000_000),
            confirmed_hash: Some(&block.hash),
            classifier_version: 3,
            coin_age_blocks: 0,
            nonstandard_reason: None,
            detail_meta: None,
        };

        let (upserted, removed, _) = commit_live_block_atomic(
            &conn,
            &block,
            Some(&ext),
            &[ins],
            &[false_tentative_txid.as_str()],
            &[],
        )
        .unwrap();
        assert_eq!((upserted, removed), (1, 1));
        assert_eq!(max_height(&conn).unwrap(), Some(900_000));
        assert!(query_notable_tx_by_txid(&conn, &false_tentative_txid)
            .unwrap()
            .is_none());
        let saved_notable = query_notable_tx_by_txid(&conn, &flagged_txid)
            .unwrap()
            .expect("flagged notable saved");
        assert_eq!(saved_notable.confirmed_height, Some(900_000));
        assert_eq!(
            saved_notable.confirmed_hash.as_deref(),
            Some(block.hash.as_str())
        );

        let p2a_spends: i64 = conn
            .query_row(
                "SELECT p2a_spend_count FROM block_extended_stats WHERE height = 900000",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(p2a_spends, 2);

        let daily_block_count: i64 = conn
            .query_row(
                "SELECT block_count FROM daily_blocks WHERE day = date(1750000000, 'unixepoch')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(daily_block_count, 1);

        let daily_cj: i64 = conn
            .query_row(
                "SELECT coinjoin_tx_count FROM daily_extended_stats WHERE date = date(1750000000, 'unixepoch')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(daily_cj, 1);
    }

    #[test]
    fn script_template_lifecycle_is_idempotent_and_chronological() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("tpl_test.db");
        let mut conn = open(&db_path).unwrap();

        let fp = crate::stats::script_parse::ScriptFingerprint {
            template_hash: "a1b2c3d4e5f60718293a4b5c6d7e8f90".to_string(),
            context: crate::stats::script_parse::ScriptContext::P2wsh,
            pq_match: crate::stats::script_parse::PqScriptMatch {
                family:
                    crate::stats::script_parse::PqScriptFamily::GrindPqP2wsh,
                script_bytes: 1985,
                opcodes: 337,
                commitments: 60,
                checksig_ops: 20,
                hash_ops: 40,
            },
            skeleton_summary: "<20B>\u{00d7}60 CODESEP SIZE <0x3a>".to_string(),
        };

        // 1. Live ZMQ mempool arrival: seen_count=1, confirmed_count=0.
        let out1 = record_script_template_observation(
            &conn,
            &fp,
            "tx_live_1",
            None,
            1_700_000_100,
        )
        .unwrap();
        assert!(out1.inserted_new_tx);
        assert!(!out1.newly_confirmed);
        assert!(out1.is_first_sighting);
        assert_eq!(out1.seen_count, 1);
        assert_eq!(out1.confirmed_count, 0);

        // 2. Duplicate ZMQ delivery for same txid is a strict no-op.
        let dup = record_script_template_observation(
            &conn,
            &fp,
            "tx_live_1",
            None,
            1_700_000_105,
        )
        .unwrap();
        assert!(!dup.inserted_new_tx);
        assert!(!dup.newly_confirmed);
        assert_eq!(dup.seen_count, 1);
        assert_eq!(dup.confirmed_count, 0);

        // 3. Same tx confirms in block #979,500 even with block_time earlier than
        //    ZMQ first_seen: confirmed_count -> 1, seen_count STAYS 1, and
        //    last_seen_height upgrades from None!
        let conf = record_script_template_observation(
            &conn,
            &fp,
            "tx_live_1",
            Some(979_500),
            1_700_000_050,
        )
        .unwrap();
        assert!(!conf.inserted_new_tx);
        assert!(conf.newly_confirmed);
        assert_eq!(conf.seen_count, 1);
        assert_eq!(conf.confirmed_count, 1);
        let after_conf =
            query_script_template_by_hash(&conn, &fp.template_hash)
                .unwrap()
                .unwrap();
        assert_eq!(
            after_conf.last_seen_height,
            Some(979_500),
            "confirming latest tx must upgrade last_seen_height even if block_time < mempool first_seen"
        );

        // 4. Re-reconciling the same confirmed block is a strict no-op.
        let reconf = record_script_template_observation(
            &conn,
            &fp,
            "tx_live_1",
            Some(979_500),
            1_700_000_600,
        )
        .unwrap();
        assert!(!reconf.inserted_new_tx);
        assert!(!reconf.newly_confirmed);
        assert_eq!(reconf.seen_count, 1);
        assert_eq!(reconf.confirmed_count, 1);

        // 5. Out-of-order historical backfill from an EARLIER block #978,542
        //    updates first_seen_* while preserving last_seen_* at #979,500.
        let hist = record_script_template_observation(
            &conn,
            &fp,
            "tx_hist_0",
            Some(978_542),
            1_699_000_000,
        )
        .unwrap();
        assert!(hist.inserted_new_tx);
        assert!(hist.newly_confirmed);
        assert_eq!(hist.seen_count, 2);
        assert_eq!(hist.confirmed_count, 2);

        let tpl = query_script_template_by_hash(&conn, &fp.template_hash)
            .unwrap()
            .unwrap();
        assert_eq!(tpl.first_seen_txid, "tx_hist_0");
        assert_eq!(tpl.first_seen_height, Some(978_542));
        assert_eq!(tpl.last_seen_txid, "tx_live_1");
        assert_eq!(tpl.last_seen_height, Some(979_500));
        assert_eq!(tpl.seen_count, 2);
        assert_eq!(tpl.confirmed_count, 2);

        // Prefix resolution works for 8-char short hashes.
        assert_eq!(
            resolve_script_template_prefix(&conn, "#A1B2C3D4").unwrap(),
            Some(fp.template_hash.clone())
        );

        // 6. Stale unconfirmed tx pruning removes mempool-only sightings and orphaned templates.
        let mut fp_orphan = fp.clone();
        fp_orphan.template_hash =
            "deadbeefdeadbeefdeadbeefdeadbeef".to_string();
        record_script_template_observation(
            &conn,
            &fp_orphan,
            "tx_stale_orphan",
            None,
            1_000_000,
        )
        .unwrap();
        let pruned =
            prune_stale_unconfirmed_script_templates(&mut conn, 1_500_000)
                .unwrap();
        assert_eq!(pruned, 1);
        assert!(
            query_script_template_by_hash(&conn, &fp_orphan.template_hash)
                .unwrap()
                .is_none(),
            "orphaned unconfirmed template must be deleted on prune"
        );
        // Confirmed template remains untouched.
        assert_eq!(
            query_script_template_by_hash(&conn, &fp.template_hash)
                .unwrap()
                .unwrap()
                .seen_count,
            2
        );

        // 7. Re-opening DB (restart #2) is idempotent and preserves migration sentinel.
        assert!(!is_schema_migration_applied(
            &conn,
            SCRIPT_TEMPLATES_BACKFILL_MIGRATION
        )
        .unwrap());
        mark_schema_migration_applied(
            &conn,
            SCRIPT_TEMPLATES_BACKFILL_MIGRATION,
        )
        .unwrap();
        drop(conn);
        let conn2 = open(&db_path).unwrap();
        assert!(is_schema_migration_applied(
            &conn2,
            SCRIPT_TEMPLATES_BACKFILL_MIGRATION
        )
        .unwrap());
        assert_eq!(load_all_script_templates(&conn2).unwrap().len(), 1);

        // 8. Backfill candidate queries MUST use partial indexes, never a full scan on notable_txs.
        for (bit, expected_idx) in [
            (4_194_304u32, "idx_notable_flag_quantum_safe"),
            (67_108_864u32, "idx_notable_flag_tapscript_vm"),
        ] {
            let sql = format!(
                "EXPLAIN QUERY PLAN
                 SELECT n.txid, n.confirmed_height, COALESCE(n.confirmed_at, n.first_seen) AS eff_ts, n.first_seen
                 FROM notable_txs n
                 WHERE (n.flags & {bit}) != 0
                   AND NOT EXISTS (
                       SELECT 1 FROM script_template_txs st WHERE st.txid = n.txid
                   )"
            );
            let mut plan_stmt = conn2.prepare(&sql).unwrap();
            let plan_lines: Vec<String> = plan_stmt
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let joined = plan_lines.join("\n");
            assert!(
                joined.contains(expected_idx),
                "expected {expected_idx} in plan:\n{joined}"
            );
        }

        // 9. Lookout ?template=<hash> list & count queries MUST drive from
        // `script_template_txs` via IN subquery, never a full scan on `notable_txs`.
        for sql in [
            "EXPLAIN QUERY PLAN
             SELECT txid FROM notable_txs
             WHERE txid IN (SELECT txid FROM script_template_txs WHERE template_hash = 'a1b2c3d4a1b2c3d4a1b2c3d4a1b2c3d4')
             ORDER BY first_seen DESC LIMIT 50 OFFSET 0",
            "EXPLAIN QUERY PLAN
             SELECT COUNT(*) FROM notable_txs
             WHERE txid IN (SELECT txid FROM script_template_txs WHERE template_hash = 'a1b2c3d4a1b2c3d4a1b2c3d4a1b2c3d4')",
        ] {
            let mut stmt = conn2.prepare(sql).unwrap();
            let lines: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let joined = lines.join("\n");
            assert!(
                !joined.contains("SCAN notable_txs"),
                "template filter must not full-scan notable_txs:\n{joined}"
            );
        }
    }

    #[test]
    fn almanac_day_and_bounded_lookout_queries_use_targeted_indexes() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();

        let day_start = 1_713_571_200u64; // 2024-04-20T00:00:00Z
        let day_end = day_start + 86_400;
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, size, weight, tx_count, total_fees, total_output_value, median_fee_rate, miner, difficulty)
             VALUES (840000, 'h840000', ?1, 2000000, 3990000, 3050, 3762560000, 500000000000, 1200.0, 'ViaBTC', 86000000000000.0)",
            params![day_start + 300],
        )
        .unwrap();

        let day = query_almanac_day(&conn, day_start, day_end, 2024)
            .unwrap()
            .expect("2024-04-20 row");
        assert_eq!(day.0, 2024);
        assert_eq!(day.1, 1);
        assert_eq!(day.2, 3050);
        assert_eq!(day.10, 840_000);
        assert_eq!(day.11, 840_000);

        // Verify bounded Almanac query hits idx_blocks_timestamp, never SCAN blocks.
        let almanac_plan: Vec<String> = conn
            .prepare(
                "EXPLAIN QUERY PLAN
                 SELECT COUNT(*) FROM blocks WHERE timestamp >= ?1 AND timestamp < ?2",
            )
            .unwrap()
            .query_map(params![day_start as i64, day_end as i64], |r| {
                r.get::<_, String>(3)
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let almanac_joined = almanac_plan.join("\n");
        assert!(
            almanac_joined.contains("idx_blocks_timestamp"),
            "almanac day query must use idx_blocks_timestamp:\n{almanac_joined}"
        );

        // Verify bounded Lookout stats & leaderboard seek idx_notable_first_seen
        // instead of scanning idx_notable_eff_value_usd across all history.
        for sql in [
            "EXPLAIN QUERY PLAN
             SELECT txid, effective_value_usd FROM notable_txs
             WHERE first_seen >= 1700000000
             ORDER BY +effective_value_usd DESC LIMIT 1",
            "EXPLAIN QUERY PLAN
             SELECT txid FROM notable_txs
             WHERE (flags & ~32) != 0 AND first_seen >= 1700000000
             ORDER BY +effective_value_usd DESC LIMIT 10",
            "EXPLAIN QUERY PLAN
             SELECT txid FROM notable_txs
             WHERE (flags & 1048576) != 0 AND first_seen >= 1700000000
             ORDER BY +coin_age_blocks DESC, first_seen DESC LIMIT 10",
        ] {
            let lines: Vec<String> = conn
                .prepare(sql)
                .unwrap()
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let joined = lines.join("\n");
            assert!(
                joined.contains("idx_notable_first_seen")
                    || joined.contains("idx_notable_flag_dormant"),
                "bounded Lookout query must seek a first_seen index:\n{joined}"
            );
            assert!(
                !joined.contains("idx_notable_eff_value_usd")
                    && !joined.contains("idx_notable_dormant_age"),
                "bounded Lookout query must not scan historical value/age index:\n{joined}"
            );
        }

        // Verify rare partial-indexed Lookout ALL queries & Empty Blocks range
        // queries use their tiny partial indexes rather than scanning millions
        // of rows down idx_notable_eff_value_usd or idx_blocks_timestamp.
        for (sql, expected_idx) in [
            (
                "EXPLAIN QUERY PLAN
                 SELECT txid FROM notable_txs
                 WHERE (flags & 4194304) != 0
                 ORDER BY +effective_value_usd DESC, first_seen DESC LIMIT 10",
                "idx_notable_flag_quantum_safe",
            ),
            (
                "EXPLAIN QUERY PLAN
                 SELECT txid FROM notable_txs
                 WHERE (flags & 67108864) != 0
                 ORDER BY +effective_value_usd DESC, first_seen DESC LIMIT 10",
                "idx_notable_flag_tapscript_vm",
            ),
            (
                "EXPLAIN QUERY PLAN
                 SELECT height, timestamp, miner FROM blocks
                 WHERE tx_count <= 1 AND +timestamp >= 0 AND +timestamp <= 4000000000
                 ORDER BY height DESC LIMIT 50",
                "idx_blocks_empty_height",
            ),
        ] {
            let lines: Vec<String> = conn
                .prepare(sql)
                .unwrap()
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let joined = lines.join("\n");
            assert!(
                joined.contains(expected_idx),
                "expected partial index {expected_idx}:\n{joined}"
            );
        }
    }

    #[test]
    fn query_daily_output_volumes_matches_raw_blocks_across_ranges() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        // Span 45 days so the long-range hybrid path (`> 31` days) triggers.
        // Day 0: 2024-01-01 (day_num = 19723, ts = 1_704_067_200)
        let d0: u64 = 1_704_067_200;
        let blocks = [
            // Day 0: two blocks, one before noon and one after noon
            (1u64, d0 + 3_600, 100_000_000u64),
            (2u64, d0 + 50_000, 250_000_000u64),
            // Day 10: interior full day
            (3u64, d0 + 10 * 86_400 + 1_000, 500_000_000u64),
            // Day 20: empty block (0 output volume)
            (4u64, d0 + 20 * 86_400 + 1_000, 0u64),
            // Day 44: two blocks, one before noon and one after noon
            (5u64, d0 + 44 * 86_400 + 10_000, 400_000_000u64),
            (6u64, d0 + 44 * 86_400 + 70_000, 600_000_000u64),
        ];
        for (h, ts, vol) in blocks {
            conn.execute(
                "INSERT INTO blocks (height, hash, timestamp, size, weight, tx_count, total_fees, total_output_value, median_fee_rate, miner, difficulty)
                 VALUES (?1, ?2, ?3, 1000, 4000, 2, 1000, ?4, 1.0, 'Foundry', 1.0)",
                params![h, format!("h{h}"), ts, vol],
            )
            .unwrap();
        }

        let to_map =
            |rows: Vec<(i64, u64)>| -> std::collections::BTreeMap<i64, u64> {
                rows.into_iter().collect()
            };

        // Reversed range returns empty.
        assert!(query_daily_output_volumes(&conn, d0 + 100, d0)
            .unwrap()
            .is_empty());

        // Partial boundaries spanning > 31 days: excludes block 1 (before
        // from_ts) and block 6 (after to_ts).
        let partial_from = d0 + 40_000;
        let partial_to = d0 + 44 * 86_400 + 40_000;
        let full_from = d0;
        let full_to = d0 + 44 * 86_400 + 86_399;
        let short_from = d0;
        let short_to = d0 + 12 * 86_400;

        // Baseline: daily_blocks is empty, so all queries scan `blocks`.
        let raw_all =
            to_map(query_daily_output_volumes(&conn, 0, u64::MAX).unwrap());
        let raw_partial = to_map(
            query_daily_output_volumes(&conn, partial_from, partial_to)
                .unwrap(),
        );
        let raw_full = to_map(
            query_daily_output_volumes(&conn, full_from, full_to).unwrap(),
        );
        let raw_short = to_map(
            query_daily_output_volumes(&conn, short_from, short_to).unwrap(),
        );

        assert_eq!(raw_all.len(), 3);
        assert_eq!(raw_all[&((d0 / 86_400) as i64)], 350_000_000);
        assert_eq!(raw_partial[&((d0 / 86_400) as i64)], 250_000_000);
        assert_eq!(raw_partial[&((d0 / 86_400 + 10) as i64)], 500_000_000);
        assert_eq!(raw_partial[&((d0 / 86_400 + 44) as i64)], 400_000_000);

        // Now populate daily_blocks and verify bit-for-bit parity on every path.
        rebuild_all_daily_blocks(&conn).unwrap();
        assert!(daily_blocks_matches_blocks_count(&conn).unwrap());

        assert_eq!(
            to_map(query_daily_output_volumes(&conn, 0, u64::MAX).unwrap()),
            raw_all,
            "ALL path must match raw blocks"
        );
        assert_eq!(
            to_map(
                query_daily_output_volumes(&conn, partial_from, partial_to)
                    .unwrap()
            ),
            raw_partial,
            "hybrid partial-boundary path must match raw blocks"
        );
        assert_eq!(
            to_map(
                query_daily_output_volumes(&conn, full_from, full_to).unwrap()
            ),
            raw_full,
            "full-day-aligned bounded path must match raw blocks"
        );
        assert_eq!(
            to_map(
                query_daily_output_volumes(&conn, short_from, short_to)
                    .unwrap()
            ),
            raw_short,
            "short-range path must match raw blocks"
        );
        // Far-future upper bounds (`u64::MAX` and year > 9999) must not panic
        // in chrono or break 4-digit YYYY-MM-DD text ordering.
        assert_eq!(
            to_map(query_daily_output_volumes(&conn, d0, u64::MAX).unwrap()),
            raw_all,
            "bounded-start u64::MAX end must match raw blocks without panicking"
        );
        assert_eq!(
            to_map(
                query_daily_output_volumes(&conn, d0, 300_000_000_000).unwrap()
            ),
            raw_all,
            "five-digit year upper bound must fall back to raw blocks"
        );
    }
}
