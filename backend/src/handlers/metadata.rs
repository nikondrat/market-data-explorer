//! Tickers metadata endpoint - precomputed liquidity metrics for UI filtering.

use serde::{Deserialize, Serialize};
use tracing::info;

use crate::error::{AppError, Result};
use crate::AppState;

#[derive(Debug, Serialize, Deserialize)]
pub struct TickerMetadata {
    pub ticker: String,
    pub avg_bid_capacity_rub: f64,
    pub avg_ask_capacity_rub: f64,
    pub total_avg_capacity: f64,
    pub liquidity_score: String, // "high", "medium", "low"
    pub data_points_count: usize,
    pub last_updated: String,
}

#[derive(Debug, Serialize)]
pub struct MetadataResponse {
    pub tickers: Vec<TickerMetadata>,
}

/// Aggregates liquidity metrics from recent data per ticker.
/// Avoids ROW_NUMBER() window function on full table scan (causes OOM at 330M+ rows).
/// Instead aggregates last 3 calendar days — enough for liquidity scoring, O(recent files) scan.
pub async fn get_tickers_metadata(state: &AppState) -> Result<MetadataResponse> {
    let conn = state.db.get_connection().await?;

    let metadata = tokio::task::spawn_blocking(move || {
        let conn_ref = conn.connection();

        // Aggregate only recent data to avoid full-table window sort.
        // DuckDB can push the time filter down to Parquet file-level statistics,
        // so it skips files older than 3 days entirely.
        let sql = r#"
            SELECT ticker,
                AVG(bid_capacity_rub)  AS avg_bid,
                AVG(ask_capacity_rub)  AS avg_ask,
                COUNT(*)               AS cnt
            FROM market_data_metrics
            WHERE time >= (SELECT MAX(time) FROM market_data_metrics) - INTERVAL '14 days'
              AND bid_capacity_rub IS NOT NULL
              AND ask_capacity_rub IS NOT NULL
            GROUP BY ticker
            HAVING COUNT(*) > 0
            ORDER BY ticker
        "#;

        let mut stmt = conn_ref.prepare(sql)?;
        let mut rows = stmt.query([])?;

        let last_updated = chrono::Utc::now().to_rfc3339();
        let mut tickers = Vec::new();

        while let Some(row) = rows.next()? {
            let ticker: String = row.get(0)?;
            let avg_bid: f64 = row.get::<_, Option<f64>>(1)?.unwrap_or(0.0);
            let avg_ask: f64 = row.get::<_, Option<f64>>(2)?.unwrap_or(0.0);
            let cnt: i64 = row.get(3)?;
            let data_points_count = cnt as usize;

            let total_avg = avg_bid + avg_ask;
            let liquidity_score = if total_avg > 3_000_000.0 {
                "high"
            } else if total_avg > 1_000_000.0 {
                "medium"
            } else {
                "low"
            }
            .to_string();

            tickers.push(TickerMetadata {
                ticker,
                avg_bid_capacity_rub: avg_bid,
                avg_ask_capacity_rub: avg_ask,
                total_avg_capacity: total_avg,
                liquidity_score,
                data_points_count,
                last_updated: last_updated.clone(),
            });
        }

        Ok::<_, AppError>(tickers)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    info!("📊 Metadata: {} tickers", metadata.len());

    Ok(MetadataResponse { tickers: metadata })
}
