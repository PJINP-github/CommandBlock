use std::io::{Read, Write};
use std::time::{Duration, Instant};

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{GenericNamespaced, Listener, ListenerOptions, Stream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const SOCKET_NAME: &str = "command-block";
pub const MAX_FRAME_BYTES: u32 = 1024 * 1024;
pub const RESPONSE_TIMEOUT: Duration = Duration::from_millis(1000);
pub const EXECUTE_TIMEOUT: Duration = Duration::from_millis(6_000);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Query {
        id: u64,
        raw: String,
        cursor: usize,
        tab_complete: bool,
    },
    Ping {
        id: u64,
    },
    Shutdown {
        id: u64,
    },
    Health {
        id: u64,
    },
    Execute {
        id: u64,
        candidate_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Results {
        id: u64,
        candidates: Vec<Candidate>,
        hint: Option<String>,
    },
    Pong {
        id: u64,
    },
    Health {
        id: u64,
        version: String,
        uptime_ms: u64,
        #[serde(default)]
        index_status: String,
        #[serde(default)]
        threads: u32,
    },
    Error {
        id: u64,
        message: String,
    },
    Executed {
        id: u64,
        #[serde(default)]
        message: String,
    },
}

impl ServerMessage {
    pub fn id(&self) -> u64 {
        match self {
            Self::Results { id, .. }
            | Self::Pong { id }
            | Self::Health { id, .. }
            | Self::Error { id, .. }
            | Self::Executed { id, .. } => *id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub domain: DomainKind,
    pub action_hint: Option<String>,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum DomainKind {
    File,
    Folder,
    Action,
    Alias,
    App,
    Custom(String),
}

#[derive(Debug)]
pub enum IpcError {
    Io(std::io::Error),
    Protocol(String),
    Version { got: u32, expected: u32 },
    FrameTooLarge(u32),
    Timeout,
    Disconnected,
    Unavailable(&'static str),
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "IPC 读写失败：{err}"),
            Self::Protocol(message) => write!(f, "无法解析消息：{message}"),
            Self::Version { got, expected } => {
                write!(f, "协议版本不兼容：收到 {got}，当前支持 {expected}")
            }
            Self::FrameTooLarge(len) => write!(f, "消息长度 {len} 超过上限 {MAX_FRAME_BYTES}"),
            Self::Timeout => write!(f, "等待后端响应超时"),
            Self::Disconnected => write!(f, "后端连接已断开"),
            Self::Unavailable(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for IpcError {}

impl From<std::io::Error> for IpcError {
    fn from(err: std::io::Error) -> Self {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            Self::Disconnected
        } else {
            Self::Io(err)
        }
    }
}

pub fn encode_client(message: &ClientMessage) -> Result<Vec<u8>, IpcError> {
    encode_versioned(message, PROTOCOL_VERSION)
}

#[cfg(test)]
pub fn encode_client_version(message: &ClientMessage, version: u32) -> Result<Vec<u8>, IpcError> {
    encode_versioned(message, version)
}

#[cfg(test)]
pub fn encode_server(message: &ServerMessage) -> Result<Vec<u8>, IpcError> {
    encode_versioned(message, PROTOCOL_VERSION)
}

pub fn decode_client(bytes: &[u8]) -> Result<ClientMessage, IpcError> {
    decode_versioned(bytes)
}

pub fn decode_server(bytes: &[u8]) -> Result<ServerMessage, IpcError> {
    decode_versioned(bytes)
}

pub fn connect(name: &str) -> Result<Stream, IpcError> {
    let socket_name = name
        .to_ns_name::<GenericNamespaced>()
        .map_err(|err| IpcError::Io(std::io::Error::other(err)))?;
    Stream::connect(socket_name).map_err(IpcError::from)
}

pub fn listen(name: &str) -> Result<Listener, IpcError> {
    let socket_name = name
        .to_ns_name::<GenericNamespaced>()
        .map_err(|err| IpcError::Io(std::io::Error::other(err)))?;
    ListenerOptions::new()
        .name(socket_name)
        .create_sync()
        .map_err(IpcError::from)
}

pub fn write_message<T: Serialize>(stream: &mut impl Write, message: &T) -> Result<(), IpcError> {
    let payload = encode_versioned(message, PROTOCOL_VERSION)?;
    write_frame(stream, &payload)
}

#[cfg(test)]
pub fn write_bytes(stream: &mut Stream, payload: &[u8], timeout: Duration) -> Result<(), IpcError> {
    write_frame_timed(stream, payload, timeout)
}

#[cfg(test)]
pub fn read_bytes(stream: &mut Stream, timeout: Duration) -> Result<Vec<u8>, IpcError> {
    read_frame_timed(stream, timeout)
}

pub fn read_client_message(stream: &mut impl Read) -> Result<ClientMessage, IpcError> {
    let payload = read_frame(stream)?;
    decode_client(&payload)
}

pub fn roundtrip(
    stream: &mut Stream,
    message: &ClientMessage,
    timeout: Duration,
) -> Result<ServerMessage, IpcError> {
    let payload = encode_client(message)?;
    write_frame_timed(stream, &payload, timeout)?;
    let payload = read_frame_timed(stream, timeout)?;
    decode_server(&payload)
}

#[cfg(unix)]
fn map_timeout<T>(result: Result<T, IpcError>) -> Result<T, IpcError> {
    match result {
        Err(IpcError::Io(err)) if is_timeout(&err) => Err(IpcError::Timeout),
        other => other,
    }
}

fn is_timeout(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

#[cfg(unix)]
fn write_frame_timed(
    stream: &mut Stream,
    payload: &[u8],
    timeout: Duration,
) -> Result<(), IpcError> {
    stream
        .set_send_timeout(Some(timeout))
        .map_err(IpcError::Io)?;
    let result = write_frame(stream, payload);
    let _ = stream.set_send_timeout(None);
    map_timeout(result)
}

#[cfg(unix)]
fn read_frame_timed(stream: &mut Stream, timeout: Duration) -> Result<Vec<u8>, IpcError> {
    stream
        .set_recv_timeout(Some(timeout))
        .map_err(IpcError::Io)?;
    let result = read_frame(stream);
    let _ = stream.set_recv_timeout(None);
    map_timeout(result)
}

// Named pipes reject socket timeouts. A nonblocking read also turns "no data"
// into EOF, so wait with PeekNamedPipe and read only when bytes are queued.
#[cfg(windows)]
fn write_frame_timed(
    stream: &mut Stream,
    payload: &[u8],
    _timeout: Duration,
) -> Result<(), IpcError> {
    write_frame(stream, payload)
}

#[cfg(windows)]
fn read_frame_timed(stream: &mut Stream, timeout: Duration) -> Result<Vec<u8>, IpcError> {
    read_frame_until(stream, Instant::now() + timeout)
}

fn encode_versioned<T: Serialize>(message: &T, version: u32) -> Result<Vec<u8>, IpcError> {
    let mut value =
        serde_json::to_value(message).map_err(|err| IpcError::Protocol(err.to_string()))?;
    let Some(object) = value.as_object_mut() else {
        return Err(IpcError::Protocol("消息不是对象".to_string()));
    };
    object.insert("v".to_string(), serde_json::Value::from(version));
    serde_json::to_vec(&value).map_err(|err| IpcError::Protocol(err.to_string()))
}

fn decode_versioned<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, IpcError> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|err| IpcError::Protocol(err.to_string()))?;
    let version = value.get("v").and_then(serde_json::Value::as_u64);
    let Some(version) = version else {
        return Err(IpcError::Protocol("缺少版本字段 v".to_string()));
    };
    if version != u64::from(PROTOCOL_VERSION) {
        return Err(IpcError::Version {
            got: u32::try_from(version).unwrap_or(u32::MAX),
            expected: PROTOCOL_VERSION,
        });
    }
    serde_json::from_value(value).map_err(|err| IpcError::Protocol(err.to_string()))
}

fn frame_bytes(payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + payload.len());
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn write_frame(stream: &mut impl Write, payload: &[u8]) -> Result<(), IpcError> {
    if payload.len() > MAX_FRAME_BYTES as usize {
        return Err(IpcError::FrameTooLarge(payload.len() as u32));
    }
    stream.write_all(&frame_bytes(payload))?;
    stream.flush()?;
    Ok(())
}

fn read_frame(stream: &mut impl Read) -> Result<Vec<u8>, IpcError> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let len = checked_len(u32::from_le_bytes(len_buf))?;
    let mut buf = vec![0u8; len as usize];
    stream.read_exact(&mut buf)?;
    Ok(buf)
}

#[cfg(windows)]
fn read_frame_until(stream: &mut Stream, deadline: Instant) -> Result<Vec<u8>, IpcError> {
    let mut len_buf = [0u8; 4];
    read_exact_until(stream, &mut len_buf, deadline)?;
    let len = checked_len(u32::from_le_bytes(len_buf))?;
    let mut buf = vec![0u8; len as usize];
    read_exact_until(stream, &mut buf, deadline)?;
    Ok(buf)
}

fn checked_len(len: u32) -> Result<u32, IpcError> {
    if len > MAX_FRAME_BYTES {
        Err(IpcError::FrameTooLarge(len))
    } else {
        Ok(len)
    }
}

#[cfg(windows)]
fn read_exact_until(
    stream: &mut Stream,
    buf: &mut [u8],
    deadline: Instant,
) -> Result<(), IpcError> {
    let mut filled = 0;
    while filled < buf.len() {
        wait_for_bytes(stream, deadline)?;
        match stream.read(&mut buf[filled..]) {
            Ok(0) => return Err(IpcError::Disconnected),
            Ok(count) => filled += count,
            Err(err) if is_timeout(&err) => sleep_until(deadline),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn wait_for_bytes(stream: &Stream, deadline: Instant) -> Result<(), IpcError> {
    loop {
        if Instant::now() >= deadline {
            return Err(IpcError::Timeout);
        }
        if peek_available(stream)? > 0 {
            return Ok(());
        }
        sleep_until(deadline);
    }
}

#[cfg(windows)]
fn peek_available(stream: &Stream) -> Result<u32, IpcError> {
    use std::os::windows::io::AsRawHandle;

    let Stream::NamedPipe(pipe) = stream;
    let mut available = 0u32;
    // SAFETY: the stream owns this named-pipe handle for the call. A null buffer
    // with size 0 only queries how many bytes are queued.
    let ok = unsafe {
        PeekNamedPipe(
            pipe.inner().as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        return Ok(available);
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(232) => Ok(0),
        Some(109 | 233) => Err(IpcError::Disconnected),
        _ => Err(err.into()),
    }
}

#[cfg(windows)]
unsafe extern "system" {
    fn PeekNamedPipe(
        handle: *mut std::ffi::c_void,
        buffer: *mut std::ffi::c_void,
        buffer_size: u32,
        bytes_read: *mut u32,
        bytes_available: *mut u32,
        bytes_left: *mut u32,
    ) -> i32;
}

#[cfg(windows)]
fn sleep_until(deadline: Instant) {
    let slice = Duration::from_millis(5).min(deadline.saturating_duration_since(Instant::now()));
    if !slice.is_zero() {
        std::thread::sleep(slice);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_client_and_server_messages() {
        let client = ClientMessage::Query {
            id: 3,
            raw: "记事".to_string(),
            cursor: 2,
            tab_complete: false,
        };
        let bytes = encode_client(&client).unwrap();
        assert_eq!(decode_client(&bytes).unwrap(), client);

        let server = ServerMessage::Results {
            id: 3,
            candidates: vec![Candidate {
                id: "notepad".to_string(),
                title: "记事本".to_string(),
                subtitle: Some("应用".to_string()),
                domain: DomainKind::App,
                action_hint: None,
                score: 1.0,
            }],
            hint: None,
        };
        let bytes = encode_server(&server).unwrap();
        assert_eq!(decode_server(&bytes).unwrap(), server);

        let custom = Candidate {
            id: "x".to_string(),
            title: "自定义".to_string(),
            subtitle: None,
            domain: DomainKind::Custom("demo".to_string()),
            action_hint: Some("open".to_string()),
            score: 0.5,
        };
        let message = ServerMessage::Results {
            id: 1,
            candidates: vec![custom],
            hint: Some("没有匹配".to_string()),
        };
        let bytes = encode_server(&message).unwrap();
        assert_eq!(decode_server(&bytes).unwrap(), message);
    }

    #[test]
    fn rejects_missing_and_mismatched_versions() {
        let missing = decode_client(br#"{"type":"ping","id":1}"#).unwrap_err();
        assert!(missing.to_string().contains("版本"));

        let ping = ClientMessage::Ping { id: 7 };
        let bytes = encode_client_version(&ping, 99).unwrap();
        let mismatch = decode_client(&bytes).unwrap_err();
        let text = mismatch.to_string();
        assert!(text.contains('9') && text.contains('1'), "{text}");
    }

    #[test]
    fn rejects_oversized_frame_length() {
        let err = checked_len(MAX_FRAME_BYTES + 1).unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge(len) if len == MAX_FRAME_BYTES + 1));
        assert!(checked_len(MAX_FRAME_BYTES).is_ok());
    }
}
