use overgraph_target::{introspect_table_columns, introspect_tables, TargetPool};
use sqlx::sqlite::SqlitePoolOptions;

#[tokio::test]
async fn sqlite_introspect_includes_views() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dw.db");
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    sqlx::query(
        "CREATE TABLE customer (customer_id INTEGER PRIMARY KEY, status_code TEXT NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE VIEW customer_v AS SELECT customer_id, status_code FROM customer")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let tpool = TargetPool::connect_sqlite_readonly(&path).await.unwrap();
    let tables = introspect_tables(&tpool).await.unwrap();
    assert!(
        tables
            .iter()
            .any(|n| n.schema == "main" && n.name == "customer"),
        "{tables:?}"
    );
    assert!(
        tables
            .iter()
            .any(|n| n.schema == "main" && n.name == "customer_v"),
        "{tables:?}"
    );
    let cols = introspect_table_columns(&tpool, "customer_v")
        .await
        .unwrap();
    assert!(cols.iter().any(|c| c.name == "customer_id"), "{cols:?}");
}

#[tokio::test]
async fn postgres_introspect_includes_views_and_matviews_when_configured() {
    let url = std::env::var("OVERGRAPH_TEST_PG_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:55432/postgres".into());
    let Ok(admin) = sqlx::PgPool::connect(&url).await else {
        eprintln!("skip postgres introspect: postgres unavailable");
        return;
    };
    for stmt in [
        "DROP MATERIALIZED VIEW IF EXISTS og_introspect_mv",
        "DROP VIEW IF EXISTS og_introspect_v",
        "DROP TABLE IF EXISTS og_introspect_t",
        "CREATE TABLE og_introspect_t (id BIGINT PRIMARY KEY, name TEXT NOT NULL)",
        "CREATE VIEW og_introspect_v AS SELECT id, name FROM og_introspect_t",
        "CREATE MATERIALIZED VIEW og_introspect_mv AS SELECT id, name FROM og_introspect_t",
    ] {
        sqlx::query(stmt).execute(&admin).await.unwrap();
    }
    admin.close().await;

    let tpool = TargetPool::connect_postgres_readonly(&url).await.unwrap();
    let tables = introspect_tables(&tpool).await.unwrap();
    assert!(
        tables
            .iter()
            .any(|n| n.schema == "public" && n.name == "og_introspect_v"),
        "{tables:?}"
    );
    assert!(
        tables
            .iter()
            .any(|n| n.schema == "public" && n.name == "og_introspect_mv"),
        "{tables:?}"
    );
    assert!(
        tables
            .iter()
            .all(|n| n.schema != "pg_catalog" && n.schema != "information_schema"),
        "{tables:?}"
    );
    let view_cols = introspect_table_columns(&tpool, "public.og_introspect_v")
        .await
        .unwrap();
    assert!(view_cols.iter().any(|c| c.name == "name"), "{view_cols:?}");
    let mv_cols = introspect_table_columns(&tpool, "public.og_introspect_mv")
        .await
        .unwrap();
    assert!(mv_cols.iter().any(|c| c.name == "id"), "{mv_cols:?}");
}
