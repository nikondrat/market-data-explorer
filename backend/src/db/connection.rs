use duckdb::{AccessMode, Config, Connection};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::io::{Read, Seek};
use tokio::sync::Semaphore;
use tracing::{info, warn};
use crate::db::DbConfig;
use crate::error::{AppError, Result};

const PARQUET_MAGIC: &[u8] = b"PAR1";

fn list_valid_parquet_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| AppError::Internal(e.to_string()))?;
    for entry in entries {
        let entry = entry.map_err(|e| AppError::Internal(e.to_string()))?;
        let path = entry.path();
        if path.is_dir() {
            out.extend(list_valid_parquet_files(&path)?);
        } else if path.extension().map_or(false, |e| e == "parquet") {
            let mut f = std::fs::File::open(&path).map_err(|e| AppError::Internal(e.to_string()))?;
            let mut head = [0u8; 4];
            let ok_head = f.read_exact(&mut head).is_ok() && head == PARQUET_MAGIC;
            let ok_tail = f.metadata()
                .ok()
                .filter(|m| m.len() >= 8)
                .and_then(|_m| {
                    f.seek(std::io::SeekFrom::End(-4)).ok()?;
                    let mut tail = [0u8; 4];
                    f.read_exact(&mut tail).ok()?;
                    Some(tail == PARQUET_MAGIC)
                })
                .unwrap_or(false);
            if ok_head && ok_tail {
                out.push(path);
            } else {
                warn!("Skipping corrupt parquet (missing magic at start/end): {}", path.display());
            }
        }
    }
    Ok(out)
}

#[derive(Clone)]
pub struct DbPool {
    config: DbConfig,
    semaphore: Arc<Semaphore>,
    pool: Arc<Mutex<Vec<Connection>>>,
}

impl DbPool {
    pub fn new(config: DbConfig) -> Result<Self> {
        if let Some(ref archive_path) = config.archive_path {
            Self::new_parquet_backed(archive_path.clone(), config)
        } else {
            Self::new_file_backed(config)
        }
    }

    fn new_parquet_backed(archive_path: std::path::PathBuf, config: DbConfig) -> Result<Self> {
        if !archive_path.exists() {
            return Err(AppError::Internal(format!(
                "Archive directory not found: {}",
                archive_path.display()
            )));
        }
        
        info!("📊 Parquet-backed mode: {}", archive_path.display());
        info!("🔗 Pool size: {}", config.max_connections);
        info!("⏱️  Query timeout: {:?}", config.query_timeout);
        info!("💾 Memory limit: {}, threads: {}", config.memory_limit, config.threads);
        
        let mut pool = Vec::with_capacity(config.max_connections);
        for _ in 0..config.max_connections {
            pool.push(Self::create_parquet_connection(&archive_path, config.use_rust_pipeline, &config.memory_limit, config.threads)?);
        }
        let pool = Arc::new(Mutex::new(pool));
        let semaphore = Arc::new(Semaphore::new(config.max_connections));
        
        Ok(Self { config, semaphore, pool })
    }

    fn new_file_backed(config: DbConfig) -> Result<Self> {
        if config.path.to_string_lossy() != ":memory:" && !config.path.exists() {
            return Err(AppError::Internal(format!(
                "Database not found: {}",
                config.path.display()
            )));
        }
        
        info!("📊 File-backed mode: {}", config.path.display());
        info!("🔗 Pool size: {}", config.max_connections);
        info!("⏱️  Query timeout: {:?}", config.query_timeout);

        let mut pool = Vec::with_capacity(config.max_connections);
        for _ in 0..config.max_connections {
            let conn = if config.path.to_string_lossy() == ":memory:" {
                Connection::open_in_memory().map_err(|e| AppError::Database(e))?
            } else {
                let db_config = Config::default()
                    .access_mode(AccessMode::ReadOnly)
                    .map_err(|e| AppError::Database(e))?;
                Connection::open_with_flags(&config.path, db_config)
                    .map_err(|e| AppError::Database(e))?
            };
            pool.push(conn);
        }
        let pool = Arc::new(Mutex::new(pool));
        let semaphore = Arc::new(Semaphore::new(config.max_connections));

        Ok(Self { config, semaphore, pool })
    }

    fn create_parquet_connection(archive_path: &Path, use_rust_pipeline: bool, memory_limit: &str, threads: usize) -> Result<Connection> {
        let conn = Connection::open_in_memory()
            .map_err(|e| AppError::Database(e))?;

        // Memory: avoid accidental 32GB reservation on laptops. Threads: use DUCKDB_THREADS (no artificial cap).
        let safe_mem = if memory_limit == "32GB" || memory_limit == "8GB" { "4GB" } else { memory_limit };
        let safe_threads = threads.max(1);

        if let Err(e) = conn.execute(&format!("SET memory_limit='{}'", safe_mem), []) {
            warn!("Failed to set memory_limit: {}", e);
        }
        if let Err(e) = conn.execute(&format!("SET threads={}", safe_threads), []) {
            warn!("Failed to set threads: {}", e);
        }
        
        let _ = std::fs::create_dir_all("/tmp/duckdb_spill");
        if let Err(e) = conn.execute("SET temp_directory='/tmp/duckdb_spill'", []) {
            warn!("Failed to set temp_directory: {}", e);
        }
        
        // Strictly limit disk spill to 1GB to protect SSD.
        // If a query needs more, it's better to fail and optimize the SQL.
        if let Err(e) = conn.execute("SET max_temp_directory_size='1GB'", []) {
            warn!("Failed to set max_temp_directory_size: {}", e);
        }
        if let Err(e) = conn.execute("SET preserve_insertion_order=false", []) {
            warn!("Failed to set preserve_insertion_order: {}", e);
        }

        let calculated_metrics_pattern = archive_path.join("calculated_metrics/**/*.parquet");

        // When use_rust_pipeline, viewport/search use raw→metrics pipeline; calculated_metrics is optional.
        if !use_rust_pipeline && !archive_path.join("calculated_metrics").exists() {
            return Err(AppError::Internal(
                "Archive must contain calculated_metrics/ (or set MARKET_DATA_USE_RUST_PIPELINE=true for raw-only)".to_string(),
            ));
        }
        if archive_path.join("calculated_metrics").exists() {
            // hive_partitioning=true enables DuckDB to skip whole ticker= directories
            // when filtering by ticker, avoiding full-scan across all parquet files.
            if let Err(e) = conn.execute(&format!("
                CREATE VIEW market_data_metrics AS 
                SELECT * FROM read_parquet('{}',
                    hive_partitioning=true,
                    union_by_name=true);
            ", calculated_metrics_pattern.display()), []) {
                warn!("Skipping market_data_metrics view: {}", e);
            }
        }

        if archive_path.join("raw").exists() {
            let raw_dir = archive_path.join("raw");
            match list_valid_parquet_files(&raw_dir) {
                Ok(paths) if !paths.is_empty() => {
                    let list: String = paths
                        .iter()
                        .map(|p| format!("'{}'", p.display().to_string().replace('\\', "\\\\").replace('\'', "''")))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let sql = format!(
                        "CREATE VIEW market_data AS SELECT * FROM read_parquet([{}], hive_partitioning=true, filename=true, union_by_name=true)",
                        list
                    );
                    if let Err(e) = conn.execute(&sql, []) {
                        warn!("Skipping market_data view (raw): {}", e);
                    }
                }
                Ok(_) => {}
                Err(e) => warn!("Skipping market_data view (raw): {}", e),
            }
        }

        Ok(conn)
    }

    pub async fn get_connection(&self) -> Result<PooledConnection> {
        let permit = self.semaphore.clone().acquire_owned().await
            .map_err(|e| AppError::Internal(format!("Semaphore error: {}", e)))?;

        let mut guard = self.pool.lock().map_err(|e| AppError::Internal(e.to_string()))?;
        let conn = guard.pop().ok_or_else(|| AppError::Internal("Pool exhausted".to_string()))?;
        drop(guard);

        Ok(PooledConnection {
            conn: Some(conn),
            pool: self.pool.clone(),
            _permit: permit,
        })
    }

    pub fn config(&self) -> &DbConfig {
        &self.config
    }
}

pub struct PooledConnection {
    conn: Option<Connection>,
    pool: Arc<Mutex<Vec<Connection>>>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl PooledConnection {
    pub fn connection(&self) -> &Connection {
        self.conn.as_ref().expect("connection already returned to pool")
    }
}

impl Drop for PooledConnection {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            if let Ok(mut guard) = self.pool.lock() {
                guard.push(conn);
            }
        }
    }
}
