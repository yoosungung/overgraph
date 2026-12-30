use futures::stream::{BoxStream, StreamExt};
use futures::TryStreamExt;
use serde_json::Value;
use sqlx::Row;

use crate::compile::{compile_view_select, CompiledSelect};
use crate::decode::{decode_pg_row, decode_sqlite_row};
use crate::dialect::Dialect;
use crate::error::TargetError;
use crate::guard::assert_read_select;
use crate::pool::TargetPool;
use crate::value::TargetValue;

const SQLITE_CHUNK: usize = 400;

pub async fn stream_view_columns(
    pool: &TargetPool,
    docs: &[Value],
    view: &str,
    columns: &[String],
) -> Result<BoxStream<'static, Result<Vec<TargetValue>, TargetError>>, TargetError> {
    let compiled = compile_view_select(pool.dialect(), docs, view, Some(columns))?;
    fetch_stream(pool, compiled).await
}

pub async fn stream_view_columns_scan(
    scan: &mut crate::pool::BuildScan,
    docs: &[Value],
    view: &str,
    columns: &[String],
) -> Result<Vec<Vec<TargetValue>>, TargetError> {
    let compiled = compile_view_select(scan.dialect(), docs, view, Some(columns))?;
    assert_read_select(&compiled.sql)?;
    if let Some(conn) = scan.sqlite_conn() {
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(compiled.sql.clone())).fetch(conn);
        let mut out = Vec::new();
        while let Some(row) = rows
            .try_next()
            .await
            .map_err(|e| TargetError::Query(e.to_string()))?
        {
            out.push(decode_sqlite_row(&row, &compiled.columns)?);
        }
        return Ok(out);
    }
    if let Some(conn) = scan.postgres_conn() {
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(compiled.sql.clone())).fetch(conn);
        let mut out = Vec::new();
        while let Some(row) = rows
            .try_next()
            .await
            .map_err(|e| TargetError::Query(e.to_string()))?
        {
            out.push(decode_pg_row(&row, &compiled.columns)?);
        }
        return Ok(out);
    }
    Err(TargetError::Internal("build scan has no connection".into()))
}

pub async fn hydrate_by_keys(
    pool: &TargetPool,
    docs: &[Value],
    view: &str,
    columns: &[String],
    key_columns: &[String],
    keys: &[Vec<TargetValue>],
    max_rows: usize,
) -> Result<Vec<Vec<TargetValue>>, TargetError> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let compiled = compile_view_select(pool.dialect(), docs, view, Some(columns))?;
    let mut rows = Vec::new();
    for chunk in keys.chunks(chunk_size(pool.dialect(), key_columns.len())) {
        let (sql, binds) = hydration_sql(pool.dialect(), &compiled, key_columns, chunk)?;
        assert_read_select(&sql)?;
        let mut part = fetch_all(pool, &sql, &compiled.columns, &binds).await?;
        rows.append(&mut part);
        if rows.len() > max_rows {
            return Err(TargetError::validation(format!(
                "hydrate exceeded max_rows {max_rows}"
            )));
        }
    }
    Ok(rows)
}

pub async fn select_start_keys(
    pool: &TargetPool,
    docs: &[Value],
    view: &str,
    key_columns: &[String],
    filters: &[(String, TargetValue)],
    max_rows: usize,
) -> Result<Vec<Vec<TargetValue>>, TargetError> {
    let mut compiled_cols = key_columns.to_vec();
    for (col, _) in filters {
        if !compiled_cols.iter().any(|c| c == col) {
            compiled_cols.push(col.clone());
        }
    }
    let compiled = compile_view_select(pool.dialect(), docs, view, Some(&compiled_cols))?;
    let dialect = pool.dialect();
    let mut sql = format!(
        "SELECT {} FROM ({}) AS {}",
        key_columns
            .iter()
            .map(|c| dialect.quote_ident(c))
            .collect::<Result<Vec<_>, _>>()?
            .join(", "),
        compiled.sql,
        dialect.quote_ident("v")?
    );
    let mut binds = Vec::new();
    if !filters.is_empty() {
        let mut preds = Vec::new();
        for (i, (col, val)) in filters.iter().enumerate() {
            preds.push(format!(
                "{} = {}",
                dialect.quote_ident(col)?,
                dialect.placeholder(i + 1)
            ));
            binds.push(val.clone());
        }
        sql.push_str(" WHERE ");
        sql.push_str(&preds.join(" AND "));
    }
    sql.push_str(&format!(" LIMIT {max_rows}"));
    assert_read_select(&sql)?;
    fetch_all(pool, &sql, key_columns, &binds).await
}

fn chunk_size(dialect: Dialect, key_arity: usize) -> usize {
    match dialect {
        Dialect::Sqlite => (SQLITE_CHUNK / key_arity.max(1)).max(1),
        Dialect::Postgres => 500,
    }
}

fn hydration_sql(
    dialect: Dialect,
    compiled: &CompiledSelect,
    key_columns: &[String],
    keys: &[Vec<TargetValue>],
) -> Result<(String, Vec<TargetValue>), TargetError> {
    let proj = compiled
        .columns
        .iter()
        .map(|c| dialect.quote_ident(c))
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    let mut sql = format!(
        "SELECT {proj} FROM ({}) AS {}",
        compiled.sql,
        dialect.quote_ident("v")?
    );
    let mut binds = Vec::new();
    if key_columns.len() == 1 {
        match dialect {
            Dialect::Sqlite => {
                let ph = std::iter::repeat("?")
                    .take(keys.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                sql.push_str(&format!(
                    " WHERE {} IN ({ph})",
                    dialect.quote_ident(&key_columns[0])?
                ));
                for k in keys {
                    binds.push(k.first().cloned().unwrap_or(TargetValue::Null));
                }
            }
            Dialect::Postgres => {
                sql.push_str(&format!(
                    " WHERE {} = ANY($1)",
                    dialect.quote_ident(&key_columns[0])?
                ));
                // encoded later as array bind
                binds.push(TargetValue::String("__pg_array__".into()));
                for k in keys {
                    binds.push(k.first().cloned().unwrap_or(TargetValue::Null));
                }
            }
        }
    } else {
        let mut ors = Vec::new();
        let mut n = 1usize;
        for key in keys {
            let mut ands = Vec::new();
            for (i, col) in key_columns.iter().enumerate() {
                ands.push(format!(
                    "{} = {}",
                    dialect.quote_ident(col)?,
                    dialect.placeholder(n)
                ));
                n += 1;
                binds.push(key.get(i).cloned().unwrap_or(TargetValue::Null));
            }
            ors.push(format!("({})", ands.join(" AND ")));
        }
        sql.push_str(" WHERE ");
        sql.push_str(&ors.join(" OR "));
    }
    Ok((sql, binds))
}

async fn fetch_stream(
    pool: &TargetPool,
    compiled: CompiledSelect,
) -> Result<BoxStream<'static, Result<Vec<TargetValue>, TargetError>>, TargetError> {
    assert_read_select(&compiled.sql)?;
    match pool {
        TargetPool::Sqlite(p) => {
            let pool = p.clone();
            let sql = compiled.sql.clone();
            let cols = compiled.columns.clone();
            let stream = async_stream_sqlite(pool, sql, cols);
            Ok(stream)
        }
        TargetPool::Postgres(p) => {
            let pool = p.clone();
            let sql = compiled.sql.clone();
            let cols = compiled.columns.clone();
            Ok(async_stream_pg(pool, sql, cols))
        }
    }
}

fn async_stream_sqlite(
    pool: sqlx::SqlitePool,
    sql: String,
    cols: Vec<String>,
) -> BoxStream<'static, Result<Vec<TargetValue>, TargetError>> {
    async_stream::stream! {
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch(&pool);
        loop {
            match rows.try_next().await {
                Ok(Some(row)) => yield decode_sqlite_row(&row, &cols),
                Ok(None) => break,
                Err(e) => {
                    yield Err(TargetError::Query(e.to_string()));
                    break;
                }
            }
        }
    }
    .boxed()
}

fn async_stream_pg(
    pool: sqlx::PgPool,
    sql: String,
    cols: Vec<String>,
) -> BoxStream<'static, Result<Vec<TargetValue>, TargetError>> {
    async_stream::stream! {
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch(&pool);
        loop {
            match rows.try_next().await {
                Ok(Some(row)) => yield decode_pg_row(&row, &cols),
                Ok(None) => break,
                Err(e) => {
                    yield Err(TargetError::Query(e.to_string()));
                    break;
                }
            }
        }
    }
    .boxed()
}

async fn fetch_all(
    pool: &TargetPool,
    sql: &str,
    columns: &[String],
    binds: &[TargetValue],
) -> Result<Vec<Vec<TargetValue>>, TargetError> {
    match pool {
        TargetPool::Sqlite(p) => {
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
            for b in binds {
                q = bind_sqlite(q, b);
            }
            let rows = q
                .fetch_all(p)
                .await
                .map_err(|e| TargetError::Query(e.to_string()))?;
            rows.iter().map(|r| decode_sqlite_row(r, columns)).collect()
        }
        TargetPool::Postgres(p) => {
            if binds.first() == Some(&TargetValue::String("__pg_array__".into())) {
                return fetch_pg_key_array(p, sql, columns, &binds[1..]).await;
            }
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
            for b in binds {
                q = bind_pg(q, b);
            }
            let rows = q
                .fetch_all(p)
                .await
                .map_err(|e| TargetError::Query(e.to_string()))?;
            rows.iter().map(|r| decode_pg_row(r, columns)).collect()
        }
    }
}

async fn fetch_pg_key_array(
    pool: &sqlx::PgPool,
    sql: &str,
    columns: &[String],
    keys: &[TargetValue],
) -> Result<Vec<Vec<TargetValue>>, TargetError> {
    let rows = match keys.first() {
        None => {
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .bind(&[] as &[i64])
                .fetch_all(pool)
                .await
        }
        Some(TargetValue::Int(_)) => {
            let mut ints = Vec::with_capacity(keys.len());
            for key in keys {
                match key {
                    TargetValue::Int(n) => ints.push(*n),
                    _ => {
                        return Err(TargetError::validation(
                            "postgres hydrate keys must be homogeneous",
                        ))
                    }
                }
            }
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .bind(&ints)
                .fetch_all(pool)
                .await
        }
        Some(TargetValue::String(_)) => {
            let mut texts = Vec::with_capacity(keys.len());
            for key in keys {
                match key {
                    TargetValue::String(s) => texts.push(s.clone()),
                    _ => {
                        return Err(TargetError::validation(
                            "postgres hydrate keys must be homogeneous",
                        ))
                    }
                }
            }
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .bind(&texts)
                .fetch_all(pool)
                .await
        }
        Some(TargetValue::Uuid(_)) => {
            let mut ids = Vec::with_capacity(keys.len());
            for key in keys {
                match key {
                    TargetValue::Uuid(v) => ids.push(*v),
                    _ => {
                        return Err(TargetError::validation(
                            "postgres hydrate keys must be homogeneous",
                        ))
                    }
                }
            }
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .bind(&ids)
                .fetch_all(pool)
                .await
        }
        Some(TargetValue::Decimal(_)) => {
            let mut vals = Vec::with_capacity(keys.len());
            for key in keys {
                match key {
                    TargetValue::Decimal(v) => vals.push(*v),
                    _ => {
                        return Err(TargetError::validation(
                            "postgres hydrate keys must be homogeneous",
                        ))
                    }
                }
            }
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .bind(&vals)
                .fetch_all(pool)
                .await
        }
        Some(TargetValue::Date(_)) => {
            let mut vals = Vec::with_capacity(keys.len());
            for key in keys {
                match key {
                    TargetValue::Date(v) => vals.push(*v),
                    _ => {
                        return Err(TargetError::validation(
                            "postgres hydrate keys must be homogeneous",
                        ))
                    }
                }
            }
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .bind(&vals)
                .fetch_all(pool)
                .await
        }
        Some(TargetValue::Timestamp(_)) => {
            let mut vals = Vec::with_capacity(keys.len());
            for key in keys {
                match key {
                    TargetValue::Timestamp(v) => vals.push(*v),
                    _ => {
                        return Err(TargetError::validation(
                            "postgres hydrate keys must be homogeneous",
                        ))
                    }
                }
            }
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .bind(&vals)
                .fetch_all(pool)
                .await
        }
        Some(TargetValue::Timestamptz(_)) => {
            let mut vals = Vec::with_capacity(keys.len());
            for key in keys {
                match key {
                    TargetValue::Timestamptz(v) => vals.push(*v),
                    _ => {
                        return Err(TargetError::validation(
                            "postgres hydrate keys must be homogeneous",
                        ))
                    }
                }
            }
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .bind(&vals)
                .fetch_all(pool)
                .await
        }
        Some(_) => {
            return Err(TargetError::validation(
                "postgres hydrate key type is not supported",
            ))
        }
    }
    .map_err(|e| TargetError::Query(e.to_string()))?;
    rows.iter().map(|r| decode_pg_row(r, columns)).collect()
}

fn bind_sqlite<'q>(
    q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
    v: &TargetValue,
) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    match v {
        TargetValue::Null => q.bind(Option::<i64>::None),
        TargetValue::Bool(x) => q.bind(*x),
        TargetValue::Int(x) => q.bind(*x),
        TargetValue::Float(x) => q.bind(*x),
        TargetValue::Decimal(x) => q.bind(x.to_string()),
        TargetValue::String(x) => q.bind(x.clone()),
        TargetValue::Date(x) => q.bind(x.to_string()),
        TargetValue::Timestamp(x) => q.bind(x.to_string()),
        TargetValue::Timestamptz(x) => q.bind(x.to_rfc3339()),
        TargetValue::Uuid(x) => q.bind(x.to_string()),
        TargetValue::List(_) | TargetValue::Map(_) => q.bind(Option::<i64>::None),
    }
}

fn bind_pg<'q>(
    q: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    v: &TargetValue,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    match v {
        TargetValue::Null => q.bind(Option::<i64>::None),
        TargetValue::Bool(x) => q.bind(*x),
        TargetValue::Int(x) => q.bind(*x),
        TargetValue::Float(x) => q.bind(*x),
        TargetValue::Decimal(x) => q.bind(*x),
        TargetValue::String(x) => q.bind(x.clone()),
        TargetValue::Date(x) => q.bind(*x),
        TargetValue::Timestamp(x) => q.bind(*x),
        TargetValue::Timestamptz(x) => q.bind(*x),
        TargetValue::Uuid(x) => q.bind(*x),
        TargetValue::List(_) | TargetValue::Map(_) => q.bind(Option::<i64>::None),
    }
}

#[derive(Debug, Clone)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    pub schema: String,
    pub name: String,
}

impl TableInfo {
    pub fn qualified_name(&self) -> String {
        if self.schema.is_empty() || self.schema == "main" {
            self.name.clone()
        } else {
            format!("{}.{}", self.schema, self.name)
        }
    }
}

pub async fn introspect_tables(pool: &TargetPool) -> Result<Vec<TableInfo>, TargetError> {
    introspect_tables_in(pool, None).await
}

pub async fn introspect_tables_in(
    pool: &TargetPool,
    schema: Option<&str>,
) -> Result<Vec<TableInfo>, TargetError> {
    match pool {
        TargetPool::Sqlite(p) => {
            if let Some(schema) = schema {
                if schema != "main" {
                    return Ok(Vec::new());
                }
            }
            let rows = sqlx::query(
                "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') ORDER BY name",
            )
            .fetch_all(p)
            .await
            .map_err(|e| TargetError::Query(e.to_string()))?;
            Ok(rows
                .iter()
                .map(|r| TableInfo {
                    schema: "main".into(),
                    name: r.get::<String, _>(0),
                })
                .collect())
        }
        TargetPool::Postgres(p) => {
            let rows = if let Some(schema) = schema {
                assert_ident(schema)?;
                sqlx::query(
                    "SELECT n.nspname, c.relname
                     FROM pg_class c
                     JOIN pg_namespace n ON n.oid = c.relnamespace
                     WHERE c.relkind IN ('r', 'p', 'v', 'm')
                       AND n.nspname = $1
                       AND n.nspname NOT IN ('pg_catalog', 'information_schema')
                     ORDER BY 1, 2",
                )
                .bind(schema)
                .fetch_all(p)
                .await
            } else {
                sqlx::query(
                    "SELECT n.nspname, c.relname
                     FROM pg_class c
                     JOIN pg_namespace n ON n.oid = c.relnamespace
                     WHERE c.relkind IN ('r', 'p', 'v', 'm')
                       AND n.nspname NOT IN ('pg_catalog', 'information_schema')
                       AND n.nspname NOT LIKE 'pg_toast%'
                     ORDER BY 1, 2",
                )
                .fetch_all(p)
                .await
            }
            .map_err(|e| TargetError::Query(e.to_string()))?;
            Ok(rows
                .iter()
                .map(|r| TableInfo {
                    schema: r.get::<String, _>(0),
                    name: r.get::<String, _>(1),
                })
                .collect())
        }
    }
}

pub async fn introspect_table_columns(
    pool: &TargetPool,
    table: &str,
) -> Result<Vec<ColumnInfo>, TargetError> {
    introspect_table_columns_in(pool, table, None).await
}

pub async fn introspect_table_columns_in(
    pool: &TargetPool,
    table: &str,
    schema: Option<&str>,
) -> Result<Vec<ColumnInfo>, TargetError> {
    let (parsed_schema, name) = split_table(table);
    let schema = schema.or(parsed_schema);
    match pool {
        TargetPool::Sqlite(p) => {
            assert_ident(name)?;
            let sql = format!("PRAGMA table_info({})", quote_sqlite(name));
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .fetch_all(p)
                .await
                .map_err(|e| TargetError::Query(e.to_string()))?;
            Ok(rows
                .iter()
                .map(|r| ColumnInfo {
                    name: r.get::<String, _>("name"),
                    data_type: r.get::<String, _>("type"),
                    nullable: r.get::<i64, _>("notnull") == 0,
                })
                .collect())
        }
        TargetPool::Postgres(p) => {
            let schema = schema.unwrap_or("public");
            assert_ident(schema)?;
            assert_ident(name)?;
            let rows = sqlx::query(
                "SELECT a.attname AS column_name,
                        pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
                        CASE WHEN a.attnotnull THEN 'NO' ELSE 'YES' END AS is_nullable
                 FROM pg_attribute a
                 JOIN pg_class c ON c.oid = a.attrelid
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = $1 AND c.relname = $2
                   AND a.attnum > 0 AND NOT a.attisdropped
                 ORDER BY a.attnum",
            )
            .bind(schema)
            .bind(name)
            .fetch_all(p)
            .await
            .map_err(|e| TargetError::Query(e.to_string()))?;
            Ok(rows
                .iter()
                .map(|r| ColumnInfo {
                    name: r.get::<String, _>("column_name"),
                    data_type: r.get::<String, _>("data_type"),
                    nullable: r.get::<String, _>("is_nullable") == "YES",
                })
                .collect())
        }
    }
}

pub async fn sample_column(
    pool: &TargetPool,
    schema: Option<&str>,
    table: &str,
    column: &str,
    limit: usize,
) -> Result<Vec<TargetValue>, TargetError> {
    let (parsed_schema, name) = split_table(table);
    let schema = schema.or(parsed_schema);
    assert_ident(name)?;
    assert_ident(column)?;
    let limit = limit.clamp(1, 1000) as i64;
    match pool {
        TargetPool::Sqlite(p) => {
            if let Some(schema) = schema {
                if schema != "main" {
                    return Err(TargetError::validation("sqlite schema must be main"));
                }
            }
            let sql = format!(
                "SELECT DISTINCT {} FROM {} WHERE {} IS NOT NULL LIMIT {limit}",
                quote_sqlite(column),
                quote_sqlite(name),
                quote_sqlite(column)
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .fetch_all(p)
                .await
                .map_err(|e| TargetError::Query(e.to_string()))?;
            rows.iter()
                .map(|r| {
                    crate::decode::decode_sqlite_row(r, &[column.to_string()]).map(|v| v[0].clone())
                })
                .collect()
        }
        TargetPool::Postgres(p) => {
            let schema = schema.unwrap_or("public");
            assert_ident(schema)?;
            let sql = format!(
                "SELECT DISTINCT \"{}\" FROM \"{}\".\"{}\" WHERE \"{}\" IS NOT NULL LIMIT {limit}",
                column.replace('"', "\"\""),
                schema.replace('"', "\"\""),
                name.replace('"', "\"\""),
                column.replace('"', "\"\"")
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .fetch_all(p)
                .await
                .map_err(|e| TargetError::Query(e.to_string()))?;
            rows.iter()
                .map(|r| {
                    crate::decode::decode_pg_row(r, &[column.to_string()]).map(|v| v[0].clone())
                })
                .collect()
        }
    }
}

fn split_table(table: &str) -> (Option<&str>, &str) {
    match table.split_once('.') {
        Some((schema, name)) => (Some(schema), name),
        None => (None, table),
    }
}

fn assert_ident(name: &str) -> Result<(), TargetError> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(TargetError::validation("invalid table identifier"));
    }
    Ok(())
}

fn quote_sqlite(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
