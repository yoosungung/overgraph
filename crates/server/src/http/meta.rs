use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use overgraph_mapping::typed::{kind_of, name_of};
use overgraph_mapping::MappingError;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::{ApiError, HttpState};

#[derive(Debug, Deserialize)]
pub struct KindQuery {
    pub kind: Option<String>,
}

pub fn map_err(e: MappingError) -> ApiError {
    match e {
        MappingError::Validation(message) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "code": "validation", "message": message })),
        ),
        MappingError::NotFound(message) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "code": "not_found", "message": message })),
        ),
        MappingError::ReadOnly => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "code": "validation", "message": "read-only catalog" })),
        ),
        MappingError::Internal(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "code": "internal", "message": "internal error" })),
        ),
    }
}

pub async fn meta_list(
    State(st): State<HttpState>,
    Query(q): Query<KindQuery>,
) -> Result<Json<Value>, ApiError> {
    let mut items = st.catalog.list_all().await.map_err(map_err)?;
    if let Some(kind) = q.kind {
        if !matches!(kind.as_str(), "table" | "view" | "node" | "edge") {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(
                    json!({ "code": "validation", "message": format!("unsupported kind {kind}") }),
                ),
            ));
        }
        items.retain(|d| kind_of(d).ok() == Some(kind.as_str()));
    }
    Ok(Json(json!({ "items": items })))
}

pub async fn meta_get(
    State(st): State<HttpState>,
    Path((kind, name)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(st.catalog.get(&kind, &name).await.map_err(map_err)?))
}

pub async fn meta_create(
    State(st): State<HttpState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let _ = name_of(&body);
    reject_sqlite_schema(&st, &body)?;
    Ok(Json(st.catalog.create(body).await.map_err(map_err)?))
}

pub async fn meta_update(
    State(st): State<HttpState>,
    Path((kind, name)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    reject_sqlite_schema(&st, &body)?;
    Ok(Json(
        st.catalog
            .replace(&kind, &name, body)
            .await
            .map_err(map_err)?,
    ))
}

fn reject_sqlite_schema(st: &HttpState, body: &Value) -> Result<(), ApiError> {
    if body.get("kind").and_then(|v| v.as_str()) != Some("table") {
        return Ok(());
    }
    let Some(target) = body.get("target").and_then(|v| v.as_str()) else {
        return Ok(());
    };
    let Some(handle) = st.targets.get(target) else {
        return Ok(());
    };
    if handle.engine != "sqlite" {
        return Ok(());
    }
    let schema = body.get("schema").and_then(|v| v.as_str()).unwrap_or("");
    if schema != "main" {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "validation",
                "message": format!("sqlite table schema must be \"main\", got {schema}")
            })),
        ));
    }
    Ok(())
}

pub async fn meta_delete(
    State(st): State<HttpState>,
    Path((kind, name)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    st.catalog.delete(&kind, &name).await.map_err(map_err)?;
    Ok(Json(json!({ "deleted": true })))
}
