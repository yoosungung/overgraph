use std::path::Path;
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{PgPool, SqlitePool};

use crate::dialect::Dialect;
use crate::error::TargetError;

#[derive(Clone)]
pub enum TargetPool {
    Sqlite(SqlitePool),
    Postgres(PgPool),
}

impl TargetPool {
    pub fn dialect(&self) -> Dialect {
        match self {
            Self::Sqlite(_) => Dialect::Sqlite,
            Self::Postgres(_) => Dialect::Postgres,
        }
    }

    pub async fn connect_sqlite_readonly(path: impl AsRef<Path>) -> Result<Self, TargetError> {
        Self::connect_sqlite_readonly_with(path, 4).await
    }

    pub async fn connect_sqlite_readonly_with(
        path: impl AsRef<Path>,
        max_connections: u32,
    ) -> Result<Self, TargetError> {
        Self::connect_sqlite_readonly_with_timeout(path, max_connections, 30_000).await
    }

    pub async fn connect_sqlite_readonly_with_timeout(
        path: impl AsRef<Path>,
        max_connections: u32,
        acquire_timeout_ms: u64,
    ) -> Result<Self, TargetError> {
        let opts = SqliteConnectOptions::new()
            .filename(path.as_ref())
            .read_only(true)
            .pragma("query_only", "ON");
        let pool = SqlitePoolOptions::new()
            .max_connections(max_connections.max(1))
            .acquire_timeout(Duration::from_millis(acquire_timeout_ms.max(1)))
            .connect_with(opts)
            .await
            .map_err(|e| TargetError::Internal(e.to_string()))?;
        Ok(Self::Sqlite(pool))
    }

    pub async fn connect_postgres_readonly(url: &str) -> Result<Self, TargetError> {
        Self::connect_postgres_readonly_with(url, 4, 30_000).await
    }

    pub async fn connect_postgres_readonly_with(
        url: &str,
        max_connections: u32,
        timeout_ms: u64,
    ) -> Result<Self, TargetError> {
        Self::connect_postgres_readonly_with_timeout(url, max_connections, timeout_ms, timeout_ms)
            .await
    }

    pub async fn connect_postgres_readonly_with_timeout(
        url: &str,
        max_connections: u32,
        timeout_ms: u64,
        acquire_timeout_ms: u64,
    ) -> Result<Self, TargetError> {
        let opts: PgConnectOptions = url
            .parse()
            .map_err(|_| TargetError::Internal("invalid postgres url".into()))?;
        let timeout = format!("{timeout_ms}ms");
        let acquire = Duration::from_millis(if acquire_timeout_ms == 0 {
            30_000
        } else {
            acquire_timeout_ms
        });
        let pool = PgPoolOptions::new()
            .max_connections(max_connections.max(1))
            .acquire_timeout(acquire)
            .after_connect(move |conn, _| {
                let timeout = timeout.clone();
                Box::pin(async move {
                    sqlx::query("SET default_transaction_read_only = on")
                        .execute(&mut *conn)
                        .await?;
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        "SET statement_timeout = '{timeout}'"
                    )))
                    .execute(&mut *conn)
                    .await?;
                    Ok(())
                })
            })
            .connect_with(opts)
            .await
            .map_err(|e| TargetError::Internal(e.to_string()))?;
        Ok(Self::Postgres(pool))
    }

    pub async fn ping(&self) -> Result<(), TargetError> {
        match self {
            Self::Sqlite(pool) => {
                sqlx::query("SELECT 1")
                    .execute(pool)
                    .await
                    .map_err(|e| TargetError::Query(e.to_string()))?;
            }
            Self::Postgres(pool) => {
                sqlx::query("SELECT 1")
                    .execute(pool)
                    .await
                    .map_err(|e| TargetError::Query(e.to_string()))?;
            }
        }
        Ok(())
    }

    pub async fn begin_build_scan(&self) -> Result<BuildScan, TargetError> {
        match self {
            Self::Sqlite(pool) => {
                let mut conn = pool
                    .acquire()
                    .await
                    .map_err(|e| TargetError::Query(e.to_string()))?;
                sqlx::query("BEGIN")
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| TargetError::Query(e.to_string()))?;
                Ok(BuildScan {
                    sqlite: Some(conn),
                    postgres: None,
                })
            }
            Self::Postgres(pool) => {
                let mut conn = pool
                    .acquire()
                    .await
                    .map_err(|e| TargetError::Query(e.to_string()))?;
                sqlx::query("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| TargetError::Query(e.to_string()))?;
                Ok(BuildScan {
                    sqlite: None,
                    postgres: Some(conn),
                })
            }
        }
    }

    pub async fn execute_write_should_fail(&self, sql: &str) -> Result<(), TargetError> {
        let sql = sql.to_string();
        match self {
            Self::Sqlite(pool) => sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(pool)
                .await
                .map(|_| ())
                .map_err(|e| TargetError::Query(e.to_string())),
            Self::Postgres(pool) => sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(pool)
                .await
                .map(|_| ())
                .map_err(|e| TargetError::Query(e.to_string())),
        }
    }
}

pub struct BuildScan {
    sqlite: Option<sqlx::pool::PoolConnection<sqlx::Sqlite>>,
    postgres: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
}

impl BuildScan {
    pub fn dialect(&self) -> Dialect {
        if self.sqlite.is_some() {
            Dialect::Sqlite
        } else {
            Dialect::Postgres
        }
    }

    pub fn sqlite_conn(&mut self) -> Option<&mut sqlx::SqliteConnection> {
        self.sqlite.as_deref_mut()
    }

    pub fn postgres_conn(&mut self) -> Option<&mut sqlx::PgConnection> {
        self.postgres.as_deref_mut()
    }

    pub async fn finish(mut self) -> Result<(), TargetError> {
        if let Some(mut conn) = self.sqlite.take() {
            sqlx::query("COMMIT")
                .execute(&mut *conn)
                .await
                .map_err(|e| TargetError::Query(e.to_string()))?;
        }
        if let Some(mut conn) = self.postgres.take() {
            sqlx::query("COMMIT")
                .execute(&mut *conn)
                .await
                .map_err(|e| TargetError::Query(e.to_string()))?;
        }
        Ok(())
    }
}

pub async fn sqlite_timeout() -> Duration {
    Duration::from_secs(30)
}
