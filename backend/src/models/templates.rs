use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::models::schema_relations;
use crate::models::{SchemaPatternsConfig, SchemaRegistry};

/// Schema detail level for LLM prompt: minimal (tables + row count), normal (compact columns + patterns), full (all columns), ideas_short (metrics+L2 names only, for Ideas step).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SchemaDetailLevel {
    Minimal,
    Normal,
    Full,
    /// Short context for Ideas: table names and purpose only, no market_data, no column list.
    IdeasShort,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryTemplate {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub sql: String,
    pub parameters: Vec<TemplateParameter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateParameter {
    pub name: String,
    #[serde(rename = "type")]
    pub param_type: String,
    #[serde(default)]
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateLibrary {
    pub version: String,
    pub templates: Vec<QueryTemplate>,
}

impl TemplateLibrary {
    pub fn load() -> Result<Self, Box<dyn std::error::Error>> {
        let template_json = include_str!("../../templates/query_templates.json");
        let library: TemplateLibrary = serde_json::from_str(template_json)?;
        Ok(library)
    }

    pub fn get_template(&self, id: &str) -> Option<&QueryTemplate> {
        self.templates.iter().find(|t| t.id == id)
    }

    pub fn list_by_category(&self) -> HashMap<String, Vec<&QueryTemplate>> {
        let mut by_category: HashMap<String, Vec<&QueryTemplate>> = HashMap::new();
        for template in &self.templates {
            by_category
                .entry(template.category.clone())
                .or_insert_with(Vec::new)
                .push(template);
        }
        by_category
    }

    /// Schema text for LLM with optional pattern collapse and detail level. Uses patterns config for Normal level.
    pub fn schema_to_text_for_llm(
        schema: &SchemaRegistry,
        detail: SchemaDetailLevel,
        patterns: &SchemaPatternsConfig,
    ) -> String {
        match detail {
            SchemaDetailLevel::Full => Self::schema_to_simple_text(schema),
            SchemaDetailLevel::Minimal => Self::render_minimal(schema),
            SchemaDetailLevel::Normal => Self::render_normal(schema, patterns),
            SchemaDetailLevel::IdeasShort => Self::render_ideas_short(schema),
        }
    }

    fn render_minimal(schema: &SchemaRegistry) -> String {
        let mut output = String::from("DATABASE SCHEMA:\n\n");
        let mut table_names: Vec<&String> = schema.tables.keys().collect();
        table_names.sort();
        for table_name in table_names {
            let table = schema.tables.get(table_name).unwrap();
            output.push_str(&format!("TABLE: {}\n  Row count: {}\n\n", table_name, table.row_count));
        }
        output
    }

    /// Short context for Ideas step only: metrics + L2 by name and purpose, no market_data, no column list.
    fn render_ideas_short(_schema: &SchemaRegistry) -> String {
        "Tables: market_data_metrics (order-book metrics per snapshot), market_data_l2 (L2 depth). Use only these for hypotheses; join keys: (ticker, time) or (ticker, time, sequence).".to_string()
    }

    fn render_normal(schema: &SchemaRegistry, patterns: &SchemaPatternsConfig) -> String {
        let mut output = String::from("DATABASE SCHEMA:\n\n");
        let mut table_names: Vec<&String> = schema.tables.keys().collect();
        table_names.sort();
        const KEY_COLUMNS: [&str; 3] = ["ticker", "tier", "msg_type"];
        for table_name in table_names {
            let table = schema.tables.get(table_name).unwrap();
            output.push_str(&format!("TABLE: {}\n", table_name));
            output.push_str(&format!("  Row count: {}\n", table.row_count));
            output.push_str("  Columns:\n");
            let table_patterns = patterns.get_table_patterns(table_name);
            let mut emitted_pattern_prefixes: std::collections::HashSet<&str> = std::collections::HashSet::new();
            for col in &table.columns {
                if patterns.column_matches_pattern(table_name, &col.name) {
                    let prefix = table_patterns.and_then(|tp| {
                        tp.column_patterns
                            .iter()
                            .find(|p| col.name.starts_with(&format!("{}_", p.prefix)))
                            .map(|p| p.prefix.as_str())
                    });
                    if let Some(prefix) = prefix {
                        if !emitted_pattern_prefixes.contains(prefix) {
                            emitted_pattern_prefixes.insert(prefix);
                            let pat = table_patterns.unwrap().column_patterns.iter().find(|p| p.prefix == prefix).unwrap();
                            output.push_str(&format!(
                                "    - {}_n (n={}..{}, {}) NULL\n",
                                pat.prefix, pat.n_min, pat.n_max, pat.data_type
                            ));
                        }
                    }
                } else {
                    let nullable = if col.nullable { "NULL" } else { "NOT NULL" };
                    output.push_str(&format!("    - {} ({}) {}\n", col.name, col.data_type, nullable));
                }
            }
            let has_key_samples = KEY_COLUMNS.iter().any(|k| table.sample_values.contains_key(*k));
            if has_key_samples {
                output.push_str("  Sample values:\n");
                for key in KEY_COLUMNS {
                    if let Some(samples) = table.sample_values.get(key) {
                        output.push_str(&format!("    - {}: {}\n", key, samples.join(", ")));
                    }
                }
            }
            output.push_str("\n");
        }
        let rels = schema_relations::infer_relationships(schema);
        if !rels.is_empty() {
            output.push_str("RELATIONSHIPS (inferred):\n");
            for r in &rels {
                let keys = r.join_columns.join(", ");
                let suffix = if r.one_to_one { " [1:1]" } else { "" };
                output.push_str(&format!("  {} <-> {} ON ({}){}\n", r.table_a, r.table_b, keys, suffix));
            }
            output.push_str("\n");
        }
        output
    }
    pub fn schema_to_simple_text(schema: &crate::models::SchemaRegistry) -> String {
        let mut output = String::from("DATABASE SCHEMA:\n\n");
        
        for (table_name, table) in &schema.tables {
            output.push_str(&format!("TABLE: {}\n", table_name));
            output.push_str(&format!("  Row count: {}\n", table.row_count));
            output.push_str("  Columns:\n");
            
            for col in &table.columns {
                let nullable = if col.nullable { "NULL" } else { "NOT NULL" };
                output.push_str(&format!("    - {} ({}) {}\n", col.name, col.data_type, nullable));
            }
            
            if !table.sample_values.is_empty() {
                output.push_str("  Sample values:\n");
                for (col_name, samples) in &table.sample_values {
                    output.push_str(&format!("    - {}: {}\n", col_name, samples.join(", ")));
                }
            }
            
            output.push_str("\n");
        }
        
        let rels = schema_relations::infer_relationships(schema);
        if !rels.is_empty() {
            output.push_str("RELATIONSHIPS (inferred):\n");
            for r in &rels {
                let keys = r.join_columns.join(", ");
                let suffix = if r.one_to_one { " [1:1]" } else { "" };
                output.push_str(&format!("  {} <-> {} ON ({}){}\n", r.table_a, r.table_b, keys, suffix));
            }
            output.push_str("\n");
        }
        
        output
    }
    
    /// Enhanced schema for LLM with sample data, statistics, and performance hints
    pub fn schema_to_enhanced_text(
        schema: &crate::models::SchemaRegistry,
        conn: &duckdb::Connection,
    ) -> std::result::Result<String, Box<dyn std::error::Error>> {
        let mut output = String::from("DATABASE SCHEMA (Enhanced with Performance Insights):\n\n");
        
        for (table_name, table) in &schema.tables {
            output.push_str(&format!("═══ TABLE: {} ═══\n", table_name));
            output.push_str(&format!("📊 Total rows: {}\n\n", table.row_count));
            
            // Columns with types
            output.push_str("Columns:\n");
            for col in &table.columns {
                let nullable = if col.nullable { "NULL" } else { "NOT NULL" };
                output.push_str(&format!("  • {} ({}) {}\n", col.name, col.data_type, nullable));
            }
            output.push_str("\n");
            
            // Sample rows (LIMIT 3)
            output.push_str("📋 Sample rows (first 3):\n");
            let sample_query = format!("SELECT * FROM \"{}\" LIMIT 3", table_name);
            match conn.prepare(&sample_query) {
                Ok(mut stmt) => {
                    let column_count = stmt.column_count();
                    let column_names: Vec<String> = (0..column_count)
                        .map(|i| {
                            stmt.column_name(i)
                                .map(|s| s.to_string())
                                .unwrap_or_else(|_| "?".to_string())
                        })
                        .collect();
                    
                    match stmt.query([]) {
                        Ok(mut rows) => {
                            let mut row_num = 1;
                            while let Ok(Some(row)) = rows.next() {
                                output.push_str(&format!("  Row {}:\n", row_num));
                                for (idx, col_name) in column_names.iter().enumerate() {
                                    let value = match row.get_ref(idx) {
                                        Ok(val) => format!("{:?}", val),
                                        Err(_) => "NULL".to_string(),
                                    };
                                    output.push_str(&format!("    {}: {}\n", col_name, value));
                                }
                                row_num += 1;
                            }
                        }
                        Err(e) => output.push_str(&format!("  ⚠️  Error fetching rows: {}\n", e)),
                    }
                }
                Err(e) => output.push_str(&format!("  ⚠️  Error preparing query: {}\n", e)),
            }
            output.push_str("\n");
            
            // Statistics
            output.push_str("📈 Statistics:\n");
            
            // Detect key columns by name patterns
            let has_ticker = table.columns.iter().any(|c| c.name.to_lowercase().contains("ticker"));
            let has_time = table.columns.iter().any(|c| c.name.to_lowercase().contains("time") || c.name.to_lowercase().contains("date"));
            let numeric_cols: Vec<_> = table.columns.iter()
                .filter(|c| {
                    let dt = c.data_type.to_uppercase();
                    dt.contains("INT") || dt.contains("FLOAT") || dt.contains("DOUBLE") || 
                    dt.contains("DECIMAL") || dt.contains("NUMERIC")
                })
                .collect();
            
            // COUNT DISTINCT for ticker
            if has_ticker {
                let ticker_col = table.columns.iter()
                    .find(|c| c.name.to_lowercase().contains("ticker"))
                    .map(|c| &c.name);
                if let Some(ticker_col) = ticker_col {
                    let stat_query = format!(
                        "SELECT COUNT(DISTINCT \"{}\") FROM \"{}\"",
                        ticker_col, table_name
                    );
                    match conn.query_row(&stat_query, [], |row| row.get::<_, i64>(0)) {
                        Ok(count) => output.push_str(&format!("  • Unique tickers: {}\n", count)),
                        Err(_) => {}
                    }
                }
            }
            
            // MIN/MAX for time columns
            if has_time {
                let time_col = table.columns.iter()
                    .find(|c| c.name.to_lowercase().contains("time") || c.name.to_lowercase().contains("date"))
                    .map(|c| &c.name);
                if let Some(time_col) = time_col {
                    let stat_query = format!(
                        "SELECT MIN(\"{}\"), MAX(\"{}\") FROM \"{}\"",
                        time_col, time_col, table_name
                    );
                    match conn.prepare(&stat_query) {
                        Ok(mut stmt) => {
                            if let Ok(mut rows) = stmt.query([]) {
                                if let Ok(Some(row)) = rows.next() {
                                    let min_val = format!("{:?}", row.get_ref(0).unwrap_or(duckdb::types::ValueRef::Null));
                                    let max_val = format!("{:?}", row.get_ref(1).unwrap_or(duckdb::types::ValueRef::Null));
                                    output.push_str(&format!("  • Time range: {} to {}\n", min_val, max_val));
                                }
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
            
            // AVG for first few numeric columns (limit to 3 to avoid clutter)
            for col in numeric_cols.iter().take(3) {
                let stat_query = format!(
                    "SELECT AVG(\"{}\") FROM \"{}\"",
                    col.name, table_name
                );
                match conn.query_row(&stat_query, [], |row| row.get::<_, Option<f64>>(0)) {
                    Ok(Some(avg)) => output.push_str(&format!("  • Average {}: {:.2}\n", col.name, avg)),
                    Ok(None) => {},
                    Err(_) => {}
                }
            }
            
            output.push_str("\n");
            
            // Performance hints
            output.push_str("⚡ Performance hints:\n");
            
            // Indexed columns detection (common patterns)
            if has_ticker && has_time {
                output.push_str("  • ✅ FAST: Queries filtering by ticker AND time (likely indexed)\n");
                output.push_str("  • ✅ FAST: WHERE ticker = 'X' AND time > 'Y'\n");
            }
            if has_time {
                output.push_str("  • ⚡ MEDIUM: Time-based aggregations (use WHERE to limit range)\n");
            }
            if table.row_count > 1_000_000 {
                output.push_str("  • ⚠️  LARGE TABLE: Always use WHERE clauses, avoid SELECT *\n");
            }
            if has_ticker {
                output.push_str("  • ✅ GROUP BY ticker is efficient\n");
            }
            output.push_str("  • 💡 TIP: Combine multiple filters (ticker + time) for best performance\n");
            
            output.push_str("\n");
        }
        
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ColumnDef, SchemaRegistry, TableSchema};
    use std::collections::HashMap;

    fn make_l2_table_80_columns() -> TableSchema {
        let mut columns = vec![
            ColumnDef { name: "time".into(), data_type: "TIMESTAMP".into(), nullable: true },
            ColumnDef { name: "ticker".into(), data_type: "VARCHAR".into(), nullable: true },
            ColumnDef { name: "sequence".into(), data_type: "BIGINT".into(), nullable: true },
        ];
        for n in 1..=20 {
            columns.push(ColumnDef { name: format!("bid_price_{}", n), data_type: "DOUBLE".into(), nullable: true });
            columns.push(ColumnDef { name: format!("bid_qty_{}", n), data_type: "DOUBLE".into(), nullable: true });
        }
        for n in 1..=20 {
            columns.push(ColumnDef { name: format!("ask_price_{}", n), data_type: "DOUBLE".into(), nullable: true });
            columns.push(ColumnDef { name: format!("ask_qty_{}", n), data_type: "DOUBLE".into(), nullable: true });
        }
        let mut sample_values = HashMap::new();
        sample_values.insert("ticker".to_string(), vec!["SBER".to_string(), "GAZP".to_string()]);
        TableSchema {
            name: "market_data_l2".to_string(),
            columns,
            row_count: 100_000,
            sample_values,
        }
    }

    #[test]
    fn test_schema_to_text_for_llm_normal_collapses_patterns() {
        let mut registry = SchemaRegistry::new();
        registry.add_table(make_l2_table_80_columns());
        let patterns = SchemaPatternsConfig::load();
        let out = TemplateLibrary::schema_to_text_for_llm(&registry, SchemaDetailLevel::Normal, &patterns);
        assert!(out.contains("bid_price_n (n=1..20"), "should collapse bid_price_1..20");
        assert!(out.contains("bid_qty_n (n=1..20"));
        assert!(out.contains("ask_price_n (n=1..20"));
        assert!(out.contains("ask_qty_n (n=1..20"));
        assert!(!out.contains("bid_price_1\n"), "should not list bid_price_1 as separate column");
        assert!(out.contains("Row count: 100000"));
        assert!(out.contains("time (TIMESTAMP)"));
        assert!(out.contains("ticker (VARCHAR)"));
    }

    #[test]
    fn test_schema_to_text_for_llm_minimal_only_tables_and_row_count() {
        let mut registry = SchemaRegistry::new();
        registry.add_table(make_l2_table_80_columns());
        let patterns = SchemaPatternsConfig::default();
        let out = TemplateLibrary::schema_to_text_for_llm(&registry, SchemaDetailLevel::Minimal, &patterns);
        assert!(out.contains("TABLE: market_data_l2"));
        assert!(out.contains("Row count: 100000"));
        assert!(!out.contains("Columns:"), "minimal should not list columns");
    }

    #[test]
    fn test_schema_to_text_for_llm_ideas_short_metrics_l2_only_no_columns() {
        let mut registry = SchemaRegistry::new();
        registry.add_table(make_l2_table_80_columns());
        let patterns = SchemaPatternsConfig::default();
        let out = TemplateLibrary::schema_to_text_for_llm(&registry, SchemaDetailLevel::IdeasShort, &patterns);
        assert!(out.contains("market_data_metrics"));
        assert!(out.contains("market_data_l2"));
        assert!(out.contains("join keys"));
        assert!(!out.contains("DATABASE SCHEMA"));
        assert!(!out.contains("Columns:"));
    }

    #[test]
    fn test_schema_to_text_for_llm_normal_includes_relationships_when_common_columns() {
        let mut registry = SchemaRegistry::new();
        registry.add_table(make_l2_table_80_columns());
        let mut metrics_cols = vec![
            ColumnDef { name: "time".into(), data_type: "TIMESTAMP".into(), nullable: true },
            ColumnDef { name: "ticker".into(), data_type: "VARCHAR".into(), nullable: true },
            ColumnDef { name: "sequence".into(), data_type: "BIGINT".into(), nullable: true },
        ];
        metrics_cols.push(ColumnDef { name: "spread_bps".into(), data_type: "DOUBLE".into(), nullable: true });
        registry.add_table(TableSchema {
            name: "market_data_metrics".into(),
            columns: metrics_cols,
            row_count: 100_000,
            sample_values: HashMap::new(),
        });
        let patterns = SchemaPatternsConfig::default();
        let out = TemplateLibrary::schema_to_text_for_llm(&registry, SchemaDetailLevel::Normal, &patterns);
        assert!(out.contains("RELATIONSHIPS (inferred)"));
        assert!(out.contains("market_data_l2"));
        assert!(out.contains("market_data_metrics"));
        assert!(out.contains("1:1"));
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TemplateListResponse {
    pub version: String,
    pub categories: Vec<String>,
    pub templates: Vec<QueryTemplate>,
}
