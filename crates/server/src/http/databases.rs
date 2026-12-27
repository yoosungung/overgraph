use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use overgraph_target::{introspect_table_columns, introspect_tables};
use serde_json::{json, Value};

use crate::http::{ApiError, HttpState};

fn not_found(id: &str) -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "code": "not_found", "message": format!("database {id}") })),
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
) -> Result<Json<Value>, ApiError> {
    let target = st.targets.get(&id).ok_or_else(|| not_found(&id))?;
    let tables = introspect_tables(&target.pool)
        .await
        .map_err(|_| internal())?;
    Ok(Json(json!({
        "database": id,
        "items": tables.into_iter().map(|name| json!({ "name": name })).collect::<Vec<_>>(),
    })))
}

pub async fn describe_table(
    State(st): State<HttpState>,
    Path((id, table)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let target = st.targets.get(&id).ok_or_else(|| not_found(&id))?;
    let columns = introspect_table_columns(&target.pool, &table)
        .await
        .map_err(|_| internal())?;
    if columns.is_empty() {
        return Err(not_found(&table));
    }
    Ok(Json(json!({
        "database": id,
        "name": table,
        "columns": columns.iter().map(|c| json!({
            "name": c.name,
            "data_type": c.data_type,
            "nullable": c.nullable,
        })).collect::<Vec<_>>(),
    })))
}
