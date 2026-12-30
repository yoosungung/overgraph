use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use crate::error::IndexError;
use crate::key_codec::CanonicalKey;

const KEY_MAGIC: &[u8; 8] = b"OGKEY001";
const EDGE_MAGIC: &[u8; 8] = b"OGEKY001";

#[derive(Debug, Clone)]
pub struct KeyTable {
    keys: Vec<CanonicalKey>,
}

impl KeyTable {
    pub fn from_sorted(keys: Vec<CanonicalKey>) -> Self {
        Self { keys }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn ordinal(&self, key: &[u8]) -> Option<u32> {
        self.keys
            .binary_search_by(|k| k.as_slice().cmp(key))
            .ok()
            .map(|i| i as u32)
    }

    pub fn key(&self, ordinal: u32) -> Option<&[u8]> {
        self.keys.get(ordinal as usize).map(|k| k.as_slice())
    }

    pub fn memory_bytes(&self) -> u64 {
        let payload: usize = self.keys.iter().map(|k| k.len()).sum();
        (payload + self.keys.len() * std::mem::size_of::<Vec<u8>>()) as u64
    }
}

pub fn write_key_table(path: &Path, table: &KeyTable) -> Result<(), IndexError> {
    write_prefixed(path, KEY_MAGIC, &table.keys)
}

pub fn read_key_table(path: &Path) -> Result<KeyTable, IndexError> {
    Ok(KeyTable {
        keys: read_prefixed(path, KEY_MAGIC)?,
    })
}

pub fn write_edge_keys(path: &Path, keys: &[CanonicalKey]) -> Result<(), IndexError> {
    write_prefixed(path, EDGE_MAGIC, keys)
}

pub fn read_edge_keys(path: &Path) -> Result<Vec<CanonicalKey>, IndexError> {
    read_prefixed(path, EDGE_MAGIC)
}

fn write_prefixed(path: &Path, magic: &[u8; 8], keys: &[CanonicalKey]) -> Result<(), IndexError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(IndexError::io)?;
    }
    let mut data = Vec::new();
    let mut offsets = Vec::with_capacity(keys.len() + 1);
    offsets.push(0u64);
    for k in keys {
        data.extend_from_slice(k);
        offsets.push(data.len() as u64);
    }
    let mut f = File::create(path).map_err(IndexError::io)?;
    f.write_all(magic).map_err(IndexError::io)?;
    f.write_all(&1u32.to_le_bytes()).map_err(IndexError::io)?;
    f.write_all(&(keys.len() as u32).to_le_bytes())
        .map_err(IndexError::io)?;
    f.write_all(&(data.len() as u64).to_le_bytes())
        .map_err(IndexError::io)?;
    for off in offsets {
        f.write_all(&off.to_le_bytes()).map_err(IndexError::io)?;
    }
    f.write_all(&data).map_err(IndexError::io)?;
    f.sync_all().map_err(IndexError::io)?;
    Ok(())
}

fn read_prefixed(path: &Path, magic: &[u8; 8]) -> Result<Vec<CanonicalKey>, IndexError> {
    let mut f = File::open(path).map_err(IndexError::io)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).map_err(IndexError::io)?;
    if buf.len() < 24 || &buf[..8] != magic {
        return Err(IndexError::Corrupt(format!("{} magic", path.display())));
    }
    let count = u32::from_le_bytes(buf[12..16].try_into().unwrap()) as usize;
    let data_len = u64::from_le_bytes(buf[16..24].try_into().unwrap()) as usize;
    let offsets_bytes = (count + 1) * 8;
    if buf.len() < 24 + offsets_bytes + data_len {
        return Err(IndexError::Corrupt("truncated key table".into()));
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let start = 24 + i * 8;
        offsets.push(u64::from_le_bytes(buf[start..start + 8].try_into().unwrap()) as usize);
    }
    let data = &buf[24 + offsets_bytes..24 + offsets_bytes + data_len];
    let mut keys = Vec::with_capacity(count);
    for i in 0..count {
        keys.push(data[offsets[i]..offsets[i + 1]].to_vec());
    }
    Ok(keys)
}
