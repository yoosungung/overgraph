use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::Path;

use futures::StreamExt;
use overgraph_index::csc::{build_csr, write_csc};
use overgraph_index::key_codec::encode_key;
use overgraph_index::key_table::{write_edge_keys, write_key_table, KeyTable};
use overgraph_index::layout::{build_lock_path, generation_dir, pin_lock_path, target_dir};
use overgraph_index::manifest::{file_sha256, sha256_hex, write_manifest, Manifest};
use overgraph_index::publish::{atomic_swap_current, gc_generations};
use overgraph_mapping::CatalogStore;
use overgraph_target::{stream_view_columns, TargetPool, TargetValue};
use serde_json::Value;

use crate::error::IndexerError;

pub struct BuildRequest<'a> {
    pub catalog: &'a Path,
    pub index_root: &'a Path,
    pub target: &'a str,
    pub pool: &'a TargetPool,
    pub retain: usize,
    pub dry_run: bool,
}

#[derive(Debug)]
pub struct BuildReport {
    pub generation_id: String,
    pub node_counts: BTreeMap<String, u32>,
    pub edge_counts: BTreeMap<String, u64>,
}

pub async fn build(req: BuildRequest<'_>) -> Result<BuildReport, IndexerError> {
    fs::create_dir_all(target_dir(req.index_root, req.target)).map_err(io)?;
    let lock_path = build_lock_path(req.index_root, req.target);
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(io)?;
    let rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
    if rc != 0 {
        return Err(IndexerError::Build("cannot acquire build lock".into()));
    }

    let catalog = CatalogStore::open_read_only(req.catalog).await?;
    let bundle = catalog.export_target_bundle(req.target).await?;
    if bundle.documents.is_empty() {
        return Err(IndexerError::Build(format!(
            "no mapping documents for target {}",
            req.target
        )));
    }

    let generation_id = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    let gdir = generation_dir(req.index_root, req.target, &generation_id);
    fs::create_dir_all(gdir.join("keys")).map_err(io)?;
    fs::create_dir_all(gdir.join("edges")).map_err(io)?;

    let result = build_into(
        req.pool,
        &bundle.documents,
        &gdir,
        &bundle.mapping_json,
        &bundle.mapping_hash,
        req.target,
        &generation_id,
    )
    .await;
    match result {
        Ok(report) => {
            if !req.dry_run {
                atomic_swap_current(req.index_root, req.target, &generation_id)?;
                gc_generations(req.index_root, req.target, req.retain)?;
            } else {
                let _ = fs::remove_dir_all(&gdir);
            }
            Ok(report)
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&gdir);
            Err(e)
        }
    }
}

async fn build_into(
    pool: &TargetPool,
    docs: &[Value],
    gdir: &Path,
    mapping_json: &str,
    mapping_hash: &str,
    target: &str,
    generation_id: &str,
) -> Result<BuildReport, IndexerError> {
    fs::write(gdir.join("mapping.json"), mapping_json).map_err(io)?;
    File::create(pin_lock_path(gdir)).map_err(io)?;

    let mut node_maps: HashMap<String, HashMap<Vec<u8>, u32>> = HashMap::new();
    let mut node_counts = BTreeMap::new();
    for node in docs.iter().filter(|d| d["kind"] == "node") {
        let label = node["name"].as_str().unwrap().to_string();
        let view = node["view"].as_str().unwrap();
        let key_cols: Vec<String> = node["key"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let mut stream = stream_view_columns(pool, docs, view, &key_cols).await?;
        let mut keys = Vec::new();
        let mut seen = HashSet::new();
        while let Some(row) = stream.next().await {
            let row = row?;
            if row.iter().any(|v| matches!(v, TargetValue::Null)) {
                return Err(IndexerError::Build(format!("node {label} key is NULL")));
            }
            let encoded = encode_key(&row)?;
            if !seen.insert(encoded.clone()) {
                return Err(IndexerError::Build(format!("node {label} duplicate key")));
            }
            keys.push(encoded);
        }
        keys.sort();
        let table = KeyTable::from_sorted(keys.clone());
        write_key_table(&gdir.join("keys").join(&label), &table)?;
        let mut map = HashMap::new();
        for (i, k) in keys.into_iter().enumerate() {
            map.insert(k, i as u32);
        }
        node_counts.insert(label.clone(), table.len() as u32);
        node_maps.insert(label, map);
    }

    let mut edge_counts = BTreeMap::new();
    let mut checksums = BTreeMap::new();
    checksums.insert("mapping.json".into(), sha256_hex(mapping_json.as_bytes()));
    for (label, _) in &node_counts {
        checksums.insert(
            format!("keys/{label}"),
            file_sha256(&gdir.join("keys").join(label))?,
        );
    }

    for edge in docs.iter().filter(|d| d["kind"] == "edge") {
        let rel = edge["name"].as_str().unwrap().to_string();
        let view = edge["view"].as_str().unwrap();
        let from_label = edge["from"].as_str().unwrap();
        let to_label = edge["to"].as_str().unwrap();
        let from_key: Vec<String> = strs(&edge["from_key"]);
        let to_key: Vec<String> = strs(&edge["to_key"]);
        let edge_key: Vec<String> = edge
            .get("key")
            .and_then(|v| v.as_array())
            .map(|_| strs(&edge["key"]))
            .unwrap_or_default();
        let mut cols = from_key.clone();
        cols.extend(to_key.clone());
        cols.extend(edge_key.clone());
        let mut stream = stream_view_columns(pool, docs, view, &cols).await?;
        let mut triples = Vec::new();
        let mut ekeys = Vec::new();
        let mut seen_ek = HashSet::new();
        let mut edge_ord = 0u64;
        while let Some(row) = stream.next().await {
            let row = row?;
            let fk = encode_key(&row[..from_key.len()])?;
            let tk = encode_key(&row[from_key.len()..from_key.len() + to_key.len()])?;
            let from_ord = *node_maps
                .get(from_label)
                .and_then(|m| m.get(&fk))
                .ok_or_else(|| IndexerError::Build(format!("dangling from endpoint on {rel}")))?;
            let to_ord = *node_maps
                .get(to_label)
                .and_then(|m| m.get(&tk))
                .ok_or_else(|| IndexerError::Build(format!("dangling to endpoint on {rel}")))?;
            if !edge_key.is_empty() {
                let ek_vals = &row[from_key.len() + to_key.len()..];
                if ek_vals.iter().any(|v| matches!(v, TargetValue::Null)) {
                    return Err(IndexerError::Build(format!("edge {rel} key is NULL")));
                }
                let ek = encode_key(ek_vals)?;
                if !seen_ek.insert(ek.clone()) {
                    return Err(IndexerError::Build(format!("edge {rel} duplicate key")));
                }
                ekeys.push(ek);
            }
            triples.push((from_ord, to_ord, edge_ord));
            edge_ord += 1;
        }
        if !edge_key.is_empty() {
            write_edge_keys(&gdir.join("edges").join(format!("{rel}.keys")), &ekeys)?;
            checksums.insert(
                format!("edges/{rel}.keys"),
                file_sha256(&gdir.join("edges").join(format!("{rel}.keys")))?,
            );
        }
        let n_from = *node_counts.get(from_label).unwrap_or(&0);
        let n_to = *node_counts.get(to_label).unwrap_or(&0);
        let csr = build_csr(n_from, n_to, triples);
        write_csc(&gdir.join(format!("{rel}.csc")), &csr)?;
        checksums.insert(
            format!("{rel}.csc"),
            file_sha256(&gdir.join(format!("{rel}.csc")))?,
        );
        edge_counts.insert(rel, edge_ord);
    }

    let manifest = Manifest {
        format_version: 1,
        generation_id: generation_id.to_string(),
        target: target.to_string(),
        built_at: generation_id.to_string(),
        mapping_hash: mapping_hash.to_string(),
        node_counts: node_counts.clone(),
        edge_counts: edge_counts.clone(),
        file_checksums: checksums,
    };
    write_manifest(&gdir.join("manifest"), &manifest)?;
    File::open(gdir.join("manifest"))
        .and_then(|f| f.sync_all())
        .map_err(io)?;

    Ok(BuildReport {
        generation_id: generation_id.to_string(),
        node_counts,
        edge_counts,
    })
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect()
}

fn io(e: impl std::fmt::Display) -> IndexerError {
    IndexerError::Build(e.to_string())
}
