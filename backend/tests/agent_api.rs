use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use jitro_market_data_backend::http_app::build_api_router;
use jitro_market_data_backend::test_app_state;
use tower::ServiceExt;

const SERIES_PATH: &str =
    "/api/market-data/agent/series?ticker=SBER&interval_secs=300&from_ms=0&to_ms=1";

#[tokio::test]
async fn agent_meta_returns_utc_and_revision() {
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .uri("/api/market-data/agent/meta")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["timezone"], "UTC");
    assert_eq!(v["api_revision"], 1);
}

#[tokio::test]
async fn agent_health_returns_service_shape() {
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .uri("/api/market-data/agent/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["service"], "jitro-market-data-backend");
    assert!(v["status"].is_string());
}

#[tokio::test]
async fn agent_events_returns_timeline_envelope() {
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .uri("/api/market-data/agent/events?ticker=SBER&from_ms=0&to_ms=1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["event_schema_version"], 1);
    assert!(v["events"].is_array());
    assert!(v["events"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn agent_series_returns_envelope_without_archive() {
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .uri(SERIES_PATH)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["timezone"], "UTC");
    assert_eq!(v["metrics_version"], "calculated_metrics_v1");
    assert!(v["rows"].is_array());
    assert!(v["gaps"].is_array());
}

#[tokio::test]
async fn agent_series_batch_two_tickers_without_archive() {
    let app = build_api_router(test_app_state());
    let json = serde_json::json!({
        "tickers": ["SBER", "GAZP"],
        "interval_secs": 3600,
        "from_ms": 0,
        "to_ms": 1
    });
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/market-data/agent/series/batch")
                .header("content-type", "application/json")
                .body(Body::from(json.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let series = v["series"].as_array().unwrap();
    assert_eq!(series.len(), 2);
    assert!(v["aligned_gaps"].as_array().unwrap().is_empty());
    for item in series {
        assert!(item["rows"].as_array().unwrap().is_empty());
        assert!(item["missing_at_ms"].as_array().unwrap().is_empty());
    }
}

#[tokio::test]
async fn agent_series_batch_rejects_more_than_eight_tickers() {
    let tickers: Vec<String> = (0..9).map(|i| format!("T{i}")).collect();
    let app = build_api_router(test_app_state());
    let json = serde_json::json!({
        "tickers": tickers,
        "interval_secs": 60,
        "from_ms": 0,
        "to_ms": 1
    });
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/market-data/agent/series/batch")
                .header("content-type", "application/json")
                .body(Body::from(json.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

fn correlation_body(tickers: Vec<&str>) -> String {
    serde_json::json!({
        "tickers": tickers,
        "interval_secs": 300,
        "from_ms": 0,
        "to_ms": 1,
        "field": "close",
        "max_lag_buckets": 5
    })
    .to_string()
}

#[tokio::test]
async fn agent_correlation_without_archive_warns_and_empty_matrix() {
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/market-data/agent/correlation")
                .header("content-type", "application/json")
                .body(Body::from(correlation_body(vec!["SBER", "GAZP"])))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let w = v["warnings"].as_array().unwrap();
    assert!(w
        .iter()
        .any(|x| x.as_str() == Some("no_data_source")));
    assert_eq!(v["n_points"], 0);
    let m = v["correlation_matrix"].as_array().unwrap();
    assert_eq!(m.len(), 2);
}

#[tokio::test]
async fn agent_correlation_rejects_single_ticker() {
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/market-data/agent/correlation")
                .header("content-type", "application/json")
                .body(Body::from(correlation_body(vec!["SBER"])))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn agent_correlation_rejects_unknown_field() {
    let json = serde_json::json!({
        "tickers": ["SBER", "GAZP"],
        "interval_secs": 300,
        "from_ms": 0,
        "to_ms": 1,
        "field": "not_a_real_metric"
    })
    .to_string();
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/market-data/agent/correlation")
                .header("content-type", "application/json")
                .body(Body::from(json))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

fn peers_body(anchor: &str) -> String {
    serde_json::json!({
        "anchor_ticker": anchor,
        "interval_secs": 300,
        "from_ms": 0,
        "to_ms": 1,
        "field": "close",
        "max_lag_buckets": 5,
        "candidate_top_k": 10,
        "min_common_buckets": 3,
        "list_limit": 5
    })
    .to_string()
}

#[tokio::test]
async fn agent_correlation_peers_without_archive_warns_and_empty_lists() {
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/market-data/agent/correlation/peers")
                .header("content-type", "application/json")
                .body(Body::from(peers_body("SBER")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let w = v["warnings"].as_array().unwrap();
    assert!(w
        .iter()
        .any(|x| x.as_str() == Some("no_data_source")));
    assert!(v["positive"].as_array().unwrap().is_empty());
    assert!(v["negative"].as_array().unwrap().is_empty());
    assert_eq!(v["anchor_ticker"], "SBER");
}

#[tokio::test]
async fn agent_correlation_peers_rejects_empty_anchor() {
    let mut json: serde_json::Value = serde_json::from_str(&peers_body("SBER")).unwrap();
    json["anchor_ticker"] = serde_json::json!("  ");
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/market-data/agent/correlation/peers")
                .header("content-type", "application/json")
                .body(Body::from(json.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn agent_correlation_peers_rejects_bad_field() {
    let mut json: serde_json::Value = serde_json::from_str(&peers_body("SBER")).unwrap();
    json["field"] = serde_json::json!("nope");
    let app = build_api_router(test_app_state());
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/market-data/agent/correlation/peers")
                .header("content-type", "application/json")
                .body(Body::from(json.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}
