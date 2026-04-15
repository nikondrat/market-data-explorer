//! GET /api/market-data/trades — tick trades from raw `market_data` for a UTC half-open window.

use axum::extract::{Query, State};
use axum::Json;
use serde::Serialize;

use crate::handlers::trades::{query_trades_window, TradeTapeRow};
use crate::AppState;

#[derive(Debug, serde::Deserialize)]
pub struct TradesQuery {
    pub ticker: String,
    /// Inclusive lower bound, Unix milliseconds UTC.
    pub t_from_ms: i64,
    /// Exclusive upper bound, Unix milliseconds UTC.
    pub t_to_ms: i64,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

fn default_limit() -> usize {
    2000
}

#[derive(Debug, Serialize)]
pub struct TradesResponse {
    pub trades: Vec<TradeTapeRow>,
    /// False when `market_data` is missing or query failed (trades may be empty).
    pub source_available: bool,
    pub error: Option<String>,
}

pub async fn get_trades(
    State(state): State<AppState>,
    Query(q): Query<TradesQuery>,
) -> Json<TradesResponse> {
    let conn = match state.db.get_connection().await {
        Ok(c) => c,
        Err(e) => {
            return Json(TradesResponse {
                trades: vec![],
                source_available: false,
                error: Some(e.to_string()),
            });
        }
    };

    let archive = state
        .db
        .config()
        .await
        .and_then(|c| c.archive_path);

    let r = query_trades_window(
        conn.connection(),
        archive.as_deref(),
        &q.ticker,
        q.t_from_ms,
        q.t_to_ms,
        q.limit,
    );

    match r {
        Ok(trades) => Json(TradesResponse {
            trades,
            source_available: true,
            error: None,
        }),
        Err(e) => Json(TradesResponse {
            trades: vec![],
            source_available: false,
            error: Some(e.to_string()),
        }),
    }
}
