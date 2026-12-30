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

#[derive(Clone)]
pub struct Config {
    pub catalog_path: PathBuf,
    pub index_root: PathBuf,
    pub bolt_listen: SocketAddr,
    pub http_listen: SocketAddr,
    pub query_listen: SocketAddr,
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
    pub query_tokens: Vec<String>,
    pub allow_no_auth: bool,
    pub bolt_advertise: Option<String>,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub http_tls_cert: Option<PathBuf>,
    pub http_tls_key: Option<PathBuf>,
    pub ops_listen: Option<SocketAddr>,
    pub max_concurrent_queries: usize,
    pub shutdown_timeout_ms: u64,
    pub bolt_max_conns: usize,
    pub pool_max: u32,
    pub targets: Vec<TargetConfig>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("catalog_path", &self.catalog_path)
            .field("index_root", &self.index_root)
            .field("bolt_listen", &self.bolt_listen)
            .field("http_listen", &self.http_listen)
            .field("query_listen", &self.query_listen)
            .field("default_target", &self.default_target)
            .field("query_tokens", &self.query_tokens.len())
            .field("admin_tokens", &self.admin_tokens.len())
            .field("allow_no_auth", &self.allow_no_auth)
            .field("bolt_advertise", &self.bolt_advertise)
            .field("ops_listen", &self.ops_listen)
            .field("targets", &self.targets.len())
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct FileConfig {
    catalog_path: Option<PathBuf>,
    index_root: Option<PathBuf>,
    bolt_listen: Option<String>,
    http_listen: Option<String>,
    query_listen: Option<String>,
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
    allow_no_auth: Option<bool>,
    bolt_advertise: Option<String>,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
    http_tls_cert: Option<PathBuf>,
    http_tls_key: Option<PathBuf>,
    ops_listen: Option<String>,
    max_concurrent_queries: Option<usize>,
    shutdown_timeout_ms: Option<u64>,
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
            query_listen: None,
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
            allow_no_auth: None,
            bolt_advertise: None,
            tls_cert: None,
            tls_key: None,
            http_tls_cert: None,
            http_tls_key: None,
            ops_listen: None,
            max_concurrent_queries: None,
            shutdown_timeout_ms: None,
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
        let query_listen = parse_addr(
            std::env::var("OVERGRAPH_QUERY_LISTEN")
                .ok()
                .or(file.query_listen)
                .unwrap_or_else(|| "127.0.0.1:8081".into()),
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
        let cfg = Self {
            catalog_path,
            index_root,
            bolt_listen,
            http_listen,
            query_listen,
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
            admin_tokens: load_tokens("OVERGRAPH_ADMIN_TOKENS", "OVERGRAPH_ADMIN_TOKENS_FILE")?,
            query_tokens: load_tokens("OVERGRAPH_QUERY_TOKENS", "OVERGRAPH_QUERY_TOKENS_FILE")?,
            allow_no_auth: env_parse("OVERGRAPH_ALLOW_NO_AUTH")?
                .or(file.allow_no_auth)
                .unwrap_or(
                    bolt_listen.ip().is_loopback()
                        && http_listen.ip().is_loopback()
                        && query_listen.ip().is_loopback(),
                ),
            bolt_advertise: std::env::var("OVERGRAPH_BOLT_ADVERTISE_ADDR")
                .ok()
                .or(file.bolt_advertise),
            tls_cert: env_path("OVERGRAPH_BOLT_TLS_CERT").or(file.tls_cert),
            tls_key: env_path("OVERGRAPH_BOLT_TLS_KEY").or(file.tls_key),
            http_tls_cert: env_path("OVERGRAPH_HTTP_TLS_CERT").or(file.http_tls_cert),
            http_tls_key: env_path("OVERGRAPH_HTTP_TLS_KEY").or(file.http_tls_key),
            ops_listen: match std::env::var("OVERGRAPH_OPS_LISTEN")
                .ok()
                .or(file.ops_listen)
            {
                Some(s) => Some(parse_addr(s)?),
                None => None,
            },
            max_concurrent_queries: env_parse("OVERGRAPH_MAX_CONCURRENT_QUERIES")?
                .or(file.max_concurrent_queries)
                .unwrap_or(64),
            shutdown_timeout_ms: env_parse("OVERGRAPH_SHUTDOWN_TIMEOUT_MS")?
                .or(file.shutdown_timeout_ms)
                .unwrap_or(15_000),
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
        };
        if !cfg.bolt_listen.ip().is_loopback()
            && cfg.bolt_advertise.as_deref().unwrap_or("").is_empty()
        {
            return Err(ServerError::Config(
                "OVERGRAPH_BOLT_ADVERTISE_ADDR is required when Bolt listen is not loopback".into(),
            ));
        }
        if let Some(addr) = &cfg.bolt_advertise {
            if addr.starts_with("0.0.0.0:") || addr.starts_with("[::]:") {
                return Err(ServerError::Config(
                    "advertise address must be a client-reachable host:port".into(),
                ));
            }
        }
        if !cfg.bolt_listen.ip().is_loopback() && (cfg.tls_cert.is_none() || cfg.tls_key.is_none())
        {
            return Err(ServerError::Config(
                "Bolt TLS certificate and key are required when listen is not loopback".into(),
            ));
        }
        if !cfg.allow_no_auth && cfg.query_tokens.is_empty() {
            return Err(ServerError::Config(
                "query tokens are required when no-auth is disabled".into(),
            ));
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), ServerError> {
        if !self.bolt_listen.ip().is_loopback()
            && self.bolt_advertise.as_deref().unwrap_or("").is_empty()
        {
            return Err(ServerError::Config(
                "OVERGRAPH_BOLT_ADVERTISE_ADDR is required when Bolt listen is not loopback".into(),
            ));
        }
        if let Some(addr) = &self.bolt_advertise {
            if addr.starts_with("0.0.0.0:") || addr.starts_with("[::]:") || addr.starts_with("*:") {
                return Err(ServerError::Config(
                    "advertise address must be a client-reachable host:port".into(),
                ));
            }
        }
        if !self.bolt_listen.ip().is_loopback()
            && (self.tls_cert.is_none() || self.tls_key.is_none())
        {
            return Err(ServerError::Config(
                "Bolt TLS certificate and key are required when listen is not loopback".into(),
            ));
        }
        if self.tls_cert.is_some() != self.tls_key.is_some() {
            return Err(ServerError::Config(
                "Bolt TLS certificate and key must be set together".into(),
            ));
        }
        if self.http_tls_cert.is_some() != self.http_tls_key.is_some() {
            return Err(ServerError::Config(
                "HTTP TLS certificate and key must be set together".into(),
            ));
        }
        if !self.allow_no_auth && self.query_tokens.is_empty() {
            return Err(ServerError::Config(
                "query tokens are required when no-auth is disabled".into(),
            ));
        }
        if self.allow_no_auth
            && (!self.bolt_listen.ip().is_loopback()
                || !self.http_listen.ip().is_loopback()
                || !self.query_listen.ip().is_loopback())
        {
            return Err(ServerError::Config(
                "no-auth is allowed only on loopback listen addresses".into(),
            ));
        }
        Ok(())
    }
}

fn load_tokens(list_env: &str, file_env: &str) -> Result<Vec<String>, ServerError> {
    let mut out = Vec::new();
    if let Ok(s) = std::env::var(list_env) {
        out.extend(
            s.split(',')
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty()),
        );
    }
    if let Ok(path) = std::env::var(file_env) {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| ServerError::Config(format!("cannot read token file: {e}")))?;
        out.extend(
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(str::to_string),
        );
    }
    Ok(out)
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
