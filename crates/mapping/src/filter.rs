use std::collections::HashSet;

use sqlparser::ast::{Expr, InTarget};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::Token;

use crate::error::MappingError;

pub fn validate_static_filter(
    table: &str,
    field: &str,
    expression: &str,
    columns: &HashSet<String>,
) -> Result<(), MappingError> {
    let dialect = GenericDialect {};
    let mut parser = Parser::new(&dialect)
        .try_with_sql(expression)
        .map_err(|e| {
            MappingError::validation(format!("table {table}: {field} parse error: {e}"))
        })?;
    let expr = parser.parse_expr().map_err(|e| {
        MappingError::validation(format!(
            "table {table}: {field} is not a boolean expression: {e}"
        ))
    })?;
    if parser.peek_token().token != Token::EOF {
        return Err(MappingError::validation(format!(
            "table {table}: {field} must be a single boolean expression"
        )));
    }
    let mut ids = Vec::new();
    collect_idents(&expr, table, field, &mut ids)?;
    for name in ids {
        if !columns.contains(&name) {
            return Err(MappingError::validation(format!(
                "table {table}: {field} identifier {name} is not a table column"
            )));
        }
    }
    Ok(())
}

fn collect_idents(
    expr: &Expr,
    table: &str,
    field: &str,
    out: &mut Vec<String>,
) -> Result<(), MappingError> {
    match expr {
        Expr::Identifier(ident) => out.push(ident.value.clone()),
        Expr::CompoundIdentifier(parts) => {
            if let Some(last) = parts.last() {
                out.push(last.value.clone());
            }
        }
        Expr::Nested(inner)
        | Expr::IsNull(inner)
        | Expr::IsNotNull(inner)
        | Expr::IsTrue(inner)
        | Expr::IsNotTrue(inner)
        | Expr::IsFalse(inner)
        | Expr::IsNotFalse(inner)
        | Expr::UnaryOp { expr: inner, .. } => collect_idents(inner, table, field, out)?,
        Expr::BinaryOp { left, right, .. } => {
            collect_idents(left, table, field, out)?;
            collect_idents(right, table, field, out)?;
        }
        Expr::Between {
            expr, low, high, ..
        } => {
            collect_idents(expr, table, field, out)?;
            collect_idents(low, table, field, out)?;
            collect_idents(high, table, field, out)?;
        }
        Expr::In { expr, target, .. } => {
            collect_idents(expr, table, field, out)?;
            match target {
                InTarget::List(list) => {
                    for item in list {
                        collect_idents(item, table, field, out)?;
                    }
                }
                InTarget::Subquery(_) | InTarget::Table { .. } | InTarget::Unnest(_) => {
                    return Err(MappingError::validation(format!(
                        "table {table}: {field} must not contain a subquery"
                    )));
                }
            }
        }
        Expr::Like { expr, pattern, .. } | Expr::ILike { expr, pattern, .. } => {
            collect_idents(expr, table, field, out)?;
            collect_idents(pattern, table, field, out)?;
        }
        Expr::Value(_) => {}
        Expr::Subquery(_) | Expr::Exists { .. } => {
            return Err(MappingError::validation(format!(
                "table {table}: {field} must not contain a subquery"
            )));
        }
        other => {
            return Err(MappingError::validation(format!(
                "table {table}: {field} unsupported expression {other}"
            )));
        }
    }
    Ok(())
}
