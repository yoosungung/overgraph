use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::Path;

use crate::error::IndexError;
use crate::layout::{current_path, generation_dir, generations_dir, pin_lock_path, target_dir};

pub fn fsync_dir(path: &Path) -> Result<(), IndexError> {
    let dir = File::open(path).map_err(IndexError::io)?;
    dir.sync_all().map_err(IndexError::io)?;
    Ok(())
}

pub fn atomic_swap_current(
    root: &Path,
    target: &str,
    generation_id: &str,
) -> Result<(), IndexError> {
    let dir = target_dir(root, target);
    fs::create_dir_all(&dir).map_err(IndexError::io)?;
    let tmp = dir.join(format!("current.tmp.{}", std::process::id()));
    {
        let mut f = File::create(&tmp).map_err(IndexError::io)?;
        f.write_all(generation_id.as_bytes())
            .map_err(IndexError::io)?;
        f.sync_all().map_err(IndexError::io)?;
    }
    fs::rename(&tmp, current_path(root, target)).map_err(IndexError::io)?;
    fsync_dir(&dir)?;
    Ok(())
}

pub fn list_generations(root: &Path, target: &str) -> Result<Vec<String>, IndexError> {
    let gens = generations_dir(root, target);
    if !gens.exists() {
        return Ok(Vec::new());
    }
    let mut ids: Vec<String> = fs::read_dir(&gens)
        .map_err(IndexError::io)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort();
    Ok(ids)
}

pub fn read_current(root: &Path, target: &str) -> Result<Option<String>, IndexError> {
    let path = current_path(root, target);
    if !path.exists() {
        return Ok(None);
    }
    let s = fs::read_to_string(path).map_err(IndexError::io)?;
    Ok(Some(s.trim().to_string()))
}

pub fn gc_generations(root: &Path, target: &str, retain: usize) -> Result<Vec<String>, IndexError> {
    let gens = generations_dir(root, target);
    if !gens.exists() {
        return Ok(Vec::new());
    }
    let current = read_current(root, target)?;
    let mut ids: Vec<String> = fs::read_dir(&gens)
        .map_err(IndexError::io)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort();
    let keep_recent: Vec<String> = ids.iter().rev().take(retain.max(1)).cloned().collect();
    let mut deleted = Vec::new();
    for id in ids {
        if current.as_deref() == Some(id.as_str()) || keep_recent.iter().any(|k| k == &id) {
            continue;
        }
        let gdir = generation_dir(root, target, &id);
        if exclusive_pin_busy(&gdir)? {
            continue;
        }
        fs::remove_dir_all(&gdir).map_err(IndexError::io)?;
        deleted.push(id);
    }
    Ok(deleted)
}

fn exclusive_pin_busy(generation_dir: &Path) -> Result<bool, IndexError> {
    let path = pin_lock_path(generation_dir);
    if !path.exists() {
        return Ok(false);
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(IndexError::io)?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        unsafe {
            libc::flock(file.as_raw_fd(), libc::LOCK_UN);
        }
        Ok(false)
    } else {
        Ok(true)
    }
}
