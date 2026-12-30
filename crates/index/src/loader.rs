use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use crate::csc::{read_csc, EdgeIndex};
use crate::error::IndexError;
use crate::key_table::{read_edge_keys, read_key_table, KeyTable};
use crate::layout::{generation_dir, pin_lock_path};
use crate::manifest::{file_sha256, read_manifest, sha256_hex, Manifest};
use crate::publish::read_current;

pub struct PinnedGeneration {
    pub generation_id: String,
    pub target: String,
    pub mapping: Vec<Value>,
    pub manifest: Manifest,
    pub keys: HashMap<String, KeyTable>,
    pub edges: HashMap<String, EdgeIndex>,
    pub edge_keys: HashMap<String, Vec<Vec<u8>>>,
    _pin: File,
    dir: PathBuf,
}

impl PinnedGeneration {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn memory_bytes(&self) -> u64 {
        let mut n = 0u64;
        for table in self.keys.values() {
            n += table.memory_bytes();
        }
        for edge in self.edges.values() {
            n += edge.memory_bytes();
        }
        for keys in self.edge_keys.values() {
            n += keys.iter().map(|k| k.len() as u64).sum::<u64>();
        }
        n += serde_json::to_vec(&self.mapping)
            .map(|b| b.len() as u64)
            .unwrap_or(0);
        n
    }

    pub fn age_seconds(&self) -> u64 {
        std::fs::metadata(self.dir.join("mapping.json"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

pub fn pin_current(root: &Path, target: &str) -> Result<Arc<PinnedGeneration>, IndexError> {
    let generation_id = read_current(root, target)?
        .ok_or_else(|| IndexError::validation(format!("no current generation for {target}")))?;
    pin_generation(root, target, &generation_id)
}

pub fn pin_generation(
    root: &Path,
    target: &str,
    generation_id: &str,
) -> Result<Arc<PinnedGeneration>, IndexError> {
    pin_generation_with(root, target, generation_id, false)
}

pub fn pin_generation_with(
    root: &Path,
    target: &str,
    generation_id: &str,
    eager_reverse: bool,
) -> Result<Arc<PinnedGeneration>, IndexError> {
    let dir = generation_dir(root, target, generation_id);
    let pin_path = pin_lock_path(&dir);
    let pin = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pin_path)
        .map_err(IndexError::io)?;
    let rc = unsafe { libc::flock(pin.as_raw_fd(), libc::LOCK_SH) };
    if rc != 0 {
        return Err(IndexError::Io("failed to share-lock generation pin".into()));
    }
    let mapping_bytes = std::fs::read(dir.join("mapping.json")).map_err(IndexError::io)?;
    let manifest = read_manifest(&dir.join("manifest"))?;
    if manifest.mapping_hash != sha256_hex(&mapping_bytes) {
        return Err(IndexError::Corrupt("mapping hash mismatch".into()));
    }
    for (rel, sum) in &manifest.file_checksums {
        let path = dir.join(rel);
        if file_sha256(&path)? != *sum {
            return Err(IndexError::Corrupt(format!("checksum mismatch {rel}")));
        }
    }
    let mapping: Vec<Value> =
        serde_json::from_slice(&mapping_bytes).map_err(|e| IndexError::Corrupt(e.to_string()))?;
    let mut keys = HashMap::new();
    let keys_dir = dir.join("keys");
    if keys_dir.exists() {
        for entry in std::fs::read_dir(&keys_dir).map_err(IndexError::io)? {
            let entry = entry.map_err(IndexError::io)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            keys.insert(name, read_key_table(&entry.path())?);
        }
    }
    let mut edges = HashMap::new();
    let mut edge_keys = HashMap::new();
    for rel in manifest.edge_counts.keys() {
        let csc = read_csc(&dir.join(format!("{rel}.csc")))?;
        let index = EdgeIndex::new(rel.clone(), csc);
        if eager_reverse {
            let _ = index.reverse();
        }
        edges.insert(rel.clone(), index);
        let ek = dir.join("edges").join(format!("{rel}.keys"));
        if ek.exists() {
            edge_keys.insert(rel.clone(), read_edge_keys(&ek)?);
        }
    }
    Ok(Arc::new(PinnedGeneration {
        generation_id: generation_id.to_string(),
        target: target.to_string(),
        mapping,
        manifest,
        keys,
        edges,
        edge_keys,
        _pin: pin,
        dir,
    }))
}
