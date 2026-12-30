pub mod databases;
pub mod health;
pub mod meta;
pub mod query;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::{json, Value};

use crate::ops::OpsState;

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
    pub query_tokens: Arc<Vec<String>>,
    pub allow_no_auth: bool,
    pub ops: OpsState,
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

pub fn ops_router(state: HttpState) -> Router {
    Router::new()
        .route("/health", get(health::health))
        .route("/readyz", get(health::readyz))
        .route("/metrics", get(health::metrics))
        .with_state(state)
}

pub fn router(state: HttpState, include_ops: bool) -> Router {
    let mut app = Router::new();
    if include_ops {
        app = app
            .route("/health", get(health::health))
            .route("/readyz", get(health::readyz))
            .route("/metrics", get(health::metrics));
    }
    app.route("/api/databases", get(databases::list_databases))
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
            enforce_tokens,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_host_allowlist,
        ))
        .with_state(state)
}

async fn enforce_tokens(State(st): State<HttpState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path == "/health" || path == "/readyz" || path == "/metrics" {
        return next.run(req).await;
    }
    if !path.starts_with("/api/") {
        return next.run(req).await;
    }
    let admin_needed = path.contains("/sample")
        || matches!(
            *req.method(),
            Method::POST | Method::PUT | Method::DELETE | Method::PATCH
        );
    if tokens_allow(&st, req.headers(), admin_needed) {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "code": "unauthorized",
                "message": if admin_needed { "admin token required" } else { "query token required" }
            })),
        )
            .into_response()
    }
}

fn tokens_allow(st: &HttpState, headers: &axum::http::HeaderMap, admin_needed: bool) -> bool {
    if st.allow_no_auth && st.query_tokens.is_empty() && st.admin_tokens.is_empty() {
        return true;
    }
    let token = bearer(headers);
    if admin_needed {
        if st.allow_no_auth && st.admin_tokens.is_empty() {
            return token_in(&st.query_tokens, token) || token.is_empty();
        }
        return token_in(&st.admin_tokens, token);
    }
    token_in(&st.query_tokens, token) || token_in(&st.admin_tokens, token)
}

fn bearer(headers: &axum::http::HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
}

fn token_in(tokens: &[String], presented: &str) -> bool {
    !presented.is_empty() && tokens.iter().any(|t| t == presented)
}

async fn enforce_host_allowlist(State(st): State<HttpState>, req: Request, next: Next) -> Response {
    if host_allowed(&st.allowed_hosts, &req) {
        next.run(req).await
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "code": "validation", "message": "host is not allowed" })),
        )
            .into_response()
    }
}

pub(crate) fn host_allowed(allowed_hosts: &[String], req: &Request) -> bool {
    let host = request_host(req);
    let hostname = host_name(&host);
    allowed_hosts
        .iter()
        .any(|h| h.eq_ignore_ascii_case(hostname) || h.eq_ignore_ascii_case(&host))
}

fn request_host(req: &Request) -> String {
    if let Some(host) = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| !h.is_empty())
    {
        return host.to_string();
    }
    req.uri()
        .authority()
        .map(|a| a.as_str().to_string())
        .unwrap_or_default()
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
