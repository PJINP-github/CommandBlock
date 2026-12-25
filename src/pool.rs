use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use interprocess::local_socket::Stream;

use crate::ipc::{self, ClientMessage, IpcError, SOCKET_NAME, ServerMessage};
use crate::journal;

/// Backends the frontend starts with. The panel can open or close more.
pub const POOL_SIZE: usize = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendRow {
    pub pid: u32,
    pub memory_hundredths: Option<u32>,
    pub handled: u64,
    pub responding: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ExeStamp {
    modified: SystemTime,
    len: u64,
}

struct Slot {
    socket: String,
    child: Child,
    stream: Option<Stream>,
    source: PathBuf,
    stamp: ExeStamp,
    draining: bool,
    busy: bool,
    alive: bool,
    handled: u64,
    responding: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PoolStatus {
    pub ready: usize,
    pub version: String,
    pub threads: u32,
    pub rows: Vec<BackendRow>,
}

pub struct Pool {
    source: PathBuf,
    seen: ExeStamp,
    follow_yaml: bool,
    cursor: usize,
    slots: Vec<Slot>,
    version: String,
    threads: u32,
    probes: u8,
    desired: usize,
    job: ProcessGroup,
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
        Self::open(configured_source()?, true)
    }

    pub fn start_with(source: PathBuf) -> Result<Self, IpcError> {
        Self::open(source, false)
    }

    fn open(source: PathBuf, follow_yaml: bool) -> Result<Self, IpcError> {
        let seen = read_stamp(&source)?;
        let mut pool = Self {
            source,
            seen,
            follow_yaml,
            cursor: 0,
            slots: Vec::new(),
            version: String::new(),
            threads: 0,
            probes: 0,
            desired: if follow_yaml {
                crate::engine::backend_pool()
            } else {
                POOL_SIZE
            },
            job: ProcessGroup::new(),
        };
        pool.reconcile();
        let started = pool.slots.len();
        if pool.is_usable() {
            tracing::info!(role = "frontend", backends = started, "pool");
            journal::note("frontend", &format!("池 {started}"));
            Ok(pool)
        } else {
            Err(IpcError::Disconnected)
        }
    }

    pub fn wants_workers(&self) -> bool {
        self.desired > 0
    }

    pub fn add_backend(&mut self) {
        let next = capped_desire(self.desired);
        if next == self.desired {
            return;
        }
        self.desired = next;
        journal::note("frontend", "新增后端");
        self.reconcile();
    }

    pub fn stop_backend(&mut self, pid: u32) {
        let Some(index) = self.slots.iter().position(|slot| slot.child.id() == pid) else {
            return;
        };
        journal::note("frontend", &format!("退出后端 {pid}"));
        self.stop_slot(index);
        self.desired = self.desired.saturating_sub(1);
    }

    pub fn restart_backend(&mut self, pid: u32) {
        let Some(index) = self.slots.iter().position(|slot| slot.child.id() == pid) else {
            return;
        };
        journal::note("frontend", &format!("重启后端 {pid}"));
        self.stop_slot(index);
        self.reconcile();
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
        let mut rows = Vec::new();
        for slot in &mut self.slots {
            if slot.refresh() {
                ready += 1;
                let pid = slot.child.id();
                rows.push(BackendRow {
                    pid,
                    memory_hundredths: process_memory_hundredths(pid),
                    handled: slot.handled,
                    responding: slot.responding && slot.stream.is_some(),
                });
            }
        }
        PoolStatus {
            ready,
            version: self.version.clone(),
            threads: self.threads,
            rows,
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
                    if let Some(slot) = self.slots.get_mut(index) {
                        slot.handled = slot.handled.saturating_add(1);
                        slot.responding = true;
                    }
                    self.reconcile();
                    return Ok(reply);
                }
                Err(err) => {
                    if let Some(slot) = self.slots.get_mut(index) {
                        slot.responding = false;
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
        if self.refresh_source().is_err() {
            return;
        }
        for _ in 0..(self.desired.saturating_add(2)) {
            self.drop_dead();
            let views = self.views();
            let steps = plan(&views, self.desired);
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
                    if self.spawn_one().is_err() {
                        return;
                    }
                }
            }
            if !changed {
                return;
            }
        }
    }

    fn refresh_source(&mut self) -> Result<(), IpcError> {
        let source = if self.follow_yaml {
            configured_source()?
        } else {
            self.source.clone()
        };
        let stamp = read_stamp(&source)?;
        if !same_backend(&self.source, self.seen, &source, stamp) {
            tracing::info!(role = "frontend", "backend exe changed");
            journal::note("frontend", "后端更新");
            self.source = source;
            self.seen = stamp;
            self.version.clear();
            self.threads = 0;
            self.probes = 0;
        }
        Ok(())
    }

    fn views(&mut self) -> Vec<WorkerView> {
        let source = self.source.clone();
        let seen = self.seen;
        self.slots
            .iter_mut()
            .map(|slot| WorkerView {
                current: same_backend(&slot.source, slot.stamp, &source, seen),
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

    fn spawn_one(&mut self) -> Result<(), IpcError> {
        self.refresh_source()?;
        let source = self.source.clone();
        let stamp = self.seen;
        let seq = next_id();
        let socket = format!("{SOCKET_NAME}-{}-{seq}", std::process::id());
        let mut child = spawn_process(&source, &socket)?;
        self.job.attach(&child);
        match connect_backoff(&socket) {
            Ok(stream) => {
                tracing::info!(role = "frontend", pid = child.id(), "backend ready");
                journal::note("frontend", &format!("后端就绪 {}", child.id()));
                self.slots.push(Slot {
                    socket,
                    child,
                    stream: Some(stream),
                    source,
                    stamp,
                    draining: false,
                    busy: false,
                    alive: true,
                    handled: 0,
                    responding: true,
                });
                Ok(())
            }
            Err(err) => {
                finish_child(&mut child);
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
                self.slots.remove(index);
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

fn capped_desire(current: usize) -> usize {
    current.saturating_add(1).min(crate::engine::MAX_BACKENDS)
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

fn configured_source() -> Result<PathBuf, IpcError> {
    let spec = crate::engine::backend_exe_spec();
    if spec.is_empty() {
        return backend_source();
    }
    resolve_from(Path::new(&spec), &search_bases())
}

fn search_bases() -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Ok(current) = std::env::current_exe()
        && let Some(dir) = current.parent()
    {
        bases.push(dir.to_path_buf());
        if let Some(parent) = dir.parent() {
            bases.push(parent.to_path_buf());
        }
    }
    if let Some(root) = crate::paths::root() {
        bases.push(root);
    }
    if let Ok(cwd) = std::env::current_dir() {
        bases.push(cwd);
    }
    bases
}

pub(crate) fn resolve_from(spec: &Path, bases: &[PathBuf]) -> Result<PathBuf, IpcError> {
    if spec.as_os_str().is_empty() {
        return Err(missing_backend());
    }
    if spec.is_absolute() {
        if spec.is_file() {
            return Ok(spec.to_path_buf());
        }
        return Err(missing_backend());
    }
    for base in bases {
        let candidate = base.join(spec);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(missing_backend())
}

fn missing_backend() -> IpcError {
    IpcError::Unavailable("找不到配置的后端程序")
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

pub fn format_mb(hundredths: u32) -> String {
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

pub fn frontend_memory_hundredths() -> Option<u32> {
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
        }
        // SAFETY: this pseudo-handle stays valid and must not be closed.
        let handle = unsafe { GetCurrentProcess() };
        working_set_hundredths(handle)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn process_memory_hundredths(pid: u32) -> Option<u32> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;

        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        // SAFETY: a null result means the pid is gone or cannot be queried.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let amount = working_set_hundredths(handle);
        // SAFETY: `handle` came from OpenProcess and is not used after this close.
        unsafe { CloseHandle(handle) };
        amount
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        None
    }
}

fn hundredths_from_bytes(bytes: usize) -> u32 {
    let hundredths = (bytes as f64) / 1_048_576.0 * 100.0;
    if !hundredths.is_finite() || hundredths <= 0.0 {
        return 0;
    }
    let rounded = hundredths.round();
    if rounded >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        rounded as u32
    }
}

#[cfg(windows)]
#[repr(C)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[cfg(windows)]
fn working_set_hundredths(handle: *mut std::ffi::c_void) -> Option<u32> {
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    let mut counters = ProcessMemoryCounters {
        cb: u32::try_from(std::mem::size_of::<ProcessMemoryCounters>()).unwrap_or(0),
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    // SAFETY: `handle` is a process handle the caller still owns, and `counters` is a live local.
    let ok = unsafe { GetProcessMemoryInfo(handle, &mut counters, counters.cb) };
    if ok == 0 {
        None
    } else {
        Some(hundredths_from_bytes(counters.working_set_size))
    }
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

fn same_backend(left: &Path, left_stamp: ExeStamp, right: &Path, right_stamp: ExeStamp) -> bool {
    left == right && left_stamp == right_stamp
}

fn spawn_process(exe: &Path, socket: &str) -> Result<Child, IpcError> {
    let mut command = Command::new(exe);
    command.arg("--socket").arg(socket).stdin(Stdio::null());
    // A release parent has no console. Without this, a console-subsystem child
    // opens its own terminal. Debug builds keep the inherited log window.
    #[cfg(all(windows, not(debug_assertions)))]
    {
        use std::os::windows::process::CommandExt;
        command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);
    }
    command.spawn().map_err(IpcError::from)
}

struct ProcessGroup {
    #[cfg(windows)]
    handle: Option<OwnedHandle>,
}

impl ProcessGroup {
    fn new() -> Self {
        #[cfg(windows)]
        let handle = create_job();
        #[cfg(windows)]
        if handle.is_none() {
            tracing::warn!(role = "frontend", "job create failed");
        }
        Self {
            #[cfg(windows)]
            handle,
        }
    }

    fn attach(&self, child: &Child) {
        #[cfg(windows)]
        {
            let Some(handle) = &self.handle else {
                return;
            };
            // SAFETY: both handles are live. The job stays open until this pool drops,
            // and the child handle is the process CreateProcess returned.
            let ok = unsafe {
                AssignProcessToJobObject(
                    handle.as_raw_handle().cast(),
                    child.as_raw_handle().cast(),
                )
            };
            if ok == 0 {
                tracing::warn!(role = "frontend", "job assign failed");
            }
        }
        #[cfg(not(windows))]
        {
            let _ = child;
        }
    }
}

#[cfg(windows)]
fn create_job() -> Option<OwnedHandle> {
    use std::ffi::c_void;

    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *const c_void,
            length: u32,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    // SAFETY: a null name creates an unnamed job. The handle is owned by the caller.
    let job = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
    if job.is_null() {
        return None;
    }
    let mut info = JobLimits::default();
    info.basic.limit_flags = 0x2000;
    let length = u32::try_from(std::mem::size_of::<JobLimits>()).unwrap_or(0);
    // SAFETY: `job` is the handle just created, and `info` is a live local of the expected class.
    let ok = unsafe { SetInformationJobObject(job, 9, (&raw const info).cast(), length) };
    if ok == 0 {
        // SAFETY: `job` is still open and is not used after this close.
        unsafe { CloseHandle(job) };
        return None;
    }
    // SAFETY: `job` is a successful CreateJobObjectW handle and has not been closed.
    Some(unsafe { OwnedHandle::from_raw_handle(job.cast()) })
}

#[cfg(windows)]
unsafe extern "system" {
    fn AssignProcessToJobObject(job: *mut std::ffi::c_void, process: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct JobLimits {
    basic: JobBasicLimits,
    io: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct JobBasicLimits {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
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
    fn added_backends_stop_at_three() {
        assert_eq!(capped_desire(0), 1);
        assert_eq!(capped_desire(1), 2);
        assert_eq!(capped_desire(3), 3);
        assert_eq!(capped_desire(9), 3);
    }

    #[test]
    fn empty_pool_only_spawns() {
        let steps = plan(&[], POOL_SIZE);
        assert_eq!(spawn_count(&steps), POOL_SIZE);
        assert!(steps.iter().all(|step| matches!(step, Step::Spawn)));
    }

    #[test]
    fn steady_pool_does_nothing() {
        let steps = plan(&[worker(true, false, false)], POOL_SIZE);
        assert!(steps.is_empty());
    }

    #[test]
    fn extra_current_workers_stay_until_a_panel_stop() {
        let steps = plan(&[worker(true, false, false), worker(true, false, false)], 1);
        assert!(steps.is_empty());
        let steps = plan(&[worker(true, false, false)], 0);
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
            2,
        );
        assert_eq!(spawn_count(&steps), 1);
        assert!(matches!(
            steps.as_slice(),
            [Step::Spawn, Step::Drain(1), Step::Drain(2)]
        ));
    }

    #[test]
    fn idle_drained_worker_stops_and_busy_one_stays() {
        let steps = plan(&[worker(true, false, false), worker(false, true, false)], 2);
        assert!(matches!(steps.as_slice(), [Step::Spawn, Step::Stop(1)]));

        let steps = plan(
            &[
                worker(true, false, false),
                worker(true, false, false),
                worker(false, true, true),
            ],
            2,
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

        let next = dir.join("cb-backend-next.exe");
        std::fs::copy(&real, &next).expect("next");
        pool.source = next;
        pool.seen = read_stamp(&pool.source).expect("stamp");

        pool.query(2, "记事", 2).expect("after");
        let after: Vec<u32> = pool.slots.iter().map(|slot| slot.child.id()).collect();
        assert_eq!(after.len(), POOL_SIZE);
        assert!(before.iter().all(|pid| !after.contains(pid)));
        drop(pool);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn memory_text_keeps_two_decimals() {
        assert_eq!(format_mb(0), "0.00");
        assert_eq!(format_mb(5), "0.05");
        assert_eq!(format_mb(1234), "12.34");
        assert_eq!(hundredths_from_bytes(0), 0);
        assert_eq!(hundredths_from_bytes(1_048_576), 100);
        assert_eq!(hundredths_from_bytes(1_048_576 / 2), 50);
    }

    #[cfg(windows)]
    #[test]
    fn frontend_memory_is_a_positive_amount() {
        let memory = frontend_memory_hundredths();
        assert!(memory.is_some_and(|value| value > 0), "{memory:?}");
    }

    #[test]
    fn relative_exe_resolves_from_the_first_base_that_has_it() {
        let dir = std::env::temp_dir().join(format!("command-block-exe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("cb-backend.exe");
        std::fs::write(&file, b"x").expect("file");
        let missing = dir.join("missing");
        let found =
            resolve_from(Path::new("cb-backend.exe"), &[missing, dir.clone()]).expect("found");
        assert_eq!(found, file);
        let found = resolve_from(&file, &[]).expect("absolute");
        assert_eq!(found, file);
        let err = resolve_from(Path::new("missing-backend.exe"), std::slice::from_ref(&dir))
            .expect_err("missing");
        let text = err.to_string();
        assert!(text.contains("找不到配置的后端程序"), "{text}");
        assert!(!text.contains("missing-backend"), "{text}");
        let absent = dir.join("nope.exe");
        let err = resolve_from(&absent, std::slice::from_ref(&dir)).expect_err("absent");
        assert!(err.to_string().contains("找不到配置的后端程序"));
        assert!(!err.to_string().contains("nope"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_yaml_path_is_a_different_backend() {
        let stamp = ExeStamp {
            modified: SystemTime::UNIX_EPOCH,
            len: 1,
        };
        let left = Path::new(r"C:\old\cb-backend.exe");
        let right = Path::new(r"C:\new\cb-backend.exe");
        assert!(same_backend(left, stamp, left, stamp));
        assert!(!same_backend(left, stamp, right, stamp));
        assert!(!same_backend(
            left,
            stamp,
            left,
            ExeStamp {
                modified: SystemTime::UNIX_EPOCH,
                len: 2,
            }
        ));
    }
}
