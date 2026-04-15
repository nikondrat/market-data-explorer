use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct DbConfig {
    pub path: PathBuf,
    pub archive_path: Option<PathBuf>,
    /// When true, viewport/search use Rust pipeline (raw → metrics) instead of SQL on calculated_metrics.
    /// Env: MARKET_DATA_USE_RUST_PIPELINE (default false). When true, archive may contain only raw/ (no calculated_metrics).
    pub use_rust_pipeline: bool,
    pub max_connections: usize,
    pub query_timeout: Duration,
    /// DuckDB memory limit string, e.g. "4GB". Env: DUCKDB_MEMORY_LIMIT, default "4GB".
    pub memory_limit: String,
    /// DuckDB thread count. Env: DUCKDB_THREADS, default 4 (no hard cap in connection setup).
    pub threads: usize,
}

impl DbConfig {
    pub fn from_env() -> Self {
        let path = std::env::var("MARKET_DATA_DB_PATH")
            .unwrap_or_else(|_| "market_data.duckdb".to_string());
        
        let archive_path = std::env::var("MARKET_DATA_ARCHIVE_PATH")
            .ok()
            .map(PathBuf::from);
        
        let max_connections = std::env::var("MAX_CONCURRENT_QUERIES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(4);
        
        let timeout_sec = std::env::var("MAX_QUERY_TIMEOUT_SEC")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(30);

        let use_rust_pipeline = std::env::var("MARKET_DATA_USE_RUST_PIPELINE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(false);

        let memory_limit = std::env::var("DUCKDB_MEMORY_LIMIT")
            .unwrap_or_else(|_| "4GB".to_string());

        let threads = std::env::var("DUCKDB_THREADS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(4);

        Self {
            path: PathBuf::from(path),
            archive_path,
            use_rust_pipeline,
            max_connections,
            query_timeout: Duration::from_secs(timeout_sec),
            memory_limit,
            threads,
        }
    }

    /// Maximum rows to collect when building a full-result report for Summary (query-and-summarize path).
    /// Env: SUMMARY_MAX_ROWS_FOR_REPORT, default 500_000.
    pub fn summary_max_rows_for_report() -> usize {
        std::env::var("SUMMARY_MAX_ROWS_FOR_REPORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(500_000)
    }
    
    pub fn with_path(mut self, path: PathBuf) -> Self {
        self.path = path;
        self
    }

    /// Build config for parquet-backed mode with given archive path. Other params from env or defaults.
    pub fn default_for_archive(archive_path: PathBuf) -> Self {
        let max_connections = std::env::var("MAX_CONCURRENT_QUERIES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(4);
        let timeout_sec = std::env::var("MAX_QUERY_TIMEOUT_SEC")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(30);
        let use_rust_pipeline = std::env::var("MARKET_DATA_USE_RUST_PIPELINE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(false);
        let memory_limit = std::env::var("DUCKDB_MEMORY_LIMIT")
            .unwrap_or_else(|_| "4GB".to_string());
        let threads = std::env::var("DUCKDB_THREADS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(4);
        Self {
            path: PathBuf::new(),
            archive_path: Some(archive_path),
            use_rust_pipeline,
            max_connections,
            query_timeout: Duration::from_secs(timeout_sec),
            memory_limit,
            threads,
        }
    }
}
