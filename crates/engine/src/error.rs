use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("{0}")]
    Parse(String),
    #[error("{0}")]
    Bind(String),
    #[error("{0}")]
    Execute(String),
}

impl From<overgraph_index::IndexError> for EngineError {
    fn from(e: overgraph_index::IndexError) -> Self {
        Self::Execute(e.to_string())
    }
}
impl From<overgraph_target::TargetError> for EngineError {
    fn from(e: overgraph_target::TargetError) -> Self {
        Self::Execute(e.to_string())
    }
}
