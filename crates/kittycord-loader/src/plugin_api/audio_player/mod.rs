#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
mod os;
mod pcm;

use std::collections::{BTreeMap, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::Duration;

use serde_json::{Value, json};

use crate::api::gateway::{self, Verdict};
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};

pub const PROCESS: &str = "equicord:audio";

const POLL: Duration = Duration::from_millis(20);
// Sounds of Phoenix itself that a processor replaced. No plugin stops them.
const PHOENIX: &str = "";
const EXTENSIONS: [&str; 6] = ["mp3", "ogg", "wav", "m4a", "flac", "webm"];

static BUNDLED: OnceLock<Vec<(String, &'static [u8])>> = OnceLock::new();
static SOUNDPACKS: OnceLock<Vec<(String, BTreeMap<String, String>)>> = OnceLock::new();

pub type AudioProcessor = fn(&mut Sound);

static PROCESSORS: RwLock<Vec<(String, AudioProcessor)>> = RwLock::new(Vec::new());

pub enum Status {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub audio: String,
    pub volume: f64,
    pub speed: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Load(Sound),
    Set(Sound),
    Play { looping: bool },
    Pause,
    Restart,
    Seek(f64),
    Mute(bool),
    Stop,
    State { request: u32 },
    Delete,
    Clear,
}

impl Sound {
    pub fn read(value: &Value) -> Sound {
        Sound {
            audio: value["audio"].as_str().unwrap_or_default().to_owned(),
            volume: value["volume"].as_f64().unwrap_or(100.0).clamp(0.0, 100.0),
            speed: value["speed"].as_f64().unwrap_or(1.0).clamp(0.0625, 16.0),
        }
    }

    pub fn describe(&self) -> Value {
        json!({ "audio": self.audio, "type": kind(&self.audio), "volume": self.volume, "speed": self.speed })
    }

    pub fn after(self, verdict: Option<Verdict>) -> Sound {
        let Some(Verdict::Replace(json)) = verdict else {
            return self;
        };
        let Ok(value) = serde_json::from_str::<Value>(&json) else {
            return self;
        };
        let mut asked = self.describe();
        for (key, usable) in [
            ("audio", value["audio"].is_string()),
            ("volume", value["volume"].is_number()),
            ("speed", value["speed"].is_number()),
        ] {
            if usable {
                asked[key] = value[key].clone();
            }
        }
        Sound::read(&asked)
    }
}

impl Op {
    pub fn read(name: &str, value: &Value) -> Option<Op> {
        Some(match name {
            "load" => Op::Load(Sound::read(value)),
            "set" => Op::Set(Sound::read(value)),
            "play" => Op::Play { looping: false },
            "loop" => Op::Play { looping: true },
            "pause" => Op::Pause,
            "restart" => Op::Restart,
            "seek" => Op::Seek(value.as_f64()?.max(0.0)),
            "mute" => Op::Mute(value.as_bool()?),
            "stop" => Op::Stop,
            "state" => Op::State {
                request: value.as_u64()? as u32,
            },
            "delete" => Op::Delete,
            _ => return None,
        })
    }
}

pub fn set_bundled(sounds: Vec<(String, &'static [u8])>) {
    let _ = BUNDLED.set(sounds);
}

pub fn bundled(name: &str) -> Option<&'static [u8]> {
    let sounds = BUNDLED.get()?;
    sounds
        .iter()
        .find_map(|(other, bytes)| (other == name).then_some(*bytes))
}

pub fn default_audio_names() -> Vec<&'static str> {
    BUNDLED.get().map_or_else(Vec::new, |sounds| {
        sounds.iter().map(|(name, _)| name.as_str()).collect()
    })
}

pub fn set_soundpacks(packs: Vec<(String, BTreeMap<String, String>)>) {
    let _ = SOUNDPACKS.set(packs);
}

pub fn soundpacks() -> Vec<&'static str> {
    SOUNDPACKS
        .get()
        .map_or_else(Vec::new, |packs| packs.iter().map(|(pack, _)| pack.as_str()).collect())
}

pub fn soundpack_map(pack: String) -> BTreeMap<String, String> {
    SOUNDPACKS
        .get()
        .and_then(|packs| packs.iter().find(|(other, _)| *other == pack))
        .map(|(_, variants)| variants.clone())
        .unwrap_or_default()
}

pub fn kind(audio: &str) -> &'static str {
    if bundled(audio).is_some() {
        return "discord";
    }
    let scheme = audio
        .split_once(':')
        .map_or("", |(scheme, _)| scheme)
        .to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" => "url",
        "data" => "data-uri",
        "blob" => "blob",
        "file" => "file-path",
        _ => "other",
    }
}

/// Runs on the audio of every player and of Phoenix's own sounds, after the TS processors.
#[allow(dead_code)]
pub fn add_audio_processor(key: &str, processor: AudioProcessor) {
    let mut processors = PROCESSORS.write().unwrap_or_else(|err| err.into_inner());
    match processors.iter_mut().find(|(other, _)| other == key) {
        Some(found) => found.1 = processor,
        None => processors.push((key.to_owned(), processor)),
    }
}

#[allow(dead_code)]
pub fn remove_audio_processor(key: &str) {
    let mut processors = PROCESSORS.write().unwrap_or_else(|err| err.into_inner());
    processors.retain(|(other, _)| other != key);
}

fn process(sound: &mut Sound) {
    let processors = PROCESSORS.read().unwrap_or_else(|err| err.into_inner()).clone();
    for (key, processor) in processors {
        if catch_unwind(AssertUnwindSafe(|| processor(sound))).is_err() {
            crate::log(&format!("audio: the processor {key} panicked"));
        }
    }
    sound.volume = sound.volume.clamp(0.0, 100.0);
    sound.speed = sound.speed.clamp(0.0625, 16.0);
}

fn processed(owner: &str, mut op: Op) -> Op {
    // Phoenix's own sounds went through `process_bundled`.
    if let Op::Load(sound) | Op::Set(sound) = &mut op
        && owner != PHOENIX
    {
        process(sound);
    }
    op
}

pub fn process_bundled(name: &str, volume: f64) -> Option<Sound> {
    // The JS thread cannot wait for itself.
    let asks = gateway::has_before(PROCESS) && std::thread::current().name() != Some("equicord-js");
    if !asks && PROCESSORS.read().is_ok_and(|processors| processors.is_empty()) {
        return None;
    }
    let mut sound = Sound {
        audio: name.to_owned(),
        volume: volume * 100.0,
        speed: 1.0,
    };
    if asks {
        let verdict = gateway::local(PROCESS, sound.describe().to_string());
        sound = sound.after(verdict);
    }
    process(&mut sound);
    Some(sound)
}

fn fetch(audio: &str) -> Result<PathBuf, String> {
    static STAGED: AtomicU64 = AtomicU64::new(1);
    let bundled = bundled(audio);
    let hash = fnv1a_64(FNV1A_64_OFFSET, bundled.unwrap_or(audio.as_bytes()));
    let folder = crate::home().join("cache").join("audio");
    let file = |extension: &str| folder.join(format!("{hash:016x}.{extension}"));
    if let Some(found) = EXTENSIONS.into_iter().map(file).find(|path| path.exists()) {
        return Ok(found);
    }
    let bytes = match (bundled, kind(audio)) {
        (Some(bytes), _) => bytes.to_vec(),
        (None, "url") => crate::api::rest::download(audio).ok_or_else(|| format!("{audio} could not be downloaded"))?,
        (None, "data-uri") => {
            let (head, data) = audio
                .split_once(',')
                .ok_or("the data URI has no comma before its data")?;
            if head.to_ascii_lowercase().ends_with(";base64") {
                crate::bridge::b64_decode(data)
            } else {
                let mut bytes = Vec::with_capacity(data.len());
                let mut rest = data.as_bytes();
                while let [byte, tail @ ..] = rest {
                    let escaped = tail
                        .get(..2)
                        .filter(|hex| *byte == b'%' && hex.iter().all(u8::is_ascii_hexdigit))
                        .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
                    match escaped {
                        Some(decoded) => {
                            bytes.push(decoded);
                            rest = &tail[2..];
                        }
                        None => {
                            bytes.push(*byte);
                            rest = tail;
                        }
                    }
                }
                bytes
            }
        }
        _ => return Err("the audio is not a URL, a data URI or the name of a Discord sound".to_owned()),
    };
    if bytes.is_empty() {
        return Err("the audio is empty".to_owned());
    }
    let extension = match &bytes[..] {
        [b'O', b'g', b'g', b'S', ..] => "ogg",
        [b'R', b'I', b'F', b'F', ..] => "wav",
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [0x1a, 0x45, 0xdf, 0xa3, ..] => "webm",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "m4a",
        _ => "mp3",
    };
    let path = file(extension);
    let staged = file(&format!(
        "{}.{}.tmp",
        std::process::id(),
        STAGED.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(&staged, bytes))
        .and_then(|()| std::fs::rename(&staged, &path))
        .or_else(|err| {
            let _ = std::fs::remove_file(&staged);
            if path.exists() {
                Ok(())
            } else {
                Err(format!("the audio could not be saved: {err}"))
            }
        })?;
    Ok(path)
}

enum Command {
    Op {
        owner: String,
        id: u32,
        op: Op,
    },
    Opened {
        owner: String,
        id: u32,
        player: Result<(os::Player, Option<pcm::Mix>), String>,
    },
}

#[cfg(not(test))]
static WORKER: Mutex<Option<Sender<Command>>> = Mutex::new(None);

#[cfg(test)]
static TEST_OPS: Mutex<Vec<(String, u32, Op)>> = Mutex::new(Vec::new());

#[cfg(test)]
pub fn take_ops() -> Vec<(String, u32, Op)> {
    std::mem::take(&mut *TEST_OPS.lock().unwrap())
}

#[cfg(test)]
pub fn run(owner: &str, id: u32, op: Op) {
    let op = processed(owner, op);
    TEST_OPS.lock().unwrap().push((owner.to_owned(), id, op));
}

#[cfg(not(test))]
pub fn run(owner: &str, id: u32, op: Op) {
    let op = processed(owner, op);
    let mut worker = WORKER.lock().unwrap_or_else(|err| err.into_inner());
    if worker.is_none() {
        if matches!(op, Op::Clear) {
            return;
        }
        let (commands, received) = channel();
        let opened = commands.clone();
        let spawned = std::thread::Builder::new()
            .name("equicord-audio".to_owned())
            .spawn(move || Players::new(opened, crate::bridge::audio_event).run(&received));
        if let Err(err) = spawned {
            return crate::log(&format!("audio: the player thread could not start: {err}"));
        }
        *worker = Some(commands);
    }
    if let Some(commands) = &*worker {
        let _ = commands.send(Command::Op {
            owner: owner.to_owned(),
            id,
            op,
        });
    }
}

pub fn clear_owner(owner: &str) {
    run(owner, 0, Op::Clear);
}

pub fn play_for_phoenix(sound: Sound) {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    run(PHOENIX, id, Op::Load(sound));
    run(PHOENIX, id, Op::Play { looping: false });
}

struct Player {
    os: Option<os::Player>,
    mix: Option<pcm::Mix>,
    loaded: bool,
    playing: bool,
    looping: bool,
    muted: bool,
    start: f64,
    sound: Sound,
}

struct Players<Emit> {
    commands: Sender<Command>,
    emit: Emit,
    players: HashMap<(String, u32), Player>,
}

impl<Emit: Fn(&str, u32, &'static str, Value)> Players<Emit> {
    fn new(commands: Sender<Command>, emit: Emit) -> Self {
        Players {
            commands,
            emit,
            players: HashMap::new(),
        }
    }

    fn run(mut self, commands: &Receiver<Command>) {
        loop {
            let busy = self
                .players
                .values()
                .any(|player| player.os.is_some() && (!player.loaded || player.playing));
            let command = if busy {
                commands.recv_timeout(POLL)
            } else {
                commands.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match command {
                Ok(Command::Op { owner, id, op }) => self.apply(owner, id, op),
                Ok(Command::Opened { owner, id, player }) => self.opened(owner, id, player),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.poll();
        }
    }

    fn apply(&mut self, owner: String, id: u32, op: Op) {
        if op == Op::Clear {
            self.players.retain(|(other, _), _| *other != owner);
            return;
        }
        if let Op::Load(sound) = op {
            let (commands, audio) = (self.commands.clone(), sound.audio.clone());
            let key = (owner.clone(), id);
            let spawned = std::thread::Builder::new()
                .name("equicord-audio-open".to_owned())
                .spawn(move || {
                    let player = pcm::Mix::open(&audio);
                    let _ = commands.send(Command::Opened { owner, id, player });
                });
            let player = Player {
                os: None,
                mix: None,
                loaded: false,
                playing: false,
                looping: false,
                muted: false,
                start: 0.0,
                sound,
            };
            self.players.insert(key.clone(), player);
            if let Err(err) = spawned {
                self.fail(key, format!("the audio could not be loaded: {err}"));
            }
            return;
        }
        let key = (owner, id);
        if op == Op::Delete {
            self.players.remove(&key);
            return;
        }
        let Some(player) = self.players.get_mut(&key) else {
            return;
        };
        let os = player.os.as_mut().filter(|_| player.loaded);
        match op {
            Op::Set(sound) => {
                if let Some(os) = os {
                    os.set_volume(sound.volume / 100.0);
                    os.set_speed(sound.speed);
                }
                player.sound = sound;
            }
            Op::Play { looping } => {
                player.looping = looping;
                player.playing = true;
                if let Some(os) = os {
                    os.set_looping(looping);
                    os.play();
                }
            }
            Op::Pause => {
                player.playing = false;
                if let Some(os) = os {
                    os.pause();
                }
            }
            Op::Restart => {
                player.playing = true;
                player.start = 0.0;
                if let Some(os) = os {
                    os.seek(0.0);
                    os.play();
                }
            }
            Op::Seek(time) => {
                player.start = time;
                if let Some(os) = os {
                    os.seek(time);
                }
            }
            Op::Mute(muted) => {
                player.muted = muted;
                if let Some(os) = os {
                    os.set_muted(muted);
                }
            }
            Op::Stop => {
                player.playing = false;
                player.start = 0.0;
                if let Some(os) = os {
                    os.pause();
                    os.seek(0.0);
                }
            }
            Op::State { request } => {
                let state = json!({
                    "time": os.as_ref().map_or(player.start, |os| os.time()),
                    "duration": os.as_ref().map(|os| os.duration()),
                    "paused": !player.playing,
                    "muted": player.muted,
                });
                (self.emit)(&key.0, request, "state", state);
            }
            Op::Load(_) | Op::Delete | Op::Clear => {}
        }
    }

    fn opened(&mut self, owner: String, id: u32, opened: Result<(os::Player, Option<pcm::Mix>), String>) {
        let key = (owner, id);
        match opened {
            Ok((os, mix)) => {
                if let Some(player) = self.players.get_mut(&key) {
                    player.os = Some(os);
                    player.mix = mix;
                }
            }
            Err(error) => self.fail(key, error),
        }
    }

    fn fail(&mut self, key: (String, u32), error: String) {
        if self.players.remove(&key).is_none() {
            return;
        }
        if key.0 == PHOENIX {
            crate::log(&format!("audio: a replaced sound could not play: {error}"));
        } else {
            (self.emit)(&key.0, key.1, "error", Value::from(error));
        }
    }

    fn poll(&mut self) {
        let mut failed = Vec::new();
        let mut finished = Vec::new();
        for (key, player) in &mut self.players {
            let Some(os) = player.os.as_mut().filter(|_| !player.loaded || player.playing) else {
                continue;
            };
            match os.status() {
                Status::Failed(error) => failed.push((key.clone(), error)),
                Status::Ready if !player.loaded => {
                    player.loaded = true;
                    os.set_volume(player.sound.volume / 100.0);
                    os.set_muted(player.muted);
                    os.set_looping(player.looping);
                    os.set_speed(player.sound.speed);
                    if player.start > 0.0 {
                        os.seek(player.start);
                    }
                    if player.playing {
                        os.play();
                    }
                    (self.emit)(&key.0, key.1, "loaded", Value::Null);
                }
                Status::Ready if os.ended() => {
                    player.playing = false;
                    finished.push(key.clone());
                }
                Status::Loading | Status::Ready => {}
            }
        }
        for (key, error) in failed {
            self.fail(key, error);
        }
        for key in finished {
            if key.0 == PHOENIX {
                self.players.remove(&key);
            } else {
                (self.emit)(&key.0, key.1, "ended", Value::Null);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silence() -> Sound {
        Sound {
            audio: "message1".to_owned(),
            volume: 40.0,
            speed: 1.0,
        }
    }

    #[test]
    fn a_processor_answer_is_clamped_and_keeps_what_it_leaves_out() {
        let after = silence().after(Some(Verdict::Replace(r#"{"volume":250,"speed":0}"#.to_owned())));
        assert_eq!(
            after,
            Sound {
                audio: "message1".to_owned(),
                volume: 100.0,
                speed: 0.0625
            }
        );
        let broken = r#"{"audio":null,"volume":null,"speed":"fast"}"#;
        assert_eq!(silence().after(Some(Verdict::Replace(broken.to_owned()))), silence());
        assert_eq!(silence().after(Some(Verdict::Drop)), silence());
        assert_eq!(silence().after(None), silence());
    }

    #[test]
    fn a_processor_changes_every_sound_until_removed() {
        fn quiet(sound: &mut Sound) {
            if sound.audio == "processor-test" {
                sound.volume = -5.0;
            }
        }
        let loud = Sound {
            audio: "processor-test".to_owned(),
            ..silence()
        };
        add_audio_processor("quiet", quiet);
        add_audio_processor("quiet", quiet);
        assert_eq!(
            process_bundled("processor-test", 0.5).map(|sound| sound.volume),
            Some(0.0)
        );
        assert_eq!(
            processed("Plugin", Op::Set(loud.clone())),
            Op::Set(Sound {
                volume: 0.0,
                ..loud.clone()
            })
        );
        assert_eq!(processed(PHOENIX, Op::Set(loud.clone())), Op::Set(loud.clone()));
        remove_audio_processor("quiet");
        assert_eq!(processed("Plugin", Op::Set(loud.clone())), Op::Set(loud));
    }

    #[test]
    fn audio_that_reads_files_is_refused() {
        for audio in [
            "file:///C:/Windows/Media/tada.wav",
            "blob:1234",
            "C:/sound.mp3",
            "nothing",
        ] {
            assert!(fetch(audio).is_err(), "{audio}");
        }
        assert_eq!(kind("file:///C:/Windows/Media/tada.wav"), "file-path");
        assert_eq!(kind("HTTPS://example.com/a.mp3"), "url");
        assert_eq!(kind("blob:1234"), "blob");
        assert_eq!(kind("nothing"), "other");
    }

    #[test]
    fn a_data_uri_without_base64_is_percent_decoded() {
        let path = fetch("data:audio/wav,RIFF%00%2fx%zz%4").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"RIFF\x00/x%zz%4");
        assert_eq!(path.extension().unwrap(), "wav");
    }

    #[test]
    fn plays_a_quiet_tone() {
        if std::env::var_os("KITTYCORD_TEST_AUDIO").is_none() {
            return;
        }
        let rate = 48_000u32;
        let samples = rate * 2;
        let mut wav = Vec::new();
        for part in [
            b"RIFF".to_vec(),
            (36 + samples * 2).to_le_bytes().to_vec(),
            b"WAVEfmt ".to_vec(),
            16u32.to_le_bytes().to_vec(),
            [1u16.to_le_bytes(), 1u16.to_le_bytes()].concat(),
            rate.to_le_bytes().to_vec(),
            (rate * 2).to_le_bytes().to_vec(),
            [2u16.to_le_bytes(), 16u16.to_le_bytes()].concat(),
            b"data".to_vec(),
            (samples * 2).to_le_bytes().to_vec(),
        ] {
            wav.extend(part);
        }
        for at in 0..samples {
            let wave = (f64::from(at) * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin();
            wav.extend(((wave * 500.0) as i16).to_le_bytes());
        }
        let audio = format!("data:audio/wav;base64,{}", crate::api::local_net::base64_encode(&wav));

        let (commands, received) = channel();
        let (events, heard) = channel();
        let opened = commands.clone();
        std::thread::spawn(move || {
            Players::new(opened, move |owner: &str, id, kind, data| {
                let _ = events.send((owner.to_owned(), id, kind, data));
            })
            .run(&received);
        });
        let run = |id, op| {
            commands
                .send(Command::Op {
                    owner: "Tone".to_owned(),
                    id,
                    op,
                })
                .unwrap();
        };
        let wait = || heard.recv_timeout(Duration::from_secs(10)).unwrap();
        let state = || {
            run(1, Op::State { request: 7 });
            let (_, id, kind, data) = wait();
            assert_eq!((id, kind), (7, "state"));
            data
        };
        let nap = |ms| std::thread::sleep(Duration::from_millis(ms));

        let sound = Sound {
            audio: audio.clone(),
            volume: 5.0,
            speed: 1.0,
        };
        run(1, Op::Load(sound.clone()));
        assert_eq!(wait(), ("Tone".to_owned(), 1, "loaded", Value::Null));
        let loaded = state();
        assert!((loaded["duration"].as_f64().unwrap() - 2.0).abs() < 0.1, "{loaded}");
        assert_eq!((&loaded["paused"], &loaded["muted"]), (&json!(true), &json!(false)));

        run(1, Op::Play { looping: false });
        nap(500);
        run(1, Op::Pause);
        let paused = state();
        let time = paused["time"].as_f64().unwrap();
        assert!((0.2..0.8).contains(&time), "{paused}");
        assert_eq!(paused["paused"], true);
        nap(300);
        assert!((state()["time"].as_f64().unwrap() - time).abs() < 0.05);

        run(1, Op::Seek(0.5));
        run(1, Op::Mute(true));
        run(
            1,
            Op::Set(Sound {
                speed: 2.0,
                ..sound.clone()
            }),
        );
        nap(100);
        let sought = state();
        assert!((sought["time"].as_f64().unwrap() - 0.5).abs() < 0.1, "{sought}");
        assert_eq!(sought["muted"], true);

        run(1, Op::Mute(false));
        let began = std::time::Instant::now();
        run(1, Op::Play { looping: false });
        assert_eq!(wait(), ("Tone".to_owned(), 1, "ended", Value::Null));
        let took = began.elapsed().as_secs_f64();
        assert!((0.5..1.3).contains(&took), "1.5 s at double speed took {took}");
        assert_eq!(state()["paused"], true);

        run(1, Op::Play { looping: true });
        nap(1500);
        assert_eq!(state()["paused"], false);

        run(
            2,
            Op::Load(Sound {
                audio: "nothing".to_owned(),
                ..sound
            }),
        );
        let (_, id, kind, error) = wait();
        assert_eq!((id, kind), (2, "error"), "{error}");

        run(0, Op::Clear);
        run(1, Op::State { request: 8 });
        assert!(heard.recv_timeout(Duration::from_millis(300)).is_err());
    }
}
