#![allow(clippy::too_many_arguments)]

mod cancel;
mod error;
mod eval;
mod parser;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use overgraph_index::{decode_key, encode_key, GenerationStore, PinnedGeneration};
use overgraph_target::{hydrate_by_keys, select_start_keys, TargetPool, TargetValue};
use serde_json::Value;

pub use cancel::Cancel;
pub use error::EngineError;
pub use eval::Cell;
pub use parser::{parse, ReturnItem, Statement};

use eval::{
    cell_to_target, coerce_target_value, distinct_cell_rows, distinct_mapped_rows, filter_rows,
    project, Row,
};
use parser::{CmpOp, Dir, Expr, Lit, MatchClause, NodePat, Pattern, Query};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_rows: usize,
    pub max_frontier: usize,
    pub max_hydrate_keys: usize,
    pub max_edges: usize,
    pub max_intermediate_rows: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rows: 10_000,
            max_frontier: 10_000,
            max_hydrate_keys: 10_000,
            max_edges: 100_000,
            max_intermediate_rows: 100_000,
        }
    }
}

struct Budget {
    keys: HashSet<Vec<u8>>,
    max_hydrate_keys: usize,
    edges: usize,
    max_edges: usize,
    intermediate: usize,
    max_intermediate_rows: usize,
    missing: u64,
    cancel: cancel::Cancel,
    steps: usize,
}

impl Budget {
    fn new(limits: &Limits) -> Self {
        Self {
            keys: HashSet::new(),
            max_hydrate_keys: limits.max_hydrate_keys,
            edges: 0,
            max_edges: limits.max_edges,
            intermediate: 0,
            max_intermediate_rows: limits.max_intermediate_rows,
            missing: 0,
            cancel: cancel::current(),
            steps: 0,
        }
    }

    fn check_cancel(&self) -> Result<(), EngineError> {
        if self.cancel.is_cancelled() {
            Err(EngineError::Execute("query cancelled".into()))
        } else {
            Ok(())
        }
    }

    async fn cooperate(&mut self) -> Result<(), EngineError> {
        self.steps = self.steps.saturating_add(1);
        self.check_cancel()?;
        if self.steps.is_multiple_of(32) {
            tokio::task::yield_now().await;
            self.check_cancel()?;
        }
        Ok(())
    }

    fn touch(&mut self, key: &[u8]) -> Result<(), EngineError> {
        self.keys.insert(key.to_vec());
        if self.keys.len() > self.max_hydrate_keys {
            return Err(EngineError::Execute("hydrate key limit exceeded".into()));
        }
        Ok(())
    }

    fn scan_edge(&mut self) -> Result<(), EngineError> {
        self.check_cancel()?;
        self.edges += 1;
        if self.edges > self.max_edges {
            return Err(EngineError::Execute("edge scan limit exceeded".into()));
        }
        Ok(())
    }

    fn intermediate_row(&mut self) -> Result<(), EngineError> {
        self.intermediate += 1;
        if self.intermediate > self.max_intermediate_rows {
            return Err(EngineError::Execute(
                "intermediate row limit exceeded".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct QueryOutput {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
    pub missing_hydrate_rows: u64,
}

pub struct Engine {
    pub index_root: std::path::PathBuf,
    pub pool: TargetPool,
    pub limits: Limits,
    generations: GenerationStore,
}

impl Engine {
    pub fn new(index_root: std::path::PathBuf, pool: TargetPool, limits: Limits) -> Self {
        Self::with_eager_reverse(index_root, pool, limits, false)
    }

    pub fn with_eager_reverse(
        index_root: std::path::PathBuf,
        pool: TargetPool,
        limits: Limits,
        eager_reverse: bool,
    ) -> Self {
        Self {
            generations: GenerationStore::new(&index_root).with_eager_reverse(eager_reverse),
            index_root,
            pool,
            limits,
        }
    }

    pub async fn execute(
        &self,
        target: &str,
        cypher: &str,
        params: HashMap<String, TargetValue>,
    ) -> Result<QueryOutput, EngineError> {
        self.execute_with_cancel(target, cypher, params, Cancel::none())
            .await
    }

    pub async fn execute_with_cancel(
        &self,
        target: &str,
        cypher: &str,
        params: HashMap<String, TargetValue>,
        cancel: Cancel,
    ) -> Result<QueryOutput, EngineError> {
        cancel::QUERY_CANCEL
            .scope(cancel, self.execute_inner(target, cypher, params))
            .await
    }

    pub fn generation_id(&self, target: &str) -> Result<String, EngineError> {
        Ok(self.generations.pin(target)?.generation_id.clone())
    }

    pub fn index_stats(&self, target: &str) -> Result<(u64, u64), EngineError> {
        let pinned = self.generations.pin(target)?;
        Ok((pinned.memory_bytes(), pinned.age_seconds()))
    }

    async fn execute_inner(
        &self,
        target: &str,
        cypher: &str,
        params: HashMap<String, TargetValue>,
    ) -> Result<QueryOutput, EngineError> {
        let stmt = parse(cypher)?;
        let pinned = self.generations.pin(target)?;
        if cancel::current().is_cancelled() {
            return Err(EngineError::Execute("query cancelled".into()));
        }
        let mut missing = 0u64;
        let out = if stmt.arms.len() == 1 {
            execute_pattern(
                &self.pool,
                &pinned,
                &stmt.arms[0],
                &params,
                &self.limits,
                &mut missing,
            )
            .await?
        } else {
            execute_union(
                &self.pool,
                &pinned,
                &stmt,
                &params,
                &self.limits,
                &mut missing,
            )
            .await?
        };
        if out.rows.len() > self.limits.max_rows {
            return Err(EngineError::Execute("row limit exceeded".into()));
        }
        if missing > 0 {
            eprintln!("overgraph: dropped {missing} rows whose keys are missing from the target");
        }
        Ok(QueryOutput {
            missing_hydrate_rows: missing,
            ..out
        })
    }
}

async fn execute_union(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    stmt: &parser::Statement,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
    missing: &mut u64,
) -> Result<QueryOutput, EngineError> {
    let mut columns: Option<Vec<String>> = None;
    let mut rows = Vec::new();
    for arm in &stmt.arms {
        let out = execute_pattern(pool, pinned, arm, params, limits, missing).await?;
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
        missing_hydrate_rows: *missing,
    })
}

async fn execute_pattern(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
    missing: &mut u64,
) -> Result<QueryOutput, EngineError> {
    if needs_pipeline(query) {
        return execute_pipeline(pool, pinned, query, params, limits, missing).await;
    }
    let rel0 = &query.pattern.rels[0];
    if rel0.min_hops != 1 || rel0.max_hops != 1 {
        return execute_varlen(pool, pinned, query, params, limits, missing).await;
    }
    if query.pattern.rels.len() > 1 {
        return execute_chain(pool, pinned, query, params, limits, missing).await;
    }
    execute_hop(pool, pinned, query, params, limits, missing).await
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
    missing: &mut u64,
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
    let expand_into = !start_filters.is_empty() && !end_filters.is_empty();
    let mut budget = Budget::new(limits);
    let mut hops = Vec::new();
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
                budget.scan_edge()?;
                budget.intermediate_row()?;
                budget.cooperate().await?;
                hops.push((dst, ord, edge_ord));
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
        let end_set = if expand_into {
            Some(
                candidate_ordinals(
                    pool,
                    pinned,
                    node_end,
                    end_table,
                    &end_keys,
                    &end_filters,
                    limits.max_hydrate_keys,
                )
                .await?
                .into_iter()
                .collect::<HashSet<u32>>(),
            )
        } else {
            None
        };
        for ord in ords {
            let pairs = if matches!(hop.rel.dir, Dir::In) {
                edge_index.reverse().expand(ord)
            } else {
                edge_index.forward.expand(ord)
            };
            for (dst, edge_ord) in pairs {
                budget.scan_edge()?;
                budget.cooperate().await?;
                if end_set.as_ref().is_some_and(|set| !set.contains(&dst)) {
                    continue;
                }
                budget.intermediate_row()?;
                hops.push((ord, dst, edge_ord));
            }
        }
    }

    let start_ords: Vec<u32> = hops.iter().map(|(s, _, _)| *s).collect();
    let end_ords: Vec<u32> = hops.iter().map(|(_, e, _)| *e).collect();
    let edge_ords: Vec<u64> = hops.iter().map(|(_, _, r)| *r).collect();
    let start_maps = hydrate_nodes_batch(
        pool,
        pinned,
        node_start,
        start_table,
        &start_keys,
        &start_ords,
        &mut budget,
        skip_hydrate(query, &start_var, &start_keys, &hop.start),
    )
    .await?;
    let end_maps = hydrate_nodes_batch(
        pool,
        pinned,
        node_end,
        end_table,
        &end_keys,
        &end_ords,
        &mut budget,
        skip_hydrate(query, &end_var, &end_keys, &hop.end),
    )
    .await?;
    let rel_maps = hydrate_edges_batch(
        pool,
        pinned,
        edge,
        &edge_ords,
        &mut budget,
        skip_edge_hydrate(query, &rel_var, edge, &hop.rel),
    )
    .await?;

    let mut rows = Vec::new();
    for (start_ord, end_ord, edge_ord) in hops {
        let Some(start_hyd) = start_maps.get(&start_ord) else {
            budget.missing += 1;
            continue;
        };
        let Some(end_hyd) = end_maps.get(&end_ord) else {
            budget.missing += 1;
            continue;
        };
        let Some(rel_hyd) = rel_maps.get(&edge_ord) else {
            budget.missing += 1;
            continue;
        };
        if !props_match(start_hyd, &start_filters) || !props_match(end_hyd, &end_filters) {
            continue;
        }
        let mut row = Row {
            vars: HashMap::new(),
        };
        row.vars.insert(start_var.clone(), start_hyd.clone());
        row.vars.insert(end_var.clone(), end_hyd.clone());
        row.vars.insert(rel_var.clone(), rel_hyd.clone());
        rows.push(row);
    }
    *missing += budget.missing;

    if let Some(expr) = &query.where_clause {
        rows = filter_rows(rows, expr, params)?;
    }
    let (columns, out) = project(query, rows)?;
    Ok(QueryOutput {
        columns,
        rows: out,
        missing_hydrate_rows: *missing,
    })
}

fn node_prop_cols(node: &Value, key_cols: &[String]) -> Vec<String> {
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
    cols
}

fn map_from_row(
    docs: &[Value],
    view: &str,
    cols: &[String],
    row: &[TargetValue],
) -> HashMap<String, Cell> {
    let mut map = HashMap::new();
    for (i, c) in cols.iter().enumerate() {
        map.insert(c.clone(), hydrated_cell(docs, view, c, row[i].clone()));
    }
    map
}

fn key_map_from_vals(
    docs: &[Value],
    view: &str,
    key_cols: &[String],
    key_vals: &[TargetValue],
) -> HashMap<String, Cell> {
    let mut map = HashMap::new();
    for (col, val) in key_cols.iter().zip(key_vals) {
        map.insert(col.clone(), hydrated_cell(docs, view, col, val.clone()));
    }
    map
}

fn lookup_hydrated_row(
    rows: &[Vec<TargetValue>],
    docs: &[Value],
    view: &str,
    key_cols: &[String],
    want: &[TargetValue],
) -> Option<Vec<TargetValue>> {
    for row in rows {
        let got = coerce_key_vals(docs, view, key_cols, row[..key_cols.len()].to_vec());
        if got == want {
            return Some(row.clone());
        }
        let got_text: Vec<TargetValue> = got
            .iter()
            .map(|v| match v.as_key_string() {
                Some(s) => TargetValue::String(s),
                None => v.clone(),
            })
            .collect();
        let want_text: Vec<TargetValue> = want
            .iter()
            .map(|v| match v.as_key_string() {
                Some(s) => TargetValue::String(s),
                None => v.clone(),
            })
            .collect();
        if got_text == want_text {
            return Some(row.clone());
        }
    }
    None
}

async fn hydrate_nodes_batch(
    pool: &TargetPool,
    pinned: &PinnedGeneration,
    node: &Value,
    table: &overgraph_index::KeyTable,
    key_cols: &[String],
    ords: &[u32],
    budget: &mut Budget,
    skip: bool,
) -> Result<HashMap<u32, HashMap<String, Cell>>, EngineError> {
    let mut unique = ords.to_vec();
    unique.sort();
    unique.dedup();
    let view = node["view"].as_str().unwrap();
    let mut out = HashMap::new();
    if unique.is_empty() {
        return Ok(out);
    }
    if skip {
        for ord in unique {
            let bytes = table
                .key(ord)
                .ok_or_else(|| EngineError::Execute("bad ordinal".into()))?;
            budget.touch(bytes)?;
            let key_vals = coerce_key_vals(&pinned.mapping, view, key_cols, decode_key(bytes)?);
            out.insert(
                ord,
                key_map_from_vals(&pinned.mapping, view, key_cols, &key_vals),
            );
        }
        return Ok(out);
    }
    let cols = node_prop_cols(node, key_cols);
    let mut keys = Vec::new();
    let mut by_ord = Vec::new();
    for ord in unique {
        let bytes = table
            .key(ord)
            .ok_or_else(|| EngineError::Execute("bad ordinal".into()))?;
        budget.touch(bytes)?;
        let key_vals = coerce_key_vals(&pinned.mapping, view, key_cols, decode_key(bytes)?);
        keys.push(key_vals);
        by_ord.push(ord);
    }
    let max_rows = keys.len().saturating_mul(10).max(10);
    let rows = hydrate_by_keys(
        pool,
        &pinned.mapping,
        view,
        &cols,
        key_cols,
        &keys,
        max_rows,
    )
    .await?;
    for (ord, key_vals) in by_ord.into_iter().zip(keys) {
        if let Some(row) = lookup_hydrated_row(&rows, &pinned.mapping, view, key_cols, &key_vals) {
            out.insert(ord, map_from_row(&pinned.mapping, view, &cols, &row));
        }
    }
    Ok(out)
}

async fn hydrate_edges_batch(
    pool: &TargetPool,
    pinned: &PinnedGeneration,
    edge: &Value,
    ords: &[u64],
    budget: &mut Budget,
    skip: bool,
) -> Result<HashMap<u64, HashMap<String, Cell>>, EngineError> {
    let mut unique = ords.to_vec();
    unique.sort();
    unique.dedup();
    let mut out = HashMap::new();
    let key_cols = key_cols(edge);
    let Some(keys_table) = pinned.edge_keys.get(edge["name"].as_str().unwrap()) else {
        for ord in unique {
            out.insert(ord, HashMap::new());
        }
        return Ok(out);
    };
    let view = edge["view"].as_str().unwrap();
    if skip || key_cols.is_empty() {
        for ord in unique {
            let Some(bytes) = keys_table.get(ord as usize) else {
                continue;
            };
            budget.touch(bytes)?;
            let key_vals = coerce_key_vals(&pinned.mapping, view, &key_cols, decode_key(bytes)?);
            out.insert(
                ord,
                key_map_from_vals(&pinned.mapping, view, &key_cols, &key_vals),
            );
        }
        return Ok(out);
    }
    let cols = node_prop_cols(edge, &key_cols);
    let mut keys = Vec::new();
    let mut by_ord = Vec::new();
    for ord in unique {
        let Some(bytes) = keys_table.get(ord as usize) else {
            continue;
        };
        budget.touch(bytes)?;
        let key_vals = coerce_key_vals(&pinned.mapping, view, &key_cols, decode_key(bytes)?);
        keys.push(key_vals);
        by_ord.push(ord);
    }
    if keys.is_empty() {
        return Ok(out);
    }
    let max_rows = keys.len().saturating_mul(10).max(10);
    let rows = hydrate_by_keys(
        pool,
        &pinned.mapping,
        view,
        &cols,
        &key_cols,
        &keys,
        max_rows,
    )
    .await?;
    for (ord, key_vals) in by_ord.into_iter().zip(keys) {
        if let Some(row) = lookup_hydrated_row(&rows, &pinned.mapping, view, &key_cols, &key_vals) {
            out.insert(ord, map_from_row(&pinned.mapping, view, &cols, &row));
        }
    }
    Ok(out)
}

fn walk_expr_props(expr: &Expr, out: &mut HashMap<String, HashSet<String>>) {
    match expr {
        Expr::Prop { var, prop } => {
            out.entry(var.clone()).or_default().insert(prop.clone());
        }
        Expr::Not(inner) | Expr::IsNull { expr: inner, .. } => walk_expr_props(inner, out),
        Expr::And(a, b) | Expr::Or(a, b) => {
            walk_expr_props(a, out);
            walk_expr_props(b, out);
        }
        Expr::Cmp { left, right, .. }
        | Expr::StartsWith { left, right }
        | Expr::EndsWith { left, right }
        | Expr::Contains { left, right } => {
            walk_expr_props(left, out);
            walk_expr_props(right, out);
        }
        Expr::In { left, list } => {
            walk_expr_props(left, out);
            for item in list {
                walk_expr_props(item, out);
            }
        }
        Expr::Name { .. } | Expr::Lit(_) => {}
    }
}

fn referenced_props(query: &Query) -> HashMap<String, HashSet<String>> {
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    for item in &query.returns {
        match item {
            ReturnItem::Prop { var, prop, .. } => {
                out.entry(var.clone()).or_default().insert(prop.clone());
            }
            ReturnItem::Agg {
                arg: Some((var, prop)),
                ..
            } => {
                out.entry(var.clone()).or_default().insert(prop.clone());
            }
            _ => {}
        }
    }
    if let Some(with) = &query.with_clause {
        for item in &with.items {
            if let ReturnItem::Prop { var, prop, .. } = item {
                out.entry(var.clone()).or_default().insert(prop.clone());
            }
        }
        if let Some(expr) = &with.where_clause {
            walk_expr_props(expr, &mut out);
        }
    }
    if let Some(expr) = &query.where_clause {
        walk_expr_props(expr, &mut out);
    }
    for clause in &query.matches {
        if let Some(expr) = &clause.where_clause {
            walk_expr_props(expr, &mut out);
        }
        for node in &clause.pattern.nodes {
            if let Some(var) = &node.var {
                for (prop, _) in &node.props {
                    out.entry(var.clone()).or_default().insert(prop.clone());
                }
            }
        }
        for rel in &clause.pattern.rels {
            if let Some(var) = &rel.var {
                for (prop, _) in &rel.props {
                    out.entry(var.clone()).or_default().insert(prop.clone());
                }
            }
        }
    }
    for node in &query.pattern.nodes {
        if let Some(var) = &node.var {
            for (prop, _) in &node.props {
                out.entry(var.clone()).or_default().insert(prop.clone());
            }
        }
    }
    for rel in &query.pattern.rels {
        if let Some(var) = &rel.var {
            for (prop, _) in &rel.props {
                out.entry(var.clone()).or_default().insert(prop.clone());
            }
        }
    }
    out
}

fn skip_hydrate(query: &Query, var: &str, key_cols: &[String], pat: &NodePat) -> bool {
    if pat
        .props
        .iter()
        .any(|(p, _)| !key_cols.iter().any(|k| k == p))
    {
        return false;
    }
    referenced_props(query)
        .get(var)
        .map(|props| props.iter().all(|p| key_cols.iter().any(|k| k == p)))
        .unwrap_or(true)
}

fn skip_edge_hydrate(query: &Query, var: &str, edge: &Value, rel: &parser::RelPat) -> bool {
    let keys = key_cols(edge);
    let props: Vec<String> = edge
        .get("properties")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if rel.props.iter().any(|(p, _)| !keys.iter().any(|k| k == p)) {
        return false;
    }
    let referenced = referenced_props(query);
    let Some(used) = referenced.get(var) else {
        return props.iter().all(|p| keys.iter().any(|k| k == p)) || props.is_empty();
    };
    used.iter().all(|p| keys.iter().any(|k| k == p))
}

async fn execute_chain(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
    missing: &mut u64,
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
    let mut budget = Budget::new(limits);
    let start_maps = hydrate_nodes_batch(
        pool,
        pinned,
        start_node,
        start_table,
        &start_keys,
        &start_ords,
        &mut budget,
        skip_hydrate(query, &start_var, &start_keys, &pattern.nodes[0]),
    )
    .await?;
    let mut frontier: Vec<(u32, Row, String)> = Vec::new();
    for ord in start_ords {
        let Some(hyd) = start_maps.get(&ord) else {
            budget.missing += 1;
            continue;
        };
        let mut row = Row {
            vars: HashMap::new(),
        };
        row.vars.insert(start_var.clone(), hyd.clone());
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
        let mut expanded = Vec::new();
        for (ord, row, _) in frontier {
            let pairs = if matches!(rel.dir, Dir::In) {
                edge_index.reverse().expand(ord)
            } else {
                edge_index.forward.expand(ord)
            };
            for (dst, edge_ord) in pairs {
                budget.scan_edge()?;
                budget.intermediate_row()?;
                budget.cooperate().await?;
                expanded.push((dst, row.clone(), edge_ord));
            }
        }
        let next_ords: Vec<u32> = expanded.iter().map(|(dst, _, _)| *dst).collect();
        let edge_ords: Vec<u64> = expanded.iter().map(|(_, _, e)| *e).collect();
        let next_maps = hydrate_nodes_batch(
            pool,
            pinned,
            next_node,
            next_table,
            &next_keys,
            &next_ords,
            &mut budget,
            skip_hydrate(query, &next_var, &next_keys, &pattern.nodes[i + 1]),
        )
        .await?;
        let rel_maps = hydrate_edges_batch(
            pool,
            pinned,
            edge,
            &edge_ords,
            &mut budget,
            skip_edge_hydrate(query, &rel_var, edge, rel),
        )
        .await?;
        let mut next_frontier = Vec::new();
        for (dst, row, edge_ord) in expanded {
            let Some(next_hyd) = next_maps.get(&dst) else {
                budget.missing += 1;
                continue;
            };
            let Some(rel_hyd) = rel_maps.get(&edge_ord) else {
                budget.missing += 1;
                continue;
            };
            let mut nrow = row;
            nrow.vars.insert(next_var.clone(), next_hyd.clone());
            nrow.vars.insert(rel_var.clone(), rel_hyd.clone());
            next_frontier.push((dst, nrow, next_label.clone()));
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
    *missing += budget.missing;
    Ok(QueryOutput {
        columns,
        rows: out,
        missing_hydrate_rows: *missing,
    })
}

async fn execute_varlen(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    query: &Query,
    params: &HashMap<String, TargetValue>,
    limits: &Limits,
    missing: &mut u64,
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
    let mut budget = Budget::new(limits);
    let mut pairs = Vec::new();
    for start in start_ords {
        let reached = reachability(
            edge_index,
            rel.dir,
            start,
            rel.min_hops,
            rel.max_hops,
            limits.max_frontier,
            &mut budget,
        )
        .await?;
        for dst in reached {
            budget.intermediate_row()?;
            pairs.push((start, dst));
        }
    }
    let start_keys = key_cols(start_node);
    let end_keys = key_cols(end_node);
    let start_list: Vec<u32> = pairs.iter().map(|(s, _)| *s).collect();
    let end_list: Vec<u32> = pairs.iter().map(|(_, d)| *d).collect();
    let start_maps = hydrate_nodes_batch(
        pool,
        pinned,
        start_node,
        start_table,
        &start_keys,
        &start_list,
        &mut budget,
        skip_hydrate(query, &start_var, &start_keys, &pattern.nodes[0]),
    )
    .await?;
    let end_maps = hydrate_nodes_batch(
        pool,
        pinned,
        end_node,
        end_table,
        &end_keys,
        &end_list,
        &mut budget,
        skip_hydrate(query, &end_var, &end_keys, &pattern.nodes[1]),
    )
    .await?;
    let mut rows = Vec::new();
    for (start, dst) in pairs {
        let Some(start_hyd) = start_maps.get(&start) else {
            budget.missing += 1;
            continue;
        };
        let Some(end_hyd) = end_maps.get(&dst) else {
            budget.missing += 1;
            continue;
        };
        let mut row = Row {
            vars: HashMap::new(),
        };
        row.vars.insert(start_var.clone(), start_hyd.clone());
        row.vars.insert(end_var.clone(), end_hyd.clone());
        rows.push(row);
    }
    if let Some(expr) = &query.where_clause {
        rows = filter_rows(rows, expr, params)?;
    }
    let (columns, out) = project(query, rows)?;
    *missing += budget.missing;
    Ok(QueryOutput {
        columns,
        rows: out,
        missing_hydrate_rows: *missing,
    })
}

async fn reachability(
    edge_index: &overgraph_index::EdgeIndex,
    dir: Dir,
    start: u32,
    min_hops: u32,
    max_hops: u32,
    max_frontier: usize,
    budget: &mut Budget,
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
                budget.scan_edge()?;
                budget.cooperate().await?;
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
    missing: &mut u64,
) -> Result<QueryOutput, EngineError> {
    let mut rows = vec![Row {
        vars: HashMap::new(),
    }];
    if let Some(unwind) = &query.unwind {
        rows = unwind_rows(unwind, params)?;
    }
    let mut budget = Budget::new(limits);
    for clause in &query.matches {
        rows = apply_match(
            pool,
            pinned,
            rows,
            clause,
            query,
            params,
            limits,
            &mut budget,
        )
        .await?;
    }
    if let Some(with) = &query.with_clause {
        rows = apply_with(rows, with, params)?;
    }
    let (columns, out) = project(query, rows)?;
    *missing += budget.missing;
    Ok(QueryOutput {
        columns,
        rows: out,
        missing_hydrate_rows: *missing,
    })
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
    query: &Query,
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
            query,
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
    query: &Query,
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
            query,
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
    match_hop(pool, pinned, input, pattern, query, params, limits, budget).await
}

async fn match_node(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    input: &Row,
    node_pat: &NodePat,
    query: &Query,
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
    let maps = hydrate_nodes_batch(
        pool,
        pinned,
        node,
        table,
        &keys,
        &ords,
        budget,
        skip_hydrate(query, &var, &keys, node_pat),
    )
    .await?;
    let mut rows = Vec::new();
    for ord in ords {
        let Some(hydrated) = maps.get(&ord) else {
            budget.missing += 1;
            continue;
        };
        if !props_match(hydrated, &filters) {
            continue;
        }
        let mut row = input.clone();
        row.vars.insert(var.clone(), hydrated.clone());
        rows.push(row);
    }
    Ok(rows)
}

async fn match_hop(
    pool: &TargetPool,
    pinned: &Arc<PinnedGeneration>,
    input: &Row,
    pattern: &Pattern,
    query: &Query,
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
    let expand_into = bound_end.is_none()
        && bound_start.is_none()
        && !start_filters.is_empty()
        && !end_filters.is_empty();
    let mut hops = Vec::new();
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
                budget.scan_edge()?;
                budget.intermediate_row()?;
                budget.cooperate().await?;
                hops.push((dst, ord, edge_ord));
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
        let end_set = if expand_into {
            Some(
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
                .into_iter()
                .collect::<HashSet<u32>>(),
            )
        } else {
            None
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
                if end_set.as_ref().is_some_and(|set| !set.contains(&dst)) {
                    budget.scan_edge()?;
                    budget.cooperate().await?;
                    continue;
                }
                budget.scan_edge()?;
                budget.intermediate_row()?;
                budget.cooperate().await?;
                hops.push((ord, dst, edge_ord));
            }
        }
    }
    let start_ords: Vec<u32> = hops.iter().map(|(s, _, _)| *s).collect();
    let end_ords: Vec<u32> = hops.iter().map(|(_, e, _)| *e).collect();
    let edge_ords: Vec<u64> = hops.iter().map(|(_, _, r)| *r).collect();
    let start_maps = hydrate_nodes_batch(
        pool,
        pinned,
        start_node,
        start_table,
        &start_keys,
        &start_ords,
        budget,
        skip_hydrate(query, &start_var, &start_keys, start_pat),
    )
    .await?;
    let end_maps = hydrate_nodes_batch(
        pool,
        pinned,
        end_node,
        end_table,
        &end_keys,
        &end_ords,
        budget,
        skip_hydrate(query, &end_var, &end_keys, end_pat),
    )
    .await?;
    let rel_maps = hydrate_edges_batch(
        pool,
        pinned,
        edge,
        &edge_ords,
        budget,
        skip_edge_hydrate(query, &rel_var, edge, rel),
    )
    .await?;
    let mut rows = Vec::new();
    for (start_ord, end_ord, edge_ord) in hops {
        let Some(start_hyd) = start_maps.get(&start_ord) else {
            budget.missing += 1;
            continue;
        };
        let Some(end_hyd) = end_maps.get(&end_ord) else {
            budget.missing += 1;
            continue;
        };
        let Some(rel_hyd) = rel_maps.get(&edge_ord) else {
            budget.missing += 1;
            continue;
        };
        if !props_match(start_hyd, &start_filters)
            || !props_match(end_hyd, &end_filters)
            || !rel_props_match(rel_hyd, rel, params, input)?
        {
            continue;
        }
        let mut row = input.clone();
        row.vars.insert(start_var.clone(), start_hyd.clone());
        row.vars.insert(end_var.clone(), end_hyd.clone());
        row.vars.insert(rel_var.clone(), rel_hyd.clone());
        rows.push(row);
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
