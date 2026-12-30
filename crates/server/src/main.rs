use std::path::PathBuf;

use overgraph_server::cli::parse_args;
use overgraph_server::config::Config;
use overgraph_server::start;

#[tokio::main]
async fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();
    let args: Vec<String> = std::env::args().collect();
    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("overgraph-server: {e}");
            eprintln!("usage: overgraph-server [--config <path>]");
            std::process::exit(2);
        }
    };
    let config_path = cli.config.as_ref().map(PathBuf::from);
    let config = match Config::load(config_path.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("overgraph-server: {e}");
            std::process::exit(2);
        }
    };
    let running = match start(config).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("overgraph-server: {e}");
            eprintln!(
                "hint: check OVERGRAPH_CATALOG_PATH, OVERGRAPH_INDEX_ROOT, target url_env, and listen addresses"
            );
            std::process::exit(1);
        }
    };
    tracing::info!(
        http = %running.http_addr,
        query = %running.query_addr,
        bolt = %running.bolt_addr,
        ops = ?running.ops_addr,
        "overgraph-server listening"
    );
    wait_for_shutdown().await;
    running.shutdown().await;
}

async fn wait_for_shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
