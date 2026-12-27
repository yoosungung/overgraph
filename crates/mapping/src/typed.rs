use serde_json::{json, Value};
use sqlx::{Row, Sqlite, Transaction};

use crate::error::MappingError;

pub fn kind_of(doc: &Value) -> Result<&str, MappingError> {
    doc.get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| MappingError::validation("document missing kind"))
}

pub fn name_of(doc: &Value) -> Result<&str, MappingError> {
    doc.get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| MappingError::validation("document missing name"))
}

fn filter_expr(doc: &Value, field: &str) -> Option<String> {
    doc.get(field)
        .and_then(|v| v.get("expression"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn json_text(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

pub async fn insert_document(
    tx: &mut Transaction<'_, Sqlite>,
    body: &Value,
) -> Result<(), MappingError> {
    match kind_of(body)? {
        "table" => insert_table(tx, body).await,
        "view" => insert_view(tx, body).await,
        "node" => insert_node(tx, body).await,
        "edge" => insert_edge(tx, body).await,
        other => Err(MappingError::validation(format!("unknown kind {other}"))),
    }
}

pub async fn replace_document(
    tx: &mut Transaction<'_, Sqlite>,
    kind: &str,
    name: &str,
    body: &Value,
) -> Result<(), MappingError> {
    match kind {
        "table" => {
            delete_kind(tx, kind, name).await?;
            insert_table(tx, body).await
        }
        "view" => replace_view(tx, name, body).await,
        "node" => replace_node(tx, name, body).await,
        "edge" => replace_edge(tx, name, body).await,
        other => Err(MappingError::validation(format!("unknown kind {other}"))),
    }
}

pub async fn delete_kind(
    tx: &mut Transaction<'_, Sqlite>,
    kind: &str,
    name: &str,
) -> Result<u64, MappingError> {
    let sql = match kind {
        "table" => "DELETE FROM meta_tables WHERE name = ?",
        "view" => "DELETE FROM meta_views WHERE name = ?",
        "node" => "DELETE FROM meta_nodes WHERE name = ?",
        "edge" => "DELETE FROM meta_edges WHERE name = ?",
        other => return Err(MappingError::validation(format!("unknown kind {other}"))),
    };
    let res = sqlx::query(sql)
        .bind(name)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    Ok(res.rows_affected())
}

async fn insert_table(tx: &mut Transaction<'_, Sqlite>, body: &Value) -> Result<(), MappingError> {
    let name = name_of(body)?;
    sqlx::query(
        "INSERT INTO meta_tables (name, description, target, db, schema, table_name, pk_json, fk_json, scope_filter, default_filter)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(name)
    .bind(body.get("description").and_then(|v| v.as_str()))
    .bind(body["target"].as_str())
    .bind(body["db"].as_str())
    .bind(body["schema"].as_str())
    .bind(body["table"].as_str())
    .bind(json_text(&body["pk"]))
    .bind(json_text(&body["fk"]))
    .bind(filter_expr(body, "scope_filter"))
    .bind(filter_expr(body, "default_filter"))
    .execute(&mut **tx)
    .await
    .map_err(internal)?;

    for col in body["columns"].as_array().cloned().unwrap_or_default() {
        sqlx::query(
            "INSERT INTO meta_table_columns (table_name, name, type, nullable) VALUES (?, ?, ?, ?)",
        )
        .bind(name)
        .bind(col["name"].as_str())
        .bind(col["type"].as_str())
        .bind(if col["nullable"].as_bool().unwrap_or(false) {
            1
        } else {
            0
        })
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    }
    Ok(())
}

async fn insert_view(tx: &mut Transaction<'_, Sqlite>, body: &Value) -> Result<(), MappingError> {
    sqlx::query("INSERT INTO meta_views (name, description, target, combine) VALUES (?, ?, ?, ?)")
        .bind(name_of(body)?)
        .bind(body.get("description").and_then(|v| v.as_str()))
        .bind(body["target"].as_str())
        .bind(body["combine"].as_str())
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    let id: i64 = sqlx::query_scalar("SELECT last_insert_rowid()")
        .fetch_one(&mut **tx)
        .await
        .map_err(internal)?;
    insert_view_children(tx, id, body).await
}

async fn replace_view(
    tx: &mut Transaction<'_, Sqlite>,
    name: &str,
    body: &Value,
) -> Result<(), MappingError> {
    let id: Option<i64> = sqlx::query_scalar("SELECT id FROM meta_views WHERE name = ?")
        .bind(name)
        .fetch_optional(&mut **tx)
        .await
        .map_err(internal)?;
    let id = id.ok_or_else(|| MappingError::NotFound(format!("view/{name}")))?;
    sqlx::query(
        "UPDATE meta_views SET name = ?, description = ?, target = ?, combine = ? WHERE id = ?",
    )
    .bind(name_of(body)?)
    .bind(body.get("description").and_then(|v| v.as_str()))
    .bind(body["target"].as_str())
    .bind(body["combine"].as_str())
    .bind(id)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    sqlx::query("DELETE FROM meta_view_sources WHERE view_id = ?")
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    sqlx::query("DELETE FROM meta_view_joins WHERE view_id = ?")
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    sqlx::query("DELETE FROM meta_view_columns WHERE view_id = ?")
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    insert_view_children(tx, id, body).await
}

async fn insert_view_children(
    tx: &mut Transaction<'_, Sqlite>,
    id: i64,
    body: &Value,
) -> Result<(), MappingError> {
    for (pos, src) in body["sources"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
    {
        sqlx::query(
            "INSERT INTO meta_view_sources (view_id, pos, kind, table_name, alias) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(pos as i64)
        .bind(src["kind"].as_str().unwrap_or("table"))
        .bind(src["table"].as_str())
        .bind(src.get("alias").and_then(|v| v.as_str()))
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    }
    for (pos, join) in body
        .get("joins")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
    {
        sqlx::query(
            "INSERT INTO meta_view_joins (view_id, pos, left_source, right_source, join_type, relationship, on_conditions_json)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(pos as i64)
        .bind(join["left"].as_str())
        .bind(join["right"].as_str())
        .bind(join["type"].as_str())
        .bind(join["relationship"].as_str())
        .bind(json_text(&join["on"]))
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    }
    for col in body["columns"].as_array().cloned().unwrap_or_default() {
        sqlx::query(
            "INSERT INTO meta_view_columns (view_id, name, mappings_json) VALUES (?, ?, ?)",
        )
        .bind(id)
        .bind(col["name"].as_str())
        .bind(json_text(&col["mappings"]))
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    }
    Ok(())
}

async fn view_id(tx: &mut Transaction<'_, Sqlite>, name: &str) -> Result<i64, MappingError> {
    sqlx::query_scalar("SELECT id FROM meta_views WHERE name = ?")
        .bind(name)
        .fetch_optional(&mut **tx)
        .await
        .map_err(internal)?
        .ok_or_else(|| MappingError::validation(format!("unknown view {name}")))
}

async fn node_id(tx: &mut Transaction<'_, Sqlite>, name: &str) -> Result<i64, MappingError> {
    sqlx::query_scalar("SELECT id FROM meta_nodes WHERE name = ?")
        .bind(name)
        .fetch_optional(&mut **tx)
        .await
        .map_err(internal)?
        .ok_or_else(|| MappingError::validation(format!("unknown node {name}")))
}

async fn insert_node(tx: &mut Transaction<'_, Sqlite>, body: &Value) -> Result<(), MappingError> {
    let vid = view_id(tx, body["view"].as_str().unwrap_or("")).await?;
    sqlx::query(
        "INSERT INTO meta_nodes (name, target, view_id, description, key_json, properties_json)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(name_of(body)?)
    .bind(body["target"].as_str())
    .bind(vid)
    .bind(body.get("description").and_then(|v| v.as_str()))
    .bind(json_text(&body["key"]))
    .bind(json_text(&body["properties"]))
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(())
}

async fn replace_node(
    tx: &mut Transaction<'_, Sqlite>,
    name: &str,
    body: &Value,
) -> Result<(), MappingError> {
    let vid = view_id(tx, body["view"].as_str().unwrap_or("")).await?;
    let res = sqlx::query(
        "UPDATE meta_nodes SET name = ?, target = ?, view_id = ?, description = ?, key_json = ?, properties_json = ? WHERE name = ?",
    )
    .bind(name_of(body)?)
    .bind(body["target"].as_str())
    .bind(vid)
    .bind(body.get("description").and_then(|v| v.as_str()))
    .bind(json_text(&body["key"]))
    .bind(json_text(&body["properties"]))
    .bind(name)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    if res.rows_affected() == 0 {
        return Err(MappingError::NotFound(format!("node/{name}")));
    }
    Ok(())
}

async fn insert_edge(tx: &mut Transaction<'_, Sqlite>, body: &Value) -> Result<(), MappingError> {
    let vid = view_id(tx, body["view"].as_str().unwrap_or("")).await?;
    let from_id = node_id(tx, body["from"].as_str().unwrap_or("")).await?;
    let to_id = node_id(tx, body["to"].as_str().unwrap_or("")).await?;
    sqlx::query(
        "INSERT INTO meta_edges (name, target, view_id, from_node_id, to_node_id, description, from_key_json, to_key_json, key_json, properties_json)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(name_of(body)?)
    .bind(body["target"].as_str())
    .bind(vid)
    .bind(from_id)
    .bind(to_id)
    .bind(body.get("description").and_then(|v| v.as_str()))
    .bind(json_text(&body["from_key"]))
    .bind(json_text(&body["to_key"]))
    .bind(body.get("key").map(json_text))
    .bind(json_text(body.get("properties").unwrap_or(&json!([]))))
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(())
}

async fn replace_edge(
    tx: &mut Transaction<'_, Sqlite>,
    name: &str,
    body: &Value,
) -> Result<(), MappingError> {
    let vid = view_id(tx, body["view"].as_str().unwrap_or("")).await?;
    let from_id = node_id(tx, body["from"].as_str().unwrap_or("")).await?;
    let to_id = node_id(tx, body["to"].as_str().unwrap_or("")).await?;
    let res = sqlx::query(
        "UPDATE meta_edges SET name = ?, target = ?, view_id = ?, from_node_id = ?, to_node_id = ?, description = ?, from_key_json = ?, to_key_json = ?, key_json = ?, properties_json = ? WHERE name = ?",
    )
    .bind(name_of(body)?)
    .bind(body["target"].as_str())
    .bind(vid)
    .bind(from_id)
    .bind(to_id)
    .bind(body.get("description").and_then(|v| v.as_str()))
    .bind(json_text(&body["from_key"]))
    .bind(json_text(&body["to_key"]))
    .bind(body.get("key").map(json_text))
    .bind(json_text(body.get("properties").unwrap_or(&json!([]))))
    .bind(name)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    if res.rows_affected() == 0 {
        return Err(MappingError::NotFound(format!("edge/{name}")));
    }
    Ok(())
}

pub async fn list_all_tx(tx: &mut Transaction<'_, Sqlite>) -> Result<Vec<Value>, MappingError> {
    let mut docs = Vec::new();
    docs.extend(load_tables(tx).await?);
    docs.extend(load_views(tx).await?);
    docs.extend(load_nodes(tx).await?);
    docs.extend(load_edges(tx).await?);
    Ok(docs)
}

async fn load_tables(tx: &mut Transaction<'_, Sqlite>) -> Result<Vec<Value>, MappingError> {
    let rows = sqlx::query(
        "SELECT name, description, target, db, schema, table_name, pk_json, fk_json, scope_filter, default_filter FROM meta_tables ORDER BY name",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(internal)?;
    let mut out = Vec::new();
    for row in rows {
        let name: String = row.get("name");
        let cols = sqlx::query(
            "SELECT name, type, nullable FROM meta_table_columns WHERE table_name = ? ORDER BY name",
        )
        .bind(&name)
        .fetch_all(&mut **tx)
        .await
        .map_err(internal)?;
        let columns: Vec<Value> = cols
            .into_iter()
            .map(|c| {
                json!({
                    "name": c.get::<String, _>("name"),
                    "type": c.get::<String, _>("type"),
                    "nullable": c.get::<i64, _>("nullable") != 0
                })
            })
            .collect();
        let mut doc = json!({
            "kind": "table",
            "name": name,
            "target": row.get::<String, _>("target"),
            "db": row.get::<String, _>("db"),
            "schema": row.get::<String, _>("schema"),
            "table": row.get::<String, _>("table_name"),
            "columns": columns,
            "pk": serde_json::from_str::<Value>(&row.get::<String, _>("pk_json")).unwrap_or(json!([])),
            "fk": serde_json::from_str::<Value>(&row.get::<String, _>("fk_json")).unwrap_or(json!([])),
            "scope_filter": filter_json(row.get::<Option<String>, _>("scope_filter")),
            "default_filter": filter_json(row.get::<Option<String>, _>("default_filter")),
        });
        if let Some(desc) = row.get::<Option<String>, _>("description") {
            doc["description"] = json!(desc);
        }
        out.push(doc);
    }
    Ok(out)
}

fn filter_json(expr: Option<String>) -> Value {
    match expr {
        Some(e) => json!({ "expression": e }),
        None => Value::Null,
    }
}

async fn load_views(tx: &mut Transaction<'_, Sqlite>) -> Result<Vec<Value>, MappingError> {
    let rows =
        sqlx::query("SELECT id, name, description, target, combine FROM meta_views ORDER BY name")
            .fetch_all(&mut **tx)
            .await
            .map_err(internal)?;
    let mut out = Vec::new();
    for row in rows {
        let id: i64 = row.get("id");
        let sources = sqlx::query(
            "SELECT kind, table_name, alias FROM meta_view_sources WHERE view_id = ? ORDER BY pos",
        )
        .bind(id)
        .fetch_all(&mut **tx)
        .await
        .map_err(internal)?;
        let source_json: Vec<Value> = sources
            .into_iter()
            .map(|s| {
                let mut v = json!({
                    "kind": s.get::<String, _>("kind"),
                    "table": s.get::<String, _>("table_name"),
                });
                if let Some(alias) = s.get::<Option<String>, _>("alias") {
                    v["alias"] = json!(alias);
                }
                v
            })
            .collect();
        let joins = sqlx::query(
            "SELECT left_source, right_source, join_type, relationship, on_conditions_json FROM meta_view_joins WHERE view_id = ? ORDER BY pos",
        )
        .bind(id)
        .fetch_all(&mut **tx)
        .await
        .map_err(internal)?;
        let join_json: Vec<Value> = joins
            .into_iter()
            .map(|j| {
                json!({
                    "left": j.get::<String, _>("left_source"),
                    "right": j.get::<String, _>("right_source"),
                    "type": j.get::<String, _>("join_type"),
                    "relationship": j.get::<String, _>("relationship"),
                    "on": serde_json::from_str::<Value>(&j.get::<String, _>("on_conditions_json")).unwrap_or(json!([])),
                })
            })
            .collect();
        let cols = sqlx::query(
            "SELECT name, mappings_json FROM meta_view_columns WHERE view_id = ? ORDER BY name",
        )
        .bind(id)
        .fetch_all(&mut **tx)
        .await
        .map_err(internal)?;
        let col_json: Vec<Value> = cols
            .into_iter()
            .map(|c| {
                json!({
                    "name": c.get::<String, _>("name"),
                    "mappings": serde_json::from_str::<Value>(&c.get::<String, _>("mappings_json")).unwrap_or(json!([])),
                })
            })
            .collect();
        let combine: String = row.get("combine");
        let mut doc = json!({
            "kind": "view",
            "name": row.get::<String, _>("name"),
            "target": row.get::<String, _>("target"),
            "combine": combine,
            "sources": source_json,
            "columns": col_json,
        });
        if combine == "join" {
            doc["joins"] = json!(join_json);
        }
        if let Some(desc) = row.get::<Option<String>, _>("description") {
            doc["description"] = json!(desc);
        }
        out.push(doc);
    }
    Ok(out)
}

async fn load_nodes(tx: &mut Transaction<'_, Sqlite>) -> Result<Vec<Value>, MappingError> {
    let rows = sqlx::query(
        "SELECT n.name, n.target, n.description, n.key_json, n.properties_json, v.name AS view_name
         FROM meta_nodes n JOIN meta_views v ON v.id = n.view_id ORDER BY n.name",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut doc = json!({
                "kind": "node",
                "name": row.get::<String, _>("name"),
                "target": row.get::<String, _>("target"),
                "view": row.get::<String, _>("view_name"),
                "key": serde_json::from_str::<Value>(&row.get::<String, _>("key_json")).unwrap_or(json!([])),
                "properties": serde_json::from_str::<Value>(&row.get::<String, _>("properties_json")).unwrap_or(json!([])),
            });
            if let Some(desc) = row.get::<Option<String>, _>("description") {
                doc["description"] = json!(desc);
            }
            doc
        })
        .collect())
}

async fn load_edges(tx: &mut Transaction<'_, Sqlite>) -> Result<Vec<Value>, MappingError> {
    let rows = sqlx::query(
        "SELECT e.name, e.target, e.description, e.from_key_json, e.to_key_json, e.key_json, e.properties_json,
                v.name AS view_name, f.name AS from_name, t.name AS to_name
         FROM meta_edges e
         JOIN meta_views v ON v.id = e.view_id
         JOIN meta_nodes f ON f.id = e.from_node_id
         JOIN meta_nodes t ON t.id = e.to_node_id
         ORDER BY e.name",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut doc = json!({
                "kind": "edge",
                "name": row.get::<String, _>("name"),
                "target": row.get::<String, _>("target"),
                "view": row.get::<String, _>("view_name"),
                "from": row.get::<String, _>("from_name"),
                "to": row.get::<String, _>("to_name"),
                "from_key": serde_json::from_str::<Value>(&row.get::<String, _>("from_key_json")).unwrap_or(json!([])),
                "to_key": serde_json::from_str::<Value>(&row.get::<String, _>("to_key_json")).unwrap_or(json!([])),
                "properties": serde_json::from_str::<Value>(&row.get::<String, _>("properties_json")).unwrap_or(json!([])),
            });
            if let Some(key) = row.get::<Option<String>, _>("key_json") {
                doc["key"] = serde_json::from_str(&key).unwrap_or(json!([]));
            }
            if let Some(desc) = row.get::<Option<String>, _>("description") {
                doc["description"] = json!(desc);
            }
            doc
        })
        .collect())
}

fn internal(e: sqlx::Error) -> MappingError {
    MappingError::Internal(e.to_string())
}
