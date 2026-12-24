// Strict localhost-only UDP datagram & RFC 6455 WebSocket client for desktop companion
// bridges (XSOverlay, OrbolayBridge, MusicControls Tidal WS). Zero external crate deps.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const MAX_FRAME_BYTES: usize = 1 << 20; // 1 MiB safety cap per WS frame
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const FRAME_READ_DEADLINE: Duration = Duration::from_secs(5);

pub type EventSink = Arc<dyn Fn(u64, &str, Value) + Send + Sync>;

struct WsConn {
    owner: String,
    stream: Arc<Mutex<TcpStream>>,
    closed: Arc<AtomicBool>,
}

#[derive(Default)]
struct SocketRegistry {
    sockets: HashMap<u64, WsConn>,
    pending: HashMap<u64, String>,
    owner_gens: HashMap<String, u64>,
}

static NEXT_WS_ID: AtomicU64 = AtomicU64::new(1);
static SOCKETS: Mutex<Option<SocketRegistry>> = Mutex::new(None);

fn with_registry<R>(f: impl FnOnce(&mut SocketRegistry) -> R) -> R {
    let mut guard = SOCKETS.lock().unwrap_or_else(|e| e.into_inner());
    let reg = guard.get_or_insert_with(SocketRegistry::default);
    f(reg)
}

fn is_owner_cancelled(owner: &str, generation: u64) -> bool {
    with_registry(|r| r.owner_gens.get(owner).copied().unwrap_or(0) != generation)
}

fn is_pending_cancelled(owner: &str, generation: u64, id: u64) -> bool {
    with_registry(|r| r.owner_gens.get(owner).copied().unwrap_or(0) != generation || !r.pending.contains_key(&id))
}

#[derive(Clone, Copy)]
enum LoopbackScheme {
    Http,
    Ws,
}

impl LoopbackScheme {
    fn prefix(self) -> &'static str {
        match self {
            Self::Http => "http://",
            Self::Ws => "ws://",
        }
    }

    fn takes_bare_ipv6_loopback(self) -> bool {
        match self {
            Self::Http => false,
            Self::Ws => true,
        }
    }
}

enum LoopbackError<'a> {
    Scheme,
    Userinfo(&'a str),
    Bracket(&'a str),
    Host(&'a str),
    Port(&'a str),
}

struct LoopbackAuthority<'a> {
    host: &'a str,
    port: Option<u16>,
}

impl LoopbackAuthority<'_> {
    fn ip(&self) -> IpAddr {
        if self.host == "::1" {
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        } else {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        }
    }
}

fn parse_loopback_authority(
    authority: &str,
    scheme: LoopbackScheme,
) -> Result<LoopbackAuthority<'_>, LoopbackError<'_>> {
    if authority.contains('@') {
        return Err(LoopbackError::Userinfo(authority));
    }
    let (host, after_host, ipv6) = match authority.strip_prefix('[') {
        Some(bracketed) => {
            let (host, after_host) = bracketed.split_once(']').ok_or(LoopbackError::Bracket(authority))?;
            (host, after_host, true)
        }
        None if scheme.takes_bare_ipv6_loopback() && authority.starts_with("::1:") => {
            let (host, after_host) = authority.split_at("::1".len());
            (host, after_host, true)
        }
        None => {
            let (host, after_host) = authority.split_at(authority.find(':').unwrap_or(authority.len()));
            (host, after_host, false)
        }
    };
    let loopback = if ipv6 {
        host == "::1"
    } else {
        host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
    };
    if !loopback {
        return Err(LoopbackError::Host(authority));
    }
    let port = match after_host {
        "" => None,
        _ => {
            let digits = after_host.strip_prefix(':').ok_or(LoopbackError::Bracket(authority))?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(LoopbackError::Port(authority));
            }
            Some(digits.parse().map_err(|_| LoopbackError::Port(authority))?)
        }
    };
    Ok(LoopbackAuthority { host, port })
}

fn parse_loopback_url(url: &str, scheme: LoopbackScheme) -> Result<(LoopbackAuthority<'_>, &str), LoopbackError<'_>> {
    let after_scheme = url.strip_prefix(scheme.prefix()).ok_or(LoopbackError::Scheme)?;
    let (authority, rest) = after_scheme.split_at(after_scheme.find(['/', '?', '#']).unwrap_or(after_scheme.len()));
    Ok((parse_loopback_authority(authority, scheme)?, rest))
}

pub fn is_loopback_http_url(url: &str) -> bool {
    parse_loopback_url(url, LoopbackScheme::Http).is_ok()
}

pub(crate) fn parse_localhost_ws_url(url: &str) -> Result<(SocketAddr, String, String), String> {
    let (authority, rest) = parse_loopback_url(url.trim(), LoopbackScheme::Ws).map_err(|error| match error {
        LoopbackError::Scheme => {
            "localSocket only supports ws://localhost, ws://127.0.0.1 or ws://[::1] URLs".to_owned()
        }
        LoopbackError::Userinfo(authority) => format!("localSocket refuses a user name or password in {authority}"),
        LoopbackError::Bracket(authority) => format!("localSocket found a malformed IPv6 address in {authority}"),
        LoopbackError::Host(authority) => format!("localSocket refuses the non-localhost host {authority}"),
        LoopbackError::Port(authority) => format!("invalid port number in {authority}"),
    })?;
    let path = if rest.is_empty() { "/" } else { rest };
    if !path.starts_with('/') || path.chars().any(|c| c.is_whitespace() || c.is_ascii_control()) {
        return Err("invalid path in local ws URL".to_owned());
    }
    let port = authority.port.ok_or("port is required in local ws URL")?;
    if port == 0 {
        return Err("port must be >= 1".to_owned());
    }
    let host = authority.host;
    let host_header = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    Ok((SocketAddr::new(authority.ip(), port), host_header, path.to_owned()))
}

pub fn send_udp(port: u16, payload: &[u8]) -> Result<usize, String> {
    if port == 0 {
        return Err("UDP port must be >= 1".to_owned());
    }
    if payload.len() > 65_000 {
        return Err("UDP payload exceeds safe datagram size".to_owned());
    }
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    sock.send_to(payload, addr).map_err(|e| e.to_string())
}

pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn write_client_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(14);
    header.push(0x80 | (opcode & 0x0f));
    let len = payload.len();
    if len < 126 {
        header.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        header.push(0x80 | 126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(0x80 | 127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0x5a5a_1234);
    let mask = seed.to_ne_bytes();
    header.extend_from_slice(&mask);
    stream.write_all(&header)?;
    let masked: Vec<u8> = payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]).collect();
    stream.write_all(&masked)?;
    stream.flush()
}

enum FrameRead {
    Frame(bool, u8, Vec<u8>),
    Idle,
    Closed,
}

fn read_exact_with_deadline(
    stream: &mut TcpStream,
    mut buf: &mut [u8],
    closed: &AtomicBool,
    deadline: Instant,
) -> std::io::Result<()> {
    while !buf.is_empty() {
        if closed.load(Ordering::Acquire) {
            return Err(std::io::Error::new(std::io::ErrorKind::ConnectionAborted, "ws closed"));
        }
        match stream.read(buf) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "unexpected EOF reading ws frame",
                ));
            }
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                if Instant::now() >= deadline {
                    return Err(e);
                }
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn read_server_frame(stream: &mut TcpStream, closed: &AtomicBool) -> std::io::Result<FrameRead> {
    let mut head = [0u8; 2];
    loop {
        match stream.read(&mut head[..1]) {
            Ok(0) => return Ok(FrameRead::Closed),
            Ok(1) => break,
            Ok(_) => unreachable!(),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                return Ok(FrameRead::Idle);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                ) =>
            {
                return Ok(FrameRead::Closed);
            }
            Err(e) => return Err(e),
        }
    }
    let deadline = Instant::now() + FRAME_READ_DEADLINE;
    read_exact_with_deadline(stream, &mut head[1..2], closed, deadline)?;
    let fin = (head[0] & 0x80) != 0;
    let opcode = head[0] & 0x0f;
    let masked = (head[1] & 0x80) != 0;
    let mut len = u64::from(head[1] & 0x7f);
    if len == 126 {
        let mut ext = [0u8; 2];
        read_exact_with_deadline(stream, &mut ext, closed, deadline)?;
        len = u64::from(u16::from_be_bytes(ext));
    } else if len == 127 {
        let mut ext = [0u8; 8];
        read_exact_with_deadline(stream, &mut ext, closed, deadline)?;
        len = u64::from_be_bytes(ext);
    }
    if len > MAX_FRAME_BYTES as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "ws frame too large",
        ));
    }
    let mask = if masked {
        let mut m = [0u8; 4];
        read_exact_with_deadline(stream, &mut m, closed, deadline)?;
        Some(m)
    } else {
        None
    };
    let mut buf = vec![0u8; len as usize];
    if len > 0 {
        read_exact_with_deadline(stream, &mut buf, closed, deadline)?;
    }
    if let Some(m) = mask {
        for (i, b) in buf.iter_mut().enumerate() {
            *b ^= m[i & 3];
        }
    }
    Ok(FrameRead::Frame(fin, opcode, buf))
}

pub fn connect_ws(owner: &str, url: &str, sink: EventSink) -> Result<u64, String> {
    let (addr, host_header, path) = parse_localhost_ws_url(url)?;
    let id = NEXT_WS_ID.fetch_add(1, Ordering::Relaxed);
    let owner_owned = owner.to_owned();
    let generation = with_registry(|r| {
        if r.pending.values().filter(|name| name.as_str() == owner).count()
            + r.sockets.values().filter(|conn| conn.owner == owner).count()
            >= 8
        {
            return Err("too many local WebSockets");
        }
        r.pending.insert(id, owner_owned.clone());
        Ok(r.owner_gens.get(owner).copied().unwrap_or(0))
    })?;

    std::thread::spawn(move || {
        struct PendingGuard(u64);
        impl Drop for PendingGuard {
            fn drop(&mut self) {
                with_registry(|r| {
                    r.pending.remove(&self.0);
                });
            }
        }
        let pending_guard = PendingGuard(id);

        let emit = |event: &str, payload: Value| {
            if !is_owner_cancelled(&owner_owned, generation) {
                sink(id, event, payload);
            }
        };
        let emit_pending = |event: &str, payload: Value| {
            if !is_pending_cancelled(&owner_owned, generation, id) {
                sink(id, event, payload);
            }
        };
        if is_pending_cancelled(&owner_owned, generation, id) {
            return;
        }
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
            emit_pending("error", json!({ "message": format!("failed to connect to {addr}") }));
            emit_pending("close", json!({ "code": 1006 }));
            return;
        };
        if is_pending_cancelled(&owner_owned, generation, id) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return;
        }
        let _ = stream.set_read_timeout(Some(CONNECT_TIMEOUT));
        let _ = stream.set_write_timeout(Some(CONNECT_TIMEOUT));

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
            .to_le_bytes();
        let ws_key = base64_encode(&nonce);
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        if stream.write_all(req.as_bytes()).is_err() || stream.flush().is_err() {
            emit_pending("error", json!({ "message": "failed to write WebSocket handshake" }));
            emit_pending("close", json!({ "code": 1006 }));
            return;
        }

        // Read HTTP 101 response headers
        let mut resp = Vec::with_capacity(512);
        let mut byte = [0u8; 1];
        while resp.len() < 8192 {
            if is_pending_cancelled(&owner_owned, generation, id) {
                let _ = stream.shutdown(std::net::Shutdown::Both);
                return;
            }
            match stream.read(&mut byte) {
                Ok(1) => {
                    resp.push(byte[0]);
                    if resp.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                _ => {
                    emit_pending("error", json!({ "message": "WebSocket handshake failed" }));
                    emit_pending("close", json!({ "code": 1006 }));
                    return;
                }
            }
        }
        if !resp.ends_with(b"\r\n\r\n") {
            emit_pending("error", json!({ "message": "WebSocket handshake headers too large" }));
            emit_pending("close", json!({ "code": 1006 }));
            return;
        }
        let resp_str = String::from_utf8_lossy(&resp);
        let mut lines = resp_str.split("\r\n");
        let status_line = lines.next().unwrap_or_default();
        let has_101 = status_line.starts_with("HTTP/1.1 101 ") || status_line.starts_with("HTTP/1.0 101 ");
        let has_upgrade = lines.any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("upgrade") && v.to_ascii_lowercase().contains("websocket")
            })
        });
        if !has_101 || !has_upgrade {
            emit_pending("error", json!({ "message": "WebSocket upgrade rejected" }));
            emit_pending("close", json!({ "code": 1006 }));
            return;
        }

        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        let Ok(mut reader) = stream.try_clone() else {
            emit_pending("error", json!({ "message": "failed to clone socket" }));
            emit_pending("close", json!({ "code": 1006 }));
            return;
        };

        let closed = Arc::new(AtomicBool::new(false));
        let writer = Arc::new(Mutex::new(stream));
        let inserted = with_registry(|r| {
            let was_pending = r.pending.remove(&id).is_some();
            if !was_pending || r.owner_gens.get(&owner_owned).copied().unwrap_or(0) != generation {
                return false;
            }
            r.sockets.insert(
                id,
                WsConn {
                    owner: owner_owned.clone(),
                    stream: writer.clone(),
                    closed: closed.clone(),
                },
            );
            true
        });
        std::mem::forget(pending_guard);
        if !inserted {
            if let Ok(mut w) = writer.lock() {
                let _ = write_client_frame(&mut w, 0x8, &[]);
                let _ = w.shutdown(std::net::Shutdown::Both);
            }
            return;
        }
        emit("open", json!({}));

        let mut text_frag: Option<Vec<u8>> = None;
        while !closed.load(Ordering::Acquire) {
            match read_server_frame(&mut reader, &closed) {
                Ok(FrameRead::Idle) => continue,
                Ok(FrameRead::Frame(fin, 0x1, data)) => {
                    if fin {
                        text_frag = None;
                        let text = String::from_utf8_lossy(&data).into_owned();
                        emit("message", json!({ "data": text }));
                    } else {
                        text_frag = Some(data);
                    }
                }
                Ok(FrameRead::Frame(fin, 0x0, data)) => {
                    if let Some(buf) = text_frag.as_mut() {
                        if buf.len().saturating_add(data.len()) > MAX_FRAME_BYTES {
                            break;
                        }
                        buf.extend_from_slice(&data);
                        if fin {
                            let full = text_frag.take().unwrap_or_default();
                            let text = String::from_utf8_lossy(&full).into_owned();
                            emit("message", json!({ "data": text }));
                        }
                    }
                }
                Ok(FrameRead::Frame(_, 0x9, ping)) => {
                    if let Ok(mut w) = writer.lock() {
                        let _ = write_client_frame(&mut w, 0xA, &ping);
                    }
                }
                Ok(FrameRead::Frame(_, 0x8, _)) | Ok(FrameRead::Closed) => break,
                Ok(FrameRead::Frame(_, 0xA, _)) => {}
                Ok(FrameRead::Frame(_, opcode, _)) => {
                    if opcode < 0x8 {
                        text_frag = None;
                    }
                }
                Err(_) => break,
            }
        }

        closed.store(true, Ordering::Release);
        with_registry(|r| {
            r.sockets.remove(&id);
        });
        emit("close", json!({ "code": 1000 }));
    });

    Ok(id)
}

pub fn send_ws(owner: &str, id: u64, text: &str) -> Result<(), String> {
    let stream = with_registry(|r| {
        r.sockets
            .get(&id)
            .filter(|c| c.owner == owner && !c.closed.load(Ordering::Acquire))
            .map(|c| c.stream.clone())
    })
    .ok_or_else(|| "local WebSocket is not open".to_owned())?;
    let mut guard = stream.lock().map_err(|_| "socket lock poisoned".to_owned())?;
    write_client_frame(&mut guard, 0x1, text.as_bytes()).map_err(|e| e.to_string())
}

pub fn close_ws(owner: &str, id: u64) -> bool {
    let (removed, cancelled_pending) = with_registry(|r| {
        if r.sockets.get(&id).is_some_and(|c| c.owner == owner) {
            (r.sockets.remove(&id), false)
        } else if r.pending.get(&id).is_some_and(|o| o == owner) {
            r.pending.remove(&id);
            (None, true)
        } else {
            (None, false)
        }
    });
    if let Some(conn) = removed {
        conn.closed.store(true, Ordering::Release);
        if let Ok(mut w) = conn.stream.lock() {
            let _ = write_client_frame(&mut w, 0x8, &[]);
            let _ = w.shutdown(std::net::Shutdown::Both);
        }
        true
    } else {
        cancelled_pending
    }
}

pub fn clear_owner(owner: &str) {
    let conns: Vec<WsConn> = with_registry(|r| {
        let generation = r.owner_gens.entry(owner.to_owned()).or_insert(0);
        *generation = generation.wrapping_add(1);
        r.pending.retain(|_, o| o != owner);
        let ids: Vec<u64> = r
            .sockets
            .iter()
            .filter_map(|(id, c)| (c.owner == owner).then_some(*id))
            .collect();
        ids.into_iter().filter_map(|id| r.sockets.remove(&id)).collect()
    });
    for conn in conns {
        conn.closed.store(true, Ordering::Release);
        if let Ok(mut w) = conn.stream.lock() {
            let _ = write_client_frame(&mut w, 0x8, &[]);
            let _ = w.shutdown(std::net::Shutdown::Both);
        }
    }
}

#[cfg(test)]
pub fn active_count() -> usize {
    with_registry(|r| r.sockets.len())
}

#[cfg(test)]
pub(crate) const LOOPBACK_HTTP_CASES: &[(&str, bool)] = &[
    ("http://localhost", true),
    ("http://localhost/", true),
    ("http://localhost:8080/path?x#y", true),
    ("http://LOCALHOST/", true),
    ("http://LocalHost:8080/", true),
    ("http://localhost:000080/", true),
    ("http://localhost/@evil.test", true),
    ("http://127.0.0.1/", true),
    ("http://127.0.0.1:24050", true),
    ("http://127.0.0.1?x=1", true),
    ("http://[::1]:8080/", true),
    ("http://[::1]#top", true),
    ("http://127.0.0.1:1@example.com/", false),
    ("http://localhost@evil.test/", false),
    ("http://user:pass@localhost/", false),
    ("http://localhost:80@evil.test/", false),
    ("http://127.0.0.1.evil.test/", false),
    ("http://localhost.evil.test/", false),
    ("http://127.1/", false),
    ("http://0x7f.0.0.1/", false),
    ("http://127.0.0.2/", false),
    ("http://[::2]/", false),
    ("http://[::1/", false),
    ("http://::1/", false),
    ("http://localhost:/", false),
    ("http://localhost:abc/", false),
    ("http://localhost:+80/", false),
    ("http://localhost:65536/", false),
    ("http://localhost:8080:80/", false),
    ("http://localhost\\@evil.test/", false),
    ("HTTP://localhost/", false),
    ("localhost:8080", false),
    ("//localhost/", false),
    ("ws://localhost:8080/", false),
    ("http://", false),
    ("", false),
];

#[cfg(test)]
mod tests {
    use super::{LOOPBACK_HTTP_CASES, LoopbackScheme, parse_localhost_ws_url, parse_loopback_url};

    #[test]
    fn loopback_http_urls_match_the_table() {
        for &(url, expected) in LOOPBACK_HTTP_CASES {
            assert_eq!(parse_loopback_url(url, LoopbackScheme::Http).is_ok(), expected, "{url}");
        }
    }

    #[test]
    fn local_ws_urls_need_a_loopback_host_and_a_port() {
        let (addr, host_header, path) = parse_localhost_ws_url("ws://[::1]:8080").expect("ipv6 loopback");
        assert_eq!(
            (addr.to_string(), host_header, path),
            ("[::1]:8080".to_owned(), "[::1]:8080".to_owned(), "/".to_owned())
        );
        let (addr, host_header, path) = parse_localhost_ws_url(" ws://LOCALHOST:24123/?client=a ").expect("localhost");
        assert_eq!(
            (addr.to_string(), host_header, path),
            (
                "127.0.0.1:24123".to_owned(),
                "LOCALHOST:24123".to_owned(),
                "/?client=a".to_owned()
            )
        );
        let (addr, host_header, path) =
            parse_localhost_ws_url("ws://::1:24050/websocket/v2").expect("bare ipv6 loopback");
        assert_eq!(
            (addr.to_string(), host_header, path),
            (
                "[::1]:24050".to_owned(),
                "[::1]:24050".to_owned(),
                "/websocket/v2".to_owned()
            )
        );
        for (url, error) in [
            (
                "http://localhost:8080/",
                "localSocket only supports ws://localhost, ws://127.0.0.1 or ws://[::1] URLs",
            ),
            (
                "ws://127.0.0.1:1@example.com:8080/",
                "localSocket refuses a user name or password in 127.0.0.1:1@example.com:8080",
            ),
            ("ws://::2:8080/", "localSocket refuses the non-localhost host ::2:8080"),
            (
                "ws://::1:8080@evil.test/",
                "localSocket refuses a user name or password in ::1:8080@evil.test",
            ),
            ("ws://::1/", "localSocket refuses the non-localhost host ::1"),
            (
                "ws://[::1:8080/",
                "localSocket found a malformed IPv6 address in [::1:8080",
            ),
            (
                "ws://[::1]x:8080/",
                "localSocket found a malformed IPv6 address in [::1]x:8080",
            ),
            ("ws://localhost:99999/", "invalid port number in localhost:99999"),
            ("ws://localhost:+8080/", "invalid port number in localhost:+8080"),
            (
                "ws://8.8.8.8:8080/",
                "localSocket refuses the non-localhost host 8.8.8.8:8080",
            ),
            ("ws://localhost/", "port is required in local ws URL"),
            ("ws://localhost:0/", "port must be >= 1"),
        ] {
            assert_eq!(parse_localhost_ws_url(url).err().as_deref(), Some(error), "{url}");
        }
    }
}
