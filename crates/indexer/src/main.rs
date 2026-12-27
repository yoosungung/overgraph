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
    let sqlite = match cli.target_sqlite {
        Some(p) => p,
        None => {
            eprintln!("--target-sqlite required in first range");
            return ExitCode::from(2);
        }
    };
    let pool = match TargetPool::connect_sqlite_readonly(&sqlite).await {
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
