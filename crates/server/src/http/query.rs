use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use overgraph_engine::{parse, Cancel, Cell, Engine, EngineError, ReturnItem};
use overgraph_target::TargetValue;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex, Semaphore};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;
use uuid::Uuid;

use crate::ops::Metrics;

#[derive(Clone)]
pub struct QueryState {
    pub engines: Arc<HashMap<String, Arc<Engine>>>,
    pub query_tokens: Arc<Vec<String>>,
    pub admin_tokens: Arc<Vec<String>>,
    pub allow_no_auth: bool,
    pub allowed_hosts: Arc<Vec<String>>,
    pub timeout: Duration,
    pub max_rows: usize,
    pub slots: Arc<Semaphore>,
    pub shutting_down: Arc<AtomicBool>,
    pub metrics: Arc<Metrics>,
    pub queries: Arc<Mutex<HashMap<String, Cancel>>>,
}

#[derive(Deserialize)]
struct QueryBody {
    query: String,
    parameters: Option<HashMap<String, Value>>,
    query_id: Option<String>,
}

pub fn query_router(state: QueryState) -> Router {
    Router::new()
        .route("/v1/graphs/{target}/query", post(run_query))
        .route("/v1/queries/{query_id}/cancel", post(cancel_query))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_query_tokens,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_host_allowlist,
        ))
        .with_state(state)
}

async fn run_query(
    State(st): State<QueryState>,
    Path(target): Path<String>,
    req: Request,
) -> Response {
    if st.shutting_down.load(Ordering::Relaxed) {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "server is shutting down",
        );
    }
    let ndjson = wants_ndjson(req.headers());
    let bytes = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return err(
                StatusCode::BAD_REQUEST,
                "validation",
                "invalid request body",
            )
        }
    };
    let body: QueryBody = match serde_json::from_slice(&bytes) {
        Ok(b) => b,
        Err(_) => return err(StatusCode::BAD_REQUEST, "validation", "invalid JSON body"),
    };
    let Some(engine) = st.engines.get(&target).cloned() else {
        return err(StatusCode::NOT_FOUND, "not_found", "unknown graph target");
    };
    let mut params = HashMap::new();
    if let Some(raw) = body.parameters {
        for (k, v) in raw {
            match json_to_target(&v) {
                Ok(tv) => {
                    params.insert(k, tv);
                }
                Err(msg) => return err(StatusCode::BAD_REQUEST, "validation", &msg),
            }
        }
    }
    let columns = match parse(&body.query) {
        Ok(stmt) => stmt
            .arms
            .first()
            .map(|arm| {
                arm.returns
                    .iter()
                    .map(|item| match item {
                        ReturnItem::Prop { alias, .. }
                        | ReturnItem::Agg { alias, .. }
                        | ReturnItem::CountStar { alias }
                        | ReturnItem::Name { alias, .. } => alias.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
        Err(e) => return err(StatusCode::BAD_REQUEST, "validation", &e.to_string()),
    };
    let query_id = body
        .query_id
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let cancel = Cancel::new();
    {
        let mut queries = st.queries.lock().await;
        if queries.contains_key(&query_id) {
            return err(
                StatusCode::CONFLICT,
                "conflict",
                "query id already in flight",
            );
        }
        queries.insert(query_id.clone(), cancel.clone());
    }
    let permit = match st.slots.clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => {
            st.queries.lock().await.remove(&query_id);
            return err(
                StatusCode::TOO_MANY_REQUESTS,
                "unavailable",
                "too many concurrent queries",
            );
        }
    };
    if ndjson {
        let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(16);
        let st_exec = st.clone();
        let query = body.query;
        let query_id_exec = query_id.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let header = json!({
                "type": "header",
                "query_id": query_id_exec,
                "columns": columns,
            });
            let _ = tx.send(Ok(ndjson_line(&header))).await;
            let result = execute_query(&st_exec, &engine, &target, &query, params, cancel).await;
            st_exec.queries.lock().await.remove(&query_id_exec);
            match result {
                Ok(output) => {
                    for row in &output.rows {
                        let line = json!({
                            "type": "row",
                            "values": row.iter().map(cell_to_json).collect::<Vec<_>>(),
                        });
                        if tx.send(Ok(ndjson_line(&line))).await.is_err() {
                            return;
                        }
                    }
                    let summary = json!({
                        "type": "summary",
                        "query_id": query_id_exec,
                        "row_count": output.rows.len(),
                    });
                    let _ = tx.send(Ok(ndjson_line(&summary))).await;
                }
                Err((_status, code, message)) => {
                    let line = json!({ "type": "error", "code": code, "message": message });
                    let _ = tx.send(Ok(ndjson_line(&line))).await;
                }
            }
        });
        let stream = ReceiverStream::new(rx).map(|item| item);
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/x-ndjson")],
            Body::from_stream(stream),
        )
            .into_response()
    } else {
        let result = execute_query(&st, &engine, &target, &body.query, params, cancel).await;
        drop(permit);
        st.queries.lock().await.remove(&query_id);
        match result {
            Ok(output) => Json(json!({
                "query_id": query_id,
                "columns": output.columns,
                "rows": output
                    .rows
                    .iter()
                    .map(|row| row.iter().map(cell_to_json).collect::<Vec<_>>())
                    .collect::<Vec<_>>(),
            }))
            .into_response(),
            Err((status, code, message)) => err(status, code, &message),
        }
    }
}

async fn cancel_query(State(st): State<QueryState>, Path(query_id): Path<String>) -> Response {
    let queries = st.queries.lock().await;
    if let Some(cancel) = queries.get(&query_id) {
        cancel.cancel();
        StatusCode::OK.into_response()
    } else {
        err(StatusCode::NOT_FOUND, "not_found", "query is not in flight")
    }
}

async fn execute_query(
    st: &QueryState,
    engine: &Engine,
    target: &str,
    query: &str,
    params: HashMap<String, TargetValue>,
    cancel: Cancel,
) -> Result<overgraph_engine::QueryOutput, (StatusCode, &'static str, String)> {
    let started = Instant::now();
    st.metrics.begin_query();
    let generation = engine.generation_id(target).unwrap_or_default();
    let exec = engine.execute_with_cancel(target, query, params, cancel.clone());
    tokio::pin!(exec);
    let result = tokio::select! {
        res = &mut exec => res.map_err(map_engine_err),
        _ = tokio::time::sleep(st.timeout) => {
            cancel.cancel();
            Err((StatusCode::BAD_REQUEST, "timeout", "query timeout".into()))
        }
    };
    let elapsed = started.elapsed().as_secs_f64();
    st.metrics.end_query(elapsed, result.is_ok());
    if elapsed >= 1.0 {
        tracing::info!(
            duration_ms = (elapsed * 1000.0) as u64,
            target,
            generation,
            "slow query"
        );
    }
    let output = result?;
    if output.rows.len() > st.max_rows {
        return Err((
            StatusCode::BAD_REQUEST,
            "validation",
            format!("row limit {} exceeded", st.max_rows),
        ));
    }
    Ok(output)
}

fn map_engine_err(err: EngineError) -> (StatusCode, &'static str, String) {
    let message = err.to_string();
    if message.contains("cancel") {
        (StatusCode::CONFLICT, "cancelled", message)
    } else {
        match err {
            EngineError::Parse(_) | EngineError::Bind(_) => {
                (StatusCode::BAD_REQUEST, "validation", message)
            }
            EngineError::Execute(_) => (StatusCode::BAD_REQUEST, "validation", message),
        }
    }
}

fn wants_ndjson(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|p| p.trim().starts_with("application/x-ndjson"))
        })
}

fn ndjson_line(value: &Value) -> Bytes {
    let mut line = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    line.push(b'\n');
    Bytes::from(line)
}

fn cell_to_json(cell: &Cell) -> Value {
    match cell {
        Cell::Null => Value::Null,
        Cell::Bool(v) => json!(*v),
        Cell::Int(v) => json!(*v),
        Cell::Float(v) => json!(*v),
        Cell::Decimal(v) => json!(v.to_string()),
        Cell::String(v) => json!(v),
        Cell::Date(v) => json!(v.to_string()),
        Cell::Timestamp(v) => json!(v.to_string()),
        Cell::Timestamptz(v) => json!(v.to_rfc3339()),
        Cell::Uuid(v) => json!(v.to_string()),
        Cell::List(items) => Value::Array(items.iter().map(cell_to_json).collect()),
    }
}

fn json_to_target(value: &Value) -> Result<TargetValue, String> {
    Ok(match value {
        Value::Null => TargetValue::Null,
        Value::Bool(v) => TargetValue::Bool(*v),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                TargetValue::Int(i)
            } else if let Some(f) = n.as_f64() {
                TargetValue::Float(f)
            } else {
                return Err("unsupported number parameter".into());
            }
        }
        Value::String(v) => TargetValue::String(v.clone()),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_target(item)?);
            }
            TargetValue::List(out)
        }
        Value::Object(map) => {
            let mut out = HashMap::new();
            for (k, v) in map {
                out.insert(k.clone(), json_to_target(v)?);
            }
            TargetValue::Map(out)
        }
    })
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "code": code, "message": message }))).into_response()
}

async fn enforce_query_tokens(State(st): State<QueryState>, req: Request, next: Next) -> Response {
    if tokens_allow(&st, req.headers()) {
        next.run(req).await
    } else {
        err(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "query token required",
        )
    }
}

fn tokens_allow(st: &QueryState, headers: &axum::http::HeaderMap) -> bool {
    if st.allow_no_auth && st.query_tokens.is_empty() && st.admin_tokens.is_empty() {
        return true;
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    !token.is_empty()
        && (st.query_tokens.iter().any(|t| t == token)
            || st.admin_tokens.iter().any(|t| t == token))
}

async fn enforce_host_allowlist(
    State(st): State<QueryState>,
    req: Request,
    next: Next,
) -> Response {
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
        err(StatusCode::BAD_REQUEST, "validation", "host is not allowed")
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
