use duckdb::Connection;
use crate::error::Result;
use crate::models::{SchemaRegistry, TableSchema, ColumnDef};
use std::collections::HashMap;
use tracing::info;

pub fn discover_schema(conn: &Connection) -> Result<SchemaRegistry> {
    let mut registry = SchemaRegistry::new();
    
    // Get all tables
    let mut stmt = conn.prepare(
        "SELECT table_name FROM information_schema.tables WHERE table_schema = 'main'"
    )?;
    
    let table_names: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    info!("📋 Discovered {} tables", table_names.len());

    for table_name in table_names {
        let table_schema = discover_table_schema(conn, &table_name)?;
        registry.add_table(table_schema);
    }

    Ok(registry)
}

fn discover_table_schema(conn: &Connection, table_name: &str) -> Result<TableSchema> {
    // Get columns
    let mut stmt = conn.prepare(
        "SELECT column_name, data_type, CASE WHEN is_nullable = 'YES' THEN true ELSE false END \
         FROM information_schema.columns \
         WHERE table_name = ? \
         ORDER BY ordinal_position"
    )?;
    
    let columns: Vec<ColumnDef> = stmt
        .query_map([table_name], |row| {
            Ok(ColumnDef {
                name: row.get(0)?,
                data_type: row.get(1)?,
                nullable: row.get(2)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    // Get row count
    // Note: table_name is validated from information_schema above, safe from injection
    let row_count: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM \"{}\"", table_name),
            [],
            |row| row.get(0)
        )
        .unwrap_or(0);

    // Get sample values for key columns
    let sample_values = get_sample_values(conn, table_name, &columns)?;

    Ok(TableSchema {
        name: table_name.to_string(),
        columns,
        row_count,
        sample_values,
    })
}

fn get_sample_values(
    conn: &Connection,
    table_name: &str,
    columns: &[ColumnDef],
) -> Result<HashMap<String, Vec<String>>> {
    let mut samples = HashMap::new();
    
    // Sample key columns: ticker, tier, msg_type
    let key_columns = ["ticker", "tier", "msg_type"];
    
    for col in columns {
        if !key_columns.contains(&col.name.as_str()) {
            continue;
        }
        
        // Note: table_name/col.name validated from information_schema, safe from injection
        let limit = if col.name == "ticker" { 80 } else { 10 };
        let query = format!(
            "SELECT DISTINCT \"{}\" FROM \"{}\" WHERE \"{}\" IS NOT NULL LIMIT {}",
            col.name, table_name, col.name, limit
        );
        
        let mut stmt = match conn.prepare(&query) {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!("Failed to prepare sample query for {}.{}: {}", table_name, col.name, e);
                continue;
            }
        };
        
        let mut values: Vec<String> = stmt
            .query_map([], |row| row.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        
        if col.name == "ticker" && values.len() > 10 {
            values = prefer_stocks_over_futures(values, 10);
        } else if values.len() > 10 {
            values.truncate(10);
        }
        
        if !values.is_empty() {
            samples.insert(col.name.clone(), values);
        }
    }
    
    Ok(samples)
}

/// Фьючерсы часто имеют суффикс типа M6, H6, U6, Z6 (месяц + год). В сэмпле сначала идут акции.
fn prefer_stocks_over_futures(tickers: Vec<String>, limit: usize) -> Vec<String> {
    let is_likely_future = |s: &str| {
        let s = s.trim();
        if s.len() < 2 {
            return false;
        }
        let mut it = s.chars().rev();
        let c1 = it.next().unwrap();
        let c2 = it.next().unwrap();
        c1.is_ascii_digit() && c2.is_ascii_alphabetic()
    };
    let mut stocks: Vec<String> = tickers.iter().filter(|t| !is_likely_future(t)).cloned().collect();
    let futures: Vec<String> = tickers.into_iter().filter(|t| is_likely_future(&t)).collect();
    stocks.extend(futures);
    stocks.truncate(limit);
    stocks
}

#[cfg(test)]
mod tests {
    use super::prefer_stocks_over_futures;

    #[test]
    fn test_prefer_stocks_over_futures_puts_stocks_first() {
        let tickers = vec![
            "SRZ6".to_string(),
            "SBER".to_string(),
            "GAZP".to_string(),
            "MNH6".to_string(),
            "LKOH".to_string(),
            "NVTK".to_string(),
        ];
        let out = prefer_stocks_over_futures(tickers, 10);
        assert_eq!(out, vec!["SBER", "GAZP", "LKOH", "NVTK", "SRZ6", "MNH6"]);
    }

    #[test]
    fn test_prefer_stocks_over_futures_respects_limit() {
        let tickers = vec!["SBER".into(), "GAZP".into(), "SRZ6".into()];
        let out = prefer_stocks_over_futures(tickers, 2);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], "SBER");
        assert_eq!(out[1], "GAZP");
    }
}
