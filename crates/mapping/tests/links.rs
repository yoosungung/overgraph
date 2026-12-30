use overgraph_mapping::links::{example_docs, validate_links};
use overgraph_mapping::MappingError;
use serde_json::json;

#[test]
fn example_set_links_ok() {
    validate_links(&example_docs()).unwrap();
}

#[test]
fn rejects_target_mismatch() {
    let mut docs = example_docs();
    for d in &mut docs {
        if d["kind"] == "view" && d["name"] == "customer_region" {
            d["target"] = json!("other");
        }
    }
    let err = validate_links(&docs).unwrap_err();
    assert!(matches!(err, MappingError::Validation(msg) if msg.contains("target")));
}

#[test]
fn rejects_disconnected_join() {
    let mut docs = example_docs();
    docs.push(json!({
        "kind": "table",
        "name": "orphan",
        "target": "dw",
        "db": "dw",
        "schema": "sales",
        "table": "orphan",
        "columns": [{ "name": "id", "type": "int", "nullable": false }],
        "pk": ["id"],
        "fk": [],
        "scope_filter": null,
        "default_filter": null
    }));
    for d in &mut docs {
        if d["kind"] == "view" && d["name"] == "customer_region" {
            d["sources"] = json!([
                { "kind": "table", "table": "customer" },
                { "kind": "table", "table": "region" },
                { "kind": "table", "table": "orphan" }
            ]);
        }
    }
    let err = validate_links(&docs).unwrap_err();
    assert!(
        matches!(err, MappingError::Validation(msg) if msg.contains("CROSS JOIN") || msg.contains("connected"))
    );
}

#[test]
fn rejects_node_one_to_many_view() {
    let mut docs = example_docs();
    for d in &mut docs {
        if d["kind"] == "view" && d["name"] == "customer_region" {
            d["joins"][0]["relationship"] = json!("one_to_many");
        }
    }
    let err = validate_links(&docs).unwrap_err();
    assert!(matches!(err, MappingError::Validation(msg) if msg.contains("one_to_many")));
}

#[test]
fn rejects_duplicate_edge_name_same_target() {
    let mut docs = example_docs();
    let mut edge = docs.iter().find(|d| d["kind"] == "edge").unwrap().clone();
    // catalog uniqueness is by (kind,name); simulate a second edge doc with same name
    // by pushing a renamed then mutating — duplicate (kind,name) is the catalog rule.
    edge["name"] = json!("BOUGHT");
    docs.push(edge);
    let err = validate_links(&docs).unwrap_err();
    assert!(matches!(err, MappingError::Validation(msg) if msg.contains("duplicate")));
}

#[test]
fn rejects_edge_properties_without_key() {
    let mut docs = example_docs();
    for d in &mut docs {
        if d["kind"] == "edge" {
            d.as_object_mut().unwrap().remove("key");
        }
    }
    let err = validate_links(&docs).unwrap_err();
    assert!(matches!(err, MappingError::Validation(msg) if msg.contains("key")));
}

#[test]
fn rejects_filter_unknown_column() {
    let mut docs = example_docs();
    for d in &mut docs {
        if d["kind"] == "table" && d["name"] == "customer" {
            d["default_filter"] = json!({ "expression": "missing_col = 1" });
        }
    }
    let err = validate_links(&docs).unwrap_err();
    assert!(matches!(err, MappingError::Validation(msg) if msg.contains("missing_col")));
}

#[test]
fn rejects_dangling_edge_view() {
    let mut docs = example_docs();
    docs.retain(|d| !(d["kind"] == "view" && d["name"] == "sales_history"));
    let err = validate_links(&docs).unwrap_err();
    assert!(matches!(err, MappingError::Validation(_)));
}

#[test]
fn rejects_sqlite_schema_other_than_main() {
    let mut docs = example_docs();
    for d in &mut docs {
        if d["kind"] == "table" {
            d["schema"] = json!("main");
        }
    }
    let sqlite = std::collections::HashSet::from(["dw".to_string()]);
    overgraph_mapping::validate_sqlite_table_schemas(&docs, &sqlite).unwrap();
    docs[0]["schema"] = json!("sales");
    let err = overgraph_mapping::validate_sqlite_table_schemas(&docs, &sqlite).unwrap_err();
    assert!(matches!(err, MappingError::Validation(msg) if msg.contains("main")));
}

#[test]
fn accepts_table_doc_for_view_or_matview_name() {
    let mut docs = example_docs();
    for d in &mut docs {
        if d["kind"] == "table" && d["name"] == "customer" {
            d["table"] = json!("customer_v");
        }
    }
    validate_links(&docs).unwrap();
}
