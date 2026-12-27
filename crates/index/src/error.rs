use thiserror::Error;

#[derive(Debug, Error)]
pub enum IndexError {
    #[error("{0}")]
    Validation(String),
    #[error("corrupt index: {0}")]
    Corrupt(String),
    #[error("{0}")]
    Io(String),
}

impl IndexError {
    pub fn validation(msg: impl Into<String>) -> Self {
        Self::Validation(msg.into())
    }
    pub fn io(e: impl std::fmt::Display) -> Self {
        Self::Io(e.to_string())
    }
}
