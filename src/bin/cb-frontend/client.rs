use std::sync::mpsc;
use std::time::Duration;

use eframe::egui;

use command_block::ipc::ServerMessage;
use command_block::pool::Pool;

pub const CONNECTING: &str = "正在连接后端";

pub struct QueryRequest {
    pub id: u64,
    pub raw: String,
    pub cursor: usize,
}

pub enum WorkerEvent {
    Status(String),
    Results {
        id: u64,
        candidates: Vec<command_block::ipc::Candidate>,
        hint: Option<String>,
    },
}

pub fn start(ctx: egui::Context) -> (mpsc::Sender<QueryRequest>, mpsc::Receiver<WorkerEvent>) {
    let (request_tx, request_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    std::thread::spawn(move || worker(request_rx, event_tx, ctx));
    (request_tx, event_rx)
}

fn worker(
    requests: mpsc::Receiver<QueryRequest>,
    events: mpsc::Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let mut pool = None;
    let mut status = String::new();
    publish(&events, &ctx, &mut status, CONNECTING.to_string());
    match Pool::start() {
        Ok(ready) => {
            pool = Some(ready);
            publish(&events, &ctx, &mut status, String::new());
        }
        Err(err) => {
            tracing::info!(role = "frontend", error = %err, "connect failed");
            publish(&events, &ctx, &mut status, format!("后端未连接：{err}"));
        }
    }
    while let Some(request) = recv_latest(&requests, &mut pool, &events, &ctx, &mut status) {
        let mut pending = Some(request);
        let mut attempts = 0;
        while let Some(request) = pending.take() {
            attempts += 1;
            if attempts > 5 {
                publish(&events, &ctx, &mut status, "后端暂时不可用".to_string());
                break;
            }
            if pool.is_none() {
                publish(&events, &ctx, &mut status, CONNECTING.to_string());
                match Pool::start() {
                    Ok(ready) => pool = Some(ready),
                    Err(err) => {
                        tracing::info!(role = "frontend", error = %err, attempt = attempts, "connect failed");
                        publish(&events, &ctx, &mut status, format!("后端未连接：{err}"));
                        std::thread::sleep(Duration::from_millis(200));
                        pending = Some(latest(request, &requests));
                        continue;
                    }
                }
            }
            let Some(pool) = pool.as_mut() else {
                pending = Some(request);
                continue;
            };
            match pool.query(request.id, &request.raw, request.cursor) {
                Ok(reply) => match map_reply(reply) {
                    WorkerEvent::Results {
                        id,
                        candidates,
                        hint,
                    } => {
                        let _ = events.send(WorkerEvent::Results {
                            id,
                            candidates,
                            hint,
                        });
                        publish(&events, &ctx, &mut status, String::new());
                        ctx.request_repaint();
                    }
                    WorkerEvent::Status(message) => {
                        publish(&events, &ctx, &mut status, message);
                    }
                },
                Err(err) => {
                    tracing::info!(role = "frontend", error = %err, attempt = attempts, "query failed");
                    publish(
                        &events,
                        &ctx,
                        &mut status,
                        format!("连接中断，正在重连：{err}"),
                    );
                    pending = Some(latest(request, &requests));
                }
            }
        }
    }
}

fn recv_latest(
    requests: &mpsc::Receiver<QueryRequest>,
    pool: &mut Option<Pool>,
    events: &mpsc::Sender<WorkerEvent>,
    ctx: &egui::Context,
    status: &mut String,
) -> Option<QueryRequest> {
    loop {
        match requests.recv_timeout(Duration::from_millis(500)) {
            Ok(request) => return Some(latest(request, requests)),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(pool) = pool.as_mut() {
                    pool.maintain();
                    let next = if pool.is_usable() {
                        String::new()
                    } else if status.is_empty() {
                        CONNECTING.to_string()
                    } else {
                        status.clone()
                    };
                    publish(events, ctx, status, next);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

fn map_reply(reply: ServerMessage) -> WorkerEvent {
    match reply {
        ServerMessage::Results {
            id,
            candidates,
            hint,
        } => WorkerEvent::Results {
            id,
            candidates,
            hint,
        },
        ServerMessage::Error { message, .. } => WorkerEvent::Status(message),
        other => {
            tracing::info!(role = "frontend", id = other.id(), reply = ?other, "ignored reply");
            WorkerEvent::Status(String::new())
        }
    }
}

fn publish(
    events: &mpsc::Sender<WorkerEvent>,
    ctx: &egui::Context,
    status: &mut String,
    next: String,
) {
    if *status == next {
        return;
    }
    *status = next.clone();
    let _ = events.send(WorkerEvent::Status(next));
    ctx.request_repaint();
}

fn latest(mut request: QueryRequest, requests: &mpsc::Receiver<QueryRequest>) -> QueryRequest {
    while let Ok(newer) = requests.try_recv() {
        request = newer;
    }
    request
}
