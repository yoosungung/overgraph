mod support;

use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_crud_validation_and_generation_isolation() {
    let world = support::start_world().await;
    let client = reqwest::Client::new();
    let base = format!("http://{}", world.server.http_addr);

    let health: Value = client
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["status"], "ok");

    let listed: Value = client
        .get(format!("{base}/api/meta?kind=node"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert!(names.contains(&"Customer"));

    let got: Value = client
        .get(format!("{base}/api/meta/node/Customer"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["name"], "Customer");

    let mut bad = got.clone();
    bad["view"] = json!("missing_view");
    let put = client
        .put(format!("{base}/api/meta/node/Customer"))
        .json(&bad)
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), 400);
    let err: Value = put.json().await.unwrap();
    assert_eq!(err["code"], "validation");

    let still: Value = client
        .get(format!("{base}/api/meta/node/Customer"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(still["view"], "customer_region");

    let put_ok = client
        .put(format!("{base}/api/meta/node/Customer"))
        .json(&got)
        .send()
        .await
        .unwrap();
    assert_eq!(put_ok.status(), 200);

    let dbs: Value = client
        .get(format!("{base}/api/databases"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dump = dbs.to_string();
    assert!(!dump.contains("postgres://"));
    assert!(!dump.to_lowercase().contains("password"));
    assert!(dump.contains("dw"));

    let tables: Value = client
        .get(format!("{base}/api/databases/dw/tables"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tables.to_string().contains("customer"));

    let desc: Value = client
        .get(format!("{base}/api/databases/dw/tables/customer"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(desc.to_string().contains("customer_id"));

    let missing = client
        .get(format!("{base}/api/meta/node/Nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);

    let bad_kind = client
        .get(format!("{base}/api/meta?kind=cube"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_kind.status(), 400);
    let err: Value = bad_kind.json().await.unwrap();
    assert_eq!(err["code"], "validation");

    let tables: Value = client
        .get(format!("{base}/api/databases/dw/tables?schema=main"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tables["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["schema"] == "main" && t["name"] == "customer"));

    let desc: Value = client
        .get(format!(
            "{base}/api/databases/dw/tables/customer?schema=main"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(desc["schema"], "main");
    assert_eq!(desc["name"], "customer");

    let sample: Value = client
        .get(format!(
            "{base}/api/databases/dw/tables/customer/columns/status_code/sample?schema=main&limit=5"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sample["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "ACTIVE"));
    assert!(!sample.to_string().contains("postgres://"));

    let denied = client
        .get(format!("{base}/health"))
        .header("Host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 400);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mapping_update_does_not_change_published_generation_query() {
    let world = support::start_world().await;
    let client = reqwest::Client::new();
    let base = format!("http://{}", world.server.http_addr);

    let before = support::bolt_count_bought(&world).await;
    assert_eq!(before, 2);

    let del = client
        .delete(format!("{base}/api/meta/edge/BOUGHT"))
        .send()
        .await
        .unwrap();
    // deleting an edge that a node still... wait, nothing references the edge,
    // so delete can succeed. Published generation must still answer.
    if del.status().is_success() {
        let after = support::bolt_count_bought(&world).await;
        assert_eq!(after, 2);
    } else {
        panic!("expected delete of unused edge to succeed or be isolated");
    }
}
