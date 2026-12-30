use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

use crate::error::MappingError;
use crate::links::validate_links;
use crate::model::TargetBundle;
use crate::schema::validate_document;
use crate::typed::{self, kind_of, name_of};

const CATALOG_SQL: &str = include_str!("../sql/catalog.sql");
const CATALOG_USER_VERSION: i64 = 1;

#[derive(Clone)]
pub struct CatalogStore {
    pool: SqlitePool,
    path: PathBuf,
    read_only: bool,
}

impl CatalogStore {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, MappingError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    MappingError::Internal(format!("cannot create catalog directory: {e}"))
                })?;
            }
        }
        let opts = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        sqlx::query("PRAGMA foreign_keys = ON")
            .execute(&pool)
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        sqlx::raw_sql(CATALOG_SQL)
            .execute(&pool)
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        migrate_user_version(&pool, false).await?;
        Ok(Self {
            pool,
            path,
            read_only: false,
        })
    }

    pub async fn open_read_only(path: impl AsRef<Path>) -> Result<Self, MappingError> {
        let path = path.as_ref().to_path_buf();
        let opts = SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .foreign_keys(true)
            .pragma("query_only", "ON");
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        migrate_user_version(&pool, true).await?;
        Ok(Self {
            pool,
            path,
            read_only: true,
        })
    }

    pub async fn user_version(&self) -> Result<i64, MappingError> {
        sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&self.pool)
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn list_all(&self) -> Result<Vec<Value>, MappingError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        let docs = typed::list_all_tx(&mut tx).await?;
        tx.commit()
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        Ok(docs)
    }

    pub async fn get(&self, kind: &str, name: &str) -> Result<Value, MappingError> {
        self.list_all()
            .await?
            .into_iter()
            .find(|d| kind_of(d).ok() == Some(kind) && name_of(d).ok() == Some(name))
            .ok_or_else(|| MappingError::NotFound(format!("{kind}/{name}")))
    }

    pub async fn create(&self, body: Value) -> Result<Value, MappingError> {
        if self.read_only {
            return Err(MappingError::ReadOnly);
        }
        validate_document(&body)?;
        let kind = kind_of(&body)?;
        let name = name_of(&body)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        let existing = typed::list_all_tx(&mut tx).await?;
        if existing
            .iter()
            .any(|d| kind_of(d).ok() == Some(kind) && name_of(d).ok() == Some(name))
        {
            return Err(MappingError::validation(format!(
                "{kind}/{name} already exists"
            )));
        }
        typed::insert_document(&mut tx, &body).await?;
        let docs = typed::list_all_tx(&mut tx).await?;
        if let Err(e) = validate_links(&docs) {
            let _ = tx.rollback().await;
            return Err(e);
        }
        tx.commit()
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        Ok(body)
    }

    pub async fn replace(
        &self,
        kind: &str,
        name: &str,
        body: Value,
    ) -> Result<Value, MappingError> {
        if self.read_only {
            return Err(MappingError::ReadOnly);
        }
        validate_document(&body)?;
        if kind_of(&body)? != kind {
            return Err(MappingError::validation("body.kind must match path kind"));
        }
        let new_name = name_of(&body)?;
        if kind == "table" && new_name != name {
            return Err(MappingError::validation("table name cannot change"));
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        typed::replace_document(&mut tx, kind, name, &body).await?;
        let docs = typed::list_all_tx(&mut tx).await?;
        if let Err(e) = validate_links(&docs) {
            let _ = tx.rollback().await;
            return Err(e);
        }
        tx.commit()
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        Ok(body)
    }

    pub async fn delete(&self, kind: &str, name: &str) -> Result<(), MappingError> {
        if self.read_only {
            return Err(MappingError::ReadOnly);
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        let n = typed::delete_kind(&mut tx, kind, name).await?;
        if n == 0 {
            let _ = tx.rollback().await;
            return Err(MappingError::NotFound(format!("{kind}/{name}")));
        }
        let docs = typed::list_all_tx(&mut tx).await?;
        if let Err(e) = validate_links(&docs) {
            let _ = tx.rollback().await;
            return Err(e);
        }
        tx.commit()
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
        Ok(())
    }

    pub async fn export_target_bundle(&self, target: &str) -> Result<TargetBundle, MappingError> {
        let mut docs: Vec<Value> = self
            .list_all()
            .await?
            .into_iter()
            .filter(|d| d.get("target").and_then(|v| v.as_str()) == Some(target))
            .collect();
        docs.sort_by(|a, b| {
            let ka = a.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let kb = b.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let na = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let nb = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
            kind_order(ka).cmp(&kind_order(kb)).then(na.cmp(nb))
        });
        let mapping_json =
            serde_json::to_string(&docs).map_err(|e| MappingError::Internal(e.to_string()))?;
        let mapping_hash = hex_sha256(mapping_json.as_bytes());
        Ok(TargetBundle {
            target: target.to_string(),
            mapping_json,
            mapping_hash,
            documents: docs,
        })
    }
}

async fn migrate_user_version(pool: &SqlitePool, read_only: bool) -> Result<(), MappingError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(pool)
        .await
        .map_err(|e| MappingError::Internal(e.to_string()))?;
    if version > CATALOG_USER_VERSION {
        return Err(MappingError::Internal(format!(
            "catalog user_version {version} is newer than supported {CATALOG_USER_VERSION}"
        )));
    }
    if !read_only && version < CATALOG_USER_VERSION {
        sqlx::query("PRAGMA user_version = 1")
            .execute(pool)
            .await
            .map_err(|e| MappingError::Internal(e.to_string()))?;
    }
    Ok(())
}

fn kind_order(kind: &str) -> u8 {
    match kind {
        "table" => 0,
        "view" => 1,
        "node" => 2,
        "edge" => 3,
        _ => 9,
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
