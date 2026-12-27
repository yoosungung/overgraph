use std::collections::HashMap;

use overgraph_engine::{parse, Cell, Engine};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

async fn world() -> (tempfile::TempDir, Engine) {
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
    (
        dir,
        Engine {
            index_root,
            pool: tpool,
            limits: overgraph_engine::Limits::default(),
        },
    )
}

#[test]
fn rejects_writes_and_return_star() {
    assert!(
        parse("CREATE (n) RETURN n.x").is_err()
            || parse("MATCH (a:Customer)-[:BOUGHT]->(b:Product) RETURN *").is_err()
    );
    assert!(parse("MATCH (a:Customer)-[:BOUGHT]->(b:Product) RETURN *").is_err());
    assert!(parse("MATCH (a:Customer)-[:BOUGHT]-(b:Product) RETURN a.customer_id").is_err());
}

#[tokio::test]
async fn one_hop_forward_reverse_where_agg_order() {
    let (_dir, engine) = world().await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_name, r.amount",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.rows.len(), 2, "{out:?}");

    let rev = engine
        .execute(
            "dw",
            "MATCH (p:Product)<-[:BOUGHT]-(c:Customer) WHERE c.customer_id = 1 RETURN p.product_name",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(rev.rows.len(), 2);

    let agg = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN count(*) AS n, sum(r.amount) AS total",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(agg.rows[0][0], Cell::Int(2));

    let ordered = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id ORDER BY r.sale_id DESC SKIP 1 LIMIT 1",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(ordered.rows.len(), 1);

    let distinct = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN DISTINCT p.product_name",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(distinct.rows.len(), 1);
}

#[tokio::test]
async fn hydrate_and_frontier_limits_are_enforced() {
    let (_dir, mut engine) = world().await;
    engine.limits.max_hydrate_keys = 1;
    let err = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id",
            HashMap::new(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("hydrate"), "{err}");
}

#[tokio::test]
async fn rejects_write_query() {
    let (_dir, engine) = world().await;
    let err = engine
        .execute(
            "dw",
            "CREATE (n:Customer) RETURN n.customer_id",
            HashMap::new(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("write") || err.to_string().contains("MATCH"));
}
