use serde::{Deserialize, Serialize};
use duckdb::Connection;
use crate::error::{AppError, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplainPlan {
    pub raw_output: String,
    pub scan_type: ScanType,
    pub join_methods: Vec<JoinMethod>,
    pub estimated_rows: Option<usize>,
    pub actual_rows: Option<usize>,
    pub execution_time_ms: Option<f64>,
    pub stages: Vec<PlanStage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ScanType {
    SeqScan,
    IndexScan,
    BitmapScan,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum JoinMethod {
    NestedLoop,
    HashJoin,
    MergeJoin,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStage {
    pub operation: String,
    pub estimated_rows: Option<usize>,
    pub actual_rows: Option<usize>,
    pub timing_ms: Option<f64>,
}

pub struct ExplainAnalyzer;

impl ExplainAnalyzer {
    pub fn run_explain_analyze(conn: &Connection, sql: &str) -> Result<ExplainPlan> {
        let explain_sql = format!("EXPLAIN ANALYZE {}", sql);
        
        let mut stmt = conn.prepare(&explain_sql)
            .map_err(|e| AppError::Database(e))?;
        
        let mut rows = stmt.query([])
            .map_err(|e| AppError::Database(e))?;
        
        let mut raw_output = String::new();
        while let Some(row) = rows.next().map_err(|e| AppError::Database(e))? {
            let line: String = row.get(0)
                .map_err(|e| AppError::Database(e))?;
            raw_output.push_str(&line);
            raw_output.push('\n');
        }
        
        Self::parse_explain_output(&raw_output)
    }
    
    fn parse_explain_output(output: &str) -> Result<ExplainPlan> {
        let scan_type = Self::detect_scan_type(output);
        let join_methods = Self::detect_join_methods(output);
        let estimated_rows = Self::extract_estimated_rows(output);
        let actual_rows = Self::extract_actual_rows(output);
        let execution_time_ms = Self::extract_execution_time(output);
        let stages = Self::parse_stages(output);
        
        Ok(ExplainPlan {
            raw_output: output.to_string(),
            scan_type,
            join_methods,
            estimated_rows,
            actual_rows,
            execution_time_ms,
            stages,
        })
    }
    
    fn detect_scan_type(output: &str) -> ScanType {
        let output_lower = output.to_lowercase();
        
        if output_lower.contains("index scan") || output_lower.contains("index_scan") {
            ScanType::IndexScan
        } else if output_lower.contains("bitmap scan") || output_lower.contains("bitmap_scan") {
            ScanType::BitmapScan
        } else if output_lower.contains("seq scan") || output_lower.contains("table_scan") || output_lower.contains("sequential scan") {
            ScanType::SeqScan
        } else {
            ScanType::Unknown
        }
    }
    
    fn detect_join_methods(output: &str) -> Vec<JoinMethod> {
        let output_lower = output.to_lowercase();
        let mut methods = Vec::new();
        
        if output_lower.contains("nested loop") || output_lower.contains("nested_loop") {
            methods.push(JoinMethod::NestedLoop);
        }
        if output_lower.contains("hash join") || output_lower.contains("hash_join") {
            methods.push(JoinMethod::HashJoin);
        }
        if output_lower.contains("merge join") || output_lower.contains("merge_join") {
            methods.push(JoinMethod::MergeJoin);
        }
        
        if methods.is_empty() {
            methods.push(JoinMethod::None);
        }
        
        methods
    }
    
    fn extract_estimated_rows(output: &str) -> Option<usize> {
        // Look for patterns like "estimated: 1000" or "rows=1000"
        for line in output.lines() {
            if let Some(est_pos) = line.to_lowercase().find("estimated") {
                if let Some(num_str) = Self::extract_number_after(line, est_pos) {
                    if let Ok(num) = num_str.parse::<usize>() {
                        return Some(num);
                    }
                }
            }
            if let Some(rows_pos) = line.to_lowercase().find("rows=") {
                if let Some(num_str) = Self::extract_number_after(line, rows_pos + 5) {
                    if let Ok(num) = num_str.parse::<usize>() {
                        return Some(num);
                    }
                }
            }
        }
        None
    }
    
    fn extract_actual_rows(output: &str) -> Option<usize> {
        // Look for patterns like "actual: 950" or "actual rows=950"
        for line in output.lines() {
            if let Some(actual_pos) = line.to_lowercase().find("actual") {
                if let Some(num_str) = Self::extract_number_after(line, actual_pos) {
                    if let Ok(num) = num_str.parse::<usize>() {
                        return Some(num);
                    }
                }
            }
        }
        None
    }
    
    fn extract_execution_time(output: &str) -> Option<f64> {
        // Look for patterns like "execution time: 123.45ms" or "time=123.45"
        for line in output.lines() {
            let line_lower = line.to_lowercase();
            
            if let Some(time_pos) = line_lower.find("execution time") {
                if let Some(num_str) = Self::extract_float_after(line, time_pos) {
                    if let Ok(num) = num_str.parse::<f64>() {
                        return Some(num);
                    }
                }
            }
            
            if let Some(time_pos) = line_lower.find("time=") {
                if let Some(num_str) = Self::extract_float_after(line, time_pos + 5) {
                    if let Ok(num) = num_str.parse::<f64>() {
                        return Some(num);
                    }
                }
            }
        }
        None
    }
    
    fn parse_stages(output: &str) -> Vec<PlanStage> {
        let mut stages = Vec::new();
        
        for line in output.lines() {
            let line_trim = line.trim();
            if line_trim.is_empty() {
                continue;
            }
            
            // Detect operation name (first word or phrase before numbers)
            let mut operation = String::new();
            let words: Vec<&str> = line_trim.split_whitespace().collect();
            
            for (i, word) in words.iter().enumerate() {
                if word.chars().next().map_or(false, |c| c.is_alphabetic()) && !word.contains('=') {
                    operation.push_str(word);
                    if i < words.len() - 1 && words[i + 1].chars().next().map_or(false, |c| c.is_alphabetic()) {
                        operation.push(' ');
                    }
                } else {
                    break;
                }
            }
            
            if operation.is_empty() {
                continue;
            }
            
            stages.push(PlanStage {
                operation,
                estimated_rows: Self::extract_estimated_rows(line),
                actual_rows: Self::extract_actual_rows(line),
                timing_ms: Self::extract_execution_time(line),
            });
        }
        
        stages
    }
    
    fn extract_number_after(text: &str, start_pos: usize) -> Option<String> {
        let substr = &text[start_pos..];
        let mut num_str = String::new();
        let mut found_digit = false;
        
        for ch in substr.chars() {
            if ch.is_ascii_digit() {
                num_str.push(ch);
                found_digit = true;
            } else if found_digit && (ch == '.' || ch == ',') {
                continue;
            } else if found_digit {
                break;
            }
        }
        
        if found_digit {
            Some(num_str)
        } else {
            None
        }
    }
    
    fn extract_float_after(text: &str, start_pos: usize) -> Option<String> {
        let substr = &text[start_pos..];
        let mut num_str = String::new();
        let mut found_digit = false;
        
        for ch in substr.chars() {
            if ch.is_ascii_digit() || ch == '.' {
                num_str.push(ch);
                found_digit = true;
            } else if found_digit {
                break;
            }
        }
        
        if found_digit {
            Some(num_str)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_scan_type_seq_scan() {
        let output = "SEQ SCAN on market_data_metrics (cost=0..1000)";
        let scan_type = ExplainAnalyzer::detect_scan_type(output);
        assert_eq!(scan_type, ScanType::SeqScan);
    }

    #[test]
    fn test_detect_scan_type_index_scan() {
        let output = "INDEX SCAN on idx_ticker_time (cost=0..100)";
        let scan_type = ExplainAnalyzer::detect_scan_type(output);
        assert_eq!(scan_type, ScanType::IndexScan);
    }

    #[test]
    fn test_detect_join_methods() {
        let output = "HASH JOIN on table1 and table2";
        let methods = ExplainAnalyzer::detect_join_methods(output);
        assert!(methods.contains(&JoinMethod::HashJoin));
    }

    #[test]
    fn test_extract_estimated_rows() {
        let output = "estimated rows=1500";
        let rows = ExplainAnalyzer::extract_estimated_rows(output);
        assert_eq!(rows, Some(1500));
    }

    #[test]
    fn test_extract_actual_rows() {
        let output = "actual rows: 1423";
        let rows = ExplainAnalyzer::extract_actual_rows(output);
        assert_eq!(rows, Some(1423));
    }

    #[test]
    fn test_extract_execution_time() {
        let output = "execution time: 45.67ms";
        let time = ExplainAnalyzer::extract_execution_time(output);
        assert_eq!(time, Some(45.67));
    }

    #[test]
    fn test_parse_stages() {
        let output = r#"
            SEQ SCAN market_data_metrics estimated rows=1000 actual rows=950
            FILTER ticker='BTC/USD' time=12.5ms
            PROJECTION columns: time, bid, ask
        "#;
        
        let stages = ExplainAnalyzer::parse_stages(output);
        assert!(stages.len() > 0);
        assert!(stages.iter().any(|s| s.operation.contains("SEQ")));
    }
}
