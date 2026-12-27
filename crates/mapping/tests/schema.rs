use overgraph_mapping::links::example_docs;
use overgraph_mapping::schema::validate_document;
use serde_json::json;

#[test]
fn examples_match_schema() {
    for doc in example_docs() {
        validate_document(&doc).unwrap_or_else(|e| panic!("{e} in {doc}"));
    }
}

#[test]
fn rejects_missing_kind() {
    let err = validate_document(&json!({"name": "x"})).unwrap_err();
    assert!(matches!(
        err,
        overgraph_mapping::MappingError::Validation(_)
    ));
}

#[test]
fn rejects_permission_filters() {
    let mut table: serde_json::Value =
        serde_json::from_str(include_str!("../examples/tables/customer.json")).unwrap();
    table["permission_filters"] = json!([]);
    assert!(validate_document(&table).is_err());
}

#[test]
fn rejects_join_without_relationship() {
    let mut view: serde_json::Value =
        serde_json::from_str(include_str!("../examples/views/customer_region.json")).unwrap();
    view["joins"][0]
        .as_object_mut()
        .unwrap()
        .remove("relationship");
    assert!(validate_document(&view).is_err());
}

#[test]
fn rejects_edge_properties_without_key() {
    let mut edge: serde_json::Value =
        serde_json::from_str(include_str!("../examples/edges/BOUGHT.json")).unwrap();
    edge.as_object_mut().unwrap().remove("key");
    assert!(validate_document(&edge).is_err());
}

#[test]
fn rejects_physical_ident_with_semicolon() {
    let mut table: serde_json::Value =
        serde_json::from_str(include_str!("../examples/tables/customer.json")).unwrap();
    table["columns"][0]["name"] = json!("a;drop");
    assert!(validate_document(&table).is_err());
}
