pub mod databases;
pub mod health;
pub mod meta;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::{json, Value};

#[derive(Clone)]
pub struct TargetHandle {
    pub engine: String,
    pub pool: TargetPool,
}

#[derive(Clone)]
pub struct HttpState {
    pub catalog: CatalogStore,
    pub targets: Arc<BTreeMap<String, TargetHandle>>,
    pub sample_enabled: bool,
    pub sample_limit: usize,
    pub allowed_hosts: Arc<Vec<String>>,
    pub admin_tokens: Arc<Vec<String>>,
}

pub type ApiError = (StatusCode, Json<Value>);

pub fn mask_secrets(message: &str) -> String {
    let mut out = message.to_string();
    for needle in ["postgres://", "postgresql://", "sqlite://"] {
        if let Some(start) = out.find(needle) {
            if let Some(at) = out[start..].find('@') {
                out.replace_range(start + needle.len()..start + at, "***");
            }
        }
    }
    if let Some(idx) = out.to_lowercase().find("password=") {
        let rest = &out[idx + 9..];
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '&')
            .unwrap_or(rest.len());
        out.replace_range(idx + 9..idx + 9 + end, "***");
    }
    out
}

pub fn router(state: HttpState) -> Router {
    Router::new()
        .route("/health", get(health::health))
        .route("/api/databases", get(databases::list_databases))
        .route("/api/databases/{id}/tables", get(databases::list_tables))
        .route(
            "/api/databases/{id}/tables/{table}",
            get(databases::describe_table),
        )
        .route(
            "/api/databases/{id}/tables/{table}/columns/{column}/sample",
            get(databases::sample_table_column),
        )
        .route("/api/meta", get(meta::meta_list).post(meta::meta_create))
        .route(
            "/api/meta/{kind}/{name}",
            get(meta::meta_get)
                .put(meta::meta_update)
                .delete(meta::meta_delete),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_host_allowlist,
        ))
        .with_state(state)
}

async fn enforce_host_allowlist(State(st): State<HttpState>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let hostname = host_name(host);
    let allowed = st
        .allowed_hosts
        .iter()
        .any(|h| h.eq_ignore_ascii_case(hostname) || h.eq_ignore_ascii_case(host));
    if allowed {
        next.run(req).await
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "code": "validation", "message": "host is not allowed" })),
        )
            .into_response()
    }
}

fn host_name(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    host.rsplit_once(':')
        .filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit()))
        .map(|(name, _)| name)
        .unwrap_or(host)
}
