//! Fetch calculated metrics at specific candle timestamps for scanner condition suggestion.

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct CandleMetricsRequest {
    pub ticker: String,
    /// Comma-separated UTC timestamps in milliseconds.
    pub times_ms: String,
    /// Candle interval in seconds (optional).
    pub interval_secs: Option<u32>,
}

/// Снимок метрик у границы свечи (агрегат по окну бакета в parquet `calculated_metrics`).
///
/// **VPIN** — прокси по 1m-бакетам объёма (дисбаланс в скользящем окне в пайплайне материализации),
/// не эквивалент классическому VPIN Easley–O'Hara без отдельной спецификации в источнике данных.
///
/// **toxicity_instant** — мгновенный прокси токсичности/одностороннего потока в схеме БД;
/// не трактуется как доказательство манипуляции и не подменяет проверку на истории (precision/recall).
#[derive(Debug, Serialize)]
pub struct MetricSnapshot {
    pub time_ms: i64,
    pub spread_bps: f64,
    pub avg_spread_1m: f64,
    pub ticker_avg: f64,
    pub ofi: f64,
    /// Давление/агрессия в терминах `pressure_score` (зависит от ликвидности и режима дня).
    pub pressure_score: f64,
    pub toxicity_instant: f64,
    pub imbalance_top5: f64,
    /// См. документацию на `MetricSnapshot`.
    pub vpin: f64,
    pub mid_zscore: f64,
    pub obi_velocity: f64,
    pub depth_velocity: f64,
    pub rsi_14: f64,
    pub macd_histogram: f64,
    pub vol_range_pct: f64,
    pub expected_slippage_bps: f64,
    pub bid_capacity_share: f64,
    pub avg_bid_size: f64,
    pub avg_ask_size: f64,
    pub symmetry_ratio: f64,
    pub mid_price: f64,
}

#[derive(Debug, Serialize)]
pub struct CandleMetricsResponse {
    pub ticker: String,
    pub snapshots: Vec<MetricSnapshot>,
}

/// GET /api/market-data/candle-metrics?ticker=SBER&times_ms=1700000000000,1700000005000
pub async fn get_candle_metrics(
    State(state): State<AppState>,
    Query(params): Query<CandleMetricsRequest>,
) -> Result<axum::Json<CandleMetricsResponse>> {
    let config = state.db.config().await
        .ok_or(AppError::NoDataSourceConfigured)?;
    let archive_path = config.archive_path
        .ok_or(AppError::NoDataSourceConfigured)?;

    let ticker = params.ticker.trim().to_string();
    if ticker.is_empty() {
        return Err(AppError::InvalidQuery("ticker is required".to_string()));
    }

    let times_ms: Vec<i64> = params.times_ms
        .split(',')
        .filter_map(|s| s.trim().parse::<i64>().ok())
        .collect();
    if times_ms.is_empty() {
        return Err(AppError::InvalidQuery("times_ms must be non-empty comma-separated list".to_string()));
    }

    // Build parquet glob for this ticker
    let parquet_dir = archive_path.join(format!("calculated_metrics/ticker={}", ticker));
    let parquet_glob = parquet_dir.join("*.parquet").display().to_string();

    if !parquet_dir.exists() {
        return Err(AppError::InvalidQuery(format!("No calculated metrics found for ticker {}. Run materialize first.", ticker)));
    }

    let interval_ms = params.interval_secs.unwrap_or(60) as i64 * 1000;

    // Build IN list for the timestamp filter (window covers the candle duration)
    let time_conditions: Vec<String> = times_ms
        .iter()
        .map(|&ms| {
            let lo = ms;
            let hi = ms + interval_ms;
            format!("(epoch_ms(time) >= {} AND epoch_ms(time) < {})", lo, hi)
        })
        .collect();
    let time_filter = time_conditions.join(" OR ");

    // For grouping: map raw time back to the nearest requested start time
    let mut case_parts = Vec::new();
    for &ms in &times_ms {
        case_parts.push(format!("WHEN (epoch_ms(time) >= {} AND epoch_ms(time) < {}) THEN {}", ms, ms + interval_ms, ms));
    }
    let grouping_expr = format!("CASE {} ELSE 0 END", case_parts.join(" "));

    let conn = state.db.get_connection().await?;
    
    let snapshots = tokio::task::spawn_blocking(move || {
        let conn_ref = conn.connection();
        
        // Discover available columns to avoid "Column not found" errors
        let mut stmt = conn_ref.prepare(&format!("DESCRIBE SELECT * FROM read_parquet('{}', union_by_name=true) LIMIT 0", parquet_glob))?;
        let mut rows = stmt.query([])?;
        let mut available_cols = Vec::new();
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            available_cols.push(name);
        }
        let has_col = |name: &str| available_cols.iter().any(|c| c == name);

        let mut select_metrics = vec![
            "COALESCE(ofi, 0.0)            AS ofi".to_string(),
            "COALESCE(pressure_score, 0.0) AS pressure_score".to_string(),
        ];
        
        let optional_metrics = [
            "toxicity_instant", "imbalance_top5", "vpin",
            "mid_zscore", "obi_velocity", "depth_velocity", "rsi_14", "macd_histogram",
            "vol_range_pct", "expected_slippage_bps", "bid_capacity_share", "symmetry_ratio",
            "mid_price", "avg_bid_size", "avg_ask_size"
        ];

        for m in optional_metrics {
            if has_col(m) {
                select_metrics.push(format!("COALESCE({}, 0.0) AS {}", m, m));
            } else {
                select_metrics.push(format!("0.0 AS {}", m));
            }
        }

        let sql = format!(r#"
            WITH ticker_stats AS (
                SELECT AVG(spread_bps) AS ticker_avg
                FROM read_parquet('{glob}', union_by_name=true)
            ),
            raw AS (
                SELECT
                    {grouping}      AS group_ms,
                    spread_bps      AS spread_bps,
                    AVG(spread_bps) OVER (
                        ORDER BY time
                        RANGE BETWEEN INTERVAL '1 minute' PRECEDING AND CURRENT ROW
                    ) AS avg_spread_1m,
                    (SELECT ticker_avg FROM ticker_stats) AS ticker_avg,
                    {metrics}
                FROM read_parquet('{glob}', union_by_name=true)
                WHERE {filter}
            )
            SELECT
                group_ms AS time_ms,
                CAST(AVG(spread_bps)     AS DOUBLE) AS spread_bps,
                CAST(AVG(avg_spread_1m)  AS DOUBLE) AS avg_spread_1m,
                CAST(AVG(ticker_avg)     AS DOUBLE) AS ticker_avg,
                CAST(AVG(ofi)            AS DOUBLE) AS ofi,
                CAST(AVG(pressure_score) AS DOUBLE) AS pressure_score,
                CAST(AVG(toxicity_instant) AS DOUBLE) AS toxicity_instant,
                CAST(AVG(imbalance_top5) AS DOUBLE) AS imbalance_top5,
                CAST(AVG(vpin)           AS DOUBLE) AS vpin,
                CAST(AVG(mid_zscore)     AS DOUBLE) AS mid_zscore,
                CAST(AVG(obi_velocity)   AS DOUBLE) AS obi_velocity,
                CAST(AVG(depth_velocity) AS DOUBLE) AS depth_velocity,
                CAST(AVG(rsi_14)         AS DOUBLE) AS rsi_14,
                CAST(AVG(macd_histogram) AS DOUBLE) AS macd_histogram,
                CAST(AVG(vol_range_pct)  AS DOUBLE) AS vol_range_pct,
                CAST(AVG(expected_slippage_bps) AS DOUBLE) AS expected_slippage_bps,
                CAST(AVG(bid_capacity_share)    AS DOUBLE) AS bid_capacity_share,
                CAST(AVG(avg_bid_size)          AS DOUBLE) AS avg_bid_size,
                CAST(AVG(avg_ask_size)          AS DOUBLE) AS avg_ask_size,
                CAST(AVG(symmetry_ratio)        AS DOUBLE) AS symmetry_ratio,
                CAST(AVG(mid_price)             AS DOUBLE) AS mid_price
            FROM raw
            GROUP BY group_ms
            ORDER BY group_ms
        "#, 
        glob = parquet_glob, 
        filter = time_filter, 
        grouping = grouping_expr,
        metrics = select_metrics.join(",\n                ")
        );

        let mut stmt = match conn_ref.prepare(&sql) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[CandleMetrics] SQL prepare failed: {}\nSQL: {}", e, sql);
                return Err(AppError::Database(e));
            }
        };
        let mut rows = stmt.query([])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            let time_ms: i64 = row.get(0)?;
            let spread_bps: f64 = row.get(1).unwrap_or(0.0);
            let avg_spread_1m: f64 = row.get(2).unwrap_or(0.0);
            let ticker_avg: f64 = row.get(3).unwrap_or(0.0);
            let ofi: f64 = row.get(4).unwrap_or(0.0);
            let pressure_score: f64 = row.get(5).unwrap_or(0.0);
            let toxicity_instant: f64 = row.get(6).unwrap_or(0.0);
            let imbalance_top5: f64 = row.get(7).unwrap_or(0.0);
            let vpin: f64 = row.get(8).unwrap_or(0.0);
            let mid_zscore: f64 = row.get(9).unwrap_or(0.0);
            let obi_velocity: f64 = row.get(10).unwrap_or(0.0);
            let depth_velocity: f64 = row.get(11).unwrap_or(0.0);
            let rsi_14: f64 = row.get(12).unwrap_or(0.0);
            let macd_histogram: f64 = row.get(13).unwrap_or(0.0);
            let vol_range_pct: f64 = row.get(14).unwrap_or(0.0);
            let expected_slippage_bps: f64 = row.get(15).unwrap_or(0.0);
            let bid_capacity_share: f64 = row.get(16).unwrap_or(0.0);
            let avg_bid_size: f64 = row.get(17).unwrap_or(0.0);
            let avg_ask_size: f64 = row.get(18).unwrap_or(0.0);
            let symmetry_ratio: f64 = row.get(19).unwrap_or(0.0);
            let mid_price: f64 = row.get(20).unwrap_or(0.0);
            result.push(MetricSnapshot { 
                time_ms, spread_bps, avg_spread_1m, ticker_avg, ofi, pressure_score,
                toxicity_instant, imbalance_top5, vpin, mid_zscore,
                obi_velocity, depth_velocity, rsi_14, macd_histogram, vol_range_pct,
                expected_slippage_bps, bid_capacity_share, avg_bid_size, avg_ask_size, symmetry_ratio, mid_price
            });
        }
        Ok::<Vec<MetricSnapshot>, AppError>(result)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    Ok(axum::Json(CandleMetricsResponse { ticker, snapshots }))
}
