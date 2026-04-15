use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QueryRequest {
    pub mode: QueryMode,
    pub ticker: Option<String>,
    pub time_range: Option<(DateTime<Utc>, DateTime<Utc>)>,
    pub filters: Option<HashMap<String, FilterValue>>,
    pub limit: Option<usize>,
    #[serde(alias = "sql")]
    pub raw_sql: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryMode {
    Viewport,
    FullScan,
    RawSql,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum FilterValue {
    String(String),
    Number(f64),
    Comparison { op: String, value: f64 },
}

#[derive(Debug, Clone, Serialize)]
pub struct QueryResponse {
    pub query_id: String,
    pub mode: QueryMode,
    pub row_count: usize,
    pub data: Vec<serde_json::Value>,
    pub aggregated: bool,
    pub execution_time_ms: u64,
}

impl QueryRequest {
    pub fn to_sql(&self) -> String {
        if let Some(raw_sql) = &self.raw_sql {
            return raw_sql.clone();
        }

        let mut sql = String::from("SELECT * FROM market_data_metrics");
        let mut conditions = Vec::new();

        if let Some(ticker) = &self.ticker {
            conditions.push(format!("ticker = '{}'", ticker));
        }

        if let Some((start, end)) = &self.time_range {
            conditions.push(format!(
                "time >= '{}' AND time <= '{}'",
                start.to_rfc3339(),
                end.to_rfc3339()
            ));
        }

        if let Some(filters) = &self.filters {
            for (key, value) in filters {
                let condition = match value {
                    FilterValue::String(s) => format!("{} = '{}'", key, s),
                    FilterValue::Number(n) => format!("{} = {}", key, n),
                    FilterValue::Comparison { op, value } => {
                        format!("{} {} {}", key, op, value)
                    }
                };
                conditions.push(condition);
            }
        }

        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }

        sql.push_str(" ORDER BY time");

        let limit = self.limit.unwrap_or(10000);
        sql.push_str(&format!(" LIMIT {}", limit));

        sql
    }
}
