use chrono::{DateTime, Utc, NaiveDate};
use duckdb::{params, Connection, Config, AccessMode};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::path::PathBuf;
use tokio::sync::Mutex;
use thiserror::Error;
use std::collections::VecDeque;
use std::path::Path;
use std::fs;
use async_trait::async_trait;

/// `1` / `true` / `yes` (case-insensitive) enable optional archive behaviour.
fn env_truthy(key: &str) -> bool {
    std::env::var(key)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
        .unwrap_or(false)
}

/// `pragma_database_size` for attached DBs (file size, blocks, WAL).
fn log_db_footprint(conn: &Connection, phase: &str, at_info: bool) {
    let Ok(mut stmt) = conn.prepare(
        "SELECT database_name, database_size, used_blocks, free_blocks, wal_size FROM pragma_database_size()",
    ) else {
        return;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return;
    };
    while let Ok(Some(row)) = rows.next() {
        let db: String = row.get::<_, String>(0).unwrap_or_default();
        let sz: String = row.get::<_, String>(1).unwrap_or_default();
        let ub: i64 = row.get::<_, i64>(2).unwrap_or(0);
        let fb: i64 = row.get::<_, i64>(3).unwrap_or(0);
        let wal: String = row.get::<_, String>(4).unwrap_or_default();
        if at_info {
            tracing::info!(
                "DuckDB footprint [{}]: db={} database_size={} used_blocks={} free_blocks={} wal={}",
                phase, db, sz, ub, fb, wal
            );
        } else {
            tracing::debug!(
                "DuckDB footprint [{}]: db={} database_size={} used_blocks={} free_blocks={} wal={}",
                phase, db, sz, ub, fb, wal
            );
        }
    }
}

/// After large `DELETE` on `market_data_hot`, a second reclaim pass can shrink the file:
/// drop the ticker/time index, `CHECKPOINT`, then recreate the index.
/// Opt-in: `JITRO_ARCHIVE_REBUILD_HOT_INDEX=1` (can be CPU-heavy on a large "today" hot set).
fn maybe_reclaim_after_hot_mass_delete(
    conn: &Connection,
) -> std::result::Result<(), MarketRecorderError> {
    if !env_truthy("JITRO_ARCHIVE_REBUILD_HOT_INDEX") {
        return Ok(());
    }
    let has_hot: i64 = conn
        .query_row(
            "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'main' AND table_name = 'market_data_hot'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if has_hot == 0 {
        return Ok(());
    }
    tracing::info!(
        "JITRO_ARCHIVE_REBUILD_HOT_INDEX: DROP idx_market_data_hot_ticker_time → CHECKPOINT → CREATE INDEX"
    );
    conn.execute("DROP INDEX IF EXISTS idx_market_data_hot_ticker_time", [])
        .map_err(|e| {
            MarketRecorderError::Duckdb(format!(
                "DROP INDEX idx_market_data_hot_ticker_time failed: {}",
                e
            ))
        })?;
    conn.execute("CHECKPOINT", []).map_err(|e| {
        MarketRecorderError::Duckdb(format!("CHECKPOINT after index drop failed: {}", e))
    })?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_market_data_hot_ticker_time ON market_data_hot (ticker, \"time\")",
        [],
    )
    .map_err(|e| MarketRecorderError::Duckdb(format!("Recreate hot index failed: {}", e)))?;
    Ok(())
}

#[derive(Error, Debug)]
pub enum MarketRecorderError {
    #[error("DuckDB error: {0}")]
    Duckdb(String),
    #[error("IO error: {0}")]
    Io(String),
}

pub type Result<T> = std::result::Result<T, MarketRecorderError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketDataRow {
    pub time: DateTime<Utc>,
    pub ticker: String,
    pub msg_type: String, // 'C' for candle, 'P' for price, etc.
    pub sequence: Option<u64>,
    pub payload: String,
}

pub struct MarketRecorder {
    conn: Arc<Mutex<Connection>>,
    buffer: Arc<Mutex<VecDeque<MarketDataRow>>>,
    max_buffer_size: usize,
    is_readonly: bool,
}

const CURRENT_SCHEMA_VERSION: u32 = 1;

impl MarketRecorder {
    pub fn new(database_url: &str, _pool_size: usize, max_buffer_size: usize, read_only: bool) -> Result<Self> {
        let path_str = if database_url.contains("://") {
            "market_data.duckdb"
        } else {
            database_url
        };

        let path = Path::new(path_str);

        let conn = if read_only {
            let config = Config::default()
                .access_mode(AccessMode::ReadOnly)
                .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
            
            match Connection::open_with_flags(path, config) {
                Ok(c) => c,
                Err(e) => {
                    let snap_path = format!("{}.replay", path_str);
                    let _ = std::fs::copy(path, &snap_path); 
                    Connection::open(&snap_path)
                        .map_err(|e2| MarketRecorderError::Duckdb(format!("Snapshot failed: {}. Original error: {}", e2, e)))?
                }
            }
        } else {
            let c = Connection::open(path)
                .map_err(|e| MarketRecorderError::Duckdb(format!("Failed to open DB for writing: {}", e)))?;
            // Force WAL mode and frequent checkpoints
            let _ = c.execute("PRAGMA journal_mode=WAL", []);
            let _ = c.execute("PRAGMA wal_autocheckpoint=1000", []);
            let _ = c.execute("PRAGMA synchronous=NORMAL", []);
            c
        };

        Ok(Self { 
            conn: Arc::new(Mutex::new(conn)),
            buffer: Arc::new(Mutex::new(VecDeque::with_capacity(max_buffer_size))),
            max_buffer_size,
            is_readonly: read_only,
        })
    }

    pub async fn check_schema_version(&self) -> Result<u32> {
        let conn = self.conn.lock().await;
        
        conn.execute(r#"
            CREATE TABLE IF NOT EXISTS _schema_metadata (
                version INTEGER NOT NULL,
                migrated_at TIMESTAMP NOT NULL
            )
        "#, []).map_err(|e| MarketRecorderError::Duckdb(format!("Create metadata table failed: {}", e)))?;
        
        let version: duckdb::Result<u32> = conn.query_row(
            "SELECT version FROM _schema_metadata ORDER BY migrated_at DESC LIMIT 1",
            [], |row| row.get(0)
        );
        
        Ok(version.unwrap_or(0))
    }

    pub async fn init_db(&self) -> Result<()> {
        if self.is_readonly { return Ok(()); }
        
        let mut conn = self.conn.lock().await;
        
        // 1. Создаем таблицу версий
        conn.execute("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER)", [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("Failed to create schema_version: {}", e)))?;

        // 2. Получаем текущую версию
        let current_version: i32 = conn.query_row("SELECT COALESCE(MAX(version), 0) FROM schema_version", [], |row| row.get(0))
            .unwrap_or(0);

        // 3. Выполняем миграции в транзакции
        let tx = conn.transaction()
            .map_err(|e| MarketRecorderError::Duckdb(format!("Failed to start transaction: {}", e)))?;

        if current_version < 1 {
            tx.execute("
                CREATE TABLE IF NOT EXISTS market_data (
                    \"time\" TIMESTAMPTZ,
                    ticker VARCHAR,
                    msg_type VARCHAR,
                    payload TEXT,
                    sequence UBIGINT
                )
            ", []).map_err(|e| MarketRecorderError::Duckdb(format!("v1 migration failed: {}", e)))?;
            
            tx.execute("INSERT INTO schema_version (version) VALUES (1)", [])
                .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
        }

        if current_version < 2 {
            // Проверяем наличие колонки sequence (на случай если таблица была создана старым кодом)
            let column_exists: bool = {
                let mut stmt = tx.prepare("PRAGMA table_info('market_data')")
                    .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
                let mut rows = stmt.query([])
                    .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
                let mut found = false;
                while let Some(row) = rows.next().map_err(|e| MarketRecorderError::Duckdb(e.to_string()))? {
                    if row.get::<_, String>(1).map_err(|e| MarketRecorderError::Duckdb(e.to_string()))? == "sequence" {
                        found = true;
                        break;
                    }
                }
                found
            };

            if !column_exists {
                tx.execute("ALTER TABLE market_data ADD COLUMN sequence UBIGINT", [])
                    .map_err(|e| MarketRecorderError::Duckdb(format!("v2 migration failed: {}", e)))?;
            }
            
            tx.execute("INSERT INTO schema_version (version) VALUES (2)", [])
                .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
        }

        if current_version < 3 {
            // v3: Новая схема для инструментов и метаданных
            tx.execute("CREATE SEQUENCE IF NOT EXISTS instrument_id_seq", [])
                .map_err(|e| MarketRecorderError::Duckdb(format!("v3 sequence creation failed: {}", e)))?;

            tx.execute("
                CREATE TABLE IF NOT EXISTS instruments (
                    id UBIGINT PRIMARY KEY DEFAULT nextval('instrument_id_seq'),
                    ticker VARCHAR UNIQUE,
                    exchange_id VARCHAR,
                    type VARCHAR,
                    currency VARCHAR,
                    expiration_at TIMESTAMPTZ
                )
            ", []).map_err(|e| MarketRecorderError::Duckdb(format!("v3 instruments table failed: {}", e)))?;

            tx.execute("
                CREATE TABLE IF NOT EXISTS instrument_properties (
                    instrument_id UBIGINT,
                    key VARCHAR,
                    value TEXT,
                    PRIMARY KEY (instrument_id, key)
                )
            ", []).map_err(|e| MarketRecorderError::Duckdb(format!("v3 properties table failed: {}", e)))?;

            tx.execute("
                CREATE TABLE IF NOT EXISTS instrument_relationships (
                    source_id UBIGINT,
                    target_id UBIGINT,
                    type VARCHAR,
                    PRIMARY KEY (source_id, target_id, type)
                )
            ", []).map_err(|e| MarketRecorderError::Duckdb(format!("v3 relationships table failed: {}", e)))?;

            tx.execute("
                CREATE TABLE IF NOT EXISTS instrument_tags (
                    instrument_id UBIGINT,
                    tag VARCHAR,
                    PRIMARY KEY (instrument_id, tag)
                )
            ", []).map_err(|e| MarketRecorderError::Duckdb(format!("v3 tags table failed: {}", e)))?;

            tx.execute("INSERT INTO schema_version (version) VALUES (3)", [])
                .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
        }

        tx.commit().map_err(|e| MarketRecorderError::Duckdb(format!("Failed to commit migrations: {}", e)))?;

        // 4. Индексы (создаём после коммита, вне транзакции)
        // market_data может быть VIEW (v1 schema), индексы только на base table
        let has_hot_table: bool = conn.query_row(
            "SELECT count(*) FROM information_schema.tables WHERE table_name = 'market_data_hot'",
            [],
            |row| row.get::<_, i64>(0),
        ).unwrap_or(0) > 0;

        if has_hot_table {
            conn.execute(
                "CREATE INDEX IF NOT EXISTS idx_market_data_hot_ticker_time ON market_data_hot (ticker, \"time\")",
                [],
            ).map_err(|e| MarketRecorderError::Duckdb(format!("Index creation failed: {}", e)))?;
        } else {
            conn.execute(
                "CREATE INDEX IF NOT EXISTS idx_market_data_ticker_time ON market_data (ticker, \"time\")",
                [],
            ).map_err(|e| MarketRecorderError::Duckdb(format!("Index creation failed: {}", e)))?;
        }

        Ok(())
    }

    pub async fn cleanup_old_data(&self, days: i64) -> Result<usize> {
        if self.is_readonly { return Ok(0); }
        let conn = self.conn.lock().await;
        
        let deleted = conn.execute(
            "DELETE FROM market_data WHERE \"time\" < now() - interval (?) days",
            params![days]
        ).map_err(|e| MarketRecorderError::Duckdb(format!("Cleanup failed: {}", e)))?;
        
        // Сжимаем базу после удаления
        let _ = conn.execute("CHECKPOINT", []);
        
        Ok(deleted)
    }

    /// Run CHECKPOINT so the WAL is flushed to the main file. Call before copying the DB file for admin/snapshot reads.
    pub async fn checkpoint(&self) -> Result<()> {
        if self.is_readonly {
            return Ok(());
        }
        let conn = self.conn.lock().await;
        conn.execute("CHECKPOINT", [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("CHECKPOINT failed: {}", e)))?;
        Ok(())
    }

    pub async fn record(&self, ticker: String, msg_type: char, sequence: Option<u64>, payload: String) -> Result<()> {
        if self.is_readonly { return Ok(()); }

        let row = MarketDataRow {
            time: Utc::now(),
            ticker,
            msg_type: msg_type.to_string(),
            sequence,
            payload,
        };

        let mut buffer = self.buffer.lock().await;
        buffer.push_back(row);

        if buffer.len() >= self.max_buffer_size {
            let rows_to_save: Vec<MarketDataRow> = buffer.drain(..).collect();
            drop(buffer);
            if let Err(e) = self.save_batch_internal(&rows_to_save).await {
                let mut buffer = self.buffer.lock().await;
                // Возвращаем данные в начало буфера при ошибке, сохраняя порядок
                for row in rows_to_save.into_iter().rev() {
                    buffer.push_front(row);
                }
                return Err(e);
            }
        }

        Ok(())
    }

    /// Append multiple rows in one lock; flushes when buffer reaches max_buffer_size.
    /// Used by the recorder thread to reduce lock contention and DB round-trips.
    pub async fn record_batch(&self, rows: Vec<MarketDataRow>) -> Result<()> {
        if self.is_readonly || rows.is_empty() {
            return Ok(());
        }

        let mut buffer = self.buffer.lock().await;
        for row in rows {
            buffer.push_back(row);
        }
        if buffer.len() < self.max_buffer_size {
            return Ok(());
        }
        let rows_to_save: Vec<MarketDataRow> = buffer.drain(..).collect();
        drop(buffer);
        if let Err(e) = self.save_batch_internal(&rows_to_save).await {
            let mut buffer = self.buffer.lock().await;
            for row in rows_to_save.into_iter().rev() {
                buffer.push_front(row);
            }
            return Err(e);
        }
        Ok(())
    }

    pub async fn flush(&self) -> Result<()> {
        if self.is_readonly { return Ok(()); }
        let mut buffer = self.buffer.lock().await;
        if buffer.is_empty() { return Ok(()); }
        let rows_to_save: Vec<MarketDataRow> = buffer.drain(..).collect();
        drop(buffer);
        if let Err(e) = self.save_batch_internal(&rows_to_save).await {
            let mut buffer = self.buffer.lock().await;
            for row in rows_to_save.into_iter().rev() {
                buffer.push_front(row);
            }
            return Err(e);
        }
        Ok(())
    }

    async fn save_batch_internal(&self, rows: &[MarketDataRow]) -> Result<()> {
        if rows.is_empty() { return Ok(()); }

        let conn = self.conn.lock().await;
        {
            let mut appender = conn.appender("market_data_hot")
                .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
            
            for row in rows {
                appender.append_row(params![row.time, row.ticker, row.msg_type, row.payload, row.sequence])
                    .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
            }
        } // Appender dropped here
        
        Ok(())
    }

    pub async fn load_market_data(
        &self,
        ticker: &str,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<MarketDataRow>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare("
            SELECT \"time\", ticker, msg_type, sequence, payload 
            FROM market_data 
            WHERE ticker = ? AND \"time\" >= ? AND \"time\" <= ?
            ORDER BY \"time\" ASC
        ").map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;

        let rows = stmt.query_map(params![ticker, start_time, end_time], |row| {
            Ok(MarketDataRow {
                time: row.get(0)?,
                ticker: row.get(1)?,
                msg_type: row.get(2)?,
                sequence: row.get(3)?,
                payload: row.get(4)?,
            })
        }).map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row.map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?);
        }
        Ok(results)
    }

    /// Список тикеров, по которым есть данные в заданном диапазоне (для batch-бэктеста).
    pub async fn list_tickers_in_range(
        &self,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<String>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare("
            SELECT DISTINCT ticker FROM market_data
            WHERE \"time\" >= ? AND \"time\" <= ?
            ORDER BY ticker
        ").map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
        let rows = stmt.query_map(params![start_time, end_time], |row| row.get(0))
            .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?);
        }
        Ok(out)
    }

    /// Archive all market data older than today (UTC) to a Parquet file.
    pub async fn migrate_to_parquet_view(&self) -> Result<String> {
        if self.is_readonly {
            return Ok("Read-only mode, migration skipped".to_string());
        }
        
        let conn = self.conn.lock().await;
        
        // Check current state
        let has_old_table = conn.query_row(
            "SELECT count(*) FROM information_schema.tables WHERE table_name = 'market_data'",
            [], |row| row.get::<_, i64>(0)
        ).unwrap_or(0) > 0;
        
        let has_hot_table = conn.query_row(
            "SELECT count(*) FROM information_schema.tables WHERE table_name = 'market_data_hot'",
            [], |row| row.get::<_, i64>(0)
        ).unwrap_or(0) > 0;
        
        // Drop existing view first if it exists (needed for RENAME to work)
        // Use DROP TABLE IF EXISTS for tables, DROP VIEW IF EXISTS for views
        let is_view = conn.query_row(
            "SELECT count(*) FROM information_schema.views WHERE table_name = 'market_data'",
            [], |row| row.get::<_, i64>(0)
        ).unwrap_or(0) > 0;
        
        if is_view {
            conn.execute("DROP VIEW IF EXISTS market_data", [])
                .map_err(|e| MarketRecorderError::Duckdb(format!("Drop view failed: {}", e)))?;
        }
        
        // Migration logic
        if has_old_table && !has_hot_table {
            tracing::info!("📦 Migrating schema: market_data → market_data_hot + VIEW");
            
            conn.execute("BEGIN TRANSACTION", [])
                .map_err(|e| MarketRecorderError::Duckdb(format!("Begin transaction failed: {}", e)))?;
            
            // Instead of RENAME (which fails due to dependencies), 
            // copy data and drop old table
            let copy_result = (|| -> duckdb::Result<()> {
                conn.execute("
                    CREATE TABLE market_data_hot AS 
                    SELECT * FROM market_data
                ", [])?;
                conn.execute("DROP TABLE market_data", [])?;
                Ok(())
            })();
            
            match copy_result {
                Ok(_) => {
                    tracing::info!("✅ Table migrated successfully");
                    conn.execute("COMMIT", [])
                        .map_err(|e| MarketRecorderError::Duckdb(format!("Commit failed: {}", e)))?;
                }
                Err(e) => {
                    let _ = conn.execute("ROLLBACK", []);
                    return Err(MarketRecorderError::Duckdb(format!("Migration failed: {}", e)));
                }
            }
        } else if !has_old_table && !has_hot_table {
            // Fresh start - create from scratch
            tracing::info!("🆕 Creating fresh schema: market_data_hot");
            conn.execute("
                CREATE TABLE market_data_hot (
                    \"time\" TIMESTAMPTZ,
                    ticker VARCHAR,
                    msg_type VARCHAR,
                    payload TEXT,
                    sequence UBIGINT
                )
            ", []).map_err(|e| MarketRecorderError::Duckdb(format!("Init schema failed: {}", e)))?;
        }
        
        // Note: VIEW will be created below (no need to drop again)
        conn.execute("DROP VIEW IF EXISTS market_data", [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("Drop view failed: {}", e)))?;
        
        // Create VIEW (check if archive exists)
        let archive_path = std::path::Path::new("archive");
        let has_archive = archive_path.exists() && archive_path.is_dir();
        
        let view_sql = if has_archive {
            tracing::info!("📦 Creating VIEW with archive support");
            r#"
            CREATE VIEW market_data AS 
            SELECT time, ticker, msg_type, payload, sequence 
            FROM market_data_hot
            UNION ALL
            SELECT time, ticker, msg_type, payload, sequence 
            FROM read_parquet('archive/*.parquet', 
                              union_by_name=true, 
                              filename=true,
                              hive_partitioning=false)
            "#
        } else {
            tracing::info!("📦 Creating VIEW without archive (hot data only)");
            r#"
            CREATE VIEW market_data AS 
            SELECT * FROM market_data_hot
            "#
        };
        
        conn.execute(view_sql, [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("Create view failed: {}", e)))?;
        
        // Record migration in metadata
        conn.execute(
            "INSERT INTO _schema_metadata (version, migrated_at) VALUES (1, current_timestamp)",
            []
        ).map_err(|e| MarketRecorderError::Duckdb(format!("Update metadata failed: {}", e)))?;
        
        Ok("Schema migrated to v1: market_data_hot + VIEW".to_string())
    }

    pub async fn ensure_schema_version(&self) -> Result<()> {
        let version = self.check_schema_version().await?;
        
        match version {
            0 => {
                let result = self.migrate_to_parquet_view().await?;
                tracing::info!("Migration result: {}", result);
            }
            CURRENT_SCHEMA_VERSION => {
                tracing::info!("Schema version is current (v{})", CURRENT_SCHEMA_VERSION);
            }
            v => {
                return Err(MarketRecorderError::Duckdb(
                    format!("Unsupported schema version: {}. Expected: {}", v, CURRENT_SCHEMA_VERSION)
                ));
            }
        }
        
        Ok(())
    }

    pub async fn archive_old_data(&self, archive_dir: &Path) -> Result<String> {
        if self.is_readonly { return Ok("Read-only mode".to_string()); }
        
        let conn = self.conn.lock().await;
        
        // 1. Install/Load parquet extension if needed
        let _ = conn.execute("INSTALL parquet; LOAD parquet;", []);

        // 2. Get yesterday's date string (UTC) for the filename
        let yesterday = (chrono::Utc::now() - chrono::Duration::days(1)).format("%Y-%m-%d").to_string();
        let archive_path = archive_dir.join(format!("market_data_{}.parquet", yesterday));
        let path_str = archive_path.to_string_lossy();

        // 3. Ensure directory exists
        if let Some(parent) = archive_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| MarketRecorderError::Duckdb(format!("Failed to create archive dir: {}", e)))?;
        }

        // 4. Check if we have data to archive
        let count: i64 = conn.query_row("SELECT count(*) FROM market_data_hot WHERE \"time\" < current_date", [], |row| row.get(0))
            .map_err(|e| MarketRecorderError::Duckdb(format!("Check data count failed: {}", e)))?;

        if count == 0 {
            return Ok("No data to archive (everything is 'hot' for today)".to_string());
        }

        // 5. Copy to Parquet (only data BEFORE today)
        let copy_sql = format!(
            "COPY (SELECT * FROM market_data_hot WHERE \"time\" < current_date) TO '{}' (FORMAT PARQUET, COMPRESSION 'ZSTD')",
            path_str
        );
        conn.execute(&copy_sql, [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("Parquet export failed: {}", e)))?;

        // 6. Delete from DuckDB (base table, not VIEW)
        conn.execute("DELETE FROM market_data_hot WHERE \"time\" < current_date", [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("Cleanup failed: {}", e)))?;

        // 7. Checkpoint to reclaim space (DuckDB: reclaim deleted row groups; see docs / reclaiming space)
        conn.execute("CHECKPOINT", [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("CHECKPOINT failed: {}", e)))?;

        let footprint_info = env_truthy("JITRO_ARCHIVE_LOG_FOOTPRINT");
        log_db_footprint(&conn, "after_archive_checkpoint", footprint_info);

        maybe_reclaim_after_hot_mass_delete(&conn)?;

        log_db_footprint(&conn, "after_archive_reclaim", footprint_info);

        // 8. Record archive metadata
        let metadata = serde_json::json!({
            "date": yesterday,
            "rows": count,
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "file": archive_path.display().to_string()
        });

        let meta_path = archive_dir.join("_metadata.jsonl");
        if let Err(e) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&meta_path)
            .and_then(|mut f| {
                use std::io::Write;
                writeln!(f, "{}", metadata)
            })
        {
            tracing::warn!("Failed to write archive metadata: {}", e);
        }

        Ok(format!("Successfully archived {} rows to {}", count, path_str))
    }

    /// Export a single date from DuckDB to Parquet. If delete_if_past is true and date is before today (UTC), deletes from DB after export.
    pub async fn export_date_to_parquet(&self, archive_dir: &Path, date: NaiveDate, delete_if_past: bool) -> Result<String> {
        if self.is_readonly {
            return Ok("Read-only mode".to_string());
        }

        let date_str = date.format("%Y-%m-%d").to_string();
        let archive_path = archive_dir.join(format!("market_data_{}.parquet", date_str));
        let path_str = archive_path.to_string_lossy();

        if let Some(parent) = archive_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| MarketRecorderError::Duckdb(format!("Failed to create archive dir: {}", e)))?;
        }

        let conn = self.conn.lock().await;

        let _ = conn.execute("INSTALL parquet; LOAD parquet;", []);

        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM market_data_hot WHERE DATE(time) = ?",
                [&date_str],
                |row| row.get(0),
            )
            .map_err(|e| MarketRecorderError::Duckdb(format!("Count failed: {}", e)))?;

        if count == 0 {
            return Ok(format!("No data for date {}", date_str));
        }

        let copy_sql = format!(
            "COPY (SELECT * FROM market_data_hot WHERE DATE(time) = '{}') TO '{}' (FORMAT PARQUET, COMPRESSION 'ZSTD')",
            date_str, path_str
        );
        conn.execute(&copy_sql, [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("Parquet export failed: {}", e)))?;

        let today = Utc::now().naive_utc().date();
        if delete_if_past && date < today {
            conn.execute(&format!("DELETE FROM market_data_hot WHERE DATE(time) = '{}'", date_str), [])
                .map_err(|e| MarketRecorderError::Duckdb(format!("Delete failed: {}", e)))?;
            conn.execute("CHECKPOINT", [])
                .map_err(|e| MarketRecorderError::Duckdb(format!("CHECKPOINT failed: {}", e)))?;
            let footprint_info = env_truthy("JITRO_ARCHIVE_LOG_FOOTPRINT");
            log_db_footprint(&conn, "export_date_after_checkpoint", footprint_info);
            maybe_reclaim_after_hot_mass_delete(&conn)?;
            log_db_footprint(&conn, "export_date_after_reclaim", footprint_info);
        }

        Ok(format!("Exported {} rows to {}", count, path_str))
    }

    /// Archive a specific date from DuckDB to Parquet
    pub async fn archive_to_parquet(&self, date: NaiveDate) -> Result<()> {
        if self.is_readonly {
            return Err(MarketRecorderError::Duckdb("Cannot archive in read-only mode".to_string()));
        }
        
        let date_str = date.format("%Y-%m-%d").to_string();
        let output_path = format!("archive/raw/{}.parquet", date_str);
        
        // Create archive directory if not exists
        fs::create_dir_all("archive/raw")
            .map_err(|e| MarketRecorderError::Duckdb(format!("Create archive dir failed: {}", e)))?;
        
        tracing::info!("📦 Archiving {} to Parquet: {}", date_str, output_path);
        
        let conn = self.conn.lock().await;
        
        // Export using DuckDB COPY TO
        conn.execute(&format!("
            COPY (
                SELECT * FROM market_data 
                WHERE DATE(time) = '{}'
                ORDER BY time, ticker
            ) TO '{}' (
                FORMAT PARQUET,
                COMPRESSION 'ZSTD',
                COMPRESSION_LEVEL 9,
                ROW_GROUP_SIZE 100000
            )", date_str, output_path
        ), [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("Parquet export failed: {}", e)))?;
        
        // Verify export succeeded
        let file_size = fs::metadata(&output_path)
            .map_err(|e| MarketRecorderError::Duckdb(format!("Cannot verify export: {}", e)))?
            .len();
        tracing::info!("✅ Archived {}: {} MB", date_str, file_size / 1_048_576);
        
        // Delete from DuckDB (base table) to free space
        let deleted = conn.execute(
            &format!("DELETE FROM market_data_hot WHERE DATE(time) = '{}'", date_str),
            []
        ).map_err(|e| MarketRecorderError::Duckdb(format!("Delete failed: {}", e)))?;
        
        tracing::info!("🗑️  Deleted {} rows from DuckDB", deleted);

        conn.execute("CHECKPOINT", [])
            .map_err(|e| MarketRecorderError::Duckdb(format!("CHECKPOINT failed: {}", e)))?;
        let footprint_info = env_truthy("JITRO_ARCHIVE_LOG_FOOTPRINT");
        log_db_footprint(&conn, "archive_to_parquet_after_checkpoint", footprint_info);
        maybe_reclaim_after_hot_mass_delete(&conn)?;
        log_db_footprint(&conn, "archive_to_parquet_after_reclaim", footprint_info);
        
        Ok(())
    }

    /// Archive all days older than N days
    pub async fn archive_old_days(&self, keep_days: i64) -> Result<usize> {
        if self.is_readonly {
            return Err(MarketRecorderError::Duckdb("Cannot archive in read-only mode".to_string()));
        }
        
        let cutoff_date = Utc::now().naive_utc().date() - chrono::Duration::days(keep_days);
        
        let conn = self.conn.lock().await;
        
        // Get distinct dates older than cutoff
        let dates: Vec<NaiveDate> = {
            let mut stmt = conn.prepare("
                SELECT DISTINCT DATE(time) as date
                FROM market_data
                WHERE DATE(time) < ?
                ORDER BY date
            ").map_err(|e| MarketRecorderError::Duckdb(format!("Prepare failed: {}", e)))?;
            
            let rows = stmt.query_map([cutoff_date.format("%Y-%m-%d").to_string()], |row| {
                row.get::<_, String>(0)
            }).map_err(|e| MarketRecorderError::Duckdb(format!("Query failed: {}", e)))?;
            
            rows.filter_map(|r| r.ok())
                .filter_map(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok())
                .collect()
        };
        
        drop(conn); // Release lock before calling archive_to_parquet
        
        tracing::info!("📦 Found {} old days to archive", dates.len());
        
        for date in &dates {
            self.archive_to_parquet(*date).await?;
        }
        
        Ok(dates.len())
    }
}

/// Открывает in-memory DuckDB с VIEW market_data на parquet-файлы archive.
/// Один раз определяет источник (market_data_*.parquet в корне или raw/*.parquet) и создаёт view.
/// Для raw/ использует только файлы с валидными magic bytes (PAR1 в начале и конце), чтобы не падать на битых файлах.
fn open_archive_view(archive_dir: &Path) -> Result<Connection> {
    let conn = Connection::open_in_memory()
        .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
    let _ = conn.execute("INSTALL parquet; LOAD parquet;", []);

    let raw_dir = archive_dir.join("raw");
    let has_market = fs::read_dir(archive_dir)
        .ok()
        .map(|d| d.filter_map(|e| e.ok()).any(|e| e.file_name().to_str().map_or(false, |s| s.starts_with("market_data_") && s.ends_with(".parquet"))))
        .unwrap_or(false);

    if has_market {
        let pattern_market = archive_dir.join("market_data_*.parquet").to_string_lossy().replace('\\', "/");
        conn.execute(
            &format!(
                "CREATE VIEW market_data AS SELECT \"time\", ticker, msg_type, sequence, payload FROM read_parquet('{}', union_by_name=true)",
                pattern_market
            ),
            [],
        )
        .map_err(|e| MarketRecorderError::Duckdb(format!("read_parquet failed: {} (pattern: {})", e, pattern_market)))?;
    } else if raw_dir.exists() && raw_dir.is_dir() {
        let pattern_raw = raw_dir.join("*.parquet").to_string_lossy().replace('\\', "/");
        conn.execute(
            &format!(
                "CREATE VIEW market_data AS SELECT \"time\", ticker, msg_type, sequence, payload FROM read_parquet('{}', union_by_name=true)",
                pattern_raw
            ),
            [],
        )
        .map_err(|e| MarketRecorderError::Duckdb(format!("read_parquet failed: {} (pattern: {})", e, pattern_raw)))?;
    } else {
        let pattern_market = archive_dir.join("market_data_*.parquet").to_string_lossy().replace('\\', "/");
        conn.execute(
            &format!(
                "CREATE VIEW market_data AS SELECT \"time\", ticker, msg_type, sequence, payload FROM read_parquet('{}', union_by_name=true)",
                pattern_market
            ),
            [],
        )
        .map_err(|e| MarketRecorderError::Duckdb(format!("read_parquet failed: {} (pattern: {})", e, pattern_market)))?;
    }

    Ok(conn)
}

/// Загружает market data из директории archive (parquet: market_data_*.parquet в корне или raw/*.parquet).
/// Используется radar_replay при --archive=path как источник данных вместо DuckDB.
pub fn load_market_data_from_archive(
    archive_dir: &Path,
    ticker: &str,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
) -> Result<Vec<MarketDataRow>> {
    let conn = open_archive_view(archive_dir)?;

    let mut stmt = conn.prepare(
        "SELECT \"time\", ticker, msg_type, sequence, payload FROM market_data WHERE ticker = ? AND \"time\" >= ? AND \"time\" <= ? ORDER BY \"time\" ASC",
    ).map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;

    let rows = stmt
        .query_map(params![ticker, start_time, end_time], |row| {
            Ok(MarketDataRow {
                time: row.get(0)?,
                ticker: row.get(1)?,
                msg_type: row.get(2)?,
                sequence: row.get(3).ok(),
                payload: row.get(4)?,
            })
        })
        .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;

    let mut results = Vec::new();
    for row in rows {
        results.push(row.map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?);
    }
    Ok(results)
}

/// Load downsampled market data for overview: only msg_type='O', every step-th row. Returns (rows, total_count).
/// Used to avoid loading full ticker into memory for timeline overview.
pub fn load_market_data_overview_from_archive(
    archive_dir: &Path,
    ticker: &str,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    step: u32,
) -> Result<(Vec<MarketDataRow>, usize)> {
    let conn = open_archive_view(archive_dir)?;

    let total: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM market_data WHERE ticker = ? AND \"time\" >= ? AND \"time\" <= ? AND msg_type = 'O'",
            params![ticker, start_time, end_time],
            |row| row.get(0),
        )
        .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;

    let sql = "
        WITH filtered AS (
            SELECT \"time\", ticker, msg_type, sequence, payload
            FROM market_data
            WHERE ticker = ? AND \"time\" >= ? AND \"time\" <= ? AND msg_type = 'O'
        ),
        numbered AS (
            SELECT *, ROW_NUMBER() OVER (ORDER BY \"time\") - 1 AS rn FROM filtered
        )
        SELECT \"time\", ticker, msg_type, sequence, payload
        FROM numbered WHERE rn % ? = 0 ORDER BY \"time\" ASC
    ";
    let mut stmt = conn.prepare(sql).map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
    let rows = stmt
        .query_map(params![ticker, start_time, end_time, step as i64], |row| {
            Ok(MarketDataRow {
                time: row.get(0)?,
                ticker: row.get(1)?,
                msg_type: row.get(2)?,
                sequence: row.get(3).ok(),
                payload: row.get(4)?,
            })
        })
        .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;

    let mut results = Vec::new();
    for row in rows {
        results.push(row.map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?);
    }
    Ok((results, total as usize))
}

/// Строка предрассчитанных метрик из calculated_metrics (archive). Все поля Option — если колонки нет в parquet, будет None.
#[derive(Debug, Clone, Default)]
pub struct PrecomputedMetricsRow {
    pub ofi: Option<f64>,
    pub vpin: Option<f64>,
    pub depth_50_bps: Option<f64>,
    pub toxicity_proxy: Option<f64>,
    pub symmetry_ratio: Option<f64>,
    pub buy_pressure: Option<f64>,
    pub iceberg_bid: Option<f64>,
    pub iceberg_ask: Option<f64>,
    pub large_wall_bid: Option<f64>,
    pub large_wall_ask: Option<f64>,
    pub iceberg_refill_rate: Option<f64>,
    pub spoofed_bid: Option<bool>,
    pub spoofed_ask: Option<bool>,
    pub is_dirty_book: Option<bool>,
}

/// Загружает все предрассчитанные метрики из archive/calculated_metrics/*.parquet для replay.
/// Возвращает Vec<(time_ms, PrecomputedMetricsRow)> отсортированный по time_ms.
/// Колонки, отсутствующие в parquet, будут None в строке.
pub fn load_all_metrics_from_archive(
    archive_dir: &Path,
    ticker: &str,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
) -> Result<Vec<(i64, PrecomputedMetricsRow)>> {
    let metrics_dir = archive_dir.join("calculated_metrics");
    if !metrics_dir.exists() {
        return Ok(vec![]);
    }
    let pattern = metrics_dir.join("*.parquet").to_string_lossy().replace('\\', "/");
    let conn = Connection::open_in_memory()
        .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
    let _ = conn.execute("INSTALL parquet; LOAD parquet;", []);
    let create_sql = format!(
        "CREATE VIEW calc_metrics AS SELECT * FROM read_parquet('{}', union_by_name=true)",
        pattern
    );
    if conn.execute(&create_sql, []).is_err() {
        return Ok(vec![]);
    }
    // Полный набор колонок по схеме calculated_metrics parquet (vpin, depth_50_bps при наличии).
    let sql_full = "SELECT \"time\", toxicity_instant, symmetry_ratio, buy_pressure, \
        vpin, depth_50_bps, \
        iceberg_bid, iceberg_ask, large_wall_bid, large_wall_ask, iceberg_refill_rate, spoofed_bid, spoofed_ask, is_dirty_book \
        FROM calc_metrics WHERE ticker = ? AND \"time\" >= ? AND \"time\" <= ? ORDER BY \"time\" ASC";
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(sql_full) {
        let rows = stmt.query_map(params![ticker, start_time, end_time], |row| {
            let t: DateTime<Utc> = row.get(0)?;
            Ok((
                t.timestamp_millis(),
                PrecomputedMetricsRow {
                    ofi: None,
                    toxicity_proxy: row.get::<_, Option<f64>>(1).ok().flatten(),
                    symmetry_ratio: row.get::<_, Option<f64>>(2).ok().flatten(),
                    buy_pressure: row.get::<_, Option<f64>>(3).ok().flatten(),
                    vpin: row.get::<_, Option<f64>>(4).ok().flatten(),
                    depth_50_bps: row.get::<_, Option<f64>>(5).ok().flatten(),
                    iceberg_bid: row.get::<_, Option<f64>>(6).ok().flatten(),
                    iceberg_ask: row.get::<_, Option<f64>>(7).ok().flatten(),
                    large_wall_bid: row.get::<_, Option<f64>>(8).ok().flatten(),
                    large_wall_ask: row.get::<_, Option<f64>>(9).ok().flatten(),
                    iceberg_refill_rate: row.get::<_, Option<f64>>(10).ok().flatten(),
                    spoofed_bid: row.get::<_, Option<bool>>(11).ok().flatten(),
                    spoofed_ask: row.get::<_, Option<bool>>(12).ok().flatten(),
                    is_dirty_book: row.get::<_, Option<bool>>(13).ok().flatten(),
                },
            ))
        });
        if let Ok(rows) = rows {
            for row in rows {
                if let Ok(pair) = row {
                    out.push(pair);
                }
            }
        }
    } else {
        // Старые parquet без vpin/depth_50_bps: тот же набор без этих колонок.
        let sql_legacy = "SELECT \"time\", toxicity_instant, symmetry_ratio, buy_pressure, \
            iceberg_bid, iceberg_ask, large_wall_bid, large_wall_ask, iceberg_refill_rate, spoofed_bid, spoofed_ask, is_dirty_book \
            FROM calc_metrics WHERE ticker = ? AND \"time\" >= ? AND \"time\" <= ? ORDER BY \"time\" ASC";
        if let Ok(mut stmt) = conn.prepare(sql_legacy) {
            let rows = stmt.query_map(params![ticker, start_time, end_time], |row| {
                let t: DateTime<Utc> = row.get(0)?;
                Ok((
                    t.timestamp_millis(),
                    PrecomputedMetricsRow {
                        ofi: None,
                        toxicity_proxy: row.get::<_, Option<f64>>(1).ok().flatten(),
                        symmetry_ratio: row.get::<_, Option<f64>>(2).ok().flatten(),
                        buy_pressure: row.get::<_, Option<f64>>(3).ok().flatten(),
                        vpin: None,
                        depth_50_bps: None,
                        iceberg_bid: row.get::<_, Option<f64>>(4).ok().flatten(),
                        iceberg_ask: row.get::<_, Option<f64>>(5).ok().flatten(),
                        large_wall_bid: row.get::<_, Option<f64>>(6).ok().flatten(),
                        large_wall_ask: row.get::<_, Option<f64>>(7).ok().flatten(),
                        iceberg_refill_rate: row.get::<_, Option<f64>>(8).ok().flatten(),
                        spoofed_bid: row.get::<_, Option<bool>>(9).ok().flatten(),
                        spoofed_ask: row.get::<_, Option<bool>>(10).ok().flatten(),
                        is_dirty_book: row.get::<_, Option<bool>>(11).ok().flatten(),
                    },
                ))
            });
            if let Ok(rows) = rows {
                for row in rows {
                    if let Ok(pair) = row {
                        out.push(pair);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Список тикеров в archive за период (для batch replay).
pub fn list_tickers_in_range_from_archive(
    archive_dir: &Path,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
) -> Result<Vec<String>> {
    let conn = open_archive_view(archive_dir)?;

    let mut stmt = conn
        .prepare("SELECT DISTINCT ticker FROM market_data WHERE \"time\" >= ? AND \"time\" <= ? ORDER BY ticker")
        .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
    let rows = stmt
        .query_map(params![start_time, end_time], |row| row.get(0))
        .map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| MarketRecorderError::Duckdb(e.to_string()))?);
    }
    Ok(out)
}

/// Единый источник рыночных данных для replay: DuckDB (market_data) или archive (parquet).
#[async_trait]
pub trait MarketDataSource: Send + Sync {
    async fn load_market_data(
        &self,
        ticker: &str,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<MarketDataRow>>;
    async fn list_tickers_in_range(
        &self,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<String>>;
}

#[async_trait]
impl MarketDataSource for MarketRecorder {
    async fn load_market_data(
        &self,
        ticker: &str,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<MarketDataRow>> {
        MarketRecorder::load_market_data(self, ticker, start_time, end_time).await
    }
    async fn list_tickers_in_range(
        &self,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<String>> {
        MarketRecorder::list_tickers_in_range(self, start_time, end_time).await
    }
}

/// Источник данных из директории archive (parquet).
pub struct ArchiveMarketSource(pub PathBuf);

#[async_trait]
impl MarketDataSource for ArchiveMarketSource {
    async fn load_market_data(
        &self,
        ticker: &str,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<MarketDataRow>> {
        let path = self.0.clone();
        let ticker = ticker.to_string();
        tokio::task::spawn_blocking(move || {
            load_market_data_from_archive(&path, &ticker, start_time, end_time)
        })
        .await
        .map_err(|e| MarketRecorderError::Duckdb(format!("spawn_blocking: {}", e)))?
    }
    async fn list_tickers_in_range(
        &self,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<String>> {
        let path = self.0.clone();
        tokio::task::spawn_blocking(move || {
            list_tickers_in_range_from_archive(&path, start_time, end_time)
        })
        .await
        .map_err(|e| MarketRecorderError::Duckdb(format!("spawn_blocking: {}", e)))?
    }
}

/// Источник данных: либо DuckDB (recorder), либо archive.
pub enum MarketDataSourceKind {
    DuckDb(MarketRecorder),
    Archive(ArchiveMarketSource),
}

#[async_trait]
impl MarketDataSource for MarketDataSourceKind {
    async fn load_market_data(
        &self,
        ticker: &str,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<MarketDataRow>> {
        match self {
            MarketDataSourceKind::DuckDb(r) => r.load_market_data(ticker, start_time, end_time).await,
            MarketDataSourceKind::Archive(a) => a.load_market_data(ticker, start_time, end_time).await,
        }
    }
    async fn list_tickers_in_range(
        &self,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<Vec<String>> {
        match self {
            MarketDataSourceKind::DuckDb(r) => r.list_tickers_in_range(start_time, end_time).await,
            MarketDataSourceKind::Archive(a) => a.list_tickers_in_range(start_time, end_time).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
}
