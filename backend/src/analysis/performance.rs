use serde::{Deserialize, Serialize};
use crate::analysis::explain::{ExplainPlan, ScanType, JoinMethod};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum PerformanceClass {
    Fast,
    Medium,
    Slow,
}

impl PerformanceClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fast => "FAST",
            Self::Medium => "MEDIUM",
            Self::Slow => "SLOW",
        }
    }
}

impl std::fmt::Display for PerformanceClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bottleneck {
    pub kind: BottleneckKind,
    pub severity: BottleneckSeverity,
    pub description: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum BottleneckKind {
    FullTableScan,
    NestedLoopJoin,
    LargeRowCount,
    EstimationMismatch,
    SlowExecution,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum BottleneckSeverity {
    Critical,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceReport {
    pub class: PerformanceClass,
    pub bottlenecks: Vec<Bottleneck>,
    pub metrics: PerformanceMetrics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceMetrics {
    pub execution_time_ms: f64,
    pub row_count: usize,
    pub estimated_rows: Option<usize>,
    pub actual_rows: Option<usize>,
    pub scan_type: String,
    pub has_joins: bool,
}

pub struct PerformanceClassifier;

impl PerformanceClassifier {
    pub fn classify_performance(
        execution_time_ms: u64,
        row_count: usize,
    ) -> PerformanceClass {
        match (execution_time_ms, row_count) {
            (0..=100, _) => PerformanceClass::Fast,
            (101..=500, 0..=10000) => PerformanceClass::Fast,
            (501..=1000, 0..=10000) => PerformanceClass::Medium,
            (101..=1000, 10001..=100000) => PerformanceClass::Medium,
            (1001..=5000, 0..=50000) => PerformanceClass::Medium,
            _ => PerformanceClass::Slow,
        }
    }
    
    pub fn analyze_with_plan(
        execution_time_ms: u64,
        row_count: usize,
        plan: &ExplainPlan,
    ) -> PerformanceReport {
        let class = Self::classify_performance(execution_time_ms, row_count);
        let bottlenecks = Self::detect_bottlenecks(execution_time_ms, row_count, plan);
        
        let metrics = PerformanceMetrics {
            execution_time_ms: execution_time_ms as f64,
            row_count,
            estimated_rows: plan.estimated_rows,
            actual_rows: plan.actual_rows,
            scan_type: format!("{:?}", plan.scan_type),
            has_joins: !plan.join_methods.is_empty() && plan.join_methods[0] != JoinMethod::None,
        };
        
        PerformanceReport {
            class,
            bottlenecks,
            metrics,
        }
    }
    
    pub fn detect_bottlenecks(
        execution_time_ms: u64,
        row_count: usize,
        plan: &ExplainPlan,
    ) -> Vec<Bottleneck> {
        let mut bottlenecks = Vec::new();
        
        // Check for full table scan
        if plan.scan_type == ScanType::SeqScan && row_count > 10000 {
            bottlenecks.push(Bottleneck {
                kind: BottleneckKind::FullTableScan,
                severity: if row_count > 100000 {
                    BottleneckSeverity::Critical
                } else {
                    BottleneckSeverity::Warning
                },
                description: format!(
                    "Full table scan on {} rows",
                    row_count
                ),
                suggestion: "Consider adding an index on frequently filtered columns (e.g., ticker, time)".to_string(),
            });
        }
        
        // Check for nested loop joins
        if plan.join_methods.contains(&JoinMethod::NestedLoop) {
            bottlenecks.push(Bottleneck {
                kind: BottleneckKind::NestedLoopJoin,
                severity: BottleneckSeverity::Warning,
                description: "Nested loop join detected".to_string(),
                suggestion: "Consider hash join or merge join for better performance with large datasets".to_string(),
            });
        }
        
        // Check for large row count
        if row_count > 100000 {
            bottlenecks.push(Bottleneck {
                kind: BottleneckKind::LargeRowCount,
                severity: if row_count > 1000000 {
                    BottleneckSeverity::Critical
                } else {
                    BottleneckSeverity::Warning
                },
                description: format!(
                    "Query returned {} rows",
                    row_count
                ),
                suggestion: "Consider adding LIMIT clause or more selective WHERE conditions".to_string(),
            });
        }
        
        // Check for estimation mismatch
        if let (Some(estimated), Some(actual)) = (plan.estimated_rows, plan.actual_rows) {
            let ratio = if estimated > 0 {
                (actual as f64) / (estimated as f64)
            } else {
                0.0
            };
            
            if ratio > 10.0 || ratio < 0.1 {
                bottlenecks.push(Bottleneck {
                    kind: BottleneckKind::EstimationMismatch,
                    severity: BottleneckSeverity::Info,
                    description: format!(
                        "Row estimation mismatch: estimated {} vs actual {}",
                        estimated, actual
                    ),
                    suggestion: "Database statistics may be outdated. Consider running ANALYZE".to_string(),
                });
            }
        }
        
        // Check for slow execution
        if execution_time_ms > 5000 {
            bottlenecks.push(Bottleneck {
                kind: BottleneckKind::SlowExecution,
                severity: if execution_time_ms > 10000 {
                    BottleneckSeverity::Critical
                } else {
                    BottleneckSeverity::Warning
                },
                description: format!(
                    "Query took {}ms to execute",
                    execution_time_ms
                ),
                suggestion: "Review query plan and consider optimization strategies".to_string(),
            });
        }
        
        bottlenecks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::explain::{ExplainPlan, ScanType, JoinMethod};

    #[test]
    fn test_classify_fast() {
        let class = PerformanceClassifier::classify_performance(50, 100);
        assert_eq!(class, PerformanceClass::Fast);
    }

    #[test]
    fn test_classify_medium() {
        let class = PerformanceClassifier::classify_performance(800, 5000);
        assert_eq!(class, PerformanceClass::Medium);
    }

    #[test]
    fn test_classify_slow() {
        let class = PerformanceClassifier::classify_performance(6000, 200000);
        assert_eq!(class, PerformanceClass::Slow);
    }

    #[test]
    fn test_detect_full_table_scan_bottleneck() {
        let plan = ExplainPlan {
            raw_output: "SEQ SCAN".to_string(),
            scan_type: ScanType::SeqScan,
            join_methods: vec![JoinMethod::None],
            estimated_rows: Some(50000),
            actual_rows: Some(50000),
            execution_time_ms: Some(500.0),
            stages: vec![],
        };
        
        let bottlenecks = PerformanceClassifier::detect_bottlenecks(500, 50000, &plan);
        assert!(bottlenecks.iter().any(|b| b.kind == BottleneckKind::FullTableScan));
    }

    #[test]
    fn test_detect_nested_loop_bottleneck() {
        let plan = ExplainPlan {
            raw_output: "NESTED LOOP".to_string(),
            scan_type: ScanType::IndexScan,
            join_methods: vec![JoinMethod::NestedLoop],
            estimated_rows: Some(1000),
            actual_rows: Some(1000),
            execution_time_ms: Some(200.0),
            stages: vec![],
        };
        
        let bottlenecks = PerformanceClassifier::detect_bottlenecks(200, 1000, &plan);
        assert!(bottlenecks.iter().any(|b| b.kind == BottleneckKind::NestedLoopJoin));
    }

    #[test]
    fn test_detect_large_row_count() {
        let plan = ExplainPlan {
            raw_output: "".to_string(),
            scan_type: ScanType::IndexScan,
            join_methods: vec![JoinMethod::None],
            estimated_rows: Some(150000),
            actual_rows: Some(150000),
            execution_time_ms: Some(1000.0),
            stages: vec![],
        };
        
        let bottlenecks = PerformanceClassifier::detect_bottlenecks(1000, 150000, &plan);
        assert!(bottlenecks.iter().any(|b| b.kind == BottleneckKind::LargeRowCount));
    }

    #[test]
    fn test_detect_estimation_mismatch() {
        let plan = ExplainPlan {
            raw_output: "".to_string(),
            scan_type: ScanType::IndexScan,
            join_methods: vec![JoinMethod::None],
            estimated_rows: Some(100),
            actual_rows: Some(10000),
            execution_time_ms: Some(500.0),
            stages: vec![],
        };
        
        let bottlenecks = PerformanceClassifier::detect_bottlenecks(500, 10000, &plan);
        assert!(bottlenecks.iter().any(|b| b.kind == BottleneckKind::EstimationMismatch));
    }

    #[test]
    fn test_analyze_with_plan() {
        let plan = ExplainPlan {
            raw_output: "SEQ SCAN".to_string(),
            scan_type: ScanType::SeqScan,
            join_methods: vec![JoinMethod::None],
            estimated_rows: Some(50000),
            actual_rows: Some(50000),
            execution_time_ms: Some(800.0),
            stages: vec![],
        };
        
        let report = PerformanceClassifier::analyze_with_plan(800, 50000, &plan);
        assert_eq!(report.class, PerformanceClass::Medium);
        assert!(!report.bottlenecks.is_empty());
        assert_eq!(report.metrics.row_count, 50000);
    }
}
