use sqlparser::ast::Statement;
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

use crate::error::TargetError;

pub fn assert_read_select(sql: &str) -> Result<(), TargetError> {
    let dialect = GenericDialect {};
    let stmts = Parser::parse_sql(&dialect, sql)
        .map_err(|e| TargetError::validation(format!("sql parse error: {e}")))?;
    if stmts.len() != 1 {
        return Err(TargetError::validation(
            "exactly one SQL statement is allowed",
        ));
    }
    match &stmts[0] {
        Statement::Query(_) => Ok(()),
        other => Err(TargetError::validation(format!(
            "only read SELECT is allowed, got {other}"
        ))),
    }
}
