mod support;

use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_server::config::{Config, TargetConfig};
use overgraph_server::start;
use overgraph_target::TargetPool;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePoolOptions;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_query_json_ndjson_and_query_bearer() {
    let world = support::start_world_mut(|cfg| {
        cfg.allow_no_auth = false;
        cfg.query_tokens = vec!["query-secret".into()];
        cfg.admin_tokens = vec!["admin-secret".into()];
    })
    .await;
    let client = reqwest::Client::new();
    let query_base = format!("http://{}", world.server.query_addr);
    let admin_base = format!("http://{}", world.server.http_addr);
    let body = json!({
        "query": "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id ORDER BY r.sale_id",
        "parameters": {}
    });

    let denied = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);

    let admin_port = client
        .post(format!("{admin_base}/v1/graphs/dw/query"))
        .header("Authorization", "Bearer query-secret")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(admin_port.status(), 404);

    let ok = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .header("Authorization", "Bearer query-secret")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200, "{}", ok.text().await.unwrap());
    let payload: Value = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .header("Authorization", "Bearer query-secret")
        .json(&body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(payload["query_id"].as_str().unwrap().len() > 8);
    assert_eq!(payload["columns"], json!(["r.sale_id"]));
    assert_eq!(payload["rows"], json!([[100], [101]]));

    let admin_ok = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .header("Authorization", "Bearer admin-secret")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(admin_ok.status(), 200);

    let ndjson = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .header("Authorization", "Bearer query-secret")
        .header("Accept", "application/x-ndjson")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(ndjson.status(), 200);
    let text = ndjson.text().await.unwrap();
    let lines: Vec<Value> = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines[0]["type"], "header");
    assert_eq!(lines[0]["columns"], json!(["r.sale_id"]));
    assert_eq!(lines[1]["type"], "row");
    assert_eq!(lines[1]["values"], json!([100]));
    assert_eq!(lines[2]["values"], json!([101]));
    assert_eq!(lines.last().unwrap()["type"], "summary");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_query_parameters_and_write_reject() {
    let world = support::start_world().await;
    let client = reqwest::Client::new();
    let query_base = format!("http://{}", world.server.query_addr);

    let ok = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .json(&json!({
            "query": "MATCH (c:Customer {customer_id: $id}) RETURN c.customer_id",
            "parameters": { "id": 1 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    let payload: Value = ok.json().await.unwrap();
    assert_eq!(payload["rows"], json!([[1]]));

    let write = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .json(&json!({ "query": "CREATE (n:Customer {customer_id: 9}) RETURN n.customer_id" }))
        .send()
        .await
        .unwrap();
    assert_eq!(write.status(), 400);
    let err: Value = write.json().await.unwrap();
    assert_eq!(err["code"], "validation");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_query_cancel_only_in_flight_ids() {
    let world = start_scan_world().await;
    let client = reqwest::Client::new();
    let query_base = format!("http://{}", world.query_addr);

    let missing = client
        .post(format!("{query_base}/v1/queries/does-not-exist/cancel"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);

    let done: Value = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .json(&json!({
            "query_id": "finished-1",
            "query": "MATCH (c:Customer) RETURN c.customer_id"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(done["query_id"], "finished-1");
    let after = client
        .post(format!("{query_base}/v1/queries/finished-1/cancel"))
        .send()
        .await
        .unwrap();
    assert_eq!(after.status(), 404);

    let query_id = "inflight-1";
    let mut resp = client
        .post(format!("{query_base}/v1/graphs/dw/query"))
        .header("Accept", "application/x-ndjson")
        .json(&json!({
            "query_id": query_id,
            "query": "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id, r.amount"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut buf = String::new();
    while !buf.contains('\n') {
        let chunk = resp.chunk().await.unwrap().expect("ndjson header");
        buf.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(buf.contains("\"type\":\"header\""), "{buf}");
    let cancel = client
        .post(format!("{query_base}/v1/queries/{query_id}/cancel"))
        .send()
        .await
        .unwrap();
    assert_eq!(cancel.status(), 200);
    let rest = resp.text().await.unwrap();
    let body = format!("{buf}{rest}");
    assert!(
        body.contains("cancel") || body.contains("\"type\":\"error\""),
        "{body}"
    );
}

struct ScanWorld {
    _dir: tempfile::TempDir,
    query_addr: std::net::SocketAddr,
    _server: overgraph_server::RunningServer,
}

async fn start_scan_world() -> ScanWorld {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("catalog.db");
    let dw = dir.path().join("dw.db");
    let index_root = dir.path().join("index");
    let store = CatalogStore::open(&catalog).await.unwrap();
    for mut doc in example_docs() {
        if doc["kind"] == "table" {
            doc["schema"] = json!("main");
        }
        store.create(doc).await.unwrap();
    }
    let url = format!("sqlite://{}?mode=rwc", dw.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    sqlx::query("CREATE TABLE customer (customer_id INTEGER PRIMARY KEY, region_code TEXT NOT NULL, status_code TEXT NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE region (region_code TEXT PRIMARY KEY, region_name TEXT NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE product (product_id INTEGER PRIMARY KEY, product_name TEXT NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE TABLE sales_history (sale_id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL, product_id INTEGER NOT NULL, amount TEXT NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO region VALUES ('KR', 'Korea')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO customer VALUES (1, 'KR', 'ACTIVE')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO product VALUES (10, 'Pen')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i < 20000) INSERT INTO sales_history SELECT i, 1, 10, '1.00' FROM n",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;
    let tpool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
    build(BuildRequest {
        catalog: &catalog,
        index_root: &index_root,
        target: "dw",
        pool: &tpool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    let server = start(Config {
        catalog_path: catalog,
        index_root,
        bolt_listen: "127.0.0.1:0".parse().unwrap(),
        http_listen: "127.0.0.1:0".parse().unwrap(),
        query_listen: "127.0.0.1:0".parse().unwrap(),
        default_target: Some("dw".into()),
        max_rows: 50_000,
        max_frontier: 50_000,
        max_hydrate_keys: 50_000,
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
    })
    .await
    .unwrap();
    ScanWorld {
        query_addr: server.query_addr,
        _server: server,
        _dir: dir,
    }
}
