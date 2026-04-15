use axum::Json;
use serde_json::json;

pub async fn get_agent_meta() -> Json<serde_json::Value> {
    Json(json!({
        "timezone": "UTC",
        "api_revision": 1,
        "metrics_version": "calculated_metrics_v1",
    }))
}
