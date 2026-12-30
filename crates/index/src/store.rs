use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::IndexError;
use crate::loader::{pin_generation_with, PinnedGeneration};
use crate::publish::read_current;

#[derive(Clone)]
pub struct GenerationStore {
    root: PathBuf,
    eager_reverse: bool,
    cache: Arc<Mutex<HashMap<String, Arc<PinnedGeneration>>>>,
}

impl GenerationStore {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            eager_reverse: false,
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_eager_reverse(mut self, eager: bool) -> Self {
        self.eager_reverse = eager;
        self
    }

    pub fn pin(&self, target: &str) -> Result<Arc<PinnedGeneration>, IndexError> {
        let current = read_current(&self.root, target)?
            .ok_or_else(|| IndexError::validation(format!("no current generation for {target}")))?;
        {
            let cache = self.cache.lock().expect("generation cache");
            if let Some(pinned) = cache.get(target) {
                if pinned.generation_id == current {
                    return Ok(Arc::clone(pinned));
                }
            }
        }
        let pinned = pin_generation_with(&self.root, target, &current, self.eager_reverse)?;
        let mut cache = self.cache.lock().expect("generation cache");
        cache.insert(target.to_string(), Arc::clone(&pinned));
        Ok(pinned)
    }
}
