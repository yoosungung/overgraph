use overgraph_indexer::parse_args;

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn parses_sqlite_target() {
    let cli = parse_args(&args(&[
        "overgraph-indexer",
        "--catalog",
        "catalog.db",
        "--index-root",
        "./index",
        "--target",
        "dw",
        "--target-sqlite",
        "dw.db",
    ]))
    .unwrap();
    assert_eq!(cli.target_sqlite.as_deref(), Some("dw.db"));
    assert!(cli.target_postgres.is_none());
}

#[test]
fn parses_postgres_target() {
    let cli = parse_args(&args(&[
        "overgraph-indexer",
        "--catalog",
        "catalog.db",
        "--index-root",
        "./index",
        "--target",
        "dart",
        "--target-postgres",
        "postgres://postgres:postgres@127.0.0.1:5432/postgres",
    ]))
    .unwrap();
    assert_eq!(
        cli.target_postgres.as_deref(),
        Some("postgres://postgres:postgres@127.0.0.1:5432/postgres")
    );
    assert!(cli.target_sqlite.is_none());
}

#[test]
fn rejects_missing_or_duplicate_target_backend() {
    let missing = parse_args(&args(&[
        "overgraph-indexer",
        "--catalog",
        "catalog.db",
        "--index-root",
        "./index",
        "--target",
        "dw",
    ]));
    assert!(missing.is_err());

    let both = parse_args(&args(&[
        "overgraph-indexer",
        "--catalog",
        "catalog.db",
        "--index-root",
        "./index",
        "--target",
        "dw",
        "--target-sqlite",
        "dw.db",
        "--target-postgres",
        "postgres://127.0.0.1/postgres",
    ]));
    assert!(both.is_err());
}
