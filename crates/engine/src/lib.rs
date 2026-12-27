mod error;
mod eval;
mod parser;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use overgraph_index::{decode_key, encode_key, pin_current, PinnedGeneration};
use overgraph_target::{hydrate_by_keys, select_start_keys, TargetPool, TargetValue};
use serde_json::Value;

pub use error::EngineError;
pub use eval::Cell;
pub use parser::parse;

use eval::{filter_rows, project, Row};
use parser::{CmpOp, Dir, Expr, Lit, NodePat, Query};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_rows: usize,
    pub max_frontier: usize,
    pub max_hydrate_keys: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rows: 10_000,
            max_frontier: 10_000,
            max_hydrate_keys: 10_000,
        }
    }
}

struct Budget {
    keys: std::collections::HashSet<Vec<u8>>,
    max_hydrate_keys: usize,
}

impl Budget {
    fn new(max_hydrate_keys: usize) -> Self {
        Self {
            keys: std::collections::HashSet::new(),
            max_hydrate_keys,
        }
    }

    fn touch(&mut self, key: &[u8]) -> Result<(), EngineError> {
        self.keys.insert(key.to_vec());
        if self.keys.len() > self.max_hydrate_keys {
            return Err(EngineError::Execute("hydrate key limit exceeded".into()));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct QueryOutput {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

pub struct Engine {
    pub index_root: std::path::PathBuf,
    pub pool: TargetPool,
    pub limits: Limits,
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
        let out = execute_pattern(&self.pool, &pinned, &query, &params, &self.limits).await?;
        if out.rows.len() > self.limits.max_rows {
            return Err(EngineError::Execute("row limit exceeded".into()));
        }
        Ok(out)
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

async fn execute_pattern(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
) -> Result<QueryOutput, EngineError> {
    let rel0 = &query.pattern.rels[0];
    if rel0.min_hops != 1 || rel0.max_hops != 1 {
        return execute_varlen(pool, pinned, query, params, limits).await;
    }
    if query.pattern.rels.len() > 1 {
        return execute_chain(pool, pinned, query, params, limits).await;
    }
    execute_hop(pool, pinned, query, params, limits).await
}

async fn execute_hop(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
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

    let start_filters =
        collect_eq_filters(&start_var, &hop.start, query.where_clause.as_ref(), params)?;
    let end_filters = collect_eq_filters(&end_var, &hop.end, query.where_clause.as_ref(), params)?;
    let expand_from_end = start_filters.is_empty() && !end_filters.is_empty();
    let mut budget = Budget::new(limits.max_hydrate_keys);
    let mut rows = Vec::new();
    if expand_from_end {
        let ords = candidate_ordinals(
            pool,
            pinned,
            node_end,
            end_table,
            &end_keys,
            &end_filters,
            limits.max_hydrate_keys,
        )
        .await?;
        for ord in ords {
            let pairs = if matches!(hop.rel.dir, Dir::In) {
                edge_index.forward.expand(ord)
            } else {
                edge_index.reverse().expand(ord)
            };
            for (dst, edge_ord) in pairs {
                let mut row = Row {
                    vars: HashMap::new(),
                };
                row.vars.insert(
                    end_var.clone(),
                    hydrate_node(
                        pool,
                        pinned,
                        node_end,
                        end_table,
                        &end_keys,
                        ord,
                        &mut budget,
                    )
                    .await?,
                );
                row.vars.insert(
                    start_var.clone(),
                    hydrate_node(
                        pool,
                        pinned,
                        node_start,
                        start_table,
                        &start_keys,
                        dst,
                        &mut budget,
                    )
                    .await?,
                );
                row.vars.insert(
                    rel_var.clone(),
                    hydrate_edge(pool, pinned, edge, edge_ord, &mut budget).await?,
                );
                rows.push(row);
            }
        }
    } else {
        let ords = candidate_ordinals(
            pool,
            pinned,
            node_start,
            start_table,
            &start_keys,
            &start_filters,
            limits.max_hydrate_keys,
        )
        .await?;
        for ord in ords {
            let pairs = if matches!(hop.rel.dir, Dir::In) {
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
                    hydrate_node(
                        pool,
                        pinned,
                        node_start,
                        start_table,
                        &start_keys,
                        ord,
                        &mut budget,
                    )
                    .await?,
                );
                row.vars.insert(
                    end_var.clone(),
                    hydrate_node(
                        pool,
                        pinned,
                        node_end,
                        end_table,
                        &end_keys,
                        dst,
                        &mut budget,
                    )
                    .await?,
                );
                row.vars.insert(
                    rel_var.clone(),
                    hydrate_edge(pool, pinned, edge, edge_ord, &mut budget).await?,
                );
                rows.push(row);
            }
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
    budget: &mut Budget,
) -> Result<HashMap<String, Cell>, EngineError> {
    let bytes = table
        .key(ord)
        .ok_or_else(|| EngineError::Execute("bad ordinal".into()))?;
    budget.touch(bytes)?;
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
    budget: &mut Budget,
) -> Result<HashMap<String, Cell>, EngineError> {
    let mut map = HashMap::new();
    let Some(keys) = pinned.edge_keys.get(edge["name"].as_str().unwrap()) else {
        return Ok(map);
    };
    let Some(bytes) = keys.get(edge_ord as usize) else {
        return Ok(map);
    };
    budget.touch(bytes)?;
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

async fn execute_chain(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
) -> Result<QueryOutput, EngineError> {
    let pattern = &query.pattern;
    let start_label = pattern.nodes[0]
        .label
        .clone()
        .or_else(|| {
            infer_label(
                &pinned.mapping,
                &pattern.rels[0].rel_type,
                pattern.rels[0].dir,
                true,
            )
        })
        .ok_or_else(|| EngineError::Bind("cannot infer start label".into()))?;
    let start_table = pinned
        .keys
        .get(&start_label)
        .ok_or_else(|| EngineError::Bind(format!("missing keys for {start_label}")))?;
    let start_var = pattern.nodes[0].var.clone().unwrap_or_else(|| "n0".into());
    let start_node = find_node(&pinned.mapping, &start_label)?;
    let start_keys = key_cols(start_node);

    let start_filters = collect_eq_filters(
        &start_var,
        &pattern.nodes[0],
        query.where_clause.as_ref(),
        params,
    )?;
    let start_ords = candidate_ordinals(
        pool,
        pinned,
        start_node,
        start_table,
        &start_keys,
        &start_filters,
        limits.max_hydrate_keys,
    )
    .await?;
    let mut budget = Budget::new(limits.max_hydrate_keys);
    let mut frontier: Vec<(u32, Row, String)> = Vec::new();
    for ord in start_ords {
        let mut row = Row {
            vars: HashMap::new(),
        };
        row.vars.insert(
            start_var.clone(),
            hydrate_node(
                pool,
                pinned,
                start_node,
                start_table,
                &start_keys,
                ord,
                &mut budget,
            )
            .await?,
        );
        frontier.push((ord, row, start_label.clone()));
    }

    for (i, rel) in pattern.rels.iter().enumerate() {
        let edge = find_edge(&pinned.mapping, &rel.rel_type)?;
        let edge_index = pinned
            .edges
            .get(&rel.rel_type)
            .ok_or_else(|| EngineError::Bind(format!("missing edges {}", rel.rel_type)))?;
        let next_label = pattern.nodes[i + 1]
            .label
            .clone()
            .or_else(|| infer_label(&pinned.mapping, &rel.rel_type, rel.dir, false))
            .ok_or_else(|| EngineError::Bind("cannot infer chain label".into()))?;
        let next_node = find_node(&pinned.mapping, &next_label)?;
        let next_table = pinned
            .keys
            .get(&next_label)
            .ok_or_else(|| EngineError::Bind(format!("missing keys for {next_label}")))?;
        let next_keys = key_cols(next_node);
        let next_var = pattern.nodes[i + 1]
            .var
            .clone()
            .unwrap_or_else(|| format!("n{}", i + 1));
        let rel_var = rel.var.clone().unwrap_or_else(|| format!("r{i}"));
        let mut next_frontier = Vec::new();
        for (ord, row, _) in frontier {
            let pairs = if matches!(rel.dir, Dir::In) {
                edge_index.reverse().expand(ord)
            } else {
                edge_index.forward.expand(ord)
            };
            for (dst, edge_ord) in pairs {
                let mut nrow = row.clone();
                nrow.vars.insert(
                    next_var.clone(),
                    hydrate_node(
                        pool,
                        pinned,
                        next_node,
                        next_table,
                        &next_keys,
                        dst,
                        &mut budget,
                    )
                    .await?,
                );
                nrow.vars.insert(
                    rel_var.clone(),
                    hydrate_edge(pool, pinned, edge, edge_ord, &mut budget).await?,
                );
                next_frontier.push((dst, nrow, next_label.clone()));
            }
        }
        if next_frontier.len() > limits.max_frontier {
            return Err(EngineError::Execute("frontier limit exceeded".into()));
        }
        frontier = next_frontier;
    }

    let mut rows: Vec<Row> = frontier.into_iter().map(|(_, r, _)| r).collect();
    if let Some(expr) = &query.where_clause {
        rows = filter_rows(rows, expr, params)?;
    }
    let (columns, out) = project(query, rows)?;
    Ok(QueryOutput { columns, rows: out })
}

async fn execute_varlen(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
) -> Result<QueryOutput, EngineError> {
    let pattern = &query.pattern;
    let rel = &pattern.rels[0];
    let edge = find_edge(&pinned.mapping, &rel.rel_type)?;
    let from = edge["from"].as_str().unwrap();
    let to = edge["to"].as_str().unwrap();
    if from != to && rel.max_hops > 1 {
        return Err(EngineError::Bind(
            "variable-length path with from != to and max_hops > 1 is rejected".into(),
        ));
    }
    let start_label = pattern.nodes[0]
        .label
        .clone()
        .unwrap_or_else(|| from.to_string());
    let end_label = pattern.nodes[1]
        .label
        .clone()
        .unwrap_or_else(|| to.to_string());
    let start_table = pinned.keys.get(&start_label).unwrap();
    let end_table = pinned.keys.get(&end_label).unwrap();
    let start_node = find_node(&pinned.mapping, &start_label)?;
    let end_node = find_node(&pinned.mapping, &end_label)?;
    let edge_index = pinned.edges.get(&rel.rel_type).unwrap();
    let start_var = pattern.nodes[0].var.clone().unwrap_or_else(|| "a".into());
    let end_var = pattern.nodes[1].var.clone().unwrap_or_else(|| "b".into());

    let start_filters = collect_eq_filters(
        &start_var,
        &pattern.nodes[0],
        query.where_clause.as_ref(),
        params,
    )?;
    let start_ords = candidate_ordinals(
        pool,
        pinned,
        start_node,
        start_table,
        &key_cols(start_node),
        &start_filters,
        limits.max_hydrate_keys,
    )
    .await?;
    let mut budget = Budget::new(limits.max_hydrate_keys);
    let mut rows = Vec::new();
    for start in start_ords {
        let reached = reachability(
            edge_index,
            rel.dir,
            start,
            rel.min_hops,
            rel.max_hops,
            limits.max_frontier,
        )?;
        for dst in reached {
            let mut row = Row {
                vars: HashMap::new(),
            };
            row.vars.insert(
                start_var.clone(),
                hydrate_node(
                    pool,
                    pinned,
                    start_node,
                    start_table,
                    &key_cols(start_node),
                    start,
                    &mut budget,
                )
                .await?,
            );
            row.vars.insert(
                end_var.clone(),
                hydrate_node(
                    pool,
                    pinned,
                    end_node,
                    end_table,
                    &key_cols(end_node),
                    dst,
                    &mut budget,
                )
                .await?,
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

fn reachability(
    edge_index: &overgraph_index::EdgeIndex,
    dir: Dir,
    start: u32,
    min_hops: u32,
    max_hops: u32,
    max_frontier: usize,
) -> Result<Vec<u32>, EngineError> {
    let mut result_seen = std::collections::HashSet::new();
    let mut frontier = vec![start];
    if min_hops == 0 {
        result_seen.insert(start);
    }
    for hop in 1..=max_hops {
        let mut next_seen = std::collections::HashSet::new();
        let mut next = Vec::new();
        for src in frontier {
            let pairs = if matches!(dir, Dir::In) {
                edge_index.reverse().expand(src)
            } else {
                edge_index.forward.expand(src)
            };
            for (dst, _) in pairs {
                if next_seen.insert(dst) {
                    next.push(dst);
                    if hop >= min_hops {
                        result_seen.insert(dst);
                    }
                }
            }
        }
        if next.len() > max_frontier {
            return Err(EngineError::Execute("frontier limit exceeded".into()));
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    let mut out: Vec<u32> = result_seen.into_iter().collect();
    out.sort();
    Ok(out)
}

fn collect_eq_filters(
    var: &str,
    node: &NodePat,
    where_clause: Option<&Expr>,
    params: &HashMap<String, TargetValue>,
) -> Result<Vec<(String, TargetValue)>, EngineError> {
    let mut out = Vec::new();
    for (prop, lit) in &node.props {
        out.push((prop.clone(), lit_value(lit, params)?));
    }
    if let Some(expr) = where_clause {
        collect_and_eq(expr, var, params, &mut out)?;
    }
    Ok(out)
}

fn collect_and_eq(
    expr: &Expr,
    var: &str,
    params: &HashMap<String, TargetValue>,
    out: &mut Vec<(String, TargetValue)>,
) -> Result<(), EngineError> {
    match expr {
        Expr::And(a, b) => {
            collect_and_eq(a, var, params, out)?;
            collect_and_eq(b, var, params, out)?;
        }
        Expr::Cmp {
            op: CmpOp::Eq,
            left,
            right,
        } => {
            if let (Expr::Prop { var: v, prop }, Expr::Lit(lit)) = (left.as_ref(), right.as_ref()) {
                if v == var {
                    out.push((prop.clone(), lit_value(lit, params)?));
                }
            } else if let (Expr::Lit(lit), Expr::Prop { var: v, prop }) =
                (left.as_ref(), right.as_ref())
            {
                if v == var {
                    out.push((prop.clone(), lit_value(lit, params)?));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn lit_value(lit: &Lit, params: &HashMap<String, TargetValue>) -> Result<TargetValue, EngineError> {
    Ok(match lit {
        Lit::Null => TargetValue::Null,
        Lit::Bool(v) => TargetValue::Bool(*v),
        Lit::Int(v) => TargetValue::Int(*v),
        Lit::Float(v) => TargetValue::Float(*v),
        Lit::String(v) => TargetValue::String(v.clone()),
        Lit::Param(name) => params
            .get(name)
            .cloned()
            .ok_or_else(|| EngineError::Execute(format!("missing parameter ${name}")))?,
    })
}

async fn candidate_ordinals(
    pool: &TargetPool,
    pinned: &PinnedGeneration,
    node: &Value,
    table: &overgraph_index::KeyTable,
    key_cols: &[String],
    filters: &[(String, TargetValue)],
    max_keys: usize,
) -> Result<Vec<u32>, EngineError> {
    if filters.is_empty() {
        return Ok((0..table.len() as u32).collect());
    }
    let view = node["view"].as_str().unwrap();
    let keys = select_start_keys(pool, &pinned.mapping, view, key_cols, filters, max_keys).await?;
    let mut ords = Vec::new();
    for key in keys {
        let encoded = encode_key(&key)?;
        if let Some(ord) = table.ordinal(&encoded) {
            ords.push(ord);
        }
    }
    Ok(ords)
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
