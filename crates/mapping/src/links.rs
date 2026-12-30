use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::Value;

use crate::error::MappingError;
use crate::filter::validate_static_filter;

pub fn validate_sqlite_table_schemas(
    docs: &[Value],
    sqlite_targets: &std::collections::HashSet<String>,
) -> Result<(), MappingError> {
    for doc in docs {
        if doc.get("kind").and_then(|v| v.as_str()) != Some("table") {
            continue;
        }
        let target = doc.get("target").and_then(|v| v.as_str()).unwrap_or("");
        if !sqlite_targets.contains(target) {
            continue;
        }
        let schema = doc.get("schema").and_then(|v| v.as_str()).unwrap_or("");
        if schema != "main" {
            let name = doc.get("name").and_then(|v| v.as_str()).unwrap_or("");
            return Err(MappingError::validation(format!(
                "sqlite table {name}: schema must be \"main\", got {schema}"
            )));
        }
    }
    Ok(())
}

pub fn validate_links(docs: &[Value]) -> Result<(), MappingError> {
    let mut by_kind: HashMap<&str, HashMap<String, &Value>> = HashMap::new();
    for doc in docs {
        let kind = doc
            .get("kind")
            .and_then(|v| v.as_str())
            .ok_or_else(|| MappingError::validation("document missing kind"))?;
        let name = doc
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| MappingError::validation("document missing name"))?
            .to_string();
        let slot = by_kind.entry(kind).or_default();
        if slot.insert(name.clone(), doc).is_some() {
            return Err(MappingError::validation(format!("duplicate {kind}/{name}")));
        }
    }

    let tables = by_kind.get("table").cloned().unwrap_or_default();
    let views = by_kind.get("view").cloned().unwrap_or_default();
    let nodes = by_kind.get("node").cloned().unwrap_or_default();
    let edges = by_kind.get("edge").cloned().unwrap_or_default();

    for (name, table) in &tables {
        validate_table(name, table, &tables)?;
    }
    for (name, view) in &views {
        validate_view(name, view, &tables)?;
    }
    for (name, node) in &nodes {
        validate_node(name, node, &views)?;
    }

    let mut edge_names_by_target: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (name, edge) in &edges {
        let target = doc_target(edge)
            .ok_or_else(|| MappingError::validation(format!("edge {name}: target missing")))?;
        if !edge_names_by_target
            .entry(target)
            .or_default()
            .insert(name.as_str())
        {
            return Err(MappingError::validation(format!(
                "edge name {name} is not unique in target {target}"
            )));
        }
        validate_edge(name, edge, &views, &nodes)?;
    }
    Ok(())
}

fn validate_table(
    name: &str,
    table: &Value,
    tables: &HashMap<String, &Value>,
) -> Result<(), MappingError> {
    let table_target = doc_target(table)
        .ok_or_else(|| MappingError::validation(format!("table {name}: target missing")))?;
    let schema = table
        .get("schema")
        .and_then(|v| v.as_str())
        .ok_or_else(|| MappingError::validation(format!("table {name}: schema missing")))?;
    // SQLite catalogs use schema "main"; other physical schemas are allowed for Postgres.
    let _ = schema;

    let cols = table_column_names(table);
    if let Some(pk) = table.get("pk").and_then(|v| v.as_array()) {
        for col in pk {
            let c = col.as_str().unwrap_or("");
            if !cols.contains(c) {
                return Err(MappingError::validation(format!(
                    "table {name}: pk column {c} not in columns"
                )));
            }
        }
    }
    if let Some(fks) = table.get("fk").and_then(|v| v.as_array()) {
        for fk in fks {
            let ref_table = fk
                .pointer("/references/table")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    MappingError::validation(format!("table {name}: fk.references.table missing"))
                })?;
            if !tables.contains_key(ref_table) {
                return Err(MappingError::validation(format!(
                    "table {name}: fk references unknown table {ref_table}"
                )));
            }
            let ref_target = doc_target(tables[ref_table]).ok_or_else(|| {
                MappingError::validation(format!("table {ref_table}: target missing"))
            })?;
            if ref_target != table_target {
                return Err(MappingError::validation(format!(
                    "table {name}: fk target {table_target} != referenced table {ref_table} target {ref_target}"
                )));
            }
        }
    }
    for field in ["scope_filter", "default_filter"] {
        match table.get(field) {
            None | Some(Value::Null) => {}
            Some(filter) => {
                let expr = filter
                    .get("expression")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        MappingError::validation(format!(
                            "table {name}: {field}.expression missing"
                        ))
                    })?;
                validate_static_filter(name, field, expr, &cols)?;
            }
        }
    }
    Ok(())
}

fn validate_view(
    name: &str,
    view: &Value,
    tables: &HashMap<String, &Value>,
) -> Result<(), MappingError> {
    let view_target = doc_target(view)
        .ok_or_else(|| MappingError::validation(format!("view {name}: target missing")))?;
    let combine = view
        .get("combine")
        .and_then(|v| v.as_str())
        .ok_or_else(|| MappingError::validation(format!("view {name}: combine missing")))?;
    let sources = view
        .get("sources")
        .and_then(|v| v.as_array())
        .ok_or_else(|| MappingError::validation(format!("view {name}: sources missing")))?;

    let mut source_aliases: HashSet<String> = HashSet::new();
    let mut alias_table: HashMap<String, &Value> = HashMap::new();
    for src in sources {
        let alias = source_alias(src).ok_or_else(|| {
            MappingError::validation(format!("view {name}: source alias/table missing"))
        })?;
        let catalog = source_catalog(src).ok_or_else(|| {
            MappingError::validation(format!("view {name}: source table missing"))
        })?;
        let table = tables.get(catalog).ok_or_else(|| {
            MappingError::validation(format!(
                "view {name}: unknown source catalog {catalog} for combine={combine}"
            ))
        })?;
        if !source_aliases.insert(alias.to_string()) {
            return Err(MappingError::validation(format!(
                "view {name}: duplicate source alias {alias}"
            )));
        }
        let lt = doc_target(table)
            .ok_or_else(|| MappingError::validation(format!("table {catalog}: target missing")))?;
        if lt != view_target {
            return Err(MappingError::validation(format!(
                "view {name}: target {view_target} != leaf table target {lt}"
            )));
        }
        alias_table.insert(alias.to_string(), *table);
    }

    let joins = view
        .get("joins")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if combine == "join" {
        if sources.len() >= 2 && joins.is_empty() {
            return Err(MappingError::validation(format!(
                "view {name}: join view with 2+ sources requires joins"
            )));
        }
        let mut adj: HashMap<String, Vec<String>> = HashMap::new();
        for (i, join) in joins.iter().enumerate() {
            let left = join.get("left").and_then(|v| v.as_str()).ok_or_else(|| {
                MappingError::validation(format!("view {name}: joins[{i}].left missing"))
            })?;
            let right = join.get("right").and_then(|v| v.as_str()).ok_or_else(|| {
                MappingError::validation(format!("view {name}: joins[{i}].right missing"))
            })?;
            if join.get("relationship").and_then(|v| v.as_str()).is_none() {
                return Err(MappingError::validation(format!(
                    "view {name}: joins[{i}] requires relationship"
                )));
            }
            if !source_aliases.contains(left) || !source_aliases.contains(right) {
                return Err(MappingError::validation(format!(
                    "view {name}: join aliases {left}/{right} not in sources"
                )));
            }
            adj.entry(left.to_string())
                .or_default()
                .push(right.to_string());
            adj.entry(right.to_string())
                .or_default()
                .push(left.to_string());
        }
        if sources.len() >= 2 {
            let start = source_alias(&sources[0]).unwrap().to_string();
            let mut seen = HashSet::from([start.clone()]);
            let mut q = VecDeque::from([start]);
            while let Some(cur) = q.pop_front() {
                if let Some(nbs) = adj.get(&cur) {
                    for n in nbs {
                        if seen.insert(n.clone()) {
                            q.push_back(n.clone());
                        }
                    }
                }
            }
            if seen.len() != source_aliases.len() {
                return Err(MappingError::validation(format!(
                    "view {name}: join graph is not a single connected component (CROSS JOIN rejected)"
                )));
            }
        }
    }

    if combine == "union" && sources.len() < 2 {
        return Err(MappingError::validation(format!(
            "view {name}: union requires 2+ sources"
        )));
    }

    let mut col_names: HashSet<String> = HashSet::new();
    if let Some(cols) = view.get("columns").and_then(|v| v.as_array()) {
        for col in cols {
            let cname = col.get("name").and_then(|v| v.as_str()).ok_or_else(|| {
                MappingError::validation(format!("view {name}: column missing name"))
            })?;
            if !col_names.insert(cname.to_string()) {
                return Err(MappingError::validation(format!(
                    "view {name}: duplicate column {cname}"
                )));
            }
            let mappings = col
                .get("mappings")
                .and_then(|v| v.as_array())
                .ok_or_else(|| {
                    MappingError::validation(format!(
                        "view {name}: column {cname} mappings missing"
                    ))
                })?;
            let mut mapped_sources = HashSet::new();
            for m in mappings {
                let src = m.get("source").and_then(|v| v.as_str()).ok_or_else(|| {
                    MappingError::validation(format!("view {name}: mapping.source missing"))
                })?;
                if !source_aliases.contains(src) {
                    return Err(MappingError::validation(format!(
                        "view {name}: mapping source {src} not in sources"
                    )));
                }
                mapped_sources.insert(src.to_string());
                let phys = m.get("column").and_then(|v| v.as_str()).ok_or_else(|| {
                    MappingError::validation(format!("view {name}: mapping.column missing"))
                })?;
                let table = alias_table.get(src).unwrap();
                if !table_column_names(table).contains(phys) {
                    return Err(MappingError::validation(format!(
                        "view {name}: mapping {src}.{phys} not in source table"
                    )));
                }
            }
            if combine == "union" {
                for alias in &source_aliases {
                    if !mapped_sources.contains(alias) {
                        return Err(MappingError::validation(format!(
                            "view {name}: union column {cname} missing mapping for {alias}"
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_node(
    name: &str,
    node: &Value,
    views: &HashMap<String, &Value>,
) -> Result<(), MappingError> {
    let node_target = doc_target(node)
        .ok_or_else(|| MappingError::validation(format!("node {name}: target missing")))?;
    let view_name = node
        .get("view")
        .and_then(|v| v.as_str())
        .ok_or_else(|| MappingError::validation(format!("node {name}: view missing")))?;
    let view = views.get(view_name).ok_or_else(|| {
        MappingError::validation(format!("node {name}: unknown view {view_name}"))
    })?;
    let view_target = doc_target(view)
        .ok_or_else(|| MappingError::validation(format!("view {view_name}: target missing")))?;
    if node_target != view_target {
        return Err(MappingError::validation(format!(
            "node {name}: target {node_target} != view {view_name} target {view_target}"
        )));
    }
    if let Some(joins) = view.get("joins").and_then(|v| v.as_array()) {
        for join in joins {
            if join.get("relationship").and_then(|v| v.as_str()) == Some("one_to_many") {
                return Err(MappingError::validation(format!(
                    "node {name}: view {view_name} has one_to_many join"
                )));
            }
        }
    }
    let cols = view_column_names(view);
    for key in string_list(node, "key")? {
        if !cols.contains(&key) {
            return Err(MappingError::validation(format!(
                "node {name}: key {key} not in view {view_name}"
            )));
        }
    }
    if let Some(props) = node.get("properties").and_then(|v| v.as_array()) {
        for p in props {
            let pname = p.as_str().unwrap_or("");
            if !cols.contains(pname) {
                return Err(MappingError::validation(format!(
                    "node {name}: property {pname} not in view {view_name}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_edge(
    name: &str,
    edge: &Value,
    views: &HashMap<String, &Value>,
    nodes: &HashMap<String, &Value>,
) -> Result<(), MappingError> {
    let edge_target = doc_target(edge)
        .ok_or_else(|| MappingError::validation(format!("edge {name}: target missing")))?;
    let view_name = edge
        .get("view")
        .and_then(|v| v.as_str())
        .ok_or_else(|| MappingError::validation(format!("edge {name}: view missing")))?;
    let view = views.get(view_name).ok_or_else(|| {
        MappingError::validation(format!("edge {name}: unknown view {view_name}"))
    })?;
    let view_target = doc_target(view)
        .ok_or_else(|| MappingError::validation(format!("view {view_name}: target missing")))?;
    if edge_target != view_target {
        return Err(MappingError::validation(format!(
            "edge {name}: target {edge_target} != view {view_name} target {view_target}"
        )));
    }
    let cols = view_column_names(view);

    let from_name = edge
        .get("from")
        .and_then(|v| v.as_str())
        .ok_or_else(|| MappingError::validation(format!("edge {name}: from missing")))?;
    let to_name = edge
        .get("to")
        .and_then(|v| v.as_str())
        .ok_or_else(|| MappingError::validation(format!("edge {name}: to missing")))?;
    let from_node = nodes.get(from_name).ok_or_else(|| {
        MappingError::validation(format!("edge {name}: unknown from node {from_name}"))
    })?;
    let to_node = nodes.get(to_name).ok_or_else(|| {
        MappingError::validation(format!("edge {name}: unknown to node {to_name}"))
    })?;
    for (label, node) in [("from", from_node), ("to", to_node)] {
        let nt = doc_target(node).unwrap_or("");
        if nt != edge_target {
            return Err(MappingError::validation(format!(
                "edge {name}: {label} node target {nt} != edge target {edge_target}"
            )));
        }
    }

    let from_key = string_list(edge, "from_key")?;
    let to_key = string_list(edge, "to_key")?;
    let from_node_key = string_list(from_node, "key")?;
    let to_node_key = string_list(to_node, "key")?;
    if from_key.len() != from_node_key.len() {
        return Err(MappingError::validation(format!(
            "edge {name}: from_key length {} != node {from_name} key length {}",
            from_key.len(),
            from_node_key.len()
        )));
    }
    if to_key.len() != to_node_key.len() {
        return Err(MappingError::validation(format!(
            "edge {name}: to_key length {} != node {to_name} key length {}",
            to_key.len(),
            to_node_key.len()
        )));
    }
    for k in from_key.iter().chain(to_key.iter()) {
        if !cols.contains(k) {
            return Err(MappingError::validation(format!(
                "edge {name}: key column {k} not in view {view_name}"
            )));
        }
    }

    let props = edge
        .get("properties")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if !props.is_empty() && edge.get("key").is_none() {
        return Err(MappingError::validation(format!(
            "edge {name}: properties require key"
        )));
    }
    if let Some(keys) = edge.get("key") {
        for k in string_list_value(keys, name, "key")? {
            if !cols.contains(&k) {
                return Err(MappingError::validation(format!(
                    "edge {name}: key {k} not in view {view_name}"
                )));
            }
        }
    }
    for p in &props {
        let pname = p.as_str().unwrap_or("");
        if !cols.contains(pname) {
            return Err(MappingError::validation(format!(
                "edge {name}: property {pname} not in view {view_name}"
            )));
        }
    }
    Ok(())
}

fn doc_target(doc: &Value) -> Option<&str> {
    doc.get("target").and_then(|v| v.as_str())
}

fn source_alias(src: &Value) -> Option<&str> {
    src.get("alias")
        .and_then(|v| v.as_str())
        .or_else(|| src.get("table").and_then(|v| v.as_str()))
}

fn source_catalog(src: &Value) -> Option<&str> {
    src.get("table").and_then(|v| v.as_str())
}

fn table_column_names(table: &Value) -> HashSet<String> {
    table
        .get("columns")
        .and_then(|v| v.as_array())
        .map(|cols| {
            cols.iter()
                .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn view_column_names(view: &Value) -> HashSet<String> {
    view.get("columns")
        .and_then(|v| v.as_array())
        .map(|cols| {
            cols.iter()
                .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn string_list(doc: &Value, field: &str) -> Result<Vec<String>, MappingError> {
    let v = doc.get(field).ok_or_else(|| {
        MappingError::validation(format!(
            "{} missing {field}",
            doc.get("name").and_then(|n| n.as_str()).unwrap_or("?")
        ))
    })?;
    string_list_value(
        v,
        doc.get("name").and_then(|n| n.as_str()).unwrap_or("?"),
        field,
    )
}

fn string_list_value(v: &Value, name: &str, field: &str) -> Result<Vec<String>, MappingError> {
    let arr = v
        .as_array()
        .ok_or_else(|| MappingError::validation(format!("{name}: {field} must be an array")))?;
    Ok(arr
        .iter()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect())
}

pub fn example_docs() -> Vec<Value> {
    [
        include_str!("../examples/tables/customer.json"),
        include_str!("../examples/tables/region.json"),
        include_str!("../examples/tables/product.json"),
        include_str!("../examples/tables/sales_history.json"),
        include_str!("../examples/views/customer.json"),
        include_str!("../examples/views/customer_region.json"),
        include_str!("../examples/views/product.json"),
        include_str!("../examples/views/sales_history.json"),
        include_str!("../examples/nodes/Customer.json"),
        include_str!("../examples/nodes/Product.json"),
        include_str!("../examples/edges/BOUGHT.json"),
    ]
    .into_iter()
    .map(|s| serde_json::from_str(s).unwrap())
    .collect()
}
