//! A Discord that a real client signs into: the API routes and the gateway
//! it needs to start, answered from [`Discord`].
//!
//! It speaks plain TCP. A client only talks TLS to Discord's own names, so a
//! proxy holding a certificate the client trusts goes in front, with those
//! names pointed at it.

use std::{
   fs,
   io::{
      self,
      Read as _,
      Write as _,
   },
   net::{
      TcpListener,
      TcpStream,
   },
   path::Path,
   sync::{
      Arc,
      Mutex,
      PoisonError,
      atomic::{
         AtomicU32,
         Ordering,
      },
   },
   thread,
   time::{
      SystemTime,
      UNIX_EPOCH,
   },
};

use base64::{
   Engine as _,
   engine::general_purpose::STANDARD,
};
use serde::{
   Deserialize,
   Serialize,
};
use serde_json::value::RawValue;
use sha1_smol::Sha1;

use crate::{
   discord::{
      Cast,
      Discord,
      username,
   },
   recorder::ACCOUNT,
};

/// What a websocket server appends to the client's key before hashing it
/// (RFC 6455).
const ACCEPT: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// The most a zstd block holds.
const BLOCK: usize = 128 << 10;

const NOT_FOUND: &[u8] = br#"{"message":"404: Not Found","code":0}"#;

#[derive(Deserialize)]
struct Sent {
   op: u8,
}

#[derive(Serialize)]
struct Hello {
   heartbeat_interval: u32,
}

#[derive(Serialize)]
struct Frame<'frame, T> {
   op: u8,
   #[serde(skip_serializing_if = "Option::is_none")]
   t:  Option<&'frame str>,
   #[serde(skip_serializing_if = "Option::is_none")]
   s:  Option<u32>,
   #[serde(skip_serializing_if = "Option::is_none")]
   d:  Option<T>,
}

/// One websocket message from the client: its opcode and unmasked payload.
fn message(stream: &mut TcpStream) -> io::Result<(u8, Vec<u8>)> {
   let mut head = [0; 2];
   stream.read_exact(&mut head)?;
   let len = match head[1] & 0x7F {
      126 => {
         let mut wide = [0; 2];
         stream.read_exact(&mut wide)?;
         u64::from(u16::from_be_bytes(wide))
      },
      127 => {
         let mut wide = [0; 8];
         stream.read_exact(&mut wide)?;
         u64::from_be_bytes(wide)
      },
      short => u64::from(short),
   };
   let mut mask = [0; 4];
   stream.read_exact(&mut mask)?;
   let mut payload = vec![0; usize::try_from(len).map_err(io::Error::other)?];
   stream.read_exact(&mut payload)?;
   for (byte, key) in payload.iter_mut().zip(mask.iter().cycle()) {
      *byte ^= key;
   }
   Ok((head[0] & 0x0F, payload))
}

/// A zstd frame's magic number, then a header saying it has no checksum and
/// a 2 MiB window.
const OPENING: [u8; 6] = [0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x58];

/// Sends `frame` as the client asked for it with `compress=zstd-stream`: one
/// binary websocket message holding the next blocks of a single zstd frame,
/// which `first` opens. The blocks are raw ones, which any decoder takes and
/// which need no compressor here.
fn send<T: Serialize>(stream: &mut TcpStream, first: bool, frame: &Frame<'_, T>) -> io::Result<()> {
   let json = serde_json::to_vec(frame)?;
   let mut blocks = Vec::with_capacity(json.len() + 16);
   if first {
      blocks.extend_from_slice(&OPENING);
   }
   for block in json.chunks(BLOCK) {
      let size = u32::try_from(block.len()).map_err(io::Error::other)?;
      let [low, mid, high, ..] = (size << 3).to_le_bytes();
      blocks.extend_from_slice(&[low, mid, high]);
      blocks.extend_from_slice(block);
   }

   let mut out = vec![0x82];
   if let Some(short) = u8::try_from(blocks.len()).ok().filter(|short| *short < 126) {
      out.push(short);
   } else if let Ok(wide) = u16::try_from(blocks.len()) {
      out.push(126);
      out.extend_from_slice(&wide.to_be_bytes());
   } else {
      out.push(127);
      let wide = u64::try_from(blocks.len()).map_err(io::Error::other)?;
      out.extend_from_slice(&wide.to_be_bytes());
   }
   out.extend_from_slice(&blocks);
   stream.write_all(&out)
}

/// The Discord served, and the gateway connections it pushes events down.
struct Served {
   discord:  Mutex<Discord>,
   /// Every write to a gateway connection holds this, so a pushed event never
   /// lands inside another frame.
   gateways: Mutex<Vec<TcpStream>>,
   sequence: AtomicU32,
   /// Who `POST /harness/<change>` acts as.
   cast:     Cast,
   /// The server of that channel.
   server:   u64,
}

impl Served {
   /// Dispatches event `name` to every client connected.
   fn push(&self, name: &str, event: String) -> io::Result<()> {
      let event = RawValue::from_string(event)?;
      let frame = Frame {
         op: 0,
         t:  Some(name),
         s:  Some(self.sequence.fetch_add(1, Ordering::Relaxed) + 2),
         d:  Some(event),
      };
      self
         .gateways
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .retain_mut(|stream| send(stream, false, &frame).is_ok());
      Ok(())
   }
}

/// The fake's answer to a change of its messages: the message changed.
#[derive(Serialize, Deserialize)]
pub struct Told {
   pub id: u64,
}

/// The fake's answer to `GET /harness/channel`: where its user talks.
#[derive(Serialize, Deserialize)]
pub struct Where {
   pub server:  u64,
   pub channel: u64,
}

/// A change's answer, and the event to dispatch for it.
type Change = (Vec<u8>, Option<(&'static str, String)>);

impl Served {
   /// What `/harness/<change>` does to the Discord served.
   fn change(&self, method: Option<&str>, change: &str, content: &str) -> Option<Change> {
      if (method, change) == (Some("GET"), "channel") {
         let spot = Where {
            server:  self.server,
            channel: self.cast.channel,
         };
         return serde_json::to_vec(&spot).ok().map(|spot| (spot, None));
      }
      if method != Some("POST") {
         return None;
      }

      let (id, name, event) = self
         .discord
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .told(change, &self.cast, content)?;
      Some((serde_json::to_vec(&Told { id }).ok()?, Some((name, event))))
   }
}

/// Plays the gateway to one client until it hangs up.
fn gateway(mut stream: TcpStream, world: &Served) -> io::Result<()> {
   let discord = &world.discord;
   let writing = || world.gateways.lock().unwrap_or_else(PoisonError::into_inner);
   send(&mut stream, true, &Frame {
      op: 10,
      t:  None,
      s:  None,
      d:  Some(Hello {
         heartbeat_interval: 41_250,
      }),
   })?;
   writing().push(stream.try_clone()?);

   loop {
      let (opcode, payload) = message(&mut stream)?;
      if opcode == 8 {
         return Ok(());
      }
      let Ok(sent) = serde_json::from_slice::<Sent>(&payload) else {
         continue;
      };
      match sent.op {
         // 40 is the heartbeat 2498 sends, with its connection quality. Left
         // unanswered, the client closes with 4000 and connects again.
         1 | 40 => {
            let _writing = writing();
            send(&mut stream, false, &Frame::<()> {
               op: 11,
               t:  None,
               s:  None,
               d:  None,
            })?;
         },
         2 => {
            let ready = discord
               .lock()
               .unwrap_or_else(PoisonError::into_inner)
               .ready()
               .and_then(|ready| RawValue::from_string(ready).ok());
            let _writing = writing();
            send(&mut stream, false, &Frame {
               op: 0,
               t:  Some("READY"),
               s:  Some(1),
               d:  ready,
            })?;
         },
         _ => {},
      }
   }
}

/// Answers one connection: an API request, or the gateway's upgrade.
fn answer(mut stream: TcpStream, world: &Served) -> io::Result<()> {
   let discord = &world.discord;
   let mut head = Vec::new();
   let mut byte = [0];
   while !head.ends_with(b"\r\n\r\n") {
      stream.read_exact(&mut byte)?;
      head.push(byte[0]);
   }
   let head = String::from_utf8_lossy(&head);
   let mut lines = head.lines();
   let mut request = lines.next().unwrap_or_default().split(' ');
   let (method, target) = (request.next(), request.next().unwrap_or_default());
   let header = |wanted: &str| {
      head.lines().find_map(|line| {
         let (name, value) = line.split_once(':')?;
         name.eq_ignore_ascii_case(wanted).then(|| value.trim())
      })
   };
   let key = header("sec-websocket-key");

   // Discord's QR login asks for another gateway, which nothing plays.
   if let Some(key) = key.filter(|_| target.contains("compress=zstd-stream")) {
      let mut hash = Sha1::new();
      hash.update(key.as_bytes());
      hash.update(ACCEPT.as_bytes());
      let accept = STANDARD.encode(hash.digest().bytes());
      write!(
         stream,
         "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: \
          Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
      )?;
      return gateway(stream, world);
   }

   let path = target.split('?').next().unwrap_or_default();
   if let Some(change) = path.strip_prefix("/harness/") {
      let len = header("content-length").and_then(|len| len.parse::<usize>().ok());
      let mut content = vec![0; len.unwrap_or_default().min(BLOCK)];
      stream.read_exact(&mut content)?;
      let content = String::from_utf8_lossy(&content);
      let told = world.change(method, change, &content);
      let Some((body, event)) = told else {
         return stream.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
      };
      if let Some((name, event)) = event {
         world.push(name, event)?;
      }
      write!(
         stream,
         "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: \
          close\r\n\r\n",
         body.len()
      )?;
      return stream.write_all(&body);
   }

   let route = path
      .strip_prefix("/api/v9/")
      .unwrap_or_default()
      .split('/')
      .collect::<Vec<&str>>();
   let discord = discord.lock().unwrap_or_else(PoisonError::into_inner);
   let body = match (method, route.as_slice()) {
      (Some("GET"), ["users", "@me"]) => Some(discord.me_reply()),
      (Some("GET"), ["users", "@me", "relationships"]) => Some(discord.relationships_reply()),
      (Some("GET"), ["channels", channel, "messages"]) => {
         channel
            .parse()
            .ok()
            .map(|channel| discord.messages_reply(channel))
      },
      _ => None,
   };
   drop(discord);
   let (status, body) = body.map_or_else(
      || ("404 Not Found", NOT_FOUND.to_vec()),
      |body| ("200 OK", body),
   );
   write!(
      stream,
      "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: \
       close\r\n\r\n",
      body.len()
   )?;
   stream.write_all(&body)
}

#[derive(Serialize)]
struct Account {
   id:            String,
   username:      String,
   discriminator: Option<&'static str>,
   global_name:   Option<&'static str>,
   avatar:        Option<&'static str>,
}

#[derive(Serialize)]
struct Front {
   user_id:        String,
   server_time_ms: u128,
}

#[derive(Serialize)]
struct Prefs {
   #[serde(rename = "desktop.main_account")]
   main_account: String,
}

/// Makes the harness's account the one a client with the empty data folder
/// `data` starts signed into.
///
/// The client also wants a token for it in the keyring, any text, as
/// `<id>:token` and `multi:<id>:token`.
///
/// # Errors
///
/// When a file cannot be written.
pub fn sign_in(data: &Path) -> io::Result<()> {
   let accounts = [Account {
      id:            ACCOUNT.to_string(),
      username:      username(ACCOUNT),
      discriminator: None,
      global_name:   None,
      avatar:        None,
   }];
   fs::write(data.join("accounts.json"), serde_json::to_vec(&accounts)?)?;
   let front = Front {
      user_id:        ACCOUNT.to_string(),
      server_time_ms: SystemTime::now()
         .duration_since(UNIX_EPOCH)
         .map_or(0, |since| since.as_millis()),
   };
   fs::write(data.join("session.json"), serde_json::to_vec(&front)?)?;
   // Sunbird runs commands on the main account's client. macOS starts a
   // second client that never connects, and with no main account named
   // Sunbird takes that one for the client in front.
   let prefs = Prefs {
      main_account: ACCOUNT.to_string(),
   };
   fs::write(data.join("device_prefs.json"), serde_json::to_vec(&prefs)?)
}

/// Serves a Discord with one server, a channel and a message in it on
/// `address` (`host:port`) to every client that connects, each on its own
/// thread, and never returns without an error.
///
/// # Errors
///
/// When `address` cannot be listened on.
pub fn serve(address: &str) -> io::Result<()> {
   let mut discord = Discord::default();
   let server = discord.add_server();
   let channel = discord.add_channel(Some(server));
   let friend = discord.add_user();
   discord.join(server, friend);
   let stranger = discord.add_user();
   discord.join(server, stranger);
   discord.say(channel, friend, "hello from the harness");

   let listener = TcpListener::bind(address)?;
   let world = Arc::new(Served {
      discord: Mutex::new(discord),
      gateways: Mutex::default(),
      sequence: AtomicU32::default(),
      cast: Cast {
         channel,
         friend,
         stranger,
      },
      server,
   });
   for stream in listener.incoming() {
      let (stream, world) = (stream?, Arc::clone(&world));
      thread::spawn(move || {
         // A client that hangs up mid-request is its own business.
         let _ = answer(stream, &world);
      });
   }
   Ok(())
}
