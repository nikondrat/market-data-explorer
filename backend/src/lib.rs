// Library exports for jitro-market-data-backend
// Allows integration tests to access internal modules

pub mod error;
pub mod bridge_line;
pub mod db;
pub mod data;
pub mod models;
pub mod instruments_snapshot;
pub mod api;
pub mod handlers;
pub mod analysis;
pub mod live;
pub mod lua_generator_template;
pub mod events;
pub mod http_app;

use std::sync::Arc;
use std::sync::RwLock;
use std::collections::HashMap;
use dashmap::DashMap;
use api::viewport::{DownsampleLevel, OverviewResponse};
use models::{SchemaDetailLevel, SchemaPatternsConfig};

// AppState для API handlers (shared between bin and lib)
#[derive(Clone)]
pub struct AppState {
    pub db: Arc<db::DbState>,
    pub overview_cache: Arc<RwLock<HashMap<(String, DownsampleLevel), OverviewResponse>>>,
    /// Cache for schema text by (schema_version, detail_level). Invalidated when DB schema changes.
    pub schema_cache: Arc<RwLock<HashMap<(String, SchemaDetailLevel), String>>>,
    /// Loaded once at startup from templates/schema_patterns.json.
    pub schema_patterns: SchemaPatternsConfig,
    /// In-memory cache for OHLCV candle responses: key → (encoded_bytes, inserted_at).
    /// TTL: 30s for recent anchors, 3600s for historical data.
    pub candle_cache: Arc<DashMap<String, (Vec<u8>, std::time::Instant)>>,
    /// Live bridge feed (optional ZMQ/relay ingest); shared with WebSocket `/api/market-data/live/ws`.
    pub live: crate::live::LiveFeedHub,
    /// When false: no relay/ZMQ ingest; live-readiness and live WebSocket reject clients.
    pub live_feed_enabled: bool,
    /// Serializes `./jitro fetch` runs from `POST /api/market-data/sync-archive`.
    pub sync_archive_lock: Arc<tokio::sync::Mutex<()>>,
    /// Узкий Parquet из `instruments.duckdb` (lot_size, min_step, …); см. `export-instruments-snapshot`.
    pub instruments_snapshot: Arc<crate::instruments_snapshot::InstrumentSnapshot>,
}

impl AppState {
    /// Returns human-readable schema text for API (`/api/market-data/schema/text`), with cache.
    pub fn get_schema_text_cached(
        &self,
        schema: &models::SchemaRegistry,
        detail: SchemaDetailLevel,
    ) -> String {
        let version = schema.schema_version();
        {
            let guard = self.schema_cache.read().expect("schema_cache lock");
            if let Some(cached) = guard.get(&(version.clone(), detail)) {
                return cached.clone();
            }
        }
        let text = crate::models::templates::TemplateLibrary::schema_to_text_for_llm(
            schema,
            detail,
            &self.schema_patterns,
        );
        {
            let mut guard = self.schema_cache.write().expect("schema_cache lock");
            guard.insert((version, detail), text.clone());
        }
        text
    }

    /// Clears response caches after archive reload (e.g. after `./jitro fetch`).
    pub fn clear_query_caches(&self) {
        if let Ok(mut g) = self.overview_cache.write() {
            g.clear();
        }
        if let Ok(mut g) = self.schema_cache.write() {
            g.clear();
        }
        self.candle_cache.clear();
    }
}

/// Минимальное `AppState` для интеграционных тестов HTTP API.
pub fn test_app_state() -> AppState {
    AppState {
        db: Arc::new(db::DbState::new_empty()),
        overview_cache: Arc::new(RwLock::new(HashMap::new())),
        schema_cache: Arc::new(RwLock::new(HashMap::new())),
        schema_patterns: SchemaPatternsConfig::load(),
        candle_cache: Arc::new(DashMap::new()),
        live: crate::live::LiveFeedHub::new(100),
        live_feed_enabled: false,
        sync_archive_lock: Arc::new(tokio::sync::Mutex::new(())),
        instruments_snapshot: Arc::new(crate::instruments_snapshot::InstrumentSnapshot::empty()),
    }
}

// Re-export commonly used types
pub use error::{AppError, Result};
pub use db::{DbConfig, DbPool, DbState, SQLValidator, ValidationResult};
pub use models::{
    SchemaRegistry, TableSchema, ColumnDef,
    QueryRequest, QueryResponse,
    TemplateLibrary, templates,
};
pub use models::query::QueryMode;
