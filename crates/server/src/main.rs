use std::path::PathBuf;

use overgraph_server::cli::parse_args;
use overgraph_server::config::Config;
use overgraph_server::start;

#[tokio::main]
async fn main() {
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
    let bolt = config.bolt_listen;
    let http = config.http_listen;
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
    eprintln!(
        "overgraph-server http={} bolt={}",
        running.http_addr, running.bolt_addr
    );
    let _ = (bolt, http);
    let _ = tokio::signal::ctrl_c().await;
}
