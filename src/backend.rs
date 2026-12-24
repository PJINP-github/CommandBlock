use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{Listener, ListenerNonblockingMode, Stream};

use crate::engine::{self, SystemOpener};
use crate::ipc::{self, Candidate, ClientMessage, DomainKind, IpcError, ServerMessage};
use crate::runtime::{self, AppState, CANCELLED, Runtime, TIMED_OUT};

struct CatalogItem {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    domain: DomainKind,
}

const CATALOG: &[CatalogItem] = &[
    CatalogItem {
        id: "notepad",
        title: "记事本",
        subtitle: "应用",
        domain: DomainKind::App,
    },
    CatalogItem {
        id: "calc",
        title: "计算器",
        subtitle: "应用",
        domain: DomainKind::App,
    },
    CatalogItem {
        id: "explorer",
        title: "文件资源管理器",
        subtitle: "应用",
        domain: DomainKind::App,
    },
    CatalogItem {
        id: "settings",
        title: "设置",
        subtitle: "应用",
        domain: DomainKind::App,
    },
    CatalogItem {
        id: "command-block",
        title: "命令方块",
        subtitle: "动作",
        domain: DomainKind::Action,
    },
];

pub struct Reply {
    pub message: ServerMessage,
    pub shutdown: bool,
}

pub fn run(socket: &str) -> Result<(), IpcError> {
    runtime::install_signal_handler();
    let listener = ipc::listen(socket)?;
    tracing::info!(
        role = "backend",
        pid = std::process::id(),
        socket,
        "listening"
    );
    crate::journal::note("backend", "监听");
    let stop = Arc::new(AtomicBool::new(false));
    serve(listener, stop)
}

fn control_reply(state: &AppState, message: ClientMessage) -> Reply {
    match message {
        ClientMessage::Query { id, .. } => Reply {
            message: ServerMessage::Error {
                id,
                message: "查询必须进入线程池".to_string(),
            },
            shutdown: false,
        },
        ClientMessage::Execute { id, .. } => Reply {
            message: ServerMessage::Error {
                id,
                message: "执行必须进入线程池".to_string(),
            },
            shutdown: false,
        },
        ClientMessage::Ping { id } => Reply {
            message: ServerMessage::Pong { id },
            shutdown: false,
        },
        ClientMessage::Health { id } => Reply {
            message: state.health(id),
            shutdown: false,
        },
        ClientMessage::Shutdown { id } => Reply {
            message: ServerMessage::Error {
                id,
                message: "后端正在关闭".to_string(),
            },
            shutdown: true,
        },
    }
}

fn perform_query(state: &AppState, id: u64, raw: &str, latest: &AtomicU64) -> ServerMessage {
    let deadline = Instant::now() + state.config.query_timeout;
    let delay_until = Instant::now() + state.query_delay;
    loop {
        if latest.load(Ordering::Acquire) != id {
            return ServerMessage::Error {
                id,
                message: CANCELLED.to_string(),
            };
        }
        if Instant::now() >= deadline {
            return ServerMessage::Results {
                id,
                candidates: Vec::new(),
                hint: Some(TIMED_OUT.to_string()),
            };
        }
        if Instant::now() >= delay_until {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let shortcuts = state.shortcuts();
    let (candidates, hint) = if engine::parse(&shortcuts, raw).is_plain() {
        state.search_cached(raw, search)
    } else {
        engine::query(&shortcuts, raw)
    };
    if latest.load(Ordering::Acquire) != id {
        return ServerMessage::Error {
            id,
            message: CANCELLED.to_string(),
        };
    }
    if Instant::now() >= deadline {
        return ServerMessage::Results {
            id,
            candidates,
            hint: Some(TIMED_OUT.to_string()),
        };
    }
    ServerMessage::Results {
        id,
        candidates,
        hint,
    }
}

fn perform_execute(state: &AppState, id: u64, raw: &str) -> ServerMessage {
    let shortcuts = state.shortcuts();
    let result = if engine::is_run_action(&shortcuts, raw) {
        let shortcuts = shortcuts.clone();
        let raw = raw.to_string();
        let timeout = shortcuts.action_timeout();
        crate::actions::wait_for(timeout, move || {
            engine::execute(&shortcuts, &raw, &SystemOpener)
        })
    } else {
        engine::execute(&shortcuts, raw, &SystemOpener)
    };
    match result {
        Ok(message) => {
            tracing::info!(role = "backend", outcome = %message, "execute");
            crate::journal::note(
                "backend",
                if message.is_empty() {
                    "执行"
                } else {
                    &message
                },
            );
            ServerMessage::Executed { id, message }
        }
        Err(message) => {
            if message == crate::engine::MISSING_PATH {
                tracing::warn!(role = "backend", "path missing");
                crate::journal::note("backend", crate::engine::MISSING_PATH);
            } else {
                tracing::info!(role = "backend", "execute failed");
                crate::journal::note("backend", "执行失败");
            }
            ServerMessage::Error { id, message }
        }
    }
}

pub fn search(raw: &str) -> (Vec<Candidate>, Option<String>) {
    let needle = raw.trim().to_lowercase();
    let mut candidates: Vec<Candidate> = CATALOG
        .iter()
        .filter_map(|item| {
            let score = if needle.is_empty() {
                0.5
            } else {
                let title = item.title.to_lowercase();
                if title.starts_with(&needle) {
                    1.0
                } else if title.contains(&needle) {
                    0.5
                } else {
                    return None;
                }
            };
            Some(Candidate {
                id: item.id.to_string(),
                title: item.title.to_string(),
                subtitle: Some(item.subtitle.to_string()),
                domain: item.domain.clone(),
                action_hint: None,
                score,
            })
        })
        .collect();
    candidates.sort_by(|left, right| right.score.total_cmp(&left.score));
    candidates.truncate(8);
    let hint = if candidates.is_empty() {
        Some("没有匹配".to_string())
    } else {
        None
    };
    (candidates, hint)
}

pub fn serve(listener: Listener, stop: Arc<AtomicBool>) -> Result<(), IpcError> {
    let runtime = Arc::new(Runtime::start());
    let outcome = (|| {
        listener
            .set_nonblocking(ListenerNonblockingMode::Accept)
            .map_err(IpcError::from)?;
        while !stop.load(Ordering::Relaxed) && !runtime::signalled() {
            match listener.accept() {
                Ok(stream) => {
                    let stop = Arc::clone(&stop);
                    let runtime = Arc::clone(&runtime);
                    std::thread::spawn(move || client_session(stream, runtime, stop));
                }
                Err(err) if is_idle(&err) => std::thread::sleep(Duration::from_millis(15)),
                Err(err) => return Err(IpcError::from(err)),
            }
        }
        Ok(())
    })();
    if runtime::signalled() {
        stop.store(true, Ordering::Relaxed);
    }
    runtime.shutdown();
    tracing::info!(role = "backend", "stopped");
    crate::journal::note("backend", "退出");
    outcome
}

fn client_session(stream: Stream, runtime: Arc<Runtime>, stop: Arc<AtomicBool>) {
    let stream = Arc::new(stream);
    let write_lock = Arc::new(Mutex::new(()));
    let latest = Arc::new(AtomicU64::new(0));
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let message = {
            let mut reader = &*stream;
            match ipc::read_client_message(&mut reader) {
                Ok(message) => message,
                Err(IpcError::Disconnected) => break,
                Err(err) => {
                    let reply = ServerMessage::Error {
                        id: 0,
                        message: err.to_string(),
                    };
                    let _ = write_shared(&stream, &write_lock, &reply);
                    continue;
                }
            }
        };
        match message {
            ClientMessage::Query { id, raw, .. } => {
                latest.store(id, Ordering::Release);
                let queued = {
                    let stream = Arc::clone(&stream);
                    let write_lock = Arc::clone(&write_lock);
                    let latest = Arc::clone(&latest);
                    let state = Arc::clone(&runtime.state);
                    runtime.submit(move || {
                        let reply = perform_query(&state, id, &raw, &latest);
                        let _ = write_shared(&stream, &write_lock, &reply);
                    })
                };
                if !queued {
                    let reply = ServerMessage::Error {
                        id,
                        message: "后端正在关闭".to_string(),
                    };
                    let _ = write_shared(&stream, &write_lock, &reply);
                    break;
                }
            }
            ClientMessage::Execute { id, candidate_id } => {
                let queued = {
                    let stream = Arc::clone(&stream);
                    let write_lock = Arc::clone(&write_lock);
                    let state = Arc::clone(&runtime.state);
                    runtime.submit(move || {
                        let reply = perform_execute(&state, id, &candidate_id);
                        let _ = write_shared(&stream, &write_lock, &reply);
                    })
                };
                if !queued {
                    let reply = ServerMessage::Error {
                        id,
                        message: "后端正在关闭".to_string(),
                    };
                    let _ = write_shared(&stream, &write_lock, &reply);
                    break;
                }
            }
            other => {
                let reply = control_reply(&runtime.state, other);
                if write_shared(&stream, &write_lock, &reply.message).is_err() {
                    break;
                }
                if reply.shutdown {
                    runtime.persist();
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
    }
}

fn write_shared(
    stream: &Stream,
    write_lock: &Mutex<()>,
    message: &ServerMessage,
) -> Result<(), IpcError> {
    let _guard = write_lock.lock().unwrap_or_else(|err| err.into_inner());
    let mut writer = stream;
    ipc::write_message(&mut writer, message)
}

fn is_idle(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{ClientMessage, PROTOCOL_VERSION, ServerMessage, encode_client_version};
    use std::sync::atomic::AtomicU64;

    static NEXT_SOCKET: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn search_ranks_prefix_before_substring_and_explains_misses() {
        let (hits, hint) = search("记事");
        assert_eq!(hits[0].title, "记事本");
        assert!(hint.is_none());

        let (hits, hint) = search("器");
        assert!(hits.iter().any(|hit| hit.title == "计算器"));
        assert!(hits.iter().any(|hit| hit.title == "文件资源管理器"));
        assert!(hint.is_none());

        let (hits, hint) = search("没有这个东西");
        assert!(hits.is_empty());
        assert_eq!(hint.as_deref(), Some("没有匹配"));
    }

    #[test]
    fn handshake_query_and_version_error_use_the_socket() {
        let server = TestServer::start();
        let mut client = connect_ready(&server.name);

        let pong = ipc::roundtrip(
            &mut client,
            &ClientMessage::Ping { id: 4 },
            ipc::RESPONSE_TIMEOUT,
        )
        .expect("ping");
        assert!(matches!(pong, ServerMessage::Pong { id: 4 }));

        let health = ipc::roundtrip(
            &mut client,
            &ClientMessage::Health { id: 5 },
            ipc::RESPONSE_TIMEOUT,
        )
        .expect("health");
        match health {
            ServerMessage::Health {
                id,
                version,
                index_status,
                threads,
                ..
            } => {
                assert_eq!(id, 5);
                assert_eq!(version, env!("CARGO_PKG_VERSION"));
                assert!(
                    matches!(index_status.as_str(), "cache" | "ready" | "empty"),
                    "{index_status}"
                );
                assert!(threads >= 1);
            }
            other => panic!("unexpected health reply: {other:?}"),
        }

        let results = ipc::roundtrip(
            &mut client,
            &ClientMessage::Query {
                id: 6,
                raw: "计算".to_string(),
                cursor: 2,
                tab_complete: false,
            },
            ipc::RESPONSE_TIMEOUT,
        )
        .expect("query");
        match results {
            ServerMessage::Results {
                id,
                candidates,
                hint,
            } => {
                assert_eq!(id, 6);
                assert_eq!(candidates[0].title, "计算器");
                assert!(hint.is_none());
            }
            other => panic!("unexpected query reply: {other:?}"),
        }

        let stale = encode_client_version(&ClientMessage::Ping { id: 9 }, PROTOCOL_VERSION + 1)
            .expect("encode");
        ipc::write_bytes(&mut client, &stale, ipc::RESPONSE_TIMEOUT).expect("write stale");
        let payload =
            ipc::read_bytes(&mut client, ipc::RESPONSE_TIMEOUT).expect("read error frame");
        let error = ipc::decode_server(&payload).expect("decode error");
        match error {
            ServerMessage::Error { message, .. } => {
                assert!(message.contains("协议版本不兼容"), "{message}");
            }
            other => panic!("unexpected version reply: {other:?}"),
        }
    }

    #[test]
    fn response_times_out_when_the_server_does_not_answer() {
        let name = unique_socket_name();
        let listener = listen_ready(&name);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let _held = listener.accept().expect("accept");
            let _ = release_rx.recv();
        });

        let mut client = connect_ready(&name);
        let started = Instant::now();
        let error = ipc::roundtrip(
            &mut client,
            &ClientMessage::Ping { id: 1 },
            Duration::from_millis(200),
        )
        .expect_err("timeout");
        assert!(matches!(error, IpcError::Timeout), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(release_tx);
        drop(client);
        server.join().expect("server");
    }

    #[test]
    fn reconnects_after_the_backend_stops() {
        let name = unique_socket_name();
        let server = TestServer::start_named(name.clone());
        let mut client = connect_ready(&server.name);
        let pong = ipc::roundtrip(
            &mut client,
            &ClientMessage::Ping { id: 1 },
            ipc::RESPONSE_TIMEOUT,
        )
        .expect("ping");
        assert!(matches!(pong, ServerMessage::Pong { id: 1 }));
        drop(client);
        drop(server);

        let again = TestServer::start_named(name);
        let mut client = connect_ready(&again.name);
        let pong = ipc::roundtrip(
            &mut client,
            &ClientMessage::Ping { id: 2 },
            ipc::RESPONSE_TIMEOUT,
        )
        .expect("ping after restart");
        assert!(matches!(pong, ServerMessage::Pong { id: 2 }));
    }

    #[test]
    fn newer_query_cancels_the_slow_one() {
        let state = AppState::build(1, Duration::from_secs(2));
        let latest = Arc::new(AtomicU64::new(1));
        let state_job = Arc::clone(&state);
        let latest_job = Arc::clone(&latest);
        let started = Instant::now();
        let handle = std::thread::spawn(move || perform_query(&state_job, 1, "计算", &latest_job));
        std::thread::sleep(Duration::from_millis(30));
        latest.store(2, Ordering::Release);
        let reply = handle.join().expect("query");
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "cancel waited {:?}",
            started.elapsed()
        );
        match reply {
            ServerMessage::Error { id, message } => {
                assert_eq!(id, 1);
                assert_eq!(message, CANCELLED);
            }
            other => panic!("unexpected cancel reply: {other:?}"),
        }
    }

    #[test]
    fn slow_query_times_out_before_the_artificial_delay() {
        let state = AppState::build(1, Duration::from_secs(2));
        let latest = AtomicU64::new(7);
        let started = Instant::now();
        let reply = perform_query(&state, 7, "计算", &latest);
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(450), "{elapsed:?}");
        assert!(
            elapsed < Duration::from_millis(1500),
            "waited for the full delay: {elapsed:?}"
        );
        match reply {
            ServerMessage::Results {
                id,
                candidates,
                hint,
            } => {
                assert_eq!(id, 7);
                assert!(candidates.is_empty());
                assert_eq!(hint.as_deref(), Some(TIMED_OUT));
            }
            other => panic!("unexpected timeout reply: {other:?}"),
        }
    }

    #[test]
    fn mock_catalog_queries_sustain_100_per_second() {
        let runtime = Runtime::start();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let started = Instant::now();
        for _ in 0..100 {
            let state = Arc::clone(&runtime.state);
            let done_tx = done_tx.clone();
            assert!(runtime.submit(move || {
                let _ = state.search_cached("计算", search);
                let _ = done_tx.send(());
            }));
        }
        drop(done_tx);
        for _ in 0..100 {
            done_rx.recv_timeout(Duration::from_secs(1)).expect("query");
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        let path = runtime.state_file().to_path_buf();
        runtime.shutdown();
        let _ = std::fs::remove_file(path);
    }

    struct TestServer {
        name: String,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl TestServer {
        fn start() -> Self {
            Self::start_named(unique_socket_name())
        }

        fn start_named(name: String) -> Self {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
            let socket_name = name.clone();
            let thread = std::thread::spawn(move || {
                let listener = listen_ready(&socket_name);
                serve(listener, stop_thread).expect("serve");
            });
            Self {
                name,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn unique_socket_name() -> String {
        let id = NEXT_SOCKET.fetch_add(1, Ordering::Relaxed);
        format!("command-block-test-{}-{id}", std::process::id())
    }

    fn listen_ready(name: &str) -> Listener {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match ipc::listen(name) {
                Ok(listener) => return listener,
                Err(err) if Instant::now() < deadline => {
                    let _ = err;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => panic!("listen {name}: {err}"),
            }
        }
    }

    fn connect_ready(name: &str) -> Stream {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Ok(stream) = ipc::connect(name) {
                return stream;
            }
            if Instant::now() >= deadline {
                panic!("socket {name} did not accept");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
