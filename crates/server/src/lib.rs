pub mod bolt;
pub mod cli;
pub mod config;
pub mod error;
pub mod http;
pub mod ops;

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use overgraph_engine::Engine;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::bolt::auth::TokenAuth;
use crate::bolt::backend::{OvergraphBackend, TargetRuntime};
use crate::bolt::server::serve_bolt;
use crate::config::Config;
use crate::error::ServerError;
use crate::http::query::{query_router, QueryState};
use crate::http::{ops_router, router, HttpState, TargetHandle};
use crate::ops::{Metrics, OpsState};

pub struct RunningServer {
    pub http_addr: SocketAddr,
    pub query_addr: SocketAddr,
    pub bolt_addr: SocketAddr,
    pub ops_addr: Option<SocketAddr>,
    shutting_down: Arc<AtomicBool>,
    ops: OpsState,
    shutdown_timeout: Duration,
    http_shutdown: Option<oneshot::Sender<()>>,
    query_shutdown: Option<oneshot::Sender<()>>,
    bolt_shutdown: Option<oneshot::Sender<()>>,
    ops_shutdown: Option<oneshot::Sender<()>>,
    http_task: JoinHandle<()>,
    query_task: JoinHandle<()>,
    bolt_task: JoinHandle<()>,
    ops_task: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::Relaxed);
        self.ops.ready.store(false, Ordering::Relaxed);
        self.ops.shutting_down.store(true, Ordering::Relaxed);
    }

    pub async fn shutdown(mut self) {
        self.begin_shutdown();
        if let Some(tx) = self.http_shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.query_shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.bolt_shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.ops_shutdown.take() {
            let _ = tx.send(());
        }
        let deadline = tokio::time::Instant::now() + self.shutdown_timeout;
        while self.ops.metrics_in_flight() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.http_task.abort();
        self.query_task.abort();
        self.bolt_task.abort();
        if let Some(task) = self.ops_task.take() {
            task.abort();
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.begin_shutdown();
        if let Some(tx) = self.http_shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.query_shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.bolt_shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.ops_shutdown.take() {
            let _ = tx.send(());
        }
        self.http_task.abort();
        self.query_task.abort();
        self.bolt_task.abort();
        if let Some(task) = self.ops_task.take() {
            task.abort();
        }
    }
}

impl OpsState {
    fn metrics_in_flight(&self) -> u64 {
        self.metrics.in_flight()
    }
}

pub async fn start(config: Config) -> Result<RunningServer, ServerError> {
    install_crypto();
    config.validate()?;
    let catalog = CatalogStore::open(&config.catalog_path)
        .await
        .map_err(|e| ServerError::Internal(format!("catalog: {e}")))?;
    let mut engines = HashMap::new();
    let mut query_engines = HashMap::new();
    let mut http_targets = BTreeMap::new();
    let mut pools = Vec::new();
    for target in &config.targets {
        let pool = connect_target(
            target,
            config.pool_max,
            config.timeout_ms,
            config.acquire_timeout_ms,
        )
        .await?;
        pools.push((target.id.clone(), pool.clone()));
        http_targets.insert(
            target.id.clone(),
            TargetHandle {
                engine: target.engine.clone(),
                pool: pool.clone(),
            },
        );
        let engine = Arc::new(Engine::with_eager_reverse(
            config.index_root.clone(),
            pool,
            overgraph_engine::Limits {
                max_rows: config.max_rows,
                max_frontier: config.max_frontier,
                max_hydrate_keys: config.max_hydrate_keys,
                max_edges: config.max_edges,
                max_intermediate_rows: config.max_intermediate_rows,
            },
            config.eager_reverse,
        ));
        query_engines.insert(target.id.clone(), Arc::clone(&engine));
        engines.insert(target.id.clone(), TargetRuntime { engine });
    }
    if let Some(default) = &config.default_target {
        if !engines.contains_key(default) {
            return Err(ServerError::Config(format!(
                "default target {default} is not configured"
            )));
        }
    }

    let http_listener = TcpListener::bind(config.http_listen)
        .await
        .map_err(|e| ServerError::Internal(format!("http bind {}: {e}", config.http_listen)))?;
    let query_listener = TcpListener::bind(config.query_listen)
        .await
        .map_err(|e| ServerError::Internal(format!("query bind {}: {e}", config.query_listen)))?;
    let bolt_listener = TcpListener::bind(config.bolt_listen)
        .await
        .map_err(|e| ServerError::Internal(format!("bolt bind {}: {e}", config.bolt_listen)))?;
    let http_addr = http_listener
        .local_addr()
        .map_err(|e| ServerError::Internal(e.to_string()))?;
    let query_addr = query_listener
        .local_addr()
        .map_err(|e| ServerError::Internal(e.to_string()))?;
    let bolt_addr = bolt_listener
        .local_addr()
        .map_err(|e| ServerError::Internal(e.to_string()))?;
    let advertise = resolve_advertise(&config, bolt_addr)?;

    let ready_targets = if let Some(default) = &config.default_target {
        vec![default.clone()]
    } else {
        config.targets.iter().map(|t| t.id.clone()).collect()
    };
    let shutting_down = Arc::new(AtomicBool::new(false));
    let metrics = Arc::new(Metrics::new());
    let ops = OpsState {
        catalog: catalog.clone(),
        pools: Arc::new(pools),
        generations: overgraph_index::GenerationStore::new(&config.index_root),
        ready_targets: Arc::new(ready_targets),
        ready: Arc::new(AtomicBool::new(false)),
        shutting_down: Arc::clone(&shutting_down),
        metrics: Arc::clone(&metrics),
    };

    let http_state = HttpState {
        catalog,
        targets: Arc::new(http_targets),
        sample_enabled: config.sample_enabled,
        sample_limit: config.sample_limit,
        allowed_hosts: Arc::new(config.allowed_hosts.clone()),
        admin_tokens: Arc::new(config.admin_tokens.clone()),
        query_tokens: Arc::new(config.query_tokens.clone()),
        allow_no_auth: config.allow_no_auth,
        ops: ops.clone(),
    };

    let include_ops = config.ops_listen.is_none();
    let (http_shutdown, http_rx) = oneshot::channel();
    let app = router(http_state.clone(), include_ops);
    let http_tls = match (&config.http_tls_cert, &config.http_tls_key) {
        (Some(cert), Some(key)) => Some((cert.clone(), key.clone())),
        _ => None,
    };
    let http_task = tokio::spawn(async move {
        if let Some((cert, key)) = http_tls {
            let _ = serve_http_tls(http_listener, app, cert, key, http_rx).await;
        } else {
            let _ = axum::serve(http_listener, app)
                .with_graceful_shutdown(async move {
                    let _ = http_rx.await;
                })
                .await;
        }
    });

    let mut ops_addr = None;
    let mut ops_shutdown_tx = None;
    let mut ops_task = None;
    if let Some(listen) = config.ops_listen {
        let listener = TcpListener::bind(listen)
            .await
            .map_err(|e| ServerError::Internal(format!("ops bind {listen}: {e}")))?;
        ops_addr = Some(
            listener
                .local_addr()
                .map_err(|e| ServerError::Internal(e.to_string()))?,
        );
        let (tx, rx) = oneshot::channel();
        ops_shutdown_tx = Some(tx);
        let ops_app = ops_router(http_state);
        ops_task = Some(tokio::spawn(async move {
            let _ = axum::serve(listener, ops_app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        }));
    }

    let backend = OvergraphBackend::new(
        engines,
        config.default_target.clone(),
        advertise,
        config.max_rows,
        Duration::from_millis(config.timeout_ms),
        config.max_concurrent_queries,
        Arc::clone(&shutting_down),
        Arc::clone(&metrics),
    );
    let query_state = QueryState {
        engines: Arc::new(query_engines),
        query_tokens: Arc::new(config.query_tokens.clone()),
        admin_tokens: Arc::new(config.admin_tokens.clone()),
        allow_no_auth: config.allow_no_auth,
        allowed_hosts: Arc::new(config.allowed_hosts.clone()),
        timeout: Duration::from_millis(config.timeout_ms),
        max_rows: config.max_rows,
        slots: Arc::clone(&backend.slots),
        shutting_down: Arc::clone(&shutting_down),
        metrics,
        queries: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
    };
    let (query_shutdown, query_rx) = oneshot::channel();
    let query_app = query_router(query_state);
    let query_tls = match (&config.http_tls_cert, &config.http_tls_key) {
        (Some(cert), Some(key)) => Some((cert.clone(), key.clone())),
        _ => None,
    };
    let query_task = tokio::spawn(async move {
        if let Some((cert, key)) = query_tls {
            let _ = serve_http_tls(query_listener, query_app, cert, key, query_rx).await;
        } else {
            let _ = axum::serve(query_listener, query_app)
                .with_graceful_shutdown(async move {
                    let _ = query_rx.await;
                })
                .await;
        }
    });
    let auth = TokenAuth {
        query_tokens: config.query_tokens.clone(),
        admin_tokens: config.admin_tokens.clone(),
        allow_no_auth: config.allow_no_auth,
    };
    let tls = load_bolt_tls(&config)?;
    let (bolt_shutdown, bolt_rx) = oneshot::channel();
    let max_conns = config.bolt_max_conns;
    let bolt_task = tokio::spawn(async move {
        let _ = serve_bolt(bolt_listener, backend, auth, tls, max_conns, bolt_rx).await;
    });

    ops.refresh_ready().await;
    let ops_arc = Arc::new(ops.clone());
    ops_arc.spawn_refresh();

    Ok(RunningServer {
        http_addr,
        query_addr,
        bolt_addr,
        ops_addr,
        shutting_down,
        ops,
        shutdown_timeout: Duration::from_millis(config.shutdown_timeout_ms.max(1)),
        http_shutdown: Some(http_shutdown),
        query_shutdown: Some(query_shutdown),
        bolt_shutdown: Some(bolt_shutdown),
        ops_shutdown: ops_shutdown_tx,
        http_task,
        query_task,
        bolt_task,
        ops_task,
    })
}

fn resolve_advertise(config: &Config, bolt_addr: SocketAddr) -> Result<String, ServerError> {
    if let Some(addr) = &config.bolt_advertise {
        if !addr.is_empty() {
            return Ok(addr.clone());
        }
    }
    if !bolt_addr.ip().is_loopback() {
        return Err(ServerError::Config(
            "OVERGRAPH_BOLT_ADVERTISE_ADDR is required when Bolt listen is not loopback".into(),
        ));
    }
    Ok(bolt_addr.to_string())
}

fn load_bolt_tls(config: &Config) -> Result<Option<boltr::server::TlsConfig>, ServerError> {
    match (&config.tls_cert, &config.tls_key) {
        (Some(cert), Some(key)) => {
            let cert_pem = std::fs::read(cert)
                .map_err(|e| ServerError::Config(format!("cannot read Bolt TLS cert: {e}")))?;
            let key_pem = std::fs::read(key)
                .map_err(|e| ServerError::Config(format!("cannot read Bolt TLS key: {e}")))?;
            let tls = boltr::server::TlsConfig::from_pem(&cert_pem, &key_pem)
                .map_err(|e| ServerError::Config(format!("invalid Bolt TLS pem: {e}")))?;
            Ok(Some(tls))
        }
        _ => Ok(None),
    }
}

async fn serve_http_tls(
    listener: TcpListener,
    app: axum::Router,
    cert: std::path::PathBuf,
    key: std::path::PathBuf,
    shutdown: oneshot::Receiver<()>,
) -> Result<(), ServerError> {
    let std_listener = listener
        .into_std()
        .map_err(|e| ServerError::Internal(e.to_string()))?;
    std_listener
        .set_nonblocking(true)
        .map_err(|e| ServerError::Internal(e.to_string()))?;
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key)
        .await
        .map_err(|e| ServerError::Config(format!("invalid HTTP TLS pem: {e}")))?;
    let handle = axum_server::Handle::new();
    let shutdown_handle = handle.clone();
    tokio::spawn(async move {
        let _ = shutdown.await;
        shutdown_handle.graceful_shutdown(Some(Duration::from_secs(5)));
    });
    axum_server::from_tcp_rustls(std_listener, tls)
        .handle(handle)
        .serve(app.into_make_service())
        .await
        .map_err(|e| ServerError::Internal(e.to_string()))
}

fn install_crypto() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

async fn connect_target(
    target: &crate::config::TargetConfig,
    pool_max: u32,
    timeout_ms: u64,
    acquire_timeout_ms: u64,
) -> Result<TargetPool, ServerError> {
    match target.engine.as_str() {
        "sqlite" => TargetPool::connect_sqlite_readonly_with_timeout(
            &target.url,
            pool_max,
            acquire_timeout_ms,
        )
        .await
        .map_err(|e| ServerError::Internal(format!("sqlite target {}: {e}", target.id))),
        "postgres" => TargetPool::connect_postgres_readonly_with_timeout(
            &target.url,
            pool_max,
            timeout_ms,
            acquire_timeout_ms,
        )
        .await
        .map_err(|_| ServerError::Internal(format!("postgres target {} failed", target.id))),
        other => Err(ServerError::Config(format!(
            "unsupported target engine {other}"
        ))),
    }
}
