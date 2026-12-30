use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use crate::http::HttpState;

pub async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

pub async fn readyz(State(st): State<HttpState>) -> impl IntoResponse {
    let ready = st.ops.ready.load(std::sync::atomic::Ordering::Relaxed)
        && !st
            .ops
            .shutting_down
            .load(std::sync::atomic::Ordering::Relaxed);
    if ready {
        (StatusCode::OK, Json(json!({ "status": "ready" }))).into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "not_ready" })),
        )
            .into_response()
    }
}

pub async fn metrics(State(st): State<HttpState>) -> impl IntoResponse {
    let ready = st.ops.ready.load(std::sync::atomic::Ordering::Relaxed)
        && !st
            .ops
            .shutting_down
            .load(std::sync::atomic::Ordering::Relaxed);
    let body = st.ops.metrics.render(ready).await;
    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        body,
    )
}
