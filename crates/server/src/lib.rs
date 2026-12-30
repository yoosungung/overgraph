pub mod bolt;
pub mod cli;
pub mod config;
pub mod error;
pub mod http;

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::time::Duration;

use overgraph_engine::Engine;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::bolt::backend::{OvergraphBackend, TargetRuntime};
use crate::bolt::server::serve_bolt;
use crate::config::Config;
use crate::error::ServerError;
use crate::http::{router, HttpState, TargetHandle};

pub struct RunningServer {
    pub http_addr: SocketAddr,
    pub bolt_addr: SocketAddr,
    http_shutdown: Option<oneshot::Sender<()>>,
    bolt_shutdown: Option<oneshot::Sender<()>>,
    http_task: JoinHandle<()>,
    bolt_task: JoinHandle<()>,
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if let Some(tx) = self.http_shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.bolt_shutdown.take() {
            let _ = tx.send(());
        }
        self.http_task.abort();
        self.bolt_task.abort();
    }
}

pub async fn start(config: Config) -> Result<RunningServer, ServerError> {
    let catalog = CatalogStore::open(&config.catalog_path)
        .await
        .map_err(|e| ServerError::Internal(format!("catalog: {e}")))?;
    let mut engines = HashMap::new();
    let mut http_targets = BTreeMap::new();
    for target in &config.targets {
        let pool = connect_target(
            target,
            config.pool_max,
            config.timeout_ms,
            config.acquire_timeout_ms,
        )
        .await?;
        http_targets.insert(
            target.id.clone(),
            TargetHandle {
                engine: target.engine.clone(),
                pool: pool.clone(),
            },
        );
        engines.insert(
            target.id.clone(),
            TargetRuntime {
                engine: Engine::with_eager_reverse(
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
                ),
            },
        );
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
    let bolt_listener = TcpListener::bind(config.bolt_listen)
        .await
        .map_err(|e| ServerError::Internal(format!("bolt bind {}: {e}", config.bolt_listen)))?;
    let http_addr = http_listener
        .local_addr()
        .map_err(|e| ServerError::Internal(e.to_string()))?;
    let bolt_addr = bolt_listener
        .local_addr()
        .map_err(|e| ServerError::Internal(e.to_string()))?;

    let http_state = HttpState {
        catalog,
        targets: std::sync::Arc::new(http_targets),
        sample_enabled: config.sample_enabled,
        sample_limit: config.sample_limit,
        allowed_hosts: std::sync::Arc::new(config.allowed_hosts.clone()),
        admin_tokens: std::sync::Arc::new(config.admin_tokens.clone()),
    };
    let (http_shutdown, http_rx) = oneshot::channel();
    let app = router(http_state);
    let http_task = tokio::spawn(async move {
        let _ = axum::serve(http_listener, app)
            .with_graceful_shutdown(async move {
                let _ = http_rx.await;
            })
            .await;
    });

    let backend = OvergraphBackend::new(
        engines,
        config.default_target.clone(),
        bolt_addr,
        config.max_rows,
        Duration::from_millis(config.timeout_ms),
    );
    let (bolt_shutdown, bolt_rx) = oneshot::channel();
    let max_conns = config.bolt_max_conns;
    let bolt_task = tokio::spawn(async move {
        let _ = serve_bolt(bolt_listener, backend, max_conns, bolt_rx).await;
    });

    Ok(RunningServer {
        http_addr,
        bolt_addr,
        http_shutdown: Some(http_shutdown),
        bolt_shutdown: Some(bolt_shutdown),
        http_task,
        bolt_task,
    })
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
