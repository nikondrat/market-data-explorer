//! Узкий снимок реестра инструментов (Parquet): lot_size, min_step, имя и тип.
//! Генерируется из `instruments.duckdb` утилитой `export-instruments-snapshot`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use duckdb::{AccessMode, Config, Connection};
use serde::Serialize;
use tracing::{info, warn};

use crate::error::{AppError, Result};

/// Строка снимка, отдаётся в API и может кэшироваться на фронте.
#[derive(Debug, Clone, Serialize)]
pub struct InstrumentSnapshotRow {
    pub ticker: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instrument_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub lot_size: f64,
    pub min_step: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Кэш по тикеру (верхний регистр для поиска).
#[derive(Debug, Default)]
pub struct InstrumentSnapshot {
    by_ticker: HashMap<String, InstrumentSnapshotRow>,
}

impl InstrumentSnapshot {
    pub fn empty() -> Self {
        Self {
            by_ticker: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.by_ticker.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_ticker.is_empty()
    }

    pub fn get(&self, ticker: &str) -> Option<&InstrumentSnapshotRow> {
        self.by_ticker.get(&ticker.to_uppercase())
    }

    /// Читает Parquet, созданный [`export_instruments_snapshot_parquet`].
    pub fn load_from_parquet(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Err(AppError::Internal(format!(
                "instruments snapshot not a file: {}",
                path.display()
            )));
        }

        let conn = Connection::open_in_memory().map_err(AppError::Database)?;
        let p = path.display().to_string().replace('\'', "''");
        let sql = format!(
            "SELECT ticker, instrument_type, currency, lot_size, min_step, name \
             FROM read_parquet('{p}')"
        );

        let mut stmt = conn.prepare(&sql).map_err(AppError::Database)?;
        let rows = stmt
            .query_map([], |row| {
                let ticker: String = row.get(0)?;
                let instrument_type: Option<String> = row.get(1)?;
                let currency: Option<String> = row.get(2)?;
                let lot_size: Option<f64> = row.get(3)?;
                let min_step: Option<f64> = row.get(4)?;
                let name: Option<String> = row.get(5)?;
                Ok(InstrumentSnapshotRow {
                    ticker: ticker.clone(),
                    instrument_type,
                    currency,
                    lot_size: lot_size.filter(|v| v.is_finite()).unwrap_or(1.0),
                    min_step: min_step.filter(|v| v.is_finite()).unwrap_or(0.01),
                    name,
                })
            })
            .map_err(AppError::Database)?;

        let mut by_ticker = HashMap::new();
        for r in rows {
            let row = r.map_err(AppError::Database)?;
            by_ticker.insert(row.ticker.to_uppercase(), row);
        }

        Ok(Self { by_ticker })
    }
}

/// Экспорт узкого Parquet из полного `instruments.duckdb` (та же схема, что пишет radar/admin sync).
pub fn export_instruments_snapshot_parquet(source_duckdb: &Path, dest_parquet: &Path) -> Result<()> {
    if !source_duckdb.is_file() {
        return Err(AppError::Internal(format!(
            "source duckdb not found: {}",
            source_duckdb.display()
        )));
    }

    let cfg = Config::default()
        .access_mode(AccessMode::ReadOnly)
        .map_err(AppError::Database)?;
    let conn = Connection::open_with_flags(source_duckdb, cfg).map_err(AppError::Database)?;

    if let Some(parent) = dest_parquet.parent() {
        std::fs::create_dir_all(parent).map_err(AppError::Io)?;
    }

    let out = dest_parquet.display().to_string().replace('\'', "''");
    let export_sql = format!(
        r"COPY (
            SELECT
                i.ticker,
                i.type AS instrument_type,
                i.currency,
                COALESCE(
                    try_cast(max(CASE WHEN p.key = 'lot_size' THEN p.value END) AS DOUBLE),
                    1.0
                ) AS lot_size,
                COALESCE(
                    try_cast(max(CASE WHEN p.key = 'min_step' THEN p.value END) AS DOUBLE),
                    0.01
                ) AS min_step,
                max(CASE WHEN p.key = 'name' THEN p.value END) AS name
            FROM instruments i
            LEFT JOIN instrument_properties p ON p.instrument_id = i.id
            GROUP BY i.id, i.ticker, i.type, i.currency
            ORDER BY i.ticker
        ) TO '{out}' (FORMAT PARQUET, COMPRESSION ZSTD)"
    );

    conn.execute(&export_sql, [])
        .map_err(|e| AppError::Internal(format!("export snapshot: {e}")))?;

    Ok(())
}

/// Путь к снимку: `MARKET_DATA_INSTRUMENTS_SNAPSHOT_PATH`, или рядом с parquet-archive / с файлом DuckDB.
pub fn resolve_snapshot_path() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("MARKET_DATA_INSTRUMENTS_SNAPSHOT_PATH") {
        let t = p.trim();
        if !t.is_empty() {
            return Some(std::path::PathBuf::from(t));
        }
    }
    if let Ok(archive) = std::env::var("MARKET_DATA_ARCHIVE_PATH") {
        let base = std::path::PathBuf::from(archive.trim());
        for name in ["instruments_snapshot.parquet", "instruments.parquet"] {
            let candidate = base.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Ok(db_path) = std::env::var("MARKET_DATA_DB_PATH") {
        let p = std::path::PathBuf::from(db_path.trim());
        if let Some(parent) = p.parent() {
            for name in ["instruments_snapshot.parquet", "instruments.parquet"] {
                let candidate = parent.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub fn load_snapshot_from_env() -> Arc<InstrumentSnapshot> {
    let Some(path) = resolve_snapshot_path() else {
        info!("instruments snapshot: not configured (no MARKET_DATA_INSTRUMENTS_SNAPSHOT_PATH and no archive default file)");
        return Arc::new(InstrumentSnapshot::empty());
    };

    if !path.is_file() {
        warn!(
            "instruments snapshot path set but file missing: {}",
            path.display()
        );
        return Arc::new(InstrumentSnapshot::empty());
    }

    match InstrumentSnapshot::load_from_parquet(&path) {
        Ok(s) => {
            info!(
                "instruments snapshot loaded: {} tickers from {}",
                s.len(),
                path.display()
            );
            Arc::new(s)
        }
        Err(e) => {
            warn!("failed to load instruments snapshot from {}: {}", path.display(), e);
            Arc::new(InstrumentSnapshot::empty())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn export_and_load_roundtrip() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("instruments.duckdb");
        let pq_path = dir.path().join("instruments_snapshot.parquet");

        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                r"
                CREATE SEQUENCE instrument_id_seq;
                CREATE TABLE instruments (
                    id UBIGINT PRIMARY KEY DEFAULT nextval('instrument_id_seq'),
                    ticker VARCHAR UNIQUE,
                    exchange_id VARCHAR,
                    type VARCHAR,
                    currency VARCHAR,
                    expiration_at TIMESTAMPTZ
                );
                CREATE TABLE instrument_properties (
                    instrument_id UBIGINT,
                    key VARCHAR,
                    value VARCHAR,
                    PRIMARY KEY (instrument_id, key)
                );
                INSERT INTO instruments (ticker, exchange_id, type, currency)
                VALUES ('AFLT', 'x', 'share', 'rub');
                INSERT INTO instrument_properties (instrument_id, key, value)
                VALUES
                    (1, 'lot_size', '10'),
                    (1, 'min_step', '0.01'),
                    (1, 'name', 'Аэрофлот');
            ",
            )
            .unwrap();
        }

        export_instruments_snapshot_parquet(&db_path, &pq_path).unwrap();
        let snap = InstrumentSnapshot::load_from_parquet(&pq_path).unwrap();
        assert_eq!(snap.len(), 1);
        let row = snap.get("AFLT").expect("AFLT");
        assert!((row.lot_size - 10.0).abs() < 1e-9);
        assert!((row.min_step - 0.01).abs() < 1e-9);
        assert_eq!(row.name.as_deref(), Some("Аэрофлот"));
    }
}
