use thiserror::Error;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("{0}")]
    Args(String),
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Internal(String),
}
