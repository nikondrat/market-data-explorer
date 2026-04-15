use std::env;
use std::process::{Child, Command};

const BACKEND_BIN_NAME: &str = "market-data-backend";

/// Корень репозитория market-data-explorer (`frontend/..`) или корень monorepo jitro (`workspaces/market-data/frontend` → три уровня вверх).
fn resolve_workspace_root(frontend_dir: &std::path::Path) -> std::path::PathBuf {
    let one_level = frontend_dir.parent().unwrap_or(frontend_dir);
    if one_level.join("backend/Cargo.toml").is_file() {
        return one_level.to_path_buf();
    }
    if let Some(three_up) = frontend_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
    {
        if three_up
            .join("workspaces/market-data/backend/Cargo.toml")
            .is_file()
        {
            return three_up.to_path_buf();
        }
    }
    one_level.to_path_buf()
}

/// Путь к бинарнику бэкенда: только рядом с текущим исполняемым (для .app и для dev при run.sh).
fn resolve_backend_path() -> anyhow::Result<std::path::PathBuf> {
    let exe = env::current_exe().map_err(|e| anyhow::anyhow!("current_exe: {}", e))?;
    let dir = exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent for executable"))?;
    let backend = dir.join(BACKEND_BIN_NAME);
    if !backend.exists() {
        anyhow::bail!(
            "Backend binary not found at {}.\nEnsure {} is next to this executable (e.g. run ./run.sh or use .app bundle).",
            backend.display(),
            BACKEND_BIN_NAME
        );
    }
    Ok(backend)
}

pub struct BackendProcess {
    child: Option<Child>,
}

impl BackendProcess {
    pub fn start() -> anyhow::Result<Self> {
        let backend_bin = resolve_backend_path()?;

        // Определяем корень для путей к данным (archive / legacy DB)
        let current_dir = env::current_dir()?;
        let frontend_dir =
            if current_dir.ends_with("target/debug") || current_dir.ends_with("target/release") {
                current_dir
                    .parent()
                    .and_then(|p| p.parent())
                    .unwrap_or(&current_dir)
                    .to_path_buf()
            } else {
                current_dir.clone()
            };
        let workspace_root = resolve_workspace_root(&frontend_dir);

        // Режим: Parquet (V2) или legacy DuckDB
        let mut cmd = if let Ok(archive_path) = env::var("MARKET_DATA_ARCHIVE_PATH") {
            let archive_full = if std::path::Path::new(&archive_path).is_absolute() {
                std::path::PathBuf::from(&archive_path)
            } else {
                workspace_root.join(&archive_path)
            };

            if !archive_full.exists() {
                anyhow::bail!(
                    "Archive directory not found: {}\nSet MARKET_DATA_ARCHIVE_PATH to a directory with raw/ or calculated_metrics/, or use DuckDB mode (MARKET_DATA_DB_PATH / archive/market_data_demo.duckdb).",
                    archive_full.display()
                );
            }

            let mut cmd = Command::new(&backend_bin);
            cmd.env("MARKET_DATA_ARCHIVE_PATH", archive_full);
            cmd
        } else {
            let db_path: std::path::PathBuf = if let Ok(env_path) = env::var("MARKET_DATA_DB_PATH") {
                Some(std::path::PathBuf::from(env_path))
            } else if let Ok(archive_dir) = std::fs::read_dir(workspace_root.join("archive")) {
                let mut files: Vec<_> = archive_dir
                    .filter_map(|e| e.ok())
                    .filter(|e| {
                        e.path().extension().map_or(false, |ext| ext == "duckdb")
                            && e.path().file_name().map_or(false, |n| n.to_str().map_or(false, |s| s.starts_with("market_data_")))
                    })
                    .collect();
                files.sort_by(|a, b| {
                    let ta = a.metadata().and_then(|m| m.modified()).ok();
                    let tb = b.metadata().and_then(|m| m.modified()).ok();
                    tb.cmp(&ta)
                });
                files.first().map(|e| e.path())
            } else {
                None
            }.or_else(|| {
                let fallback = workspace_root.join("archive/market_data_20260220_174139.duckdb");
                if fallback.exists() { Some(fallback) } else { None }
            }).or_else(|| {
                let fallback = workspace_root.join("market_data_20260220_174139.duckdb");
                if fallback.exists() { Some(fallback) } else { None }
            }).ok_or_else(|| anyhow::anyhow!(
                "Database not found. Place market_data_*.duckdb in archive/ or set MARKET_DATA_DB_PATH"
            ))?;

            println!("🚀 Starting backend process (legacy mode)...");
            println!("   Backend: {}", backend_bin.display());
            println!("   Database: {}", db_path.display());

            let mut cmd = Command::new(&backend_bin);
            cmd.env("MARKET_DATA_DB_PATH", db_path.to_str().unwrap());
            cmd
        };

        // Respect parent RUST_LOG so `./jitro explorer` can filter backend crates.
        if env::var("RUST_LOG").is_err() {
            cmd.env("RUST_LOG", "info");
        }
        for key in [
            "MARKET_DATA_ZMQ_URL",
            "MARKET_DATA_RELAY_WS_URL",
            "MARKET_DATA_LIVE_BUFFER_CAP",
            "MARKET_DATA_JITRO_ROOT",
            "MARKET_DATA_AUTO_FETCH",
            "MARKET_DATA_LIVE_MAX_LAG_MINUTES",
        ] {
            if let Ok(v) = env::var(key) {
                cmd.env(key, v);
            }
        }
        if env::var("MARKET_DATA_JITRO_ROOT").is_err() {
            cmd.env("MARKET_DATA_JITRO_ROOT", &workspace_root);
        }
        let child = cmd.spawn()?;

        println!("✅ Backend started with PID: {}", child.id());

        Ok(Self { child: Some(child) })
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            println!("🛑 Stopping backend process...");
            let _ = child.kill();
            let _ = child.wait();
            println!("✅ Backend stopped");
        }
    }
}

impl Drop for BackendProcess {
    fn drop(&mut self) {
        self.stop();
    }
}
