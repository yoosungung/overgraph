use crate::error::IndexerError;

#[derive(Debug, Clone)]
pub struct Cli {
    pub catalog: String,
    pub index_root: String,
    pub target: String,
    pub target_sqlite: Option<String>,
    pub retain: usize,
    pub dry_run: bool,
}

pub fn parse_args(args: &[String]) -> Result<Cli, IndexerError> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "overgraph-indexer --catalog <path> --index-root <path> --target <id> --target-sqlite <path> [--retain N] [--dry-run]"
        );
        std::process::exit(0);
    }
    let mut catalog = None;
    let mut index_root = None;
    let mut target = None;
    let mut target_sqlite = None;
    let mut retain = 2usize;
    let mut dry_run = false;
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
            "--retain" => {
                retain = args
                    .get(i + 1)
                    .ok_or_else(|| IndexerError::Args("--retain needs a value".into()))?
                    .parse()
                    .map_err(|_| IndexerError::Args("invalid --retain".into()))?;
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            other => return Err(IndexerError::Args(format!("unknown argument {other}"))),
        }
    }
    Ok(Cli {
        catalog: catalog.ok_or_else(|| IndexerError::Args("--catalog required".into()))?,
        index_root: index_root.ok_or_else(|| IndexerError::Args("--index-root required".into()))?,
        target: target.ok_or_else(|| IndexerError::Args("--target required".into()))?,
        target_sqlite,
        retain,
        dry_run,
    })
}
