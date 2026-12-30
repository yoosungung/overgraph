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
pub use parser::{parse, Statement};

use eval::{
    cell_to_target, coerce_target_value, distinct_cell_rows, distinct_mapped_rows, filter_rows,
    project, Row,
};
use parser::{CmpOp, Dir, Expr, Lit, MatchClause, NodePat, Pattern, Query, ReturnItem};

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
        let stmt = parse(cypher)?;
        let pinned = pin_current(&self.index_root, target)?;
        let out = if stmt.arms.len() == 1 {
            execute_pattern(&self.pool, &pinned, &stmt.arms[0], &params, &self.limits).await?
        } else {
            execute_union(&self.pool, &pinned, &stmt, &params, &self.limits).await?
        };
        if out.rows.len() > self.limits.max_rows {
            return Err(EngineError::Execute("row limit exceeded".into()));
        }
        Ok(out)
    }
}

async fn execute_union(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    stmt: &parser::Statement,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
) -> Result<QueryOutput, EngineError> {
    let mut columns: Option<Vec<String>> = None;
    let mut rows = Vec::new();
    for arm in &stmt.arms {
        let out = execute_pattern(pool, pinned, arm, params, limits).await?;
        match &columns {
            Some(expected) if expected != &out.columns => {
                return Err(EngineError::Execute(
                    "UNION arms must return the same column names".into(),
                ));
            }
            None => columns = Some(out.columns.clone()),
            _ => {}
        }
        rows.extend(out.rows);
    }
    if !stmt.union_all {
        rows = distinct_cell_rows(rows);
    }
    Ok(QueryOutput {
        columns: columns.unwrap_or_default(),
        rows,
    })
}

async fn execute_pattern(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
) -> Result<QueryOutput, EngineError> {
    if needs_pipeline(query) {
        return execute_pipeline(pool, pinned, query, params, limits).await;
    }
    let rel0 = &query.pattern.rels[0];
    if rel0.min_hops != 1 || rel0.max_hops != 1 {
        return execute_varlen(pool, pinned, query, params, limits).await;
    }
    if query.pattern.rels.len() > 1 {
        return execute_chain(pool, pinned, query, params, limits).await;
    }
    execute_hop(pool, pinned, query, params, limits).await
}

fn needs_pipeline(query: &Query) -> bool {
    query.unwind.is_some()
        || query.matches.len() > 1
        || query.with_clause.is_some()
        || query.pattern.rels.is_empty()
        || query
            .matches
            .iter()
            .any(|m| m.optional || m.pattern.rels.iter().any(|r| !r.props.is_empty()))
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

    let start_filters = collect_eq_filters(
        &start_var,
        &hop.start,
        query.where_clause.as_ref(),
        params,
        None,
    )?;
    let end_filters = collect_eq_filters(
        &end_var,
        &hop.end,
        query.where_clause.as_ref(),
        params,
        None,
    )?;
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
    let key_vals = coerce_key_vals(&pinned.mapping, view, key_cols, key_vals);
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
            map.insert(
                c.clone(),
                hydrated_cell(&pinned.mapping, view, c, r[i].clone()),
            );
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
    let key_vals = coerce_key_vals(&pinned.mapping, view, &key_cols, key_vals);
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
            map.insert(
                c.clone(),
                hydrated_cell(&pinned.mapping, view, c, r[i].clone()),
            );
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
        None,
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
        None,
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
    row: Option<&Row>,
) -> Result<Vec<(String, TargetValue)>, EngineError> {
    let mut out = Vec::new();
    for (prop, expr) in &node.props {
        out.push((prop.clone(), expr_value(expr, params, row)?));
    }
    if let Some(expr) = where_clause {
        collect_and_eq(expr, var, params, row, &mut out)?;
    }
    Ok(out)
}

fn collect_and_eq(
    expr: &Expr,
    var: &str,
    params: &HashMap<String, TargetValue>,
    row: Option<&Row>,
    out: &mut Vec<(String, TargetValue)>,
) -> Result<(), EngineError> {
    match expr {
        Expr::And(a, b) => {
            collect_and_eq(a, var, params, row, out)?;
            collect_and_eq(b, var, params, row, out)?;
        }
        Expr::Cmp {
            op: CmpOp::Eq,
            left,
            right,
        } => {
            if let Expr::Prop { var: v, prop } = left.as_ref() {
                if v == var {
                    if let Ok(val) = expr_value(right, params, row) {
                        out.push((prop.clone(), val));
                    }
                }
            } else if let Expr::Prop { var: v, prop } = right.as_ref() {
                if v == var {
                    if let Ok(val) = expr_value(left, params, row) {
                        out.push((prop.clone(), val));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn expr_value(
    expr: &Expr,
    params: &HashMap<String, TargetValue>,
    row: Option<&Row>,
) -> Result<TargetValue, EngineError> {
    match expr {
        Expr::Lit(lit) => lit_value(lit, params),
        Expr::Prop { var, prop } => {
            let cell = row
                .and_then(|r| r.vars.get(var))
                .and_then(|m| m.get(prop))
                .cloned()
                .unwrap_or(Cell::Null);
            Ok(cell_to_target(cell))
        }
        _ => Err(EngineError::Execute(
            "unsupported property expression".into(),
        )),
    }
}

fn mapped_column_type(docs: &[Value], view: &str, column: &str) -> Option<String> {
    let view_doc = docs
        .iter()
        .find(|d| d["kind"] == "view" && d["name"] == view)?;
    let mapping = view_doc["columns"]
        .as_array()?
        .iter()
        .find(|c| c["name"] == column)?;
    let source = mapping["mappings"].as_array()?.first()?;
    let table_name = source["source"].as_str()?;
    let phys = source["column"].as_str()?;
    let table = docs
        .iter()
        .find(|d| d["kind"] == "table" && d["name"] == table_name)?;
    table["columns"]
        .as_array()?
        .iter()
        .find(|c| c["name"] == phys)?["type"]
        .as_str()
        .map(str::to_string)
}

fn hydrated_cell(docs: &[Value], view: &str, column: &str, value: TargetValue) -> Cell {
    match mapped_column_type(docs, view, column) {
        Some(ty) => Cell::from(coerce_target_value(value, &ty)),
        None => Cell::from(value),
    }
}

fn coerce_key_vals(
    docs: &[Value],
    view: &str,
    key_cols: &[String],
    key_vals: Vec<TargetValue>,
) -> Vec<TargetValue> {
    key_cols
        .iter()
        .zip(key_vals)
        .map(|(col, val)| match mapped_column_type(docs, view, col) {
            Some(ty) => coerce_target_value(val, &ty),
            None => val,
        })
        .collect()
}

fn coerce_filters(docs: &[Value], view: &str, filters: &mut [(String, TargetValue)]) {
    for (col, val) in filters {
        if let Some(ty) = mapped_column_type(docs, view, col) {
            *val = coerce_target_value(val.clone(), &ty);
        }
    }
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
    let mut filters = filters.to_vec();
    coerce_filters(&pinned.mapping, view, &mut filters);
    let keys = select_start_keys(pool, &pinned.mapping, view, key_cols, &filters, max_keys).await?;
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

async fn execute_pipeline(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
) -> Result<QueryOutput, EngineError> {
    let mut rows = vec![Row {
        vars: HashMap::new(),
    }];
    if let Some(unwind) = &query.unwind {
        rows = unwind_rows(unwind, params)?;
    }
    let mut budget = Budget::new(limits.max_hydrate_keys);
    for clause in &query.matches {
        rows = apply_match(pool, pinned, rows, clause, params, limits, &mut budget).await?;
    }
    if let Some(with) = &query.with_clause {
        rows = apply_with(rows, with, params)?;
    }
    let (columns, out) = project(query, rows)?;
    Ok(QueryOutput { columns, rows: out })
}

fn unwind_rows(
    unwind: &parser::UnwindClause,
    params: &HashMap<String, TargetValue>,
) -> Result<Vec<Row>, EngineError> {
    let value = expr_value(&unwind.expr, params, None)?;
    let items = match value {
        TargetValue::Null => return Ok(Vec::new()),
        TargetValue::List(items) => items,
        other => {
            return Err(EngineError::Execute(format!(
                "UNWIND expects a list, got {other:?}"
            )))
        }
    };
    let mut rows = Vec::new();
    for item in items {
        let mut map = HashMap::new();
        match item {
            TargetValue::Map(fields) => {
                for (k, v) in fields {
                    map.insert(k, Cell::from(v));
                }
            }
            other => {
                map.insert(String::new(), Cell::from(other));
            }
        }
        let mut row = Row {
            vars: HashMap::new(),
        };
        row.vars.insert(unwind.alias.clone(), map);
        rows.push(row);
    }
    Ok(rows)
}

async fn apply_match(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    inputs: Vec<Row>,
    clause: &MatchClause,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
    budget: &mut Budget,
) -> Result<Vec<Row>, EngineError> {
    let mut out = Vec::new();
    for input in inputs {
        let produced = match_pattern(
            pool,
            pinned,
            &input,
            &clause.pattern,
            params,
            limits,
            budget,
        )
        .await?;
        if produced.is_empty() {
            if clause.optional {
                out.push(null_extend(input, &clause.pattern));
            }
        } else {
            out.extend(produced);
        }
    }
    if let Some(expr) = &clause.where_clause {
        out = filter_rows(out, expr, params)?;
    }
    Ok(out)
}

fn null_extend(mut row: Row, pattern: &Pattern) -> Row {
    for node in &pattern.nodes {
        if let Some(var) = &node.var {
            row.vars.entry(var.clone()).or_default();
        }
    }
    for rel in &pattern.rels {
        if let Some(var) = &rel.var {
            row.vars.entry(var.clone()).or_default();
        }
    }
    row
}

async fn match_pattern(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    input: &Row,
    pattern: &Pattern,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
    budget: &mut Budget,
) -> Result<Vec<Row>, EngineError> {
    if pattern.rels.is_empty() {
        return match_node(
            pool,
            pinned,
            input,
            &pattern.nodes[0],
            params,
            limits,
            budget,
        )
        .await;
    }
    if pattern.rels.len() != 1 || pattern.rels[0].min_hops != 1 || pattern.rels[0].max_hops != 1 {
        return Err(EngineError::Execute(
            "pipeline MATCH currently supports node-only or 1-hop patterns".into(),
        ));
    }
    match_hop(pool, pinned, input, pattern, params, limits, budget).await
}

async fn match_node(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    input: &Row,
    node_pat: &NodePat,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
    budget: &mut Budget,
) -> Result<Vec<Row>, EngineError> {
    let label = node_pat
        .label
        .clone()
        .ok_or_else(|| EngineError::Bind("node MATCH requires a label".into()))?;
    let var = node_pat.var.clone().unwrap_or_else(|| "n".into());
    let node = find_node(&pinned.mapping, &label)?;
    let table = pinned
        .keys
        .get(&label)
        .ok_or_else(|| EngineError::Bind(format!("missing keys for {label}")))?;
    let keys = key_cols(node);
    let filters = collect_eq_filters(&var, node_pat, None, params, Some(input))?;
    let mut ords = if let Some(bound) = bound_ordinal(input, &var, table, &keys)? {
        vec![bound]
    } else {
        candidate_ordinals(
            pool,
            pinned,
            node,
            table,
            &keys,
            &filters,
            limits.max_hydrate_keys,
        )
        .await?
    };
    ords.sort();
    ords.dedup();
    let mut rows = Vec::new();
    for ord in ords {
        let hydrated = hydrate_node(pool, pinned, node, table, &keys, ord, budget).await?;
        if !props_match(&hydrated, &filters) {
            continue;
        }
        let mut row = input.clone();
        row.vars.insert(var.clone(), hydrated);
        rows.push(row);
    }
    Ok(rows)
}

async fn match_hop(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    input: &Row,
    pattern: &Pattern,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
    budget: &mut Budget,
) -> Result<Vec<Row>, EngineError> {
    let rel = &pattern.rels[0];
    let start_pat = &pattern.nodes[0];
    let end_pat = &pattern.nodes[1];
    let start_label = start_pat
        .label
        .clone()
        .or_else(|| infer_label(&pinned.mapping, &rel.rel_type, rel.dir, true))
        .ok_or_else(|| EngineError::Bind("cannot infer start label".into()))?;
    let end_label = end_pat
        .label
        .clone()
        .or_else(|| infer_label(&pinned.mapping, &rel.rel_type, rel.dir, false))
        .ok_or_else(|| EngineError::Bind("cannot infer end label".into()))?;
    let start_var = start_pat.var.clone().unwrap_or_else(|| "start".into());
    let end_var = end_pat.var.clone().unwrap_or_else(|| "end".into());
    let rel_var = rel.var.clone().unwrap_or_else(|| "rel".into());
    let start_node = find_node(&pinned.mapping, &start_label)?;
    let end_node = find_node(&pinned.mapping, &end_label)?;
    let edge = find_edge(&pinned.mapping, &rel.rel_type)?;
    let start_keys = key_cols(start_node);
    let end_keys = key_cols(end_node);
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
        .get(&rel.rel_type)
        .ok_or_else(|| EngineError::Bind(format!("missing edges {}", rel.rel_type)))?;
    let start_filters = collect_eq_filters(&start_var, start_pat, None, params, Some(input))?;
    let end_filters = collect_eq_filters(&end_var, end_pat, None, params, Some(input))?;
    let bound_start = bound_ordinal(input, &start_var, start_table, &start_keys)?;
    let bound_end = bound_ordinal(input, &end_var, end_table, &end_keys)?;
    let expand_from_end = bound_start.is_none()
        && (bound_end.is_some() || (start_filters.is_empty() && !end_filters.is_empty()));
    let mut rows = Vec::new();
    if expand_from_end {
        let ords = if let Some(ord) = bound_end {
            vec![ord]
        } else {
            candidate_ordinals(
                pool,
                pinned,
                end_node,
                end_table,
                &end_keys,
                &end_filters,
                limits.max_hydrate_keys,
            )
            .await?
        };
        for ord in ords {
            let pairs = if matches!(rel.dir, Dir::In) {
                edge_index.forward.expand(ord)
            } else {
                edge_index.reverse().expand(ord)
            };
            for (dst, edge_ord) in pairs {
                if let Some(want) = bound_start {
                    if dst != want {
                        continue;
                    }
                }
                let start_hyd = hydrate_node(
                    pool,
                    pinned,
                    start_node,
                    start_table,
                    &start_keys,
                    dst,
                    budget,
                )
                .await?;
                let end_hyd =
                    hydrate_node(pool, pinned, end_node, end_table, &end_keys, ord, budget).await?;
                let rel_hyd = hydrate_edge(pool, pinned, edge, edge_ord, budget).await?;
                if !props_match(&start_hyd, &start_filters)
                    || !props_match(&end_hyd, &end_filters)
                    || !rel_props_match(&rel_hyd, rel, params, input)?
                {
                    continue;
                }
                let mut row = input.clone();
                row.vars.insert(start_var.clone(), start_hyd);
                row.vars.insert(end_var.clone(), end_hyd);
                row.vars.insert(rel_var.clone(), rel_hyd);
                rows.push(row);
            }
        }
    } else {
        let ords = if let Some(ord) = bound_start {
            vec![ord]
        } else {
            candidate_ordinals(
                pool,
                pinned,
                start_node,
                start_table,
                &start_keys,
                &start_filters,
                limits.max_hydrate_keys,
            )
            .await?
        };
        for ord in ords {
            let pairs = if matches!(rel.dir, Dir::In) {
                edge_index.reverse().expand(ord)
            } else {
                edge_index.forward.expand(ord)
            };
            for (dst, edge_ord) in pairs {
                if let Some(want) = bound_end {
                    if dst != want {
                        continue;
                    }
                }
                let start_hyd = hydrate_node(
                    pool,
                    pinned,
                    start_node,
                    start_table,
                    &start_keys,
                    ord,
                    budget,
                )
                .await?;
                let end_hyd =
                    hydrate_node(pool, pinned, end_node, end_table, &end_keys, dst, budget).await?;
                let rel_hyd = hydrate_edge(pool, pinned, edge, edge_ord, budget).await?;
                if !props_match(&start_hyd, &start_filters)
                    || !props_match(&end_hyd, &end_filters)
                    || !rel_props_match(&rel_hyd, rel, params, input)?
                {
                    continue;
                }
                let mut row = input.clone();
                row.vars.insert(start_var.clone(), start_hyd);
                row.vars.insert(end_var.clone(), end_hyd);
                row.vars.insert(rel_var.clone(), rel_hyd);
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

fn bound_ordinal(
    row: &Row,
    var: &str,
    table: &overgraph_index::KeyTable,
    key_cols: &[String],
) -> Result<Option<u32>, EngineError> {
    let Some(props) = row.vars.get(var) else {
        return Ok(None);
    };
    if props.is_empty() {
        return Ok(None);
    }
    let mut key_vals = Vec::new();
    for col in key_cols {
        let Some(cell) = props.get(col) else {
            return Ok(None);
        };
        key_vals.push(cell_to_target(cell.clone()));
    }
    let encoded = encode_key(&key_vals)?;
    if let Some(ord) = table.ordinal(&encoded) {
        return Ok(Some(ord));
    }
    let as_text: Vec<TargetValue> = key_vals
        .iter()
        .map(|v| match v.as_key_string() {
            Some(s) => TargetValue::String(s),
            None => v.clone(),
        })
        .collect();
    let encoded = encode_key(&as_text)?;
    Ok(table.ordinal(&encoded))
}

fn target_eq(got: &TargetValue, want: &TargetValue) -> bool {
    if got == want {
        return true;
    }
    match (got, want) {
        (TargetValue::Uuid(_), TargetValue::String(_)) => {
            coerce_target_value(want.clone(), "uuid") == *got
        }
        (TargetValue::String(_), TargetValue::Uuid(_)) => {
            coerce_target_value(got.clone(), "uuid") == *want
        }
        (TargetValue::Decimal(_), TargetValue::String(_)) => {
            coerce_target_value(want.clone(), "numeric") == *got
        }
        (TargetValue::Date(_), TargetValue::String(_)) => {
            coerce_target_value(want.clone(), "date") == *got
        }
        (TargetValue::Timestamp(_), TargetValue::String(_)) => {
            coerce_target_value(want.clone(), "timestamp") == *got
        }
        (TargetValue::Timestamptz(_), TargetValue::String(_)) => {
            coerce_target_value(want.clone(), "timestamptz") == *got
        }
        _ => false,
    }
}

fn props_match(hydrated: &HashMap<String, Cell>, filters: &[(String, TargetValue)]) -> bool {
    for (prop, want) in filters {
        let got = hydrated
            .get(prop)
            .cloned()
            .map(cell_to_target)
            .unwrap_or(TargetValue::Null);
        if !target_eq(&got, want) {
            return false;
        }
    }
    true
}

fn rel_props_match(
    hydrated: &HashMap<String, Cell>,
    rel: &parser::RelPat,
    params: &HashMap<String, TargetValue>,
    row: &Row,
) -> Result<bool, EngineError> {
    for (prop, expr) in &rel.props {
        let want = expr_value(expr, params, Some(row))?;
        let got = hydrated
            .get(prop)
            .cloned()
            .map(cell_to_target)
            .unwrap_or(TargetValue::Null);
        if !target_eq(&got, &want) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn apply_with(
    rows: Vec<Row>,
    with: &parser::WithClause,
    params: &HashMap<String, TargetValue>,
) -> Result<Vec<Row>, EngineError> {
    let mut out = Vec::new();
    for row in rows {
        let mut next = Row {
            vars: HashMap::new(),
        };
        for item in &with.items {
            match item {
                ReturnItem::Prop { var, prop, alias } => {
                    let cell = row
                        .vars
                        .get(var)
                        .and_then(|m| m.get(prop))
                        .cloned()
                        .unwrap_or(Cell::Null);
                    next.vars
                        .insert(alias.clone(), HashMap::from([(String::new(), cell)]));
                }
                ReturnItem::Name { name, alias } => {
                    let cell = row
                        .vars
                        .get(name)
                        .and_then(|m| m.get("").cloned().or_else(|| m.values().next().cloned()))
                        .unwrap_or(Cell::Null);
                    next.vars
                        .insert(alias.clone(), HashMap::from([(String::new(), cell)]));
                }
                _ => {
                    return Err(EngineError::Execute(
                        "WITH currently supports property projection".into(),
                    ))
                }
            }
        }
        out.push(next);
    }
    if with.distinct {
        out = distinct_mapped_rows(out);
    }
    if let Some(expr) = &with.where_clause {
        out = filter_rows(out, expr, params)?;
    }
    Ok(out)
}

#[allow(dead_code)]
fn _path(_: &Path) {}
