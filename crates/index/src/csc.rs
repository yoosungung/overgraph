use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;

use crate::error::IndexError;

const CSC_MAGIC: &[u8; 8] = b"OGCSC001";

#[derive(Debug, Clone)]
pub struct CompactCsr {
    pub n_from: u32,
    pub n_to: u32,
    pub pointers: Vec<u64>,
    pub dst_ordinals: Vec<u32>,
    pub edge_ordinals: Vec<u64>,
}

impl CompactCsr {
    pub fn memory_bytes(&self) -> u64 {
        (self.pointers.len() * 8 + self.dst_ordinals.len() * 4 + self.edge_ordinals.len() * 8)
            as u64
    }

    pub fn neighbors(&self, src: u32) -> &[(u32, u64)] {
        // reconstructed on demand by EdgeIndex helpers
        let _ = src;
        &[]
    }

    pub fn expand(&self, src: u32) -> Vec<(u32, u64)> {
        if src as usize + 1 >= self.pointers.len() {
            return Vec::new();
        }
        let start = self.pointers[src as usize] as usize;
        let end = self.pointers[src as usize + 1] as usize;
        (start..end)
            .map(|i| (self.dst_ordinals[i], self.edge_ordinals[i]))
            .collect()
    }
}

pub fn build_csr(n_from: u32, n_to: u32, mut edges: Vec<(u32, u32, u64)>) -> CompactCsr {
    edges.sort_by_key(|(f, t, e)| (*f, *t, *e));
    let mut pointers = vec![0u64; n_from as usize + 1];
    for (f, _, _) in &edges {
        if (*f as usize) < n_from as usize {
            pointers[*f as usize + 1] += 1;
        }
    }
    for i in 1..pointers.len() {
        pointers[i] += pointers[i - 1];
    }
    CompactCsr {
        n_from,
        n_to,
        pointers,
        dst_ordinals: edges.iter().map(|(_, t, _)| *t).collect(),
        edge_ordinals: edges.iter().map(|(_, _, e)| *e).collect(),
    }
}

pub fn write_csc(path: &Path, csr: &CompactCsr) -> Result<(), IndexError> {
    let mut f = File::create(path).map_err(IndexError::io)?;
    f.write_all(CSC_MAGIC).map_err(IndexError::io)?;
    f.write_all(&1u32.to_le_bytes()).map_err(IndexError::io)?;
    f.write_all(&csr.n_from.to_le_bytes())
        .map_err(IndexError::io)?;
    f.write_all(&csr.n_to.to_le_bytes())
        .map_err(IndexError::io)?;
    f.write_all(&(csr.dst_ordinals.len() as u64).to_le_bytes())
        .map_err(IndexError::io)?;
    for p in &csr.pointers {
        f.write_all(&p.to_le_bytes()).map_err(IndexError::io)?;
    }
    for d in &csr.dst_ordinals {
        f.write_all(&d.to_le_bytes()).map_err(IndexError::io)?;
    }
    for e in &csr.edge_ordinals {
        f.write_all(&e.to_le_bytes()).map_err(IndexError::io)?;
    }
    f.sync_all().map_err(IndexError::io)?;
    Ok(())
}

pub fn read_csc(path: &Path) -> Result<CompactCsr, IndexError> {
    let mut f = File::open(path).map_err(IndexError::io)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).map_err(IndexError::io)?;
    if buf.len() < 28 || &buf[..8] != CSC_MAGIC {
        return Err(IndexError::Corrupt(format!("{} csc magic", path.display())));
    }
    let n_from = u32::from_le_bytes(buf[12..16].try_into().unwrap());
    let n_to = u32::from_le_bytes(buf[16..20].try_into().unwrap());
    let n_edges = u64::from_le_bytes(buf[20..28].try_into().unwrap()) as usize;
    let mut off = 28;
    let mut pointers = Vec::with_capacity(n_from as usize + 1);
    for _ in 0..=n_from {
        pointers.push(u64::from_le_bytes(buf[off..off + 8].try_into().unwrap()));
        off += 8;
    }
    let mut dst_ordinals = Vec::with_capacity(n_edges);
    for _ in 0..n_edges {
        dst_ordinals.push(u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()));
        off += 4;
    }
    let mut edge_ordinals = Vec::with_capacity(n_edges);
    for _ in 0..n_edges {
        edge_ordinals.push(u64::from_le_bytes(buf[off..off + 8].try_into().unwrap()));
        off += 8;
    }
    Ok(CompactCsr {
        n_from,
        n_to,
        pointers,
        dst_ordinals,
        edge_ordinals,
    })
}

pub struct EdgeIndex {
    pub rel_type: String,
    pub forward: CompactCsr,
    reverse: OnceLock<CompactCsr>,
}

impl EdgeIndex {
    pub fn new(rel_type: String, forward: CompactCsr) -> Self {
        Self {
            rel_type,
            forward,
            reverse: OnceLock::new(),
        }
    }

    pub fn reverse(&self) -> &CompactCsr {
        self.reverse.get_or_init(|| transpose(&self.forward))
    }

    pub fn memory_bytes(&self) -> u64 {
        let mut n = self.forward.memory_bytes();
        if let Some(rev) = self.reverse.get() {
            n += rev.memory_bytes();
        }
        n
    }
}

fn transpose(fwd: &CompactCsr) -> CompactCsr {
    let mut edges = Vec::new();
    for src in 0..fwd.n_from {
        for (dst, e) in fwd.expand(src) {
            edges.push((dst, src, e));
        }
    }
    build_csr(fwd.n_to, fwd.n_from, edges)
}
