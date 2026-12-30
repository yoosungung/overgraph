use std::collections::HashMap;

use overgraph_engine::{Cell, Engine, Limits};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

async fn engine_with(limits: Limits) -> (tempfile::TempDir, Engine) {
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
        "INSERT INTO product VALUES (10, 'Pen'), (11, 'Ink'), (12, 'Pad'), (13, 'Clip')",
        "INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 1, 10, '3.00'), (102, 2, 11, '1.00'), (103, 1, 11, '4.00'), (104, 1, 12, '5.00'), (105, 1, 13, '6.00')",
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
    let engine = Engine::new(index_root, tpool, limits);
    (dir, engine)
}

#[tokio::test]
async fn both_ends_fixed_one_hop_returns_only_matching_edges() {
    let (_dir, engine) = engine_with(Limits::default()).await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer {customer_id: 1})-[r:BOUGHT]->(p:Product {product_id: 10}) RETURN r.sale_id ORDER BY r.sale_id",
            HashMap::new(),
        )
        .await
        .unwrap();
    let sales: Vec<i64> = out
        .rows
        .iter()
        .map(|row| match row[0] {
            Cell::Int(n) => n,
            _ => panic!("sale_id"),
        })
        .collect();
    assert_eq!(sales, vec![100, 101]);

    let miss = engine
        .execute(
            "dw",
            "MATCH (c:Customer {customer_id: 1})-[r:BOUGHT]->(p:Product {product_id: 99}) RETURN r.sale_id",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert!(miss.rows.is_empty(), "{miss:?}");
}

#[tokio::test]
async fn both_ends_fixed_one_hop_is_existence_check_under_intermediate_budget() {
    let (_dir, engine) = engine_with(Limits {
        max_intermediate_rows: 2,
        ..Limits::default()
    })
    .await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer {customer_id: 1})-[r:BOUGHT]->(p:Product {product_id: 10}) RETURN r.sale_id ORDER BY r.sale_id",
            HashMap::new(),
        )
        .await
        .unwrap();
    let sales: Vec<i64> = out
        .rows
        .iter()
        .map(|row| match row[0] {
            Cell::Int(n) => n,
            _ => panic!("sale_id"),
        })
        .collect();
    assert_eq!(sales, vec![100, 101]);
}

#[tokio::test]
async fn start_key_pushdown_still_expands_neighbors() {
    let (_dir, engine) = engine_with(Limits::default()).await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer {customer_id: 1})-[r:BOUGHT]->(p:Product) RETURN p.product_id ORDER BY p.product_id, r.sale_id",
            HashMap::new(),
        )
        .await
        .unwrap();
    let products: Vec<i64> = out
        .rows
        .iter()
        .map(|row| match row[0] {
            Cell::Int(n) => n,
            _ => panic!("product_id"),
        })
        .collect();
    assert_eq!(products, vec![10, 10, 11, 12, 13]);
}
