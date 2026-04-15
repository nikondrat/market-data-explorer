//! Column reference validation: ensure all column refs in SQL resolve to schema or CTE columns.
//! Used by iterative SQL pipeline (approach C) to reject unknown columns before execution.

use std::collections::HashMap;
use sqlparser::ast::{Expr, Query, Select, SelectItem, SetExpr, TableFactor};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

use crate::models::SchemaRegistry;

/// Collect (table/alias, column_name) from an expression. Qualified: Some(alias), col; unqualified: None, col.
fn collect_refs_from_expr(expr: &Expr, out: &mut Vec<(Option<String>, String)>) {
    match expr {
        Expr::Identifier(ident) => {
            out.push((None, ident.value.clone()));
        }
        Expr::CompoundIdentifier(parts) => {
            if parts.len() >= 2 {
                let table = parts[0].value.clone();
                let col = parts.last().map(|i| i.value.clone()).unwrap_or_default();
                if !col.is_empty() {
                    out.push((Some(table), col));
                }
            } else if let Some(first) = parts.first() {
                out.push((None, first.value.clone()));
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_refs_from_expr(left, out);
            collect_refs_from_expr(right, out);
        }
        Expr::UnaryOp { expr: e, .. } => collect_refs_from_expr(e, out),
        Expr::Nested(e) => collect_refs_from_expr(e, out),
        Expr::Function(f) => {
            for arg in &f.args {
                if let sqlparser::ast::FunctionArg::Unnamed(
                    sqlparser::ast::FunctionArgExpr::Expr(e),
                ) = arg
                {
                    collect_refs_from_expr(e, out);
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
                collect_refs_from_expr(op, out);
            }
            for (c, r) in conditions.iter().zip(results.iter()) {
                collect_refs_from_expr(c, out);
                collect_refs_from_expr(r, out);
            }
            if let Some(else_e) = else_result {
                collect_refs_from_expr(else_e, out);
            }
        }
        Expr::Between { expr: e, low, high, .. } => {
            collect_refs_from_expr(e, out);
            collect_refs_from_expr(low, out);
            collect_refs_from_expr(high, out);
        }
        Expr::Like { expr: e, pattern, .. } | Expr::ILike { expr: e, pattern, .. } => {
            collect_refs_from_expr(e, out);
            collect_refs_from_expr(pattern, out);
        }
        Expr::InList { expr: e, list, .. } => {
            collect_refs_from_expr(e, out);
            for item in list {
                collect_refs_from_expr(item, out);
            }
        }
        Expr::InSubquery { expr: e, .. } => collect_refs_from_expr(e, out),
        Expr::Cast { expr: e, .. }
        | Expr::TryCast { expr: e, .. }
        | Expr::SafeCast { expr: e, .. }
        | Expr::Extract { expr: e, .. }
        | Expr::Trim { expr: e, .. }
        | Expr::Collate { expr: e, .. }
        | Expr::AtTimeZone { timestamp: e, .. } => collect_refs_from_expr(e, out),
        Expr::Substring {
            expr: e,
            substring_from: from,
            substring_for: for_,
            ..
        } => {
            collect_refs_from_expr(e, out);
            if let Some(f) = from {
                collect_refs_from_expr(f, out);
            }
            if let Some(f) = for_ {
                collect_refs_from_expr(f, out);
            }
        }
        Expr::IsNull(e)
        | Expr::IsNotNull(e)
        | Expr::IsTrue(e)
        | Expr::IsNotTrue(e)
        | Expr::IsFalse(e)
        | Expr::IsNotFalse(e)
        | Expr::IsUnknown(e)
        | Expr::IsNotUnknown(e) => collect_refs_from_expr(e, out),
        Expr::Position { expr: e, r#in: i } => {
            collect_refs_from_expr(e, out);
            collect_refs_from_expr(i, out);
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
            SelectItem::UnnamedExpr(Expr::Identifier(ident)) => names.push(ident.value.clone()),
            SelectItem::ExprWithAlias { alias, .. } => names.push(alias.value.clone()),
            SelectItem::QualifiedWildcard(prefix, _) => {
                if let Some(col) = prefix.0.last() {
                    names.push(col.value.clone());
                }
            }
            _ => {}
        }
    }
    names
}

/// Build scope: alias/table_name -> list of column names (from schema or cte_columns).
/// Also track which keys are base tables (from schema) for strict column checking.
fn build_scope_from_from(
    select: &Select,
    schema: &SchemaRegistry,
    cte_columns: &HashMap<String, Vec<String>>,
) -> (HashMap<String, Vec<String>>, std::collections::HashSet<String>) {
    let mut scope = HashMap::new();
    let mut base_table_aliases = std::collections::HashSet::new();
    for twj in &select.from {
        collect_relation_columns(
            &twj.relation,
            schema,
            cte_columns,
            &mut scope,
            &mut base_table_aliases,
        );
        for join in &twj.joins {
            collect_relation_columns(
                &join.relation,
                schema,
                cte_columns,
                &mut scope,
                &mut base_table_aliases,
            );
        }
    }
    (scope, base_table_aliases)
}

fn collect_relation_columns(
    relation: &TableFactor,
    schema: &SchemaRegistry,
    cte_columns: &HashMap<String, Vec<String>>,
    scope: &mut HashMap<String, Vec<String>>,
    base_table_aliases: &mut std::collections::HashSet<String>,
) {
    match relation {
        TableFactor::Table {
            name,
            alias,
            ..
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
            if schema.get_table(table_name).is_some() {
                base_table_aliases.insert(alias_str.clone());
            }
            scope.insert(alias_str, columns);
        }
        TableFactor::Derived {
            subquery,
            alias,
            ..
        } => {
            let alias_str = alias
                .as_ref()
                .map(|a| a.name.value.clone())
                .unwrap_or_default();
            let columns = select_projection_column_names(subquery);
            if !alias_str.is_empty() {
                scope.insert(alias_str, columns);
            }
        }
        _ => {}
    }
}

/// Validate that all column references in the main SELECT resolve to schema or CTE columns.
/// Returns a list of error messages; empty if valid.
pub fn check_column_references(
    sql: &str,
    schema: &SchemaRegistry,
    cte_columns: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let dialect = GenericDialect {};
    let statements = match Parser::parse_sql(&dialect, sql) {
        Ok(s) => s,
        Err(_) => return vec![], // parse error: let main validator handle it
    };
    let query = match statements.as_slice() {
        [sqlparser::ast::Statement::Query(q)] => q,
        _ => return vec![],
    };

    // Resolve CTE names to columns for main query scope (from WITH)
    let mut with_cte_columns = HashMap::new();
    if let Some(ref with) = query.with {
        for cte in &with.cte_tables {
            let cte_name = cte.alias.name.value.clone();
            let cols = cte_columns
                .get(&cte_name)
                .cloned()
                .unwrap_or_else(|| select_projection_column_names(&cte.query));
            with_cte_columns.insert(cte_name, cols);
        }
    }

    let select = match query.body.as_ref() {
        SetExpr::Select(s) => s,
        _ => return vec![],
    };

    let (scope, base_table_aliases) =
        build_scope_from_from(select, schema, &with_cte_columns);
    let mut refs = Vec::new();
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(expr) => collect_refs_from_expr(expr, &mut refs),
            SelectItem::ExprWithAlias { expr, .. } => collect_refs_from_expr(expr, &mut refs),
            _ => {}
        }
    }
    if let Some(ref expr) = select.selection {
        collect_refs_from_expr(expr, &mut refs);
    }
    if let sqlparser::ast::GroupByExpr::Expressions(exprs) = &select.group_by {
        for e in exprs {
            collect_refs_from_expr(e, &mut refs);
        }
    }
    if let Some(ref expr) = select.having {
        collect_refs_from_expr(expr, &mut refs);
    }

    let mut errors = Vec::new();
    let candidates: Vec<String> = scope.keys().cloned().collect();
    for (table_opt, col) in refs {
        if col.is_empty() {
            continue;
        }
        if let Some(table) = table_opt {
            match scope.get(&table) {
                Some(cols) => {
                    // Strict column check only for base tables; CTE column lists may be incomplete (e.g. SELECT m.*)
                    if base_table_aliases.contains(&table)
                        && !cols.iter().any(|c| c.eq_ignore_ascii_case(&col))
                    {
                        errors.push(format!(
                            "Column \"{}\" is not in schema (table/alias \"{}\"). Use only columns from the schema.",
                            col, table
                        ));
                    }
                }
                None => {
                    errors.push(format!(
                        "Referenced table/alias \"{}\" not found. Candidate tables: {}.",
                        table,
                        candidates.join(", ")
                    ));
                }
            }
        } else {
            let found = scope
                .values()
                .any(|cols| cols.iter().any(|c| c.eq_ignore_ascii_case(&col)));
            if !found {
                // Only error for unqualified if we have at least one base table in scope (avoid false positives on CTE-only queries)
                if !base_table_aliases.is_empty() {
                    errors.push(format!(
                        "Column \"{}\" is not in schema. Use only columns from the schema.",
                        col
                    ));
                }
            }
        }
    }
    errors
}
