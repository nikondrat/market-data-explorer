use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::db::connection::PooledConnection;
use crate::db::{DbConfig, DbPool};
use crate::error::{AppError, Result};

pub struct DbState {
    pool: RwLock<Option<DbPool>>,
    ready: Arc<AtomicBool>,
}

impl DbState {
    pub fn new_empty() -> Self {
        Self {
            pool: RwLock::new(None),
            ready: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    pub async fn get_connection(&self) -> Result<PooledConnection> {
        let pool = self.pool.read().await.clone();
        match pool {
            Some(p) => p.get_connection().await,
            None => Err(AppError::NoDataSourceConfigured),
        }
    }

    pub async fn config(&self) -> Option<DbConfig> {
        self.pool.read().await.as_ref().map(|p| p.config().clone())
    }

    pub async fn get_pool(&self) -> Option<DbPool> {
        self.pool.read().await.clone()
    }

    pub async fn set_archive_path(&self, archive_path: PathBuf) -> Result<()> {
        let config = DbConfig::default_for_archive(archive_path.clone());

        // DbPool::new calls DuckDB synchronously — offload to blocking thread pool
        // to avoid starving the tokio executor.
        let config_clone = config.clone();
        let new_pool = tokio::task::spawn_blocking(move || DbPool::new(config_clone))
            .await
            .map_err(|e| AppError::Internal(format!("spawn_blocking join: {}", e)))??;
        *self.pool.write().await = Some(new_pool);

        self.ready.store(true, Ordering::Release);
        Ok(())
    }

    /// Инициализация пула в режиме файлового DuckDB (`MARKET_DATA_DB_PATH`, без parquet archive).
    pub async fn set_pool_from_config(&self, config: DbConfig) -> Result<()> {
        let config_clone = config.clone();
        let new_pool = tokio::task::spawn_blocking(move || DbPool::new(config_clone))
            .await
            .map_err(|e| AppError::Internal(format!("spawn_blocking join: {}", e)))??;
        *self.pool.write().await = Some(new_pool);
        self.ready.store(true, Ordering::Release);
        Ok(())
    }
}
