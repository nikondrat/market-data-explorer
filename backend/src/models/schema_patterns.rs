//! Configurable column patterns for compact schema rendering (e.g. bid_price_n n=1..20).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaPatternsConfig {
    pub version: String,
    pub tables: HashMap<String, TablePatterns>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TablePatterns {
    pub column_patterns: Vec<ColumnPattern>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnPattern {
    pub prefix: String,
    pub n_min: u32,
    pub n_max: u32,
    #[serde(rename = "type")]
    pub data_type: String,
}

impl Default for SchemaPatternsConfig {
    fn default() -> Self {
        Self {
            version: "1".to_string(),
            tables: HashMap::new(),
        }
    }
}

impl SchemaPatternsConfig {
    /// Load from backend/templates/schema_patterns.json. On missing file or parse error returns empty config.
    pub fn load() -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("templates/schema_patterns.json");
        let contents = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                tracing::debug!("schema_patterns: could not read {}: {}", path.display(), e);
                return Self::default();
            }
        };
        match serde_json::from_str(&contents) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("schema_patterns: invalid JSON in {}: {}", path.display(), e);
                Self::default()
            }
        }
    }

    pub fn get_table_patterns(&self, table_name: &str) -> Option<&TablePatterns> {
        self.tables.get(table_name)
    }

    /// Returns true if column name matches a pattern (e.g. bid_price_3 matches prefix bid_price with n in range).
    pub fn column_matches_pattern(&self, table_name: &str, column_name: &str) -> bool {
        let Some(tp) = self.get_table_patterns(table_name) else {
            return false;
        };
        for pat in &tp.column_patterns {
            if let Some(suffix) = column_name.strip_prefix(&format!("{}_", pat.prefix)) {
                if let Ok(n) = suffix.parse::<u32>() {
                    if n >= pat.n_min && n <= pat.n_max {
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_returns_l2_patterns() {
        let config = SchemaPatternsConfig::load();
        let tp = config.tables.get("market_data_l2").expect("market_data_l2 in config");
        assert_eq!(tp.column_patterns.len(), 4);
        let prefixes: Vec<&str> = tp.column_patterns.iter().map(|p| p.prefix.as_str()).collect();
        assert!(prefixes.contains(&"bid_price"));
        assert!(prefixes.contains(&"bid_qty"));
        assert!(prefixes.contains(&"ask_price"));
        assert!(prefixes.contains(&"ask_qty"));
    }

    #[test]
    fn test_column_matches_pattern() {
        let config = SchemaPatternsConfig::load();
        assert!(config.column_matches_pattern("market_data_l2", "bid_price_1"));
        assert!(config.column_matches_pattern("market_data_l2", "bid_price_20"));
        assert!(config.column_matches_pattern("market_data_l2", "ask_qty_10"));
        assert!(!config.column_matches_pattern("market_data_l2", "bid_price_21"));
        assert!(!config.column_matches_pattern("market_data_l2", "time"));
        assert!(!config.column_matches_pattern("other_table", "bid_price_1"));
    }
}
