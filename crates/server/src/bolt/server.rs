use std::time::Duration;

use boltr::server::{BoltServer, TlsConfig};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::bolt::auth::TokenAuth;
use crate::bolt::backend::OvergraphBackend;
use crate::error::ServerError;

pub async fn serve_bolt(
    listener: TcpListener,
    backend: OvergraphBackend,
    auth: TokenAuth,
    tls: Option<TlsConfig>,
    max_sessions: usize,
    shutdown: oneshot::Receiver<()>,
) -> Result<(), ServerError> {
    let mut builder = BoltServer::builder(backend)
        .auth(auth)
        .max_sessions(max_sessions)
        .handshake_timeout(Duration::from_secs(30))
        .max_unauthenticated_message_size(64 * 1024)
        .shutdown(async move {
            let _ = shutdown.await;
        });
    if let Some(tls) = tls {
        builder = builder.tls(tls);
    }
    builder
        .serve_listener(listener)
        .await
        .map_err(|e| ServerError::Internal(e.to_string()))
}
