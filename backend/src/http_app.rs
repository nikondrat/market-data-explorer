//! Сборка `Router` для бинарника и интеграционных тестов.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::api;
use crate::db;
use crate::error;
use crate::handlers::metadata::{get_tickers_metadata, MetadataResponse};
use crate::live::ws::live_ws_handler;
use crate::models::SchemaDetailLevel;
use crate::models::SchemaRegistry;
use crate::AppState;

pub fn build_api_router(state: AppState) -> Router {
    let mut router = Router::new()
        .route("/api/health", get(health_check))
        .route("/api/health/detailed", get(health_check_detailed))
        .route("/api/market-data/schema", get(get_schema))
        .route("/api/market-data/schema/text", get(get_schema_text))
        .route("/api/market-data/query", post(api::execute_query))
        .route(
            "/api/market-data/query/analyze",
            post(api::execute_query_with_analysis),
        )
        .route("/api/market-data/templates", get(api::list_templates))
        .route("/api/market-data/templates/:id", get(api::get_template))
        .route(
            "/api/market-data/data-source",
            get(api::get_data_source).post(api::set_data_source),
        )
        .route("/api/market-data/coverage", get(api::coverage::get_coverage))
        .route(
            "/api/market-data/live-readiness",
            get(api::live_readiness::get_live_readiness),
        )
        .route(
            "/api/market-data/sync-archive",
            post(api::sync_archive::post_sync_archive),
        )
        .route("/api/market-data/warmup", post(api::post_warmup))
        .route("/api/market-data/overview", get(api::viewport::get_overview))
        .route("/api/market-data/window", get(api::viewport::get_window))
        .route("/api/market-data/window-bin", get(api::viewport::get_window_bin))
        .route("/api/market-data/candles", get(api::candles::get_candles))
        .route(
            "/api/market-data/candles/segment",
            get(api::candles::get_candles_segment),
        )
        .route(
            "/api/market-data/candles/l2",
            get(api::candles::candles_l2_snapshot),
        )
        .route("/api/market-data/trades", get(api::get_trades))
        .route(
            "/api/market-data/instruments/:ticker",
            get(api::instruments_snapshot::get_instrument_row),
        )
        .route("/api/market-data/depth-tile", get(api::get_depth_tile))
        .route("/api/market-data/latest-time", get(api::candles::latest_time))
        .route("/api/market-data/live/ws", get(live_ws_handler))
        .route("/api/market-data/search", get(api::get_search))
        .route("/api/market-data/scanner", get(api::get_scanner))
        .route(
            "/api/market-data/scanner/sequence",
            post(api::get_sequence_scanner),
        )
        .route(
            "/api/market-data/scanner/extract-pattern",
            post(api::extract_pattern),
        )
        .route(
            "/api/market-data/scanner/generate-lua",
            post(api::generate_lua),
        )
        .route("/api/market-data/candle-metrics", get(api::get_candle_metrics))
        .route(
            "/api/market-data/metrics-baseline",
            get(api::get_metrics_baseline),
        )
        .route("/api/market-data/tickers/metadata", get(handle_metadata))
        .route("/api/market-data/agent/meta", get(api::agent::get_agent_meta))
        .route(
            "/api/market-data/agent/health",
            get(api::agent::get_agent_health),
        )
        .route(
            "/api/market-data/agent/events",
            get(api::agent::get_agent_events),
        )
        .route(
            "/api/market-data/agent/series",
            get(api::agent::get_agent_series),
        )
        .route(
            "/api/market-data/agent/series/batch",
            post(api::agent::post_agent_series_batch),
        )
        .route(
            "/api/market-data/agent/correlation",
            post(api::agent::post_agent_correlation),
        )
        .route(
            "/api/market-data/agent/correlation/peers",
            post(api::agent::post_agent_correlation_peers),
        )
        .with_state(state);

    router
}

async fn health_check(State(state): State<AppState>) -> Json<serde_json::Value> {
    let status = if state.db.is_ready() {
        "online"
    } else {
        "initializing"
    };
    Json(json!({
        "status": status,
        "service": "jitro-market-data-backend",
        "version": env!("CARGO_PKG_VERSION")
    }))
}

async fn health_check_detailed(State(state): State<AppState>) -> Json<serde_json::Value> {
    let db_status = match state.db.get_connection().await {
        Ok(_) => "connected",
        Err(_) => "error",
    };

    Json(json!({
        "status": "online",
        "service": "jitro-market-data-backend",
        "version": env!("CARGO_PKG_VERSION"),
        "database": db_status
    }))
}

async fn handle_metadata(
    State(state): State<AppState>,
) -> std::result::Result<Json<MetadataResponse>, StatusCode> {
    match get_tickers_metadata(&state).await {
        Ok(metadata) => Ok(Json(metadata)),
        Err(e) => {
            tracing::error!("Metadata error: {:?}", e);
            Err(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

async fn get_schema(State(state): State<AppState>) -> error::Result<Json<SchemaRegistry>> {
    let conn = state.db.get_connection().await?;
    let schema = tokio::task::spawn_blocking(move || db::discover_schema(conn.connection()))
        .await
        .map_err(|e| error::AppError::Internal(e.to_string()))??;

    Ok(Json(schema))
}

#[derive(Debug, Deserialize)]
struct SchemaTextQuery {
    #[serde(default)]
    detail: Option<String>,
}

async fn get_schema_text(
    State(state): State<AppState>,
    Query(query): Query<SchemaTextQuery>,
) -> error::Result<Json<serde_json::Value>> {
    let detail = match query.detail.as_deref() {
        Some("minimal") => SchemaDetailLevel::Minimal,
        Some("full") => SchemaDetailLevel::Full,
        _ => SchemaDetailLevel::Normal,
    };
    let conn = state.db.get_connection().await?;
    let schema = tokio::task::spawn_blocking(move || db::discover_schema(conn.connection()))
        .await
        .map_err(|e| error::AppError::Internal(e.to_string()))??;
    let schema_text = state.get_schema_text_cached(&schema, detail);
    Ok(Json(serde_json::json!({ "schema_text": schema_text })))
}
