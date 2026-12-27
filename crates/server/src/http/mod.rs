pub mod databases;
pub mod health;
pub mod meta;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::Value;

#[derive(Clone)]
pub struct TargetHandle {
    pub engine: String,
    pub pool: TargetPool,
}

#[derive(Clone)]
pub struct HttpState {
    pub catalog: CatalogStore,
    pub targets: Arc<BTreeMap<String, TargetHandle>>,
}

pub type ApiError = (StatusCode, Json<Value>);

pub fn router(state: HttpState) -> Router {
    Router::new()
        .route("/health", get(health::health))
        .route("/api/databases", get(databases::list_databases))
        .route("/api/databases/{id}/tables", get(databases::list_tables))
        .route(
            "/api/databases/{id}/tables/{table}",
            get(databases::describe_table),
        )
        .route("/api/meta", get(meta::meta_list).post(meta::meta_create))
        .route(
            "/api/meta/{kind}/{name}",
            get(meta::meta_get)
                .put(meta::meta_update)
                .delete(meta::meta_delete),
        )
        .with_state(state)
}
