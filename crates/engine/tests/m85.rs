use std::collections::HashMap;

use overgraph_engine::{parse, Cell, Engine};
use overgraph_index::{list_generations, GenerationStore};
use overgraph_indexer::{build, rollback_generation, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

async fn world() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    std::path::PathBuf,
    Engine,
) {
    let dir = tempfile::tempdir().unwrap();
    let catalog_path = dir.path().join("catalog.db");
    let dw = dir.path().join("dw.db");
    let index_root = dir.path().join("index");
    let store = CatalogStore::open(&catalog_path).await.unwrap();
    for mut doc in example_docs() {
        if doc["kind"] == "table" {
            doc["schema"] = json!("main");
        }
        store.create(doc).await.unwrap();
    }
    let url = format!("sqlite://{}?mode=rwc", dw.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    for stmt in [
        "CREATE TABLE customer (customer_id INTEGER PRIMARY KEY, region_code TEXT NOT NULL, status_code TEXT NOT NULL)",
        "CREATE TABLE region (region_code TEXT PRIMARY KEY, region_name TEXT NOT NULL)",
        "CREATE TABLE product (product_id INTEGER PRIMARY KEY, product_name TEXT NOT NULL)",
        "CREATE TABLE sales_history (sale_id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL, product_id INTEGER NOT NULL, amount TEXT NOT NULL)",
        "INSERT INTO region VALUES ('KR', 'Korea')",
        "INSERT INTO customer VALUES (1, 'KR', 'ACTIVE'), (2, 'KR', 'ACTIVE')",
        "INSERT INTO product VALUES (10, 'Pen')",
        "INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 2, 10, '3.00')",
    ] {
        sqlx::query(stmt).execute(&pool).await.unwrap();
    }
    pool.close().await;
    let tpool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
    build(BuildRequest {
        catalog: &catalog_path,
        index_root: &index_root,
        target: "dw",
        pool: &tpool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    let engine = Engine::new(
        index_root.clone(),
        tpool,
        overgraph_engine::Limits::default(),
    );
    (dir, index_root, dw, engine)
}

async fn q(engine: &Engine, cypher: &str) -> overgraph_engine::QueryOutput {
    engine
        .execute("dw", cypher, HashMap::new())
        .await
        .unwrap_or_else(|e| panic!("{cypher}: {e}"))
}

#[tokio::test]
async fn generation_store_reuses_pin_until_current_changes() {
    let (_dir, index_root, _dw, engine) = world().await;
    let store = GenerationStore::new(&index_root);
    let first = store.pin("dw").unwrap();
    let second = store.pin("dw").unwrap();
    assert!(std::sync::Arc::ptr_eq(&first, &second));
    let out = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_id",
    )
    .await;
    assert_eq!(out.rows.len(), 2);
}

#[tokio::test]
async fn hop_query_returns_keys_without_ghost_rows_after_target_delete() {
    let (_dir, index_root, dw, engine) = world().await;
    let url = format!("sqlite://{}?mode=rwc", dw.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    sqlx::query("DELETE FROM customer WHERE customer_id = 1")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let props = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN c.customer_id, c.status_code, p.product_name",
    )
    .await;
    assert_eq!(props.rows.len(), 1, "{props:?}");
    assert_eq!(props.rows[0][0], Cell::Int(2));
    assert_eq!(props.rows[0][1], Cell::String("ACTIVE".into()));
    assert!(props.missing_hydrate_rows >= 1);

    let store = GenerationStore::new(&index_root);
    assert_eq!(store.pin("dw").unwrap().generation_id.len() > 10, true);
}

#[tokio::test]
async fn key_only_return_skips_target_hydrate_when_no_residual_filter() {
    let (_dir, _index_root, dw, engine) = world().await;
    let url = format!("sqlite://{}?mode=rwc", dw.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    sqlx::query("DELETE FROM customer")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let keys = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_id",
    )
    .await;
    assert_eq!(keys.rows.len(), 2, "{keys:?}");
    assert_eq!(keys.missing_hydrate_rows, 0);
}

#[tokio::test]
async fn edge_budget_fails_instead_of_truncating() {
    let (_dir, index_root, dw, _engine) = world().await;
    let tpool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
    let engine = Engine::new(
        index_root,
        tpool,
        overgraph_engine::Limits {
            max_edges: 1,
            ..overgraph_engine::Limits::default()
        },
    );
    let err = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_id",
            HashMap::new(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("edge"), "{err}");
}

#[tokio::test]
async fn generation_id_is_utc_timestamp_with_suffix() {
    let (_dir, index_root, _dw, _engine) = world().await;
    let ids = list_generations(&index_root, "dw").unwrap();
    assert_eq!(ids.len(), 1);
    let id = &ids[0];
    assert!(id.len() > 16, "{id}");
    assert_eq!(&id[8..9], "T");
    assert!(id.contains('Z'), "{id}");
    assert!(!id.chars().all(|c| c.is_ascii_digit()), "{id}");
}

#[tokio::test]
async fn rollback_restores_previous_generation() {
    let (_dir, index_root, dw, _engine) = world().await;
    let first = list_generations(&index_root, "dw").unwrap()[0].clone();
    let url = format!("sqlite://{}?mode=rwc", dw.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    sqlx::query("INSERT INTO customer VALUES (3, 'KR', 'ACTIVE')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sales_history VALUES (102, 3, 10, '1.00')")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let catalog = _dir.path().join("catalog.db");
    let tpool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
    build(BuildRequest {
        catalog: &catalog,
        index_root: &index_root,
        target: "dw",
        pool: &tpool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    rollback_generation(&index_root, "dw", &first).unwrap();
    let engine = Engine::new(index_root, tpool, overgraph_engine::Limits::default());
    let out = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN c.customer_id",
    )
    .await;
    let mut ids: Vec<i64> = out
        .rows
        .iter()
        .map(|r| match r[0] {
            Cell::Int(n) => n,
            _ => panic!("id"),
        })
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids, vec![1, 2]);
    let _ = parse("MATCH (n:Customer) RETURN n.customer_id").unwrap();
}
