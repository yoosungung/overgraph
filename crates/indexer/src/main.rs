use std::path::Path;
use std::process::ExitCode;

use overgraph_index::{list_generations, read_current};
use overgraph_indexer::{build, parse_command, rollback_generation, BuildRequest, Command};
use overgraph_target::TargetPool;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let command = match parse_command(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match command {
        Command::ListGenerations { index_root, target } => {
            match list_generations(Path::new(&index_root), &target) {
                Ok(ids) => {
                    let current = read_current(Path::new(&index_root), &target)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    for id in ids {
                        if id == current {
                            println!("{id} current");
                        } else {
                            println!("{id}");
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        Command::Rollback {
            index_root,
            target,
            generation,
        } => match rollback_generation(Path::new(&index_root), &target, &generation) {
            Ok(()) => {
                println!("current={generation}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(1)
            }
        },
        Command::Build(cli) => run_build(cli).await,
    }
}

async fn run_build(cli: overgraph_indexer::Cli) -> ExitCode {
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
