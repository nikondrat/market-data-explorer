//! DB stats for LLM context (e.g. ticker count in market_data_metrics).

use duckdb::Connection;
use crate::error::{AppError, Result};

/// Returns COUNT(DISTINCT ticker) from market_data_metrics if the table/view exists.
/// Used to inject "Unique tickers: N" into SQL Builder prompt.
pub fn get_market_data_ticker_count(conn: &Connection) -> Result<Option<u64>> {
    conn.query_row(
        "SELECT COUNT(DISTINCT ticker) FROM market_data_metrics",
        [],
        |row| row.get::<_, i64>(0),
    )
    .map(|n| Some(n.max(0) as u64))
    .map_err(AppError::Database)
    .or_else(|_| Ok(None))
}
