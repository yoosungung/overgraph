mod support;

use std::path::PathBuf;
use std::process::Command;

use overgraph_server::config::{Config, TargetConfig};
use serde_json::Value;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probes_metrics_and_unauthenticated_ops() {
    let world = support::start_world().await;
    let client = reqwest::Client::new();
    let base = format!("http://{}", world.server.http_addr);

    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);

    let ready = client.get(format!("{base}/readyz")).send().await.unwrap();
    assert_eq!(ready.status(), 200);

    let metrics = client.get(format!("{base}/metrics")).send().await.unwrap();
    assert_eq!(metrics.status(), 200);
    let body = metrics.text().await.unwrap();
    assert!(body.contains("index_memory_bytes "), "{body}");
    assert!(body.contains("generation_age_seconds "), "{body}");
    assert!(
        body.contains("overgraph_query_duration_seconds_bucket"),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tokens_protect_api_and_bolt() {
    let world = support::start_world_mut(|cfg| {
        cfg.allow_no_auth = false;
        cfg.query_tokens = vec!["query-secret".into(), "query-rotated".into()];
        cfg.admin_tokens = vec!["admin-secret".into()];
    })
    .await;
    let client = reqwest::Client::new();
    let base = format!("http://{}", world.server.http_addr);

    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    let ready = client.get(format!("{base}/readyz")).send().await.unwrap();
    assert_eq!(ready.status(), 200);

    let denied = client
        .get(format!("{base}/api/meta?kind=node"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);
    let err: Value = denied.json().await.unwrap();
    assert_eq!(err["code"], "unauthorized");
    assert!(!err.to_string().contains("query-secret"));

    let listed = client
        .get(format!("{base}/api/meta?kind=node"))
        .header("Authorization", "Bearer query-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), 200);

    let write_denied = client
        .delete(format!("{base}/api/meta/edge/BOUGHT"))
        .header("Authorization", "Bearer query-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(write_denied.status(), 401);

    let sample_denied = client
        .get(format!(
            "{base}/api/databases/dw/tables/customer/columns/status_code/sample?schema=main"
        ))
        .header("Authorization", "Bearer query-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(sample_denied.status(), 401);

    let sample_ok = client
        .get(format!(
            "{base}/api/databases/dw/tables/customer/columns/status_code/sample?schema=main"
        ))
        .header("Authorization", "Bearer admin-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(sample_ok.status(), 200);

    let bolt_denied = python_auth(world.server.bolt_addr, "bolt", "wrong");
    assert_ne!(bolt_denied.trim(), "OK", "{bolt_denied}");
    assert!(!bolt_denied.contains("query-secret"));
    let bolt_ok = python_auth(world.server.bolt_addr, "bolt", "query-rotated");
    assert_eq!(bolt_ok.trim(), "OK", "{bolt_ok}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ops_listen_moves_probes_off_admin_http() {
    let world = support::start_world_mut(|cfg| {
        cfg.ops_listen = Some("127.0.0.1:0".parse().unwrap());
    })
    .await;
    let client = reqwest::Client::new();
    let admin = format!("http://{}", world.server.http_addr);
    let ops = format!("http://{}", world.server.ops_addr.expect("ops"));

    let missing = client.get(format!("{admin}/metrics")).send().await.unwrap();
    assert_eq!(missing.status(), 404);
    let health = client.get(format!("{ops}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    let ready = client.get(format!("{ops}/readyz")).send().await.unwrap();
    assert_eq!(ready.status(), 200);
    let metrics = client.get(format!("{ops}/metrics")).send().await.unwrap();
    assert_eq!(metrics.status(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn readyz_reuses_cached_generation_without_reloading_files() {
    let world = support::start_world().await;
    let client = reqwest::Client::new();
    let base = format!("http://{}", world.server.http_addr);
    let ready = client.get(format!("{base}/readyz")).send().await.unwrap();
    assert_eq!(ready.status(), 200);

    let current = std::fs::read_to_string(world.index_root.join("dw/current")).unwrap();
    let mapping = world
        .index_root
        .join("dw/generations")
        .join(current.trim())
        .join("mapping.json");
    std::fs::write(&mapping, b"not-json").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;

    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    let ready = client.get(format!("{base}/readyz")).send().await.unwrap();
    assert_eq!(
        ready.status(),
        200,
        "readyz must reuse GenerationStore cache"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_fails_readyz_and_keeps_health() {
    let world = support::start_world().await;
    world.server.begin_shutdown();
    let client = reqwest::Client::new();
    let base = format!("http://{}", world.server.http_addr);
    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    let ready = client.get(format!("{base}/readyz")).send().await.unwrap();
    assert_eq!(ready.status(), 503);
}

#[test]
fn config_rejects_non_loopback_without_advertise_or_tls() {
    let mut cfg = dummy_config();
    cfg.bolt_listen = "0.0.0.0:7687".parse().unwrap();
    cfg.http_listen = "0.0.0.0:8080".parse().unwrap();
    cfg.allow_no_auth = false;
    cfg.query_tokens = vec!["q".into()];
    let err = cfg.validate().unwrap_err().to_string();
    assert!(
        err.contains("ADVERTISE") || err.contains("advertise"),
        "{err}"
    );

    cfg.bolt_advertise = Some("127.0.0.1:7687".into());
    let err = cfg.validate().unwrap_err().to_string();
    assert!(err.to_lowercase().contains("tls"), "{err}");

    cfg.bolt_advertise = Some("0.0.0.0:7687".into());
    cfg.tls_cert = Some(PathBuf::from("cert.pem"));
    cfg.tls_key = Some(PathBuf::from("key.pem"));
    let err = cfg.validate().unwrap_err().to_string();
    assert!(err.contains("advertise"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bolt_and_http_tls_with_official_driver() {
    let dir = tempfile::tempdir().unwrap();
    let cert = dir.path().join("cert.pem");
    let key = dir.path().join("key.pem");
    write_self_signed(&cert, &key);
    let world = support::start_world_mut(|cfg| {
        cfg.tls_cert = Some(cert.clone());
        cfg.tls_key = Some(key.clone());
        cfg.http_tls_cert = Some(cert.clone());
        cfg.http_tls_key = Some(key.clone());
        cfg.bolt_advertise = None;
    })
    .await;

    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let mut health_ok = false;
    for _ in 0..50 {
        if client
            .get(format!("https://{}/health", world.server.http_addr))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
        {
            health_ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(health_ok, "https health");

    let out = python_tls_query(world.server.bolt_addr);
    assert_eq!(out.trim(), "OK", "{out}");

    let url = format!(
        "https://127.0.0.1:{}/api/meta?kind=node",
        world.server.http_addr.port()
    );
    let output = Command::new("curl")
        .args(["-sk", "--http2", "-o", "-", "-w", "\n%{http_code}", &url])
        .output()
        .expect("curl http2");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (body, status) = stdout.rsplit_once('\n').unwrap_or((&stdout, ""));
    assert_eq!(status, "200", "HTTP/2 authority with port: {body}");
}

fn dummy_config() -> Config {
    Config {
        catalog_path: "catalog.db".into(),
        index_root: "index".into(),
        bolt_listen: "127.0.0.1:7687".parse().unwrap(),
        http_listen: "127.0.0.1:8080".parse().unwrap(),
        query_listen: "127.0.0.1:8081".parse().unwrap(),
        default_target: Some("dw".into()),
        max_rows: 10,
        max_frontier: 10,
        max_hydrate_keys: 10,
        max_edges: 10,
        max_intermediate_rows: 10,
        timeout_ms: 1000,
        acquire_timeout_ms: 1000,
        eager_reverse: false,
        sample_enabled: true,
        sample_limit: 5,
        allowed_hosts: vec!["127.0.0.1".into()],
        admin_tokens: vec![],
        query_tokens: vec![],
        allow_no_auth: true,
        bolt_advertise: None,
        tls_cert: None,
        tls_key: None,
        http_tls_cert: None,
        http_tls_key: None,
        ops_listen: None,
        max_concurrent_queries: 4,
        shutdown_timeout_ms: 1000,
        bolt_max_conns: 4,
        pool_max: 1,
        targets: vec![TargetConfig {
            id: "dw".into(),
            engine: "sqlite".into(),
            url: "dw.db".into(),
        }],
    }
}

fn write_self_signed(cert: &std::path::Path, key: &std::path::Path) {
    let certified =
        rcgen::generate_simple_self_signed(vec!["localhost".into(), "127.0.0.1".into()]).unwrap();
    std::fs::write(cert, certified.cert.pem()).unwrap();
    std::fs::write(key, certified.key_pair.serialize_pem()).unwrap();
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

fn python_auth(addr: std::net::SocketAddr, scheme: &str, password: &str) -> String {
    let script = r#"
import sys
from neo4j import GraphDatabase
uri, password = sys.argv[1], sys.argv[2]
try:
    with GraphDatabase.driver(uri, auth=("neo4j", password)) as driver:
        driver.verify_connectivity()
    print("OK")
except Exception as e:
    print(type(e).__name__ + ": " + str(e))
"#;
    run_python(script, &[format!("{scheme}://{addr}"), password.into()])
}

fn python_tls_query(addr: std::net::SocketAddr) -> String {
    let script = r#"
import sys
from neo4j import GraphDatabase, RoutingControl
uri = sys.argv[1]
q = "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id AS sale_id ORDER BY sale_id"
with GraphDatabase.driver(uri, auth=("neo4j", "ignored")) as driver:
    records, _, _ = driver.execute_query(q, routing_=RoutingControl.READ, database_="dw")
    sales = [r["sale_id"] for r in records]
    assert sales == [100, 101], sales
print("OK")
"#;
    run_python(script, &[format!("bolt+ssc://{addr}")])
}

fn run_python(script: &str, args: &[String]) -> String {
    let output = Command::new(python_bin())
        .arg("-c")
        .arg(script)
        .args(args)
        .output()
        .expect("python");
    if !output.status.success() {
        return format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    String::from_utf8_lossy(&output.stdout).to_string()
}
