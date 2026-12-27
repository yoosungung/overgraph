use thiserror::Error;

#[derive(Debug, Error)]
pub enum IndexerError {
    #[error("{0}")]
    Args(String),
    #[error("{0}")]
    Build(String),
}

impl From<overgraph_mapping::MappingError> for IndexerError {
    fn from(e: overgraph_mapping::MappingError) -> Self {
        Self::Build(e.to_string())
    }
}
impl From<overgraph_target::TargetError> for IndexerError {
    fn from(e: overgraph_target::TargetError) -> Self {
        Self::Build(e.to_string())
    }
}
impl From<overgraph_index::IndexError> for IndexerError {
    fn from(e: overgraph_index::IndexError) -> Self {
        Self::Build(e.to_string())
    }
}
