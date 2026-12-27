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
        let opts = SqliteConnectOptions::new()
            .filename(path.as_ref())
            .read_only(true)
            .pragma("query_only", "ON");
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await
            .map_err(|e| TargetError::Internal(e.to_string()))?;
        Ok(Self::Sqlite(pool))
    }

    pub async fn connect_postgres_readonly(url: &str) -> Result<Self, TargetError> {
        let opts: PgConnectOptions = url
            .parse()
            .map_err(|e| TargetError::Internal(format!("postgres url: {e}")))?;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .after_connect(|conn, _| {
                Box::pin(async move {
                    sqlx::query("SET default_transaction_read_only = on")
                        .execute(&mut *conn)
                        .await?;
                    sqlx::query("SET statement_timeout = '30s'")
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

pub async fn sqlite_timeout() -> Duration {
    Duration::from_secs(30)
}
