use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaRegistry {
    pub tables: HashMap<String, TableSchema>,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableSchema {
    pub name: String,
    pub columns: Vec<ColumnDef>,
    pub row_count: i64,
    pub sample_values: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
}

impl SchemaRegistry {
    pub fn new() -> Self {
        Self {
            tables: HashMap::new(),
            version: "1.0".to_string(),
        }
    }

    pub fn add_table(&mut self, table: TableSchema) {
        self.tables.insert(table.name.clone(), table);
    }

    pub fn get_table(&self, name: &str) -> Option<&TableSchema> {
        self.tables.get(name)
    }

    pub fn has_column(&self, table: &str, column: &str) -> bool {
        self.tables
            .get(table)
            .map(|t| t.columns.iter().any(|c| c.name == column))
            .unwrap_or(false)
    }

    /// Deterministic version hash for cache key. Changes when table set or column names/types change.
    pub fn schema_version(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut table_names: Vec<&String> = self.tables.keys().collect();
        table_names.sort();
        for table_name in table_names {
            let table = self.tables.get(table_name).unwrap();
            parts.push(table_name.clone());
            let mut col_pairs: Vec<(String, String)> = table
                .columns
                .iter()
                .map(|c| (c.name.clone(), c.data_type.clone()))
                .collect();
            col_pairs.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, dt) in col_pairs {
                parts.push(name);
                parts.push(dt);
            }
        }
        let s = parts.join("\0");
        let mut hasher = DefaultHasher::new();
        s.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    pub fn to_markdown(&self) -> String {
        let mut md = String::from("# Database Schema\n\n");
        
        for (name, table) in &self.tables {
            md.push_str(&format!("## Table: {}\n\n", name));
            md.push_str(&format!("**Rows:** {}\n\n", table.row_count));
            md.push_str("| Column | Type | Nullable |\n");
            md.push_str("|--------|------|----------|\n");
            
            for col in &table.columns {
                md.push_str(&format!(
                    "| {} | {} | {} |\n",
                    col.name,
                    col.data_type,
                    if col.nullable { "YES" } else { "NO" }
                ));
            }
            
            if !table.sample_values.is_empty() {
                md.push_str("\n**Sample Values:**\n\n");
                for (col, samples) in &table.sample_values {
                    let samples_str = samples.join(", ");
                    md.push_str(&format!("- `{}`: {}\n", col, samples_str));
                }
            }
            
            md.push_str("\n");
        }
        
        md
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_schema_version_deterministic() {
        let mut r = SchemaRegistry::new();
        r.add_table(TableSchema {
            name: "t1".into(),
            columns: vec![
                ColumnDef { name: "a".into(), data_type: "INT".into(), nullable: true },
                ColumnDef { name: "b".into(), data_type: "TEXT".into(), nullable: false },
            ],
            row_count: 10,
            sample_values: HashMap::new(),
        });
        let v1 = r.schema_version();
        let v2 = r.schema_version();
        assert_eq!(v1, v2, "same registry must yield same version");
    }

    #[test]
    fn test_schema_version_different_for_different_schema() {
        let mut r1 = SchemaRegistry::new();
        r1.add_table(TableSchema {
            name: "t1".into(),
            columns: vec![ColumnDef { name: "a".into(), data_type: "INT".into(), nullable: true }],
            row_count: 0,
            sample_values: HashMap::new(),
        });
        let mut r2 = SchemaRegistry::new();
        r2.add_table(TableSchema {
            name: "t1".into(),
            columns: vec![ColumnDef { name: "a".into(), data_type: "INT".into(), nullable: true }, ColumnDef { name: "b".into(), data_type: "TEXT".into(), nullable: true }],
            row_count: 0,
            sample_values: HashMap::new(),
        });
        assert_ne!(r1.schema_version(), r2.schema_version(), "different columns must yield different version");
    }
}
