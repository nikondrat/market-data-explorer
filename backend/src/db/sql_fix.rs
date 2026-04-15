//! SQL normalization: qualify ambiguous column references in JOIN scopes.

use std::collections::{HashMap, HashSet};

use sqlparser::ast::{
    Expr, GroupByExpr, Ident, Query, Select, SelectItem, SetExpr, Statement, TableFactor,
};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use tracing::warn;

use crate::error::Result;
use crate::models::SchemaRegistry;

/// Qualifies ambiguous column names in JOIN scopes using schema (and CTE column inference).
/// Returns original SQL on parse failure (with warning logged).
pub fn fix_ambiguous_columns(sql: &str, schema: Option<&SchemaRegistry>) -> Result<String> {
    let schema = match schema {
        Some(s) => s,
        None => return Ok(sql.trim().to_string()),
    };

    let dialect = GenericDialect {};
    let statements = match Parser::parse_sql(&dialect, sql) {
        Ok(s) => s,
        Err(e) => {
            warn!("sql_fix: parse failed, returning original SQL: {}", e);
            return Ok(sql.trim().to_string());
        }
    };

    let mut stmt = match statements.as_slice() {
        [s] => match s {
            Statement::Query(_) => statements.into_iter().next().unwrap(),
            _ => return Ok(sql.trim().to_string()),
        },
        _ => return Ok(sql.trim().to_string()),
    };

    if let Statement::Query(ref mut query) = stmt {
        if let Some(ref mut with) = query.with {
            for cte in with.cte_tables.iter_mut() {
                process_query_body(cte.query.as_mut(), schema, &HashMap::new());
            }
        }
        process_query_body(query, schema, &HashMap::new());
    }

    Ok(format!("{}", stmt))
}

fn process_query_body(
    query: &mut Query,
    schema: &SchemaRegistry,
    cte_columns: &HashMap<String, Vec<String>>,
) {
    let body = match query.body.as_mut() {
        SetExpr::Select(sel) => sel,
        SetExpr::Query(q) => {
            if let Some(ref mut with) = q.with {
                for cte in with.cte_tables.iter_mut() {
                    process_query_body(cte.query.as_mut(), schema, cte_columns);
                }
            }
            process_query_body(q, schema, cte_columns);
            return;
        }
        _ => return,
    };

    let (ambiguous, first_alias_for_col) = collect_scope(body, schema, cte_columns);
    if ambiguous.is_empty() {
        return;
    }

    qualify_select(body, &ambiguous, &first_alias_for_col);
}

fn collect_scope(
    select: &Select,
    schema: &SchemaRegistry,
    cte_columns: &HashMap<String, Vec<String>>,
) -> (HashSet<String>, HashMap<String, String>) {
    let mut alias_to_columns: Vec<(String, Vec<String>)> = Vec::new();

    for twj in &select.from {
        collect_relation_columns(&twj.relation, schema, cte_columns, &mut alias_to_columns);
        for join in &twj.joins {
            collect_relation_columns(&join.relation, schema, cte_columns, &mut alias_to_columns);
        }
    }

    let mut col_to_count: HashMap<String, usize> = HashMap::new();
    for (_, cols) in &alias_to_columns {
        for c in cols {
            *col_to_count.entry(c.clone()).or_insert(0) += 1;
        }
    }
    let ambiguous: HashSet<String> = col_to_count
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(c, _)| c)
        .collect();

    let mut first_alias_for_col: HashMap<String, String> = HashMap::new();
    for (alias, cols) in &alias_to_columns {
        for c in cols {
            if ambiguous.contains(c) && !first_alias_for_col.contains_key(c) {
                first_alias_for_col.insert(c.clone(), alias.clone());
            }
        }
    }

    (ambiguous, first_alias_for_col)
}

fn collect_relation_columns(
    relation: &TableFactor,
    schema: &SchemaRegistry,
    cte_columns: &HashMap<String, Vec<String>>,
    out: &mut Vec<(String, Vec<String>)>,
) {
    match relation {
        TableFactor::Table {
            name,
            alias,
            args: _,
            with_hints: _,
            version: _,
            partitions: _,
        } => {
            let table_name = name.0.last().map(|i| i.value.as_str()).unwrap_or("");
            let alias_str = alias
                .as_ref()
                .map(|a| a.name.value.clone())
                .or_else(|| name.0.last().map(|i| i.value.clone()))
                .unwrap_or_else(|| table_name.to_string());
            let columns = schema
                .get_table(table_name)
                .map(|t| t.columns.iter().map(|c| c.name.clone()).collect())
                .or_else(|| cte_columns.get(table_name).cloned())
                .unwrap_or_default();
            out.push((alias_str, columns));
        }
        TableFactor::Derived {
            lateral: _,
            subquery,
            alias,
        } => {
            let alias_str = alias
                .as_ref()
                .map(|a| a.name.value.clone())
                .unwrap_or_default();
            let columns = select_projection_column_names(subquery);
            if !alias_str.is_empty() {
                out.push((alias_str, columns));
            }
        }
        _ => {}
    }
}

fn select_projection_column_names(query: &Query) -> Vec<String> {
    let select = match query.body.as_ref() {
        SetExpr::Select(s) => s,
        _ => return Vec::new(),
    };
    let mut names = Vec::new();
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(Expr::Identifier(ident)) => {
                names.push(ident.value.clone());
            }
            SelectItem::ExprWithAlias { alias, .. } => {
                names.push(alias.value.clone());
            }
            SelectItem::QualifiedWildcard(prefix, _) => {
                let col = prefix.0.last().map(|i| i.value.clone()).unwrap_or_default();
                if !col.is_empty() {
                    names.push(col);
                }
            }
            _ => {}
        }
    }
    names
}

fn qualify_select(
    select: &mut Select,
    ambiguous: &HashSet<String>,
    first_alias_for_col: &HashMap<String, String>,
) {
    for item in select.projection.iter_mut() {
        match item {
            SelectItem::UnnamedExpr(expr) => qualify_expr(expr, ambiguous, first_alias_for_col),
            SelectItem::ExprWithAlias { expr, .. } => {
                qualify_expr(expr, ambiguous, first_alias_for_col)
            }
            _ => {}
        }
    }
    if let Some(ref mut expr) = select.selection {
        qualify_expr(expr, ambiguous, first_alias_for_col);
    }
    match &mut select.group_by {
        GroupByExpr::Expressions(exprs) => {
            for e in exprs.iter_mut() {
                qualify_expr(e, ambiguous, first_alias_for_col);
            }
        }
        _ => {}
    }
    if let Some(ref mut expr) = select.having {
        qualify_expr(expr, ambiguous, first_alias_for_col);
    }
}

fn qualify_expr(
    expr: &mut Expr,
    ambiguous: &HashSet<String>,
    first_alias_for_col: &HashMap<String, String>,
) {
    match expr {
        Expr::Identifier(ident) => {
            if ambiguous.contains(&ident.value) {
                if let Some(alias) = first_alias_for_col.get(&ident.value) {
                    let alias_ident = Ident::new(alias.clone());
                    *expr = Expr::CompoundIdentifier(vec![alias_ident, ident.clone()]);
                }
            }
        }
        Expr::BinaryOp { left, op: _, right } => {
            qualify_expr(left, ambiguous, first_alias_for_col);
            qualify_expr(right, ambiguous, first_alias_for_col);
        }
        Expr::UnaryOp { op: _, expr: e } => qualify_expr(e, ambiguous, first_alias_for_col),
        Expr::Nested(e) => qualify_expr(e, ambiguous, first_alias_for_col),
        Expr::Function(f) => {
            for arg in f.args.iter_mut() {
                if let sqlparser::ast::FunctionArg::Unnamed(
                    sqlparser::ast::FunctionArgExpr::Expr(e),
                ) = arg
                {
                    qualify_expr(e, ambiguous, first_alias_for_col);
                }
            }
        }
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            if let Some(op) = operand {
                qualify_expr(op, ambiguous, first_alias_for_col);
            }
            for (c, r) in conditions.iter_mut().zip(results.iter_mut()) {
                qualify_expr(c, ambiguous, first_alias_for_col);
                qualify_expr(r, ambiguous, first_alias_for_col);
            }
            if let Some(else_e) = else_result {
                qualify_expr(else_e, ambiguous, first_alias_for_col);
            }
        }
        Expr::Between {
            expr: e,
            low,
            high,
            negated: _,
        } => {
            qualify_expr(e, ambiguous, first_alias_for_col);
            qualify_expr(low, ambiguous, first_alias_for_col);
            qualify_expr(high, ambiguous, first_alias_for_col);
        }
        Expr::Like {
            expr: e,
            pattern,
            negated: _,
            escape_char: _,
        } => {
            qualify_expr(e, ambiguous, first_alias_for_col);
            qualify_expr(pattern, ambiguous, first_alias_for_col);
        }
        Expr::ILike {
            expr: e,
            pattern,
            negated: _,
            escape_char: _,
        } => {
            qualify_expr(e, ambiguous, first_alias_for_col);
            qualify_expr(pattern, ambiguous, first_alias_for_col);
        }
        Expr::InList { expr: e, list, .. } => {
            qualify_expr(e, ambiguous, first_alias_for_col);
            for item in list.iter_mut() {
                qualify_expr(item, ambiguous, first_alias_for_col);
            }
        }
        Expr::InSubquery { expr: e, .. } => {
            qualify_expr(e, ambiguous, first_alias_for_col);
        }
        Expr::Cast { expr: e, .. }
        | Expr::TryCast { expr: e, .. }
        | Expr::SafeCast { expr: e, .. } => qualify_expr(e, ambiguous, first_alias_for_col),
        Expr::Extract { expr: e, .. } => qualify_expr(e, ambiguous, first_alias_for_col),
        Expr::Trim { expr: e, .. } => qualify_expr(e, ambiguous, first_alias_for_col),
        Expr::Substring {
            expr: e,
            substring_from: from,
            substring_for: for_,
            special: _,
        } => {
            qualify_expr(e, ambiguous, first_alias_for_col);
            if let Some(f) = from {
                qualify_expr(f, ambiguous, first_alias_for_col);
            }
            if let Some(f) = for_ {
                qualify_expr(f, ambiguous, first_alias_for_col);
            }
        }
        Expr::IsNull(ast)
        | Expr::IsNotNull(ast)
        | Expr::IsTrue(ast)
        | Expr::IsNotTrue(ast)
        | Expr::IsFalse(ast)
        | Expr::IsNotFalse(ast)
        | Expr::IsUnknown(ast)
        | Expr::IsNotUnknown(ast) => qualify_expr(ast, ambiguous, first_alias_for_col),
        Expr::Position { expr: e, r#in: i } => {
            qualify_expr(e, ambiguous, first_alias_for_col);
            qualify_expr(i, ambiguous, first_alias_for_col);
        }
        Expr::Collate { expr: e, .. } => qualify_expr(e, ambiguous, first_alias_for_col),
        Expr::AtTimeZone { timestamp, .. } => {
            qualify_expr(timestamp, ambiguous, first_alias_for_col);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ColumnDef, TableSchema};

    fn minimal_schema() -> SchemaRegistry {
        let mut s = SchemaRegistry::new();
        s.add_table(TableSchema {
            name: "market_data_metrics".into(),
            columns: vec![
                ColumnDef {
                    name: "ticker".into(),
                    data_type: "VARCHAR".into(),
                    nullable: true,
                },
                ColumnDef {
                    name: "time".into(),
                    data_type: "TIMESTAMP".into(),
                    nullable: true,
                },
                ColumnDef {
                    name: "mid_price".into(),
                    data_type: "DOUBLE".into(),
                    nullable: true,
                },
            ],
            row_count: 0,
            sample_values: Default::default(),
        });
        s.add_table(TableSchema {
            name: "market_data".into(),
            columns: vec![
                ColumnDef {
                    name: "ticker".into(),
                    data_type: "VARCHAR".into(),
                    nullable: true,
                },
                ColumnDef {
                    name: "time".into(),
                    data_type: "TIMESTAMP".into(),
                    nullable: true,
                },
                ColumnDef {
                    name: "msg_type".into(),
                    data_type: "VARCHAR".into(),
                    nullable: true,
                },
            ],
            row_count: 0,
            sample_values: Default::default(),
        });
        s
    }

    #[test]
    fn test_fix_ambiguous_ticker_in_cte_with_join() {
        let sql = "WITH minute_buckets AS (
  SELECT ticker, date_trunc('minute', time) AS minute, FIRST(mid_price) AS mid_price
  FROM market_data_metrics m
  LEFT JOIN market_data d ON m.ticker = d.ticker AND date_trunc('minute', m.time) = date_trunc('minute', d.time)
  WHERE time >= '2026-02-17' AND time <= '2026-03-03'
  GROUP BY ticker, date_trunc('minute', time)
)
SELECT ticker, minute, mid_price FROM minute_buckets LIMIT 10";
        let schema = minimal_schema();
        let out = fix_ambiguous_columns(sql, Some(&schema)).unwrap();
        assert!(
            out.contains("SELECT m.ticker") || out.contains(", m.ticker,"),
            "expected m.ticker in CTE SELECT: {}",
            out
        );
        assert!(
            out.contains("GROUP BY m.ticker") || out.contains("GROUP BY m.ticker,"),
            "expected m.ticker in GROUP BY: {}",
            out
        );
    }

    #[test]
    fn test_no_join_no_change() {
        let sql = "SELECT ticker, time, mid_price FROM market_data_metrics WHERE time >= '2026-01-01' LIMIT 10";
        let schema = minimal_schema();
        let out = fix_ambiguous_columns(sql, Some(&schema)).unwrap();
        assert_eq!(out.trim(), sql.trim(), "no JOIN should leave SQL unchanged");
    }

    #[test]
    fn test_parse_failure_returns_original() {
        let sql = "SELECT FROM broken";
        let schema = minimal_schema();
        let out = fix_ambiguous_columns(sql, Some(&schema)).unwrap();
        assert!(out.contains("SELECT FROM broken") || out.contains("broken"), "parse failure should return original: {}", out);
    }

    #[test]
    fn test_already_qualified_no_double_qualification() {
        let sql = "SELECT m.ticker, d.time FROM market_data_metrics m JOIN market_data d ON m.ticker = d.ticker LIMIT 10";
        let schema = minimal_schema();
        let out = fix_ambiguous_columns(sql, Some(&schema)).unwrap();
        assert!(out.contains("m.ticker") && out.contains("d.time"), "already qualified should remain: {}", out);
        assert!(!out.contains("m.m.ticker") && !out.contains("d.d.time"), "no double qualification: {}", out);
    }
}
