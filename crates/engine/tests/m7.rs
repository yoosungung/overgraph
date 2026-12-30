use std::collections::HashMap;

use overgraph_engine::{parse, Cell, Engine};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::{TargetPool, TargetValue};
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
        "INSERT INTO customer VALUES (1, 'KR', 'ACTIVE'), (2, 'KR', 'ACTIVE')",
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
fn parses_node_only_unwind_optional_with_and_rel_props() {
    parse("MATCH (c:Customer {customer_id: 1}) RETURN c.status_code").unwrap();
    parse("UNWIND $bindings AS b MATCH (c:Customer {customer_id: b.customer_id}) RETURN c.status_code")
        .unwrap();
    parse("MATCH (c:Customer {customer_id: 1}) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_name")
        .unwrap();
    parse("MATCH (c:Customer)-[:BOUGHT]->(p:Product) WITH p.product_name AS name RETURN name")
        .unwrap();
    parse("MATCH (c:Customer)-[r:BOUGHT {sale_id: 100}]->(p:Product) RETURN r.amount").unwrap();
}

#[tokio::test]
async fn node_only_match_filters_and_returns_properties() {
    let (_dir, engine) = world().await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer {customer_id: 1}) RETURN c.status_code",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        out.rows,
        vec![vec![Cell::String("ACTIVE".into())]],
        "{out:?}"
    );
    let two = engine
        .execute(
            "dw",
            "MATCH (c:Customer {customer_id: 2}) RETURN c.status_code",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        two.rows,
        vec![vec![Cell::String("ACTIVE".into())]],
        "{two:?}"
    );
}

#[tokio::test]
async fn unwind_bindings_match_nodes() {
    let (_dir, engine) = world().await;
    let mut params = HashMap::new();
    params.insert(
        "bindings".into(),
        TargetValue::List(vec![
            TargetValue::Map(HashMap::from([("customer_id".into(), TargetValue::Int(1))])),
            TargetValue::Map(HashMap::from([("customer_id".into(), TargetValue::Int(2))])),
        ]),
    );
    let out = engine
        .execute(
            "dw",
            "UNWIND $bindings AS b MATCH (c:Customer {customer_id: b.customer_id}) RETURN c.customer_id ORDER BY c.customer_id",
            params,
        )
        .await
        .unwrap();
    assert_eq!(
        out.rows,
        vec![vec![Cell::Int(1)], vec![Cell::Int(2)]],
        "{out:?}"
    );
}

#[tokio::test]
async fn optional_match_keeps_unmatched_rows() {
    let (_dir, engine) = world().await;
    let hit = engine
        .execute(
            "dw",
            "MATCH (c:Customer {customer_id: 1}) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_name ORDER BY p.product_name",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(hit.rows.len(), 2, "{hit:?}");

    let miss = engine
        .execute(
            "dw",
            "MATCH (c:Customer {customer_id: 2}) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_name",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(miss.rows, vec![vec![Cell::Int(2), Cell::Null]], "{miss:?}");
}

#[tokio::test]
async fn with_projects_then_return() {
    let (_dir, engine) = world().await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[:BOUGHT]->(p:Product) WITH p.product_name AS name RETURN name",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.rows.len(), 2, "{out:?}");
    assert!(out.rows.iter().all(|r| r[0] == Cell::String("Pen".into())));
}

#[tokio::test]
async fn relationship_inline_properties_filter_edges() {
    let (_dir, engine) = world().await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[r:BOUGHT {sale_id: 100}]->(p:Product) RETURN r.amount",
            HashMap::new(),
        )
        .await
        .unwrap();
    match &out.rows[0][0] {
        Cell::Decimal(d) => assert_eq!(d.to_string(), "12.50", "{out:?}"),
        other => panic!("amount must stay Decimal, got {other:?} in {out:?}"),
    }
}
