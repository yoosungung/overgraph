use std::collections::HashMap;

use overgraph_engine::{parse, Cell, Engine};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::{TargetPool, TargetValue};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;
use uuid::Uuid;

fn extra_docs() -> Vec<serde_json::Value> {
    vec![
        json!({
            "kind": "table", "name": "account", "target": "dw", "db": "dw", "schema": "main", "table": "account",
            "columns": [
                {"name": "account_id", "type": "uuid", "nullable": false},
                {"name": "opened_on", "type": "date", "nullable": false},
                {"name": "balance", "type": "numeric", "nullable": false},
                {"name": "created_at", "type": "timestamp", "nullable": false}
            ],
            "pk": ["account_id"], "fk": [], "scope_filter": null, "default_filter": null
        }),
        json!({
            "kind": "view", "name": "account", "target": "dw", "combine": "join",
            "sources": [{"kind": "table", "table": "account"}], "joins": [],
            "columns": [
                {"name": "account_id", "mappings": [{"source": "account", "column": "account_id"}]},
                {"name": "opened_on", "mappings": [{"source": "account", "column": "opened_on"}]},
                {"name": "balance", "mappings": [{"source": "account", "column": "balance"}]},
                {"name": "created_at", "mappings": [{"source": "account", "column": "created_at"}]}
            ]
        }),
        json!({"kind": "node", "name": "Account", "target": "dw", "view": "account", "key": ["account_id"], "properties": ["opened_on", "balance", "created_at"]}),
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
        "CREATE TABLE account (account_id TEXT PRIMARY KEY, opened_on TEXT NOT NULL, balance NUMERIC NOT NULL, created_at TEXT NOT NULL)",
        "INSERT INTO region VALUES ('KR', 'Korea'), ('US', 'USA')",
        "INSERT INTO customer VALUES (1, 'KR', 'ACTIVE'), (2, 'KR', 'ACTIVE'), (4, 'US', 'ACTIVE'), (5, 'KR', 'ACTIVE')",
        "INSERT INTO product VALUES (10, 'Pen'), (11, 'Notebook')",
        "INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 1, 10, '3.00')",
        "INSERT INTO account VALUES ('550e8400-e29b-41d4-a716-446655440000', '2026-01-02', 12.50, '2026-01-02 03:04:05')",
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

async fn q(engine: &Engine, cypher: &str) -> overgraph_engine::QueryOutput {
    engine
        .execute("dw", cypher, HashMap::new())
        .await
        .unwrap_or_else(|e| panic!("{cypher}: {e}"))
}

#[test]
fn parse_accepts_union_and_rejects_mixed_or_mismatched_writes() {
    parse(
        "MATCH (c:Customer) RETURN c.customer_id AS id UNION MATCH (p:Product) RETURN p.product_id AS id",
    )
    .unwrap();
    assert!(parse(
        "MATCH (c:Customer) RETURN c.customer_id AS id UNION MATCH (p:Product) RETURN p.product_id AS id UNION ALL MATCH (c:Customer) RETURN c.customer_id AS id",
    )
    .is_err());
    parse("MATCH (c:Customer) WHERE c.created_at IS NULL RETURN c.customer_id").unwrap();
    parse("MATCH (c:Customer) WHERE c.is_deleted = false RETURN c.customer_id").unwrap();
}

#[tokio::test]
async fn created_at_identifier_is_not_rejected_as_write() {
    let (_dir, engine) = world().await;
    let out = engine
        .execute(
            "dw",
            "MATCH (a:Account) RETURN a.created_at",
            HashMap::new(),
        )
        .await
        .expect("created_at must not trip write rejection");
    assert_eq!(out.rows.len(), 1, "{out:?}");
}

#[tokio::test]
async fn union_and_union_all_rows() {
    let (_dir, engine) = world().await;
    let unioned = q(
        &engine,
        "MATCH (c:Customer) RETURN c.customer_id AS id UNION MATCH (c:Customer) WHERE c.customer_id = 1 RETURN c.customer_id AS id",
    )
    .await;
    let mut ids: Vec<i64> = unioned
        .rows
        .iter()
        .map(|r| match r[0] {
            Cell::Int(n) => n,
            ref other => panic!("{other:?}"),
        })
        .collect();
    ids.sort();
    assert_eq!(ids, vec![1, 2, 4, 5], "{unioned:?}");

    let all = q(
        &engine,
        "MATCH (c:Customer) RETURN c.customer_id AS id UNION ALL MATCH (c:Customer) WHERE c.customer_id = 1 RETURN c.customer_id AS id",
    )
    .await;
    assert_eq!(all.rows.len(), 5, "{all:?}");

    let mismatch = engine
        .execute(
            "dw",
            "MATCH (c:Customer) RETURN c.customer_id AS id UNION MATCH (c:Customer) RETURN c.region_name AS name",
            HashMap::new(),
        )
        .await
        .unwrap_err();
    assert!(
        mismatch.to_string().to_lowercase().contains("union")
            || mismatch.to_string().contains("column"),
        "{mismatch}"
    );
}

#[tokio::test]
async fn count_distinct_min_max_contains_ends_with() {
    let (_dir, engine) = world().await;
    let distinct = q(
        &engine,
        "MATCH (c:Customer) RETURN count(DISTINCT c.region_name) AS n",
    )
    .await;
    assert_eq!(distinct.rows[0][0], Cell::Int(2), "{distinct:?}");

    let minmax = q(
        &engine,
        "MATCH (c:Customer) RETURN min(c.customer_id) AS lo, max(c.customer_id) AS hi",
    )
    .await;
    assert_eq!(
        minmax.rows,
        vec![vec![Cell::Int(1), Cell::Int(5)]],
        "{minmax:?}"
    );

    let contains = q(
        &engine,
        "MATCH (c:Customer) WHERE c.region_name CONTAINS 'ore' RETURN c.customer_id ORDER BY c.customer_id",
    )
    .await;
    let contains_ids: Vec<i64> = contains
        .rows
        .iter()
        .map(|r| match r[0] {
            Cell::Int(n) => n,
            ref other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(contains_ids, vec![1, 2, 5], "{contains:?}");

    let ends = q(
        &engine,
        "MATCH (c:Customer) WHERE c.region_name ENDS WITH 'SA' RETURN c.customer_id",
    )
    .await;
    assert_eq!(ends.rows, vec![vec![Cell::Int(4)]], "{ends:?}");
}

#[tokio::test]
async fn dw_types_and_string_params_are_preserved() {
    let (_dir, engine) = world().await;
    let row = q(
        &engine,
        "MATCH (a:Account) RETURN a.account_id, a.opened_on, a.balance, a.created_at",
    )
    .await;
    assert_eq!(row.rows.len(), 1, "{row:?}");
    match &row.rows[0][0] {
        Cell::Uuid(u) => assert_eq!(
            *u,
            Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap()
        ),
        other => panic!("account_id must stay Uuid, got {other:?} in {row:?}"),
    }
    match &row.rows[0][2] {
        Cell::Decimal(d) => assert_eq!(*d, Decimal::from_str_exact("12.50").unwrap()),
        other => panic!("balance must stay Decimal, got {other:?} in {row:?}"),
    }
    match &row.rows[0][1] {
        Cell::Date(_) => {}
        other => panic!("opened_on must stay Date, got {other:?} in {row:?}"),
    }

    let mut params = HashMap::new();
    params.insert(
        "id".into(),
        TargetValue::String("550e8400-e29b-41d4-a716-446655440000".into()),
    );
    let filtered = engine
        .execute(
            "dw",
            "MATCH (a:Account) WHERE a.account_id = $id RETURN a.balance",
            params,
        )
        .await
        .unwrap();
    assert_eq!(filtered.rows.len(), 1, "{filtered:?}");
}
