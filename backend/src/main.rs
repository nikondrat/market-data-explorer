use axum::http;
use jitro_market_data_backend::http_app::build_api_router;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::RwLock;
use std::time::Duration;
use tower_http::{compression::CompressionLayer, cors::CorsLayer, timeout::TimeoutLayer, trace::TraceLayer};
use tracing::info;
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

use jitro_market_data_backend::{
    instruments_snapshot::load_snapshot_from_env, live, models::SchemaPatternsConfig, AppState,
    DbConfig, DbState,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    tracing_subscriber::registry()
        .with(fmt::layer())
        .with(
            EnvFilter::from_default_env().add_directive(tracing::Level::INFO.into()),
        )
        .init();

    info!("🚀 Market Data Backend starting...");

    let db_state = Arc::new(DbState::new_empty());
    if let Ok(path) = std::env::var("MARKET_DATA_ARCHIVE_PATH") {
        let db_state_bg = db_state.clone();
        tokio::spawn(async move {
            let path = std::path::PathBuf::from(&path);
            info!("⏳ Initializing DB pool in background...");
            match db_state_bg.set_archive_path(path).await {
                Ok(_) => info!("✅ DB pool ready"),
                Err(e) => tracing::warn!("Failed to init DB pool: {}", e),
            }
        });
    } else {
        let config = DbConfig::from_env();
        let db_path = config.path.clone();
        let can_open = db_path.to_string_lossy() == ":memory:" || db_path.is_file();
        if can_open {
            let db_state_init = db_state.clone();
            info!("⏳ Initializing DB pool (DuckDB file)...");
            match db_state_init.set_pool_from_config(config).await {
                Ok(_) => info!("✅ DB pool ready ({})", db_path.display()),
                Err(e) => tracing::error!("Failed to init DB pool: {}", e),
            }
        } else {
            tracing::warn!(
                "MARKET_DATA_DB_PATH is not an existing file: {} — set path or MARKET_DATA_ARCHIVE_PATH",
                db_path.display()
            );
        }
    }

    let live_cap = std::env::var("MARKET_DATA_LIVE_BUFFER_CAP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5000);
    let live_hub = live::LiveFeedHub::new(live_cap);
    let live_feed_enabled = live::market_data_live_enabled();
    if live_feed_enabled {
        info!("📡 Live feed enabled (MARKET_DATA_LIVE_ENABLED=1)");
    }

    let instruments_snapshot = load_snapshot_from_env();

    let state = AppState {
        db: db_state,
        overview_cache: Arc::new(RwLock::new(HashMap::new())),
        schema_cache: Arc::new(RwLock::new(HashMap::new())),
        schema_patterns: SchemaPatternsConfig::load(),
        candle_cache: Arc::new(dashmap::DashMap::new()),
        live: live_hub,
        live_feed_enabled,
        sync_archive_lock: Arc::new(tokio::sync::Mutex::new(())),
        instruments_snapshot,
    };

    let host = std::env::var("SERVER_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = std::env::var("SERVER_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8001);
    let addr = format!("{}:{}", host, port);

    let app = build_api_router(state)
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .layer(TimeoutLayer::with_status_code(
            http::StatusCode::REQUEST_TIMEOUT,
            Duration::from_secs(300),
        ))
        .layer(CorsLayer::permissive());

    info!("📡 Listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(unix)]
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    #[cfg(not(unix))]
    ctrl_c.await;

    info!("🛑 Graceful shutdown initiated");
}
