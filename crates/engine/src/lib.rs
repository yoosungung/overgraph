mod error;
mod eval;
mod parser;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use overgraph_index::{decode_key, pin_current, PinnedGeneration};
use overgraph_target::{hydrate_by_keys, TargetPool, TargetValue};
use serde_json::Value;

pub use error::EngineError;
pub use eval::Cell;
pub use parser::parse;

use eval::{filter_rows, project, Row};
use parser::{Dir, Query};

#[derive(Debug)]
pub struct QueryOutput {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

pub struct Engine {
    pub index_root: std::path::PathBuf,
    pub pool: TargetPool,
}

impl Engine {
    pub async fn execute(
        &self,
        target: &str,
        cypher: &str,
        params: HashMap<String, TargetValue>,
    ) -> Result<QueryOutput, EngineError> {
        reject_writes(cypher)?;
        let query = parse(cypher)?;
        let pinned = pin_current(&self.index_root, target)?;
        execute_hop(&self.pool, &pinned, &query, &params).await
    }
}

fn reject_writes(cypher: &str) -> Result<(), EngineError> {
    let u = cypher.to_ascii_uppercase();
    for kw in ["CREATE", "MERGE", " SET ", "DELETE", "REMOVE"] {
        if u.contains(kw) || u.starts_with(kw.trim()) {
            return Err(EngineError::Parse("write clauses are rejected".into()));
        }
    }
    Ok(())
}

async fn execute_hop(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
) -> Result<QueryOutput, EngineError> {
    let hop = &query.hop;
    let start_label = hop
        .start
        .label
        .clone()
        .or_else(|| infer_label(&pinned.mapping, &hop.rel.rel_type, hop.rel.dir, true))
        .ok_or_else(|| EngineError::Bind("cannot infer start label".into()))?;
    let end_label = hop
        .end
        .label
        .clone()
        .or_else(|| infer_label(&pinned.mapping, &hop.rel.rel_type, hop.rel.dir, false))
        .ok_or_else(|| EngineError::Bind("cannot infer end label".into()))?;
    let start_var = hop.start.var.clone().unwrap_or_else(|| "start".into());
    let end_var = hop.end.var.clone().unwrap_or_else(|| "end".into());
    let rel_var = hop.rel.var.clone().unwrap_or_else(|| "rel".into());

    let node_start = find_node(&pinned.mapping, &start_label)?;
    let node_end = find_node(&pinned.mapping, &end_label)?;
    let edge = find_edge(&pinned.mapping, &hop.rel.rel_type)?;

    let start_keys = key_cols(node_start);
    let end_keys = key_cols(node_end);
    let start_table = pinned
        .keys
        .get(&start_label)
        .ok_or_else(|| EngineError::Bind(format!("missing keys for {start_label}")))?;
    let end_table = pinned
        .keys
        .get(&end_label)
        .ok_or_else(|| EngineError::Bind(format!("missing keys for {end_label}")))?;
    let edge_index = pinned
        .edges
        .get(&hop.rel.rel_type)
        .ok_or_else(|| EngineError::Bind(format!("missing edges {}", hop.rel.rel_type)))?;

    let mut rows = Vec::new();
    let n = start_table.len() as u32;
    for ord in 0..n {
        let expand_from_end = matches!(hop.rel.dir, Dir::In);
        let pairs = if expand_from_end {
            // MATCH (a)<-[:R]-(b) means b -R-> a, so reverse from start a
            edge_index.reverse().expand(ord)
        } else {
            edge_index.forward.expand(ord)
        };
        for (dst, edge_ord) in pairs {
            let mut row = Row {
                vars: HashMap::new(),
            };
            row.vars.insert(
                start_var.clone(),
                hydrate_node(pool, pinned, node_start, start_table, &start_keys, ord).await?,
            );
            row.vars.insert(
                end_var.clone(),
                hydrate_node(pool, pinned, node_end, end_table, &end_keys, dst).await?,
            );
            row.vars.insert(
                rel_var.clone(),
                hydrate_edge(pool, pinned, edge, edge_ord).await?,
            );
            rows.push(row);
        }
    }

    if let Some(expr) = &query.where_clause {
        rows = filter_rows(rows, expr, params)?;
    }
    let (columns, out) = project(query, rows)?;
    Ok(QueryOutput { columns, rows: out })
}

async fn hydrate_node(
    pool: &TargetPool,
    pinned: &PinnedGeneration,
    node: &Value,
    table: &overgraph_index::KeyTable,
    key_cols: &[String],
    ord: u32,
) -> Result<HashMap<String, Cell>, EngineError> {
    let bytes = table
        .key(ord)
        .ok_or_else(|| EngineError::Execute("bad ordinal".into()))?;
    let key_vals = decode_key(bytes)?;
    let view = node["view"].as_str().unwrap();
    let mut cols = key_cols.to_vec();
    if let Some(props) = node.get("properties").and_then(|v| v.as_array()) {
        for p in props {
            if let Some(s) = p.as_str() {
                if !cols.iter().any(|c| c == s) {
                    cols.push(s.to_string());
                }
            }
        }
    }
    let rows = hydrate_by_keys(
        pool,
        &pinned.mapping,
        view,
        &cols,
        key_cols,
        &[key_vals],
        10,
    )
    .await?;
    let mut map = HashMap::new();
    if let Some(r) = rows.first() {
        for (i, c) in cols.iter().enumerate() {
            map.insert(c.clone(), Cell::from(r[i].clone()));
        }
    }
    Ok(map)
}

async fn hydrate_edge(
    pool: &TargetPool,
    pinned: &PinnedGeneration,
    edge: &Value,
    edge_ord: u64,
) -> Result<HashMap<String, Cell>, EngineError> {
    let mut map = HashMap::new();
    let Some(keys) = pinned.edge_keys.get(edge["name"].as_str().unwrap()) else {
        return Ok(map);
    };
    let Some(bytes) = keys.get(edge_ord as usize) else {
        return Ok(map);
    };
    let key_vals = decode_key(bytes)?;
    let key_cols = key_cols(edge);
    let view = edge["view"].as_str().unwrap();
    let mut cols = key_cols.clone();
    if let Some(props) = edge.get("properties").and_then(|v| v.as_array()) {
        for p in props {
            if let Some(s) = p.as_str() {
                if !cols.iter().any(|c| c == s) {
                    cols.push(s.to_string());
                }
            }
        }
    }
    let rows = hydrate_by_keys(
        pool,
        &pinned.mapping,
        view,
        &cols,
        &key_cols,
        &[key_vals],
        10,
    )
    .await?;
    if let Some(r) = rows.first() {
        for (i, c) in cols.iter().enumerate() {
            map.insert(c.clone(), Cell::from(r[i].clone()));
        }
    }
    Ok(map)
}

fn find_node<'a>(docs: &'a [Value], name: &str) -> Result<&'a Value, EngineError> {
    docs.iter()
        .find(|d| d["kind"] == "node" && d["name"] == name)
        .ok_or_else(|| EngineError::Bind(format!("unknown label {name}")))
}

fn find_edge<'a>(docs: &'a [Value], name: &str) -> Result<&'a Value, EngineError> {
    docs.iter()
        .find(|d| d["kind"] == "edge" && d["name"] == name)
        .ok_or_else(|| EngineError::Bind(format!("unknown relationship {name}")))
}

fn key_cols(doc: &Value) -> Vec<String> {
    doc.get("key")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn infer_label(docs: &[Value], rel: &str, dir: Dir, start: bool) -> Option<String> {
    let edge = docs
        .iter()
        .find(|d| d["kind"] == "edge" && d["name"] == rel)?;
    let from = edge["from"].as_str()?.to_string();
    let to = edge["to"].as_str()?.to_string();
    Some(match (dir, start) {
        (Dir::Out, true) | (Dir::In, false) => from,
        (Dir::Out, false) | (Dir::In, true) => to,
    })
}

#[allow(dead_code)]
fn _path(_: &Path) {}
