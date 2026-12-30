use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::ServerError;

#[derive(Debug, Clone)]
pub struct TargetConfig {
    pub id: String,
    pub engine: String,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub catalog_path: PathBuf,
    pub index_root: PathBuf,
    pub bolt_listen: SocketAddr,
    pub http_listen: SocketAddr,
    pub default_target: Option<String>,
    pub max_rows: usize,
    pub max_frontier: usize,
    pub max_hydrate_keys: usize,
    pub max_edges: usize,
    pub max_intermediate_rows: usize,
    pub timeout_ms: u64,
    pub acquire_timeout_ms: u64,
    pub eager_reverse: bool,
    pub sample_enabled: bool,
    pub sample_limit: usize,
    pub allowed_hosts: Vec<String>,
    pub admin_tokens: Vec<String>,
    pub bolt_max_conns: usize,
    pub pool_max: u32,
    pub targets: Vec<TargetConfig>,
}

#[derive(Debug, Deserialize)]
struct FileConfig {
    catalog_path: Option<PathBuf>,
    index_root: Option<PathBuf>,
    bolt_listen: Option<String>,
    http_listen: Option<String>,
    default_target: Option<String>,
    max_rows: Option<usize>,
    max_frontier: Option<usize>,
    max_hydrate_keys: Option<usize>,
    max_edges: Option<usize>,
    max_intermediate_rows: Option<usize>,
    timeout_ms: Option<u64>,
    acquire_timeout_ms: Option<u64>,
    eager_reverse: Option<bool>,
    sample_enabled: Option<bool>,
    sample_limit: Option<usize>,
    allowed_hosts: Option<Vec<String>>,
    bolt_max_conns: Option<usize>,
    pool_max: Option<u32>,
    targets: Option<Vec<FileTarget>>,
}

#[derive(Debug, Deserialize)]
struct FileTarget {
    id: String,
    engine: String,
    url_env: String,
}

impl Config {
    pub fn load(config_path: Option<&Path>) -> Result<Self, ServerError> {
        let mut file = FileConfig {
            catalog_path: None,
            index_root: None,
            bolt_listen: None,
            http_listen: None,
            default_target: None,
            max_rows: None,
            max_frontier: None,
            max_hydrate_keys: None,
            max_edges: None,
            max_intermediate_rows: None,
            timeout_ms: None,
            acquire_timeout_ms: None,
            eager_reverse: None,
            sample_enabled: None,
            sample_limit: None,
            allowed_hosts: None,
            bolt_max_conns: None,
            pool_max: None,
            targets: None,
        };
        let path = config_path
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("OVERGRAPH_CONFIG").map(PathBuf::from));
        if let Some(path) = path {
            let text = std::fs::read_to_string(&path).map_err(|e| {
                ServerError::Config(format!(
                    "cannot read config {}: {e}. Set OVERGRAPH_CONFIG or --config",
                    path.display()
                ))
            })?;
            file = toml::from_str(&text)
                .map_err(|e| ServerError::Config(format!("invalid config TOML: {e}")))?;
        }

        let catalog_path = env_path("OVERGRAPH_CATALOG_PATH")
            .or(file.catalog_path)
            .ok_or_else(|| {
                ServerError::Config(
                    "OVERGRAPH_CATALOG_PATH or config catalog_path is required".into(),
                )
            })?;
        let index_root = env_path("OVERGRAPH_INDEX_ROOT")
            .or(file.index_root)
            .ok_or_else(|| {
                ServerError::Config("OVERGRAPH_INDEX_ROOT or config index_root is required".into())
            })?;
        let bolt_listen = parse_addr(
            std::env::var("OVERGRAPH_BOLT_LISTEN")
                .ok()
                .or(file.bolt_listen)
                .unwrap_or_else(|| "127.0.0.1:7687".into()),
        )?;
        let http_listen = parse_addr(
            std::env::var("OVERGRAPH_HTTP_LISTEN")
                .ok()
                .or(file.http_listen)
                .unwrap_or_else(|| "127.0.0.1:8080".into()),
        )?;
        let default_target = std::env::var("OVERGRAPH_DEFAULT_TARGET")
            .ok()
            .or(file.default_target);
        let mut targets = Vec::new();
        for t in file.targets.unwrap_or_default() {
            let url = std::env::var(&t.url_env).map_err(|_| {
                ServerError::Config(format!(
                    "target {} requires env {} (DSN is not stored in config)",
                    t.id, t.url_env
                ))
            })?;
            targets.push(TargetConfig {
                id: t.id,
                engine: t.engine,
                url,
            });
        }
        if targets.is_empty() {
            return Err(ServerError::Config(
                "config must declare at least one [[targets]] entry".into(),
            ));
        }
        Ok(Self {
            catalog_path,
            index_root,
            bolt_listen,
            http_listen,
            default_target,
            max_rows: env_parse("OVERGRAPH_MAX_ROWS")?
                .or(file.max_rows)
                .unwrap_or(10_000),
            max_frontier: env_parse("OVERGRAPH_MAX_FRONTIER")?
                .or(file.max_frontier)
                .unwrap_or(10_000),
            max_hydrate_keys: env_parse("OVERGRAPH_MAX_HYDRATE_KEYS")?
                .or(file.max_hydrate_keys)
                .unwrap_or(10_000),
            max_edges: env_parse("OVERGRAPH_MAX_EDGES")?
                .or(file.max_edges)
                .unwrap_or(100_000),
            max_intermediate_rows: env_parse("OVERGRAPH_MAX_INTERMEDIATE_ROWS")?
                .or(file.max_intermediate_rows)
                .unwrap_or(100_000),
            timeout_ms: env_parse("OVERGRAPH_TIMEOUT_MS")?
                .or(file.timeout_ms)
                .unwrap_or(30_000),
            acquire_timeout_ms: env_parse("OVERGRAPH_ACQUIRE_TIMEOUT_MS")?
                .or(file.acquire_timeout_ms)
                .or(env_parse("OVERGRAPH_TIMEOUT_MS")?)
                .or(file.timeout_ms)
                .unwrap_or(30_000),
            eager_reverse: env_parse("OVERGRAPH_EAGER_REVERSE")?
                .or(file.eager_reverse)
                .unwrap_or(false),
            sample_enabled: env_parse("OVERGRAPH_SAMPLE_ENABLED")?
                .or(file.sample_enabled)
                .unwrap_or(true),
            sample_limit: env_parse("OVERGRAPH_SAMPLE_LIMIT")?
                .or(file.sample_limit)
                .unwrap_or(20),
            admin_tokens: std::env::var("OVERGRAPH_ADMIN_TOKENS")
                .ok()
                .map(|s| {
                    s.split(',')
                        .map(|h| h.trim().to_string())
                        .filter(|h| !h.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            allowed_hosts: std::env::var("OVERGRAPH_ALLOWED_HOSTS")
                .ok()
                .map(|s| {
                    s.split(',')
                        .map(|h| h.trim().to_string())
                        .filter(|h| !h.is_empty())
                        .collect()
                })
                .or(file.allowed_hosts)
                .unwrap_or_else(|| vec!["127.0.0.1".into(), "localhost".into(), "::1".into()]),
            bolt_max_conns: env_parse("OVERGRAPH_BOLT_MAX_CONNS")?
                .or(file.bolt_max_conns)
                .unwrap_or(256),
            pool_max: env_parse("OVERGRAPH_POOL_MAX")?
                .or(file.pool_max)
                .unwrap_or(8),
            targets,
        })
    }
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).map(PathBuf::from)
}

fn parse_addr(s: String) -> Result<SocketAddr, ServerError> {
    s.parse()
        .map_err(|_| ServerError::Config(format!("invalid listen address {s}")))
}

fn env_parse<T: std::str::FromStr>(key: &str) -> Result<Option<T>, ServerError> {
    match std::env::var(key) {
        Ok(v) => v
            .parse()
            .map(Some)
            .map_err(|_| ServerError::Config(format!("invalid {key}"))),
        Err(_) => Ok(None),
    }
}
