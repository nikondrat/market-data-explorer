use axum::extract::State;
use axum::Json;
use serde_json::json;

use crate::AppState;

pub async fn get_agent_health(State(state): State<AppState>) -> Json<serde_json::Value> {
    let db_ok = state.db.get_connection().await.is_ok();
    Json(json!({
        "status": if db_ok { "ready" } else { "degraded" },
        "database": if db_ok { "connected" } else { "unavailable" },
        "service": "jitro-market-data-backend",
    }))
}
