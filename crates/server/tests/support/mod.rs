#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;

use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_server::config::{Config, TargetConfig};
use overgraph_server::{start, RunningServer};
use overgraph_target::TargetPool;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

pub struct World {
    pub _dir: tempfile::TempDir,
    pub server: RunningServer,
    pub catalog: PathBuf,
    pub index_root: PathBuf,
}

pub async fn start_world() -> World {
    start_world_with_max_rows(10_000).await
}

pub async fn start_world_with_max_rows(max_rows: usize) -> World {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("catalog.db");
    let dw = dir.path().join("dw.db");
    let index_root = dir.path().join("index");
    seed_catalog(&catalog, "main").await;
    seed_sqlite(&dw).await;
    let pool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
    build(BuildRequest {
        catalog: &catalog,
        index_root: &index_root,
        target: "dw",
        pool: &pool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    start_sqlite_world(dir, catalog, dw, index_root, max_rows, |_| {}).await
}

pub async fn start_world_mut(edit: impl FnOnce(&mut Config)) -> World {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("catalog.db");
    let dw = dir.path().join("dw.db");
    let index_root = dir.path().join("index");
    seed_catalog(&catalog, "main").await;
    seed_sqlite(&dw).await;
    let pool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
    build(BuildRequest {
        catalog: &catalog,
        index_root: &index_root,
        target: "dw",
        pool: &pool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    start_sqlite_world(dir, catalog, dw, index_root, 10_000, edit).await
}

async fn start_sqlite_world(
    dir: tempfile::TempDir,
    catalog: PathBuf,
    dw: PathBuf,
    index_root: PathBuf,
    max_rows: usize,
    edit: impl FnOnce(&mut Config),
) -> World {
    let mut config = Config {
        catalog_path: catalog.clone(),
        index_root: index_root.clone(),
        bolt_listen: "127.0.0.1:0".parse().unwrap(),
        http_listen: "127.0.0.1:0".parse().unwrap(),
        query_listen: "127.0.0.1:0".parse().unwrap(),
        default_target: Some("dw".into()),
        max_rows,
        max_frontier: 10_000,
        max_hydrate_keys: 10_000,
        max_edges: 100_000,
        max_intermediate_rows: 100_000,
        timeout_ms: 30_000,
        acquire_timeout_ms: 30_000,
        eager_reverse: false,
        sample_enabled: true,
        sample_limit: 20,
        allowed_hosts: vec!["127.0.0.1".into(), "localhost".into(), "::1".into()],
        admin_tokens: vec![],
        query_tokens: vec![],
        allow_no_auth: true,
        bolt_advertise: None,
        tls_cert: None,
        tls_key: None,
        http_tls_cert: None,
        http_tls_key: None,
        ops_listen: None,
        max_concurrent_queries: 64,
        shutdown_timeout_ms: 15_000,
        bolt_max_conns: 32,
        pool_max: 4,
        targets: vec![TargetConfig {
            id: "dw".into(),
            engine: "sqlite".into(),
            url: dw.display().to_string(),
        }],
    };
    edit(&mut config);
    let server = start(config).await.expect("server start");
    wait_ready(server.http_addr).await;
    World {
        _dir: dir,
        server,
        catalog,
        index_root,
    }
}

pub async fn start_pg_world(url: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("catalog.db");
    let index_root = dir.path().join("index");
    seed_catalog(&catalog, "public").await;
    seed_postgres(url).await;
    let pool = TargetPool::connect_postgres_readonly(url).await.unwrap();
    build(BuildRequest {
        catalog: &catalog,
        index_root: &index_root,
        target: "dw",
        pool: &pool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    let server = start(Config {
        catalog_path: catalog.clone(),
        index_root: index_root.clone(),
        bolt_listen: "127.0.0.1:0".parse().unwrap(),
        http_listen: "127.0.0.1:0".parse().unwrap(),
        query_listen: "127.0.0.1:0".parse().unwrap(),
        default_target: Some("dw".into()),
        max_rows: 10_000,
        max_frontier: 10_000,
        max_hydrate_keys: 10_000,
        max_edges: 100_000,
        max_intermediate_rows: 100_000,
        timeout_ms: 30_000,
        acquire_timeout_ms: 30_000,
        eager_reverse: false,
        sample_enabled: true,
        sample_limit: 20,
        allowed_hosts: vec!["127.0.0.1".into(), "localhost".into(), "::1".into()],
        admin_tokens: vec![],
        query_tokens: vec![],
        allow_no_auth: true,
        bolt_advertise: None,
        tls_cert: None,
        tls_key: None,
        http_tls_cert: None,
        http_tls_key: None,
        ops_listen: None,
        max_concurrent_queries: 64,
        shutdown_timeout_ms: 15_000,
        bolt_max_conns: 32,
        pool_max: 4,
        targets: vec![TargetConfig {
            id: "dw".into(),
            engine: "postgres".into(),
            url: url.to_string(),
        }],
    })
    .await
    .expect("server start");
    wait_ready(server.http_addr).await;
    World {
        _dir: dir,
        server,
        catalog,
        index_root,
    }
}

async fn wait_ready(http: SocketAddr) {
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    for _ in 0..50 {
        for scheme in ["http", "https"] {
            if client
                .get(format!("{scheme}://{http}/health"))
                .send()
                .await
                .is_ok()
                || client
                    .get(format!("{scheme}://{http}/api/databases"))
                    .send()
                    .await
                    .is_ok()
            {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("http server did not become ready");
}

async fn seed_catalog(path: &std::path::Path, schema: &str) {
    let store = CatalogStore::open(path).await.unwrap();
    for mut doc in example_docs() {
        if doc["kind"] == "table" {
            doc["schema"] = json!(schema);
            if schema == "public" {
                doc["db"] = json!("postgres");
            }
        }
        store.create(doc).await.unwrap();
    }
}

async fn seed_sqlite(path: &std::path::Path) {
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    for stmt in [
        "DROP TABLE IF EXISTS sales_history",
        "DROP TABLE IF EXISTS product",
        "DROP TABLE IF EXISTS customer",
        "DROP TABLE IF EXISTS region",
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
}

async fn seed_postgres(url: &str) {
    let pool = sqlx::PgPool::connect(url).await.unwrap();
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
}

pub fn pg_url() -> Option<String> {
    std::env::var("OVERGRAPH_TEST_PG_URL")
        .ok()
        .or_else(|| Some("postgres://postgres:postgres@127.0.0.1:55432/postgres".into()))
}

pub async fn bolt_count_bought(world: &World) -> i64 {
    python_query_count(
        world.server.bolt_addr,
        "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id",
        Some("dw"),
    )
    .await
}

pub async fn python_driver_smoke(world: &World, scheme: &str) {
    let script = r#"
import sys
from neo4j import GraphDatabase, RoutingControl
uri, db = sys.argv[1], sys.argv[2]
q = "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id AS sale_id ORDER BY sale_id"
with GraphDatabase.driver(uri, auth=("neo4j", "ignored")) as driver:
    records, _, _ = driver.execute_query(q, routing_=RoutingControl.READ, database_=db)
    sales = [r["sale_id"] for r in records]
    assert sales == [100, 101], sales
    def work(tx):
        return [r["sale_id"] for r in tx.run(q)]
    with driver.session(database=db) as session:
        got = session.execute_read(work)
        assert got == [100, 101], got
print("ok")
"#;
    run_python(
        script,
        &[
            format!("{scheme}://{}", world.server.bolt_addr),
            "dw".into(),
        ],
    );
}

pub async fn python_second_run_error(world: &World) -> String {
    let script = r#"
import sys
from neo4j import GraphDatabase
uri = sys.argv[1]
q = "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id"
def work(tx):
    list(tx.run(q))
    list(tx.run(q))
try:
    with GraphDatabase.driver(uri, auth=("neo4j", "x")) as driver:
        with driver.session(database="dw") as session:
            session.execute_read(work)
    print("NO_ERROR")
except Exception as e:
    print(type(e).__name__ + ": " + str(e))
"#;
    let out = run_python(script, &[format!("bolt://{}", world.server.bolt_addr)]);
    assert_ne!(out.trim(), "NO_ERROR", "expected second RUN to fail");
    out
}

pub async fn python_expect_error(world: &World, query: &str, database: Option<&str>) -> String {
    let script = r#"
import sys
from neo4j import GraphDatabase, RoutingControl
uri, db, q = sys.argv[1], sys.argv[2], sys.argv[3]
try:
    with GraphDatabase.driver(uri, auth=("neo4j", "x")) as driver:
        kwargs = {"routing_": RoutingControl.READ}
        if db:
            kwargs["database_"] = db
        driver.execute_query(q, **kwargs)
    print("NO_ERROR")
except Exception as e:
    print(type(e).__name__ + ": " + str(e))
"#;
    let out = run_python(
        script,
        &[
            format!("bolt://{}", world.server.bolt_addr),
            database.unwrap_or("").into(),
            query.into(),
        ],
    );
    assert_ne!(out.trim(), "NO_ERROR", "expected driver error");
    out
}

async fn python_query_count(addr: SocketAddr, query: &str, database: Option<&str>) -> i64 {
    let script = r#"
import sys
from neo4j import GraphDatabase, RoutingControl
uri, db, q = sys.argv[1], sys.argv[2], sys.argv[3]
with GraphDatabase.driver(uri, auth=("neo4j", "x")) as driver:
    kwargs = {"routing_": RoutingControl.READ}
    if db:
        kwargs["database_"] = db
    records, _, _ = driver.execute_query(q, **kwargs)
    print(len(records))
"#;
    let out = run_python(
        script,
        &[
            format!("bolt://{addr}"),
            database.unwrap_or("").into(),
            query.into(),
        ],
    );
    out.trim().parse().unwrap()
}

fn python_bin() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let venv = root.join(".venv/bin/python");
    if venv.exists() {
        venv
    } else {
        PathBuf::from("python3")
    }
}

fn run_python(script: &str, args: &[String]) -> String {
    let bin = python_bin();
    let script = script.to_string();
    let args = args.to_vec();
    let output = std::thread::spawn(move || {
        Command::new(bin)
            .arg("-c")
            .arg(script)
            .args(args)
            .output()
            .expect("python")
    })
    .join()
    .expect("python thread");
    if !output.status.success() {
        panic!(
            "python failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    String::from_utf8_lossy(&output.stdout).to_string()
}
