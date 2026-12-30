use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use overgraph_target::TargetValue;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::error::EngineError;
use crate::parser::{AggFunc, CmpOp, Expr, Lit, Query, ReturnItem};

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Decimal(Decimal),
    String(String),
    Date(NaiveDate),
    Timestamp(NaiveDateTime),
    Timestamptz(DateTime<Utc>),
    Uuid(Uuid),
    List(Vec<Cell>),
}

impl From<TargetValue> for Cell {
    fn from(v: TargetValue) -> Self {
        match v {
            TargetValue::Null => Cell::Null,
            TargetValue::Bool(b) => Cell::Bool(b),
            TargetValue::Int(n) => Cell::Int(n),
            TargetValue::Float(n) => Cell::Float(n),
            TargetValue::Decimal(n) => Cell::Decimal(n),
            TargetValue::String(s) => Cell::String(s),
            TargetValue::Date(v) => Cell::Date(v),
            TargetValue::Timestamp(v) => Cell::Timestamp(v),
            TargetValue::Timestamptz(v) => Cell::Timestamptz(v),
            TargetValue::Uuid(v) => Cell::Uuid(v),
            TargetValue::List(items) => Cell::List(items.into_iter().map(Cell::from).collect()),
            TargetValue::Map(_) => Cell::Null,
        }
    }
}

pub fn cell_to_target(cell: Cell) -> TargetValue {
    match cell {
        Cell::Null => TargetValue::Null,
        Cell::Bool(v) => TargetValue::Bool(v),
        Cell::Int(v) => TargetValue::Int(v),
        Cell::Float(v) => TargetValue::Float(v),
        Cell::Decimal(v) => TargetValue::Decimal(v),
        Cell::String(v) => TargetValue::String(v),
        Cell::Date(v) => TargetValue::Date(v),
        Cell::Timestamp(v) => TargetValue::Timestamp(v),
        Cell::Timestamptz(v) => TargetValue::Timestamptz(v),
        Cell::Uuid(v) => TargetValue::Uuid(v),
        Cell::List(items) => TargetValue::List(items.into_iter().map(cell_to_target).collect()),
    }
}

pub fn coerce_target_value(value: TargetValue, ty: &str) -> TargetValue {
    let t = ty.to_ascii_lowercase();
    if t.contains("numeric") || t.contains("decimal") {
        return match value {
            TargetValue::Decimal(v) => TargetValue::Decimal(v),
            TargetValue::Int(n) => TargetValue::Decimal(Decimal::from(n)),
            TargetValue::Float(n) => Decimal::try_from(n)
                .map(TargetValue::Decimal)
                .unwrap_or(TargetValue::Float(n)),
            TargetValue::String(s) => s
                .parse::<Decimal>()
                .map(TargetValue::Decimal)
                .unwrap_or(TargetValue::String(s)),
            other => other,
        };
    }
    let TargetValue::String(s) = value else {
        return value;
    };
    if t.contains("uuid") {
        return Uuid::parse_str(&s)
            .map(TargetValue::Uuid)
            .unwrap_or(TargetValue::String(s));
    }
    if t == "date" {
        return NaiveDate::parse_from_str(&s, "%Y-%m-%d")
            .map(TargetValue::Date)
            .unwrap_or(TargetValue::String(s));
    }
    if t.contains("timestamptz") || t.contains("timestamp with time zone") {
        return DateTime::parse_from_rfc3339(&s)
            .map(|d| TargetValue::Timestamptz(d.with_timezone(&Utc)))
            .unwrap_or(TargetValue::String(s));
    }
    if t.contains("timestamp") {
        if let Ok(v) = NaiveDateTime::parse_from_str(&s, "%Y-%m-%d %H:%M:%S") {
            return TargetValue::Timestamp(v);
        }
        if let Ok(v) = NaiveDateTime::parse_from_str(&s, "%Y-%m-%dT%H:%M:%S") {
            return TargetValue::Timestamp(v);
        }
        return TargetValue::String(s);
    }
    TargetValue::String(s)
}

fn align_cell(cell: Cell, sample: &Cell) -> Cell {
    match (cell, sample) {
        (Cell::String(s), Cell::Uuid(_)) => {
            coerce_target_value(TargetValue::String(s), "uuid").into()
        }
        (Cell::String(s), Cell::Decimal(_)) => {
            coerce_target_value(TargetValue::String(s), "numeric").into()
        }
        (Cell::String(s), Cell::Date(_)) => {
            coerce_target_value(TargetValue::String(s), "date").into()
        }
        (Cell::String(s), Cell::Timestamp(_)) => {
            coerce_target_value(TargetValue::String(s), "timestamp").into()
        }
        (Cell::String(s), Cell::Timestamptz(_)) => {
            coerce_target_value(TargetValue::String(s), "timestamptz").into()
        }
        (other, _) => other,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub vars: HashMap<String, HashMap<String, Cell>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tri {
    True,
    False,
    Unknown,
}

pub fn filter_rows(
    rows: Vec<Row>,
    expr: &Expr,
    params: &HashMap<String, TargetValue>,
) -> Result<Vec<Row>, EngineError> {
    let mut out = Vec::new();
    for row in rows {
        if eval_tri(expr, &row, params)? == Tri::True {
            out.push(row);
        }
    }
    Ok(out)
}

pub fn project(
    query: &Query,
    rows: Vec<Row>,
) -> Result<(Vec<String>, Vec<Vec<Cell>>), EngineError> {
    let headers: Vec<String> = query
        .returns
        .iter()
        .map(|r| match r {
            ReturnItem::Prop { alias, .. }
            | ReturnItem::Agg { alias, .. }
            | ReturnItem::CountStar { alias }
            | ReturnItem::Name { alias, .. } => alias.clone(),
        })
        .collect();
    let has_agg = query
        .returns
        .iter()
        .any(|r| matches!(r, ReturnItem::Agg { .. } | ReturnItem::CountStar { .. }));
    let mut out_rows = if has_agg {
        aggregate_rows(&query.returns, &rows)?
    } else {
        rows.iter()
            .map(|row| {
                query
                    .returns
                    .iter()
                    .map(|item| match item {
                        ReturnItem::Prop { var, prop, .. } => row
                            .vars
                            .get(var)
                            .and_then(|m| m.get(prop))
                            .cloned()
                            .unwrap_or(Cell::Null),
                        ReturnItem::Name { name, .. } => row
                            .vars
                            .get(name)
                            .and_then(|m| m.get(""))
                            .cloned()
                            .or_else(|| row.vars.get(name).and_then(|m| m.values().next().cloned()))
                            .unwrap_or(Cell::Null),
                        _ => Cell::Null,
                    })
                    .collect()
            })
            .collect()
    };
    if query.distinct {
        out_rows = distinct_cell_rows(out_rows);
    }
    if !query.order_by.is_empty() {
        out_rows.sort_by(|a, b| {
            for (name, desc) in &query.order_by {
                let idx = headers.iter().position(|h| h == name).unwrap_or(0);
                let ord = cmp_cell(&a[idx], &b[idx]);
                if ord != Ordering::Equal {
                    return if *desc { ord.reverse() } else { ord };
                }
            }
            Ordering::Equal
        });
    }
    let skip = query.skip.unwrap_or(0) as usize;
    if skip > 0 {
        out_rows = out_rows.into_iter().skip(skip).collect();
    }
    if let Some(limit) = query.limit {
        out_rows.truncate(limit as usize);
    }
    Ok((headers, out_rows))
}

fn is_agg_item(item: &ReturnItem) -> bool {
    matches!(item, ReturnItem::Agg { .. } | ReturnItem::CountStar { .. })
}

fn item_cell(item: &ReturnItem, row: &Row) -> Cell {
    match item {
        ReturnItem::Prop { var, prop, .. } => row
            .vars
            .get(var)
            .and_then(|m| m.get(prop))
            .cloned()
            .unwrap_or(Cell::Null),
        ReturnItem::Name { name, .. } => row
            .vars
            .get(name)
            .and_then(|m| m.get("").cloned().or_else(|| m.values().next().cloned()))
            .unwrap_or(Cell::Null),
        _ => Cell::Null,
    }
}

fn grouping_key(items: &[ReturnItem], row: &Row) -> Vec<Cell> {
    items
        .iter()
        .filter(|item| !is_agg_item(item))
        .map(|item| item_cell(item, row))
        .collect()
}

fn aggregate_rows(items: &[ReturnItem], rows: &[Row]) -> Result<Vec<Vec<Cell>>, EngineError> {
    let grouped = items.iter().any(|item| !is_agg_item(item));
    if !grouped {
        return Ok(vec![aggregate(items, rows)?]);
    }
    let mut index: HashMap<Vec<HashKey>, usize> = HashMap::new();
    let mut groups: Vec<Vec<Row>> = Vec::new();
    for row in rows {
        let key = grouping_key(items, row)
            .iter()
            .map(cell_hash_key)
            .collect::<Vec<_>>();
        if let Some(idx) = index.get(&key) {
            groups[*idx].push(row.clone());
        } else {
            index.insert(key, groups.len());
            groups.push(vec![row.clone()]);
        }
    }
    let mut out = Vec::new();
    for group in groups {
        out.push(aggregate(items, &group)?);
    }
    Ok(out)
}

fn aggregate(items: &[ReturnItem], rows: &[Row]) -> Result<Vec<Cell>, EngineError> {
    let mut out = Vec::new();
    for item in items {
        match item {
            ReturnItem::CountStar { .. } => out.push(Cell::Int(rows.len() as i64)),
            ReturnItem::Agg { func, arg, .. } => {
                let (var, prop) = arg.clone().unwrap();
                let vals: Vec<Cell> = rows
                    .iter()
                    .map(|r| {
                        r.vars
                            .get(&var)
                            .and_then(|m| m.get(&prop))
                            .cloned()
                            .unwrap_or(Cell::Null)
                    })
                    .filter(|c| !matches!(c, Cell::Null))
                    .collect();
                out.push(match func {
                    AggFunc::Count => Cell::Int(vals.len() as i64),
                    AggFunc::CountDistinct => {
                        let mut uniq = HashSet::new();
                        for v in vals {
                            uniq.insert(cell_hash_key(&v));
                        }
                        Cell::Int(uniq.len() as i64)
                    }
                    AggFunc::Sum => sum_cells(&vals),
                    AggFunc::Avg => avg_cells(&vals),
                    AggFunc::Min => min_max_cells(&vals, true),
                    AggFunc::Max => min_max_cells(&vals, false),
                    AggFunc::Collect => Cell::List(vals),
                });
            }
            ReturnItem::Prop { .. } | ReturnItem::Name { .. } => {
                out.push(
                    rows.first()
                        .map(|row| item_cell(item, row))
                        .unwrap_or(Cell::Null),
                );
            }
        }
    }
    Ok(out)
}

fn sum_cells(vals: &[Cell]) -> Cell {
    let mut i = 0i64;
    let mut f = 0f64;
    let mut float = false;
    for v in vals {
        match v {
            Cell::Int(n) => {
                i += n;
                f += *n as f64;
            }
            Cell::Float(n) => {
                float = true;
                f += n;
            }
            Cell::Decimal(n) => {
                if let Ok(v) = n.to_string().parse::<f64>() {
                    float = true;
                    f += v;
                }
            }
            Cell::String(s) => {
                if let Ok(n) = s.parse::<f64>() {
                    float = true;
                    f += n;
                }
            }
            _ => {}
        }
    }
    if float {
        Cell::Float(f)
    } else {
        Cell::Int(i)
    }
}

fn min_max_cells(vals: &[Cell], min: bool) -> Cell {
    let mut best: Option<Cell> = None;
    for v in vals {
        best = Some(match best {
            None => v.clone(),
            Some(cur) => {
                let ord = cmp_cell(v, &cur);
                if min {
                    if ord == Ordering::Less {
                        v.clone()
                    } else {
                        cur
                    }
                } else if ord == Ordering::Greater {
                    v.clone()
                } else {
                    cur
                }
            }
        });
    }
    best.unwrap_or(Cell::Null)
}

fn avg_cells(vals: &[Cell]) -> Cell {
    if vals.is_empty() {
        return Cell::Null;
    }
    match sum_cells(vals) {
        Cell::Int(n) => Cell::Float(n as f64 / vals.len() as f64),
        Cell::Float(n) => Cell::Float(n / vals.len() as f64),
        other => other,
    }
}

fn eval_tri(
    expr: &Expr,
    row: &Row,
    params: &HashMap<String, TargetValue>,
) -> Result<Tri, EngineError> {
    Ok(match expr {
        Expr::And(a, b) => match (eval_tri(a, row, params)?, eval_tri(b, row, params)?) {
            (Tri::False, _) | (_, Tri::False) => Tri::False,
            (Tri::True, Tri::True) => Tri::True,
            _ => Tri::Unknown,
        },
        Expr::Or(a, b) => match (eval_tri(a, row, params)?, eval_tri(b, row, params)?) {
            (Tri::True, _) | (_, Tri::True) => Tri::True,
            (Tri::False, Tri::False) => Tri::False,
            _ => Tri::Unknown,
        },
        Expr::Not(e) => match eval_tri(e, row, params)? {
            Tri::True => Tri::False,
            Tri::False => Tri::True,
            Tri::Unknown => Tri::Unknown,
        },
        Expr::IsNull { expr, negated } => {
            let v = eval_cell(expr, row, params)?;
            let is_null = matches!(v, Cell::Null);
            if *negated {
                if is_null {
                    Tri::False
                } else {
                    Tri::True
                }
            } else if is_null {
                Tri::True
            } else {
                Tri::False
            }
        }
        Expr::Cmp { op, left, right } => {
            let mut l = eval_cell(left, row, params)?;
            let mut r = eval_cell(right, row, params)?;
            l = align_cell(l, &r);
            r = align_cell(r, &l);
            if matches!(l, Cell::Null) || matches!(r, Cell::Null) {
                Tri::Unknown
            } else {
                let ord = cmp_cell(&l, &r);
                let ok = match op {
                    CmpOp::Eq => l == r || ord == Ordering::Equal,
                    CmpOp::Ne => l != r && ord != Ordering::Equal,
                    CmpOp::Lt => ord == Ordering::Less,
                    CmpOp::Gt => ord == Ordering::Greater,
                    CmpOp::Le => ord != Ordering::Greater,
                    CmpOp::Ge => ord != Ordering::Less,
                };
                if ok {
                    Tri::True
                } else {
                    Tri::False
                }
            }
        }
        Expr::StartsWith { left, right } => {
            string_pred(left, right, row, params, |a, b| a.starts_with(b))?
        }
        Expr::EndsWith { left, right } => {
            string_pred(left, right, row, params, |a, b| a.ends_with(b))?
        }
        Expr::Contains { left, right } => {
            string_pred(left, right, row, params, |a, b| a.contains(b))?
        }
        Expr::In { left, list } => {
            let l = eval_cell(left, row, params)?;
            if matches!(l, Cell::Null) {
                return Ok(Tri::Unknown);
            }
            let mut unknown = false;
            for item in list {
                let r = eval_cell(item, row, params)?;
                if matches!(r, Cell::Null) {
                    unknown = true;
                } else if l == r {
                    return Ok(Tri::True);
                }
            }
            if unknown {
                Tri::Unknown
            } else {
                Tri::False
            }
        }
        other => {
            let v = eval_cell(other, row, params)?;
            match v {
                Cell::Bool(true) => Tri::True,
                Cell::Bool(false) => Tri::False,
                Cell::Null => Tri::Unknown,
                _ => Tri::True,
            }
        }
    })
}

fn eval_cell(
    expr: &Expr,
    row: &Row,
    params: &HashMap<String, TargetValue>,
) -> Result<Cell, EngineError> {
    Ok(match expr {
        Expr::Prop { var, prop } => row
            .vars
            .get(var)
            .and_then(|m| m.get(prop))
            .cloned()
            .unwrap_or(Cell::Null),
        Expr::Name { name } => row
            .vars
            .get(name)
            .and_then(|m| m.get("").cloned())
            .unwrap_or(Cell::Null),
        Expr::Lit(lit) => lit_cell(lit, params)?,
        _ => match eval_tri(expr, row, params)? {
            Tri::True => Cell::Bool(true),
            Tri::False => Cell::Bool(false),
            Tri::Unknown => Cell::Null,
        },
    })
}

fn lit_cell(lit: &Lit, params: &HashMap<String, TargetValue>) -> Result<Cell, EngineError> {
    Ok(match lit {
        Lit::Null => Cell::Null,
        Lit::Bool(b) => Cell::Bool(*b),
        Lit::Int(n) => Cell::Int(*n),
        Lit::Float(n) => Cell::Float(*n),
        Lit::String(s) => Cell::String(s.clone()),
        Lit::Param(name) => params
            .get(name)
            .cloned()
            .map(Cell::from)
            .ok_or_else(|| EngineError::Execute(format!("missing parameter ${name}")))?,
    })
}

fn string_pred(
    left: &Expr,
    right: &Expr,
    row: &Row,
    params: &HashMap<String, TargetValue>,
    pred: impl Fn(&str, &str) -> bool,
) -> Result<Tri, EngineError> {
    Ok(
        match (
            eval_cell(left, row, params)?,
            eval_cell(right, row, params)?,
        ) {
            (Cell::String(a), Cell::String(b)) => {
                if pred(&a, &b) {
                    Tri::True
                } else {
                    Tri::False
                }
            }
            (Cell::Null, _) | (_, Cell::Null) => Tri::Unknown,
            _ => Tri::False,
        },
    )
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum HashKey {
    Null,
    Bool(bool),
    Int(i64),
    Float(u64),
    Decimal(String),
    String(String),
    Date(String),
    Timestamp(String),
    Timestamptz(String),
    Uuid(String),
    List(Vec<HashKey>),
}

fn cell_hash_key(cell: &Cell) -> HashKey {
    match cell {
        Cell::Null => HashKey::Null,
        Cell::Bool(v) => HashKey::Bool(*v),
        Cell::Int(v) => HashKey::Int(*v),
        Cell::Float(v) => HashKey::Float(v.to_bits()),
        Cell::Decimal(v) => HashKey::Decimal(v.normalize().to_string()),
        Cell::String(v) => HashKey::String(v.clone()),
        Cell::Date(v) => HashKey::Date(v.to_string()),
        Cell::Timestamp(v) => HashKey::Timestamp(v.to_string()),
        Cell::Timestamptz(v) => HashKey::Timestamptz(v.to_rfc3339()),
        Cell::Uuid(v) => HashKey::Uuid(v.to_string()),
        Cell::List(items) => HashKey::List(items.iter().map(cell_hash_key).collect()),
    }
}

pub fn distinct_cell_rows(rows: Vec<Vec<Cell>>) -> Vec<Vec<Cell>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        let key: Vec<HashKey> = row.iter().map(cell_hash_key).collect();
        if seen.insert(key) {
            out.push(row);
        }
    }
    out
}

pub fn distinct_mapped_rows(rows: Vec<Row>) -> Vec<Row> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        let mut parts: Vec<(String, Vec<(String, HashKey)>)> = row
            .vars
            .iter()
            .map(|(var, props)| {
                let mut cols: Vec<(String, HashKey)> = props
                    .iter()
                    .map(|(k, v)| (k.clone(), cell_hash_key(v)))
                    .collect();
                cols.sort_by(|a, b| a.0.cmp(&b.0));
                (var.clone(), cols)
            })
            .collect();
        parts.sort_by(|a, b| a.0.cmp(&b.0));
        if seen.insert(parts) {
            out.push(row);
        }
    }
    out
}

fn cmp_cell(a: &Cell, b: &Cell) -> Ordering {
    match (a, b) {
        (Cell::Int(x), Cell::Int(y)) => x.cmp(y),
        (Cell::Float(x), Cell::Float(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (Cell::Int(x), Cell::Float(y)) => (*x as f64).partial_cmp(y).unwrap_or(Ordering::Equal),
        (Cell::Float(x), Cell::Int(y)) => x.partial_cmp(&(*y as f64)).unwrap_or(Ordering::Equal),
        (Cell::Decimal(x), Cell::Decimal(y)) => x.cmp(y),
        (Cell::String(x), Cell::String(y)) => x.cmp(y),
        (Cell::Date(x), Cell::Date(y)) => x.cmp(y),
        (Cell::Timestamp(x), Cell::Timestamp(y)) => x.cmp(y),
        (Cell::Timestamptz(x), Cell::Timestamptz(y)) => x.cmp(y),
        (Cell::Uuid(x), Cell::Uuid(y)) => x.cmp(y),
        (Cell::Bool(x), Cell::Bool(y)) => x.cmp(y),
        (Cell::List(x), Cell::List(y)) => x
            .iter()
            .zip(y.iter())
            .map(|(l, r)| cmp_cell(l, r))
            .find(|o| *o != Ordering::Equal)
            .unwrap_or_else(|| x.len().cmp(&y.len())),
        (Cell::Null, Cell::Null) => Ordering::Equal,
        (Cell::Null, _) => Ordering::Less,
        (_, Cell::Null) => Ordering::Greater,
        _ => format!("{a:?}").cmp(&format!("{b:?}")),
    }
}
