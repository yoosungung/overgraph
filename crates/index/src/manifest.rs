use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::IndexError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format_version: u32,
    pub generation_id: String,
    pub target: String,
    pub built_at: String,
    pub mapping_hash: String,
    pub node_counts: BTreeMap<String, u32>,
    pub edge_counts: BTreeMap<String, u64>,
    pub file_checksums: BTreeMap<String, String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn file_sha256(path: &Path) -> Result<String, IndexError> {
    let bytes = fs::read(path).map_err(IndexError::io)?;
    Ok(sha256_hex(&bytes))
}

pub fn write_manifest(path: &Path, manifest: &Manifest) -> Result<(), IndexError> {
    let json = serde_json::to_vec_pretty(manifest).map_err(IndexError::io)?;
    fs::write(path, json).map_err(IndexError::io)?;
    Ok(())
}

pub fn read_manifest(path: &Path) -> Result<Manifest, IndexError> {
    let bytes = fs::read(path).map_err(IndexError::io)?;
    serde_json::from_slice(&bytes).map_err(|e| IndexError::Corrupt(e.to_string()))
}
