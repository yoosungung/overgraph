use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::Json;
use overgraph_target::{
    introspect_table_columns_in, introspect_tables_in, sample_column, TargetValue,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::{mask_secrets, ApiError, HttpState};

#[derive(Debug, Deserialize)]
pub struct SchemaQuery {
    pub schema: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SampleQuery {
    pub schema: Option<String>,
    pub limit: Option<usize>,
}

fn not_found(id: &str) -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "code": "not_found", "message": format!("database {id}") })),
    )
}

fn validation(message: impl Into<String>) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "code": "validation", "message": mask_secrets(&message.into()) })),
    )
}

fn internal() -> ApiError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "code": "internal", "message": "internal error" })),
    )
}

pub async fn list_databases(State(st): State<HttpState>) -> Json<Value> {
    let items: Vec<Value> = st
        .targets
        .iter()
        .map(|(id, t)| json!({ "id": id, "engine": t.engine }))
        .collect();
    Json(json!({ "items": items }))
}

pub async fn list_tables(
    State(st): State<HttpState>,
    Path(id): Path<String>,
    Query(q): Query<SchemaQuery>,
) -> Result<Json<Value>, ApiError> {
    let target = st.targets.get(&id).ok_or_else(|| not_found(&id))?;
    let tables = introspect_tables_in(&target.pool, q.schema.as_deref())
        .await
        .map_err(|_| internal())?;
    Ok(Json(json!({
        "database": id,
        "items": tables.into_iter().map(|t| json!({ "schema": t.schema, "name": t.name })).collect::<Vec<_>>(),
    })))
}

pub async fn describe_table(
    State(st): State<HttpState>,
    Path((id, table)): Path<(String, String)>,
    Query(q): Query<SchemaQuery>,
) -> Result<Json<Value>, ApiError> {
    let target = st.targets.get(&id).ok_or_else(|| not_found(&id))?;
    let columns = introspect_table_columns_in(&target.pool, &table, q.schema.as_deref())
        .await
        .map_err(|_| internal())?;
    if columns.is_empty() {
        return Err(not_found(&table));
    }
    let schema = q
        .schema
        .clone()
        .or_else(|| table.split_once('.').map(|(s, _)| s.to_string()))
        .unwrap_or_else(|| {
            if target.engine == "sqlite" {
                "main".into()
            } else {
                "public".into()
            }
        });
    let name = table
        .split_once('.')
        .map(|(_, n)| n.to_string())
        .unwrap_or(table);
    Ok(Json(json!({
        "database": id,
        "schema": schema,
        "name": name,
        "columns": columns.iter().map(|c| json!({
            "name": c.name,
            "data_type": c.data_type,
            "nullable": c.nullable,
        })).collect::<Vec<_>>(),
    })))
}

pub async fn sample_table_column(
    State(st): State<HttpState>,
    Path((id, table, column)): Path<(String, String, String)>,
    Query(q): Query<SampleQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    if !st.sample_enabled {
        return Err(validation("column sample is disabled"));
    }
    require_admin(&st, &headers)?;
    let target = st.targets.get(&id).ok_or_else(|| not_found(&id))?;
    let limit = q
        .limit
        .unwrap_or(st.sample_limit)
        .min(st.sample_limit)
        .max(1);
    let values = sample_column(&target.pool, q.schema.as_deref(), &table, &column, limit)
        .await
        .map_err(|e| validation(e.to_string()))?;
    Ok(Json(json!({
        "database": id,
        "table": table,
        "column": column,
        "items": values.iter().map(value_json).collect::<Vec<_>>(),
    })))
}

fn require_admin(st: &HttpState, headers: &HeaderMap) -> Result<(), ApiError> {
    if st.allow_no_auth && st.admin_tokens.is_empty() && st.query_tokens.is_empty() {
        return Ok(());
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !token.is_empty() && st.admin_tokens.iter().any(|t| t == token) {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "code": "unauthorized", "message": "admin token required" })),
        ))
    }
}

fn value_json(v: &TargetValue) -> Value {
    match v {
        TargetValue::Null => Value::Null,
        TargetValue::Bool(b) => json!(b),
        TargetValue::Int(n) => json!(n),
        TargetValue::Float(n) => json!(n),
        TargetValue::Decimal(n) => json!(n.to_string()),
        TargetValue::String(s) => json!(s),
        TargetValue::Date(d) => json!(d.to_string()),
        TargetValue::Timestamp(t) => json!(t.to_string()),
        TargetValue::Timestamptz(t) => json!(t.to_rfc3339()),
        TargetValue::Uuid(u) => json!(u.to_string()),
        TargetValue::List(_) | TargetValue::Map(_) => Value::Null,
    }
}
