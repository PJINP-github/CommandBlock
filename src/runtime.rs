use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::engine::{self, Shortcuts};
use crate::ipc::{Candidate, IpcError, ServerMessage};

pub const QUERY_TIMEOUT: Duration = Duration::from_millis(500);
pub const CANCELLED: &str = "查询已取消";
pub const TIMED_OUT: &str = "查询超时";

static SIGNALLED: AtomicBool = AtomicBool::new(false);
static STATE_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct Config {
    pub workers: usize,
    pub query_timeout: Duration,
}

type CachedSearch = (Vec<Candidate>, Option<String>);

pub struct AppState {
    pub started: Instant,
    pub config: Config,
    pub index_status: Mutex<String>,
    pub actions: Vec<String>,
    cache: Mutex<HashMap<String, CachedSearch>>,
    pub query_delay: Duration,
    shortcuts: Mutex<Shortcuts>,
    shortcut_stamp: Mutex<Option<engine::FileStamp>>,
}

impl AppState {
    pub fn warm() -> Arc<Self> {
        Self::build(worker_count(), Duration::ZERO)
    }

    pub fn build(workers: usize, query_delay: Duration) -> Arc<Self> {
        let workers = workers.clamp(1, 64);
        let loaded = engine::open_index();
        tracing::info!(
            role = "backend",
            threads = workers,
            index = loaded.status,
            aliases = loaded.shortcuts.alias_count(),
            "warm"
        );
        crate::journal::note("backend", &format!("线程 {workers}"));
        Arc::new(Self {
            started: Instant::now(),
            config: Config {
                workers,
                query_timeout: QUERY_TIMEOUT,
            },
            index_status: Mutex::new(loaded.status.to_string()),
            actions: crate::actions::ids(),
            cache: Mutex::new(HashMap::new()),
            query_delay,
            shortcuts: Mutex::new(loaded.shortcuts),
            shortcut_stamp: Mutex::new(loaded.stamp),
        })
    }

    pub fn shortcuts(&self) -> Shortcuts {
        let stamp = engine::config_stamp();
        let changed = {
            let seen = self
                .shortcut_stamp
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            *seen != stamp
        };
        if changed {
            self.install_index(engine::align_index());
        }
        self.shortcuts
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    fn install_index(&self, loaded: engine::LoadedIndex) {
        *self
            .shortcut_stamp
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = loaded.stamp;
        *self.shortcuts.lock().unwrap_or_else(|err| err.into_inner()) = loaded.shortcuts;
        *self
            .index_status
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = loaded.status.to_string();
    }

    pub fn health(&self, id: u64) -> ServerMessage {
        ServerMessage::Health {
            id,
            version: env!("CARGO_PKG_VERSION").to_string(),
            uptime_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            index_status: self
                .index_status
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .clone(),
            threads: u32::try_from(self.config.workers).unwrap_or(u32::MAX),
        }
    }

    pub fn search_cached(
        &self,
        raw: &str,
        search: impl Fn(&str) -> (Vec<Candidate>, Option<String>),
    ) -> (Vec<Candidate>, Option<String>) {
        let key = raw.trim().to_lowercase();
        if let Some(hit) = self
            .cache
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&key)
            .cloned()
        {
            return hit;
        }
        let found = search(raw);
        self.cache
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(key, found.clone());
        found
    }
}

pub struct Runtime {
    pub state: Arc<AppState>,
    workers: Workers,
    state_path: PathBuf,
}

impl Runtime {
    pub fn start() -> Self {
        let state = AppState::warm();
        let workers = Workers::start(state.config.workers);
        Self {
            state,
            workers,
            state_path: state_path(),
        }
    }

    pub fn submit(&self, job: impl FnOnce() + Send + 'static) -> bool {
        self.workers.submit(job)
    }

    pub fn persist(&self) {
        if let Err(err) = write_state(&self.state_path, &self.state) {
            tracing::warn!(role = "backend", error = %err, "state");
        }
    }

    pub fn shutdown(&self) {
        self.persist();
        self.workers.shutdown();
    }

    #[cfg(test)]
    pub(crate) fn state_file(&self) -> &Path {
        &self.state_path
    }
}

pub fn signalled() -> bool {
    SIGNALLED.load(Ordering::Acquire)
}

pub fn install_signal_handler() {
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(
                handler: Option<unsafe extern "system" fn(u32) -> i32>,
                add: i32,
            ) -> i32;
        }
        unsafe extern "system" fn on_ctrl(_ctrl: u32) -> i32 {
            SIGNALLED.store(true, Ordering::Release);
            1
        }
        // SAFETY: `on_ctrl` only stores an atomic flag. The handler stays for the process lifetime.
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(on_ctrl), 1);
        }
    }
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        unsafe extern "C" fn on_signal(_sig: i32) {
            SIGNALLED.store(true, Ordering::Release);
        }
        // SAFETY: the handler only stores an atomic flag. SIGINT is 2 and SIGTERM is 15.
        unsafe {
            let _ = signal(2, on_signal as usize);
            let _ = signal(15, on_signal as usize);
        }
    }
}

pub fn write_state(path: &Path, state: &AppState) -> Result<(), IpcError> {
    let index_status = state
        .index_status
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    let body = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_ms": u64::try_from(state.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "index_status": index_status,
        "threads": state.config.workers,
        "actions": state.actions.len(),
    });
    let bytes = serde_json::to_vec(&body).map_err(|err| IpcError::Protocol(err.to_string()))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(IpcError::from)?;
    }
    std::fs::write(path, bytes).map_err(IpcError::from)
}

fn state_path() -> PathBuf {
    let seq = STATE_SEQ.fetch_add(1, Ordering::Relaxed);
    crate::paths::temp_dir().join(format!("state-{}-{seq}.json", std::process::id()))
}

/// `CB_WORKERS` wins when it is 1..=64. Otherwise each backend uses the yaml budget.
fn worker_count() -> usize {
    if let Ok(raw) = std::env::var("CB_WORKERS")
        && let Ok(count) = raw.trim().parse::<usize>()
        && (1..=64).contains(&count)
    {
        return count;
    }
    crate::engine::backend_threads()
}

type Job = Box<dyn FnOnce() + Send>;

struct Queue {
    jobs: VecDeque<Job>,
    stop: bool,
}

struct Workers {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Workers {
    fn start(count: usize) -> Self {
        let shared = Arc::new((
            Mutex::new(Queue {
                jobs: VecDeque::new(),
                stop: false,
            }),
            Condvar::new(),
        ));
        let mut threads = Vec::with_capacity(count);
        for _ in 0..count {
            let shared = Arc::clone(&shared);
            threads.push(std::thread::spawn(move || worker_loop(shared)));
        }
        Self {
            queue: shared,
            threads: Mutex::new(threads),
        }
    }

    fn submit(&self, job: impl FnOnce() + Send + 'static) -> bool {
        let (lock, cv) = &*self.queue;
        let mut queue = lock.lock().unwrap_or_else(|err| err.into_inner());
        if queue.stop {
            return false;
        }
        queue.jobs.push_back(Box::new(job));
        cv.notify_one();
        true
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.threads
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .len()
    }

    fn shutdown(&self) {
        let (lock, cv) = &*self.queue;
        let mut queue = lock.lock().unwrap_or_else(|err| err.into_inner());
        queue.stop = true;
        queue.jobs.clear();
        drop(queue);
        cv.notify_all();
        let threads =
            std::mem::take(&mut *self.threads.lock().unwrap_or_else(|err| err.into_inner()));
        for thread in threads {
            let _ = thread.join();
        }
    }
}

fn worker_loop(shared: Arc<(Mutex<Queue>, Condvar)>) {
    let (lock, cv) = &*shared;
    loop {
        let mut queue = lock.lock().unwrap_or_else(|err| err.into_inner());
        let job = loop {
            if let Some(job) = queue.jobs.pop_front() {
                break job;
            }
            if queue.stop {
                return;
            }
            queue = cv.wait(queue).unwrap_or_else(|err| err.into_inner());
        };
        drop(queue);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_size_stays_fixed_under_load() {
        let workers = Workers::start(2);
        let current = Arc::new(AtomicU64::new(0));
        let peak = Arc::new(AtomicU64::new(0));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        for _ in 0..8 {
            let current = Arc::clone(&current);
            let peak = Arc::clone(&peak);
            let done_tx = done_tx.clone();
            assert!(workers.submit(move || {
                let now = current.fetch_add(1, Ordering::AcqRel) + 1;
                peak.fetch_max(now, Ordering::AcqRel);
                std::thread::sleep(Duration::from_millis(40));
                current.fetch_sub(1, Ordering::AcqRel);
                let _ = done_tx.send(());
            }));
        }
        drop(done_tx);
        let started = Instant::now();
        for _ in 0..8 {
            done_rx.recv_timeout(Duration::from_secs(2)).expect("job");
        }
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "jobs ran serially"
        );
        assert!(peak.load(Ordering::Acquire) <= 2);
        assert_eq!(workers.len(), 2);
        workers.shutdown();
        assert_eq!(workers.len(), 0);
    }

    #[test]
    fn mock_queries_sustain_100_per_second() {
        let workers = Workers::start(4);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let started = Instant::now();
        for index in 0..100 {
            let done_tx = done_tx.clone();
            assert!(workers.submit(move || {
                let _ = index;
                let _ = done_tx.send(());
            }));
        }
        drop(done_tx);
        for _ in 0..100 {
            done_rx.recv_timeout(Duration::from_secs(1)).expect("query");
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(workers.len(), 4);
        workers.shutdown();
        assert_eq!(workers.len(), 0);
    }

    #[test]
    fn shutdown_writes_state_without_growing_the_pool() {
        let state = AppState::build(2, Duration::ZERO);
        let path = std::env::temp_dir().join(format!(
            "command-block-state-test-{}-{}.json",
            std::process::id(),
            STATE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        write_state(&path, &state).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        let status = state
            .index_status
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
        assert!(
            matches!(status.as_str(), "cache" | "ready" | "empty"),
            "{status}"
        );
        assert!(text.contains(&status), "{text}");
        assert!(text.contains("\"threads\":2"), "{text}");
        assert!(text.contains("\"actions\":5"), "{text}");
        let _ = std::fs::remove_file(path);
        assert_eq!(state.config.workers, 2);
    }

    #[test]
    fn search_cache_survives_an_index_align() {
        let state = AppState::build(1, Duration::ZERO);
        let hit = (
            vec![crate::ipc::Candidate {
                id: "1".to_string(),
                title: "记事本".to_string(),
                subtitle: None,
                domain: crate::ipc::DomainKind::File,
                action_hint: None,
                score: 1.0,
            }],
            Some("hit".to_string()),
        );
        let first = state.search_cached("记事", |_| hit.clone());
        state.install_index(engine::align_index());
        let second = state.search_cached("记事", |_| panic!("search cache was cleared"));
        assert_eq!(second, first);
    }

    #[test]
    fn state_file_goes_to_data_temp() {
        let path = state_path();
        assert_eq!(path.parent(), Some(crate::paths::temp_dir().as_path()));
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("json"));
    }
}
