use thiserror::Error;

#[derive(Debug, Error)]
pub enum TargetError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Query(String),
    #[error("{0}")]
    Internal(String),
}

impl TargetError {
    pub fn validation(msg: impl Into<String>) -> Self {
        Self::Validation(msg.into())
    }
}
