use std::collections::HashMap;

use overgraph_engine::{Cancel, Engine};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

async fn engine() -> (tempfile::TempDir, Engine) {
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
        "INSERT INTO customer VALUES (1, 'KR', 'ACTIVE')",
        "INSERT INTO product VALUES (10, 'Pen')",
        "INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 1, 10, '3.00')",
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
    let engine = Engine::new(index_root, tpool, overgraph_engine::Limits::default());
    (dir, engine)
}

#[tokio::test]
async fn cancelled_query_fails_without_partial_rows() {
    let (_dir, engine) = engine().await;
    let cancel = Cancel::new();
    cancel.cancel();
    let err = engine
        .execute_with_cancel(
            "dw",
            "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN c.customer_id",
            HashMap::new(),
            cancel,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cancel"), "{err}");
}

#[tokio::test]
async fn execute_still_returns_rows_after_yield_hooks() {
    let (_dir, engine) = engine().await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN p.product_id",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.rows.len(), 2);
    let (memory, _age) = engine.index_stats("dw").unwrap();
    assert!(memory > 0);
}
