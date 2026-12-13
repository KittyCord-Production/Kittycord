//! Localhost-only HTTP debug shell on `127.0.0.1:4242`, for `adb forward
//! tcp:4242 tcp:4242` on a phone. The platform adds its own endpoints through
//! [`crate::Platform::route`].
//!
//! Only requests from its own origin, or from outside a browser, get through,
//! since `/eval` runs with the Discord session.

use std::{
   collections::{
      HashMap,
      VecDeque,
   },
   io::{
      BufRead,
      BufReader,
      Read,
      Write,
   },
   net::{
      SocketAddr,
      TcpListener,
      TcpStream,
   },
   path::Path,
   sync::{
      LazyLock,
      Mutex,
      MutexGuard,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicU8,
         AtomicU64,
         Ordering,
      },
   },
   thread,
   time::{
      Duration,
      SystemTime,
      UNIX_EPOCH,
   },
};

use serde::{
   Deserialize,
   Serialize,
};
use serde_json::value::RawValue;

use crate::{
   Chosen,
   Control,
   MountSlot,
   PluginInfo,
   Setting,
   update::{
      self,
      Catalog,
      Listed,
   },
};

pub const ADDR: &str = "127.0.0.1:4242";
const MAX_BODY: usize = 4 << 20;
const MAX_EVENTS_LOG: usize = 256;

static SHELL: Mutex<Shell> = Mutex::new(Shell::Off);
/// [`Shell::bits`] of `SHELL`, which only [`enter`] stores. Trace producers
/// read it on every event, so the path that records nothing takes no lock.
static BITS: AtomicU8 = AtomicU8::new(0);
/// The user's switch is on.
const ON: u8 = 1;
/// The listener thread is up.
const BOUND: u8 = 2;

static EVENTS: Ring = Ring::new(MAX_EVENTS_LOG);

/// The last entries of a debug log, as JSON.
pub struct Ring {
   entries: LazyLock<Mutex<VecDeque<Box<RawValue>>>>,
   max:     usize,
   next:    AtomicU64,
}

/// A [`Ring`] entry with what tells it apart from an identical one: its
/// place in the ring's order and the Unix time in milliseconds it came in.
#[derive(Serialize)]
struct Stamped<'a, T> {
   id:    u64,
   time:  u64,
   #[serde(flatten)]
   entry: &'a T,
}

impl Ring {
   #[must_use]
   pub const fn new(max: usize) -> Self {
      Self {
         entries: LazyLock::new(|| Mutex::new(VecDeque::new())),
         max,
         next: AtomicU64::new(1),
      }
   }

   /// Keeps `entry` while the debug shell listens, dropping the oldest past
   /// the capacity.
   pub fn push(&self, entry: &impl Serialize) {
      if !listening() {
         return;
      }
      let time = SystemTime::now()
         .duration_since(UNIX_EPOCH)
         .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX));
      let entry = match serde_json::value::to_raw_value(&Stamped {
         id: self.next.fetch_add(1, Ordering::Relaxed),
         time,
         entry,
      }) {
         Ok(entry) => entry,
         Err(err) => {
            log::warn!("remote: a debug entry did not serialize: {err}");
            return;
         },
      };
      let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
      if entries.len() == self.max {
         entries.pop_front();
      }
      entries.push_back(entry);
   }

   pub fn clear(&self) {
      self
         .entries
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .clear();
   }

   /// The newest entries, filtered by the `match` and `limit` query
   /// parameters.
   #[must_use]
   pub fn recent(&self, query: &str, default_limit: usize) -> Reply {
      let filter = query_param(query, "match");
      let limit = query_param(query, "limit")
         .and_then(|limit| limit.parse::<usize>().ok())
         .unwrap_or(default_limit);
      ok_json(
         &self
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .rev()
            .filter(|entry| {
               filter
                  .as_ref()
                  .is_none_or(|needle| entry.get().contains(needle.as_str()))
            })
            .take(limit)
            .collect::<Vec<_>>(),
      )
   }
}

/// A status line, a content type and a body.
pub type Reply = (&'static str, &'static str, Vec<u8>);

/// An event for the debug ring buffer. Never put HTTP headers, bodies,
/// message content or credentials in one.
#[derive(Serialize)]
#[serde(tag = "source", rename_all = "camelCase")]
pub enum Trace<'a> {
   /// A gateway event, by name, payload size and what it is about.
   Gateway {
      event: &'a str,
      bytes: usize,
      #[serde(flatten)]
      about: About,
   },
   /// One of Discord's own API requests.
   Http {
      method: &'a str,
      path:   &'a str,
      bytes:  usize,
   },
}

/// What a gateway event is about: the ids at the top of its payload, and of
/// the user or author it carries, and a presence's status. Never text a
/// person wrote or a name, so it fits a [`Trace`].
#[derive(Default, PartialEq, Eq, Debug, Serialize)]
pub struct About {
   #[serde(skip_serializing_if = "Option::is_none")]
   guild:   Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   channel: Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   user:    Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   message: Option<String>,
   /// The payload's own `id`, which names the message, role, channel or
   /// whatever else the event is about. Not `id`, which is the entry's.
   #[serde(skip_serializing_if = "Option::is_none")]
   object:  Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   status:  Option<String>,
}

impl About {
   /// Reads `payload`'s top level, leaving out what does not parse.
   #[must_use]
   pub fn of(payload: &str) -> Self {
      let Ok(top) = serde_json::from_str::<HashMap<&str, &RawValue>>(payload) else {
         return Self::default();
      };
      let text = |key: &str| top.get(key).and_then(|raw| serde_json::from_str(raw.get()).ok());
      let id_in = |key: &str| {
         let object: HashMap<&str, &RawValue> = serde_json::from_str(top.get(key)?.get()).ok()?;
         serde_json::from_str(object.get("id")?.get()).ok()
      };
      Self {
         guild:   text("guild_id"),
         channel: text("channel_id"),
         user:    text("user_id").or_else(|| id_in("author")).or_else(|| id_in("user")),
         message: text("message_id"),
         object:  text("id"),
         status:  text("status"),
      }
   }
}

/// Records `trace` into the debug event log while the debug shell listens.
pub fn record(trace: &impl Serialize) {
   EVENTS.push(trace);
}

/// Empties the debug event log.
pub fn clear_events() {
   EVENTS.clear();
}

/// The user's switch and the listener thread together. `Armed` is on without a
/// listener, `Stopping` is off with the listener thread still running. Only
/// that thread leaves `Stopping`, so turning the shell back on before it
/// notices keeps the same listener.
enum Shell {
   Off,
   Armed,
   Listening(SocketAddr),
   Stopping(SocketAddr),
}

impl Shell {
   const fn bits(&self) -> u8 {
      match self {
         Self::Off => 0,
         Self::Armed => ON,
         Self::Listening(_) => ON | BOUND,
         Self::Stopping(_) => BOUND,
      }
   }
}

fn shell() -> MutexGuard<'static, Shell> {
   SHELL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Moves the shell to `next`. Every change of state goes through here, so
/// [`enabled`] and [`listening`] never disagree with it.
fn enter(state: &mut Shell, next: Shell) {
   BITS.store(next.bits(), Ordering::Relaxed);
   *state = next;
}

/// Whether the user's switch is on, with or without a listener.
#[must_use]
pub fn enabled() -> bool {
   BITS.load(Ordering::Relaxed) & ON != 0
}

/// Whether the switch is on and a listener is up to read what is recorded.
///
/// Producers record on this and not on [`enabled`]: desktop restores the
/// saved switch at every start and listens only once `DevTools` opens. A
/// phone binds at launch whenever the switch is on, so there the switch
/// alone counts and what plugins do while starting is still recorded.
#[must_use]
pub fn listening() -> bool {
   let bits = BITS.load(Ordering::Relaxed);
   if cfg!(any(target_os = "android", target_os = "ios")) {
      bits & ON != 0
   } else {
      bits == ON | BOUND
   }
}

/// Flips the switch without starting a listener.
pub fn set_flag(on: bool) {
   let mut state = shell();
   let next = match (on, &*state) {
      (true, Shell::Off | Shell::Armed) => Shell::Armed,
      (true, Shell::Listening(addr) | Shell::Stopping(addr)) => Shell::Listening(*addr),
      (false, Shell::Off | Shell::Armed) => Shell::Off,
      (false, Shell::Listening(addr) | Shell::Stopping(addr)) => Shell::Stopping(*addr),
   };
   enter(&mut state, next);
   drop(state);
   if !on {
      crate::traffic::clear();
   }
}

pub fn set_enabled(on: bool) {
   set_flag(on);
   ensure_started();
}

fn bound() -> Option<SocketAddr> {
   match *shell() {
      Shell::Listening(addr) | Shell::Stopping(addr) => Some(addr),
      Shell::Off | Shell::Armed => None,
   }
}

/// A random token every request must carry, once a platform asks for one.
static TOKEN: OnceLock<String> = OnceLock::new();
static TOKEN_FILE: OnceLock<std::path::PathBuf> = OnceLock::new();
/// The port `dev.ps1` and the token file are for. Another instance that starts
/// while this one runs binds the next port and hands off to this one.
const SHELL_PORT: u16 = 4242;
const TOKEN_COOKIE: &str = "sunbird_token";

/// Makes every request carry a random per-start token, and writes it to
/// `token_file` for local tools like `scripts/dev.ps1`.
///
/// The token comes as `?token=`, an `X-Sunbird-Token` header or the cookie
/// `/ui?token=` sets. Platforms whose shell is always on call this: any local
/// process or app could otherwise reach `/eval` and run JS with the session.
pub fn require_token(token_file: &Path) {
   TOKEN.get_or_init(random_token);
   let _ = TOKEN_FILE.set(token_file.to_owned());
   // The runtime may have started the shell before the platform asked for a
   // token.
   write_token_file();
}

/// Writes the token where `dev.ps1` reads it, once this process owns the
/// shell's port: a second launch that only hands off to the running client
/// would otherwise replace the token the running shell checks.
fn write_token_file() {
   use std::io::Write as _;
   let (Some(token), Some(token_file)) = (TOKEN.get(), TOKEN_FILE.get()) else {
      return;
   };
   let owns_port = bound().is_some_and(|addr| addr.port() == SHELL_PORT);
   if !owns_port {
      return;
   }
   let mut options = std::fs::OpenOptions::new();
   options.write(true).create(true).truncate(true);
   // Other users on the machine must not read it out of a shared home; the
   // mode only applies to a new file.
   #[cfg(unix)]
   {
      let _ = std::fs::remove_file(token_file);
      std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
   }
   if let Err(err) = options
      .open(token_file)
      .and_then(|mut file| file.write_all(token.as_bytes()))
   {
      log::warn!("remote shell: writing {}: {err}", token_file.display());
   }
}

/// The dashboard's URL, with the token when one is required.
#[must_use]
pub fn dashboard_url() -> String {
   let url = bound().map_or_else(
      || format!("http://{ADDR}/ui"),
      |addr| format!("http://{addr}/ui"),
   );
   match TOKEN.get() {
      Some(token) => format!("{url}?token={token}"),
      None => url,
   }
}

/// 128 bits from std's OS-seeded `SipHash` keys, so no RNG crate is needed.
#[must_use]
pub fn random_token() -> String {
   use std::{
      fmt::Write as _,
      hash::{
         BuildHasher,
         Hasher,
      },
   };
   let state = std::hash::RandomState::new();
   (0u64..2).fold(String::with_capacity(32), |mut out, at| {
      let mut hasher = state.build_hasher();
      hasher.write_u64(at);
      let _ = write!(out, "{:016x}", hasher.finish());
      out
   })
}

/// Compares in time independent of where the first difference is.
fn same_token(given: &str, token: &str) -> bool {
   given.len() == token.len()
      && given
         .bytes()
         .zip(token.bytes())
         .fold(0, |diff, (a, b)| diff | (a ^ b))
         == 0
}

/// Whether `req` carries `token`, and whether it came in the query.
fn token_given(req: &Request, token: &str) -> (bool, bool) {
   let in_query = req
      .query
      .split('&')
      .filter_map(|pair| pair.strip_prefix("token="))
      .any(|given| same_token(given, token));
   let elsewhere = req
      .token_header
      .as_deref()
      .is_some_and(|given| same_token(given, token))
      || req.cookie.as_deref().is_some_and(|cookie| {
         cookie
            .split(';')
            .filter_map(|pair| pair.trim().strip_prefix(TOKEN_COOKIE)?.strip_prefix('='))
            .any(|given| same_token(given, token))
      });
   (in_query || elsewhere, in_query)
}

fn bind_localhost() -> std::io::Result<(TcpListener, SocketAddr)> {
   for port in SHELL_PORT..=SHELL_PORT + 10 {
      if let Ok(listener) = TcpListener::bind(("127.0.0.1", port))
         && let Ok(addr) = listener.local_addr()
      {
         return Ok((listener, addr));
      }
   }
   let listener = TcpListener::bind("127.0.0.1:0")?;
   let addr = listener.local_addr()?;
   Ok((listener, addr))
}

pub fn ensure_started() {
   let mut state = shell();
   if !matches!(*state, Shell::Armed) {
      return;
   }
   let (listener, addr) = match bind_localhost() {
      Ok(bound) => bound,
      Err(err) => {
         log::error!("remote shell: bind 127.0.0.1 failed: {err}");
         return;
      },
   };
   enter(&mut state, Shell::Listening(addr));
   drop(state);
   write_token_file();
   let _ = listener.set_nonblocking(true);
   log::info!("debug shell listening on http://{addr}");

   thread::spawn(move || {
      loop {
         let mut state = shell();
         if matches!(*state, Shell::Stopping(_)) {
            enter(&mut state, Shell::Off);
            break;
         }
         drop(state);
         match listener.accept() {
            Ok((stream, _)) => {
               thread::spawn(move || handle(stream));
            },
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
               thread::sleep(Duration::from_millis(100));
            },
            Err(err) => {
               log::warn!("remote shell accept: {err}");
               thread::sleep(Duration::from_millis(250));
            },
         }
      }
      log::info!("remote shell stopped");
   });
}

/// A debug shell request.
pub struct Request {
   pub method:     String,
   pub path:       String,
   pub query:      String,
   pub accept:     String,
   host:           Option<String>,
   origin:         Option<String>,
   sec_fetch_site: Option<String>,
   cookie:         Option<String>,
   token_header:   Option<String>,
   pub body:       Vec<u8>,
}

fn is_loopback_host(host: &str) -> bool {
   let name = host.split(':').next().unwrap_or(host);
   name.eq_ignore_ascii_case("127.0.0.1") || name.eq_ignore_ascii_case("localhost")
}

/// Whether `origin` is this server's own, so another local web server's page
/// cannot drive it.
fn is_allowed_origin(origin: &str, port: u16) -> bool {
   origin
      .strip_prefix("http://")
      .and_then(|rest| rest.rsplit_once(':'))
      .is_some_and(|(host, at)| {
         (host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost"))
            && at.parse::<u16>() == Ok(port)
      })
}

const fn is_allowed_fetch_site(site: &str) -> bool {
   site.eq_ignore_ascii_case("same-origin") || site.eq_ignore_ascii_case("none")
}

fn handle(mut stream: TcpStream) {
   let port = stream.local_addr().map_or(0, |addr| addr.port());
   let _ = stream.set_nonblocking(false);
   let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
   let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

   let Ok(req) = read_request(&stream) else {
      return;
   };
   if req
      .host
      .as_deref()
      .is_some_and(|host| !is_loopback_host(host))
      || req
         .origin
         .as_deref()
         .is_some_and(|origin| !is_allowed_origin(origin, port))
      || req
         .sec_fetch_site
         .as_deref()
         .is_some_and(|site| !is_allowed_fetch_site(site))
   {
      let (status, content_type, response) = err("403 Forbidden", "loopback origin only");
      write_response(&mut stream, status, content_type, &response, None);
      return;
   }
   let mut cookie = None;
   if let Some(token) = TOKEN.get() {
      let (given, in_query) = token_given(&req, token);
      if !given {
         let (status, content_type, response) = err("403 Forbidden", "missing debug shell token");
         write_response(&mut stream, status, content_type, &response, None);
         return;
      }
      // The dashboard's own requests then carry the token without it in
      // every URL.
      if in_query {
         cookie = Some(format!(
            "{TOKEN_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/"
         ));
      }
   }
   let (status, content_type, response) = dispatch(&req);
   write_response(
      &mut stream,
      status,
      content_type,
      &response,
      cookie.as_deref(),
   );
}

fn write_response(
   stream: &mut TcpStream,
   status: &str,
   content_type: &str,
   response: &[u8],
   cookie: Option<&str>,
) {
   let cookie = cookie.map_or_else(String::new, |cookie| format!("Set-Cookie: {cookie}\r\n"));
   let header = format!(
      "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nCache-Control: \
       no-store\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n",
      response.len()
   );
   let _ = stream.write_all(header.as_bytes());
   let _ = stream.write_all(response);
}

fn read_request(stream: &TcpStream) -> std::io::Result<Request> {
   let mut reader = BufReader::new(stream);
   let mut request_line = String::new();
   if reader.read_line(&mut request_line)? == 0 {
      return Err(std::io::Error::new(
         std::io::ErrorKind::UnexpectedEof,
         "eof",
      ));
   }
   let mut parts = request_line.split_whitespace();
   let method = parts.next().unwrap_or_default().to_owned();
   let raw_path = parts.next().unwrap_or("/");
   let (path, query) = match raw_path.split_once('?') {
      Some((path, query)) => (path.to_owned(), query.to_owned()),
      None => (raw_path.to_owned(), String::new()),
   };

   let mut content_length: usize = 0;
   let mut accept = String::new();
   let mut host = None;
   let mut origin = None;
   let mut sec_fetch_site = None;
   let mut cookie = None;
   let mut token_header = None;
   loop {
      let mut line = String::new();
      if reader.read_line(&mut line)? == 0 {
         break;
      }
      let trimmed = line.trim_end_matches(['\r', '\n']);
      if trimmed.is_empty() {
         break;
      }
      if let Some((name, value)) = trimmed.split_once(':') {
         let name = name.trim();
         let value = value.trim();
         if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse::<usize>().unwrap_or(0).min(MAX_BODY);
         } else if name.eq_ignore_ascii_case("accept") {
            value.clone_into(&mut accept);
         } else if name.eq_ignore_ascii_case("host") {
            host = Some(value.to_owned());
         } else if name.eq_ignore_ascii_case("origin") {
            origin = Some(value.to_owned());
         } else if name.eq_ignore_ascii_case("sec-fetch-site") {
            sec_fetch_site = Some(value.to_owned());
         } else if name.eq_ignore_ascii_case("cookie") {
            cookie = Some(value.to_owned());
         } else if name.eq_ignore_ascii_case("x-sunbird-token") {
            token_header = Some(value.to_owned());
         }
      }
   }
   let mut body = vec![0u8; content_length];
   if content_length > 0 {
      reader.read_exact(&mut body)?;
   }
   Ok(Request {
      method,
      path,
      query,
      accept,
      host,
      origin,
      sec_fetch_site,
      cookie,
      token_header,
      body,
   })
}

/// Percent-decodes a URI component. A `%` not followed by two hex digits stays
/// as it is.
pub(crate) fn percent_decode(raw: &str) -> String {
   let bytes = raw.as_bytes();
   let mut out = Vec::with_capacity(bytes.len());
   let mut at = 0;
   while let Some(&byte) = bytes.get(at) {
      let escaped = bytes
         .get(at + 1..at + 3)
         .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
         .and_then(|hex| u8::from_str_radix(str::from_utf8(hex).ok()?, 16).ok());
      match (byte, escaped) {
         (b'%', Some(decoded)) => {
            out.push(decoded);
            at += 3;
         },
         (b'+', _) => {
            out.push(b' ');
            at += 1;
         },
         _ => {
            out.push(byte);
            at += 1;
         },
      }
   }
   String::from_utf8_lossy(&out).into_owned()
}

/// The percent-decoded value of `key`, as `encodeURIComponent` or a form wrote
/// it.
#[must_use]
pub fn query_param(query: &str, key: &str) -> Option<String> {
   let (_, raw) = query
      .split('&')
      .filter_map(|pair| pair.split_once('='))
      .find(|(name, _)| *name == key)?;
   Some(percent_decode(raw))
}

fn dispatch(req: &Request) -> Reply {
   if let Some(reply) = crate::platform().and_then(|platform| platform.route(req)) {
      return reply;
   }
   let method = req.method.as_str();
   let path = req.path.as_str();
   let query = req.query.as_str();
   let body = req.body.as_slice();

   match (method, path) {
      ("GET", "/favicon.ico") => ("204 No Content", "image/x-icon", Vec::new()),
      ("GET", "/" | "/status") => {
         let plugins = crate::plugins();
         ok_json(&Status {
            version:      crate::update::VERSION,
            staff:        crate::staff_enabled(),
            remote_shell: enabled(),
            plugins:      plugins.iter().map(PluginJson::from).collect(),
         })
      },
      ("GET", "/plugins") => {
         let plugins = crate::plugins();
         ok_json(&plugins.iter().map(PluginJson::from).collect::<Vec<_>>())
      },
      ("POST", "/plugins/reload-all") => {
         crate::reload_all();
         crate::refresh_settings();
         ok_json(&Done::Started)
      },
      ("GET", "/catalog") => catalog_state(),
      ("POST", "/catalog/refresh") => {
         update::fetch_catalog();
         ok_json(&Done::Started)
      },
      ("POST", "/catalog/install") => catalog_install(body),
      ("GET", "/logs") => {
         let mut lines = crate::console::lines();
         lines.reverse();
         let text = lines
            .into_iter()
            .map(|line| format!("{} [{}] {}", line.time, line.level, line.text))
            .collect::<Vec<_>>()
            .join("\n");
         ("200 OK", "text/plain; charset=utf-8", text.into_bytes())
      },
      ("POST", "/eval") => {
         let Ok(code) = std::str::from_utf8(body) else {
            return err("400 Bad Request", "eval body must be UTF-8");
         };
         match crate::evaluate_capture(code) {
            Ok(result) => ("200 OK", "text/plain; charset=utf-8", result.into_bytes()),
            Err(message) => err("500 Internal Server Error", &message),
         }
      },
      ("POST", "/complete") => complete(body),
      ("GET", "/events") => EVENTS.recent(query, 50),
      ("GET", "/http") => crate::traffic::list(),
      _ if method == "GET" && path.starts_with("/http/") => {
         crate::traffic::entry(&path["/http/".len()..])
      },
      ("POST", "/clear") => {
         clear_events();
         crate::traffic::clear();
         ok_json(&Done::Cleared)
      },
      ("GET", "/update") => update_state(),
      ("POST", "/update/check") => {
         crate::update::check_now();
         ok_json(&Done::Started)
      },
      ("POST", "/update/apply") => {
         crate::update::apply();
         ok_json(&Done::Started)
      },
      ("POST", "/debug/staff") => {
         let text = String::from_utf8_lossy(body);
         let on = matches!(text.trim(), "1" | "true" | "on");
         crate::set_staff_enabled(on);
         crate::refresh_settings();
         ok_json(&Done::Staff(crate::staff_enabled()))
      },
      _ if path.starts_with("/plugins/") => plugin_route(method, &path["/plugins/".len()..], body),
      _ => {
         let routes = crate::platform().map_or("", |platform| platform.routes());
         let help = format!(
            "endpoints: GET /status, GET /plugins, POST /plugins/reload-all, GET|PUT|DELETE \
             /plugins/<name>, POST /plugins/<name>/{{reload,enable,disable,setting,press}}, GET \
             /catalog, POST /catalog/{{refresh,install}}, GET /update, POST \
             /update/{{check,apply}}, POST /eval, POST /complete, GET /logs, GET /events[?match=&limit=], GET \
             /http[/<id>], POST /clear{routes}"
         );
         err("404 Not Found", &help)
      },
   }
}

/// The property names of `body`, a dotted path like `phoenix.discord` (the
/// globals when empty), as a JSON array for the console's completions. It
/// runs on every keystroke, so it stays out of the log and takes nothing but
/// a plain path.
fn complete(body: &[u8]) -> Reply {
   let path = std::str::from_utf8(body).unwrap_or_default().trim();
   let name = |part: &str| {
      part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
         && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
   };
   if !path.is_empty() && !path.split('.').all(name) {
      return err("400 Bad Request", "completions take a dotted path");
   }
   let base = if path.is_empty() { "globalThis" } else { path };
   let code = format!(
      "(() => {{ const names = new Set(); for (let at = {base}; at != null; at =        Object.getPrototypeOf(at)) for (const name of Object.getOwnPropertyNames(at))        names.add(name); return JSON.stringify([...names]); }})()"
   );
   let names = crate::engine()
      .and_then(|engine| engine.evaluate(&code).ok())
      .unwrap_or_else(|| "[]".to_owned());
   ("200 OK", "application/json", names.into_bytes())
}

#[derive(Serialize)]
struct Status<'a> {
   version:      &'static str,
   staff:        bool,
   remote_shell: bool,
   plugins:      Vec<PluginJson<'a>>,
}

/// A plugin and its state, for `/status` and `/plugins`.
#[derive(Serialize)]
struct PluginJson<'a> {
   name:        &'a str,
   enabled:     bool,
   supported:   bool,
   installed:   bool,
   error:       Option<&'a str>,
   version:     Option<&'a str>,
   author:      Option<&'a str>,
   description: Option<&'a str>,
   settings:    Vec<SettingJson<'a>>,
   permissions: Vec<GrantJson>,
}

#[derive(Serialize)]
struct GrantJson {
   label: &'static str,
   value: String,
}

#[derive(Serialize)]
struct ChoiceJson<'a> {
   value: &'a str,
   label: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ControlJson<'a> {
   Switch {
      value: bool,
   },
   Text {
      value: &'a str,
   },
   Secret {
      has_value: bool,
   },
   Select {
      value:   &'a str,
      options: Vec<ChoiceJson<'a>>,
   },
   Multiselect {
      value:   &'a [String],
      options: Vec<ChoiceJson<'a>>,
   },
   Number {
      value: f64,
   },
   Button,
   Notice {
      danger: bool,
   },
   Shortcut {
      value:   &'a str,
      default: &'a str,
   },
}

#[derive(Serialize)]
struct SettingJson<'a> {
   key:         &'a str,
   title:       &'a str,
   description: Option<&'a str>,
   #[serde(skip_serializing_if = "std::ops::Not::not")]
   multiline:   bool,
   #[serde(flatten)]
   control:     ControlJson<'a>,
}

fn choices_json(options: &[crate::Choice]) -> Vec<ChoiceJson<'_>> {
   options
      .iter()
      .map(|choice| {
         ChoiceJson {
            value: &choice.value,
            label: &choice.label,
         }
      })
      .collect()
}

impl<'a> From<&'a Setting> for SettingJson<'a> {
   fn from(setting: &'a Setting) -> Self {
      let control = match &setting.control {
         Control::Switch(value) => ControlJson::Switch { value: *value },
         Control::Text(value) => ControlJson::Text { value },
         Control::Secret(value) => {
            ControlJson::Secret {
               has_value: !value.is_empty(),
            }
         },
         Control::Select { options, chosen } => {
            ControlJson::Select {
               value:   chosen,
               options: choices_json(options),
            }
         },
         Control::Multi { options, chosen } => {
            ControlJson::Multiselect {
               value:   chosen,
               options: choices_json(options),
            }
         },
         Control::Number(value) => ControlJson::Number { value: *value },
         Control::Button => ControlJson::Button,
         Control::Notice { danger } => ControlJson::Notice { danger: *danger },
         Control::Shortcut { keys, default } => {
            ControlJson::Shortcut {
               value: keys,
               default,
            }
         },
      };
      Self {
         key: &setting.key,
         title: &setting.title,
         description: setting.description.as_deref(),
         multiline: setting.multiline,
         control,
      }
   }
}

impl<'a> From<&'a PluginInfo> for PluginJson<'a> {
   fn from(plugin: &'a PluginInfo) -> Self {
      Self {
         name:        &plugin.name,
         enabled:     plugin.state.is_on(),
         supported:   plugin.state.supported(),
         installed:   plugin.installed,
         error:       plugin.state.error(),
         version:     plugin.header.version.as_deref(),
         author:      plugin.header.author.as_deref(),
         description: plugin.header.description.as_deref(),
         settings:    plugin.settings.iter().map(SettingJson::from).collect(),
         permissions: plugin
            .permissions
            .iter()
            .map(|grant| {
               GrantJson {
                  label: grant.label(),
                  value: grant.to_string(),
               }
            })
            .collect(),
      }
   }
}

/// What a mutating endpoint did.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Done<'a> {
   Cleared,
   Started,
   Staff(bool),
   Installed(&'a str),
   Uninstalled(&'a str),
   Restored(&'a str),
   Reloaded(&'a str),
   Enabled(&'a str),
   Disabled(&'a str),
   Saved(&'a str),
   Pressed(&'a str),
   Button(MountSlot),
}

fn update_state() -> Reply {
   #[derive(Serialize)]
   struct Found {
      loader:  Option<String>,
      plugins: Vec<String>,
   }

   #[derive(Serialize)]
   struct State {
      version: &'static str,
      busy:    bool,
      status:  Option<String>,
      found:   Option<Found>,
   }

   ok_json(&State {
      version: crate::update::VERSION,
      busy:    crate::update::busy(),
      status:  crate::update::status(),
      found:   crate::update::found().map(|found| {
         Found {
            loader:  found.loader,
            plugins: found.plugins,
         }
      }),
   })
}

/// Installs a JS bundle, or a wasm component by its magic bytes.
fn install(name: &str, body: &[u8]) -> Reply {
   let saved = if body.starts_with(crate::WASM_MAGIC) {
      crate::save_wasm(name, body)
   } else {
      save_js(name, body)
   };
   match saved {
      Ok(()) => {
         crate::refresh_settings();
         ok_json(&Done::Installed(name))
      },
      Err(message @ crate::Error::PluginStart { .. }) => {
         err("422 Unprocessable Entity", &message.to_string())
      },
      Err(message @ crate::Error::Wasm(_)) => err("422 Unprocessable Entity", &message.to_string()),
      Err(crate::Error::NotUtf8 { .. }) => err("400 Bad Request", "plugin source must be UTF-8"),
      Err(message) => err("500 Internal Server Error", &message.to_string()),
   }
}

fn save_js(name: &str, body: &[u8]) -> Result<(), crate::Error> {
   let source = String::from_utf8(body.to_vec()).map_err(|_| {
      crate::Error::NotUtf8 {
         url: name.to_owned(),
      }
   })?;
   crate::save_source(name, source)
}

fn plugin_route(method: &str, rest: &str, body: &[u8]) -> Reply {
   let (raw_name, action) = rest
      .split_once('/')
      .map_or((rest, None), |(name, action)| (name, Some(action)));
   let name = percent_decode(raw_name);
   let name = name.as_str();
   let valid = !name.is_empty()
      && name
         .bytes()
         .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
   if !valid {
      return err("400 Bad Request", "invalid plugin name");
   }
   match (method, action) {
      ("GET", None) => {
         crate::source(name).map_or_else(
            || err("404 Not Found", "plugin not found"),
            |source| {
               (
                  "200 OK",
                  "text/javascript; charset=utf-8",
                  source.into_bytes(),
               )
            },
         )
      },
      ("PUT" | "POST", None) => install(name, body),
      ("DELETE", None) => {
         match crate::uninstall(name) {
            Ok(outcome) => {
               crate::refresh_settings();
               ok_json(&match outcome {
                  crate::Uninstalled::Removed => Done::Uninstalled(name),
                  crate::Uninstalled::RestoredBundled => Done::Restored(name),
               })
            },
            Err(message) => err("500 Internal Server Error", &message.to_string()),
         }
      },
      ("POST", Some("reload")) => {
         crate::reload(name);
         crate::refresh_settings();
         ok_json(&Done::Reloaded(name))
      },
      ("POST", Some(action @ ("enable" | "disable"))) => {
         let enabled = action == "enable";
         if let Err(error) = crate::try_set_enabled(name, enabled) {
            let status = match error {
               crate::ToggleError::Missing => "404 Not Found",
               crate::ToggleError::Unsupported => "409 Conflict",
            };
            return err(status, &error.to_string());
         }
         crate::refresh_settings();
         ok_json(&if enabled {
            Done::Enabled(name)
         } else {
            Done::Disabled(name)
         })
      },
      ("POST", Some("setting")) => {
         #[derive(Deserialize)]
         struct SetRequest {
            key:   String,
            value: Chosen,
         }
         let Ok(req) = serde_json::from_slice::<SetRequest>(body) else {
            return err("400 Bad Request", "expected JSON {key, value}");
         };
         crate::set_setting(name, &req.key, req.value);
         crate::refresh_settings();
         ok_json(&Done::Saved(&req.key))
      },
      ("POST", Some("press")) => {
         #[derive(Deserialize)]
         struct PressRequest {
            key: String,
         }
         let Ok(req) = serde_json::from_slice::<PressRequest>(body) else {
            return err("400 Bad Request", "expected JSON {key}");
         };
         crate::press(name, &req.key);
         ok_json(&Done::Pressed(&req.key))
      },
      ("GET", Some("buttons")) => ok_json(&crate::wasm_slots(name)),
      ("POST", Some("buttons")) => {
         #[derive(Deserialize)]
         struct ButtonRequest {
            slot: MountSlot,
         }
         let Ok(req) = serde_json::from_slice::<ButtonRequest>(body) else {
            return err("400 Bad Request", "expected JSON {slot}");
         };
         if !crate::wasm_slot_press(name, req.slot) {
            return err("404 Not Found", "the plugin has no button in that slot");
         }
         ok_json(&Done::Button(req.slot))
      },
      _ => err("404 Not Found", "unknown plugin route"),
   }
}

fn catalog_state() -> Reply {
   #[derive(Serialize)]
   #[serde(tag = "state", rename_all = "lowercase")]
   enum CatalogJson {
      Unfetched,
      Loading,
      Loaded { plugins: Vec<Listed> },
      Failed { error: String },
   }

   let current = update::catalog();
   if matches!(current, Catalog::Unfetched) {
      update::fetch_catalog();
   }
   match current {
      Catalog::Unfetched => ok_json(&CatalogJson::Unfetched),
      Catalog::Loading => ok_json(&CatalogJson::Loading),
      Catalog::Loaded(plugins) => ok_json(&CatalogJson::Loaded { plugins }),
      Catalog::Failed(error) => ok_json(&CatalogJson::Failed { error }),
   }
}

fn catalog_install(body: &[u8]) -> Reply {
   #[derive(Deserialize)]
   struct InstallRequest {
      name: Option<String>,
      url:  Option<String>,
   }

   let Ok(req) = serde_json::from_slice::<InstallRequest>(body) else {
      return err("400 Bad Request", "expected JSON with a name or a url");
   };
   let outcome = match (req.name, req.url) {
      (Some(name), _) => update::install_listed(&name),
      (None, Some(url)) => crate::install(&url),
      (None, None) => return err("400 Bad Request", "provide either name or url"),
   };
   match outcome {
      Ok(installed) => {
         crate::refresh_settings();
         ok_json(&Done::Installed(&installed.name))
      },
      Err(message) => err("400 Bad Request", &message.to_string()),
   }
}

pub fn ok_json(value: &impl Serialize) -> Reply {
   match serde_json::to_vec_pretty(value) {
      Ok(body) => ("200 OK", "application/json; charset=utf-8", body),
      Err(error) => err("500 Internal Server Error", &error.to_string()),
   }
}

#[must_use]
pub fn err(status: &'static str, message: &str) -> Reply {
   (
      status,
      "text/plain; charset=utf-8",
      message.as_bytes().to_vec(),
   )
}

/// The shell for tests, whose state is one per process while tests run in
/// parallel.
#[cfg(test)]
pub(crate) mod testing {
   use super::*;

   static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

   /// Keeps other tests off the shell until dropped.
   pub struct Held(#[expect(dead_code, reason = "held for its drop")] MutexGuard<'static, ()>);

   /// Takes the shell switched off with nothing recorded, and leaves it so.
   pub fn hold() -> Held {
      let held = Held(ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner));
      reset();
      held
   }

   /// What [`ensure_started`] does once it has bound, with no socket behind
   /// it: a test must not take the port of a client running on this machine.
   pub fn listen() {
      let mut state = shell();
      if matches!(*state, Shell::Armed) {
         enter(
            &mut state,
            Shell::Listening(SocketAddr::from(([127, 0, 0, 1], 0))),
         );
      }
   }

   // No listener thread runs here to leave `Stopping`, so switching off is
   // not enough.
   fn reset() {
      enter(&mut shell(), Shell::Off);
      clear_events();
      crate::traffic::clear();
   }

   impl Drop for Held {
      fn drop(&mut self) {
         reset();
      }
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn records_only_while_listening() {
      let _shell = testing::hold();
      let request = |channel: &str| {
         let url = format!("https://discord.com/api/v9/channels/{channel}/pins");
         crate::discord::watch_logged("GET", &url, &[], b"", None).is_some()
      };
      let requests = || String::from_utf8(crate::traffic::list().2).unwrap();
      let event = |name: &str| {
         record(&Trace::Gateway {
            event: name,
            bytes: 0,
            about: About::default(),
         });
         String::from_utf8(EVENTS.recent(&format!("match={name}"), 50).2)
            .unwrap()
            .contains(name)
      };

      set_flag(true);
      assert!(enabled());
      assert!(!request("armed"));
      assert!(!requests().contains("/channels/armed/pins"));
      assert!(!event("ARMED_PROBE"));

      testing::listen();
      assert!(enabled());
      assert!(request("listening"));
      assert!(requests().contains("/channels/listening/pins"));
      assert!(event("LISTENING_PROBE"));
      let newest: serde_json::Value = serde_json::from_slice(&EVENTS.recent("", 1).2).unwrap();
      assert!(newest[0]["id"].as_u64().is_some() && newest[0]["time"].as_u64().is_some());

      set_flag(false);
      assert!(!enabled());
      assert!(!requests().contains("/channels/listening/pins"));
      assert!(!request("stopping"));
      assert!(!event("STOPPING_PROBE"));

      set_flag(true);
      assert!(request("again"));
      assert!(requests().contains("/channels/again/pins"));
      assert!(event("AGAIN_PROBE"));
   }

   #[test]
   fn tells_what_an_event_is_about_without_its_text() {
      let message = r#"{"id":"30","channel_id":"20","guild_id":"10","content":"secret","author":{"id":"40","username":"someone"}}"#;
      assert_eq!(About::of(message), About {
         guild: Some("10".into()),
         channel: Some("20".into()),
         user: Some("40".into()),
         object: Some("30".into()),
         ..About::default()
      });
      let presence = r#"{"user":{"id":"40"},"status":"idle","activities":[]}"#;
      assert_eq!(About::of(presence), About {
         user: Some("40".into()),
         status: Some("idle".into()),
         ..About::default()
      });
      // A status that is not text, and a payload that is not an object.
      assert_eq!(About::of(r#"{"status":{"x":1},"user_id":"40"}"#), About {
         user: Some("40".into()),
         ..About::default()
      });
      assert_eq!(About::of("[1]"), About::default());
      assert_eq!(About::of("not json"), About::default());
   }

   #[test]
   fn validates_loopback_hosts_and_origins() {
      assert!(is_loopback_host("127.0.0.1:4242"));
      assert!(is_loopback_host("localhost:4242"));
      assert!(!is_loopback_host("evil.example:4242"));
      assert!(is_allowed_origin("http://127.0.0.1:4242", 4242));
      assert!(is_allowed_origin("http://localhost:4242", 4242));
      assert!(!is_allowed_origin("http://localhost:3000", 4242));
      assert!(!is_allowed_origin("https://evil.example", 4242));
      assert!(!is_allowed_origin(
         "http://127.0.0.1.evil.example:4242",
         4242
      ));
      assert!(is_allowed_fetch_site("same-origin"));
      assert!(is_allowed_fetch_site("none"));
      assert!(!is_allowed_fetch_site("same-site"));
      assert!(!is_allowed_fetch_site("cross-site"));
   }

   #[test]
   fn takes_the_token_from_query_header_or_cookie() {
      let request = |query: &str, cookie: Option<&str>, header: Option<&str>| {
         Request {
            method:         "GET".to_owned(),
            path:           "/ui".to_owned(),
            query:          query.to_owned(),
            accept:         String::new(),
            host:           None,
            origin:         None,
            sec_fetch_site: None,
            cookie:         cookie.map(str::to_owned),
            token_header:   header.map(str::to_owned),
            body:           Vec::new(),
         }
      };
      let token = "abc123";
      assert_eq!(
         token_given(&request("x=1&token=abc123", None, None), token),
         (true, true)
      );
      assert_eq!(
         token_given(&request("", Some("a=b; sunbird_token=abc123"), None), token),
         (true, false)
      );
      assert_eq!(
         token_given(&request("", None, Some("abc123")), token),
         (true, false)
      );
      assert!(!token_given(&request("token=abc12", None, None), token).0);
      assert!(!token_given(&request("", Some("sunbird_tokenx=abc123"), None), token).0);
      assert!(!token_given(&request("", None, None), token).0);
      assert_eq!(random_token().len(), 32);
      assert_ne!(random_token(), random_token());
   }

   #[test]
   fn decodes_percent_encoded_names() {
      assert_eq!(percent_decode("silent-typing"), "silent-typing");
      assert_eq!(percent_decode("my%20plugin"), "my plugin");
   }
}
