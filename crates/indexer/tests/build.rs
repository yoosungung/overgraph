use overgraph_index::{pin_current, read_current};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

async fn seed_world(
    null_key: bool,
    dangling: bool,
    dup: bool,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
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
        "CREATE TABLE customer (customer_id INTEGER, region_code TEXT NOT NULL, status_code TEXT NOT NULL)",
        "CREATE TABLE region (region_code TEXT PRIMARY KEY, region_name TEXT NOT NULL)",
        "CREATE TABLE product (product_id INTEGER PRIMARY KEY, product_name TEXT NOT NULL)",
        "CREATE TABLE sales_history (sale_id INTEGER PRIMARY KEY, customer_id INTEGER, product_id INTEGER, amount TEXT NOT NULL)",
        "INSERT INTO region VALUES ('KR', 'Korea')",
        "INSERT INTO product VALUES (10, 'Pen')",
    ] {
        sqlx::query(stmt).execute(&pool).await.unwrap();
    }
    if null_key {
        sqlx::query("INSERT INTO customer VALUES (NULL, 'KR', 'ACTIVE')")
            .execute(&pool)
            .await
            .unwrap();
    } else if dup {
        sqlx::query("INSERT INTO customer VALUES (1, 'KR', 'ACTIVE'), (1, 'KR', 'ACTIVE')")
            .execute(&pool)
            .await
            .unwrap();
    } else {
        sqlx::query("INSERT INTO customer VALUES (1, 'KR', 'ACTIVE')")
            .execute(&pool)
            .await
            .unwrap();
    }
    if dangling {
        sqlx::query("INSERT INTO sales_history VALUES (100, 99, 10, '1.0')")
            .execute(&pool)
            .await
            .unwrap();
    } else {
        sqlx::query("INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 1, 10, '3.00')")
            .execute(&pool)
            .await
            .unwrap();
    }
    pool.close().await;
    (dir, catalog_path, dw, index_root)
}

#[tokio::test]
async fn builds_generation_and_keeps_current_on_failure() {
    let (_dir, catalog, dw, index_root) = seed_world(false, false, false).await;
    let pool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
    let report = build(BuildRequest {
        catalog: &catalog,
        index_root: &index_root,
        target: "dw",
        pool: &pool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    assert_eq!(
        read_current(&index_root, "dw").unwrap().as_deref(),
        Some(report.generation_id.as_str())
    );
    let pinned = pin_current(&index_root, "dw").unwrap();
    let bought = pinned.edges.get("BOUGHT").unwrap();
    assert_eq!(bought.forward.expand(0).len(), 2);
    assert_eq!(bought.reverse().expand(0).len(), 2);

    let prev = report.generation_id.clone();
    let (_dir2, catalog2, dw2, index_root2) = seed_world(false, true, false).await;
    let pool2 = TargetPool::connect_sqlite_readonly(&dw2).await.unwrap();
    // seed a previous current
    std::fs::create_dir_all(index_root2.join("dw")).unwrap();
    std::fs::write(index_root2.join("dw").join("current"), &prev).unwrap();
    let err = build(BuildRequest {
        catalog: &catalog2,
        index_root: &index_root2,
        target: "dw",
        pool: &pool2,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("dangling"));
    assert_eq!(
        read_current(&index_root2, "dw").unwrap().as_deref(),
        Some(prev.as_str())
    );
}

#[tokio::test]
async fn rejects_null_and_duplicate_node_keys() {
    for (null_key, dup) in [(true, false), (false, true)] {
        let (_dir, catalog, dw, index_root) = seed_world(null_key, false, dup).await;
        let pool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
        let err = build(BuildRequest {
            catalog: &catalog,
            index_root: &index_root,
            target: "dw",
            pool: &pool,
            retain: 2,
            dry_run: false,
        })
        .await
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("NULL") || msg.contains("duplicate"), "{msg}");
        assert!(read_current(&index_root, "dw").unwrap().is_none());
    }
}
