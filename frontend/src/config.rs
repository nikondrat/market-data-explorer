use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use directories::ProjectDirs;

/// Live WebSocket overlay in Explorer. Enable with `cargo build --features live_feed`.
#[cfg(feature = "live_feed")]
pub const LIVE_FEED_UI_ENABLED: bool = true;
#[cfg(not(feature = "live_feed"))]
pub const LIVE_FEED_UI_ENABLED: bool = false;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub backend_url: String,
    pub db_path: Option<PathBuf>,
    /// Display timezone: None or "" = MSK (Europe/Moscow), "UTC" = UTC, other = custom IANA.
    #[serde(default)]
    pub display_timezone: Option<String>,
    /// Last opened project paths for Recent menu.
    #[serde(default)]
    pub recent_projects: Vec<PathBuf>,
    /// System notifications when agent results arrive (macOS: with sound). Default on.
    #[serde(default)]
    pub system_notifications_enabled: bool,
    /// Subscribe to JITRO admin `/ws/alerts` (ops alerts from radar). URL is resolved automatically (see `resolve_ops_alerts_ws_url`).
    #[serde(default)]
    pub ops_alerts_enabled: bool,
    /// Optional override for ops WebSocket URL (advanced). If unset: `JITRO_OPS_ALERTS_WS_URL`, then `JITRO_VDS_HOST` / default host.
    #[serde(default)]
    pub ops_alerts_ws_url: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            backend_url: "http://localhost:8001".to_string(),
            db_path: None,
            display_timezone: None,
            recent_projects: Vec::new(),
            system_notifications_enabled: true,
            ops_alerts_enabled: true,
            ops_alerts_ws_url: None,
        }
    }
}

/// TOML file format: paths as strings for compatibility.
#[derive(Debug, Serialize, Deserialize)]
struct ConfigFile {
    backend_url: Option<String>,
    db_path: Option<String>,
    display_timezone: Option<String>,
    recent_projects: Option<Vec<String>>,
    system_notifications_enabled: Option<bool>,
    ops_alerts_enabled: Option<bool>,
    ops_alerts_ws_url: Option<String>,
}

fn config_path() -> Option<PathBuf> {
    ProjectDirs::from("com", "jitro", "market-data-explorer")
        .map(|d| d.config_dir().join("config.toml"))
}

/// Directory for app config (same as parent of config.toml).
pub fn config_dir() -> Option<PathBuf> {
    config_path().and_then(|p| p.parent().map(PathBuf::from))
}

pub fn load_config() -> AppConfig {
    let path = match config_path() {
        Some(p) => p,
        None => return AppConfig::default(),
    };
    let Ok(data) = std::fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    let file: ConfigFile = match toml::from_str(&data) {
        Ok(f) => f,
        Err(_) => return AppConfig::default(),
    };
    AppConfig {
        backend_url: file
            .backend_url
            .unwrap_or_else(|| "http://localhost:8001".to_string()),
        db_path: file.db_path.map(PathBuf::from),
        display_timezone: file.display_timezone,
        recent_projects: file
            .recent_projects
            .unwrap_or_default()
            .into_iter()
            .map(PathBuf::from)
            .collect(),
        system_notifications_enabled: file.system_notifications_enabled.unwrap_or(true),
        ops_alerts_enabled: file.ops_alerts_enabled.unwrap_or(true),
        ops_alerts_ws_url: file.ops_alerts_ws_url,
    }
}

/// Ops alerts WebSocket: optional TOML override, else env, else project default host on port 8000.
pub fn resolve_ops_alerts_ws_url(override_opt: Option<&str>) -> String {
    if let Some(s) = override_opt {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(u) = std::env::var("JITRO_OPS_ALERTS_WS_URL") {
        let t = u.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    let host = std::env::var("JITRO_VDS_HOST")
        .or_else(|_| std::env::var("VDS_HOST"))
        .unwrap_or_else(|_| "85.239.47.167".to_string());
    let host = host.trim().trim_matches('"').to_string();
    format!("ws://{}:8000/ws/alerts", host)
}

pub fn save_config(config: &AppConfig) -> anyhow::Result<()> {
    let path = config_path().ok_or_else(|| anyhow::anyhow!("No config directory"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = ConfigFile {
        backend_url: Some(config.backend_url.clone()),
        db_path: config
            .db_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        display_timezone: config.display_timezone.clone(),
        recent_projects: Some(
            config
                .recent_projects
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        ),
        system_notifications_enabled: Some(config.system_notifications_enabled),
        ops_alerts_enabled: Some(config.ops_alerts_enabled),
        ops_alerts_ws_url: config.ops_alerts_ws_url.clone(),
    };
    let data = toml::to_string_pretty(&file)?;
    std::fs::write(&path, data)?;
    Ok(())
}

/// Push path to recent_projects (front, dedupe), keep at most `max`.
pub fn push_recent_project(config: &mut AppConfig, path: PathBuf, max: usize) {
    let s = path.to_string_lossy().into_owned();
    config.recent_projects.retain(|p| p.to_string_lossy() != s);
    config.recent_projects.insert(0, path);
    if config.recent_projects.len() > max {
        config.recent_projects.truncate(max);
    }
}
