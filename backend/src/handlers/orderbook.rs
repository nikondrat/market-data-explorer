//! Orderbook query: reads all 20 bid + 20 ask levels from market_data_metrics.
//! Returns orderbook_bids/orderbook_asks arrays (no JOIN needed — levels embedded in metrics).

use std::sync::OnceLock;
use std::time::Instant;
use duckdb::Connection;
use duckdb::types::FromSql;
use serde_json::{Map, Value};
use chrono::{NaiveDate, NaiveDateTime, DateTime, Utc};

use crate::error::Result;

/// L2 column names (bid_price_1..20, bid_qty_1..20, ask_price_1..20, ask_qty_1..20), computed once.
fn l2_col_names() -> &'static [String] {
    static L2: OnceLock<Vec<String>> = OnceLock::new();
    L2.get_or_init(|| {
        (1..=20)
            .flat_map(|i| {
                [
                    format!("bid_price_{}", i),
                    format!("bid_qty_{}", i),
                    format!("ask_price_{}", i),
                    format!("ask_qty_{}", i),
                ]
            })
            .collect()
    })
    .as_slice()
}

/// Query market_data_metrics for orderbook data.
/// Returns rows with orderbook_bids and orderbook_asks arrays (20 levels each).
/// All 20 L2 levels are embedded directly in calculated_metrics — no JOIN needed.
/// If time_range is Some((start, end)), only rows with time in [start, end] are returned.
pub fn query_with_orderbook(
    conn: &Connection,
    ticker: &str,
    limit: Option<usize>,
    time_range: Option<(DateTime<Utc>, DateTime<Utc>)>,
) -> Result<Vec<Value>> {
    let start = Instant::now();
    let limit_clause = limit
        .map(|l| format!(" LIMIT {}", l))
        .unwrap_or_default();
    let time_range_clause = time_range
        .map(|(s, e)| format!(
            " AND time >= '{}' AND time <= '{}'",
            s.to_rfc3339(),
            e.to_rfc3339()
        ))
        .unwrap_or_default();

    let sql = format!(
        r#"
        SELECT * FROM market_data_metrics
        WHERE ticker = ?{}
        ORDER BY time{}
        "#,
        time_range_clause,
        limit_clause,
    );

    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([ticker])?;

    let column_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let column_names: Vec<String> = if let Some(r) = rows.as_ref() {
        (0..column_count)
            .map(|i| {
                r.column_name(i)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| "unknown".to_string())
            })
            .collect()
    } else {
        Vec::new()
    };

    let l2_col_names = l2_col_names();

    let mut data = Vec::new();
    while let Some(row) = rows.next()? {
        let mut map: Map<String, Value> = Map::new();
        for (i, name) in column_names.iter().enumerate() {
            let value = row_to_json_value(&row, i)?;
            map.insert(name.clone(), value);
        }

        // Build orderbook from raw L2 columns; remove raw cols to avoid duplication
        let bids = build_bids_from_row(&map, l2_col_names);
        let asks = build_asks_from_row(&map, l2_col_names);
        for name in l2_col_names {
            map.remove(name);
        }
        map.insert("orderbook_bids".to_string(), Value::Array(bids));
        map.insert("orderbook_asks".to_string(), Value::Array(asks));
        data.push(Value::Object(map));
    }

    let elapsed = start.elapsed();
    tracing::info!("[perf] orderbook query: {:?} for {} rows (ticker={})", elapsed, data.len(), ticker);
    Ok(data)
}

fn row_to_json_value(row: &duckdb::Row, idx: usize) -> Result<Value> {
    let vref = row.get_ref(idx)?;
    let value = match vref {
        duckdb::types::ValueRef::Null => Value::Null,
        duckdb::types::ValueRef::Boolean(b) => Value::Bool(b),
        duckdb::types::ValueRef::TinyInt(v) => serde_json::json!(v),
        duckdb::types::ValueRef::SmallInt(v) => serde_json::json!(v),
        duckdb::types::ValueRef::Int(v) => serde_json::json!(v),
        duckdb::types::ValueRef::BigInt(v) => serde_json::json!(v),
        duckdb::types::ValueRef::HugeInt(v) => serde_json::json!(v),
        duckdb::types::ValueRef::Float(f) => serde_json::json!(f),
        duckdb::types::ValueRef::Double(f) => serde_json::json!(f),
        duckdb::types::ValueRef::Text(s) => {
            Value::String(String::from_utf8_lossy(s).to_string())
        }
        duckdb::types::ValueRef::Blob(b) => {
            Value::String(format!("<blob {} bytes>", b.len()))
        }
        duckdb::types::ValueRef::Timestamp(..) => NaiveDateTime::column_result(vref)
            .ok()
            .map(|dt: NaiveDateTime| {
                Value::String(dt.format("%Y-%m-%d %H:%M:%S").to_string())
            })
            .unwrap_or(Value::Null),
        duckdb::types::ValueRef::Date32(_) => NaiveDate::column_result(vref)
            .ok()
            .map(|d: NaiveDate| Value::String(d.format("%Y-%m-%d").to_string()))
            .unwrap_or(Value::Null),
        _ => Value::Null,
    };
    Ok(value)
}

fn build_bids_from_row(map: &Map<String, Value>, keys: &[String]) -> Vec<Value> {
    let mut result = Vec::with_capacity(20);
    for i in 0..20 {
        let price_key = &keys[i * 4];
        let qty_key = &keys[i * 4 + 1];
        let price = map.get(price_key).and_then(|v| v.as_f64());
        let qty = map.get(qty_key).and_then(|v| v.as_f64());
        if let (Some(p), Some(q)) = (price, qty) {
            result.push(serde_json::json!({"price": p, "qty": q}));
        }
    }
    result
}

fn build_asks_from_row(map: &Map<String, Value>, keys: &[String]) -> Vec<Value> {
    let mut result = Vec::with_capacity(20);
    for i in 0..20 {
        let price_key = &keys[i * 4 + 2];
        let qty_key = &keys[i * 4 + 3];
        let price = map.get(price_key).and_then(|v| v.as_f64());
        let qty = map.get(qty_key).and_then(|v| v.as_f64());
        if let (Some(p), Some(q)) = (price, qty) {
            result.push(serde_json::json!({"price": p, "qty": q}));
        }
    }
    result
}

/// Add orderbook_bids/orderbook_asks to a row map that already contains L2 columns
/// (bid_price_1..20, bid_qty_1..20, ask_price_1..20, ask_qty_1..20). Removes raw L2 keys.
/// Used by viewport window endpoint to keep a single schema for frontend.
pub fn add_orderbook_arrays_to_row(map: &mut Map<String, Value>) {
    let keys = l2_col_names();
    let bids = build_bids_from_row(map, keys);
    let asks = build_asks_from_row(map, keys);
    for name in keys {
        map.remove(name);
    }
    map.insert("orderbook_bids".to_string(), Value::Array(bids));
    map.insert("orderbook_asks".to_string(), Value::Array(asks));
}
