use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::Value;

use crate::dialect::Dialect;
use crate::error::TargetError;
use crate::guard::assert_read_select;

#[derive(Debug, Clone)]
pub struct CompiledSelect {
    pub sql: String,
    pub columns: Vec<String>,
}

pub fn compile_view_select(
    dialect: Dialect,
    docs: &[Value],
    view_name: &str,
    columns: Option<&[String]>,
) -> Result<CompiledSelect, TargetError> {
    let tables = docs_by_kind(docs, "table");
    let views = docs_by_kind(docs, "view");
    let view = views
        .get(view_name)
        .ok_or_else(|| TargetError::validation(format!("unknown view {view_name}")))?;
    let requested = requested_columns(view, columns)?;
    let combine = view
        .get("combine")
        .and_then(|v| v.as_str())
        .ok_or_else(|| TargetError::validation("view.combine missing"))?;
    let sql = match combine {
        "join" => compile_join(dialect, view, &tables, &requested)?,
        "union" => compile_union(dialect, view, &tables, &requested)?,
        other => {
            return Err(TargetError::validation(format!(
                "unsupported combine {other}"
            )))
        }
    };
    assert_read_select(&sql)?;
    Ok(CompiledSelect {
        sql,
        columns: requested,
    })
}

fn requested_columns(view: &Value, columns: Option<&[String]>) -> Result<Vec<String>, TargetError> {
    let available: Vec<String> = view
        .get("columns")
        .and_then(|v| v.as_array())
        .map(|cols| {
            cols.iter()
                .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    match columns {
        None => Ok(available),
        Some(req) => {
            for c in req {
                if !available.iter().any(|a| a == c) {
                    return Err(TargetError::validation(format!(
                        "view column {c} not found"
                    )));
                }
            }
            Ok(req.to_vec())
        }
    }
}

fn compile_join(
    dialect: Dialect,
    view: &Value,
    tables: &HashMap<String, Value>,
    requested: &[String],
) -> Result<String, TargetError> {
    let sources = view
        .get("sources")
        .and_then(|v| v.as_array())
        .ok_or_else(|| TargetError::validation("view.sources missing"))?;
    let joins = view
        .get("joins")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let needed = prune_aliases(view, sources, &joins, requested)?;
    let alias_sql = source_subqueries(dialect, sources, tables, &needed)?;

    let root = source_alias(&sources[0])?;
    if !needed.contains(root) {
        return Err(TargetError::validation("pruned join lost sources[0] root"));
    }
    let mut from = format!("{} AS {}", alias_sql[root], dialect.quote_ident(root)?);
    let mut joined = HashSet::from([root.to_string()]);
    let mut pending: Vec<&Value> = joins.iter().collect();
    while !pending.is_empty() {
        let before = pending.len();
        pending.retain(|join| {
            let left = join.get("left").and_then(|v| v.as_str()).unwrap_or("");
            let right = join.get("right").and_then(|v| v.as_str()).unwrap_or("");
            if !needed.contains(left) || !needed.contains(right) {
                return false;
            }
            let left_in = joined.contains(left);
            let right_in = joined.contains(right);
            if left_in == right_in {
                return !(left_in && right_in);
            }
            let (keep, add) = if left_in {
                (left, right)
            } else {
                (right, left)
            };
            let jtype = join.get("type").and_then(|v| v.as_str()).unwrap_or("inner");
            let kw = match jtype {
                "left" => "LEFT JOIN",
                "right" => "RIGHT JOIN",
                "full" => "FULL JOIN",
                _ => "INNER JOIN",
            };
            let on = join_on(dialect, join, keep, add).unwrap_or_else(|_| "TRUE".into());
            from.push_str(&format!(
                " {kw} {} AS {} ON {on}",
                alias_sql[add],
                dialect.quote_ident(add).unwrap()
            ));
            joined.insert(add.to_string());
            false
        });
        if pending.len() == before {
            break;
        }
    }

    let proj = project_join(dialect, view, requested)?;
    Ok(format!("SELECT {proj} FROM {from}"))
}

fn prune_aliases(
    view: &Value,
    sources: &[Value],
    joins: &[Value],
    requested: &[String],
) -> Result<HashSet<String>, TargetError> {
    let mut needed = HashSet::new();
    let colmap = view_col_map(view);
    for col in requested {
        if let Some(maps) = colmap.get(col) {
            for (src, _) in maps {
                needed.insert(src.clone());
            }
        }
    }
    let has_outer = joins.iter().any(|j| {
        matches!(
            j.get("type").and_then(|v| v.as_str()),
            Some("left" | "right" | "full")
        )
    });
    if has_outer {
        needed.insert(source_alias(&sources[0])?.to_string());
    }
    if needed.is_empty() {
        needed.insert(source_alias(&sources[0])?.to_string());
    }
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for join in joins {
        let l = join
            .get("left")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let r = join
            .get("right")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        adj.entry(l.clone()).or_default().push(r.clone());
        adj.entry(r).or_default().push(l);
    }
    let seeds: Vec<String> = needed.iter().cloned().collect();
    for i in 0..seeds.len() {
        for j in (i + 1)..seeds.len() {
            if let Some(path) = bfs_path(&adj, &seeds[i], &seeds[j]) {
                needed.extend(path);
            }
        }
    }
    Ok(needed)
}

fn bfs_path(adj: &HashMap<String, Vec<String>>, start: &str, goal: &str) -> Option<Vec<String>> {
    let mut prev: HashMap<String, String> = HashMap::new();
    let mut q = VecDeque::from([start.to_string()]);
    let mut seen = HashSet::from([start.to_string()]);
    while let Some(cur) = q.pop_front() {
        if cur == goal {
            let mut path = vec![goal.to_string()];
            let mut c = goal.to_string();
            while c != start {
                c = prev.get(&c)?.clone();
                path.push(c.clone());
            }
            return Some(path);
        }
        if let Some(nbs) = adj.get(&cur) {
            for n in nbs {
                if seen.insert(n.clone()) {
                    prev.insert(n.clone(), cur.clone());
                    q.push_back(n.clone());
                }
            }
        }
    }
    None
}

fn compile_union(
    dialect: Dialect,
    view: &Value,
    tables: &HashMap<String, Value>,
    requested: &[String],
) -> Result<String, TargetError> {
    let sources = view
        .get("sources")
        .and_then(|v| v.as_array())
        .ok_or_else(|| TargetError::validation("view.sources missing"))?;
    let colmap = view_col_map(view);
    let mut branches = Vec::new();
    for src in sources {
        let alias = source_alias(src)?;
        let sub = table_subquery(dialect, src, tables)?;
        let mut proj = Vec::new();
        for col in requested {
            let maps = colmap
                .get(col)
                .ok_or_else(|| TargetError::validation(format!("missing column {col}")))?;
            let phys = maps
                .iter()
                .find(|(s, _)| s == alias)
                .map(|(_, c)| c.as_str())
                .ok_or_else(|| {
                    TargetError::validation(format!("union column {col} missing source {alias}"))
                })?;
            proj.push(format!(
                "{}.{} AS {}",
                dialect.quote_ident(alias)?,
                dialect.quote_ident(phys)?,
                dialect.quote_ident(col)?
            ));
        }
        branches.push(format!(
            "SELECT {} FROM {} AS {}",
            proj.join(", "),
            sub,
            dialect.quote_ident(alias)?
        ));
    }
    Ok(branches.join(" UNION ALL "))
}

fn project_join(
    dialect: Dialect,
    view: &Value,
    requested: &[String],
) -> Result<String, TargetError> {
    let colmap = view_col_map(view);
    let mut parts = Vec::new();
    for col in requested {
        let maps = colmap
            .get(col)
            .ok_or_else(|| TargetError::validation(format!("missing column {col}")))?;
        let (src, phys) = maps
            .first()
            .ok_or_else(|| TargetError::validation(format!("column {col} has no mapping")))?;
        parts.push(format!(
            "{}.{} AS {}",
            dialect.quote_ident(src)?,
            dialect.quote_ident(phys)?,
            dialect.quote_ident(col)?
        ));
    }
    Ok(parts.join(", "))
}

fn join_on(dialect: Dialect, join: &Value, left: &str, right: &str) -> Result<String, TargetError> {
    let orig_left = join.get("left").and_then(|v| v.as_str()).unwrap_or("");
    let conds = join
        .get("on")
        .and_then(|v| v.as_array())
        .ok_or_else(|| TargetError::validation("join.on missing"))?;
    let mut parts = Vec::new();
    for c in conds {
        let lc = c.get("left_column").and_then(|v| v.as_str()).unwrap_or("");
        let rc = c.get("right_column").and_then(|v| v.as_str()).unwrap_or("");
        let op = c.get("op").and_then(|v| v.as_str()).unwrap_or("=");
        let (lcol, rcol) = if orig_left == left {
            (lc, rc)
        } else {
            (rc, lc)
        };
        parts.push(format!(
            "{}.{} {op} {}.{}",
            dialect.quote_ident(left)?,
            dialect.quote_ident(lcol)?,
            dialect.quote_ident(right)?,
            dialect.quote_ident(rcol)?
        ));
    }
    Ok(parts.join(" AND "))
}

fn source_subqueries(
    dialect: Dialect,
    sources: &[Value],
    tables: &HashMap<String, Value>,
    needed: &HashSet<String>,
) -> Result<HashMap<String, String>, TargetError> {
    let mut out = HashMap::new();
    for src in sources {
        let alias = source_alias(src)?.to_string();
        if needed.contains(&alias) {
            out.insert(alias, table_subquery(dialect, src, tables)?);
        }
    }
    Ok(out)
}

fn table_subquery(
    dialect: Dialect,
    src: &Value,
    tables: &HashMap<String, Value>,
) -> Result<String, TargetError> {
    let catalog = src
        .get("table")
        .and_then(|v| v.as_str())
        .ok_or_else(|| TargetError::validation("source.table missing"))?;
    let table = tables
        .get(catalog)
        .ok_or_else(|| TargetError::validation(format!("unknown table {catalog}")))?;
    let schema = table.get("schema").and_then(|v| v.as_str()).unwrap_or("");
    let physical = table.get("table").and_then(|v| v.as_str()).unwrap_or("");
    let from = dialect.qualify_table(schema, physical)?;
    let mut filters = Vec::new();
    for field in ["scope_filter", "default_filter"] {
        if let Some(expr) = table
            .get(field)
            .and_then(|v| v.get("expression"))
            .and_then(|v| v.as_str())
        {
            filters.push(format!("({expr})"));
        }
    }
    if filters.is_empty() {
        Ok(format!("(SELECT * FROM {from})"))
    } else {
        Ok(format!(
            "(SELECT * FROM {from} WHERE {})",
            filters.join(" AND ")
        ))
    }
}

fn view_col_map(view: &Value) -> HashMap<String, Vec<(String, String)>> {
    let mut map = HashMap::new();
    if let Some(cols) = view.get("columns").and_then(|v| v.as_array()) {
        for col in cols {
            let name = col
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut maps = Vec::new();
            if let Some(arr) = col.get("mappings").and_then(|v| v.as_array()) {
                for m in arr {
                    maps.push((
                        m.get("source")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        m.get("column")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    ));
                }
            }
            map.insert(name, maps);
        }
    }
    map
}

fn source_alias(src: &Value) -> Result<&str, TargetError> {
    src.get("alias")
        .and_then(|v| v.as_str())
        .or_else(|| src.get("table").and_then(|v| v.as_str()))
        .ok_or_else(|| TargetError::validation("source alias missing"))
}

fn docs_by_kind(docs: &[Value], kind: &str) -> HashMap<String, Value> {
    docs.iter()
        .filter(|d| d.get("kind").and_then(|v| v.as_str()) == Some(kind))
        .filter_map(|d| {
            d.get("name")
                .and_then(|v| v.as_str())
                .map(|n| (n.to_string(), d.clone()))
        })
        .collect()
}
