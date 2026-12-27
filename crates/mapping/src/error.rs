use thiserror::Error;

#[derive(Debug, Error)]
pub enum MappingError {
    #[error("{0}")]
    Validation(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("read-only catalog")]
    ReadOnly,
    #[error("{0}")]
    Internal(String),
}

impl MappingError {
    pub fn validation(msg: impl Into<String>) -> Self {
        Self::Validation(msg.into())
    }
}
