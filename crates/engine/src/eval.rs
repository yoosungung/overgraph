use std::cmp::Ordering;
use std::collections::HashMap;

use overgraph_target::TargetValue;

use crate::error::EngineError;
use crate::parser::{AggFunc, CmpOp, Expr, Lit, Query, ReturnItem};

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

impl From<TargetValue> for Cell {
    fn from(v: TargetValue) -> Self {
        match v {
            TargetValue::Null => Cell::Null,
            TargetValue::Bool(b) => Cell::Bool(b),
            TargetValue::Int(n) => Cell::Int(n),
            TargetValue::Float(n) => Cell::Float(n),
            TargetValue::Decimal(n) => Cell::String(n.to_string()),
            TargetValue::String(s) => Cell::String(s),
            TargetValue::List(_) | TargetValue::Map(_) => Cell::Null,
            other => Cell::String(other.as_key_string().unwrap_or_default()),
        }
    }
}

#[derive(Clone, Debug)]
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
        let mut seen = Vec::new();
        out_rows.retain(|r| {
            if seen.iter().any(|s| s == r) {
                false
            } else {
                seen.push(r.clone());
                true
            }
        });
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
    let mut keys: Vec<Vec<Cell>> = Vec::new();
    let mut groups: Vec<Vec<Row>> = Vec::new();
    for row in rows {
        let key = grouping_key(items, row);
        if let Some(idx) = keys.iter().position(|seen| seen == &key) {
            groups[idx].push(row.clone());
        } else {
            keys.push(key);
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
                    AggFunc::Sum => sum_cells(&vals),
                    AggFunc::Avg => avg_cells(&vals),
                    AggFunc::Collect => Cell::String(format!("{vals:?}")),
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
            let l = eval_cell(left, row, params)?;
            let r = eval_cell(right, row, params)?;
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
            match (
                eval_cell(left, row, params)?,
                eval_cell(right, row, params)?,
            ) {
                (Cell::String(a), Cell::String(b)) => {
                    if a.starts_with(&b) {
                        Tri::True
                    } else {
                        Tri::False
                    }
                }
                (Cell::Null, _) | (_, Cell::Null) => Tri::Unknown,
                _ => Tri::False,
            }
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

fn cmp_cell(a: &Cell, b: &Cell) -> Ordering {
    match (a, b) {
        (Cell::Int(x), Cell::Int(y)) => x.cmp(y),
        (Cell::Float(x), Cell::Float(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (Cell::Int(x), Cell::Float(y)) => (*x as f64).partial_cmp(y).unwrap_or(Ordering::Equal),
        (Cell::Float(x), Cell::Int(y)) => x.partial_cmp(&(*y as f64)).unwrap_or(Ordering::Equal),
        (Cell::String(x), Cell::String(y)) => x.cmp(y),
        (Cell::Null, Cell::Null) => Ordering::Equal,
        (Cell::Null, _) => Ordering::Less,
        (_, Cell::Null) => Ordering::Greater,
        _ => format!("{a:?}").cmp(&format!("{b:?}")),
    }
}
