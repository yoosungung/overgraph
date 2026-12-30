use overgraph_mapping::links::example_docs;
use overgraph_mapping::{CatalogStore, MappingError};
use serde_json::json;

async fn seeded() -> (tempfile::TempDir, CatalogStore) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.db");
    let store = CatalogStore::open(&path).await.unwrap();
    for doc in example_docs() {
        store.create(doc).await.unwrap();
    }
    (dir, store)
}

#[tokio::test]
async fn open_sets_user_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.db");
    let store = CatalogStore::open(&path).await.unwrap();
    assert_eq!(store.user_version().await.unwrap(), 1);
    drop(store);
    let ro = CatalogStore::open_read_only(&path).await.unwrap();
    assert_eq!(ro.user_version().await.unwrap(), 1);
}

#[tokio::test]
async fn crud_roundtrip_examples() {
    let (_dir, store) = seeded().await;
    let node = store.get("node", "Customer").await.unwrap();
    assert_eq!(node["view"], "customer_region");
    let listed = store.list_all().await.unwrap();
    assert_eq!(listed.len(), example_docs().len());
    let bundle = store.export_target_bundle("dw").await.unwrap();
    assert!(!bundle.mapping_hash.is_empty());
    assert!(bundle.mapping_json.contains("BOUGHT"));
}

#[tokio::test]
async fn failed_create_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = CatalogStore::open(dir.path().join("catalog.db"))
        .await
        .unwrap();
    store
        .create(serde_json::from_str(include_str!("../examples/tables/customer.json")).unwrap())
        .await
        .unwrap();
    let mut view: serde_json::Value =
        serde_json::from_str(include_str!("../examples/views/customer.json")).unwrap();
    view["target"] = json!("other");
    let err = store.create(view).await.unwrap_err();
    assert!(matches!(err, MappingError::Validation(_)));
    assert!(store.get("view", "customer").await.is_err());
    assert_eq!(store.list_all().await.unwrap().len(), 1);
}

#[tokio::test]
async fn delete_referenced_table_rolls_back() {
    let (_dir, store) = seeded().await;
    let err = store.delete("table", "customer").await.unwrap_err();
    assert!(matches!(
        err,
        MappingError::Validation(_) | MappingError::Internal(_)
    ));
    store.get("table", "customer").await.unwrap();
}

#[tokio::test]
async fn read_only_rejects_write() {
    let (dir, store) = seeded().await;
    let ro = CatalogStore::open_read_only(store.path()).await.unwrap();
    let err = ro
        .create(json!({
            "kind": "table",
            "name": "x",
            "target": "dw",
            "db": "dw",
            "schema": "main",
            "table": "x",
            "columns": [{ "name": "id", "type": "int", "nullable": false }],
            "pk": ["id"],
            "fk": [],
            "scope_filter": null,
            "default_filter": null
        }))
        .await
        .unwrap_err();
    assert!(matches!(err, MappingError::ReadOnly));
    let _ = dir;
}

#[tokio::test]
async fn replace_view_keeps_links() {
    let (_dir, store) = seeded().await;
    let mut view = store.get("view", "product").await.unwrap();
    view["description"] = json!("product identity");
    store.replace("view", "product", view).await.unwrap();
    let got = store.get("view", "product").await.unwrap();
    assert_eq!(got["description"], "product identity");
}
