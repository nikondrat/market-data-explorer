//! Server-side OHLCV candle aggregation via DuckDB time_bucket.
//! L2 orderbook data is served separately via /candles/l2 (on-demand, per candle).

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use duckdb::types::FromSql;
use serde::Deserialize;
use std::time::{Duration, Instant};
use tracing::info;

use crate::error::{AppError, Result};
use crate::AppState;

// ── Request / Response types ──────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CandlesRequest {
    pub ticker: String,
    /// Candle interval in seconds (10, 60, 300, 900, 3600, ...).
    pub interval_secs: u32,
    /// Anchor point as Unix milliseconds UTC — candles will be centered around this time.
    pub anchor_ms: i64,
    /// Number of candles BEFORE anchor to return (default 50).
    #[serde(default = "default_before")]
    pub before: u32,
    /// Number of candles AFTER anchor to return (default 150).
    #[serde(default = "default_after")]
    pub after: u32,
    /// When true, each bucket includes embedded L2 (`LAST(level ORDER BY time)` × 80) and
    /// `avg_bid_size` / `avg_ask_size` from L2 qty columns — expensive on large Parquet scans.
    /// Default false: OHLC + metrics only; use `/candles/l2` or viewport for orderbook.
    #[serde(default)]
    pub include_l2: bool,
}

fn default_before() -> u32 { 50 }
fn default_after() -> u32 { 150 }

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct CandlesResponse {
    pub candles: Vec<jitro_engine::CandleRow>,
    pub interval_secs: u32,
    pub execution_time_ms: u64,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct LatestTimeResponse {
    pub ts_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct L2SnapshotRequest {
    pub ticker: String,
    pub bucket_ms: i64,
    pub interval_secs: u32,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct L2Snapshot {
    pub bucket_ms: i64,
    pub bids: [(f64, f64); 20],
    pub asks: [(f64, f64); 20],
}

// ── SQL builders ──────────────────────────────────────────────────────────────

/// Buckets where OHLC and volume are all zero carry no tradable price (gaps / bad rows).
fn degenerate_bucket_sql_predicate() -> &'static str {
    "COALESCE(open, 0) = 0 AND COALESCE(high, 0) = 0 AND COALESCE(low, 0) = 0 \
     AND COALESCE(close, 0) = 0 AND COALESCE(volume, 0) = 0"
}

fn is_degenerate_empty_candle(c: &jitro_engine::CandleRow) -> bool {
    c.open == 0.0 && c.high == 0.0 && c.low == 0.0 && c.close == 0.0 && c.volume == 0.0
}

/// Mean lot size per embedded L2 level (20 slots), matching materialized `calculated_metrics`
/// when dedicated `avg_*_size` columns are absent.
fn mean_lot_over_l20_qty_columns(side: &str) -> String {
    let sum: String = (1..=20)
        .map(|i| format!("COALESCE({side}_qty_{i}, 0.0)"))
        .collect::<Vec<_>>()
        .join(" + ");
    format!("(({sum}) / 20.0)")
}

/// OHLCV + microstructure aggregates; optional per-bucket L2 (`include_l2`) — keep off for default loads.
fn candles_sql(
    ticker: &str,
    interval_secs: u32,
    anchor_ms: i64,
    before: u32,
    after: u32,
    include_l2: bool,
) -> String {
    let escaped = ticker.replace('\'', "''");
    let interval_label = format!("{} seconds", interval_secs);
    let anchor_secs = anchor_ms / 1000;

    let (avg_bid_line, avg_ask_line, dirty_trailer, l2_block) = if include_l2 {
        let mean_bid_lot = mean_lot_over_l20_qty_columns("bid");
        let mean_ask_lot = mean_lot_over_l20_qty_columns("ask");
        let l2_cols: String = (1..=20)
            .flat_map(|i| {
                vec![
                    format!("        LAST(bid_price_{i} ORDER BY time) AS bid_price_{i},"),
                    format!("        LAST(bid_qty_{i}   ORDER BY time) AS bid_qty_{i},"),
                    format!("        LAST(ask_price_{i} ORDER BY time) AS ask_price_{i},"),
                    format!("        LAST(ask_qty_{i}   ORDER BY time) AS ask_qty_{i},"),
                ]
            })
            .collect::<Vec<_>>()
            .join("\n");
        (
            format!("AVG({mean_bid_lot})                                    AS avg_bid_size,"),
            format!("AVG({mean_ask_lot})                                    AS avg_ask_size,"),
            ",",
            format!("\n{l2_cols}\n"),
        )
    } else {
        (
            "0.0                                                    AS avg_bid_size,".to_string(),
            "0.0                                                    AS avg_ask_size,".to_string(),
            "",
            String::new(),
        )
    };

    // Columns referenced by candle aggregates (no L2) — limits Parquet reads vs `SELECT *`.
    const SRC_COLS_NO_L2: &str = "time,
        mid_price,
        total_capacity_rub,
        spread_bps,
        imbalance_top1,
        bid_capacity_rub,
        ask_capacity_rub,
        pressure_score,
        depth_50_bps,
        expected_slippage_bps,
        top_bid_qty,
        top_ask_qty,
        symmetry_ratio,
        iceberg_refill_rate,
        iceberg_bid,
        iceberg_ask,
        large_wall_bid,
        large_wall_ask,
        spoofed_bid,
        spoofed_ask,
        is_dirty_book";

    let base_select = format!(
        r#"    SELECT
        time_bucket(INTERVAL '{interval_label}', time) AS bucket,
        arg_min(mid_price, time)                               AS open,
        MAX(mid_price)                                         AS high,
        MIN(mid_price)                                         AS low,
        arg_max(mid_price, time)                               AS close,
        0.0                                                   AS volume,
        COALESCE(AVG(total_capacity_rub), 0.0)                 AS avg_total_capacity_rub,
        0.0                                                   AS ofi_sum,
        0.0                                                   AS buy_vol_sum,
        0.0                                                   AS sell_vol_sum,
        COALESCE(AVG(spread_bps), 0.0)                        AS avg_spread_bps,
        COALESCE(AVG(imbalance_top1), 0.0)                    AS avg_imbalance,
        AVG(bid_capacity_rub)                                  AS avg_bid_capacity_rub,
        AVG(ask_capacity_rub)                                  AS avg_ask_capacity_rub,
        AVG(pressure_score)                                    AS avg_pressure_score,
        0.0                                                   AS avg_toxicity_proxy,
        0.0                                                   AS avg_toxicity_instant,
        0.0                                                   AS avg_vpin,
        AVG(depth_50_bps)                                      AS avg_depth_50_bps,
        AVG(expected_slippage_bps)                             AS avg_expected_slippage_bps,
        AVG(top_bid_qty)                                       AS avg_top_bid_qty,
        AVG(top_ask_qty)                                       AS avg_top_ask_qty,
        0.0                                                   AS avg_obi_velocity,
        0.0                                                   AS avg_depth_velocity,
        AVG(symmetry_ratio)                                    AS avg_symmetry_ratio,
        {avg_bid_line}
        {avg_ask_line}
        MAX(iceberg_refill_rate)                               AS avg_iceberg_refill_rate,
        0.0                                                   AS avg_mid_zscore,
        0.0                                                   AS avg_vol_range_pct,
        0.0                                                   AS avg_volatility_rel,
        0.0                                                   AS avg_momentum_pct,
        0.0                                                   AS last_rsi_14,
        0.0                                                   AS last_sma_20,
        0.0                                                   AS last_macd_line,
        0.0                                                   AS last_macd_signal,
        0.0                                                   AS last_macd_histogram,
        0.0                                                   AS last_bb_upper,
        0.0                                                   AS last_bb_middle,
        0.0                                                   AS last_bb_lower,
        MAX(iceberg_bid)                                       AS peak_iceberg_bid,
        MIN(iceberg_ask)                                       AS peak_iceberg_ask,
        MAX(large_wall_bid)                                    AS last_large_wall_bid,
        MIN(large_wall_ask)                                    AS last_large_wall_ask,
        MAX(CASE WHEN spoofed_bid THEN 1 ELSE 0 END) > 0       AS any_spoofed_bid,
        MAX(CASE WHEN spoofed_ask THEN 1 ELSE 0 END) > 0       AS any_spoofed_ask,
        MAX(CASE WHEN is_dirty_book THEN 1 ELSE 0 END) > 0     AS any_dirty_book{dirty_trailer}{l2_block}"#,
        interval_label = interval_label,
        avg_bid_line = avg_bid_line,
        avg_ask_line = avg_ask_line,
        dirty_trailer = dirty_trailer,
        l2_block = l2_block,
    );

    let degenerate = degenerate_bucket_sql_predicate();
    if include_l2 {
        format!(
            r#"WITH anchor AS (
    SELECT time_bucket(INTERVAL '{interval_label}', TIMESTAMP 'epoch' + {anchor_secs} * INTERVAL '1 second') AS bucket
),
base AS (
{base_select}
    FROM market_data_metrics
    WHERE ticker = '{escaped}'
      AND time >= (SELECT bucket FROM anchor) - {before} * INTERVAL '{interval_label}'
      AND time <  (SELECT bucket FROM anchor) + {after}  * INTERVAL '{interval_label}'
    GROUP BY 1
)
SELECT * FROM base
WHERE NOT ({degenerate})
ORDER BY bucket"#,
            interval_label = interval_label,
            anchor_secs = anchor_secs,
            base_select = base_select,
            escaped = escaped,
            before = before,
            after = after,
            degenerate = degenerate,
        )
    } else {
        format!(
            r#"WITH anchor AS (
    SELECT time_bucket(INTERVAL '{interval_label}', TIMESTAMP 'epoch' + {anchor_secs} * INTERVAL '1 second') AS bucket
),
src AS (
    SELECT
        {src_cols}
    FROM market_data_metrics
    WHERE ticker = '{escaped}'
      AND time >= (SELECT bucket FROM anchor) - {before} * INTERVAL '{interval_label}'
      AND time <  (SELECT bucket FROM anchor) + {after}  * INTERVAL '{interval_label}'
),
base AS (
{base_select}
    FROM src
    GROUP BY 1
)
SELECT * FROM base
WHERE NOT ({degenerate})
ORDER BY bucket"#,
            interval_label = interval_label,
            anchor_secs = anchor_secs,
            src_cols = SRC_COLS_NO_L2,
            base_select = base_select,
            escaped = escaped,
            before = before,
            after = after,
            degenerate = degenerate,
        )
    }
}

/// Те же OHLC + микроструктурные агрегаты, что в [`candles_sql`] без L2, по абсолютному окну UTC ms.
pub(crate) fn agent_candles_sql(
    ticker: &str,
    interval_secs: u32,
    from_ms: i64,
    to_ms: i64,
) -> String {
    let escaped = ticker.replace('\'', "''");
    let interval_label = format!("{} seconds", interval_secs);

    let (avg_bid_line, avg_ask_line, dirty_trailer, l2_block) = (
        "0.0                                                    AS avg_bid_size,".to_string(),
        "0.0                                                    AS avg_ask_size,".to_string(),
        "",
        String::new(),
    );

    const SRC_COLS_NO_L2: &str = "time,
        mid_price,
        total_capacity_rub,
        spread_bps,
        imbalance_top1,
        bid_capacity_rub,
        ask_capacity_rub,
        pressure_score,
        depth_50_bps,
        expected_slippage_bps,
        top_bid_qty,
        top_ask_qty,
        symmetry_ratio,
        iceberg_refill_rate,
        iceberg_bid,
        iceberg_ask,
        large_wall_bid,
        large_wall_ask,
        spoofed_bid,
        spoofed_ask,
        is_dirty_book";

    let base_select = format!(
        r#"    SELECT
        time_bucket(INTERVAL '{interval_label}', time) AS bucket,
        arg_min(mid_price, time)                               AS open,
        MAX(mid_price)                                         AS high,
        MIN(mid_price)                                         AS low,
        arg_max(mid_price, time)                               AS close,
        0.0                                                   AS volume,
        COALESCE(AVG(total_capacity_rub), 0.0)                 AS avg_total_capacity_rub,
        0.0                                                   AS ofi_sum,
        0.0                                                   AS buy_vol_sum,
        0.0                                                   AS sell_vol_sum,
        COALESCE(AVG(spread_bps), 0.0)                        AS avg_spread_bps,
        COALESCE(AVG(imbalance_top1), 0.0)                    AS avg_imbalance,
        AVG(bid_capacity_rub)                                  AS avg_bid_capacity_rub,
        AVG(ask_capacity_rub)                                  AS avg_ask_capacity_rub,
        AVG(pressure_score)                                    AS avg_pressure_score,
        0.0                                                   AS avg_toxicity_proxy,
        0.0                                                   AS avg_toxicity_instant,
        0.0                                                   AS avg_vpin,
        AVG(depth_50_bps)                                      AS avg_depth_50_bps,
        AVG(expected_slippage_bps)                             AS avg_expected_slippage_bps,
        AVG(top_bid_qty)                                       AS avg_top_bid_qty,
        AVG(top_ask_qty)                                       AS avg_top_ask_qty,
        0.0                                                   AS avg_obi_velocity,
        0.0                                                   AS avg_depth_velocity,
        AVG(symmetry_ratio)                                    AS avg_symmetry_ratio,
        {avg_bid_line}
        {avg_ask_line}
        MAX(iceberg_refill_rate)                               AS avg_iceberg_refill_rate,
        0.0                                                   AS avg_mid_zscore,
        0.0                                                   AS avg_vol_range_pct,
        0.0                                                   AS avg_volatility_rel,
        0.0                                                   AS avg_momentum_pct,
        0.0                                                   AS last_rsi_14,
        0.0                                                   AS last_sma_20,
        0.0                                                   AS last_macd_line,
        0.0                                                   AS last_macd_signal,
        0.0                                                   AS last_macd_histogram,
        0.0                                                   AS last_bb_upper,
        0.0                                                   AS last_bb_middle,
        0.0                                                   AS last_bb_lower,
        MAX(iceberg_bid)                                       AS peak_iceberg_bid,
        MIN(iceberg_ask)                                       AS peak_iceberg_ask,
        MAX(large_wall_bid)                                    AS last_large_wall_bid,
        MIN(large_wall_ask)                                    AS last_large_wall_ask,
        MAX(CASE WHEN spoofed_bid THEN 1 ELSE 0 END) > 0       AS any_spoofed_bid,
        MAX(CASE WHEN spoofed_ask THEN 1 ELSE 0 END) > 0       AS any_spoofed_ask,
        MAX(CASE WHEN is_dirty_book THEN 1 ELSE 0 END) > 0     AS any_dirty_book{dirty_trailer}{l2_block}"#,
        interval_label = interval_label,
        avg_bid_line = avg_bid_line,
        avg_ask_line = avg_ask_line,
        dirty_trailer = dirty_trailer,
        l2_block = l2_block,
    );

    let degenerate = degenerate_bucket_sql_predicate();
    format!(
        r#"WITH src AS (
    SELECT
        {src_cols}
    FROM market_data_metrics
    WHERE ticker = '{escaped}'
      AND epoch_ms(time) >= {from_ms}
      AND epoch_ms(time) <= {to_ms}
),
base AS (
{base_select}
    FROM src
    GROUP BY 1
)
SELECT * FROM base
WHERE NOT ({degenerate})
ORDER BY bucket"#,
        src_cols = SRC_COLS_NO_L2,
        base_select = base_select,
        escaped = escaped,
        from_ms = from_ms,
        to_ms = to_ms,
        degenerate = degenerate,
    )
}

/// Выполняет SQL свечей (как `execute_candles`) и возвращает строки + метрики perf.
pub(crate) fn execute_prepared_candles(
    conn: &duckdb::Connection,
    ticker: &str,
    sql: &str,
) -> Result<(Vec<jitro_engine::CandleRow>, u64, u64)> {
    use chrono::NaiveDateTime;
    use duckdb::types::ValueRef;

    let t0 = Instant::now();
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let col_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let mut col_names: Vec<String> = Vec::with_capacity(col_count);
    if let Some(ref r) = rows.as_ref() {
        for i in 0..col_count {
            col_names.push(r.column_name(i).map(|s| s.to_string()).unwrap_or_default());
        }
    }

    let mut result: Vec<jitro_engine::CandleRow> = Vec::new();
    let mut first_row = true;
    let mut db_ms = 0u64;

    let as_f64 = |v: ValueRef| match v {
        ValueRef::Double(f) => f,
        ValueRef::Float(f) => f as f64,
        ValueRef::Int(n) => n as f64,
        ValueRef::BigInt(n) => n as f64,
        _ => 0.0,
    };

    let opt_f64 = |v: ValueRef| -> Option<f64> {
        match v {
            ValueRef::Double(f) => Some(f),
            ValueRef::Float(f) => Some(f as f64),
            ValueRef::Int(n) => Some(n as f64),
            ValueRef::BigInt(n) => Some(n as f64),
            ValueRef::Null => None,
            _ => None,
        }
    };

    let as_bool = |v: ValueRef| -> bool {
        matches!(v, ValueRef::Boolean(true) | ValueRef::Int(1) | ValueRef::BigInt(1))
    };

    while let Some(row) = rows.next()? {
        if first_row {
            db_ms = t0.elapsed().as_millis() as u64;
            first_row = false;
        }
        let mut c = jitro_engine::CandleRow::default();
        let mut bids_arr: [(f64, f64); 20] = [(0.0, 0.0); 20];
        let mut asks_arr: [(f64, f64); 20] = [(0.0, 0.0); 20];
        for (i, name) in col_names.iter().enumerate() {
            let Ok(vref) = row.get_ref(i) else { continue };
            match name.as_str() {
                "bucket" => {
                    if let Ok(dt) = NaiveDateTime::column_result(vref) {
                        c.time_ms = dt.and_utc().timestamp_millis();
                    }
                }
                "open" => c.open = as_f64(vref),
                "high" => c.high = as_f64(vref),
                "low" => c.low = as_f64(vref),
                "close" => c.close = as_f64(vref),
                "volume" => c.volume = as_f64(vref),
                "avg_total_capacity_rub" => c.avg_total_capacity_rub = as_f64(vref),
                "avg_spread_bps" => c.avg_spread_bps = as_f64(vref),
                "avg_imbalance" => c.avg_imbalance = as_f64(vref),
                "avg_bid_capacity_rub" => c.avg_bid_capacity_rub = opt_f64(vref),
                "avg_ask_capacity_rub" => c.avg_ask_capacity_rub = opt_f64(vref),
                "avg_pressure_score" => c.avg_pressure_score = opt_f64(vref),
                "avg_depth_50_bps" => c.avg_depth_50_bps = opt_f64(vref),
                "avg_expected_slippage_bps" => c.avg_expected_slippage_bps = opt_f64(vref),
                "avg_top_bid_qty" => c.avg_top_bid_qty = opt_f64(vref),
                "avg_top_ask_qty" => c.avg_top_ask_qty = opt_f64(vref),
                "avg_symmetry_ratio" => c.avg_symmetry_ratio = opt_f64(vref),
                "avg_bid_size" => c.avg_bid_size = opt_f64(vref),
                "avg_ask_size" => c.avg_ask_size = opt_f64(vref),
                "avg_iceberg_refill_rate" => c.avg_iceberg_refill_rate = opt_f64(vref),
                "peak_iceberg_bid" => c.peak_iceberg_bid = opt_f64(vref),
                "peak_iceberg_ask" => c.peak_iceberg_ask = opt_f64(vref),
                "last_large_wall_bid" => c.last_large_wall_bid = opt_f64(vref),
                "last_large_wall_ask" => c.last_large_wall_ask = opt_f64(vref),
                "any_spoofed_bid" => c.any_spoofed_bid = Some(as_bool(vref)),
                "any_spoofed_ask" => c.any_spoofed_ask = Some(as_bool(vref)),
                "any_dirty_book" => c.any_dirty_book = Some(as_bool(vref)),
                n if n.starts_with("bid_price_") => {
                    if let Ok(idx) = n["bid_price_".len()..].trim().parse::<usize>() {
                        if idx >= 1 && idx <= 20 {
                            bids_arr[idx - 1].0 = opt_f64(vref).unwrap_or(0.0);
                        }
                    }
                }
                n if n.starts_with("bid_qty_") => {
                    if let Ok(idx) = n["bid_qty_".len()..].trim().parse::<usize>() {
                        if idx >= 1 && idx <= 20 {
                            bids_arr[idx - 1].1 = opt_f64(vref).unwrap_or(0.0);
                        }
                    }
                }
                n if n.starts_with("ask_price_") => {
                    if let Ok(idx) = n["ask_price_".len()..].trim().parse::<usize>() {
                        if idx >= 1 && idx <= 20 {
                            asks_arr[idx - 1].0 = opt_f64(vref).unwrap_or(0.0);
                        }
                    }
                }
                n if n.starts_with("ask_qty_") => {
                    if let Ok(idx) = n["ask_qty_".len()..].trim().parse::<usize>() {
                        if idx >= 1 && idx <= 20 {
                            asks_arr[idx - 1].1 = opt_f64(vref).unwrap_or(0.0);
                        }
                    }
                }
                _ => {}
            }
        }
        let has_l2 = bids_arr.iter().any(|(p, q)| *p > 0.0 && *q > 0.0)
            || asks_arr.iter().any(|(p, q)| *p > 0.0 && *q > 0.0);
        if has_l2 {
            c.bids = Some(bids_arr);
            c.asks = Some(asks_arr);
        }
        c.ticker = ticker.to_string();
        if !is_degenerate_empty_candle(&c) {
            result.push(c);
        }
    }

    let total_ms = t0.elapsed().as_millis() as u64;
    Ok((result, db_ms, total_ms))
}

/// OHLC + метрики по `[from_ms, to_ms]` (UTC ms), тот же пайплайн, что свечи без L2.
pub(crate) fn execute_agent_candles_metrics_range(
    conn: &duckdb::Connection,
    ticker: &str,
    interval_secs: u32,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<jitro_engine::CandleRow>> {
    let sql = agent_candles_sql(ticker, interval_secs, from_ms, to_ms);
    let (rows, _db_ms, total_ms) = execute_prepared_candles(conn, ticker, &sql)?;
    info!(
        "[perf-agent-series] ticker={} interval={}s from_ms={} to_ms={} rows={} total_ms={}",
        ticker,
        interval_secs,
        from_ms,
        to_ms,
        rows.len(),
        total_ms
    );
    Ok(rows)
}

/// Returns most recent timestamp (ms) in the archive for a ticker.
pub(crate) fn latest_time_sql(ticker: &str) -> String {
    let escaped = ticker.replace('\'', "''");
    format!(
        "SELECT CAST(EPOCH_MS(MAX(time)) AS BIGINT) AS ts_ms \
         FROM market_data_metrics \
         WHERE ticker = '{escaped}'"
    )
}

/// L2 snapshot for a single candle bucket (80 aggregates, called only on hover).
fn l2_snapshot_sql(ticker: &str, bucket_ms: i64, interval_secs: u32) -> String {
    let escaped = ticker.replace('\'', "''");
    let interval_label = format!("{} seconds", interval_secs);
    let bucket_secs = bucket_ms / 1000;
    let l2_cols: String = (1..=20)
        .flat_map(|i| {
            vec![
                format!("LAST(bid_price_{i} ORDER BY time) AS bid_price_{i}"),
                format!("LAST(bid_qty_{i} ORDER BY time)   AS bid_qty_{i}"),
                format!("LAST(ask_price_{i} ORDER BY time) AS ask_price_{i}"),
                format!("LAST(ask_qty_{i} ORDER BY time)   AS ask_qty_{i}"),
            ]
        })
        .collect::<Vec<_>>()
        .join(",\n    ");

    format!(
        r#"SELECT {l2_cols}
FROM market_data_metrics
WHERE ticker = '{escaped}'
  AND time >= TIMESTAMP 'epoch' + {bucket_secs} * INTERVAL '1 second'
  AND time <  TIMESTAMP 'epoch' + {bucket_secs} * INTERVAL '1 second' + INTERVAL '{interval_label}'"#
    )
}

// ── Cache helpers ─────────────────────────────────────────────────────────────

fn is_recent_anchor(anchor_ms: i64, interval_secs: u32) -> bool {
    let now_ms = chrono::Utc::now().timestamp_millis();
    (now_ms - anchor_ms).abs() < (interval_secs as i64 * 10 * 1000)
}

fn cache_ttl(anchor_ms: i64, interval_secs: u32) -> Duration {
    if is_recent_anchor(anchor_ms, interval_secs) {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(3600)
    }
}

// ── Query executors ───────────────────────────────────────────────────────────

fn execute_candles(
    conn: &duckdb::Connection,
    ticker: &str,
    interval_secs: u32,
    anchor_ms: i64,
    before: u32,
    after: u32,
    include_l2: bool,
) -> Result<Vec<jitro_engine::CandleRow>> {
    let sql = candles_sql(ticker, interval_secs, anchor_ms, before, after, include_l2);
    let (result, db_ms, total_ms) = execute_prepared_candles(conn, ticker, &sql)?;
    info!(
        "[perf-candles] ticker={} interval={}s before={} after={} rows={} db_ms={} total_ms={}",
        ticker,
        interval_secs,
        before,
        after,
        result.len(),
        db_ms,
        total_ms
    );
    Ok(result)
}

fn execute_l2_snapshot(
    conn: &duckdb::Connection,
    ticker: &str,
    bucket_ms: i64,
    interval_secs: u32,
) -> Result<L2Snapshot> {
    use duckdb::types::ValueRef;

    let sql = l2_snapshot_sql(ticker, bucket_ms, interval_secs);
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let col_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let mut col_names: Vec<String> = Vec::with_capacity(col_count);
    if let Some(ref r) = rows.as_ref() {
        for i in 0..col_count {
            col_names.push(r.column_name(i).map(|s| s.to_string()).unwrap_or_default());
        }
    }

    let mut snapshot = L2Snapshot {
        bucket_ms,
        bids: [(0.0, 0.0); 20],
        asks: [(0.0, 0.0); 20],
    };

    let as_f64 = |v: ValueRef| match v {
        ValueRef::Double(f) => f,
        ValueRef::Float(f) => f as f64,
        ValueRef::Int(n) => n as f64,
        ValueRef::BigInt(n) => n as f64,
        _ => 0.0,
    };

    if let Some(row) = rows.next()? {
        for (i, name) in col_names.iter().enumerate() {
            let Ok(vref) = row.get_ref(i) else { continue };
            let val = as_f64(vref);
            if val <= 0.0 { continue; }

            if let Some(rest) = name.strip_prefix("bid_price_") {
                if let Ok(idx) = rest.trim().parse::<usize>() {
                    if (1..=20).contains(&idx) { snapshot.bids[idx - 1].0 = val; }
                }
            } else if let Some(rest) = name.strip_prefix("bid_qty_") {
                if let Ok(idx) = rest.trim().parse::<usize>() {
                    if (1..=20).contains(&idx) { snapshot.bids[idx - 1].1 = val; }
                }
            } else if let Some(rest) = name.strip_prefix("ask_price_") {
                if let Ok(idx) = rest.trim().parse::<usize>() {
                    if (1..=20).contains(&idx) { snapshot.asks[idx - 1].0 = val; }
                }
            } else if let Some(rest) = name.strip_prefix("ask_qty_") {
                if let Ok(idx) = rest.trim().parse::<usize>() {
                    if (1..=20).contains(&idx) { snapshot.asks[idx - 1].1 = val; }
                }
            }
        }
    }

    Ok(snapshot)
}

// ── Handlers ──────────────────────────────────────────────────────────────────

/// GET /api/market-data/candles — bincode-encoded OHLCV + metrics (embedded L2 only if `include_l2=true`).
///
/// Uses in-memory cache: 30s TTL for recent anchors, 3600s for historical.
pub async fn get_candles(
    State(state): State<AppState>,
    Query(params): Query<CandlesRequest>,
) -> Result<Response> {
    let start = Instant::now();
    let ticker = params.ticker.clone();
    let interval_secs = params.interval_secs;
    let anchor_ms = params.anchor_ms;
    let before = params.before;
    let after = params.after;

    info!(
        "[Candles] request: ticker={} interval={}s anchor_ms={} before={} after={}",
        ticker, interval_secs, anchor_ms, before, after
    );

    if interval_secs == 0 {
        return Err(AppError::InvalidQuery("interval_secs must be > 0".into()));
    }

    // Normalize anchor to interval boundary for cache key stability.
    let interval_ms = interval_secs as i64 * 1000;
    let anchor_normalized = (anchor_ms / interval_ms) * interval_ms;
    let include_l2 = params.include_l2;
    let cache_key = format!(
        "{}:{}:{}:{}:{}:{}",
        ticker, interval_secs, anchor_normalized, before, after, include_l2
    );

    // Check cache (drops Ref before any await).
    let cached_bytes = state.candle_cache.get(&cache_key).and_then(|entry| {
        let (bytes, created_at) = entry.value();
        if created_at.elapsed() < cache_ttl(anchor_ms, interval_secs) {
            Some(bytes.clone())
        } else {
            None
        }
    });
    if let Some(bytes) = cached_bytes {
        info!("[Candles] cache hit: ticker={} key={}", ticker, cache_key);
        return Ok((
            StatusCode::OK,
            [(CONTENT_TYPE, "application/octet-stream")],
            Body::from(bytes),
        ).into_response());
    }

    let conn = state.db.get_connection().await?;
    let ticker_c = ticker.clone();
    let candles = tokio::task::spawn_blocking(move || {
        execute_candles(
            conn.connection(),
            &ticker_c,
            interval_secs,
            anchor_ms,
            before,
            after,
            include_l2,
        )
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    let execution_time_ms = start.elapsed().as_millis() as u64;
    info!(
        "[Candles] response: ticker={} candles={} ms={}",
        ticker, candles.len(), execution_time_ms
    );

    let response = CandlesResponse {
        candles,
        interval_secs,
        execution_time_ms,
    };
    let encoded = bincode::serde::encode_to_vec::<CandlesResponse, _>(
        response,
        bincode::config::standard(),
    )
    .map_err(|e| AppError::Internal(e.to_string()))?;

    // Store in cache.
    state.candle_cache.insert(cache_key, (encoded.clone(), Instant::now()));

    Ok((
        StatusCode::OK,
        [(CONTENT_TYPE, "application/octet-stream")],
        Body::from(encoded),
    )
    .into_response())
}

/// GET /api/market-data/latest-time — most recent timestamp in the archive for a ticker.
///
/// Returns `{ ts_ms: i64 | null }` as bincode. Used by frontend to set initial anchor_ms.
pub async fn latest_time(
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Result<Response> {
    let ticker = params.get("ticker").cloned().unwrap_or_default();
    let conn = state.db.get_connection().await?;
    let ticker_c = ticker.clone();

    let ts_ms = tokio::task::spawn_blocking(move || {
        use duckdb::types::ValueRef;
        let sql = latest_time_sql(&ticker_c);
        let mut stmt = conn.connection().prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let result: Option<i64> = if let Some(row) = rows.next()? {
            match row.get_ref(0)? {
                ValueRef::BigInt(n) => Some(n),
                ValueRef::Int(n) => Some(n as i64),
                ValueRef::HugeInt(n) => Some(n as i64),
                ValueRef::Null => None,
                _ => None,
            }
        } else {
            None
        };
        Ok::<Option<i64>, crate::error::AppError>(result)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    let body = bincode::serde::encode_to_vec(
        &LatestTimeResponse { ts_ms },
        bincode::config::standard(),
    )
    .map_err(|e| AppError::Internal(e.to_string()))?;

    Ok((
        StatusCode::OK,
        [(CONTENT_TYPE, "application/octet-stream")],
        Body::from(body),
    )
    .into_response())
}

// ── Segment endpoint types ─────────────────────────────────────────────────────

/// `SEGMENT_SIZE` must match the frontend constant exactly.
const SEGMENT_SIZE: i64 = 500;
const SEGMENT_SIZE_U32: u32 = SEGMENT_SIZE as u32;

fn default_include_l2_for_segment() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct CandleSegmentRequest {
    pub ticker: String,
    pub interval_secs: u32,
    pub segment_idx: i64,
    /// When true (default), segment rows include full metrics + per-bucket L2 like GET `/candles`.
    /// Set false for geometry-only loads (faster, smaller).
    #[serde(default = "default_include_l2_for_segment")]
    pub include_l2: bool,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct CandleSegmentResponse {
    pub segment_idx: i64,
    pub segment_size: u32,
    pub candles: Vec<jitro_engine::CandleRow>,
}

/// GET /api/market-data/candles/segment — aligned segment of 500 candles.
///
/// Computes: start_ms = segment_idx * interval_secs * 1000 * SEGMENT_SIZE
///           end_ms   = start_ms + interval_secs * 1000 * SEGMENT_SIZE
/// Empty candles array means no data for this time range.
/// Historical segments (end_ms well in the past) are safe to cache for 1h.
///
/// With default `include_l2=true`, each candle includes embedded L2 (same as GET `/candles?include_l2=true`).
pub async fn get_candles_segment(
    State(state): State<AppState>,
    Query(params): Query<CandleSegmentRequest>,
) -> Result<Response> {
    let start = Instant::now();
    let ticker = params.ticker.clone();
    let interval_secs = params.interval_secs;
    let segment_idx = params.segment_idx;
    let include_l2 = params.include_l2;

    if interval_secs == 0 {
        return Err(AppError::InvalidQuery("interval_secs must be > 0".into()));
    }

    let interval_ms = interval_secs as i64 * 1000;
    let start_ms = segment_idx * interval_ms * SEGMENT_SIZE;
    let end_ms = start_ms + interval_ms * SEGMENT_SIZE;

    let cache_key = format!("seg:{}:{}:{}:{}", ticker, interval_secs, segment_idx, include_l2);

    let cached_bytes = state.candle_cache.get(&cache_key).and_then(|entry| {
        let (bytes, created_at) = entry.value();
        // Segments entirely in the past get 1h TTL; recent segments get 30s.
        let now_ms = chrono::Utc::now().timestamp_millis();
        let ttl = if end_ms < now_ms - interval_ms * 10 {
            std::time::Duration::from_secs(3600)
        } else {
            std::time::Duration::from_secs(30)
        };
        if created_at.elapsed() < ttl { Some(bytes.clone()) } else { None }
    });
    if let Some(bytes) = cached_bytes {
        info!("[CandleSegment] cache hit: ticker={} seg={}", ticker, segment_idx);
        return Ok((
            StatusCode::OK,
            [(CONTENT_TYPE, "application/octet-stream")],
            Body::from(bytes),
        ).into_response());
    }

    let conn = state.db.get_connection().await?;
    let ticker_c = ticker.clone();
    let candles = tokio::task::spawn_blocking(move || {
        if include_l2 {
            // Same window as slim segment: [start_ms, start_ms + 500 buckets).
            execute_candles(
                conn.connection(),
                &ticker_c,
                interval_secs,
                start_ms,
                0,
                SEGMENT_SIZE_U32,
                true,
            )
        } else {
            execute_candles_range(conn.connection(), &ticker_c, interval_secs, start_ms, end_ms)
        }
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    let execution_time_ms = start.elapsed().as_millis() as u64;
    info!(
        "[CandleSegment] ticker={} seg={} interval={}s include_l2={} candles={} ms={}",
        ticker,
        segment_idx,
        interval_secs,
        include_l2,
        candles.len(),
        execution_time_ms
    );

    let response = CandleSegmentResponse {
        segment_idx,
        segment_size: SEGMENT_SIZE as u32,
        candles,
    };
    let encoded = bincode::serde::encode_to_vec::<CandleSegmentResponse, _>(
        response,
        bincode::config::standard(),
    )
    .map_err(|e| AppError::Internal(e.to_string()))?;

    state.candle_cache.insert(cache_key, (encoded.clone(), Instant::now()));

    Ok((
        StatusCode::OK,
        [(CONTENT_TYPE, "application/octet-stream")],
        Body::from(encoded),
    ).into_response())
}

/// Query candles by absolute time range [start_ms, end_ms).
fn execute_candles_range(
    conn: &duckdb::Connection,
    ticker: &str,
    interval_secs: u32,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<jitro_engine::CandleRow>> {
    use duckdb::types::ValueRef;
    use chrono::NaiveDateTime;

    let escaped = ticker.replace('\'', "''");
    let interval_label = format!("{} seconds", interval_secs);
    let start_secs = start_ms / 1000;
    let end_secs = end_ms / 1000;

    let degenerate = degenerate_bucket_sql_predicate();
    // Only `time` + `mid_price` from Parquet — segment path is for chart geometry; metrics default in Rust.
    let sql = format!(
        r#"WITH src AS (
    SELECT time, mid_price
    FROM market_data_metrics
    WHERE ticker = '{escaped}'
      AND time >= TIMESTAMP 'epoch' + {start_secs} * INTERVAL '1 second'
      AND time <  TIMESTAMP 'epoch' + {end_secs}   * INTERVAL '1 second'
),
base AS (
    SELECT
        time_bucket(INTERVAL '{interval_label}', time) AS bucket,
        arg_min(mid_price, time)                   AS open,
        MAX(mid_price)                              AS high,
        MIN(mid_price)                              AS low,
        arg_max(mid_price, time)                   AS close,
        0.0                                        AS volume,
        0.0                                         AS avg_total_capacity_rub,
        0.0                                        AS ofi_sum,
        0.0                                        AS buy_vol_sum,
        0.0                                        AS sell_vol_sum,
        0.0                                        AS avg_spread_bps,
        0.0                                        AS avg_imbalance
    FROM src
    GROUP BY 1
)
SELECT * FROM base
WHERE NOT ({degenerate})
ORDER BY 1"#
    );

    let t0 = Instant::now();
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let col_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let mut col_names: Vec<String> = Vec::with_capacity(col_count);
    if let Some(ref r) = rows.as_ref() {
        for i in 0..col_count {
            col_names.push(r.column_name(i).map(|s| s.to_string()).unwrap_or_default());
        }
    }

    let as_f64 = |v: ValueRef| match v {
        ValueRef::Double(f) => f,
        ValueRef::Float(f) => f as f64,
        ValueRef::Int(n) => n as f64,
        ValueRef::BigInt(n) => n as f64,
        _ => 0.0,
    };

    let mut result: Vec<jitro_engine::CandleRow> = Vec::new();
    while let Some(row) = rows.next()? {
        let mut c = jitro_engine::CandleRow::default();
        for (i, name) in col_names.iter().enumerate() {
            let Ok(vref) = row.get_ref(i) else { continue };
            match name.as_str() {
                "bucket" => {
                    if let Ok(dt) = NaiveDateTime::column_result(vref) {
                        c.time_ms = dt.and_utc().timestamp_millis();
                    }
                }
                "open" => c.open = as_f64(vref),
                "high" => c.high = as_f64(vref),
                "low" => c.low = as_f64(vref),
                "close" => c.close = as_f64(vref),
                "volume" => c.volume = as_f64(vref),
                "avg_total_capacity_rub" => c.avg_total_capacity_rub = as_f64(vref),
                "avg_spread_bps" => c.avg_spread_bps = as_f64(vref),
                "avg_imbalance" => c.avg_imbalance = as_f64(vref),
                _ => {}
            }
        }
        c.ticker = ticker.to_string();
        if !is_degenerate_empty_candle(&c) {
            result.push(c);
        }
    }

    info!(
        "[perf-segment] ticker={} interval={}s start_ms={} end_ms={} rows={} ms={}",
        ticker, interval_secs, start_ms, end_ms, result.len(), t0.elapsed().as_millis()
    );
    Ok(result)
}

/// GET /api/market-data/candles/l2 — L2 orderbook snapshot for a single candle bucket.
///
/// Called lazily on hover; not fetched during initial chart load.
pub async fn candles_l2_snapshot(
    State(state): State<AppState>,
    Query(req): Query<L2SnapshotRequest>,
) -> Result<Response> {
    let ticker = req.ticker.clone();
    let bucket_ms = req.bucket_ms;
    let interval_secs = req.interval_secs;

    let conn = state.db.get_connection().await?;
    let snapshot = tokio::task::spawn_blocking(move || {
        execute_l2_snapshot(conn.connection(), &ticker, bucket_ms, interval_secs)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    let body = bincode::serde::encode_to_vec(&snapshot, bincode::config::standard())
        .map_err(|e| AppError::Internal(e.to_string()))?;

    Ok((
        StatusCode::OK,
        [(CONTENT_TYPE, "application/octet-stream")],
        Body::from(body),
    )
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::candles_sql;

    #[test]
    fn candles_sql_uses_embedded_qty_for_avg_lot_not_missing_columns() {
        let sql = candles_sql("SBER", 60, 1_700_000_000_000_i64, 1, 1, true);
        assert!(
            !sql.contains("AVG(avg_bid_size)"),
            "parquet schema may omit avg_bid_size; SQL must not reference it: {sql}"
        );
        assert!(
            sql.contains("COALESCE(bid_qty_1, 0.0)") && sql.contains("COALESCE(bid_qty_20, 0.0)"),
            "expected L2-derived mean bid lot: {sql}"
        );
        assert!(
            sql.contains("COALESCE(ask_qty_1, 0.0)") && sql.contains("COALESCE(ask_qty_20, 0.0)"),
            "expected L2-derived mean ask lot: {sql}"
        );
        assert!(
            sql.contains("arg_min(mid_price, time)") && sql.contains("arg_max(mid_price, time)"),
            "open/close must skip NULL mid_price at bucket edges: {sql}"
        );
        assert!(
            sql.contains("WHERE NOT (") && sql.contains("COALESCE(volume, 0) = 0"),
            "degenerate zero-OHLCV buckets must be filtered: {sql}"
        );
    }

    #[test]
    fn candles_sql_without_l2_omits_last_orderbook_aggregates() {
        let sql = candles_sql("SBER", 60, 1_700_000_000_000_i64, 50, 150, false);
        assert!(
            !sql.contains("LAST(bid_price_1"),
            "default path must not use ordered L2 aggregates: {sql}"
        );
        assert!(
            sql.contains("0.0                                                    AS avg_bid_size,"),
            "expected constant avg_bid_size when L2 disabled: {sql}"
        );
        assert!(
            sql.contains("src AS") && sql.contains("FROM src"),
            "expected narrow src CTE for Parquet pruning: {sql}"
        );
    }

    #[test]
    fn agent_candles_sql_filters_epoch_ms_range() {
        let sql = super::agent_candles_sql("SBER", 300, 1_000, 2_000);
        assert!(sql.contains("epoch_ms(time) >= 1000"), "{sql}");
        assert!(sql.contains("epoch_ms(time) <= 2000"), "{sql}");
        assert!(sql.contains("avg_spread_bps") && sql.contains("FROM src"), "{sql}");
    }
}
