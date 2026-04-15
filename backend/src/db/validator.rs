use crate::models::SchemaRegistry;
use crate::error::Result;
use crate::db::column_validation;
use std::collections::HashMap;
use sqlparser::parser::Parser;
use sqlparser::dialect::GenericDialect;
use sqlparser::ast::{Statement, TableFactor, SetExpr, Query, Select};

/// SQL Validator - проверяет безопасность и корректность SQL запросов
pub struct SQLValidator {
    schema: SchemaRegistry,
}

/// Большие таблицы: в режиме Discovery запрещён LIMIT по сырой таблице без агрегации.
const DISCOVERY_BIG_TABLES: &[&str] = &["market_data_metrics", "market_data_l2"];

impl SQLValidator {
    pub fn new(schema: SchemaRegistry) -> Self {
        Self { schema }
    }

    /// Валидация SQL запроса на безопасность и корректность
    pub fn validate(&self, sql: &str) -> Result<ValidationResult> {
        let sql_upper = sql.to_uppercase();
        let mut errors = Vec::new();
        let mut warnings = std::collections::HashSet::new();

        // 2. Проверка на множественные statements (SQL injection защита)
        if sql.matches(';').count() > 1 {
            errors.push("Multiple SQL statements detected. Only single SELECT query allowed.".to_string());
        }

        // 3. Проверка что это SELECT (кроме CTE)
        let sql_trimmed = sql_upper.trim();
        if !sql_trimmed.starts_with("SELECT") && !sql_trimmed.starts_with("WITH") {
            errors.push("Only SELECT queries (and CTEs) are allowed".to_string());
        }

        // 4. P0-FIX #1: CTE syntax validation (check for incomplete CTEs)
        if let Some(cte_error) = self.check_cte_syntax(sql) {
            errors.push(cte_error);
        }

        // 5. Extract CTEs to exclude from table validation
        let cte_tables = self.extract_cte_names(sql);

        // 6. P0-FIX #2: Information schema protection
        if let Some(system_table_error) = self.check_system_tables(sql) {
            errors.push(system_table_error);
        }

        // 7. Проверка на существование таблиц (excluding CTEs and system tables)
        let table_warnings = self.check_table_references(sql, &cte_tables);
        for warning in table_warnings {
            warnings.insert(warning);
        }

        // 9. Temporal validation (no future data)
        if let Some(temporal_error) = self.check_temporal_logic(sql) {
            errors.push(temporal_error);
        }

        // 10. P1-FIX #3: Cartesian product detection
        if let Some(cartesian_warning) = self.check_cartesian_product(sql) {
            warnings.insert(cartesian_warning);
        }

        // 11. P1-FIX #4: Synthetic row prevention
        if let Some(synthetic_error) = self.check_synthetic_rows(sql) {
            errors.push(synthetic_error);
        }

        // 11b. DuckDB: window functions not allowed in WHERE/HAVING (only in SELECT or subquery/CTE)
        if let Some(window_err) = self.check_window_in_where_having(sql) {
            errors.push(window_err);
        }

        // INTERVAL requires numeric literal (e.g. 60, 300), not placeholder like N or T
        if let Some(interval_err) = self.check_interval_placeholder(sql) {
            errors.push(interval_err);
        }

        if let Some(ast_error) = self.check_ast_forbidden_nodes(sql) {
            errors.push(ast_error);
        }

        // 12. Semantic validation
        let semantic_warnings = self.check_semantic_validity(sql);
        for warning in semantic_warnings {
            warnings.insert(warning);
        }

        let sanitized_sql = sql.trim().to_string();

        // 13. SQL comments check
        if sql.contains("--") || sql.contains("/*") {
            warnings.insert("SQL comments detected - ensure this is intentional".to_string());
        }

        Ok(ValidationResult {
            is_valid: errors.is_empty(),
            errors,
            warnings: warnings.into_iter().collect(),
            sanitized_sql,
        })
    }

    /// Same as validate(), plus checks that all column references in the main SELECT
    /// resolve to schema or the given CTE columns (approach C: catch unknown columns before execution).
    pub fn validate_with_cte_columns(
        &self,
        sql: &str,
        cte_columns: &HashMap<String, Vec<String>>,
    ) -> Result<ValidationResult> {
        let mut result = self.validate(sql)?;
        let col_errors = column_validation::check_column_references(
            sql,
            &self.schema,
            cte_columns,
        );
        result.errors.extend(col_errors);
        result.is_valid = result.errors.is_empty();
        Ok(result)
    }

    /// Extract CTE (Common Table Expression) names from WITH clauses (FIX #4)
    fn extract_cte_names(&self, sql: &str) -> Vec<String> {
        let mut cte_names = Vec::new();
        let sql_upper = sql.to_uppercase();
        
        if !sql_upper.trim().starts_with("WITH") {
            return cte_names;
        }
        
        // Parse WITH cte_name AS (...), cte_name2 AS (...)
        if let Some(with_pos) = sql_upper.find("WITH") {
            let after_with = &sql[with_pos + 4..];
            
            // Find all CTE names before AS keyword
            for part in after_with.split(',') {
                if let Some(as_pos) = part.to_uppercase().find(" AS ") {
                    let cte_name = part[..as_pos].trim();
                    let clean_name = cte_name
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
                    
                    if !clean_name.is_empty() {
                        cte_names.push(clean_name.to_string());
                    }
                }
                
                // Stop at main SELECT
                if part.to_uppercase().contains("SELECT") && 
                   !part[..part.to_uppercase().find("SELECT").unwrap()].contains('(') {
                    break;
                }
            }
        }
        
        cte_names
    }

    fn check_table_references(&self, sql: &str, cte_tables: &[String]) -> Vec<String> {
        let mut warnings = Vec::new();
        let sql_upper = sql.to_uppercase();

        // Извлекаем потенциальные имена таблиц после FROM и JOIN
        let table_keywords = ["FROM", "JOIN", "INNER JOIN", "LEFT JOIN", "RIGHT JOIN"];
        
        for keyword in table_keywords {
            if let Some(pos) = sql_upper.find(keyword) {
                let after_keyword = &sql[pos + keyword.len()..];
                // Берем первое слово после ключевого слова
                if let Some(table_name) = after_keyword.split_whitespace().next() {
                    let clean_name = table_name.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
                    
                    // Skip if this is a CTE table (FIX #4)
                    if cte_tables.contains(&clean_name.to_string()) {
                        continue;
                    }
                    
                    // Проверяем существование таблицы
                    if !clean_name.is_empty() && !self.schema.tables.contains_key(clean_name) {
                        warnings.push(format!("Table '{}' not found in schema. Available tables: {}", 
                            clean_name, 
                            self.schema.tables.keys().cloned().collect::<Vec<_>>().join(", ")
                        ));
                    }
                }
            }
        }

        warnings
    }

    /// Check temporal logic - no queries for future data (FIX #5).
    /// Only blocks the structural pattern: CURRENT_DATE/CURRENT_TIMESTAMP + INTERVAL 'n' DAY with n>1.
    /// No keyword search (TOMORROW/FUTURE etc.) to avoid false positives on identifiers (e.g. future_returns CTE).
    fn check_temporal_logic(&self, sql: &str) -> Option<String> {
        use regex::Regex;
        let sql_upper = sql.to_uppercase();
        let future_day_pattern = Regex::new(r"CURRENT_(?:DATE|TIMESTAMP)\s*\+\s*INTERVAL\s*'(\d+)'\s*DAY").ok()?;
        let caps = future_day_pattern.captures(&sql_upper)?;
        let days_match = caps.get(1)?;
        let days: i32 = days_match.as_str().parse().ok()?;
        if days > 1 {
            return Some(format!(
                "Queries for future dates (>{} days) are not supported - no future data available",
                days
            ));
        }
        None
    }

    /// Semantic validation - check for meaningless queries (FIX #6)
    fn check_semantic_validity(&self, sql: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let sql_upper = sql.to_uppercase();
        
        // Check for predictions/forecasts
        if sql_upper.contains("PREDICTED") || sql_upper.contains("FORECAST") {
            if !sql_upper.contains("LAG") && !sql_upper.contains("LEAD") {
                warnings.push(
                    "Query mentions 'predicted' or 'forecast' but uses simple aggregation - this is NOT actual prediction".to_string()
                );
            }
        }
        
        // Check for ordering by ambiguous "best" criteria
        if sql_upper.contains("AVG(MID_PRICE)") && sql_upper.contains("ORDER BY") {
            warnings.push(
                "Ordering by average price may not represent 'best' tickers - consider liquidity/spread/volume".to_string()
            );
        }
        
        warnings
    }

    /// P0-FIX #1: Check CTE syntax for incomplete CTEs
    fn check_cte_syntax(&self, sql: &str) -> Option<String> {
        let sql_trimmed = sql.trim();
        
        // Check for incomplete CTE (has AS (...) but no WITH)
        if !sql_trimmed.to_uppercase().starts_with("WITH") && 
           !sql_trimmed.to_uppercase().starts_with("SELECT") {
            // SQL starts with something else (like just "ticker AS ...")
            if sql.contains(" AS (") || sql.contains("),") {
                return Some("Incomplete CTE detected - missing WITH keyword".to_string());
            }
        }
        
        // Check for valid WITH structure
        if sql_trimmed.to_uppercase().starts_with("WITH") {
            // Must have at least one CTE definition
            if !sql.contains(" AS (") {
                return Some("Invalid WITH clause - missing AS (...)".to_string());
            }
        }
        
        None
    }

    /// P0-FIX #2: Check for system table access
    fn check_system_tables(&self, sql: &str) -> Option<String> {
        let sql_lower = sql.to_lowercase();
        
        let forbidden_tables = [
            "information_schema",
            "pg_catalog",
            "sqlite_master",
            "sqlite_temp_master",
            "duckdb_",
            "sys.",
            "system.",
        ];
        
        for table in forbidden_tables {
            if sql_lower.contains(table) {
                return Some(format!(
                    "Access to system table/schema '{}' is not allowed. Only application tables permitted.",
                    table
                ));
            }
        }
        
        None
    }

    /// P1-FIX #3: Check for cartesian product
    fn check_cartesian_product(&self, sql: &str) -> Option<String> {
        let sql_upper = sql.to_uppercase();
        
        if sql_upper.contains("CROSS JOIN") || 
           (sql_upper.contains("JOIN") && !sql_upper.contains(" ON ") && !sql_upper.contains("USING")) {
            // Cartesian product detected
            let table_count = sql_upper.matches("FROM").count() + 
                             sql_upper.matches("JOIN").count();
            
            if table_count >= 2 {
                return Some(
                    "CROSS JOIN or JOIN without ON condition detected - may produce cartesian product. \
                    Add WHERE clause to limit results or use INNER JOIN with ON condition.".to_string()
                );
            }
        }
        
        None
    }

    /// P1-FIX #4: Check for synthetic row generation
    fn check_synthetic_rows(&self, sql: &str) -> Option<String> {
        let sql_upper = sql.to_uppercase();
        
        if sql_upper.contains("GENERATE_SERIES") {
            // Try to extract the range
            if let Some(start_pos) = sql_upper.find("GENERATE_SERIES") {
                let after = &sql[start_pos..];
                
                // Look for pattern: GENERATE_SERIES(start, end)
                if let Some(paren_start) = after.find('(') {
                    if let Some(paren_end) = after.find(')') {
                        let params = &after[paren_start+1..paren_end];
                        let parts: Vec<&str> = params.split(',').collect();
                        
                        if parts.len() >= 2 {
                            // Try to parse start and end
                            let start = parts[0].trim().parse::<i64>().ok();
                            let end = parts[1].trim().parse::<i64>().ok();
                            
                            if let (Some(s), Some(e)) = (start, end) {
                                let range = (e - s).abs();
                                if range > 100_000 {
                                    return Some(format!(
                                        "GENERATE_SERIES range ({} rows) exceeds maximum of 100,000. \
                                        Reduce range to prevent performance issues.",
                                        range
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            
            // If we can't parse, warn anyway
            return Some(
                "GENERATE_SERIES detected - ensure range is reasonable (max 100,000 rows)".to_string()
            );
        }
        
        None
    }

    /// DuckDB (and standard SQL): window functions (LAG, LEAD, AVG() OVER, etc.) are not allowed in WHERE or HAVING.
    /// They may only appear in SELECT or in a subquery/CTE. Detects this pattern so retry gets a clear error.
    fn check_window_in_where_having(&self, sql: &str) -> Option<String> {
        let sql_upper = sql.to_uppercase();
        let window_markers = ["LAG(", "LEAD(", " OVER "];
        let clause_end = [" GROUP BY ", " ORDER BY ", " LIMIT ", " HAVING ", " WHERE "];

        let main_select = if let Some(pos) = sql_upper.rfind(" SELECT ") {
            &sql_upper[pos..]
        } else {
            &sql_upper
        };

        for clause in [" WHERE ", " HAVING "] {
            if let Some(where_pos) = main_select.find(clause) {
                let after_clause = &main_select[where_pos + clause.len()..];
                let end = clause_end
                    .iter()
                    .filter_map(|c| after_clause.find(c))
                    .min()
                    .unwrap_or(after_clause.len());
                let clause_body = &after_clause[..end];
                for marker in &window_markers {
                    if clause_body.contains(marker) {
                        return Some(
                            "WHERE and HAVING cannot contain window functions (LAG, LEAD, OVER). \
                            Use them only in SELECT, or compute the value in a previous CTE and filter by that column."
                                .to_string(),
                        );
                    }
                }
            }
        }
        None
    }

    /// INTERVAL literal must be numeric (e.g. INTERVAL '60' SECOND). Reject placeholders like INTERVAL 'N' or INTERVAL 'T'.
    fn check_interval_placeholder(&self, sql: &str) -> Option<String> {
        use regex::Regex;
        let re = Regex::new(r"INTERVAL\s*'([^']*)'").ok()?;
        for cap in re.captures_iter(sql) {
            let value = cap.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            let is_numeric = !value.is_empty() && value.chars().all(|c| c.is_ascii_digit());
            if !is_numeric {
                return Some(
                    "INTERVAL requires a numeric literal (e.g. 60, 300). Do not use placeholders like N or T."
                        .to_string(),
                );
            }
        }
        None
    }

    fn check_ast_forbidden_nodes(&self, sql: &str) -> Option<String> {
        let dialect = GenericDialect {};
        let ast = match Parser::parse_sql(&dialect, sql) {
            Ok(ast) => ast,
            Err(_) => return None, // If it fails to parse, other checks might catch it or it will fail at DB execution
        };

        // Very basic AST traversal looking for TableFactor::Derived with lateral=true
        for stmt in ast {
            if let Statement::Query(query) = stmt {
                if let Some(err) = self.walk_query(&query) {
                    return Some(err);
                }
            }
        }
        None
    }

    fn walk_query(&self, query: &Query) -> Option<String> {
        if let SetExpr::Select(select) = query.body.as_ref() {
            if let Some(err) = self.walk_select(select) {
                return Some(err);
            }
        }
        // Also check CTEs
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                if let Some(err) = self.walk_query(&cte.query) {
                    return Some(err);
                }
            }
        }
        None
    }

    fn walk_select(&self, select: &Select) -> Option<String> {
        for table_with_joins in &select.from {
            if let Some(err) = self.walk_table_factor(&table_with_joins.relation) {
                return Some(err);
            }
            for join in &table_with_joins.joins {
                if let Some(err) = self.walk_table_factor(&join.relation) {
                    return Some(err);
                }
            }
        }
        None
    }

    fn walk_table_factor(&self, factor: &TableFactor) -> Option<String> {
        match factor {
            TableFactor::Derived { lateral, subquery, .. } => {
                if *lateral {
                    return Some("LATERAL joins are not supported in DuckDB. Use correlated subqueries or standard JOINs.".to_string());
                }
                if let Some(err) = self.walk_query(subquery) {
                    return Some(err);
                }
            }
            // Add other checks if needed
            _ => {}
        }
        None
    }

    /// Быстрая проверка — только структурные ограничения (один statement, SELECT).
    pub fn is_safe(&self, sql: &str) -> bool {
        let sql_upper = sql.to_uppercase();
        sql.matches(';').count() <= 1
            && sql_upper.trim().starts_with("SELECT")
    }

    /// В режиме Discovery: отклонять запросы с LIMIT по сырой большой таблице без агрегации.
    /// Вызывать только из discovery-контура, не из общего validate().
    pub fn check_discovery_no_raw_limit(&self, sql: &str) -> Option<String> {
        let sql_upper = sql.to_uppercase().replace('\n', " ");
        let sql_norm = sql_upper.trim();
        let has_limit = sql_norm.contains(" LIMIT ");
        let has_aggregation = sql_norm.contains("MIN(")
            || sql_norm.contains("MAX(")
            || sql_norm.contains("COUNT(")
            || sql_norm.contains("AVG(")
            || sql_norm.contains("SUM(");
        if !has_limit || has_aggregation {
            return None;
        }
        for &table in DISCOVERY_BIG_TABLES {
            let from_pattern = format!("FROM {}", table.to_uppercase());
            if sql_norm.contains(&from_pattern) {
                return Some(
                    "В режиме разведки используй агрегации (MIN, MAX, COUNT, …), не LIMIT по сырой таблице — иначе теряется контекст по миллионам записей.".to_string(),
                );
            }
        }
        None
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ValidationResult {
    pub is_valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub sanitized_sql: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use crate::models::{TableSchema, ColumnDef};

    fn create_test_schema() -> SchemaRegistry {
        let mut schema = SchemaRegistry::new();
        
        let mut columns = Vec::new();
        columns.push(ColumnDef {
            name: "ticker".to_string(),
            data_type: "VARCHAR".to_string(),
            nullable: true,
        });
        columns.push(ColumnDef {
            name: "mid_price".to_string(),
            data_type: "DOUBLE".to_string(),
            nullable: true,
        });
        
        let table = TableSchema {
            name: "market_data_metrics".to_string(),
            columns,
            row_count: 1000,
            sample_values: HashMap::new(),
        };
        
        schema.add_table(table);
        schema
    }

    #[test]
    fn test_ast_rejects_lateral() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        let sql = "SELECT * FROM market_data_metrics m, LATERAL (SELECT 1) AS l";
        let result = validator.validate(sql).unwrap();
        assert!(!result.is_valid, "LATERAL must be rejected");
        assert!(result.errors.iter().any(|e| e.contains("LATERAL")));
    }

    #[test]
    fn test_valid_select() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        
        let sql = "SELECT ticker, mid_price FROM market_data_metrics LIMIT 10";
        let result = validator.validate(sql).unwrap();
        
        assert!(result.is_valid);
        assert!(result.errors.is_empty());
    }

    #[test]
    fn test_dangerous_drop() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        
        let sql = "DROP TABLE market_data_metrics";
        let result = validator.validate(sql).unwrap();
        
        assert!(!result.is_valid);
        assert!(!result.errors.is_empty());
    }

    #[test]
    fn test_sql_injection() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);

        // Injection-pattern check removed; auditor handles semantic safety.
        // Query is structurally valid (single SELECT).
        let sql = "SELECT * FROM market_data_metrics WHERE ticker = '' OR '1'='1'";
        let result = validator.validate(sql).unwrap();

        assert!(result.is_valid, "Structurally valid SELECT; injection semantics delegated to auditor");
    }

    #[test]
    fn test_multiple_statements() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        
        let sql = "SELECT * FROM market_data_metrics; DROP TABLE users;";
        let result = validator.validate(sql).unwrap();
        
        assert!(!result.is_valid);
    }

    #[test]
    fn test_invalid_table() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        
        let sql = "SELECT * FROM nonexistent_table LIMIT 10";
        let result = validator.validate(sql).unwrap();
        
        // Валидный SQL, но с предупреждением о несуществующей таблице
        assert!(result.is_valid);
        assert!(!result.warnings.is_empty());
    }

    #[test]
    fn test_is_safe_quick_check() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        
        assert!(validator.is_safe("SELECT * FROM market_data_metrics"));
        assert!(!validator.is_safe("DELETE FROM market_data_metrics"));
        assert!(!validator.is_safe("DROP TABLE market_data_metrics"));
    }

    #[test]
    fn test_temporal_allows_future_returns_cte_name() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        let sql = "WITH future_returns AS (SELECT ticker, time FROM market_data_metrics WHERE time < '2026-03-01') SELECT * FROM future_returns LIMIT 10";
        let result = validator.validate(sql).unwrap();
        assert!(result.is_valid, "CTE named future_returns should not trigger future-data rejection: {:?}", result.errors);
    }

    #[test]
    fn test_window_in_where_rejected() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        let sql = "SELECT ticker, time, mid_price FROM market_data_metrics WHERE mid_price > LAG(mid_price) OVER (PARTITION BY ticker ORDER BY time)";
        let result = validator.validate(sql).unwrap();
        assert!(
            !result.is_valid,
            "Window function in WHERE should be rejected: {:?}",
            result.errors
        );
        assert!(
            result.errors.iter().any(|e| e.contains("WHERE") && e.contains("window")),
            "Expected window-in-WHERE error: {:?}",
            result.errors
        );
    }

    #[test]
    fn test_validate_with_cte_columns_rejects_unknown_alias() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        let mut cte_columns = HashMap::new();
        cte_columns.insert(
            "cte3".to_string(),
            vec!["ticker".to_string(), "avg_return".to_string()],
        );
        let sql = "WITH cte1 AS (SELECT ticker, mid_price FROM market_data_metrics), cte2 AS (SELECT * FROM cte1), cte3 AS (SELECT ticker, AVG(mid_price) AS avg_return FROM cte2 GROUP BY ticker) SELECT ticker, AVG(m.mid_price) FROM cte3 GROUP BY ticker";
        let result = validator.validate_with_cte_columns(sql, &cte_columns).unwrap();
        assert!(
            !result.is_valid,
            "Expected invalid: final SELECT uses alias m but FROM cte3 has no alias"
        );
        assert!(
            result.errors.iter().any(|e| e.contains("not found") || e.contains("not in schema")),
            "Expected error about table/column: {:?}",
            result.errors
        );
    }

    #[test]
    fn test_interval_placeholder_rejected() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        let sql = "SELECT * FROM market_data_metrics WHERE time >= CURRENT_TIMESTAMP - INTERVAL 'N' SECOND LIMIT 10";
        let result = validator.validate(sql).unwrap();
        assert!(!result.is_valid, "INTERVAL 'N' should be rejected: {:?}", result.errors);
        assert!(
            result.errors.iter().any(|e| e.contains("INTERVAL") && (e.contains("numeric") || e.contains("placeholder"))),
            "Expected INTERVAL placeholder error: {:?}",
            result.errors
        );
    }

    #[test]
    fn test_interval_numeric_literal_allowed() {
        let schema = create_test_schema();
        let validator = SQLValidator::new(schema);
        let sql = "SELECT * FROM market_data_metrics WHERE time >= CURRENT_TIMESTAMP - INTERVAL '60' SECOND LIMIT 10";
        let result = validator.validate(sql).unwrap();
        assert!(result.is_valid, "INTERVAL '60' should be allowed: {:?}", result.errors);
    }

    #[test]
    fn test_check_discovery_no_raw_limit_rejects_select_star_limit() {
        let schema = create_test_schema();
        let v = SQLValidator::new(schema);
        let sql = "SELECT * FROM market_data_metrics LIMIT 100";
        let err = v.check_discovery_no_raw_limit(sql);
        assert!(err.is_some());
        let msg = err.unwrap();
        assert!(msg.contains("агрегации") || msg.contains("LIMIT"));
    }

    #[test]
    fn test_check_discovery_no_raw_limit_accepts_aggregation() {
        let schema = create_test_schema();
        let v = SQLValidator::new(schema);
        let sql = "SELECT MIN(mid_price), MAX(mid_price) FROM market_data_metrics";
        let err = v.check_discovery_no_raw_limit(sql);
        assert!(err.is_none());
    }
}
