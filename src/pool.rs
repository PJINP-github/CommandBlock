use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use interprocess::local_socket::Stream;

use crate::ipc::{self, ClientMessage, IpcError, SOCKET_NAME, ServerMessage};
use crate::journal;

pub const POOL_SIZE: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
struct ExeStamp {
    modified: SystemTime,
    len: u64,
}

struct Slot {
    socket: String,
    child: Child,
    stream: Option<Stream>,
    stamp: ExeStamp,
    copy: PathBuf,
    registry: PathBuf,
    draining: bool,
    busy: bool,
    alive: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PoolStatus {
    pub ready: usize,
    pub version: String,
    pub threads: u32,
}

pub struct Pool {
    source: PathBuf,
    seen: ExeStamp,
    cursor: usize,
    slots: Vec<Slot>,
    version: String,
    threads: u32,
    probes: u8,
}

struct WorkerView {
    current: bool,
    draining: bool,
    busy: bool,
    alive: bool,
}

enum Step {
    Spawn,
    Drain(usize),
    Stop(usize),
}

impl Pool {
    pub fn start() -> Result<Self, IpcError> {
        reap_orphans();
        Self::start_with(backend_source()?)
    }

    pub fn start_with(source: PathBuf) -> Result<Self, IpcError> {
        let seen = read_stamp(&source)?;
        let mut pool = Self {
            source,
            seen,
            cursor: 0,
            slots: Vec::new(),
            version: String::new(),
            threads: 0,
            probes: 0,
        };
        pool.reconcile();
        if pool.is_usable() {
            tracing::info!(role = "frontend", backends = POOL_SIZE, "pool");
            journal::note("frontend", &format!("池 {POOL_SIZE}"));
            Ok(pool)
        } else {
            Err(IpcError::Disconnected)
        }
    }

    pub fn maintain(&mut self) {
        self.reconcile();
    }

    pub fn is_usable(&mut self) -> bool {
        self.slots.iter_mut().any(Slot::usable)
    }

    pub fn status(&mut self) -> PoolStatus {
        probe_version(self);
        let mut ready = 0;
        for slot in &mut self.slots {
            if slot.refresh() {
                ready += 1;
            }
        }
        PoolStatus {
            ready,
            version: self.version.clone(),
            threads: self.threads,
        }
    }

    pub fn query(&mut self, id: u64, raw: &str, cursor: usize) -> Result<ServerMessage, IpcError> {
        self.dispatch(ClientMessage::Query {
            id,
            raw: raw.to_string(),
            cursor,
            tab_complete: false,
        })
    }

    pub fn execute(&mut self, id: u64, raw: &str) -> Result<ServerMessage, IpcError> {
        self.dispatch(ClientMessage::Execute {
            id,
            candidate_id: raw.to_string(),
        })
    }

    fn dispatch(&mut self, message: ClientMessage) -> Result<ServerMessage, IpcError> {
        self.reconcile();
        let mut last = IpcError::Disconnected;
        let tries = self.slots.len().max(1);
        for _ in 0..tries {
            let Some(index) = self.pick() else {
                break;
            };
            self.slots[index].busy = true;
            let result = self.exchange(index, &message);
            if let Some(slot) = self.slots.get_mut(index) {
                slot.busy = false;
            }
            match result {
                Ok(reply) => {
                    self.reconcile();
                    return Ok(reply);
                }
                Err(err) => {
                    if let Some(slot) = self.slots.get_mut(index) {
                        slot.stream = None;
                    }
                    last = err;
                }
            }
        }
        self.reconcile();
        Err(last)
    }

    fn reconcile(&mut self) {
        let Ok(latest) = read_stamp(&self.source) else {
            return;
        };
        if latest != self.seen {
            tracing::info!(role = "frontend", "backend exe changed");
            journal::note("frontend", "后端更新");
            self.seen = latest;
            self.version.clear();
            self.threads = 0;
            self.probes = 0;
        }
        for _ in 0..(POOL_SIZE + 2) {
            self.drop_dead();
            let views = self.views();
            let steps = plan(&views, POOL_SIZE);
            if steps.is_empty() {
                return;
            }
            let mut changed = false;
            for step in &steps {
                if let Step::Drain(index) = step
                    && let Some(slot) = self.slots.get_mut(*index)
                    && !slot.draining
                {
                    slot.draining = true;
                    changed = true;
                }
            }
            let mut stops: Vec<usize> = steps
                .iter()
                .filter_map(|step| match step {
                    Step::Stop(index) => Some(*index),
                    _ => None,
                })
                .collect();
            stops.sort_unstable_by(|left, right| right.cmp(left));
            if !stops.is_empty() {
                changed = true;
            }
            for index in stops {
                self.stop_slot(index);
            }
            for step in &steps {
                if matches!(step, Step::Spawn) {
                    changed = true;
                    if self.spawn_one(latest).is_err() {
                        return;
                    }
                }
            }
            if !changed {
                return;
            }
        }
    }

    fn views(&mut self) -> Vec<WorkerView> {
        let latest = self.seen;
        self.slots
            .iter_mut()
            .map(|slot| WorkerView {
                current: slot.stamp == latest,
                draining: slot.draining,
                busy: slot.busy,
                alive: slot.refresh(),
            })
            .collect()
    }

    fn pick(&mut self) -> Option<usize> {
        if let Some(index) = self.pick_from(false) {
            return Some(index);
        }
        self.pick_from(true)
    }

    fn pick_from(&mut self, allow_draining: bool) -> Option<usize> {
        let count = self.slots.len();
        for offset in 0..count {
            let index = (self.cursor + offset) % count;
            let ready = {
                let slot = &mut self.slots[index];
                slot.usable() && (allow_draining || !slot.draining)
            };
            if ready {
                self.cursor = index + 1;
                return Some(index);
            }
        }
        None
    }

    fn exchange(
        &mut self,
        index: usize,
        message: &ClientMessage,
    ) -> Result<ServerMessage, IpcError> {
        if self.slots[index].stream.is_none() {
            let socket = self.slots[index].socket.clone();
            self.slots[index].stream = Some(connect_backoff(&socket)?);
        }
        let stream = self.slots[index]
            .stream
            .as_mut()
            .ok_or(IpcError::Disconnected)?;
        let timeout = if matches!(message, ClientMessage::Execute { .. }) {
            ipc::EXECUTE_TIMEOUT
        } else {
            ipc::RESPONSE_TIMEOUT
        };
        ipc::roundtrip(stream, message, timeout)
    }

    fn spawn_one(&mut self, stamp: ExeStamp) -> Result<(), IpcError> {
        let seq = next_id();
        let socket = format!("{SOCKET_NAME}-{}-{seq}", std::process::id());
        let copy = copy_backend(&self.source, seq)?;
        let child = match spawn_process(&copy, &socket) {
            Ok(child) => child,
            Err(err) => {
                let _ = std::fs::remove_file(&copy);
                return Err(err);
            }
        };
        let registry = write_registry(child.id(), &socket, &copy);
        match connect_backoff(&socket) {
            Ok(stream) => {
                tracing::info!(role = "frontend", pid = child.id(), "backend ready");
                journal::note("frontend", "后端就绪");
                self.slots.push(Slot {
                    socket,
                    child,
                    stream: Some(stream),
                    stamp,
                    copy,
                    registry,
                    draining: false,
                    busy: false,
                    alive: true,
                });
                Ok(())
            }
            Err(err) => {
                let mut slot = Slot {
                    socket,
                    child,
                    stream: None,
                    stamp,
                    copy,
                    registry,
                    draining: true,
                    busy: false,
                    alive: true,
                };
                finish_child(&mut slot.child);
                forget_files(&slot);
                Err(err)
            }
        }
    }

    fn drop_dead(&mut self) {
        let mut index = 0;
        while index < self.slots.len() {
            if self.slots[index].refresh() {
                index += 1;
            } else {
                let slot = self.slots.remove(index);
                forget_files(&slot);
            }
        }
    }

    fn stop_slot(&mut self, index: usize) {
        if index >= self.slots.len() {
            return;
        }
        let mut slot = self.slots.remove(index);
        tracing::info!(role = "frontend", pid = slot.child.id(), "drain backend");
        if let Some(mut stream) = slot.stream.take() {
            let _ = ipc::roundtrip(
                &mut stream,
                &ClientMessage::Shutdown { id: 0 },
                Duration::from_millis(300),
            );
        }
        finish_child(&mut slot.child);
        forget_files(&slot);
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        while !self.slots.is_empty() {
            self.stop_slot(0);
        }
    }
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn plan(workers: &[WorkerView], target: usize) -> Vec<Step> {
    let current_alive = workers
        .iter()
        .filter(|worker| worker.alive && worker.current)
        .count();
    let mut steps = Vec::new();
    for _ in current_alive..target {
        steps.push(Step::Spawn);
    }
    let current_serving = workers
        .iter()
        .filter(|worker| worker.alive && worker.current && !worker.draining)
        .count();
    if current_serving > 0 {
        for (index, worker) in workers.iter().enumerate() {
            if worker.alive && !worker.current && !worker.draining {
                steps.push(Step::Drain(index));
            }
        }
    }
    for (index, worker) in workers.iter().enumerate() {
        if worker.alive && worker.draining && !worker.busy {
            steps.push(Step::Stop(index));
        }
    }
    steps
}

fn backend_source() -> Result<PathBuf, IpcError> {
    let current = std::env::current_exe().map_err(IpcError::from)?;
    let name = if cfg!(windows) {
        "cb-backend.exe"
    } else {
        "cb-backend"
    };
    let mut dirs = Vec::new();
    if let Some(dir) = current.parent() {
        dirs.push(dir.to_path_buf());
        if let Some(parent) = dir.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(IpcError::Io(std::io::Error::other(
        "找不到 cb-backend，先执行 cargo build --bin cb-backend",
    )))
}

fn read_stamp(path: &Path) -> Result<ExeStamp, IpcError> {
    let meta = std::fs::metadata(path).map_err(IpcError::from)?;
    Ok(ExeStamp {
        modified: meta.modified().map_err(IpcError::from)?,
        len: meta.len(),
    })
}

fn probe_version(pool: &mut Pool) {
    if !pool.version.is_empty() || pool.probes >= 5 {
        return;
    }
    let Some(index) = pool
        .slots
        .iter()
        .position(|slot| !slot.draining && !slot.busy && slot.alive && slot.stream.is_some())
    else {
        return;
    };
    pool.probes += 1;
    pool.slots[index].busy = true;
    let result = pool.exchange(index, &ClientMessage::Health { id: 0 });
    if let Some(slot) = pool.slots.get_mut(index) {
        slot.busy = false;
    }
    match result {
        Ok(ServerMessage::Health {
            version, threads, ..
        }) => {
            pool.version = version;
            pool.threads = threads;
        }
        Err(_) => {
            if let Some(slot) = pool.slots.get_mut(index) {
                slot.stream = None;
            }
        }
        Ok(_) => {}
    }
}

fn copy_backend(source: &Path, seq: u64) -> Result<PathBuf, IpcError> {
    let dir = crate::paths::temp_dir().join("bin");
    std::fs::create_dir_all(&dir).map_err(IpcError::from)?;
    let dest = dir.join(format!(
        "cb-backend-{}-{seq}{}",
        std::process::id(),
        if cfg!(windows) { ".exe" } else { "" }
    ));
    std::fs::copy(source, &dest).map_err(IpcError::from)?;
    Ok(dest)
}

fn spawn_process(exe: &Path, socket: &str) -> Result<Child, IpcError> {
    let mut command = Command::new(exe);
    command.arg("--socket").arg(socket).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0000_0200);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn().map_err(IpcError::from)
}

fn connect_backoff(name: &str) -> Result<Stream, IpcError> {
    let mut last = IpcError::Disconnected;
    for delay_ms in [0, 50, 100, 200, 400, 800] {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        match ipc::connect(name) {
            Ok(stream) => return Ok(stream),
            Err(err) => last = err,
        }
    }
    Err(last)
}

fn worker_dir() -> PathBuf {
    crate::paths::temp_dir().join("workers")
}

fn write_registry(pid: u32, socket: &str, copy: &Path) -> PathBuf {
    let dir = worker_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(pid.to_string());
    let body = format!("{}\n{socket}\n{}\n", std::process::id(), copy.display());
    let _ = std::fs::write(&path, body);
    path
}

fn forget_files(slot: &Slot) {
    let _ = std::fs::remove_file(&slot.registry);
    let _ = std::fs::remove_file(&slot.copy);
}

fn finish_child(child: &mut Child) {
    for _ in 0..10 {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn reap_orphans() {
    let Ok(entries) = std::fs::read_dir(worker_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let mut lines = text.lines();
        let Some(owner) = lines.next().and_then(|line| line.parse::<u32>().ok()) else {
            continue;
        };
        if pid_alive(owner) {
            continue;
        }
        let socket = lines.next().unwrap_or("").to_string();
        let copy = lines.next().unwrap_or("");
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid_alive(pid) && !socket.is_empty() {
            if let Ok(mut stream) = ipc::connect(&socket) {
                let _ = ipc::roundtrip(
                    &mut stream,
                    &ClientMessage::Shutdown { id: 0 },
                    Duration::from_millis(200),
                );
            }
            let deadline = std::time::Instant::now() + Duration::from_millis(400);
            while pid_alive(pid) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if pid_alive(pid) {
                force_kill(pid);
            }
        }
        let _ = std::fs::remove_file(entry.path());
        if !copy.is_empty() {
            let _ = std::fs::remove_file(copy);
        }
    }
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use std::ffi::c_void;

    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: a null result means the pid is gone or inaccessible. The access
    // mask only queries the exit code.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut code = 0u32;
    // SAFETY: `handle` came from OpenProcess and `code` is a live local.
    let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
    // SAFETY: `handle` is still open and is not used after this close.
    unsafe { CloseHandle(handle) };
    ok != 0 && code == STILL_ACTIVE
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn force_kill(pid: u32) {
    use std::os::windows::process::CommandExt;
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

#[cfg(unix)]
fn force_kill(pid: u32) {
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

impl Slot {
    fn refresh(&mut self) -> bool {
        if !self.alive {
            return false;
        }
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) | Err(_) => {
                self.alive = false;
                self.stream = None;
                false
            }
        }
    }

    fn usable(&mut self) -> bool {
        self.refresh() && self.stream.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::ServerMessage;

    fn worker(current: bool, draining: bool, busy: bool) -> WorkerView {
        WorkerView {
            current,
            draining,
            busy,
            alive: true,
        }
    }

    fn spawn_count(steps: &[Step]) -> usize {
        steps
            .iter()
            .filter(|step| matches!(step, Step::Spawn))
            .count()
    }

    #[test]
    fn empty_pool_only_spawns() {
        let steps = plan(&[], POOL_SIZE);
        assert_eq!(spawn_count(&steps), POOL_SIZE);
        assert!(steps.iter().all(|step| matches!(step, Step::Spawn)));
    }

    #[test]
    fn steady_pool_does_nothing() {
        let steps = plan(
            &[worker(true, false, false), worker(true, false, false)],
            POOL_SIZE,
        );
        assert!(steps.is_empty());
    }

    #[test]
    fn old_workers_are_replaced_only_after_a_current_one_can_serve() {
        let steps = plan(
            &[worker(false, false, false), worker(false, false, false)],
            POOL_SIZE,
        );
        assert_eq!(spawn_count(&steps), POOL_SIZE);
        assert!(!steps.iter().any(|step| matches!(step, Step::Drain(_))));

        let steps = plan(
            &[
                worker(true, false, false),
                worker(false, false, false),
                worker(false, false, false),
            ],
            POOL_SIZE,
        );
        assert_eq!(spawn_count(&steps), 1);
        assert!(matches!(
            steps.as_slice(),
            [Step::Spawn, Step::Drain(1), Step::Drain(2)]
        ));
    }

    #[test]
    fn idle_drained_worker_stops_and_busy_one_stays() {
        let steps = plan(
            &[worker(true, false, false), worker(false, true, false)],
            POOL_SIZE,
        );
        assert!(matches!(steps.as_slice(), [Step::Spawn, Step::Stop(1)]));

        let steps = plan(
            &[
                worker(true, false, false),
                worker(true, false, false),
                worker(false, true, true),
            ],
            POOL_SIZE,
        );
        assert!(steps.is_empty());
    }

    #[test]
    fn query_continues_after_one_backend_exits() {
        let mut pool = Pool::start().expect("pool");
        let first = pool.query(1, "计算", 2).expect("first");
        match first {
            ServerMessage::Results { candidates, .. } => {
                assert_eq!(candidates[0].title, "计算器");
            }
            other => panic!("unexpected reply: {other:?}"),
        }
        let doomed = pool.slots[0].child.id();
        let _ = pool.slots[0].child.kill();
        let _ = pool.slots[0].child.wait();
        pool.slots[0].alive = false;
        pool.slots[0].stream = None;

        let second = pool.query(2, "计算", 2).expect("second");
        match second {
            ServerMessage::Results { id, candidates, .. } => {
                assert_eq!(id, 2);
                assert_eq!(candidates[0].title, "计算器");
            }
            other => panic!("unexpected reply: {other:?}"),
        }
        let pids: Vec<u32> = pool.slots.iter().map(|slot| slot.child.id()).collect();
        assert_eq!(pids.len(), POOL_SIZE);
        assert!(!pids.contains(&doomed));
    }

    #[test]
    fn busy_backend_survives_a_roll_until_the_query_returns() {
        let mut pool = Pool::start().expect("pool");
        let pid = pool.slots[0].child.id();
        pool.slots[0].busy = true;
        pool.slots[0].stamp = ExeStamp {
            modified: SystemTime::UNIX_EPOCH,
            len: 0,
        };
        pool.reconcile();
        assert!(
            pool.slots
                .iter()
                .any(|slot| slot.child.id() == pid && slot.alive)
        );
        let slot = pool
            .slots
            .iter_mut()
            .find(|slot| slot.child.id() == pid)
            .expect("busy slot");
        slot.busy = false;
        pool.reconcile();
        assert!(!pool.slots.iter().any(|slot| slot.child.id() == pid));
        assert_eq!(pool.slots.len(), POOL_SIZE);
    }

    #[test]
    fn replacing_the_backend_file_moves_later_queries() {
        let real = backend_source().expect("backend exe");
        let dir = std::env::temp_dir().join(format!("command-block-roll-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let source = dir.join("cb-backend.exe");
        std::fs::copy(&real, &source).expect("copy");
        let mut pool = Pool::start_with(source.clone()).expect("pool");
        pool.query(1, "", 0).expect("before");
        let before: Vec<u32> = pool.slots.iter().map(|slot| slot.child.id()).collect();

        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&source)
            .expect("open");
        file.set_modified(SystemTime::now() + Duration::from_secs(2))
            .expect("mtime");
        drop(file);

        pool.query(2, "记事", 2).expect("after");
        let after: Vec<u32> = pool.slots.iter().map(|slot| slot.child.id()).collect();
        assert_eq!(after.len(), POOL_SIZE);
        assert!(before.iter().all(|pid| !after.contains(pid)));
        drop(pool);
        let _ = std::fs::remove_dir_all(dir);
    }
}
