//! Query execution and analysis module
//!
//! This module handles:
//! - SQL execution with performance metrics
//! - Query history tracking
//! - Execution result aggregation
//! - EXPLAIN ANALYZE parsing
//! - Performance classification

use serde::{Deserialize, Serialize};
use std::time::Instant;
use chrono::{DateTime, Utc};

pub mod history;
pub mod explain;
pub mod performance;

// Re-export types from submodules
pub use explain::{ExplainAnalyzer, ExplainPlan, ScanType, JoinMethod, PlanStage};
pub use performance::{PerformanceClass, PerformanceClassifier, Bottleneck, PerformanceReport, PerformanceMetrics, BottleneckKind, BottleneckSeverity};

/// Result of executing a query with performance metrics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionResult {
    /// The executed SQL query
    pub sql: String,
    
    /// Number of rows returned
    pub row_count: usize,
    
    /// Execution time in milliseconds
    pub execution_time_ms: u64,
    
    /// Whether the query succeeded
    pub success: bool,
    
    /// Error message if failed
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    
    /// Timestamp when executed
    pub executed_at: DateTime<Utc>,
    
    /// Original user request
    pub user_request: String,
}

impl ExecutionResult {
    /// Classify query performance
    pub fn classify_performance(&self) -> PerformanceClass {
        PerformanceClassifier::classify_performance(self.execution_time_ms, self.row_count)
    }
}

/// Execute SQL query and measure performance (async wrapper)
pub async fn execute_and_measure(
    conn: &duckdb::Connection,
    sql: &str,
    user_request: String,
) -> crate::error::Result<ExecutionResult> {
    // DuckDB connections are not Send, so we execute synchronously
    execute_and_measure_sync(conn, sql, user_request)
}

/// Execute SQL query and measure performance (synchronous)
pub fn execute_and_measure_sync(
    conn: &duckdb::Connection,
    sql: &str,
    user_request: String,
) -> crate::error::Result<ExecutionResult> {
    let start = Instant::now();
    let executed_at = Utc::now();
    
    // Execute query and capture results
    let result = {
        let mut stmt = conn.prepare(sql)
            .map_err(|e| crate::error::AppError::Database(e))?;
        let mut rows = stmt.query([])
            .map_err(|e| crate::error::AppError::Database(e))?;
        
        let mut row_count = 0;
        while let Some(_) = rows.next()
            .map_err(|e| crate::error::AppError::Database(e))? {
            row_count += 1;
        }
        
        Ok::<usize, crate::error::AppError>(row_count)
    };
    
    let execution_time = start.elapsed();
    
    match result {
        Ok(row_count) => {
            Ok(ExecutionResult {
                sql: sql.to_string(),
                row_count,
                execution_time_ms: execution_time.as_millis() as u64,
                success: true,
                error: None,
                executed_at,
                user_request,
            })
        }
        Err(e) => {
            Ok(ExecutionResult {
                sql: sql.to_string(),
                row_count: 0,
                execution_time_ms: execution_time.as_millis() as u64,
                success: false,
                error: Some(e.to_string()),
                executed_at,
                user_request,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_performance_classification() {
        let fast = ExecutionResult {
            sql: "SELECT 1".to_string(),
            row_count: 10,
            execution_time_ms: 50,
            success: true,
            error: None,
            executed_at: Utc::now(),
            user_request: "test".to_string(),
        };
        assert_eq!(fast.classify_performance(), PerformanceClass::Fast);

        let medium = ExecutionResult {
            sql: "SELECT * FROM table".to_string(),
            row_count: 1000,
            execution_time_ms: 800,
            success: true,
            error: None,
            executed_at: Utc::now(),
            user_request: "test".to_string(),
        };
        assert_eq!(medium.classify_performance(), PerformanceClass::Medium);

        let slow = ExecutionResult {
            sql: "SELECT * FROM large_table".to_string(),
            row_count: 100000,
            execution_time_ms: 5000,
            success: true,
            error: None,
            executed_at: Utc::now(),
            user_request: "test".to_string(),
        };
        assert_eq!(slow.classify_performance(), PerformanceClass::Slow);
    }
}
