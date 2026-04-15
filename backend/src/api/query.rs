use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};
use std::time::Instant;
use tracing::{info, error};
use uuid::Uuid;
use crate::error::{AppError, Result};
use crate::handlers::orderbook;
use crate::models::query::QueryMode;
use crate::models::{QueryRequest, QueryResponse};
use crate::analysis::{ExplainAnalyzer, ExplainPlan, PerformanceClassifier, PerformanceReport};
use crate::db::sql_fix;
use crate::AppState;
use chrono::{NaiveDate, NaiveDateTime};
use duckdb::types::FromSql;
use serde_json::{Map, Value};

/// Execute raw SQL and collect up to `max_rows` rows with same column type mapping as execute_query.
/// Returns (column_names, data, execution_time_ms).
pub fn execute_raw_sql_capped(
    conn: &duckdb::Connection,
    sql: &str,
    max_rows: usize,
) -> Result<(Vec<String>, Vec<Value>, u64)> {
    let start = Instant::now();
    let mut stmt = conn.prepare(sql).map_err(AppError::Database)?;
    let mut rows = stmt.query([]).map_err(AppError::Database)?;
    let column_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let mut column_names = Vec::new();
    if let Some(r) = rows.as_ref() {
        for i in 0..column_count {
            let name = r.column_name(i).map(|s| s.to_string()).unwrap_or_else(|_| "unknown".to_string());
            column_names.push(name);
        }
    }
    let mut data = Vec::new();
    while let Some(row) = rows.next().map_err(AppError::Database)? {
        if data.len() >= max_rows {
            break;
        }
        let mut map = Map::new();
        for (i, name) in column_names.iter().enumerate() {
            let vref = row.get_ref(i).map_err(AppError::Database)?;
            let value: Value = match vref {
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
            map.insert(name.clone(), value);
        }
        data.push(Value::Object(map));
    }
    let execution_time_ms = start.elapsed().as_millis() as u64;
    Ok((column_names, data, execution_time_ms))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueryWithAnalysisRequest {
    #[serde(flatten)]
    pub query: QueryRequest,
    pub include_explain: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct QueryWithAnalysisResponse {
    #[serde(flatten)]
    pub query_result: QueryResponse,
    pub analysis: Option<AnalysisResult>,
}

#[derive(Debug, Serialize)]
pub struct AnalysisResult {
    pub explain_plan: ExplainPlan,
    pub performance_report: PerformanceReport,
}

/// Transform flat orderbook_bids/orderbook_asks to nested orderbook: { bids, asks }
/// for MarketDataPoint compatibility. Converts {price, qty} structs to [price, qty] tuples.
pub fn transform_orderbook_in_row(map: &mut Map<String, Value>) {
    let bids_raw = map.remove("orderbook_bids");
    let asks_raw = map.remove("orderbook_asks");

    let to_tuples = |v: Option<Value>| -> Vec<Value> {
        v.and_then(|x| x.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|elem| {
                let obj = elem.as_object()?;
                let price = obj.get("price")?.as_f64()?;
                let qty = obj.get("qty")?.as_f64()?;
                Some(serde_json::json!([price, qty]))
            })
            .collect()
    };

    let bids = to_tuples(bids_raw);
    let asks = to_tuples(asks_raw);

    // Always add orderbook when we have orderbook columns (from query_with_orderbook).
    // Empty arrays when L2 data is missing; frontend shows "Empty orderbook" vs "L2 data not available".
    map.insert(
        "orderbook".to_string(),
        serde_json::json!({ "bids": bids, "asks": asks }),
    );
}

pub async fn execute_query(
    State(state): State<AppState>,
    Json(req): Json<QueryRequest>,
) -> Result<Json<QueryResponse>> {
    let start = Instant::now();
    let query_id = Uuid::new_v4().to_string();

    info!("🔍 Query {} mode={:?} ticker={:?}", query_id, req.mode, req.ticker);

    let conn = state.db.get_connection().await?;
    let mode = req.mode;

    let use_orderbook = matches!(mode, QueryMode::Viewport) && req.ticker.is_some();
    let limit = req.limit.map(|l| l.min(20_000)).or(Some(20_000)); // cap to avoid 15s+ orderbook query
    let ticker = req.ticker.clone().unwrap_or_default();
    let time_range = req.time_range.clone();

    let data = if use_orderbook {
        let ticker_clone = ticker.clone();
        let mut raw_data = tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            orderbook::query_with_orderbook(conn_ref, &ticker_clone, limit, time_range)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;

        for row in raw_data.iter_mut() {
            if let Some(obj) = row.as_object_mut() {
                transform_orderbook_in_row(obj);
            }
        }
        raw_data
    } else {
        let sql = req.to_sql();
        info!("📝 SQL: {}", sql);

        let mode = req.mode;
        tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            let sql_to_run = if matches!(mode, QueryMode::RawSql) {
                crate::db::discover_schema(conn_ref)
                    .ok()
                    .and_then(|schema| sql_fix::fix_ambiguous_columns(&sql, Some(&schema)).ok())
                    .unwrap_or_else(|| sql.clone())
            } else {
                sql.clone()
            };

            let mut stmt = conn_ref.prepare(&sql_to_run)?;
            let mut rows = stmt.query([])?;

            let column_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
            let mut column_names = Vec::new();
            if let Some(r) = rows.as_ref() {
                for i in 0..column_count {
                    let name = r.column_name(i).map(|s| s.to_string()).unwrap_or("unknown".to_string());
                    column_names.push(name);
                }
            }

            let mut data = Vec::new();
            while let Some(row) = rows.next()? {
                let mut map = serde_json::Map::new();
                for (i, name) in column_names.iter().enumerate() {
                    let vref = row.get_ref(i)?;
                    let value: serde_json::Value = match vref {
                        duckdb::types::ValueRef::Null => serde_json::Value::Null,
                        duckdb::types::ValueRef::Boolean(b) => serde_json::Value::Bool(b),
                        duckdb::types::ValueRef::TinyInt(v) => serde_json::json!(v),
                        duckdb::types::ValueRef::SmallInt(v) => serde_json::json!(v),
                        duckdb::types::ValueRef::Int(v) => serde_json::json!(v),
                        duckdb::types::ValueRef::BigInt(v) => serde_json::json!(v),
                        duckdb::types::ValueRef::HugeInt(v) => serde_json::json!(v),
                        duckdb::types::ValueRef::Float(f) => serde_json::json!(f),
                        duckdb::types::ValueRef::Double(f) => serde_json::json!(f),
                        duckdb::types::ValueRef::Text(s) => {
                            serde_json::Value::String(String::from_utf8_lossy(s).to_string())
                        },
                        duckdb::types::ValueRef::Blob(b) => {
                            serde_json::Value::String(format!("<blob {} bytes>", b.len()))
                        },
                        duckdb::types::ValueRef::Timestamp(..) => NaiveDateTime::column_result(vref)
                            .ok()
                            .map(|dt: NaiveDateTime| serde_json::Value::String(dt.format("%Y-%m-%d %H:%M:%S").to_string()))
                            .unwrap_or(serde_json::Value::Null),
                        duckdb::types::ValueRef::Date32(_) => NaiveDate::column_result(vref)
                            .ok()
                            .map(|d: NaiveDate| serde_json::Value::String(d.format("%Y-%m-%d").to_string()))
                            .unwrap_or(serde_json::Value::Null),
                        _ => serde_json::Value::Null,
                    };
                    map.insert(name.clone(), value);
                }
                data.push(serde_json::Value::Object(map));
            }

            Ok::<_, AppError>(data)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
        .map_err(|e| {
            error!("SQL execution failed: {}", e);
            e
        })?
    };

    let elapsed = start.elapsed();
    let row_count = data.len();

    info!("✅ Query {} returned {} rows in {:?}", query_id, row_count, elapsed);

    Ok(Json(QueryResponse {
        query_id,
        mode,
        row_count,
        data,
        aggregated: false,
        execution_time_ms: elapsed.as_millis() as u64,
    }))
}

pub async fn execute_query_with_analysis(
    State(state): State<AppState>,
    Json(req): Json<QueryWithAnalysisRequest>,
) -> Result<Json<QueryWithAnalysisResponse>> {
    let start = Instant::now();
    let query_id = Uuid::new_v4().to_string();
    let include_explain = req.include_explain.unwrap_or(false);

    info!("🔍 Query {} mode={:?} ticker={:?} explain={}",
          query_id, req.query.mode, req.query.ticker, include_explain);

    let sql = req.query.to_sql();
    info!("📝 SQL: {}", sql);

    let conn = state.db.get_connection().await?;
    let mode = req.query.mode;

    let sql_clone = sql.clone();
    let (data, explain_plan) = tokio::task::spawn_blocking(move || {
        let conn_ref = conn.connection();

        let sql_to_run = if matches!(mode, QueryMode::RawSql) {
            crate::db::discover_schema(conn_ref)
                .ok()
                .and_then(|schema| sql_fix::fix_ambiguous_columns(&sql_clone, Some(&schema)).ok())
                .unwrap_or_else(|| sql_clone.clone())
        } else {
            sql_clone.clone()
        };

        // Get EXPLAIN plan if requested
        let explain_plan = if include_explain {
            match ExplainAnalyzer::run_explain_analyze(conn_ref, &sql_to_run) {
                Ok(plan) => Some(plan),
                Err(e) => {
                    tracing::warn!("Failed to get EXPLAIN plan: {}", e);
                    None
                }
            }
        } else {
            None
        };

        // Execute actual query
        let mut stmt = conn_ref.prepare(&sql_to_run)?;
        let mut rows = stmt.query([])?;

        let column_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
        let mut column_names = Vec::new();
        if let Some(r) = rows.as_ref() {
            for i in 0..column_count {
                let name = r.column_name(i).map(|s| s.to_string()).unwrap_or("unknown".to_string());
                column_names.push(name);
            }
        }

        let mut data = Vec::new();
        while let Some(row) = rows.next()? {
            let mut map = serde_json::Map::new();
            for (i, name) in column_names.iter().enumerate() {
                let vref = row.get_ref(i)?;
                let value: serde_json::Value = match vref {
                    duckdb::types::ValueRef::Null => serde_json::Value::Null,
                    duckdb::types::ValueRef::Boolean(b) => serde_json::Value::Bool(b),
                    duckdb::types::ValueRef::TinyInt(v) => serde_json::json!(v),
                    duckdb::types::ValueRef::SmallInt(v) => serde_json::json!(v),
                    duckdb::types::ValueRef::Int(v) => serde_json::json!(v),
                    duckdb::types::ValueRef::BigInt(v) => serde_json::json!(v),
                    duckdb::types::ValueRef::HugeInt(v) => serde_json::json!(v),
                    duckdb::types::ValueRef::Float(f) => serde_json::json!(f),
                    duckdb::types::ValueRef::Double(f) => serde_json::json!(f),
                    duckdb::types::ValueRef::Text(s) => {
                        serde_json::Value::String(String::from_utf8_lossy(s).to_string())
                    },
                    duckdb::types::ValueRef::Blob(b) => {
                        serde_json::Value::String(format!("<blob {} bytes>", b.len()))
                    },
                    duckdb::types::ValueRef::Timestamp(..) => NaiveDateTime::column_result(vref)
                        .ok()
                        .map(|dt: NaiveDateTime| serde_json::Value::String(dt.format("%Y-%m-%d %H:%M:%S").to_string()))
                        .unwrap_or(serde_json::Value::Null),
                    duckdb::types::ValueRef::Date32(_) => NaiveDate::column_result(vref)
                        .ok()
                        .map(|d: NaiveDate| serde_json::Value::String(d.format("%Y-%m-%d").to_string()))
                        .unwrap_or(serde_json::Value::Null),
                    _ => serde_json::Value::Null,
                };
                map.insert(name.clone(), value);
            }
            data.push(serde_json::Value::Object(map));
        }

        Ok::<_, AppError>((data, explain_plan))
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    let elapsed = start.elapsed();
    let row_count = data.len();
    let execution_time_ms = elapsed.as_millis() as u64;

    info!("✅ Query {} returned {} rows in {:?}", query_id, row_count, elapsed);

    // Generate performance report if we have explain plan
    let analysis = if let Some(plan) = explain_plan {
        let performance_report = PerformanceClassifier::analyze_with_plan(
            execution_time_ms,
            row_count,
            &plan,
        );

        info!("📊 Performance: {} with {} bottlenecks",
              performance_report.class.as_str(),
              performance_report.bottlenecks.len());

        Some(AnalysisResult {
            explain_plan: plan,
            performance_report,
        })
    } else {
        None
    };

    Ok(Json(QueryWithAnalysisResponse {
        query_result: QueryResponse {
            query_id,
            mode,
            row_count,
            data,
            aggregated: false,
            execution_time_ms,
        },
        analysis,
    }))
}
