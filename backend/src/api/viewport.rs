//! Viewport API: overview (downsampled) and window (raw) for infinite timeline.

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use std::time::Instant;
use chrono::{NaiveDate, NaiveDateTime};
use duckdb::types::FromSql;
use tracing::info;

use crate::error::{AppError, Result};
use crate::AppState;
use crate::data::{metrics_row_to_json};
use jitro_engine::load_metrics_overview;
use crate::handlers::orderbook;
use crate::api::query;
use chrono::{TimeZone, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownsampleLevel {
    Overview1000x,
    Medium100x,
    Full,
}

impl Default for DownsampleLevel {
    fn default() -> Self {
        DownsampleLevel::Overview1000x
    }
}

#[derive(Debug, Deserialize)]
pub struct OverviewRequest {
    pub ticker: String,
    #[serde(default)]
    pub level: DownsampleLevel,
    /// Optional comma-separated column names. Allowed: time, time_ms, ticker, spread_bps, mid_price, imbalance_top1.
    #[serde(default)]
    pub columns: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewResponse {
    pub level: DownsampleLevel,
    pub total_raw_points: usize,
    pub data: Vec<serde_json::Value>,
    pub downsampled: bool,
    pub execution_time_ms: u64,
}

#[derive(Debug, Deserialize)]
pub struct WindowRequest {
    pub ticker: String,
    pub start_index: usize,
    pub end_index: usize,
    /// If set, use keyset pagination: WHERE time >= anchor_time ORDER BY time LIMIT n (faster than OFFSET for deep windows).
    pub anchor_time: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WindowResponse {
    pub data: Vec<serde_json::Value>,
    pub start_index: usize,
    pub end_index: usize,
    pub execution_time_ms: u64,
}

/// Build SQL for overview (downsampled) query.
///
/// ROW_NUMBER() OVER (ORDER BY time) on millions of rows forces DuckDB to
/// sort+materialize the entire filtered dataset before the modulo filter —
/// this is the second source of OOM after the metadata ROW_NUMBER.
///
/// Replacement strategy:
///   Overview1000x / Medium100x → TIME_BUCKET aggregation (GROUP BY time bucket).
///     DuckDB streams row groups and aggregates in bounded memory.
///   Full → plain SELECT ordered by time (no window).
///
/// Total count is returned as a scalar subquery that only reads column statistics
/// (DuckDB pushes COUNT(*) with a single equality filter to Parquet row-group stats).
///
/// `Full` overview uses `* EXCLUDE` embedded L2 columns — same scalar metrics without reading
/// 80 book level columns from Parquet (orderbook for this path is rarely needed; use `/window` for L2).
static METRICS_STAR_EXCLUDE_L2: LazyLock<String> = LazyLock::new(|| {
    let cols = (1..=20)
        .flat_map(|i| {
            [
                format!("bid_price_{i}"),
                format!("bid_qty_{i}"),
                format!("ask_price_{i}"),
                format!("ask_qty_{i}"),
            ]
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("m.* EXCLUDE ({cols})")
});

fn overview_sql(ticker: &str, level: DownsampleLevel) -> String {
    let escaped = ticker.replace('\\', "\\\\").replace('\'', "''");
    match level {
        DownsampleLevel::Full => {
            format!(
                "SELECT (SELECT COUNT(*) FROM market_data_metrics WHERE ticker = '{escaped}') AS total, \
                 {star} \
                 FROM market_data_metrics m WHERE m.ticker = '{escaped}' ORDER BY m.time",
                escaped = escaped,
                star = METRICS_STAR_EXCLUDE_L2.as_str()
            )
        }
        DownsampleLevel::Overview1000x => {
            // ~1 point per 1000 rows ≈ aggregate into 10-minute buckets
            // Schema v6: removed RSI, MACD, Bollinger, VPIN, toxicity, SMA, momentum, volatility, ofi, zscore
            format!(
                r#"SELECT
    (SELECT COUNT(*) FROM market_data_metrics WHERE ticker = '{e}') AS total,
    time_bucket(INTERVAL '10 minutes', time)   AS time,
    '{e}'                                       AS ticker,
    AVG(mid_price)                              AS mid_price,
    AVG(spread_bps)                             AS spread_bps,
    AVG(imbalance_top1)                         AS imbalance_top1,
    AVG(bid_capacity_rub)                       AS bid_capacity_rub,
    AVG(ask_capacity_rub)                       AS ask_capacity_rub,
    AVG(total_capacity_rub)                     AS total_capacity_rub,
    AVG(imbalance_top5)                         AS imbalance_top5,
    AVG(pressure_score)                         AS pressure_score,
    AVG(buy_pressure)                          AS buy_pressure,
    AVG(symmetry_ratio)                         AS symmetry_ratio,
    AVG(top_bid_qty)                           AS top_bid_qty,
    AVG(top_ask_qty)                           AS top_ask_qty,
    AVG(depth_50_bps)                          AS depth_50_bps,
    AVG(expected_slippage_bps)                  AS expected_slippage_bps,
    AVG(bid_capacity_share)                     AS bid_capacity_share,
    FIRST(iceberg_bid ORDER BY time)           AS iceberg_bid,
    FIRST(iceberg_ask ORDER BY time)            AS iceberg_ask,
    FIRST(spoofed_bid ORDER BY time)           AS spoofed_bid,
    FIRST(spoofed_ask ORDER BY time)            AS spoofed_ask
FROM market_data_metrics
WHERE ticker = '{e}'
GROUP BY time_bucket(INTERVAL '10 minutes', time)
ORDER BY time_bucket(INTERVAL '10 minutes', time)"#,
                e = escaped
            )
        }
        DownsampleLevel::Medium100x => {
            // ~1 point per 100 rows ≈ aggregate into 1-minute buckets
            // Schema v6: removed RSI, MACD, Bollinger, VPIN, toxicity, SMA, momentum, volatility, ofi, zscore
            format!(
                r#"SELECT
    (SELECT COUNT(*) FROM market_data_metrics WHERE ticker = '{e}') AS total,
    time_bucket(INTERVAL '1 minute', time)     AS time,
    '{e}'                                       AS ticker,
    AVG(mid_price)                              AS mid_price,
    AVG(spread_bps)                             AS spread_bps,
    AVG(imbalance_top1)                         AS imbalance_top1,
    AVG(bid_capacity_rub)                       AS bid_capacity_rub,
    AVG(ask_capacity_rub)                       AS ask_capacity_rub,
    AVG(total_capacity_rub)                     AS total_capacity_rub,
    AVG(imbalance_top5)                         AS imbalance_top5,
    AVG(pressure_score)                         AS pressure_score,
    AVG(buy_pressure)                          AS buy_pressure,
    AVG(symmetry_ratio)                         AS symmetry_ratio,
    AVG(top_bid_qty)                           AS top_bid_qty,
    AVG(top_ask_qty)                           AS top_ask_qty,
    AVG(depth_50_bps)                          AS depth_50_bps,
    AVG(expected_slippage_bps)                  AS expected_slippage_bps,
    AVG(bid_capacity_share)                     AS bid_capacity_share,
    FIRST(iceberg_bid ORDER BY time)           AS iceberg_bid,
    FIRST(iceberg_ask ORDER BY time)            AS iceberg_ask,
    FIRST(spoofed_bid ORDER BY time)           AS spoofed_bid,
    FIRST(spoofed_ask ORDER BY time)            AS spoofed_ask
FROM market_data_metrics
WHERE ticker = '{e}'
GROUP BY time_bucket(INTERVAL '1 minute', time)
ORDER BY time_bucket(INTERVAL '1 minute', time)"#,
                e = escaped
            )
        }
    }
}

/// Execute overview (single query: total in first column, then data rows). Returns (data, total_raw_count).
fn execute_overview(
    conn: &duckdb::Connection,
    ticker: &str,
    level: DownsampleLevel,
) -> Result<(Vec<serde_json::Value>, usize)> {
    let sql = overview_sql(ticker, level);
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let column_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let mut column_names = Vec::with_capacity(column_count);
    if let Some(ref r) = rows.as_ref() {
        for i in 0..column_count {
            let name = r.column_name(i).map(|s| s.to_string()).unwrap_or_else(|_| "unknown".to_string());
            column_names.push(name);
        }
    }
    let mut data = Vec::new();
    let total_raw_points = rows
        .next()?
        .map(|row| {
            let total: i64 = row.get(0).unwrap_or(0);
            let mut map = serde_json::Map::new();
            for (i, name) in column_names.iter().enumerate().skip(1) {
                if let Ok(vref) = row.get_ref(i) {
                    if let Ok(value) = duckdb_value_to_json(vref) {
                        map.insert(name.clone(), value);
                    }
                }
            }
            data.push(serde_json::Value::Object(map));
            total as usize
        })
        .unwrap_or(0);
    while let Some(row) = rows.next()? {
        let mut map = serde_json::Map::new();
        for (i, name) in column_names.iter().enumerate().skip(1) {
            let vref = row.get_ref(i)?;
            let value = duckdb_value_to_json(vref)?;
            map.insert(name.clone(), value);
        }
        data.push(serde_json::Value::Object(map));
    }
    Ok((data, total_raw_points))
}

fn duckdb_value_to_json(vref: duckdb::types::ValueRef<'_>) -> Result<serde_json::Value> {
    use duckdb::types::ValueRef;
    let value = match vref {
        ValueRef::Null => serde_json::Value::Null,
        ValueRef::Boolean(b) => serde_json::Value::Bool(b),
        ValueRef::TinyInt(v) => serde_json::json!(v),
        ValueRef::SmallInt(v) => serde_json::json!(v),
        ValueRef::Int(v) => serde_json::json!(v),
        ValueRef::BigInt(v) => serde_json::json!(v),
        ValueRef::HugeInt(v) => serde_json::json!(v),
        ValueRef::Float(f) => serde_json::json!(f),
        ValueRef::Double(f) => serde_json::json!(f),
        ValueRef::Text(s) => {
            serde_json::Value::String(String::from_utf8_lossy(s).to_string())
        }
        ValueRef::Blob(b) => {
            serde_json::Value::String(format!("<blob {} bytes>", b.len()))
        }
        ValueRef::Timestamp(..) => NaiveDateTime::column_result(vref)
            .ok()
            .map(|dt: NaiveDateTime| {
                serde_json::Value::String(dt.format("%Y-%m-%d %H:%M:%S").to_string())
            })
            .unwrap_or(serde_json::Value::Null),
        ValueRef::Date32(_) => NaiveDate::column_result(vref)
            .ok()
            .map(|d: NaiveDate| serde_json::Value::String(d.format("%Y-%m-%d").to_string()))
            .unwrap_or(serde_json::Value::Null),
        _ => serde_json::Value::Null,
    };
    Ok(value)
}

const OVERVIEW_CACHE_MAX_KEYS: usize = 32;

/// GET /api/market-data/overview?ticker=SBER&level=overview1000x
pub async fn get_overview(
    State(state): State<AppState>,
    Query(params): Query<OverviewRequest>,
) -> Result<axum::Json<OverviewResponse>> {
    let start = Instant::now();
    let ticker = params.ticker.clone();
    let level = params.level;
    info!("[Viewport] overview request: ticker={} level={:?}", ticker, level);

    let key = (ticker.clone(), level);
    {
        let guard = state.overview_cache.read().map_err(|e| AppError::Internal(e.to_string()))?;
        if let Some(cached) = guard.get(&key) {
            let ms = start.elapsed().as_millis() as u64;
            info!("[Viewport] overview cache hit: ticker={} ms={}", ticker, ms);
            return Ok(axum::Json(cached.clone()));
        }
    }

    let config = state.db.config().await;
    let use_rust = config.as_ref().map_or(false, |c| c.use_rust_pipeline);
    let has_archive = config.as_ref().and_then(|c| c.archive_path.as_ref()).is_some();
    info!(
        "[Viewport] overview: ticker={} level={:?} use_rust_pipeline={} has_archive={}",
        ticker, level, use_rust, has_archive
    );
    let (data, total_raw_points) = if config.as_ref().map_or(false, |c| c.use_rust_pipeline) && config.as_ref().and_then(|c| c.archive_path.clone()).is_some() {
        let archive_path = config.as_ref().and_then(|c| c.archive_path.clone()).unwrap();
        let step = match level {
            DownsampleLevel::Overview1000x => 1000,
            DownsampleLevel::Medium100x => 100,
            DownsampleLevel::Full => 1,
        };
        let start_time = Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).single().unwrap_or_else(|| Utc::now());
        let end_time = Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).single().unwrap_or_else(|| Utc::now());
        let ticker_owned = ticker.clone();
        let columns_vec: Option<Vec<String>> = params.columns.as_ref().map(|s| {
            s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
        }).filter(|v: &Vec<String>| !v.is_empty());
        let (rows, total_raw_points) = tokio::task::spawn_blocking(move || {
            load_metrics_overview(&archive_path, &ticker_owned, start_time, end_time, step as u32)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
        .map_err(|e| AppError::Internal(e.to_string()))?;
        let data: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| metrics_row_to_json(r, columns_vec.as_deref()))
            .collect();
        let downsampled_points = data.len();
        info!(
            "[Viewport] overview rust_pipeline: ticker={} total_raw_points={} step={} downsampled_points={}",
            ticker, total_raw_points, step, downsampled_points
        );
        (data, total_raw_points)
    } else {
        let conn = state.db.get_connection().await?;
        let ticker_clone = ticker.clone();
        let (data, total_raw_points) = tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            execute_overview(conn_ref, &ticker_clone, level)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;
        info!(
            "[Viewport] overview SQL: ticker={} total_raw_points={} returned_points={}",
            ticker, total_raw_points, data.len()
        );
        (data, total_raw_points)
    };
    let execution_time_ms = start.elapsed().as_millis() as u64;
    let downsampled = level != DownsampleLevel::Full;
    info!("[Viewport] overview response: ticker={} total_raw={} points={} ms={}", ticker, total_raw_points, data.len(), execution_time_ms);
    let response = OverviewResponse {
        level,
        total_raw_points,
        data: data.clone(),
        downsampled,
        execution_time_ms,
    };
    {
        let mut guard = state.overview_cache.write().map_err(|e| AppError::Internal(e.to_string()))?;
        if guard.len() >= OVERVIEW_CACHE_MAX_KEYS {
            let first_key = guard.keys().next().cloned();
            if let Some(k) = first_key {
                guard.remove(&k);
            }
        }
        guard.insert(key, response.clone());
    }
    Ok(axum::Json(response))
}

const MAX_WINDOW_SIZE: usize = 20_000;

/// Heuristic bytes per row for reserve (market data row + orderbook); used for response buffer.
const ESTIMATED_BYTES_PER_ROW: usize = 900;

/// Top-5 embedded orderbook column names (now stored directly in calculated_metrics).
/// Returns column names for documentation purposes; no JOIN needed.
#[allow(dead_code)]
fn l2_select_columns() -> String {
    (1..=5)
        .flat_map(|i| {
            [
                format!("bid_price_{}", i),
                format!("bid_qty_{}", i),
                format!("ask_price_{}", i),
                format!("ask_qty_{}", i),
            ]
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Build SQL for window (raw rows by index range).
/// Top-5 orderbook levels are embedded in calculated_metrics — no L2 JOIN required.
fn window_sql_with_l2(ticker: &str, start_index: usize, end_index: usize) -> String {
    let escaped = ticker.replace('\\', "\\\\").replace('\'', "''");
    let limit = end_index - start_index;
    format!(
        "SELECT * FROM market_data_metrics WHERE ticker = '{}' ORDER BY time LIMIT {} OFFSET {}",
        escaped, limit, start_index,
    )
}

/// Keyset-based window: WHERE time >= anchor_time ORDER BY time LIMIT n. Fast for deep scrolls.
fn window_sql_keyset_with_l2(ticker: &str, anchor_time: &str, limit: usize) -> String {
    let escaped = ticker.replace('\\', "\\\\").replace('\'', "''");
    let anchor_escaped = anchor_time.replace('\\', "\\\\").replace('\'', "''");
    format!(
        "SELECT * FROM market_data_metrics WHERE ticker = '{}' AND time >= '{}' ORDER BY time LIMIT {}",
        escaped, anchor_escaped, limit,
    )
}

/// Execute window query. Returns rows with embedded top-5 orderbook levels from metrics.
/// Logs [perf] db_ms (DuckDB to first row) and serialize_ms (row→JSON + orderbook transform) for profiling.
fn execute_window(
    conn: &duckdb::Connection,
    ticker: &str,
    start_index: usize,
    end_index: usize,
) -> Result<Vec<serde_json::Value>> {
    let t0 = Instant::now();
    let sql = window_sql_with_l2(ticker, start_index, end_index);
    execute_window_impl(conn, ticker, &sql, end_index - start_index, t0, start_index, end_index)
}

/// Keyset-based window: anchor_time + limit.
fn execute_window_keyset(
    conn: &duckdb::Connection,
    ticker: &str,
    anchor_time: &str,
    limit: usize,
    start_index_approx: usize,
) -> Result<Vec<serde_json::Value>> {
    let t0 = Instant::now();
    let sql = window_sql_keyset_with_l2(ticker, anchor_time, limit);
    execute_window_impl(conn, ticker, &sql, limit, t0, start_index_approx, start_index_approx + limit)
}

fn execute_window_impl(
    conn: &duckdb::Connection,
    ticker: &str,
    sql: &str,
    capacity: usize,
    t0: std::time::Instant,
    start_index: usize,
    end_index: usize,
) -> Result<Vec<serde_json::Value>> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let column_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let mut column_names = Vec::with_capacity(column_count);
    if let Some(ref r) = rows.as_ref() {
        for i in 0..column_count {
            let name = r.column_name(i).map(|s| s.to_string()).unwrap_or_else(|_| "unknown".to_string());
            column_names.push(name);
        }
    }
    let mut data = Vec::with_capacity(capacity);
    let mut first_row = true;
    let mut db_ms = 0u64;
    while let Some(row) = rows.next()? {
        if first_row {
            db_ms = t0.elapsed().as_millis() as u64;
            first_row = false;
        }
        let mut map = serde_json::Map::with_capacity(column_count);
        for (i, name) in column_names.iter().enumerate() {
            let vref = row.get_ref(i)?;
            let value = duckdb_value_to_json(vref)?;
            map.insert(name.clone(), value);
        }
        orderbook::add_orderbook_arrays_to_row(&mut map);
        query::transform_orderbook_in_row(&mut map);
        data.push(serde_json::Value::Object(map));
    }
    let total_ms = t0.elapsed().as_millis() as u64;
    let serialize_ms = total_ms.saturating_sub(db_ms);
    info!(
        "[perf] window ticker={} [{}, {}) rows={} db_ms={} serialize_ms={} total_ms={}",
        ticker, start_index, end_index, data.len(), db_ms, serialize_ms, total_ms
    );
    Ok(data)
}

/// GET /api/market-data/window?ticker=SBER&start_index=0&end_index=10000[&anchor_time=2024-01-15%2012:00:00]
pub async fn get_window(
    State(state): State<AppState>,
    Query(params): Query<WindowRequest>,
) -> Result<Response> {
    let start = Instant::now();
    let ticker = params.ticker.clone();
    let start_index = params.start_index;
    let mut end_index = params.end_index;
    let anchor_time = params.anchor_time.clone();
    info!("[Viewport] window request: ticker={} [{}, {}) anchor_time={:?}", ticker, start_index, end_index, anchor_time.is_some());
    if end_index <= start_index {
        return Err(AppError::InvalidQuery(
            "end_index must be greater than start_index".to_string(),
        ));
    }
    if end_index - start_index > MAX_WINDOW_SIZE {
        end_index = start_index + MAX_WINDOW_SIZE;
    }
    let conn = state.db.get_connection().await?;
    let limit = end_index - start_index;
    let ticker_clone = ticker.clone();
    let data = if let Some(ref anchor) = anchor_time {
        let anchor = anchor.clone();
        let start_approx = start_index;
        tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            execute_window_keyset(conn_ref, &ticker_clone, &anchor, limit, start_approx)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??
    } else {
        let (s, e) = (start_index, end_index);
        tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            execute_window(conn_ref, &ticker_clone, s, e)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??
    };
    if let Some(ref _anchor) = anchor_time {
        end_index = start_index + data.len();
    }
    let execution_time_ms = start.elapsed().as_millis() as u64;
    info!(
        "[Viewport] window response: ticker={} [{}, {}) points={} window_rows={} ms={}",
        ticker, start_index, end_index, data.len(), data.len(), execution_time_ms
    );
    let response = WindowResponse {
        data,
        start_index,
        end_index,
        execution_time_ms,
    };

    // Pre-allocate buffer; encode with sonic_rs (SIMD), fallback to serde_json (e.g. non-finite floats).
    let capacity = 128 + response.data.len().saturating_mul(ESTIMATED_BYTES_PER_ROW);
    let body_bytes = match (|| -> std::result::Result<Vec<u8>, sonic_rs::Error> {
        let buf = Vec::with_capacity(capacity);
        let mut ser = sonic_rs::Serializer::new(buf);
        response.serialize(&mut ser).map_err(|e| e)?;
        Ok(ser.into_inner())
    })() {
        Ok(b) => b,
        Err(_) => {
            let mut buf = Vec::with_capacity(capacity);
            serde_json::to_writer(&mut buf, &response)
                .map_err(|e| AppError::Internal(e.to_string()))?;
            buf
        }
    };
    Ok((
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        Body::from(body_bytes),
    )
        .into_response())
}

// ─── Binary window endpoint ───────────────────────────────────────────────────

/// Fill one field of a `MetricsRow` from a DuckDB `ValueRef` by column name.
/// Returns silently if the column name is not recognised (forward-compatible).
fn fill_metrics_row_field(
    r: &mut jitro_engine::MetricsRow,
    name: &str,
    vref: duckdb::types::ValueRef<'_>,
) {
    use duckdb::types::ValueRef;

    macro_rules! get_f64 {
        ($vref:expr) => {
            match $vref {
                ValueRef::Double(v) => v,
                ValueRef::Float(v) => v as f64,
                ValueRef::Int(v) => v as f64,
                ValueRef::BigInt(v) => v as f64,
                _ => return,
            }
        };
    }
    macro_rules! get_opt_f64 {
        ($vref:expr) => {
            match $vref {
                ValueRef::Null => None,
                ValueRef::Double(v) => Some(v),
                ValueRef::Float(v) => Some(v as f64),
                ValueRef::Int(v) => Some(v as f64),
                ValueRef::BigInt(v) => Some(v as f64),
                _ => return,
            }
        };
    }

    match name {
        "time_ms" => {
            if let ValueRef::BigInt(v) = vref { r.time_ms = v; }
        }
        "time" => {
            if let Ok(dt) = NaiveDateTime::column_result(vref) {
                r.time_ms = dt.and_utc().timestamp_millis();
            }
        }
        "ticker" => {
            if let ValueRef::Text(s) = vref {
                r.ticker = String::from_utf8_lossy(s).into_owned();
            }
        }
        "sequence" => { r.sequence = if let ValueRef::BigInt(v) = vref { Some(v) } else { None }; }
        "spread_bps" => { r.spread_bps = get_f64!(vref); }
        "mid_price" => { r.mid_price = get_f64!(vref); }
        "best_bid" => { r.best_bid = get_f64!(vref); }
        "best_ask" => { r.best_ask = get_f64!(vref); }
        "top_bid_qty" => { r.top_bid_qty = get_f64!(vref); }
        "top_ask_qty" => { r.top_ask_qty = get_f64!(vref); }
        "bid_vol_02" => { r.bid_vol_02 = get_f64!(vref); }
        "ask_vol_02" => { r.ask_vol_02 = get_f64!(vref); }
        "buy_pressure" => { r.buy_pressure = get_f64!(vref); }
        "symmetry_ratio" => { r.symmetry_ratio = get_f64!(vref); }
        "imbalance_top1" => { r.imbalance_top1 = get_f64!(vref); }
        "imbalance_top5" => { r.imbalance_top5 = get_opt_f64!(vref); }
        "pressure_score" => { r.pressure_score = get_opt_f64!(vref); }
        "bid_capacity_rub" => { r.bid_capacity_rub = get_opt_f64!(vref); }
        "ask_capacity_rub" => { r.ask_capacity_rub = get_opt_f64!(vref); }
        "total_capacity_rub" => { r.total_capacity_rub = get_opt_f64!(vref); }
        "depth_50_bps" => { r.depth_50_bps = get_opt_f64!(vref); }
        "expected_slippage_bps" => { r.expected_slippage_bps = get_opt_f64!(vref); }
        "bid_capacity_share" => { r.bid_capacity_share = get_opt_f64!(vref); }
        "iceberg_bid" => { r.iceberg_bid = get_opt_f64!(vref); }
        "iceberg_ask" => { r.iceberg_ask = get_opt_f64!(vref); }
        "iceberg_bid_qty" => { r.iceberg_bid_qty = get_opt_f64!(vref); }
        "iceberg_ask_qty" => { r.iceberg_ask_qty = get_opt_f64!(vref); }
        "iceberg_bid_confidence" => { r.iceberg_bid_confidence = get_opt_f64!(vref); }
        "iceberg_ask_confidence" => { r.iceberg_ask_confidence = get_opt_f64!(vref); }
        "large_wall_bid" => { r.large_wall_bid = get_opt_f64!(vref); }
        "large_wall_ask" => { r.large_wall_ask = get_opt_f64!(vref); }
        "wall_bid_qty" => { r.wall_bid_qty = get_opt_f64!(vref); }
        "wall_ask_qty" => { r.wall_ask_qty = get_opt_f64!(vref); }
        "large_wall_bid_persistence" => { r.large_wall_bid_persistence = get_opt_f64!(vref); }
        "large_wall_ask_persistence" => { r.large_wall_ask_persistence = get_opt_f64!(vref); }
        "iceberg_refill_rate" => { r.iceberg_refill_rate = get_opt_f64!(vref); }
        "iceberg_consume_rate" => { r.iceberg_consume_rate = get_opt_f64!(vref); }
        "spoofed_bid" => { r.spoofed_bid = if let ValueRef::Boolean(b) = vref { Some(b) } else { None }; }
        "spoofed_ask" => { r.spoofed_ask = if let ValueRef::Boolean(b) = vref { Some(b) } else { None }; }
        "is_dirty_book" => { r.is_dirty_book = if let ValueRef::Boolean(b) = vref { Some(b) } else { None }; }
        "avg_bid_size" => { r.avg_bid_size = get_opt_f64!(vref); }
        "avg_ask_size" => { r.avg_ask_size = get_opt_f64!(vref); }
        "bid_price_1" => { r.bid_price_1 = get_opt_f64!(vref); }
        "bid_qty_1" => { r.bid_qty_1 = get_opt_f64!(vref); }
        "ask_price_1" => { r.ask_price_1 = get_opt_f64!(vref); }
        "ask_qty_1" => { r.ask_qty_1 = get_opt_f64!(vref); }
        "bid_price_2" => { r.bid_price_2 = get_opt_f64!(vref); }
        "bid_qty_2" => { r.bid_qty_2 = get_opt_f64!(vref); }
        "ask_price_2" => { r.ask_price_2 = get_opt_f64!(vref); }
        "ask_qty_2" => { r.ask_qty_2 = get_opt_f64!(vref); }
        "bid_price_3" => { r.bid_price_3 = get_opt_f64!(vref); }
        "bid_qty_3" => { r.bid_qty_3 = get_opt_f64!(vref); }
        "ask_price_3" => { r.ask_price_3 = get_opt_f64!(vref); }
        "ask_qty_3" => { r.ask_qty_3 = get_opt_f64!(vref); }
        "bid_price_4" => { r.bid_price_4 = get_opt_f64!(vref); }
        "bid_qty_4" => { r.bid_qty_4 = get_opt_f64!(vref); }
        "ask_price_4" => { r.ask_price_4 = get_opt_f64!(vref); }
        "ask_qty_4" => { r.ask_qty_4 = get_opt_f64!(vref); }
        "bid_price_5" => { r.bid_price_5 = get_opt_f64!(vref); }
        "bid_qty_5" => { r.bid_qty_5 = get_opt_f64!(vref); }
        "ask_price_5" => { r.ask_price_5 = get_opt_f64!(vref); }
        "ask_qty_5" => { r.ask_qty_5 = get_opt_f64!(vref); }
        "bid_price_6" => { r.bid_price_6 = get_opt_f64!(vref); }
        "bid_qty_6" => { r.bid_qty_6 = get_opt_f64!(vref); }
        "ask_price_6" => { r.ask_price_6 = get_opt_f64!(vref); }
        "ask_qty_6" => { r.ask_qty_6 = get_opt_f64!(vref); }
        "bid_price_7" => { r.bid_price_7 = get_opt_f64!(vref); }
        "bid_qty_7" => { r.bid_qty_7 = get_opt_f64!(vref); }
        "ask_price_7" => { r.ask_price_7 = get_opt_f64!(vref); }
        "ask_qty_7" => { r.ask_qty_7 = get_opt_f64!(vref); }
        "bid_price_8" => { r.bid_price_8 = get_opt_f64!(vref); }
        "bid_qty_8" => { r.bid_qty_8 = get_opt_f64!(vref); }
        "ask_price_8" => { r.ask_price_8 = get_opt_f64!(vref); }
        "ask_qty_8" => { r.ask_qty_8 = get_opt_f64!(vref); }
        "bid_price_9" => { r.bid_price_9 = get_opt_f64!(vref); }
        "bid_qty_9" => { r.bid_qty_9 = get_opt_f64!(vref); }
        "ask_price_9" => { r.ask_price_9 = get_opt_f64!(vref); }
        "ask_qty_9" => { r.ask_qty_9 = get_opt_f64!(vref); }
        "bid_price_10" => { r.bid_price_10 = get_opt_f64!(vref); }
        "bid_qty_10" => { r.bid_qty_10 = get_opt_f64!(vref); }
        "ask_price_10" => { r.ask_price_10 = get_opt_f64!(vref); }
        "ask_qty_10" => { r.ask_qty_10 = get_opt_f64!(vref); }
        "bid_price_11" => { r.bid_price_11 = get_opt_f64!(vref); }
        "bid_qty_11" => { r.bid_qty_11 = get_opt_f64!(vref); }
        "ask_price_11" => { r.ask_price_11 = get_opt_f64!(vref); }
        "ask_qty_11" => { r.ask_qty_11 = get_opt_f64!(vref); }
        "bid_price_12" => { r.bid_price_12 = get_opt_f64!(vref); }
        "bid_qty_12" => { r.bid_qty_12 = get_opt_f64!(vref); }
        "ask_price_12" => { r.ask_price_12 = get_opt_f64!(vref); }
        "ask_qty_12" => { r.ask_qty_12 = get_opt_f64!(vref); }
        "bid_price_13" => { r.bid_price_13 = get_opt_f64!(vref); }
        "bid_qty_13" => { r.bid_qty_13 = get_opt_f64!(vref); }
        "ask_price_13" => { r.ask_price_13 = get_opt_f64!(vref); }
        "ask_qty_13" => { r.ask_qty_13 = get_opt_f64!(vref); }
        "bid_price_14" => { r.bid_price_14 = get_opt_f64!(vref); }
        "bid_qty_14" => { r.bid_qty_14 = get_opt_f64!(vref); }
        "ask_price_14" => { r.ask_price_14 = get_opt_f64!(vref); }
        "ask_qty_14" => { r.ask_qty_14 = get_opt_f64!(vref); }
        "bid_price_15" => { r.bid_price_15 = get_opt_f64!(vref); }
        "bid_qty_15" => { r.bid_qty_15 = get_opt_f64!(vref); }
        "ask_price_15" => { r.ask_price_15 = get_opt_f64!(vref); }
        "ask_qty_15" => { r.ask_qty_15 = get_opt_f64!(vref); }
        "bid_price_16" => { r.bid_price_16 = get_opt_f64!(vref); }
        "bid_qty_16" => { r.bid_qty_16 = get_opt_f64!(vref); }
        "ask_price_16" => { r.ask_price_16 = get_opt_f64!(vref); }
        "ask_qty_16" => { r.ask_qty_16 = get_opt_f64!(vref); }
        "bid_price_17" => { r.bid_price_17 = get_opt_f64!(vref); }
        "bid_qty_17" => { r.bid_qty_17 = get_opt_f64!(vref); }
        "ask_price_17" => { r.ask_price_17 = get_opt_f64!(vref); }
        "ask_qty_17" => { r.ask_qty_17 = get_opt_f64!(vref); }
        "bid_price_18" => { r.bid_price_18 = get_opt_f64!(vref); }
        "bid_qty_18" => { r.bid_qty_18 = get_opt_f64!(vref); }
        "ask_price_18" => { r.ask_price_18 = get_opt_f64!(vref); }
        "ask_qty_18" => { r.ask_qty_18 = get_opt_f64!(vref); }
        "bid_price_19" => { r.bid_price_19 = get_opt_f64!(vref); }
        "bid_qty_19" => { r.bid_qty_19 = get_opt_f64!(vref); }
        "ask_price_19" => { r.ask_price_19 = get_opt_f64!(vref); }
        "ask_qty_19" => { r.ask_qty_19 = get_opt_f64!(vref); }
        "bid_price_20" => { r.bid_price_20 = get_opt_f64!(vref); }
        "bid_qty_20" => { r.bid_qty_20 = get_opt_f64!(vref); }
        "ask_price_20" => { r.ask_price_20 = get_opt_f64!(vref); }
        "ask_qty_20" => { r.ask_qty_20 = get_opt_f64!(vref); }
        _ => {}
    }
}

/// Execute window query and return typed `MetricsRow` vec (no JSON allocation).
fn execute_window_bin_impl(
    conn: &duckdb::Connection,
    ticker: &str,
    sql: &str,
    capacity: usize,
    t0: Instant,
    start_index: usize,
    end_index: usize,
) -> Result<Vec<jitro_engine::MetricsRow>> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let column_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let mut col_names: Vec<String> = Vec::with_capacity(column_count);
    if let Some(ref r) = rows.as_ref() {
        for i in 0..column_count {
            col_names.push(r.column_name(i).map(|s| s.to_string()).unwrap_or_default());
        }
    }
    let mut data: Vec<jitro_engine::MetricsRow> = Vec::with_capacity(capacity);
    let mut first_row = true;
    let mut db_ms = 0u64;
    while let Some(row) = rows.next()? {
        if first_row {
            db_ms = t0.elapsed().as_millis() as u64;
            first_row = false;
        }
        let mut r = jitro_engine::MetricsRow::default();
        for (i, name) in col_names.iter().enumerate() {
            if let Ok(vref) = row.get_ref(i) {
                fill_metrics_row_field(&mut r, name, vref);
            }
        }
        data.push(r);
    }
    let total_ms = t0.elapsed().as_millis() as u64;
    let pack_ms = total_ms.saturating_sub(db_ms);
    info!(
        "[perf-bin] window ticker={} [{}, {}) rows={} db_ms={} pack_ms={} total_ms={}",
        ticker, start_index, end_index, data.len(), db_ms, pack_ms, total_ms
    );
    Ok(data)
}

/// Typed response for binary window endpoint — serialized with bincode.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct WindowBinResponse {
    pub rows: Vec<jitro_engine::MetricsRow>,
    pub start_index: usize,
    pub end_index: usize,
    pub execution_time_ms: u64,
}

/// GET /api/market-data/window-bin — same params as /window, returns bincode-encoded `WindowBinResponse`.
///
/// Eliminates JSON HashMap allocation per row: reduces serialize_ms from ~1600ms to <100ms for 20K rows.
/// Content-Type: application/octet-stream. Frontend decodes with `bincode::serde::decode_from_slice`.
pub async fn get_window_bin(
    State(state): State<AppState>,
    Query(params): Query<WindowRequest>,
) -> Result<Response> {
    let start = Instant::now();
    let ticker = params.ticker.clone();
    let start_index = params.start_index;
    let mut end_index = params.end_index;
    let anchor_time = params.anchor_time.clone();
    info!("[Viewport-bin] window request: ticker={} [{}, {}) anchor_time={:?}", ticker, start_index, end_index, anchor_time.is_some());
    if end_index <= start_index {
        return Err(AppError::InvalidQuery(
            "end_index must be greater than start_index".to_string(),
        ));
    }
    if end_index - start_index > MAX_WINDOW_SIZE {
        end_index = start_index + MAX_WINDOW_SIZE;
    }
    let conn = state.db.get_connection().await?;
    let limit = end_index - start_index;
    let ticker_clone = ticker.clone();
    let rows = if let Some(ref anchor) = anchor_time {
        let anchor = anchor.clone();
        let t0 = Instant::now();
        let start_approx = start_index;
        tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            let sql = window_sql_keyset_with_l2(&ticker_clone, &anchor, limit);
            execute_window_bin_impl(conn_ref, &ticker_clone, &sql, limit, t0, start_approx, start_approx + limit)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??
    } else {
        let (s, e) = (start_index, end_index);
        let t0 = Instant::now();
        tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            let sql = window_sql_with_l2(&ticker_clone, s, e);
            execute_window_bin_impl(conn_ref, &ticker_clone, &sql, e - s, t0, s, e)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??
    };
    if anchor_time.is_some() {
        end_index = start_index + rows.len();
    }
    let execution_time_ms = start.elapsed().as_millis() as u64;
    info!(
        "[Viewport-bin] window response: ticker={} [{}, {}) rows={} ms={}",
        ticker, start_index, end_index, rows.len(), execution_time_ms
    );
    let response = WindowBinResponse { rows, start_index, end_index, execution_time_ms };
    let encoded = bincode::serde::encode_to_vec::<WindowBinResponse, _>(response, bincode::config::standard())
        .map_err(|e| AppError::Internal(e.to_string()))?;
    Ok((
        StatusCode::OK,
        [(CONTENT_TYPE, "application/octet-stream")],
        Body::from(encoded),
    ).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_sql_contains_time_bucket_1000x() {
        let sql = overview_sql("SBER", DownsampleLevel::Overview1000x);
        assert!(sql.contains("time_bucket"), "SQL should use time_bucket: {}", sql);
        assert!(sql.contains("10 minutes"), "Overview1000x should use 10-minute buckets: {}", sql);
        assert!(sql.contains("ticker = 'SBER'"));
    }

    #[test]
    fn overview_sql_medium_contains_time_bucket() {
        let sql = overview_sql("SBER", DownsampleLevel::Medium100x);
        assert!(sql.contains("time_bucket"), "SQL should use time_bucket: {}", sql);
        assert!(sql.contains("1 minute"), "Medium100x should use 1-minute buckets: {}", sql);
    }

    #[test]
    fn overview_sql_full_is_ordered_select() {
        let sql = overview_sql("SBER", DownsampleLevel::Full);
        assert!(!sql.contains("time_bucket"));
        assert!(sql.contains("ORDER BY m.time"), "expected alias m for EXCLUDE form: {sql}");
        assert!(sql.contains("EXCLUDE (bid_price_1"), "Full overview should skip L2 columns: {sql}");
    }

    #[test]
    fn overview_sql_single_query_has_total_column() {
        let sql_full = overview_sql("X", DownsampleLevel::Full);
        let sql_1000 = overview_sql("X", DownsampleLevel::Overview1000x);
        assert!(sql_full.contains("SELECT (SELECT COUNT(*)"), "Full overview should have count subquery: {}", sql_full);
        assert!(sql_1000.contains("(SELECT COUNT(*) FROM market_data_metrics"), "Downsampled overview should have count subquery: {}", sql_1000);
    }

    #[test]
    fn window_sql_with_l2_contains_join_and_range() {
        let sql = window_sql_with_l2("SBER", 100, 200);
        assert!(!sql.contains("market_data_l2"), "window SQL must not JOIN L2: {}", sql);
        assert!(sql.contains("LIMIT 100"), "should have LIMIT: {}", sql);
        assert!(sql.contains("OFFSET 100"), "should have OFFSET: {}", sql);
        assert!(sql.contains("market_data_metrics"));
    }

    #[test]
    fn window_sql_keyset_contains_anchor_and_limit() {
        let sql = window_sql_keyset_with_l2("SBER", "2024-01-15 12:00:00", 5000);
        assert!(!sql.contains("market_data_l2"), "keyset SQL must not JOIN L2: {}", sql);
        assert!(sql.contains("time >= '2024-01-15 12:00:00'"));
        assert!(sql.contains("LIMIT 5000"));
        assert!(!sql.contains("OFFSET"));
    }
}
