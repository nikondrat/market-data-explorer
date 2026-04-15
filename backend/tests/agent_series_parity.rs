use axum::body::Body;
use axum::http::Request;
use bincode::config;
use http_body_util::BodyExt;
use jitro_market_data_backend::api::candles::CandlesResponse;
use jitro_market_data_backend::http_app::build_api_router;
use jitro_market_data_backend::test_app_state;
use std::path::PathBuf;
use tower::ServiceExt;

#[tokio::test]
#[ignore = "requires MARKET_DATA_ARCHIVE_PATH with calculated_metrics for SBER"]
async fn agent_series_row_count_matches_candles() {
    let archive = std::env::var("MARKET_DATA_ARCHIVE_PATH").expect("MARKET_DATA_ARCHIVE_PATH");
    assert!(!archive.is_empty());

    let state = test_app_state();
    state
        .db
        .set_archive_path(PathBuf::from(archive))
        .await
        .expect("archive init");

    let interval_secs: u32 = 300;
    let interval_ms = interval_secs as i64 * 1000;
    let from_ms: i64 = 1_704_067_200_000;
    let to_ms: i64 = from_ms + 24 * 60 * 60 * 1000;

    let app = build_api_router(state.clone());

    let series_uri = format!(
        "/api/market-data/agent/series?ticker=SBER&interval_secs={}&from_ms={}&to_ms={}",
        interval_secs, from_ms, to_ms
    );
    let series_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&series_uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        series_res.status().is_success(),
        "agent series status {}",
        series_res.status()
    );
    let series_body = series_res
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let series_json: serde_json::Value = serde_json::from_slice(&series_body).unwrap();
    let agent_rows = series_json["rows"].as_array().expect("rows array");
    let n_agent = agent_rows.len();

    let anchor_ms = from_ms + interval_ms;
    let span_ms = to_ms - from_ms;
    let after = ((span_ms + interval_ms - 1) / interval_ms).max(1) as u32 + 2;

    let candles_uri = format!(
        "/api/market-data/candles?ticker=SBER&interval_secs={}&anchor_ms={}&before=0&after={}&include_l2=false",
        interval_secs, anchor_ms, after
    );
    let candles_res = app
        .oneshot(
            Request::builder()
                .uri(&candles_uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        candles_res.status().is_success(),
        "candles status {}",
        candles_res.status()
    );
    let candles_bytes = candles_res
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let (candles, _): (CandlesResponse, _) =
        bincode::serde::decode_from_slice(&candles_bytes, config::standard()).unwrap();

    let in_window = candles
        .candles
        .iter()
        .filter(|c| c.time_ms >= from_ms && c.time_ms <= to_ms)
        .count();

    assert_eq!(
        n_agent, in_window,
        "agent/series row count {} vs candles filtered {} (same SQL family, UTC window [{}, {}])",
        n_agent, in_window, from_ms, to_ms
    );

    if n_agent >= 2 {
        let a0 = &agent_rows[0];
        let c0 = candles
            .candles
            .iter()
            .find(|c| c.time_ms == a0["time_ms"].as_i64().unwrap());
        assert!(c0.is_some(), "first bucket time should exist in candles");
        let c0 = c0.unwrap();
        let close_a = a0["close"].as_f64().unwrap();
        assert!((c0.close - close_a).abs() < 1e-6);
    }
}
