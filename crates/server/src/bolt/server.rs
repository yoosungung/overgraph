use std::time::Duration;

use boltr::server::BoltServer;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::bolt::auth::NoAuth;
use crate::bolt::backend::OvergraphBackend;
use crate::error::ServerError;

pub async fn serve_bolt(
    listener: TcpListener,
    backend: OvergraphBackend,
    max_sessions: usize,
    shutdown: oneshot::Receiver<()>,
) -> Result<(), ServerError> {
    BoltServer::builder(backend)
        .auth(NoAuth)
        .max_sessions(max_sessions)
        .handshake_timeout(Duration::from_secs(30))
        .max_unauthenticated_message_size(64 * 1024)
        .shutdown(async move {
            let _ = shutdown.await;
        })
        .serve_listener(listener)
        .await
        .map_err(|e| ServerError::Internal(e.to_string()))
}
