use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use overgraph_index::GenerationStore;
use overgraph_mapping::CatalogStore;
use overgraph_target::TargetPool;
use std::sync::Mutex;

const BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

#[derive(Clone)]
pub struct OpsState {
    pub catalog: CatalogStore,
    pub pools: Arc<Vec<(String, TargetPool)>>,
    pub generations: GenerationStore,
    pub ready_targets: Arc<Vec<String>>,
    pub ready: Arc<AtomicBool>,
    pub shutting_down: Arc<AtomicBool>,
    pub metrics: Arc<Metrics>,
}

pub struct Metrics {
    queries_total: AtomicU64,
    query_errors_total: AtomicU64,
    in_flight: AtomicU64,
    duration_sum_ns: AtomicU64,
    duration_count: AtomicU64,
    buckets: Mutex<Vec<u64>>,
    index_memory_bytes: AtomicU64,
    generation_age_seconds: AtomicU64,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            queries_total: AtomicU64::new(0),
            query_errors_total: AtomicU64::new(0),
            in_flight: AtomicU64::new(0),
            duration_sum_ns: AtomicU64::new(0),
            duration_count: AtomicU64::new(0),
            buckets: Mutex::new(vec![0; BUCKETS.len()]),
            index_memory_bytes: AtomicU64::new(0),
            generation_age_seconds: AtomicU64::new(0),
        }
    }

    pub fn in_flight(&self) -> u64 {
        self.in_flight.load(Ordering::Relaxed)
    }

    pub fn begin_query(&self) {
        self.in_flight.fetch_add(1, Ordering::Relaxed);
    }

    pub fn end_query(&self, seconds: f64, ok: bool) {
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
        self.queries_total.fetch_add(1, Ordering::Relaxed);
        if !ok {
            self.query_errors_total.fetch_add(1, Ordering::Relaxed);
        }
        self.duration_count.fetch_add(1, Ordering::Relaxed);
        self.duration_sum_ns
            .fetch_add((seconds * 1_000_000_000.0) as u64, Ordering::Relaxed);
        if let Ok(mut buckets) = self.buckets.lock() {
            for (i, bound) in BUCKETS.iter().enumerate() {
                if seconds <= *bound {
                    buckets[i] += 1;
                }
            }
        }
    }

    pub fn set_index(&self, memory: u64, age: u64) {
        self.index_memory_bytes.store(memory, Ordering::Relaxed);
        self.generation_age_seconds.store(age, Ordering::Relaxed);
    }

    pub async fn render(&self, ready: bool) -> String {
        let buckets = self.buckets.lock().expect("metrics").clone();
        let count = self.duration_count.load(Ordering::Relaxed);
        let sum = self.duration_sum_ns.load(Ordering::Relaxed) as f64 / 1_000_000_000.0;
        let mut out = String::new();
        out.push_str("# HELP index_memory_bytes Loaded generation index memory.\n");
        out.push_str("# TYPE index_memory_bytes gauge\n");
        out.push_str(&format!(
            "index_memory_bytes {}\n",
            self.index_memory_bytes.load(Ordering::Relaxed)
        ));
        out.push_str("# HELP generation_age_seconds Age of the current generation.\n");
        out.push_str("# TYPE generation_age_seconds gauge\n");
        out.push_str(&format!(
            "generation_age_seconds {}\n",
            self.generation_age_seconds.load(Ordering::Relaxed)
        ));
        out.push_str("# HELP overgraph_ready 1 if /readyz would succeed.\n");
        out.push_str("# TYPE overgraph_ready gauge\n");
        out.push_str(&format!("overgraph_ready {}\n", u8::from(ready)));
        out.push_str("# HELP overgraph_queries_in_flight Queries currently executing.\n");
        out.push_str("# TYPE overgraph_queries_in_flight gauge\n");
        out.push_str(&format!(
            "overgraph_queries_in_flight {}\n",
            self.in_flight.load(Ordering::Relaxed)
        ));
        out.push_str("# HELP overgraph_queries_total Completed queries.\n");
        out.push_str("# TYPE overgraph_queries_total counter\n");
        out.push_str(&format!(
            "overgraph_queries_total {}\n",
            self.queries_total.load(Ordering::Relaxed)
        ));
        out.push_str("# HELP overgraph_query_errors_total Failed queries.\n");
        out.push_str("# TYPE overgraph_query_errors_total counter\n");
        out.push_str(&format!(
            "overgraph_query_errors_total {}\n",
            self.query_errors_total.load(Ordering::Relaxed)
        ));
        out.push_str("# HELP overgraph_query_duration_seconds Query duration histogram.\n");
        out.push_str("# TYPE overgraph_query_duration_seconds histogram\n");
        for (i, bound) in BUCKETS.iter().enumerate() {
            out.push_str(&format!(
                "overgraph_query_duration_seconds_bucket{{le=\"{bound}\"}} {}\n",
                buckets[i]
            ));
        }
        out.push_str(&format!(
            "overgraph_query_duration_seconds_bucket{{le=\"+Inf\"}} {count}\n"
        ));
        out.push_str(&format!("overgraph_query_duration_seconds_sum {sum}\n"));
        out.push_str(&format!("overgraph_query_duration_seconds_count {count}\n"));
        out
    }
}

impl OpsState {
    pub async fn refresh_ready(&self) {
        if self.shutting_down.load(Ordering::Relaxed) {
            self.ready.store(false, Ordering::Relaxed);
            return;
        }
        let ok = self.check().await;
        self.ready.store(ok, Ordering::Relaxed);
    }

    async fn check(&self) -> bool {
        if self.catalog.list_all().await.is_err() {
            return false;
        }
        let mut memory = 0u64;
        let mut age = 0u64;
        for id in self.ready_targets.iter() {
            let Some((_, pool)) = self.pools.iter().find(|(t, _)| t == id) else {
                return false;
            };
            if pool.ping().await.is_err() {
                return false;
            }
            let store = self.generations.clone();
            let target = id.clone();
            match tokio::task::spawn_blocking(move || store.pin(&target)).await {
                Ok(Ok(pinned)) => {
                    memory = memory.saturating_add(pinned.memory_bytes());
                    age = age.max(pinned.age_seconds());
                }
                _ => return false,
            }
        }
        self.metrics.set_index(memory, age);
        true
    }

    pub fn spawn_refresh(self: &Arc<Self>) {
        let ops = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                ops.refresh_ready().await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        });
    }
}
