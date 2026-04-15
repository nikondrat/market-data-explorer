use anyhow::Result;
use chrono::{DateTime, Utc};
use duckdb::{params, Connection};
use jitro_gateway::{Exchange, InstrumentInfo};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum InstrumentType {
    Stock,
    Future,
    Crypto,
    Macro,
}

impl InstrumentType {
    pub fn from_str(s: &str) -> Self {
        match s.to_uppercase().as_str() {
            "STOCK" | "SHARE" => InstrumentType::Stock,
            "FUTURE" | "FUTURES" => InstrumentType::Future,
            "CRYPTO" => InstrumentType::Crypto,
            "MACRO" => InstrumentType::Macro,
            _ => InstrumentType::Stock,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum RelationshipType {
    Basis,
    Proxy,
    Hedge,
    Underlying,
}

impl RelationshipType {
    pub fn from_str(s: &str) -> Self {
        match s.to_uppercase().as_str() {
            "BASIS" => RelationshipType::Basis,
            "PROXY" => RelationshipType::Proxy,
            "HEDGE" => RelationshipType::Hedge,
            "UNDERLYING" => RelationshipType::Underlying,
            _ => RelationshipType::Basis,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instrument {
    pub id: u64,
    pub ticker: String,
    pub exchange_id: String,
    pub instrument_type: InstrumentType,
    pub currency: String,
    pub expiration_at: Option<DateTime<Utc>>,
    pub properties: HashMap<String, String>,
    pub tags: HashSet<String>,
}

pub struct InstrumentRegistry {
    pub instruments: HashMap<String, Arc<Instrument>>,
    pub relationships: Vec<(u64, u64, RelationshipType)>,
    pub id_to_ticker: HashMap<u64, String>,
}

impl InstrumentRegistry {
    pub fn new() -> Self {
        Self {
            instruments: HashMap::new(),
            relationships: Vec::new(),
            id_to_ticker: HashMap::new(),
        }
    }

    pub fn load_from_db(conn: &Connection) -> Result<Self> {
        let mut registry = Self::new();

        // 1. Load instruments
        let mut stmt = conn.prepare("SELECT id, ticker, exchange_id, type, currency, expiration_at FROM instruments")?;
        let instrument_rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<DateTime<Utc>>>(5)?,
            ))
        })?;

        for row in instrument_rows {
            let (id, ticker, exchange_id, itype, currency, expiration_at) = row?;
            let instrument = Instrument {
                id,
                ticker: ticker.clone(),
                exchange_id,
                instrument_type: InstrumentType::from_str(&itype),
                currency,
                expiration_at,
                properties: HashMap::new(),
                tags: HashSet::new(),
            };
            registry.id_to_ticker.insert(id, ticker.clone());
            registry.instruments.insert(ticker, Arc::new(instrument));
        }

        // 2. Load properties
        let mut stmt = conn.prepare("SELECT instrument_id, key, value FROM instrument_properties")?;
        let prop_rows = stmt.query_map([], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })?;

        for row in prop_rows {
            let (id, key, value) = row?;
            if let Some(ticker) = registry.id_to_ticker.get(&id) {
                if let Some(inst) = registry.instruments.get_mut(ticker) {
                    Arc::get_mut(inst).unwrap().properties.insert(key, value);
                }
            }
        }

        // 3. Load tags
        let mut stmt = conn.prepare("SELECT instrument_id, tag FROM instrument_tags")?;
        let tag_rows = stmt.query_map([], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
        })?;

        for row in tag_rows {
            let (id, tag) = row?;
            if let Some(ticker) = registry.id_to_ticker.get(&id) {
                if let Some(inst) = registry.instruments.get_mut(ticker) {
                    Arc::get_mut(inst).unwrap().tags.insert(tag);
                }
            }
        }

        // 4. Load relationships
        let mut stmt = conn.prepare("SELECT source_id, target_id, type FROM instrument_relationships")?;
        let rel_rows = stmt.query_map([], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?, row.get::<_, String>(2)?))
        })?;

        for row in rel_rows {
            let (src, target, rtype) = row?;
            registry.relationships.push((src, target, RelationshipType::from_str(&rtype)));
        }

        Ok(registry)
    }

    pub async fn sync_from_exchange(conn: &Connection, exchange: &Arc<dyn Exchange>) -> Result<()> {
        let remote_instruments = exchange.get_instruments().await
            .map_err(|e| anyhow::anyhow!("Failed to fetch instruments: {}", e))?;

        for ri in remote_instruments {
            // Upsert into instruments
            conn.execute("
                INSERT INTO instruments (ticker, exchange_id, type, currency, expiration_at)
                VALUES (?, ?, ?, ?, ?)
                ON CONFLICT (ticker) DO UPDATE SET
                    exchange_id = excluded.exchange_id,
                    type = excluded.type,
                    currency = excluded.currency,
                    expiration_at = excluded.expiration_at
            ", params![
                ri.ticker,
                ri.figi,
                ri.instrument_type,
                ri.currency,
                ri.expiration_date
            ])?;

            let id: u64 = conn.query_row(
                "SELECT id FROM instruments WHERE ticker = ?",
                params![ri.ticker],
                |row| row.get(0)
            )?;

            let props = [
                ("min_step", ri.min_step.to_string()),
                ("lot_size", ri.lot_size.to_string()),
                ("name", ri.name),
            ];

            for (key, value) in props {
                conn.execute("
                    INSERT INTO instrument_properties (instrument_id, key, value)
                    VALUES (?, ?, ?)
                    ON CONFLICT (instrument_id, key) DO UPDATE SET
                        value = excluded.value
                ", params![id, key, value])?;
            }
            
            if ri.instrument_type == "futures" {
                conn.execute("
                    INSERT INTO instrument_tags (instrument_id, tag)
                    VALUES (?, 'is_future')
                    ON CONFLICT DO NOTHING
                ", params![id])?;
            }
        }

        Ok(())
    }

    pub fn get_by_ticker(&self, ticker: &str) -> Option<Arc<Instrument>> {
        self.instruments.get(ticker).cloned()
    }

    pub fn get_related(&self, ticker: &str, rel_type: RelationshipType) -> Vec<Arc<Instrument>> {
        let id = match self.instruments.get(ticker) {
            Some(inst) => inst.id,
            None => return vec![],
        };

        self.relationships.iter()
            .filter(|(src, _, rtype)| *src == id && *rtype == rel_type)
            .filter_map(|(_, target, _)| self.id_to_ticker.get(target))
            .filter_map(|target_ticker| self.instruments.get(target_ticker))
            .cloned()
            .collect()
    }

    pub fn get_by_tag(&self, tag: &str) -> Vec<Arc<Instrument>> {
        self.instruments.values()
            .filter(|inst| inst.tags.contains(tag))
            .cloned()
            .collect()
    }

    /// Load ticker list by preset for download/watchlist. Presets: full, tier1, tier2, macro, futures.
    /// full = tier:1 + tier:2 + is_macro + is_future + watchlist + liquid
    pub fn tickers_by_preset(&self, preset: &str) -> Vec<String> {
        let tags: Vec<&str> = match preset.to_lowercase().as_str() {
            "tier1" => vec!["tier:1", "is_tier_1"],
            "tier2" => vec!["tier:2", "is_tier_2"],
            "macro" => vec!["is_macro"],
            "futures" => vec!["is_future"],
            "full" | _ => vec!["tier:1", "tier:2", "is_tier_1", "is_tier_2", "is_macro", "is_future", "watchlist", "liquid"],
        };
        let mut tickers: std::collections::HashSet<String> = std::collections::HashSet::new();
        for tag in tags {
            for inst in self.get_by_tag(tag) {
                tickers.insert(inst.ticker.clone());
            }
        }
        let mut out: Vec<String> = tickers.into_iter().collect();
        out.sort();
        out
    }
}

/// Write instruments to DuckDB (schema + tags: is_future, watchlist, liquid).
/// Shared by download auto-sync and radar_unified. Creates schema if missing.
pub fn write_instruments_to_db(path: &std::path::Path, instruments: Vec<InstrumentInfo>) -> Result<usize> {
    let conn = Connection::open(path)
        .map_err(|e| anyhow::anyhow!("Failed to open instruments DB: {}", e))?;
    conn.execute("CREATE SEQUENCE IF NOT EXISTS instrument_id_seq", [])?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS instruments (
            id UBIGINT PRIMARY KEY DEFAULT nextval('instrument_id_seq'),
            ticker VARCHAR UNIQUE,
            exchange_id VARCHAR,
            type VARCHAR,
            currency VARCHAR,
            expiration_at TIMESTAMPTZ
        )",
        [],
    )?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS instrument_properties (
            instrument_id UBIGINT,
            key VARCHAR,
            value TEXT,
            PRIMARY KEY (instrument_id, key)
        )",
        [],
    )?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS instrument_tags (
            instrument_id UBIGINT,
            tag VARCHAR,
            PRIMARY KEY (instrument_id, tag)
        )",
        [],
    )?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS instrument_relationships (
            source_id UBIGINT,
            target_id UBIGINT,
            type VARCHAR,
            PRIMARY KEY (source_id, target_id, type)
        )",
        [],
    )?;
    for ri in instruments {
        conn.execute(
            "INSERT INTO instruments (ticker, exchange_id, type, currency, expiration_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (ticker) DO UPDATE SET
                exchange_id = excluded.exchange_id,
                type = excluded.type,
                currency = excluded.currency,
                expiration_at = excluded.expiration_at",
            params![ri.ticker, ri.figi, ri.instrument_type, ri.currency, ri.expiration_date],
        )?;
        let id: u64 = conn.query_row(
            "SELECT id FROM instruments WHERE ticker = ?",
            params![ri.ticker],
            |row| row.get(0),
        )?;
        for (key, value) in [
            ("min_step", ri.min_step.to_string()),
            ("lot_size", ri.lot_size.to_string()),
            ("name", ri.name.clone()),
        ] {
            conn.execute(
                "INSERT INTO instrument_properties (instrument_id, key, value)
                 VALUES (?, ?, ?)
                 ON CONFLICT (instrument_id, key) DO UPDATE SET value = excluded.value",
                params![id, key, value],
            )?;
        }
        if ri.instrument_type == "futures" {
            conn.execute(
                "INSERT INTO instrument_tags (instrument_id, tag) VALUES (?, 'is_future')
                 ON CONFLICT (instrument_id, tag) DO NOTHING",
                params![id],
            )?;
        }
        let rub = ri.currency.eq_ignore_ascii_case("rub");
        if rub && ri.api_trade_available {
            conn.execute(
                "INSERT INTO instrument_tags (instrument_id, tag) VALUES (?, 'watchlist')
                 ON CONFLICT (instrument_id, tag) DO NOTHING",
                params![id],
            )?;
        }
        let is_share_or_future = ri.instrument_type == "share" || ri.instrument_type == "futures";
        if rub && (ri.liquidity_flag == Some(true) || (is_share_or_future && ri.api_trade_available)) {
            conn.execute(
                "INSERT INTO instrument_tags (instrument_id, tag) VALUES (?, 'liquid')
                 ON CONFLICT (instrument_id, tag) DO NOTHING",
                params![id],
            )?;
        }
    }
    
    // Relationship discovery (Basis)
    let mapping = [
        ("SBER", "SR"), ("SBERP", "SR"), ("GAZP", "GZ"), ("LKOH", "LK"), 
        ("VTBR", "VB"), ("ROSN", "RN"), ("MGNT", "MN"), ("GMKN", "GK"),
        ("ALRS", "AL"), ("CHMF", "CH"), ("NLMK", "NL"), ("MAGN", "MM"),
        ("TATP", "TT"), ("TATPP", "TT"), ("SNGS", "SN"), ("SNGSP", "SP"),
        ("PLZL", "PZ"), ("MTSS", "MS"), ("AFKS", "AF"), ("MOEX", "ME"),
        ("RTKM", "RT"), ("HYDR", "HY"), ("FEES", "FE"), ("IRAO", "IR"),
        ("NVTK", "NF"), ("YNDX", "YN"), ("OZON", "OZ"), ("VKCO", "VK"),
        ("TCSG", "TC"), ("CBOM", "CB"), ("PHOR", "PH"), ("PIKK", "PI"),
        ("AFLT", "AF"), ("MTLR", "MT"), ("MTLRP", "MT"),
    ];

    for (share_ticker, fut_prefix) in mapping {
        conn.execute(
            "INSERT INTO instrument_relationships (source_id, target_id, type)
             SELECT s.id, f.id, 'basis'
             FROM instruments s, instruments f
             WHERE s.ticker = ? AND f.type = 'futures' AND f.ticker LIKE ?
             ON CONFLICT DO NOTHING",
            params![share_ticker, format!("{}%", fut_prefix)],
        )?;
    }

    let count: i64 = conn.query_row("SELECT COUNT(*) FROM instruments", [], |row| row.get(0))?;
    Ok(count as usize)
}

/// Create instruments.duckdb from exchange if path doesn't exist or table is missing. Returns ticker count.
fn instruments_table_exists(conn: &Connection) -> bool {
    conn.query_row("SELECT 1 FROM instruments LIMIT 1", [], |row| row.get::<_, i32>(0)).is_ok()
}

/// Create instruments.duckdb from exchange if path doesn't exist or instruments table missing. Returns ticker count.
pub async fn ensure_instruments_db(path: &std::path::Path, exchange: &Arc<dyn Exchange>) -> Result<usize> {
    if path.exists() {
        if let Ok(conn) = Connection::open(path) {
            if instruments_table_exists(&conn) {
                return Ok(0); // DB valid, caller uses load_tickers_by_preset
            }
        }
    }
    tracing::info!("Syncing instruments from Tinkoff...");
    let instruments = exchange.get_instruments().await
        .map_err(|e| anyhow::anyhow!("Failed to fetch instruments: {}", e))?;
    let count = write_instruments_to_db(path, instruments)?;
    tracing::info!("Synced {} instruments", count);
    Ok(count)
}

/// Load tickers from instruments.duckdb by preset. Fails if DB missing or empty.
pub fn load_tickers_by_preset(path: &std::path::Path, preset: &str) -> Result<Vec<String>> {
    let conn = Connection::open(path)
        .map_err(|e| anyhow::anyhow!("Instruments DB not found or unreadable: {}. Run 'Sync Exchange' first.", e))?;
    let registry = InstrumentRegistry::load_from_db(&conn)?;
    let tickers = registry.tickers_by_preset(preset);
    if tickers.is_empty() {
        anyhow::bail!(
            "No tickers found for preset '{}'. Add tags (tier:1, tier:2, is_macro, is_future, watchlist, liquid) in Admin, or use -t SBER,GAZP,...",
            preset
        );
    }
    Ok(tickers)
}
