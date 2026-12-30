use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use boltr::error::BoltError;
use boltr::server::{
    BoltBackend, BoltRecord, ResultMetadata, ResultStream, RoutingServer, RoutingTable,
    SessionConfig, SessionHandle, SessionProperty, TransactionHandle,
};
use boltr::types::{BoltDict, BoltValue};
use overgraph_engine::{Cancel, Engine};
use tokio::sync::{Mutex, Semaphore};
use uuid::Uuid;

use crate::bolt::values::{bolt_to_target, cell_to_bolt};
use crate::ops::Metrics;

pub struct TargetRuntime {
    pub engine: Arc<Engine>,
}

struct SessionState {
    database: Option<String>,
    tx: Option<TxState>,
}

struct TxState {
    handle: TransactionHandle,
    ran: bool,
}

pub struct OvergraphBackend {
    pub targets: HashMap<String, TargetRuntime>,
    pub default_target: Option<String>,
    pub advertise: String,
    pub max_rows: usize,
    pub timeout: Duration,
    pub slots: Arc<Semaphore>,
    pub shutting_down: Arc<AtomicBool>,
    pub metrics: Arc<Metrics>,
    sessions: Mutex<HashMap<String, SessionState>>,
}

impl OvergraphBackend {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        targets: HashMap<String, TargetRuntime>,
        default_target: Option<String>,
        advertise: String,
        max_rows: usize,
        timeout: Duration,
        max_concurrent: usize,
        shutting_down: Arc<AtomicBool>,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            targets,
            default_target,
            advertise,
            max_rows,
            timeout,
            slots: Arc::new(Semaphore::new(max_concurrent.max(1))),
            shutting_down,
            metrics,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn resolve_target(
        &self,
        session_db: Option<&str>,
        extra: &BoltDict,
    ) -> Result<String, BoltError> {
        let requested = extra
            .get("db")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| session_db.map(str::to_string))
            .or_else(|| self.default_target.clone());
        let Some(id) = requested else {
            return Err(BoltError::Query {
                code: "Neo.ClientError.Database.DatabaseNotFound".into(),
                message: "database/target is required".into(),
            });
        };
        if !self.targets.contains_key(&id) {
            return Err(BoltError::Query {
                code: "Neo.ClientError.Database.DatabaseNotFound".into(),
                message: format!("unknown database/target {id}"),
            });
        }
        Ok(id)
    }
}

fn query_err(message: impl Into<String>) -> BoltError {
    BoltError::Query {
        code: "Neo.ClientError.Statement.ArgumentError".into(),
        message: message.into(),
    }
}

#[async_trait::async_trait]
impl BoltBackend for OvergraphBackend {
    async fn create_session(&self, config: &SessionConfig) -> Result<SessionHandle, BoltError> {
        let id = Uuid::new_v4().to_string();
        self.sessions.lock().await.insert(
            id.clone(),
            SessionState {
                database: config
                    .database
                    .clone()
                    .or_else(|| self.default_target.clone()),
                tx: None,
            },
        );
        Ok(SessionHandle(id))
    }

    async fn close_session(&self, session: &SessionHandle) -> Result<(), BoltError> {
        self.sessions.lock().await.remove(&session.0);
        Ok(())
    }

    async fn configure_session(
        &self,
        session: &SessionHandle,
        property: SessionProperty,
    ) -> Result<(), BoltError> {
        let mut sessions = self.sessions.lock().await;
        let state = sessions
            .get_mut(&session.0)
            .ok_or_else(|| BoltError::Session("unknown session".into()))?;
        match property {
            SessionProperty::Database(db) => {
                if !self.targets.contains_key(&db) {
                    return Err(BoltError::Query {
                        code: "Neo.ClientError.Database.DatabaseNotFound".into(),
                        message: format!("unknown database/target {db}"),
                    });
                }
                state.database = Some(db);
            }
        }
        Ok(())
    }

    async fn reset_session(&self, session: &SessionHandle) -> Result<(), BoltError> {
        let mut sessions = self.sessions.lock().await;
        if let Some(state) = sessions.get_mut(&session.0) {
            state.tx = None;
            state.database = self.default_target.clone();
        }
        Ok(())
    }

    async fn execute(
        &self,
        session: &SessionHandle,
        query: &str,
        parameters: &HashMap<String, BoltValue>,
        extra: &BoltDict,
        transaction: Option<&TransactionHandle>,
    ) -> Result<ResultStream, BoltError> {
        let (target, already_ran) = {
            let mut sessions = self.sessions.lock().await;
            let state = sessions
                .get_mut(&session.0)
                .ok_or_else(|| BoltError::Session("unknown session".into()))?;
            if let Some(tx) = transaction {
                let current = state
                    .tx
                    .as_mut()
                    .ok_or_else(|| BoltError::Transaction("no active transaction".into()))?;
                if current.handle != *tx {
                    return Err(BoltError::Transaction("transaction mismatch".into()));
                }
                if current.ran {
                    return Err(query_err(
                        "only a single read statement is allowed in a transaction",
                    ));
                }
                current.ran = true;
            }
            (
                self.resolve_target(state.database.as_deref(), extra)?,
                false,
            )
        };
        let _ = already_ran;
        if self.shutting_down.load(Ordering::Relaxed) {
            return Err(query_err("server is shutting down"));
        }
        let runtime = self
            .targets
            .get(&target)
            .ok_or_else(|| query_err(format!("unknown database/target {target}")))?;
        let mut params = HashMap::new();
        for (k, v) in parameters {
            params.insert(k.clone(), bolt_to_target(v).map_err(query_err)?);
        }
        let _permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| query_err("too many concurrent queries"))?;
        let cancel = Cancel::new();
        let started = Instant::now();
        self.metrics.begin_query();
        let generation = runtime.engine.generation_id(&target).unwrap_or_default();
        let exec = runtime
            .engine
            .execute_with_cancel(&target, query, params, cancel.clone());
        tokio::pin!(exec);
        let result = tokio::select! {
            res = &mut exec => res.map_err(|e| query_err(e.to_string())),
            _ = tokio::time::sleep(self.timeout) => {
                cancel.cancel();
                Err(query_err("query timeout"))
            }
        };
        let elapsed = started.elapsed().as_secs_f64();
        self.metrics.end_query(elapsed, result.is_ok());
        if elapsed >= 1.0 {
            tracing::info!(
                duration_ms = (elapsed * 1000.0) as u64,
                target,
                generation,
                "slow query"
            );
        }
        let output = result?;
        if output.rows.len() > self.max_rows {
            return Err(query_err(format!("row limit {} exceeded", self.max_rows)));
        }
        let records = output
            .rows
            .iter()
            .map(|row| BoltRecord {
                values: row.iter().map(cell_to_bolt).collect(),
            })
            .collect();
        Ok(ResultStream {
            metadata: ResultMetadata {
                columns: output.columns,
                extra: BoltDict::new(),
            },
            records,
            summary: BoltDict::new(),
        })
    }

    async fn begin_transaction(
        &self,
        session: &SessionHandle,
        extra: &BoltDict,
    ) -> Result<TransactionHandle, BoltError> {
        let mut sessions = self.sessions.lock().await;
        let state = sessions
            .get_mut(&session.0)
            .ok_or_else(|| BoltError::Session("unknown session".into()))?;
        if state.tx.is_some() {
            return Err(BoltError::Transaction("transaction already open".into()));
        }
        let _ = self.resolve_target(state.database.as_deref(), extra)?;
        let handle = TransactionHandle(Uuid::new_v4().to_string());
        state.tx = Some(TxState {
            handle: handle.clone(),
            ran: false,
        });
        Ok(handle)
    }

    async fn commit(
        &self,
        session: &SessionHandle,
        transaction: &TransactionHandle,
    ) -> Result<BoltDict, BoltError> {
        let mut sessions = self.sessions.lock().await;
        let state = sessions
            .get_mut(&session.0)
            .ok_or_else(|| BoltError::Session("unknown session".into()))?;
        match &state.tx {
            Some(tx) if tx.handle == *transaction => {
                state.tx = None;
                let mut meta = BoltDict::new();
                meta.insert(
                    "bookmark".into(),
                    BoltValue::String(format!("og:{}", transaction.0)),
                );
                Ok(meta)
            }
            _ => Err(BoltError::Transaction("no matching transaction".into())),
        }
    }

    async fn rollback(
        &self,
        session: &SessionHandle,
        transaction: &TransactionHandle,
    ) -> Result<(), BoltError> {
        let mut sessions = self.sessions.lock().await;
        let state = sessions
            .get_mut(&session.0)
            .ok_or_else(|| BoltError::Session("unknown session".into()))?;
        match &state.tx {
            Some(tx) if tx.handle == *transaction => {
                state.tx = None;
                Ok(())
            }
            _ => Err(BoltError::Transaction("no matching transaction".into())),
        }
    }

    async fn get_server_info(&self) -> Result<BoltDict, BoltError> {
        let mut info = BoltDict::new();
        info.insert("server".into(), BoltValue::String("Overgraph/0.1.0".into()));
        Ok(info)
    }

    async fn route(
        &self,
        _routing_context: &BoltDict,
        _bookmarks: &[String],
        db: Option<&str>,
    ) -> Result<RoutingTable, BoltError> {
        let db = db
            .map(str::to_string)
            .or_else(|| self.default_target.clone())
            .unwrap_or_else(|| "overgraph".into());
        if db != "overgraph"
            && !self.targets.contains_key(&db)
            && self.default_target.as_deref() != Some(db.as_str())
        {
            // still return a table so neo4j:// can connect; query path rejects unknown db
        }
        let addr = self.advertise.clone();
        Ok(RoutingTable {
            ttl: 300,
            db,
            servers: vec![
                RoutingServer {
                    addresses: vec![addr.clone()],
                    role: "WRITE".into(),
                },
                RoutingServer {
                    addresses: vec![addr.clone()],
                    role: "READ".into(),
                },
                RoutingServer {
                    addresses: vec![addr],
                    role: "ROUTE".into(),
                },
            ],
        })
    }
}
