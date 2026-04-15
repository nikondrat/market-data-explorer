//! AST-based SQL validation before execution.

use std::collections::HashSet;

use sqlparser::ast::{
    Expr, FunctionArg, FunctionArgExpr, GroupByExpr, Query, Select, SelectItem, SetExpr, Statement,
};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum ValidationError {
    #[error("Window function {function} not allowed in {location}")]
    WindowFunctionInWhere { location: String, function: String },

    #[error("Window function {function} mixed with GROUP BY in same SELECT — split into two CTEs")]
    WindowWithGroupBy { function: String },

    #[error("Aggregate functions without GROUP BY: {aggregates:?}")]
    AggregateWithoutGroupBy { aggregates: Vec<String> },

    #[error("Columns not in GROUP BY: {columns:?}")]
    UngroupedColumns { columns: Vec<String> },

    #[error("SQL parse error: {0}")]
    ParseError(String),
}

pub struct SqlValidator;

impl SqlValidator {
    pub fn new() -> Self {
        Self
    }

    pub fn validate_ast(&self, sql: &str) -> Result<(), ValidationError> {
        let dialect = GenericDialect {};
        let statements =
            Parser::parse_sql(&dialect, sql).map_err(|e| ValidationError::ParseError(e.to_string()))?;

        for statement in &statements {
            self.validate_statement(statement)?;
        }

        Ok(())
    }

    fn validate_statement(&self, statement: &Statement) -> Result<(), ValidationError> {
        if let Statement::Query(query) = statement {
            self.validate_query(query)?;
        }
        Ok(())
    }

    fn validate_query(&self, query: &Query) -> Result<(), ValidationError> {
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                self.validate_query(&cte.query)?;
            }
        }
        self.validate_set_expr(query.body.as_ref())
    }

    fn validate_set_expr(&self, set_expr: &SetExpr) -> Result<(), ValidationError> {
        match set_expr {
            SetExpr::Select(select) => self.validate_select(select),
            SetExpr::Query(query) => self.validate_query(query),
            SetExpr::SetOperation { left, right, .. } => {
                self.validate_set_expr(left)?;
                self.validate_set_expr(right)
            }
            _ => Ok(()),
        }
    }

    fn validate_select(&self, select: &Select) -> Result<(), ValidationError> {
        if let Some(where_expr) = &select.selection {
            if let Some(function) = first_window_function_name(where_expr) {
                return Err(ValidationError::WindowFunctionInWhere {
                    location: "WHERE".to_string(),
                    function,
                });
            }
        }

        if let Some(having_expr) = &select.having {
            if let Some(function) = first_window_function_name(having_expr) {
                return Err(ValidationError::WindowFunctionInWhere {
                    location: "HAVING".to_string(),
                    function,
                });
            }
        }

        validate_group_by_window_mix(select)?;
        validate_group_by_usage(select)
    }
}

/// Detect SELECT that mixes GROUP BY with window functions — invalid in DuckDB/SQL.
fn validate_group_by_window_mix(select: &Select) -> Result<(), ValidationError> {
    let has_group_by = matches!(&select.group_by, GroupByExpr::Expressions(exprs) if !exprs.is_empty());
    if !has_group_by {
        return Ok(());
    }

    for item in &select.projection {
        let expr = match item {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        if let Some(function) = first_window_function_name(expr) {
            return Err(ValidationError::WindowWithGroupBy { function });
        }
    }

    Ok(())
}

fn validate_group_by_usage(select: &Select) -> Result<(), ValidationError> {
    let has_aggregate = select.projection.iter().any(|item| match item {
        SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
            contains_aggregate_function(expr)
        }
        _ => false,
    });

    if !has_aggregate {
        return Ok(());
    }

    let has_group_by = matches!(&select.group_by, GroupByExpr::Expressions(exprs) if !exprs.is_empty());
    if has_group_by {
        return Ok(());
    }

    let mut selected_columns = Vec::new();
    for item in &select.projection {
        let expr = match item {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        if contains_aggregate_function(expr) {
            continue;
        }
        collect_column_names(expr, &mut selected_columns);
    }

    let mut missing = Vec::new();
    let mut seen = HashSet::new();
    for col in selected_columns {
        let lower = col.to_lowercase();
        if seen.contains(&lower) {
            continue;
        }
        seen.insert(lower);
        missing.push(col);
    }

    if !missing.is_empty() {
        return Err(ValidationError::UngroupedColumns { columns: missing });
    }

    Ok(())
}

fn first_window_function_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Function(func) => {
            if func.over.is_some() {
                return Some(func.name.to_string().to_uppercase());
            }
            for arg in &func.args {
                match arg {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(inner)) => {
                        if let Some(name) = first_window_function_name(inner) {
                            return Some(name);
                        }
                    }
                    FunctionArg::Named { arg, .. } => {
                        if let FunctionArgExpr::Expr(inner) = arg {
                            if let Some(name) = first_window_function_name(inner) {
                                return Some(name);
                            }
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        Expr::BinaryOp { left, right, .. } => {
            first_window_function_name(left).or_else(|| first_window_function_name(right))
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Nested(expr)
        | Expr::Cast { expr, .. }
        | Expr::TryCast { expr, .. }
        | Expr::SafeCast { expr, .. }
        | Expr::AtTimeZone { timestamp: expr, .. } => first_window_function_name(expr),
        Expr::Between {
            expr, low, high, ..
        } => first_window_function_name(expr)
            .or_else(|| first_window_function_name(low))
            .or_else(|| first_window_function_name(high)),
        Expr::InList { expr, list, .. } => first_window_function_name(expr).or_else(|| {
            for item in list {
                if let Some(name) = first_window_function_name(item) {
                    return Some(name);
                }
            }
            None
        }),
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            if let Some(op) = operand {
                if let Some(name) = first_window_function_name(op) {
                    return Some(name);
                }
            }
            for cond in conditions {
                if let Some(name) = first_window_function_name(cond) {
                    return Some(name);
                }
            }
            for result in results {
                if let Some(name) = first_window_function_name(result) {
                    return Some(name);
                }
            }
            if let Some(other) = else_result {
                if let Some(name) = first_window_function_name(other) {
                    return Some(name);
                }
            }
            None
        }
        _ => None,
    }
}

fn contains_aggregate_function(expr: &Expr) -> bool {
    match expr {
        Expr::Function(func) => {
            if func.over.is_none() && is_aggregate_name(&func.name.to_string()) {
                return true;
            }
            for arg in &func.args {
                match arg {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(inner)) => {
                        if contains_aggregate_function(inner) {
                            return true;
                        }
                    }
                    FunctionArg::Named { arg, .. } => {
                        if let FunctionArgExpr::Expr(inner) = arg {
                            if contains_aggregate_function(inner) {
                                return true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            false
        }
        Expr::BinaryOp { left, right, .. } => {
            contains_aggregate_function(left) || contains_aggregate_function(right)
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Nested(expr)
        | Expr::Cast { expr, .. }
        | Expr::TryCast { expr, .. }
        | Expr::SafeCast { expr, .. }
        | Expr::AtTimeZone { timestamp: expr, .. } => contains_aggregate_function(expr),
        Expr::Between {
            expr, low, high, ..
        } => {
            contains_aggregate_function(expr)
                || contains_aggregate_function(low)
                || contains_aggregate_function(high)
        }
        Expr::InList { expr, list, .. } => {
            contains_aggregate_function(expr) || list.iter().any(contains_aggregate_function)
        }
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            operand.as_ref().is_some_and(|op| contains_aggregate_function(op))
                || conditions.iter().any(contains_aggregate_function)
                || results.iter().any(contains_aggregate_function)
                || else_result
                    .as_ref()
                    .is_some_and(|other| contains_aggregate_function(other))
        }
        _ => false,
    }
}

fn collect_column_names(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Identifier(ident) => out.push(ident.value.clone()),
        Expr::CompoundIdentifier(parts) => {
            if let Some(last) = parts.last() {
                out.push(last.value.clone());
            }
        }
        Expr::Function(func) => {
            // If expression is pure aggregate, do not force args into GROUP BY.
            if func.over.is_none() && is_aggregate_name(&func.name.to_string()) {
                return;
            }
            for arg in &func.args {
                match arg {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(inner)) => {
                        collect_column_names(inner, out);
                    }
                    FunctionArg::Named { arg, .. } => {
                        if let FunctionArgExpr::Expr(inner) = arg {
                            collect_column_names(inner, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_column_names(left, out);
            collect_column_names(right, out);
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Nested(expr)
        | Expr::Cast { expr, .. }
        | Expr::TryCast { expr, .. }
        | Expr::SafeCast { expr, .. }
        | Expr::AtTimeZone { timestamp: expr, .. } => collect_column_names(expr, out),
        Expr::Between {
            expr, low, high, ..
        } => {
            collect_column_names(expr, out);
            collect_column_names(low, out);
            collect_column_names(high, out);
        }
        Expr::InList { expr, list, .. } => {
            collect_column_names(expr, out);
            for item in list {
                collect_column_names(item, out);
            }
        }
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            if let Some(op) = operand {
                collect_column_names(op, out);
            }
            for cond in conditions {
                collect_column_names(cond, out);
            }
            for result in results {
                collect_column_names(result, out);
            }
            if let Some(other) = else_result {
                collect_column_names(other, out);
            }
        }
        _ => {}
    }
}

fn is_aggregate_name(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "COUNT"
            | "SUM"
            | "AVG"
            | "MIN"
            | "MAX"
            | "FIRST"
            | "LAST"
            | "STDDEV"
            | "STDDEV_POP"
            | "STDDEV_SAMP"
            | "VAR_POP"
            | "VAR_SAMP"
            | "VARIANCE"
            | "MEDIAN"
            | "APPROX_COUNT_DISTINCT"
            | "STRING_AGG"
            | "ARRAY_AGG"
            | "LIST"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validator_creation() {
        let validator = SqlValidator::new();
        assert!(validator.validate_ast("SELECT 1").is_ok());
    }

    #[test]
    fn test_reject_window_in_where() {
        let validator = SqlValidator::new();
        let sql = "SELECT * FROM t WHERE LAG(price) OVER (ORDER BY time) > 100";
        let result = validator.validate_ast(sql);
        assert!(result.is_err());
        match result.expect_err("expected error") {
            ValidationError::WindowFunctionInWhere { location, function } => {
                assert_eq!(location, "WHERE");
                assert_eq!(function, "LAG");
            }
            other => panic!("Wrong error type: {other:?}"),
        }
    }

    #[test]
    fn test_allow_window_in_select() {
        let validator = SqlValidator::new();
        let sql = "SELECT LAG(price) OVER (ORDER BY time) AS prev FROM t";
        assert!(validator.validate_ast(sql).is_ok());
    }

    #[test]
    fn test_reject_aggregate_without_groupby() {
        let validator = SqlValidator::new();
        let sql = "SELECT ticker, COUNT(*) FROM market_data_metrics";
        let result = validator.validate_ast(sql);
        assert!(result.is_err());
        match result.expect_err("expected error") {
            ValidationError::UngroupedColumns { columns } => {
                assert!(columns.contains(&"ticker".to_string()));
            }
            other => panic!("Wrong error type: {other:?}"),
        }
    }

    #[test]
    fn test_allow_proper_groupby() {
        let validator = SqlValidator::new();
        let sql = "SELECT ticker, COUNT(*) FROM market_data_metrics GROUP BY ticker";
        assert!(validator.validate_ast(sql).is_ok());
    }

    #[test]
    fn test_allow_window_without_groupby() {
        let validator = SqlValidator::new();
        let sql = "SELECT ticker, LAG(price) OVER (ORDER BY time) FROM t";
        assert!(validator.validate_ast(sql).is_ok());
    }

    #[test]
    fn test_reject_window_mixed_with_group_by() {
        let validator = SqlValidator::new();
        let sql = r#"SELECT ticker, date_trunc('minute', time) AS minute,
            FIRST(mid_price) OVER (PARTITION BY ticker ORDER BY time ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS open_price,
            AVG(spread_bps) AS avg_spread_bps
            FROM market_data_metrics
            GROUP BY ticker, date_trunc('minute', time)"#;
        let result = validator.validate_ast(sql);
        assert!(result.is_err());
        match result.expect_err("expected error") {
            ValidationError::WindowWithGroupBy { function } => {
                assert_eq!(function, "FIRST");
            }
            other => panic!("Wrong error type: {other:?}"),
        }
    }

    #[test]
    fn test_allow_first_aggregate_with_group_by() {
        let validator = SqlValidator::new();
        let sql = "SELECT ticker, date_trunc('minute', time) AS minute, FIRST(mid_price) AS open_price, AVG(spread_bps) AS avg_spread_bps FROM market_data_metrics GROUP BY ticker, date_trunc('minute', time)";
        assert!(validator.validate_ast(sql).is_ok());
    }
}