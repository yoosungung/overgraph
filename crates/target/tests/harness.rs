use futures::StreamExt;
use overgraph_mapping::links::example_docs;
use overgraph_target::{
    assert_read_select, compile_view_select, hydrate_by_keys, select_start_keys,
    stream_view_columns, Dialect, TargetPool, TargetValue,
};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePoolOptions;

fn sqlite_docs() -> Vec<Value> {
    example_docs()
        .into_iter()
        .map(|mut d| {
            if d["kind"] == "table" {
                d["schema"] = json!("main");
            }
            d
        })
        .collect()
}

async fn seed_sqlite(path: &std::path::Path) {
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    for stmt in [
        "CREATE TABLE customer (customer_id INTEGER PRIMARY KEY, region_code TEXT NOT NULL, status_code TEXT NOT NULL)",
        "CREATE TABLE region (region_code TEXT PRIMARY KEY, region_name TEXT NOT NULL)",
        "CREATE TABLE product (product_id INTEGER PRIMARY KEY, product_name TEXT NOT NULL)",
        "CREATE TABLE sales_history (sale_id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL, product_id INTEGER NOT NULL, amount TEXT NOT NULL)",
        "CREATE TABLE dw_types (id INTEGER PRIMARY KEY, flag INTEGER, amount TEXT, happened_on TEXT, happened_at TEXT, uid TEXT)",
        "INSERT INTO region VALUES ('KR', 'Korea')",
        "INSERT INTO customer VALUES (1, 'KR', 'ACTIVE'), (2, 'KR', 'INACTIVE')",
        "INSERT INTO product VALUES (10, 'Pen')",
        "INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 1, 10, '3.00')",
        "INSERT INTO dw_types VALUES (1, 1, '9.99', '2026-01-02', '2026-01-02 03:04:05', '550e8400-e29b-41d4-a716-446655440000')",
    ] {
        sqlx::query(stmt).execute(&pool).await.unwrap();
    }
    pool.close().await;
}

async fn sqlite_fixture() -> (tempfile::TempDir, TargetPool, Vec<Value>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dw.db");
    seed_sqlite(&path).await;
    let pool = TargetPool::connect_sqlite_readonly(&path).await.unwrap();
    (dir, pool, sqlite_docs())
}

#[tokio::test]
async fn sqlite_readonly_rejects_write() {
    let (_dir, pool, _) = sqlite_fixture().await;
    let err = pool
        .execute_write_should_fail("INSERT INTO product VALUES (11, 'X')")
        .await
        .unwrap_err();
    let msg = err.to_string().to_lowercase();
    assert!(
        msg.contains("readonly")
            || msg.contains("read-only")
            || msg.contains("query_only")
            || msg.contains("attempt to write")
    );
}

#[test]
fn guard_rejects_write_and_multi_statement() {
    assert!(assert_read_select("DELETE FROM customer").is_err());
    assert!(assert_read_select("SELECT 1; SELECT 2").is_err());
    assert!(assert_read_select("SELECT 1").is_ok());
}

#[test]
fn compile_identity_join_and_sqlite_main() {
    let docs = sqlite_docs();
    let identity = compile_view_select(Dialect::Sqlite, &docs, "customer", None).unwrap();
    assert!(identity.sql.contains("FROM"));
    let join = compile_view_select(
        Dialect::Sqlite,
        &docs,
        "customer_region",
        Some(&["customer_id".into(), "region_name".into()]),
    )
    .unwrap();
    assert!(join.sql.to_uppercase().contains("JOIN"));
    let pg_docs = example_docs();
    let pg = compile_view_select(Dialect::Postgres, &pg_docs, "product", None).unwrap();
    assert!(pg.sql.contains("\"sales\".\"product\""));
}

#[tokio::test]
async fn sqlite_stream_hydrate_and_start_keys() {
    let (_dir, pool, docs) = sqlite_fixture().await;
    let cols = vec!["customer_id".into(), "region_name".into()];
    let mut stream = stream_view_columns(&pool, &docs, "customer_region", &cols)
        .await
        .unwrap();
    let mut n = 0;
    while let Some(row) = stream.next().await {
        let row = row.unwrap();
        assert_eq!(row.len(), 2);
        n += 1;
    }
    assert_eq!(n, 1, "default_filter keeps only ACTIVE customer");

    let rows = hydrate_by_keys(
        &pool,
        &docs,
        "sales_history",
        &["sale_id".into(), "amount".into()],
        &["sale_id".into()],
        &[vec![TargetValue::Int(100)], vec![TargetValue::Int(101)]],
        10,
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);

    let keys = select_start_keys(
        &pool,
        &docs,
        "customer_region",
        &["customer_id".into()],
        &[("region_name".into(), TargetValue::String("Korea".into()))],
        10,
    )
    .await
    .unwrap();
    assert_eq!(keys, vec![vec![TargetValue::Int(1)]]);
}

#[tokio::test]
async fn sqlite_decodes_numeric_text() {
    let (_dir, pool, _) = sqlite_fixture().await;
    let docs = vec![
        json!({
            "kind": "table",
            "name": "dw_types",
            "target": "dw",
            "db": "dw",
            "schema": "main",
            "table": "dw_types",
            "columns": [
                {"name": "id", "type": "integer", "nullable": false},
                {"name": "amount", "type": "numeric", "nullable": false}
            ],
            "pk": ["id"],
            "fk": [],
            "scope_filter": null,
            "default_filter": null
        }),
        json!({
            "kind": "view",
            "name": "dw_types",
            "target": "dw",
            "combine": "join",
            "sources": [{"kind": "table", "table": "dw_types"}],
            "joins": [],
            "columns": [
                {"name": "id", "mappings": [{"source": "dw_types", "column": "id"}]},
                {"name": "amount", "mappings": [{"source": "dw_types", "column": "amount"}]}
            ]
        }),
    ];
    let mut stream = stream_view_columns(&pool, &docs, "dw_types", &["id".into(), "amount".into()])
        .await
        .unwrap();
    let row = stream.next().await.unwrap().unwrap();
    assert_eq!(row[0], TargetValue::Int(1));
}

#[tokio::test]
async fn sqlite_numeric_column_is_not_julian_datetime() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("num.db");
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    sqlx::query("CREATE TABLE t (id INTEGER PRIMARY KEY, amount NUMERIC NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO t VALUES (1, 12.50)")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let tpool = TargetPool::connect_sqlite_readonly(&path).await.unwrap();
    let docs = vec![
        json!({
            "kind": "table", "name": "t", "target": "dw", "db": "dw", "schema": "main", "table": "t",
            "columns": [{"name": "id", "type": "integer", "nullable": false}, {"name": "amount", "type": "numeric", "nullable": false}],
            "pk": ["id"], "fk": [], "scope_filter": null, "default_filter": null
        }),
        json!({
            "kind": "view", "name": "t", "target": "dw", "combine": "join",
            "sources": [{"kind": "table", "table": "t"}], "joins": [],
            "columns": [
                {"name": "id", "mappings": [{"source": "t", "column": "id"}]},
                {"name": "amount", "mappings": [{"source": "t", "column": "amount"}]}
            ]
        }),
    ];
    let mut stream = stream_view_columns(&tpool, &docs, "t", &["id".into(), "amount".into()])
        .await
        .unwrap();
    let row = stream.next().await.unwrap().unwrap();
    match &row[1] {
        TargetValue::Decimal(v) => assert_eq!(v.to_string(), "12.50"),
        TargetValue::Float(v) => assert!((*v - 12.50).abs() < 1e-9),
        other => panic!("NUMERIC must not decode as datetime, got {other:?}"),
    }
}

#[tokio::test]
async fn postgres_harness_when_configured() {
    let Ok(url) = std::env::var("OVERGRAPH_TEST_PG_URL") else {
        return;
    };
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    for stmt in [
        "DROP SCHEMA IF EXISTS sales CASCADE",
        "CREATE SCHEMA sales",
        "CREATE TABLE sales.customer (customer_id BIGINT PRIMARY KEY, region_code TEXT NOT NULL, status_code TEXT NOT NULL)",
        "CREATE TABLE sales.region (region_code TEXT PRIMARY KEY, region_name TEXT NOT NULL)",
        "CREATE TABLE sales.product (product_id BIGINT PRIMARY KEY, product_name TEXT NOT NULL)",
        "CREATE TABLE sales.sales_history (sale_id BIGINT PRIMARY KEY, customer_id BIGINT NOT NULL, product_id BIGINT NOT NULL, amount NUMERIC NOT NULL)",
        "INSERT INTO sales.region VALUES ('KR', 'Korea')",
        "INSERT INTO sales.customer VALUES (1, 'KR', 'ACTIVE'), (2, 'KR', 'INACTIVE')",
        "INSERT INTO sales.product VALUES (10, 'Pen')",
        "INSERT INTO sales.sales_history VALUES (100, 1, 10, 12.50), (101, 1, 10, 3.00)",
    ] {
        sqlx::query(stmt).execute(&admin).await.unwrap();
    }
    admin.close().await;

    let pool = TargetPool::connect_postgres_readonly(&url).await.unwrap();
    let docs = example_docs();
    let write = pool
        .execute_write_should_fail("INSERT INTO sales.product VALUES (11, 'X')")
        .await;
    assert!(write.is_err());

    let rows = hydrate_by_keys(
        &pool,
        &docs,
        "sales_history",
        &["sale_id".into(), "amount".into()],
        &["sale_id".into()],
        &[vec![TargetValue::Int(100)]],
        10,
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    match &rows[0][1] {
        TargetValue::Decimal(_) | TargetValue::String(_) | TargetValue::Float(_) => {}
        other => panic!("unexpected amount {other:?}"),
    }
}

#[tokio::test]
async fn postgres_hydrate_text_keys_when_configured() {
    let url = std::env::var("OVERGRAPH_TEST_PG_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:55432/postgres".into());
    let Ok(admin) = sqlx::PgPool::connect(&url).await else {
        return;
    };
    for stmt in [
        "DROP SCHEMA IF EXISTS dart_keys CASCADE",
        "CREATE SCHEMA dart_keys",
        "CREATE TABLE dart_keys.organization (ext_id TEXT PRIMARY KEY, name TEXT NOT NULL)",
        "INSERT INTO dart_keys.organization VALUES ('01728167', '아이지넷'), ('00126380', '삼성전자')",
    ] {
        sqlx::query(stmt).execute(&admin).await.unwrap();
    }
    admin.close().await;

    let pool = TargetPool::connect_postgres_readonly(&url).await.unwrap();
    let docs = vec![
        json!({
            "kind": "table",
            "name": "organization",
            "target": "dart",
            "db": "postgres",
            "schema": "dart_keys",
            "table": "organization",
            "columns": [
                {"name": "ext_id", "type": "text", "nullable": false},
                {"name": "name", "type": "text", "nullable": false}
            ],
            "pk": ["ext_id"],
            "fk": [],
            "scope_filter": null,
            "default_filter": null
        }),
        json!({
            "kind": "view",
            "name": "organization",
            "target": "dart",
            "combine": "join",
            "sources": [{"kind": "table", "table": "organization"}],
            "joins": [],
            "columns": [
                {"name": "ext_id", "mappings": [{"source": "organization", "column": "ext_id"}]},
                {"name": "name", "mappings": [{"source": "organization", "column": "name"}]}
            ]
        }),
    ];
    let rows = hydrate_by_keys(
        &pool,
        &docs,
        "organization",
        &["ext_id".into(), "name".into()],
        &["ext_id".into()],
        &[vec![TargetValue::String("01728167".into())]],
        10,
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], TargetValue::String("01728167".into()));
    assert_eq!(rows[0][1], TargetValue::String("아이지넷".into()));
}

#[tokio::test]
async fn postgres_zero_timeout_still_acquires_connection() {
    let url = std::env::var("OVERGRAPH_TEST_PG_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:55432/postgres".into());
    let Ok(_) = sqlx::PgPool::connect(&url).await else {
        return;
    };
    let pool = TargetPool::connect_postgres_readonly_with(&url, 2, 0)
        .await
        .expect("timeout_ms 0 must still acquire a connection");
    pool.ping().await.unwrap();
}
