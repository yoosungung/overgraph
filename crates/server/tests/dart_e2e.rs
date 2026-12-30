use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;

use overgraph_engine::{Cell, Engine};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::CatalogStore;
use overgraph_server::config::{Config, TargetConfig};
use overgraph_server::start;
use overgraph_target::{introspect_tables, TargetPool, TargetValue};
use serde_json::Value;

fn dart_url() -> Option<String> {
    std::env::var("OVERGRAPH_DART_URL").ok()
}

fn mapping_docs() -> Vec<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/dart/mapping.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

async fn dart_available(url: &str) -> bool {
    sqlx::PgPool::connect(url).await.is_ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dart_puppy_officer_query_matches_sql() {
    let Some(url) = dart_url() else {
        eprintln!("skip dart e2e: set OVERGRAPH_DART_URL");
        return;
    };
    if !dart_available(&url).await {
        eprintln!("skip dart e2e: puppy postgres unavailable");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("catalog.db");
    let index_root = dir.path().join("index");
    let store = CatalogStore::open(&catalog).await.unwrap();
    for doc in mapping_docs() {
        store.create(doc).await.unwrap();
    }

    let pool = TargetPool::connect_postgres_readonly_with(&url, 8, 0)
        .await
        .unwrap();
    let tables = introspect_tables(&pool).await.unwrap();
    assert!(
        tables
            .iter()
            .any(|n| n.schema == "dart" && n.name == "organization_v"),
        "{tables:?}"
    );
    assert!(
        tables
            .iter()
            .any(|n| n.schema == "dart" && n.name == "fs_bs_summary"),
        "{tables:?}"
    );

    build(BuildRequest {
        catalog: &catalog,
        index_root: &index_root,
        target: "dart",
        pool: &pool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();

    let engine = Engine::new(
        index_root.clone(),
        pool.clone(),
        overgraph_engine::Limits::default(),
    );

    let officers = engine
        .execute(
            "dart",
            "MATCH (p:Person)-[r:OFFICER_OF]->(o:Organization {ext_id: '01728167'}) RETURN p.name, r.position ORDER BY p.name",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        officers.rows,
        vec![
            vec![
                Cell::String("김지태".into()),
                Cell::String("대표이사".into())
            ],
            vec![
                Cell::String("김창균".into()),
                Cell::String("대표이사".into())
            ],
        ],
        "{officers:?}"
    );

    let org = engine
        .execute(
            "dart",
            "MATCH (o:Organization {ext_id: $id}) RETURN o.name",
            HashMap::from([("id".into(), TargetValue::String("01728167".into()))]),
        )
        .await
        .unwrap();
    assert_eq!(org.rows.len(), 1, "{org:?}");
    assert_eq!(org.rows[0][0], Cell::String("아이지넷".into()), "{org:?}");

    let mut bind = HashMap::new();
    bind.insert(
        "bindings".into(),
        TargetValue::List(vec![TargetValue::Map(HashMap::from([(
            "ext_id".into(),
            TargetValue::String("01728167".into()),
        )]))]),
    );
    let unwound = engine
        .execute(
            "dart",
            "UNWIND $bindings AS b MATCH (o:Organization {ext_id: b.ext_id}) RETURN o.ext_id, o.name",
            bind,
        )
        .await
        .unwrap();
    assert_eq!(
        unwound.rows,
        vec![vec![
            Cell::String("01728167".into()),
            Cell::String("아이지넷".into())
        ]],
        "{unwound:?}"
    );

    let optional = engine
        .execute(
            "dart",
            "MATCH (o:Organization {ext_id: '01728167'}) OPTIONAL MATCH (p:Person)-[r:OFFICER_OF]->(o) RETURN o.name, p.name ORDER BY p.name",
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(optional.rows.len(), 2, "{optional:?}");

    let server = start(Config {
        catalog_path: catalog,
        index_root,
        bolt_listen: "127.0.0.1:0".parse().unwrap(),
        http_listen: "127.0.0.1:0".parse().unwrap(),
        query_listen: "127.0.0.1:0".parse().unwrap(),
        default_target: Some("dart".into()),
        max_rows: 10_000,
        max_frontier: 10_000,
        max_hydrate_keys: 10_000,
        max_edges: 100_000,
        max_intermediate_rows: 100_000,
        timeout_ms: 120_000,
        acquire_timeout_ms: 120_000,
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
        bolt_max_conns: 8,
        pool_max: 4,
        targets: vec![TargetConfig {
            id: "dart".into(),
            engine: "postgres".into(),
            url: url.clone(),
        }],
    })
    .await
    .unwrap();
    let client = reqwest::Client::new();
    for _ in 0..50 {
        if client
            .get(format!("http://{}/health", server.http_addr))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let tables_http: Value = reqwest::get(format!(
        "http://{}/api/databases/dart/tables",
        server.http_addr
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let names: Vec<String> = tables_http["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| Some(format!("{}.{}", v["schema"].as_str()?, v["name"].as_str()?)))
        .collect();
    assert!(
        names.iter().any(|n| n == "dart.organization_v"),
        "{names:?}"
    );

    let script = r#"
from neo4j import GraphDatabase
import json, sys
uri, database = sys.argv[1], sys.argv[2]
with GraphDatabase.driver(uri, auth=("neo4j", "x")) as driver:
    rows, _, _ = driver.execute_query(
        "MATCH (p:Person)-[r:OFFICER_OF]->(o:Organization {ext_id: $id}) RETURN p.name AS name, r.position AS position ORDER BY p.name",
        id="01728167",
        database_=database,
    )
    print(json.dumps([[r["name"], r["position"]] for r in rows], ensure_ascii=False))
"#;
    let venv = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.venv/bin/python");
    let output = Command::new(venv)
        .arg("-c")
        .arg(script)
        .arg(format!("bolt://{}", server.bolt_addr))
        .arg("dart")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bolt_rows: Vec<Vec<String>> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        bolt_rows,
        vec![
            vec!["김지태".to_string(), "대표이사".to_string()],
            vec!["김창균".to_string(), "대표이사".to_string()],
        ]
    );

    let sql_pool = sqlx::PgPool::connect(&url).await.unwrap();
    let sql_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT p.name, o.position FROM dart.officer_of_v o JOIN dart.person_v p ON p.ext_id = o.person_ext_id WHERE o.org_ext_id = $1 ORDER BY p.name",
    )
    .bind("01728167")
    .fetch_all(&sql_pool)
    .await
    .unwrap();
    assert_eq!(
        sql_rows,
        vec![
            ("김지태".into(), "대표이사".into()),
            ("김창균".into(), "대표이사".into()),
        ]
    );
}
