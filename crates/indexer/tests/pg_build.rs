use overgraph_index::pin_current;
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::json;

fn pg_url() -> Option<String> {
    std::env::var("OVERGRAPH_TEST_PG_URL")
        .ok()
        .or_else(|| Some("postgres://postgres:postgres@127.0.0.1:55432/postgres".into()))
}

async fn pg_available(url: &str) -> bool {
    sqlx::PgPool::connect(url).await.is_ok()
}

#[tokio::test]
async fn builds_generation_from_postgres() {
    let Some(url) = pg_url() else {
        return;
    };
    if !pg_available(&url).await {
        eprintln!("skip postgres indexer build: postgres unavailable");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let catalog_path = dir.path().join("catalog.db");
    let index_root = dir.path().join("index");
    let store = CatalogStore::open(&catalog_path).await.unwrap();
    for mut doc in example_docs() {
        if doc["kind"] == "table" {
            doc["schema"] = json!("public");
            doc["db"] = json!("postgres");
        }
        store.create(doc).await.unwrap();
    }

    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    for stmt in [
        "DROP TABLE IF EXISTS sales_history",
        "DROP TABLE IF EXISTS product",
        "DROP TABLE IF EXISTS customer",
        "DROP TABLE IF EXISTS region",
        "CREATE TABLE region (region_code TEXT PRIMARY KEY, region_name TEXT NOT NULL)",
        "CREATE TABLE customer (customer_id BIGINT PRIMARY KEY, region_code TEXT NOT NULL, status_code TEXT NOT NULL)",
        "CREATE TABLE product (product_id BIGINT PRIMARY KEY, product_name TEXT NOT NULL)",
        "CREATE TABLE sales_history (sale_id BIGINT PRIMARY KEY, customer_id BIGINT NOT NULL, product_id BIGINT NOT NULL, amount TEXT NOT NULL)",
        "INSERT INTO region VALUES ('KR', 'Korea')",
        "INSERT INTO customer VALUES (1, 'KR', 'ACTIVE')",
        "INSERT INTO product VALUES (10, 'Pen')",
        "INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 1, 10, '3.00')",
    ] {
        sqlx::query(stmt).execute(&pool).await.unwrap();
    }
    pool.close().await;

    let tpool = TargetPool::connect_postgres_readonly(&url).await.unwrap();
    let report = build(BuildRequest {
        catalog: &catalog_path,
        index_root: &index_root,
        target: "dw",
        pool: &tpool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    let pinned = pin_current(&index_root, "dw").unwrap();
    assert_eq!(
        pinned.edges.get("BOUGHT").unwrap().forward.expand(0).len(),
        2
    );
    assert!(!report.generation_id.is_empty());
}
