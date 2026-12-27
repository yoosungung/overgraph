use crate::error::IndexerError;

#[derive(Debug, Clone)]
pub struct Cli {
    pub catalog: String,
    pub index_root: String,
    pub target: String,
    pub target_sqlite: Option<String>,
    pub target_postgres: Option<String>,
    pub retain: usize,
    pub dry_run: bool,
    pub timeout_ms: u64,
}

pub fn parse_args(args: &[String]) -> Result<Cli, IndexerError> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "overgraph-indexer --catalog <path> --index-root <path> --target <id> (--target-sqlite <path> | --target-postgres <url>) [--retain N] [--timeout-ms N] [--dry-run]"
        );
        std::process::exit(0);
    }
    let mut catalog = None;
    let mut index_root = None;
    let mut target = None;
    let mut target_sqlite = None;
    let mut target_postgres = None;
    let mut retain = 2usize;
    let mut dry_run = false;
    let mut timeout_ms = 0u64;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--catalog" => {
                catalog = args.get(i + 1).cloned();
                i += 2;
            }
            "--index-root" => {
                index_root = args.get(i + 1).cloned();
                i += 2;
            }
            "--target" => {
                target = args.get(i + 1).cloned();
                i += 2;
            }
            "--target-sqlite" => {
                target_sqlite = args.get(i + 1).cloned();
                i += 2;
            }
            "--target-postgres" => {
                target_postgres = args.get(i + 1).cloned();
                i += 2;
            }
            "--retain" => {
                retain = args
                    .get(i + 1)
                    .ok_or_else(|| IndexerError::Args("--retain needs a value".into()))?
                    .parse()
                    .map_err(|_| IndexerError::Args("invalid --retain".into()))?;
                i += 2;
            }
            "--timeout-ms" => {
                timeout_ms = args
                    .get(i + 1)
                    .ok_or_else(|| IndexerError::Args("--timeout-ms needs a value".into()))?
                    .parse()
                    .map_err(|_| IndexerError::Args("invalid --timeout-ms".into()))?;
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            other => return Err(IndexerError::Args(format!("unknown argument {other}"))),
        }
    }
    let cli = Cli {
        catalog: catalog.ok_or_else(|| IndexerError::Args("--catalog required".into()))?,
        index_root: index_root.ok_or_else(|| IndexerError::Args("--index-root required".into()))?,
        target: target.ok_or_else(|| IndexerError::Args("--target required".into()))?,
        target_sqlite,
        target_postgres,
        retain,
        dry_run,
        timeout_ms,
    };
    match (&cli.target_sqlite, &cli.target_postgres) {
        (Some(_), None) | (None, Some(_)) => Ok(cli),
        (None, None) => Err(IndexerError::Args(
            "exactly one of --target-sqlite or --target-postgres is required".into(),
        )),
        (Some(_), Some(_)) => Err(IndexerError::Args(
            "use only one of --target-sqlite or --target-postgres".into(),
        )),
    }
}
