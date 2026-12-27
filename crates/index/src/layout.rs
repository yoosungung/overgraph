use std::path::{Path, PathBuf};

pub fn target_dir(root: &Path, target: &str) -> PathBuf {
    root.join(target)
}

pub fn generations_dir(root: &Path, target: &str) -> PathBuf {
    target_dir(root, target).join("generations")
}

pub fn generation_dir(root: &Path, target: &str, generation_id: &str) -> PathBuf {
    generations_dir(root, target).join(generation_id)
}

pub fn current_path(root: &Path, target: &str) -> PathBuf {
    target_dir(root, target).join("current")
}

pub fn build_lock_path(root: &Path, target: &str) -> PathBuf {
    target_dir(root, target).join(".build.lock")
}

pub fn pin_lock_path(generation_dir: &Path) -> PathBuf {
    generation_dir.join(".pin.lock")
}
