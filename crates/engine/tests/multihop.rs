use std::collections::HashMap;

use overgraph_engine::{parse, Engine};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

fn extra_docs() -> Vec<serde_json::Value> {
    vec![
        json!({
            "kind": "table", "name": "category", "target": "dw", "db": "dw", "schema": "main", "table": "category",
            "columns": [{"name": "category_id", "type": "integer", "nullable": false}, {"name": "category_name", "type": "text", "nullable": false}],
            "pk": ["category_id"], "fk": [], "scope_filter": null, "default_filter": null
        }),
        json!({
            "kind": "table", "name": "product_category", "target": "dw", "db": "dw", "schema": "main", "table": "product_category",
            "columns": [{"name": "product_id", "type": "integer", "nullable": false}, {"name": "category_id", "type": "integer", "nullable": false}],
            "pk": ["product_id"], "fk": [], "scope_filter": null, "default_filter": null
        }),
        json!({
            "kind": "table", "name": "knows", "target": "dw", "db": "dw", "schema": "main", "table": "knows",
            "columns": [{"name": "src_id", "type": "integer", "nullable": false}, {"name": "dst_id", "type": "integer", "nullable": false}],
            "pk": [], "fk": [], "scope_filter": null, "default_filter": null
        }),
        json!({
            "kind": "view", "name": "category", "target": "dw", "combine": "join",
            "sources": [{"kind": "table", "table": "category"}], "joins": [],
            "columns": [
                {"name": "category_id", "mappings": [{"source": "category", "column": "category_id"}]},
                {"name": "category_name", "mappings": [{"source": "category", "column": "category_name"}]}
            ]
        }),
        json!({
            "kind": "view", "name": "product_category", "target": "dw", "combine": "join",
            "sources": [{"kind": "table", "table": "product_category"}], "joins": [],
            "columns": [
                {"name": "product_id", "mappings": [{"source": "product_category", "column": "product_id"}]},
                {"name": "category_id", "mappings": [{"source": "product_category", "column": "category_id"}]}
            ]
        }),
        json!({
            "kind": "view", "name": "knows", "target": "dw", "combine": "join",
            "sources": [{"kind": "table", "table": "knows"}], "joins": [],
            "columns": [
                {"name": "src_id", "mappings": [{"source": "knows", "column": "src_id"}]},
                {"name": "dst_id", "mappings": [{"source": "knows", "column": "dst_id"}]}
            ]
        }),
        json!({"kind": "node", "name": "Category", "target": "dw", "view": "category", "key": ["category_id"], "properties": ["category_name"]}),
        json!({"kind": "edge", "name": "IN_CATEGORY", "target": "dw", "view": "product_category", "from": "Product", "to": "Category", "from_key": ["product_id"], "to_key": ["category_id"]}),
        json!({"kind": "edge", "name": "KNOWS", "target": "dw", "view": "knows", "from": "Customer", "to": "Customer", "from_key": ["src_id"], "to_key": ["dst_id"]}),
    ]
}

async fn world() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().unwrap();
    let catalog_path = dir.path().join("catalog.db");
    let dw = dir.path().join("dw.db");
    let index_root = dir.path().join("index");
    let store = CatalogStore::open(&catalog_path).await.unwrap();
    for mut doc in example_docs().into_iter().chain(extra_docs()) {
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
        "CREATE TABLE category (category_id INTEGER PRIMARY KEY, category_name TEXT NOT NULL)",
        "CREATE TABLE product_category (product_id INTEGER NOT NULL, category_id INTEGER NOT NULL)",
        "CREATE TABLE knows (src_id INTEGER NOT NULL, dst_id INTEGER NOT NULL)",
        "INSERT INTO region VALUES ('KR', 'Korea')",
        "INSERT INTO customer VALUES (1, 'KR', 'ACTIVE'), (2, 'KR', 'ACTIVE'), (3, 'KR', 'ACTIVE')",
        "INSERT INTO product VALUES (10, 'Pen')",
        "INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 1, 10, '3.00')",
        "INSERT INTO category VALUES (7, 'Office')",
        "INSERT INTO product_category VALUES (10, 7)",
        "INSERT INTO knows VALUES (1, 2), (2, 3)",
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
fn rejects_unbounded_and_open_varlen() {
    assert!(parse("MATCH (a:Customer)-[:KNOWS*]->(b:Customer) RETURN b.customer_id").is_err());
    assert!(parse("MATCH (a:Customer)-[:KNOWS*1..]->(b:Customer) RETURN b.customer_id").is_err());
}

#[tokio::test]
async fn chain_preserves_multi_edge_cardinality() {
    let (_dir, engine) = world().await;
    let out = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[:BOUGHT]->(p:Product)-[:IN_CATEGORY]->(g:Category) RETURN c.customer_id, g.category_name",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.rows.len(), 2, "{out:?}");
}

#[tokio::test]
async fn varlen_reachability_includes_min_hops() {
    let (_dir, engine) = world().await;
    let out = engine
        .execute(
            "dw",
            "MATCH (a:Customer)-[:KNOWS*1..2]->(b:Customer) WHERE a.customer_id = 1 RETURN b.customer_id ORDER BY b.customer_id",
            HashMap::new(),
        )
        .await
        .unwrap();
    let ids: Vec<_> = out.rows.iter().map(|r| r[0].clone()).collect();
    assert_eq!(
        ids,
        vec![
            overgraph_engine::Cell::Int(2),
            overgraph_engine::Cell::Int(3)
        ],
        "{out:?}"
    );

    let two = engine
        .execute(
            "dw",
            "MATCH (a:Customer)-[:KNOWS*2..2]->(b:Customer) WHERE a.customer_id = 1 RETURN b.customer_id",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(two.rows, vec![vec![overgraph_engine::Cell::Int(3)]]);

    let err = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[:BOUGHT*1..2]->(p:Product) RETURN p.product_id",
            HashMap::new(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("from != to"));
}

#[tokio::test]
async fn frontier_limit_is_enforced() {
    let (_dir, mut engine) = world().await;
    engine.limits.max_frontier = 0;
    let err = engine
        .execute(
            "dw",
            "MATCH (a:Customer)-[:KNOWS*1..2]->(b:Customer) WHERE a.customer_id = 1 RETURN b.customer_id",
            HashMap::new(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("frontier"), "{err}");
}
