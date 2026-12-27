use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetBundle {
    pub target: String,
    pub mapping_json: String,
    pub mapping_hash: String,
    pub documents: Vec<Value>,
}
