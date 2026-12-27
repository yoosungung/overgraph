use std::path::Path;
use std::process::ExitCode;

use overgraph_indexer::{build, parse_args, BuildRequest};
use overgraph_target::TargetPool;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let cli = match parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let pool = match (&cli.target_sqlite, &cli.target_postgres) {
        (Some(path), None) => TargetPool::connect_sqlite_readonly(path).await,
        (None, Some(url)) => {
            TargetPool::connect_postgres_readonly_with(url, 8, cli.timeout_ms).await
        }
        _ => {
            eprintln!("exactly one of --target-sqlite or --target-postgres is required");
            return ExitCode::from(2);
        }
    };
    let pool = match pool {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    match build(BuildRequest {
        catalog: Path::new(&cli.catalog),
        index_root: Path::new(&cli.index_root),
        target: &cli.target,
        pool: &pool,
        retain: cli.retain,
        dry_run: cli.dry_run,
    })
    .await
    {
        Ok(report) => {
            println!(
                "generation={} nodes={:?} edges={:?}",
                report.generation_id, report.node_counts, report.edge_counts
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}
