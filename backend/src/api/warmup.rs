use axum::extract::{State, Query};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;
use chrono::{DateTime, Utc};
use tracing::{info, warn};

use crate::AppState;
use crate::error::{AppError, Result};

#[derive(Debug, Deserialize)]
pub struct WarmupParams {
    pub ticker: String,
}

#[derive(Debug, Serialize)]
pub struct WarmupResponse {
    pub success: bool,
    pub message: String,
    pub gap_seconds: i64,
}

pub async fn post_warmup(
    State(state): State<AppState>,
    Query(params): Query<WarmupParams>,
) -> Result<Json<WarmupResponse>> {
    let ticker = params.ticker;
    if ticker.is_empty() {
        return Err(AppError::InvalidQuery("missing required query parameter: ticker".to_string()));
    }

    // 1. Safe DuckDB access: find path and copy
    let db_config = state.db.config().await.ok_or_else(|| AppError::Internal("DB config not available".to_string()))?;
    let archive_path = db_config.archive_path.clone().ok_or_else(|| AppError::InvalidQuery("Archive path not set".to_string()))?;
    let db_path = archive_path.join("market_data.duckdb");
    
    if !db_path.exists() {
        return Err(AppError::InvalidQuery(format!("DB not found at {}", db_path.display())));
    }

    let temp_db_path = archive_path.join("market_data_warmup.duckdb");
    std::fs::copy(&db_path, &temp_db_path).map_err(|e| AppError::Internal(format!("Failed to copy DB: {}", e)))?;

    // 2. Detect Gap
    let latest_ts = {
        let conn = duckdb::Connection::open(&temp_db_path).map_err(|e| AppError::Internal(e.to_string()))?;
        let mut stmt = conn.prepare("SELECT MAX(\"time\") FROM market_data WHERE ticker = ?").map_err(|e| AppError::Internal(e.to_string()))?;
        let ts: Option<DateTime<Utc>> = stmt.query_row([&ticker], |row| row.get(0)).unwrap_or(None);
        ts
    };
    let _ = std::fs::remove_file(&temp_db_path);

    let now = Utc::now();
    let latest_ts = latest_ts.unwrap_or_else(|| now - Duration::from_secs(3600)); // Default 1h back if no data
    let gap_seconds = now.signed_duration_since(latest_ts).num_seconds();

    info!("🔥 Warmup requested for {}. Gap: {}s", ticker, gap_seconds);

    if gap_seconds > 5 {
        // 3. Orchestrate Warmup Chain
        
        // 3.1 EXPORT_DATE=TODAY to Radar
        send_zmq_command("EXPORT_DATE=TODAY")?;
        tokio::time::sleep(Duration::from_millis(500)).await; // Small wait for export

        // 3.2 Rsync tail
        run_rsync(&archive_path).await?;

        // 3.3 Prepare today
        run_jitro_prepare(&ticker).await?;

        // 3.4 Reload DB in AppState
        state.db.set_archive_path(archive_path.clone()).await?;
        state.clear_query_caches();
    }

    // 4. Ingestion stream to Radar
    stream_to_radar(&state, &ticker, latest_ts).await?;

    Ok(Json(WarmupResponse {
        success: true,
        message: format!("Warmup complete for {}", ticker),
        gap_seconds,
    }))
}

fn send_zmq_command(cmd: &str) -> Result<()> {
    let addr = std::env::var("JITRO_ZMQ_COMMAND_URL").unwrap_or_else(|_| "tcp://127.0.0.1:5557".to_string());
    let ctx = zmq::Context::new();
    let socket = ctx.socket(zmq::PUSH).map_err(|e| AppError::Internal(format!("ZMQ context: {}", e)))?;
    socket.connect(&addr).map_err(|e| AppError::Internal(format!("ZMQ connect {}: {}", addr, e)))?;
    socket.send(cmd, 0).map_err(|e| AppError::Internal(format!("ZMQ send: {}", e)))?;
    Ok(())
}

async fn run_rsync(archive_path: &Path) -> Result<()> {
    let vds_host = std::env::var("JITRO_VDS_HOST").map_err(|_| AppError::Internal("JITRO_VDS_HOST not set".to_string()))?;
    let vds_path = std::env::var("JITRO_VDS_PATH").unwrap_or_else(|_| "/root/jitro".to_string());
    let ssh_user = std::env::var("JITRO_SSH_USER").unwrap_or_else(|_| "root".to_string());
    
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let remote_src = format!("{}@{}:{}/archive/raw/{}.parquet", ssh_user, vds_host, vds_path, today);
    let local_dest = archive_path.join("raw").join(format!("{}.parquet", today));

    info!("📡 Syncing tail: {} → {}", remote_src, local_dest.display());

    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("rsync")
            .arg("-avz")
            .arg(remote_src)
            .arg(local_dest)
            .output()
    }).await.map_err(|e| AppError::Internal(e.to_string()))?
      .map_err(|e| AppError::Internal(format!("rsync failed: {}", e)))?;

    if !output.status.success() {
        warn!("rsync stderr: {}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(())
}

async fn run_jitro_prepare(ticker: &str) -> Result<()> {
    let root = std::env::var("MARKET_DATA_JITRO_ROOT").map_err(|_| AppError::Internal("MARKET_DATA_JITRO_ROOT not set".to_string()))?;
    let today = Utc::now().format("%Y-%m-%d").to_string();
    
    info!("⚙️ Running fast prepare for {} on {}", ticker, today);

    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("bash")
            .current_dir(&root)
            .arg("-lc")
            .arg(format!("./jitro prepare --date={}", today))
            .output()
    }).await.map_err(|e| AppError::Internal(e.to_string()))?
      .map_err(|e| AppError::Internal(format!("prepare failed: {}", e)))?;

    if !output.status.success() {
        warn!("prepare stderr: {}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(())
}

async fn stream_to_radar(state: &AppState, ticker: &str, since: DateTime<Utc>) -> Result<()> {
    let warmup_url = std::env::var("JITRO_ZMQ_WARMUP_URL").unwrap_or_else(|_| "tcp://127.0.0.1:5556".to_string());
    let ctx = zmq::Context::new();
    let socket = ctx.socket(zmq::PUSH).map_err(|e| AppError::Internal(format!("ZMQ context: {}", e)))?;
    socket.connect(&warmup_url).map_err(|e| AppError::Internal(format!("ZMQ connect {}: {}", warmup_url, e)))?;

    socket.send("WARMUP_START", 0).map_err(|e| AppError::Internal(format!("ZMQ send START: {}", e)))?;

    let conn = state.db.get_connection().await?;
    let ticker_c = ticker.to_string();
    let rows = tokio::task::spawn_blocking(move || {
        let mut stmt = conn.connection().prepare(
            "SELECT msg_type, payload FROM market_data WHERE ticker = ? AND \"time\" > ? ORDER BY \"time\" ASC"
        )?;
        let rows = stmt.query_map([&ticker_c, &since.to_rfc3339()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?.collect::<std::result::Result<Vec<(String, String)>, _>>()?;
        Ok::<_, duckdb::Error>(rows)
    }).await.map_err(|e| AppError::Internal(e.to_string()))??;

    info!("📤 Streaming {} warmup rows to Radar for {}", rows.len(), ticker);

    for (msg_type, payload) in rows {
        let line = format!("{}:{}", msg_type, payload);
        socket.send(&line, 0).map_err(|e| AppError::Internal(format!("ZMQ send data: {}", e)))?;
    }

    socket.send("WARMUP_DONE", 0).map_err(|e| AppError::Internal(format!("ZMQ send DONE: {}", e)))?;
    Ok(())
}
