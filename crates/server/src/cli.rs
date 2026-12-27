use crate::error::ServerError;

#[derive(Debug, Clone)]
pub struct Cli {
    pub config: Option<String>,
}

pub fn parse_args(args: &[String]) -> Result<Cli, ServerError> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("overgraph-server [--config <path>]");
        println!("HTTP /api/meta · /api/databases and Bolt 5.1–5.4 read Cypher");
        std::process::exit(0);
    }
    let mut config = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                config = args.get(i + 1).cloned();
                if config.is_none() {
                    return Err(ServerError::Args("--config needs a value".into()));
                }
                i += 2;
            }
            other => return Err(ServerError::Args(format!("unknown argument {other}"))),
        }
    }
    Ok(Cli { config })
}
