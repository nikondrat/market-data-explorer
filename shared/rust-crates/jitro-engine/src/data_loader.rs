use chrono::{DateTime, Utc, Duration};
use rust_decimal::prelude::*;
use duckdb::{params, Connection, Config, AccessMode};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use thiserror::Error;
use std::path::Path;

#[derive(Error, Debug)]
pub enum DataLoaderError {
    #[error("DuckDB error: {0}")]
    Duckdb(String),
    #[error("Invalid data: {0}")]
    InvalidData(String),
}

pub type Result<T> = std::result::Result<T, DataLoaderError>;

#[derive(Debug, Clone)]
pub struct CandleData {
    pub id: String,
    pub figi: String,
    pub ticker: String,
    pub interval: String,
    pub time: DateTime<Utc>,
    pub time_surrogate: Option<i32>,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: i64,
    pub cluster_size: f64,
    pub poc: Option<Decimal>,
    pub obi: Option<f64>,
    pub source: String,
    pub loaded_at: DateTime<Utc>,
}

pub struct RustCandleLoader {
    conn: Arc<Mutex<Connection>>,
}

impl RustCandleLoader {
    pub fn new(database_url: &str, _pool_size: usize, read_only: bool) -> Result<Self> {
        let path_str = if database_url.contains("://") {
            "market_data.duckdb"
        } else {
            database_url
        };

        let path = Path::new(path_str);

        let conn = if read_only {
            let config = Config::default()
                .access_mode(AccessMode::ReadOnly)
                .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
            match Connection::open_with_flags(path, config) {
                Ok(c) => c,
                Err(_) => {
                    let snap_path = format!("{}.replay", path_str);
                    let _ = std::fs::copy(path, &snap_path);
                    Connection::open(&snap_path).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?
                }
            }
        } else {
            Connection::open(path).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?
        };

        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
    }

    pub async fn init_db(&self) -> Result<()> {
        let conn = self.conn.lock().await;
        let _ = conn.execute("SET threads TO 4", []);
        let _ = conn.execute("SET memory_limit TO '2GB'", []);
        let _ = conn.execute(
            "CREATE TABLE IF NOT EXISTS candles (
                id VARCHAR PRIMARY KEY,
                ticker VARCHAR,
                figi VARCHAR,
                interval VARCHAR,
                time TIMESTAMPTZ,
                time_surrogate INTEGER,
                open VARCHAR,
                high VARCHAR,
                low VARCHAR,
                close VARCHAR,
                volume BIGINT,
                cluster_size DOUBLE,
                poc VARCHAR,
                obi DOUBLE,
                source VARCHAR,
                loaded_at TIMESTAMPTZ
            )",
            [],
        );

        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_candles_ticker_interval_time ON candles (ticker, interval, time)",
            [],
        );

        Ok(())
    }

    pub async fn load_candles_batch(
        &self,
        ticker: &str,
        interval: &str,
        start_date: DateTime<Utc>,
        end_date: DateTime<Utc>,
    ) -> Result<Vec<CandleData>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare(
            "SELECT id, figi, ticker, interval, time, time_surrogate, 
                    open, high, low, close, volume, cluster_size, poc, obi, source, loaded_at
             FROM candles
             WHERE ticker = ? AND interval = ? AND time >= ? AND time < ?
             ORDER BY time ASC"
        ).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

        let rows = stmt.query_map(params![ticker, interval, start_date, end_date], |row| {
            let open_str: String = row.get(6)?;
            let high_str: String = row.get(7)?;
            let low_str: String = row.get(8)?;
            let close_str: String = row.get(9)?;
            let poc_str: Option<String> = row.get(12)?;

            Ok(CandleData {
                id: row.get(0)?,
                figi: row.get(1)?,
                ticker: row.get(2)?,
                interval: row.get(3)?,
                time: row.get(4)?,
                time_surrogate: row.get(5)?,
                open: Decimal::from_str(&open_str).unwrap_or_default(),
                high: Decimal::from_str(&high_str).unwrap_or_default(),
                low: Decimal::from_str(&low_str).unwrap_or_default(),
                close: Decimal::from_str(&close_str).unwrap_or_default(),
                volume: row.get(10)?,
                cluster_size: row.get(11)?,
                poc: poc_str.and_then(|s| Decimal::from_str(&s).ok()),
                obi: row.get(13)?,
                source: row.get(14)?,
                loaded_at: row.get(15)?,
            })
        }).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

        let mut candles = Vec::new();
        for row in rows {
            candles.push(row.map_err(|e| DataLoaderError::Duckdb(e.to_string()))?);
        }
        Ok(candles)
    }

    /// Save candles using Appender + staging (same fast path as save_candles_chunked).
    pub async fn save_candles_batch_copy(
        &self,
        candles: &[CandleData],
        _use_unlogged: bool,
        _use_binary: bool,
    ) -> Result<()> {
        self.save_candles_chunked(candles, 0).await
    }

    /// Save candles using DuckDB Appender + staging table (10–100x faster than row-by-row).
    /// Best practice: bulk append to staging, then INSERT OR REPLACE FROM SELECT.
    pub async fn save_candles_chunked(
        &self,
        candles: &[CandleData],
        _chunk_size: usize,
    ) -> Result<()> {
        if candles.is_empty() { return Ok(()); }

        let conn_guard = self.conn.clone();
        const STAGING: &str = "candles_staging";

        tokio::task::block_in_place(|| {
            let conn = conn_guard.blocking_lock();
            conn.execute("BEGIN", [])
                .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

            // Create staging table with same schema (empty)
            conn.execute(
                &format!("CREATE TEMP TABLE {} AS SELECT * FROM candles WHERE 1=0", STAGING),
                [],
            ).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

            // Appender: bulk insert (DuckDB best practice for fast import)
            let mut app = conn.appender(STAGING)
                .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

            for row in candles {
                app.append_row(params![
                    row.id, row.ticker, row.figi, row.interval, row.time, row.time_surrogate,
                    row.open.to_string(), row.high.to_string(), row.low.to_string(), row.close.to_string(),
                    row.volume, row.cluster_size, row.poc.map(|p| p.to_string()), row.obi, row.source, row.loaded_at
                ]).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
            }
            app.flush().map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
            drop(app);

            // One bulk upsert instead of N individual INSERT OR REPLACE
            conn.execute(&format!("INSERT OR REPLACE INTO candles SELECT * FROM {}", STAGING), [])
                .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

            conn.execute(&format!("DROP TABLE {}", STAGING), [])
                .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

            conn.execute("COMMIT", [])
                .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
            Ok::<(), DataLoaderError>(())
        })?;

        Ok(())
    }

    /// Flush WAL to main database file. Call after bulk loads to keep WAL size under control.
    pub async fn checkpoint(&self) -> Result<()> {
        let conn_guard = self.conn.clone();
        tokio::task::block_in_place(|| {
            let conn = conn_guard.blocking_lock();
            conn.execute("CHECKPOINT", [])
                .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
            Ok::<_, DataLoaderError>(())
        })?;
        Ok(())
    }

    /// Returns list of ranges (start, end) where data is missing for ticker/interval in [from, to].
    /// Optimized: O(n log n) via sort+scan over existing data instead of O(expected_count) loop.
    pub async fn get_gap_ranges(
        &self,
        ticker: &str,
        interval: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        interval_minutes: i64,
    ) -> Result<Vec<(DateTime<Utc>, DateTime<Utc>)>> {
        let ticker = ticker.to_string();
        let interval = interval.to_string();
        let conn_guard = self.conn.clone();
        let step = Duration::minutes(interval_minutes);

        let covered: Vec<DateTime<Utc>> = tokio::task::block_in_place(|| {
            let conn = conn_guard.blocking_lock();
            let mut stmt = conn.prepare(
                "SELECT time FROM candles WHERE ticker = ? AND interval = ? AND time >= ? AND time < ?"
            ).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

            let rows = stmt.query_map(
                params![ticker, interval, from, to],
                |row| row.get::<_, DateTime<Utc>>(0),
            ).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

            let mut times: Vec<DateTime<Utc>> = rows.filter_map(|r| r.ok()).collect();
            times.sort();
            Ok::<_, DataLoaderError>(times)
        })?;

        let mut gaps = Vec::new();

        if covered.is_empty() {
            gaps.push((from, to));
            return Ok(gaps);
        }

        if from < covered[0] {
            gaps.push((from, covered[0]));
        }

        let mut i = 0;
        while i + 1 < covered.len() {
            let curr = covered[i];
            let next = covered[i + 1];
            if next.signed_duration_since(curr).num_minutes() > interval_minutes {
                gaps.push((curr + step, next));
            }
            i += 1;
        }

        let last = covered.last().copied().unwrap();
        if last + step < to {
            gaps.push((last + step, to));
        }

        Ok(gaps)
    }

    /// Batch version: returns gaps for multiple tickers in one or few DB round-trips.
    /// Returns HashMap<ticker, Vec<(start, end)>>. Tickers with no gaps are omitted.
    pub async fn get_gap_ranges_batch(
        &self,
        tickers: &[String],
        interval: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        interval_minutes: i64,
    ) -> Result<HashMap<String, Vec<(DateTime<Utc>, DateTime<Utc>)>>> {
        if tickers.is_empty() {
            return Ok(HashMap::new());
        }

        const CHUNK: usize = 64;
        let mut out: HashMap<String, Vec<(DateTime<Utc>, DateTime<Utc>)>> = HashMap::new();
        let step = Duration::minutes(interval_minutes);
        let conn_guard = self.conn.clone();
        let interval = interval.to_string();

        for chunk in tickers.chunks(CHUNK) {
            let chunk: Vec<String> = chunk.to_vec();
            let rows: Vec<(String, DateTime<Utc>)> = tokio::task::block_in_place(|| {
                let conn = conn_guard.blocking_lock();
                conn.execute("CREATE TEMP TABLE IF NOT EXISTS gap_tickers_batch (ticker VARCHAR)", [])
                    .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
                conn.execute("DELETE FROM gap_tickers_batch", [])
                    .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

                let mut app = conn.appender("gap_tickers_batch")
                    .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
                for t in &chunk {
                    app.append_row(params![t]).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
                }
                app.flush().map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
                drop(app);

                let sql = "SELECT c.ticker, c.time FROM candles c 
                    INNER JOIN gap_tickers_batch g ON c.ticker = g.ticker 
                    WHERE c.interval = ? AND c.time >= ? AND c.time < ?";
                let mut stmt = conn.prepare(sql).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
                let rows = stmt.query_map(params![interval, from, to], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, DateTime<Utc>>(1)?))
                }).map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;

                let mut out: Vec<(String, DateTime<Utc>)> = rows.filter_map(|r| r.ok()).collect();
                out.sort_by(|a, b| (a.0.as_str(), a.1).cmp(&(b.0.as_str(), b.1)));
                conn.execute("DROP TABLE gap_tickers_batch", [])
                    .map_err(|e| DataLoaderError::Duckdb(e.to_string()))?;
                Ok::<_, DataLoaderError>(out)
            })?;

            // Group by ticker and compute gaps per ticker
            let mut by_ticker: HashMap<String, Vec<DateTime<Utc>>> = HashMap::new();
            for (ticker, t) in rows {
                by_ticker.entry(ticker).or_default().push(t);
            }
            for ticker in chunk {
                let times = by_ticker.get(&ticker).map(|v| v.as_slice()).unwrap_or(&[]);
                let gaps = compute_gaps(times, from, to, step, interval_minutes);
                if !gaps.is_empty() {
                    out.insert(ticker, gaps);
                }
            }
        }

        Ok(out)
    }
}

fn compute_gaps(
    covered: &[DateTime<Utc>],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    step: Duration,
    interval_minutes: i64,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    let mut gaps = Vec::new();
    if covered.is_empty() {
        gaps.push((from, to));
        return gaps;
    }
    if from < covered[0] {
        gaps.push((from, covered[0]));
    }
    let mut i = 0;
    while i + 1 < covered.len() {
        let curr = covered[i];
        let next = covered[i + 1];
        if next.signed_duration_since(curr).num_minutes() > interval_minutes {
            gaps.push((curr + step, next));
        }
        i += 1;
    }
    let last = covered.last().copied().unwrap();
    if last + step < to {
        gaps.push((last + step, to));
    }
    coalesce_gaps(gaps, Duration::days(7))
}

/// Merge gap ranges that are within `merge_threshold` of each other to reduce Archive round-trips.
fn coalesce_gaps(
    mut gaps: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    merge_threshold: Duration,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    if gaps.len() <= 1 {
        return gaps;
    }
    gaps.sort_by_key(|r| r.0);
    let mut out = vec![gaps[0]];
    for (start, end) in gaps.into_iter().skip(1) {
        let last = out.last_mut().unwrap();
        if start.signed_duration_since(last.1) <= merge_threshold {
            last.1 = end;
        } else {
            out.push((start, end));
        }
    }
    out
}
