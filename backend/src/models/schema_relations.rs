//! Inferred table relationships from schema: common columns and row count equality (1:1).

use super::SchemaRegistry;
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct InferredRelationship {
    pub table_a: String,
    pub table_b: String,
    pub join_columns: Vec<String>,
    pub one_to_one: bool,
}

/// Infer relationships between tables: same (name, type) columns = join key; same row_count = 1:1.
pub fn infer_relationships(schema: &SchemaRegistry) -> Vec<InferredRelationship> {
    let mut result = Vec::new();
    let mut table_names: Vec<&String> = schema.tables.keys().collect();
    table_names.sort();
    for i in 0..table_names.len() {
        for j in (i + 1)..table_names.len() {
            let a = table_names[i];
            let b = table_names[j];
            let ta = match schema.tables.get(a) {
                Some(t) => t,
                None => continue,
            };
            let tb = match schema.tables.get(b) {
                Some(t) => t,
                None => continue,
            };
            let set_a: BTreeSet<(String, String)> = ta
                .columns
                .iter()
                .map(|c| (c.name.clone(), c.data_type.clone()))
                .collect();
            let set_b: BTreeSet<(String, String)> = tb
                .columns
                .iter()
                .map(|c| (c.name.clone(), c.data_type.clone()))
                .collect();
            let mut join_cols: Vec<String> = set_a
                .intersection(&set_b)
                .map(|(n, _)| n.clone())
                .collect();
            join_cols.sort();
            if join_cols.is_empty() {
                continue;
            }
            let one_to_one = ta.row_count == tb.row_count;
            result.push(InferredRelationship {
                table_a: a.to_string(),
                table_b: b.to_string(),
                join_columns: join_cols,
                one_to_one,
            });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::infer_relationships;
    use crate::models::{ColumnDef, SchemaRegistry, TableSchema};
    use std::collections::HashMap;

    #[test]
    fn test_infer_relationships_common_columns_and_one_to_one() {
        let mut reg = SchemaRegistry::new();
        reg.add_table(TableSchema {
            name: "a".into(),
            columns: vec![
                ColumnDef {
                    name: "time".into(),
                    data_type: "TIMESTAMP".into(),
                    nullable: true,
                },
                ColumnDef {
                    name: "ticker".into(),
                    data_type: "VARCHAR".into(),
                    nullable: true,
                },
            ],
            row_count: 100,
            sample_values: HashMap::new(),
        });
        reg.add_table(TableSchema {
            name: "b".into(),
            columns: vec![
                ColumnDef {
                    name: "time".into(),
                    data_type: "TIMESTAMP".into(),
                    nullable: true,
                },
                ColumnDef {
                    name: "ticker".into(),
                    data_type: "VARCHAR".into(),
                    nullable: true,
                },
                ColumnDef {
                    name: "x".into(),
                    data_type: "DOUBLE".into(),
                    nullable: true,
                },
            ],
            row_count: 100,
            sample_values: HashMap::new(),
        });
        let rels = infer_relationships(&reg);
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].table_a, "a");
        assert_eq!(rels[0].table_b, "b");
        assert!(rels[0].join_columns.iter().any(|c| c == "time"));
        assert!(rels[0].join_columns.iter().any(|c| c == "ticker"));
        assert_eq!(rels[0].one_to_one, true);
    }

    #[test]
    fn test_infer_relationships_no_common_columns() {
        let mut reg = SchemaRegistry::new();
        reg.add_table(TableSchema {
            name: "a".into(),
            columns: vec![ColumnDef {
                name: "id".into(),
                data_type: "BIGINT".into(),
                nullable: false,
            }],
            row_count: 10,
            sample_values: HashMap::new(),
        });
        reg.add_table(TableSchema {
            name: "b".into(),
            columns: vec![ColumnDef {
                name: "other".into(),
                data_type: "VARCHAR".into(),
                nullable: true,
            }],
            row_count: 20,
            sample_values: HashMap::new(),
        });
        let rels = infer_relationships(&reg);
        assert!(rels.is_empty());
    }
}
