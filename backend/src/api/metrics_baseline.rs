//! Статистический baseline по `calculated_metrics` (как `parquet_baseline_profile` / compare в data-analyzer):
//! mean/std по выбранному UTC-окну и z-score для агрегата текущего бакета свечи.

use axum::extract::{Query, State};
use chrono::{TimeZone, Utc};
use serde::Serialize;
use std::collections::HashMap;

use crate::error::{AppError, Result};
use crate::AppState;

/// Метрики, согласованные с полоской LIQ/MICRO в UI и DEFAULT_METRICS в data-analyzer.
const CANDIDATE_METRICS: &[&str] = &[
    "spread_bps",
    "expected_slippage_bps",
    "depth_50_bps",
    "bid_capacity_share",
    "total_capacity_rub",
    "bid_capacity_rub",
    "ask_capacity_rub",
    "pressure_score",
    "imbalance_top1",
    "imbalance_top5",
    "symmetry_ratio",
    "buy_pressure",
    "avg_bid_size",
    "avg_ask_size",
    "top_bid_qty",
    "top_ask_qty",
    "toxicity_instant",
    "iceberg_refill_rate",
];

#[derive(Debug, serde::Deserialize)]
pub struct MetricsBaselineQuery {
    pub ticker: String,
    /// Начало бакета свечи (UTC ms), то же правило, что у `tape_bucket_bounds_ms`.
    pub bucket_start_ms: i64,
    pub interval_secs: u32,
    /// Число полных UTC-суток истории до начала **дня** бакета (не включая этот день).
    #[serde(default = "default_baseline_days")]
    pub baseline_days: u32,
}

fn default_baseline_days() -> u32 {
    30
}

fn escape_sql_literal(s: &str) -> String {
    s.replace('\'', "''")
}

fn validate_ticker(ticker: &str) -> Result<()> {
    if ticker.is_empty() || ticker.len() > 32 {
        return Err(AppError::InvalidQuery(
            "ticker must be 1..=32 chars".to_string(),
        ));
    }
    if !ticker
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return Err(AppError::InvalidQuery(
            "ticker: only ASCII alphanumeric, _, -, .".to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricBaselineEntry {
    pub baseline_mean: f64,
    pub baseline_stddev: f64,
    pub bucket_value: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zscore: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct MetricsBaselineResponse {
    pub ticker: String,
    pub baseline_from_ms: i64,
    pub baseline_to_ms: i64,
    pub bucket_start_ms: i64,
    pub bucket_end_ms: i64,
    pub interval_secs: u32,
    pub baseline_row_count: i64,
    pub bucket_row_count: i64,
    pub metrics: HashMap<String, MetricBaselineEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn utc_day_start_ms(ts_ms: i64) -> Result<i64> {
    let dt = Utc
        .timestamp_millis_opt(ts_ms)
        .single()
        .ok_or_else(|| AppError::InvalidQuery("bucket_start_ms out of range".to_string()))?;
    let day = dt.date_naive();
    let start = day
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| AppError::InvalidQuery("invalid UTC date".to_string()))?;
    Ok(Utc.from_utc_datetime(&start).timestamp_millis())
}

pub(crate) fn zscore(value: f64, mean: f64, stddev: f64) -> Option<f64> {
    if !stddev.is_finite() || stddev.abs() < 1e-12 {
        return None;
    }
    let z = (value - mean) / stddev;
    z.is_finite().then_some((z * 100.0).round() / 100.0)
}

/// GET /api/market-data/metrics-baseline
pub async fn get_metrics_baseline(
    State(state): State<AppState>,
    Query(q): Query<MetricsBaselineQuery>,
) -> Result<axum::Json<MetricsBaselineResponse>> {
    let config = state
        .db
        .config()
        .await
        .ok_or(AppError::NoDataSourceConfigured)?;
    let archive_path = config
        .archive_path
        .ok_or(AppError::NoDataSourceConfigured)?;

    let ticker = q.ticker.trim().to_string();
    validate_ticker(&ticker)?;

    if q.interval_secs == 0 || q.interval_secs > 86_400 {
        return Err(AppError::InvalidQuery(
            "interval_secs must be 1..=86400".to_string(),
        ));
    }

    let baseline_days = q.baseline_days.clamp(1, 120);

    let bucket_end_ms = q
        .bucket_start_ms
        .saturating_add(i64::from(q.interval_secs).saturating_mul(1000));
    if bucket_end_ms <= q.bucket_start_ms {
        return Err(AppError::InvalidQuery(
            "bucket interval overflow".to_string(),
        ));
    }

    let day_start_ms = utc_day_start_ms(q.bucket_start_ms)?;
    let baseline_to_ms = day_start_ms;
    let baseline_from_ms = baseline_to_ms - i64::from(baseline_days) * 86_400_000;
    if baseline_from_ms >= baseline_to_ms {
        return Err(AppError::InvalidQuery(
            "baseline window empty".to_string(),
        ));
    }

    let parquet_dir = archive_path.join(format!("calculated_metrics/ticker={}", ticker));
    let parquet_glob = parquet_dir.join("*.parquet").display().to_string();

    if !parquet_dir.exists() {
        return Err(AppError::InvalidQuery(format!(
            "No calculated_metrics for ticker {}",
            ticker
        )));
    }

    let ticker_sql = escape_sql_literal(&ticker);
    let glob_sql = escape_sql_literal(&parquet_glob);

    let conn = state.db.get_connection().await?;

    let (_use_metrics, baseline_row_count, bucket_row_count, metrics, warnings) =
        tokio::task::spawn_blocking(move || {
        let conn_ref = conn.connection();

        let mut stmt = conn_ref.prepare(&format!(
            "DESCRIBE SELECT * FROM read_parquet('{glob}', union_by_name=true) LIMIT 0",
            glob = glob_sql
        ))?;
        let mut rows = stmt.query([])?;
        let mut colnames = Vec::new();
        while let Some(row) = rows.next()? {
            colnames.push(row.get::<_, String>(0)?);
        }
        let has_col = |name: &str| colnames.iter().any(|c| c == name);

        let use_metrics: Vec<String> = CANDIDATE_METRICS
            .iter()
            .copied()
            .filter(|m| has_col(m))
            .map(String::from)
            .collect();

        if use_metrics.is_empty() {
            return Err(AppError::InvalidQuery(
                "No baseline metric columns in parquet".to_string(),
            ));
        }

        let mut base_parts = vec!["COUNT(*)::BIGINT AS n".to_string()];
        for m in &use_metrics {
            base_parts.push(format!("AVG({m}) AS avg_{m}"));
            base_parts.push(format!("STDDEV_SAMP({m}) AS std_{m}"));
        }
        let sql_base = format!(
            "SELECT {} FROM read_parquet('{glob}', union_by_name=true) \
             WHERE ticker = '{ticker}' \
             AND epoch_ms(time) >= {lo} AND epoch_ms(time) < {hi}",
            base_parts.join(", "),
            glob = glob_sql,
            ticker = ticker_sql,
            lo = baseline_from_ms,
            hi = baseline_to_ms
        );

        let mut bucket_parts = vec!["COUNT(*)::BIGINT AS n".to_string()];
        for m in &use_metrics {
            bucket_parts.push(format!("AVG({m}) AS avg_{m}"));
        }
        let sql_bucket = format!(
            "SELECT {} FROM read_parquet('{glob}', union_by_name=true) \
             WHERE ticker = '{ticker}' \
             AND epoch_ms(time) >= {lo} AND epoch_ms(time) < {hi}",
            bucket_parts.join(", "),
            glob = glob_sql,
            ticker = ticker_sql,
            lo = q.bucket_start_ms,
            hi = bucket_end_ms
        );

        let mut stmt = conn_ref.prepare(&sql_base)?;
        let mut rows = stmt.query([])?;
        let base_row = rows
            .next()?
            .ok_or_else(|| AppError::Database(duckdb::Error::QueryReturnedNoRows))?;
        let brc: i64 = base_row.get(0)?;

        let mut stmt = conn_ref.prepare(&sql_bucket)?;
        let mut rows = stmt.query([])?;
        let bkt_row = rows
            .next()?
            .ok_or_else(|| AppError::Database(duckdb::Error::QueryReturnedNoRows))?;
        let urc: i64 = bkt_row.get(0)?;

        let mut out = HashMap::new();
        for (i, m) in use_metrics.iter().enumerate() {
            let avg_idx = 1 + i * 2;
            let std_idx = avg_idx + 1;
            let mean: f64 = base_row.get(avg_idx).unwrap_or(f64::NAN);
            let stddev: f64 = base_row.get(std_idx).unwrap_or(f64::NAN);
            let value: f64 = bkt_row.get(1 + i).unwrap_or(f64::NAN);
            let z = zscore(value, mean, stddev);
            out.insert(
                m.clone(),
                MetricBaselineEntry {
                    baseline_mean: mean,
                    baseline_stddev: stddev,
                    bucket_value: value,
                    zscore: z,
                },
            );
        }

        let mut warnings = Vec::new();
        if brc < 100 {
            warnings.push(format!(
                "Мало строк в baseline ({brc}); z-score может быть нестабильным"
            ));
        }
        if urc == 0 {
            warnings.push("В бакете нет строк calculated_metrics".to_string());
        }

        Ok::<_, AppError>((use_metrics, brc, urc, out, warnings))
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    Ok(axum::Json(MetricsBaselineResponse {
        ticker,
        baseline_from_ms,
        baseline_to_ms,
        bucket_start_ms: q.bucket_start_ms,
        bucket_end_ms,
        interval_secs: q.interval_secs,
        baseline_row_count,
        bucket_row_count,
        metrics,
        warnings,
    }))
}

#[cfg(test)]
mod tests {
    use super::zscore;

    #[test]
    fn zscore_skips_zero_std() {
        assert!(zscore(10.0, 5.0, 0.0).is_none());
        assert!(zscore(10.0, 5.0, f64::NAN).is_none());
    }

    #[test]
    fn zscore_rounds_two_decimals() {
        assert_eq!(zscore(12.345, 10.0, 2.0), Some(1.17));
    }
}
