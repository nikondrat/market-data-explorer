//! Run `./jitro fetch` from a configured repo root (VDS → Parquet → prepare), then reload DuckDB pools.

use axum::extract::State;
use axum::Json;
use serde::Serialize;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use crate::error::{AppError, Result};
use crate::AppState;

#[derive(Debug, Serialize)]
pub struct SyncArchiveResponse {
    pub success: bool,
    pub exit_code: Option<i32>,
    /// Last ~4k of stdout+stderr for diagnostics.
    pub log_tail: String,
}

fn auto_fetch_enabled() -> bool {
    std::env::var("MARKET_DATA_AUTO_FETCH")
        .ok()
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "0" | "false" | "no" => false,
            _ => true,
        })
        .unwrap_or(true)
}

fn jitro_root() -> Option<PathBuf> {
    std::env::var("MARKET_DATA_JITRO_ROOT")
        .ok()
        .map(PathBuf::from)
}

fn tail_combined_log(stdout: &[u8], stderr: &[u8], max: usize) -> String {
    let mut combined = String::new();
    if !stdout.is_empty() {
        combined.push_str(&String::from_utf8_lossy(stdout));
    }
    if !stderr.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(stderr));
    }
    if combined.len() <= max {
        combined
    } else {
        format!("...{}", &combined[combined.len().saturating_sub(max)..])
    }
}

/// POST /api/market-data/sync-archive — runs `./jitro fetch` in `MARKET_DATA_JITRO_ROOT`, then reloads DB pool.
///
/// Env:
/// - `MARKET_DATA_JITRO_ROOT` — absolute path to jitro repo (must contain executable `./jitro`).
/// - `MARKET_DATA_AUTO_FETCH` — set `0` / `false` to disable this endpoint.
/// - Fetch timeout: 1 hour (hardcoded).
pub async fn post_sync_archive(State(state): State<AppState>) -> Result<Json<SyncArchiveResponse>> {
    if !auto_fetch_enabled() {
        return Err(AppError::InvalidQuery(
            "Auto-fetch disabled (MARKET_DATA_AUTO_FETCH=0)".to_string(),
        ));
    }
    let root = jitro_root().ok_or_else(|| {
        AppError::InvalidQuery(
            "MARKET_DATA_JITRO_ROOT not set — cannot run ./jitro fetch".to_string(),
        )
    })?;
    let jitro_script = root.join("jitro");
    if !jitro_script.is_file() {
        return Err(AppError::InvalidQuery(format!(
            "Expected ./jitro at {}",
            jitro_script.display()
        )));
    }

    let archive_for_reload = state.db.config().await.and_then(|c| c.archive_path);

    let _lock = state.sync_archive_lock.lock().await;

    let root_clone = root.clone();
    let fetch_timeout = Duration::from_secs(3600);
    let join = tokio::task::spawn_blocking(move || {
        std::process::Command::new("bash")
            .current_dir(&root_clone)
            .arg("-lc")
            .arg("./jitro fetch")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
    });
    let join_res = tokio::time::timeout(fetch_timeout, join)
        .await
        .map_err(|_| {
            AppError::Internal(
                "./jitro fetch timed out (limit 3600s). Check VDS/network and run manually."
                    .to_string(),
            )
        })?;
    let cmd_io = join_res.map_err(|e| AppError::Internal(format!("sync join: {}", e)))?;
    let output = cmd_io.map_err(|e| AppError::Internal(format!("failed to run ./jitro fetch: {}", e)))?;

    let exit_code = output.status.code();
    let success = output.status.success();
    let log_tail = tail_combined_log(&output.stdout, &output.stderr, 4096);

    if success {
        if let Some(ref ap) = archive_for_reload {
            if let Err(e) = state.db.set_archive_path(ap.clone()).await {
                tracing::warn!("sync-archive: fetch ok but DB reload failed: {}", e);
                return Ok(Json(SyncArchiveResponse {
                    success: false,
                    exit_code,
                    log_tail: format!(
                        "{}\n\n[reload] {}",
                        log_tail,
                        e
                    ),
                }));
            }
            state.clear_query_caches();
        }
    }

    Ok(Json(SyncArchiveResponse {
        success,
        exit_code,
        log_tail,
    }))
}
