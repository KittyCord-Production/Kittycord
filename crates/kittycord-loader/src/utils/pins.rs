// What the locators found on one image build, kept in tests/pins/<platform>-<build>.txt as one
// `name = value` line per value. A value that changes between builds belongs in that file, a value
// every build shares is asserted inline in its test. To write the file for a new build, run
// `EQUICORD_UPDATE_PINS=1 cargo test -p equicord-loader -- --test-threads=1` with the image
// variables set, then review the diff. A few values are inputs a test cannot locate itself.
// Their lines end in `# by hand`, an update keeps them as they are, and a test that needs one
// fails by name until it is added. With `EQUICORD_SURVEY_PINS=1` instead, a build that has no file
// is not checked but printed, and nothing is written. Both modes print a review line for each
// value other than an address that changed or that no other build of the platform pins.
// Addresses are relative to the image base, the other hex values are offsets and sizes inside a
// struct or frame, and a name says which it holds.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::utils::image::{BuildIdError, Image, little_endian};

const ABSENT: &str = "none";
const BY_HAND: &str = " # by hand";
const UPDATE: &str = "KITTYCORD_UPDATE_PINS";
const SURVEY: &str = "KITTYCORD_SURVEY_PINS";
const CI: &str = "CI";
const UPDATE_COMMAND: &str = "KITTYCORD_UPDATE_PINS=1 cargo test -p kittycord-loader -- --test-threads=1";
const FIRST_WRITTEN: &str = "First written at unix time ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offset(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Index(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Byte(pub u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Address,
    Layout,
}

pub trait Pinned: Sized + PartialEq + fmt::Debug {
    const KIND: Kind;
    const WORD: Option<&'static str> = None;
    fn parse(text: &str) -> Option<Self>;
    fn render(&self) -> String;
}

fn hex(text: &str) -> Option<usize> {
    let digits = text.strip_prefix("0x")?;
    if digits.is_empty() || !digits.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    usize::from_str_radix(digits, 16).ok()
}

fn decimal(text: &str) -> Option<usize> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

impl Pinned for Address {
    const KIND: Kind = Kind::Address;

    fn parse(text: &str) -> Option<Self> {
        hex(text).map(Address)
    }

    fn render(&self) -> String {
        format!("{:#x}", self.0)
    }
}

impl Pinned for Offset {
    const KIND: Kind = Kind::Layout;
    const WORD: Option<&'static str> = Some("offset");

    fn parse(text: &str) -> Option<Self> {
        hex(text).map(Offset)
    }

    fn render(&self) -> String {
        format!("{:#x}", self.0)
    }
}

impl Pinned for Size {
    const KIND: Kind = Kind::Layout;
    const WORD: Option<&'static str> = Some("size");

    fn parse(text: &str) -> Option<Self> {
        hex(text).map(Size)
    }

    fn render(&self) -> String {
        format!("{:#x}", self.0)
    }
}

impl Pinned for Index {
    const KIND: Kind = Kind::Layout;

    fn parse(text: &str) -> Option<Self> {
        decimal(text).map(Index)
    }

    fn render(&self) -> String {
        self.0.to_string()
    }
}

impl Pinned for Count {
    const KIND: Kind = Kind::Layout;

    fn parse(text: &str) -> Option<Self> {
        decimal(text).map(Count)
    }

    fn render(&self) -> String {
        self.0.to_string()
    }
}

impl Pinned for Id {
    const KIND: Kind = Kind::Layout;

    fn parse(text: &str) -> Option<Self> {
        decimal(text).map(Id)
    }

    fn render(&self) -> String {
        self.0.to_string()
    }
}

impl Pinned for Byte {
    const KIND: Kind = Kind::Layout;

    fn parse(text: &str) -> Option<Self> {
        hex(text).and_then(|value| u8::try_from(value).ok()).map(Byte)
    }

    fn render(&self) -> String {
        format!("{:#04x}", self.0)
    }
}

impl<T: Pinned> Pinned for Option<T> {
    const KIND: Kind = T::KIND;
    const WORD: Option<&'static str> = T::WORD;

    fn parse(text: &str) -> Option<Self> {
        if text == ABSENT {
            Some(None)
        } else {
            T::parse(text).map(Some)
        }
    }

    fn render(&self) -> String {
        match self {
            Some(value) => value.render(),
            None => ABSENT.to_owned(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PinError {
    NoFile { path: PathBuf },
    Unreadable { path: PathBuf, reason: String },
    Malformed { line: usize },
    BadName { line: usize },
    Duplicate { name: String, line: usize },
    Missing { name: String },
    Unparsable { name: String, text: String },
}

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PinError::NoFile { path } => write!(f, "There is no pin file {}.", path.display()),
            PinError::Unreadable { path, reason } => write!(f, "Could not read {}: {reason}.", path.display()),
            PinError::Malformed { line } => write!(f, "Line {line} is not a `name = value` line."),
            PinError::BadName { line } => write!(
                f,
                "Line {line} has a name that is not lowercase words, digits and underscores joined by dots."
            ),
            PinError::Duplicate { name, line } => write!(f, "Line {line} pins {name} a second time."),
            PinError::Missing { name } => write!(f, "{name} is not pinned."),
            PinError::Unparsable { name, text } => write!(f, "{name} is pinned to {text:?}, which does not parse."),
        }
    }
}

fn valid_name(name: &str) -> bool {
    name.split('.').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Located,
    ByHand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    text: String,
    origin: Origin,
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.origin {
            Origin::Located => write!(f, "{}", self.text),
            Origin::ByHand => write!(f, "{}{BY_HAND}", self.text),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    values: BTreeMap<String, Entry>,
}

impl Snapshot {
    pub fn parse(text: &str) -> Result<Snapshot, PinError> {
        let mut values = BTreeMap::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let number = index + 1;
            let (name, value) = line.split_once(" = ").ok_or(PinError::Malformed { line: number })?;
            if !valid_name(name) {
                return Err(PinError::BadName { line: number });
            }
            let (text, origin) = match value.strip_suffix(BY_HAND) {
                Some(text) => (text, Origin::ByHand),
                None => (value, Origin::Located),
            };
            if text.is_empty() || text.contains([' ', '#']) {
                return Err(PinError::Malformed { line: number });
            }
            let entry = Entry {
                text: text.to_owned(),
                origin,
            };
            if values.insert(name.to_owned(), entry).is_some() {
                return Err(PinError::Duplicate {
                    name: name.to_owned(),
                    line: number,
                });
            }
        }
        Ok(Snapshot { values })
    }

    pub fn load(path: &Path) -> Result<Snapshot, PinError> {
        match fs::read_to_string(path) {
            Ok(text) => Snapshot::parse(&text),
            Err(error) if error.kind() == ErrorKind::NotFound => Err(PinError::NoFile { path: path.to_owned() }),
            Err(error) => Err(PinError::Unreadable {
                path: path.to_owned(),
                reason: error.to_string(),
            }),
        }
    }

    pub fn get<T: Pinned>(&self, name: &str) -> Result<T, PinError> {
        let entry = self
            .values
            .get(name)
            .ok_or_else(|| PinError::Missing { name: name.to_owned() })?;
        T::parse(&entry.text).ok_or_else(|| PinError::Unparsable {
            name: name.to_owned(),
            text: entry.text.clone(),
        })
    }

    pub fn origin(&self, name: &str) -> Option<Origin> {
        self.values.get(name).map(|entry| entry.origin)
    }

    pub fn set<T: Pinned>(&mut self, name: &str, value: &T, origin: Origin) {
        assert!(valid_name(name), "{name:?} is not a valid pin name.");
        let entry = Entry {
            text: value.render(),
            origin,
        };
        assert!(
            self.values.insert(name.to_owned(), entry).is_none(),
            "{name} was pinned twice."
        );
    }

    fn names_under<'a>(&'a self, scope: &'a str) -> impl Iterator<Item = &'a String> {
        self.values
            .keys()
            .filter(move |name| name.strip_prefix(scope).is_some_and(|rest| rest.starts_with('.')))
    }

    pub fn render(&self, header: &str) -> String {
        let mut text = String::new();
        for line in header.lines() {
            text.push_str("# ");
            text.push_str(line);
            text.push('\n');
        }
        for (name, entry) in &self.values {
            text.push_str(&format!("{name} = {entry}\n"));
        }
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    Macos,
}

impl Platform {
    fn name(self) -> &'static str {
        match self {
            Platform::Windows => "windows",
            Platform::Linux => "linux",
            Platform::Macos => "macos",
        }
    }

    fn variable(self) -> &'static str {
        match self {
            Platform::Windows => "KITTYCORD_TEST_PE",
            Platform::Linux => "KITTYCORD_TEST_ELF",
            Platform::Macos => "KITTYCORD_TEST_MACHO",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub platform: Platform,
    pub build: String,
}

fn pin_file_parts(platform: &str) -> (String, &'static str) {
    (format!("{platform}-"), ".txt")
}

impl Identity {
    fn path(&self) -> PathBuf {
        let (prefix, suffix) = pin_file_parts(self.platform.name());
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("pins")
            .join(format!("{prefix}{}{suffix}", self.build))
    }

    fn header(&self) -> String {
        format!(
            "Locator pins for {} build {}.\nWritten by the loader tests with {UPDATE}=1, review the diff.",
            self.platform.name(),
            self.build
        )
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug, PartialEq, Eq)]
pub enum IdentityError {
    UnknownFormat,
    Unreadable,
    NoPeBuild,
    BadProgramHeaders { entry_size: usize },
    NoBuildId,
    EmptyBuildId,
    NoUuid,
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IdentityError::UnknownFormat => write!(f, "The image is not PE, ELF or Mach-O."),
            IdentityError::Unreadable => write!(f, "The image headers run past the mapped image."),
            IdentityError::NoPeBuild => write!(f, "The PE image has no timestamp, size and checksum to name it by."),
            IdentityError::BadProgramHeaders { entry_size } => {
                write!(
                    f,
                    "The ELF program headers are {entry_size} bytes each, too small to read."
                )
            }
            IdentityError::NoBuildId => write!(f, "The ELF image has no GNU build-id note."),
            IdentityError::EmptyBuildId => write!(f, "The ELF image has an empty GNU build-id note."),
            IdentityError::NoUuid => write!(f, "The Mach-O image has no LC_UUID command."),
        }
    }
}

impl From<BuildIdError> for IdentityError {
    fn from(error: BuildIdError) -> Self {
        match error {
            BuildIdError::Unreadable => IdentityError::Unreadable,
            BuildIdError::BadProgramHeaders { entry_size } => IdentityError::BadProgramHeaders { entry_size },
            BuildIdError::NoBuildId => IdentityError::NoBuildId,
            BuildIdError::EmptyBuildId => IdentityError::EmptyBuildId,
        }
    }
}

fn macho_uuid(image: &Image) -> Result<String, IdentityError> {
    const LC_UUID: usize = 0x1b;
    let header = image.read(image.base, 0x20).ok_or(IdentityError::Unreadable)?;
    let field = |offset, len| little_endian(header, offset, len).ok_or(IdentityError::Unreadable);
    let commands = image
        .read(image.base + 0x20, field(0x14, 4)?)
        .ok_or(IdentityError::Unreadable)?;
    let mut cursor = 0;
    for _ in 0..field(0x10, 4)? {
        let field = |offset| little_endian(commands, cursor + offset, 4).ok_or(IdentityError::Unreadable);
        let (kind, size) = (field(0)?, field(4)?);
        if kind == LC_UUID {
            return commands
                .get(cursor + 8..cursor + 24)
                .map(hex_bytes)
                .ok_or(IdentityError::Unreadable);
        }
        cursor = cursor
            .checked_add(size)
            .filter(|_| size >= 8)
            .ok_or(IdentityError::Unreadable)?;
    }
    Err(IdentityError::NoUuid)
}

pub fn identity(image: &Image) -> Result<Identity, IdentityError> {
    let magic = image.read(image.base, 4).ok_or(IdentityError::Unreadable)?;
    let (platform, build) = if magic.starts_with(b"MZ") {
        let build = image.build().map_err(|_| IdentityError::NoPeBuild)?;
        let (_, build) = build.split_once('-').ok_or(IdentityError::NoPeBuild)?;
        (Platform::Windows, build.to_owned())
    } else if magic == b"\x7fELF" {
        (Platform::Linux, hex_bytes(image.elf_build_id()?))
    } else if magic == [0xcf, 0xfa, 0xed, 0xfe] {
        (Platform::Macos, macho_uuid(image)?)
    } else {
        return Err(IdentityError::UnknownFormat);
    };
    Ok(Identity { platform, build })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    Check,
    Update,
    Survey,
}

#[derive(Debug, PartialEq, Eq)]
enum RunRefusal {
    UpdateInCi,
    UpdateAndSurvey,
}

impl fmt::Display for RunRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunRefusal::UpdateInCi => write!(
                f,
                "{UPDATE}=1 rewrites the pin files, so it is refused while {CI} is set. {SURVEY}=1 only prints."
            ),
            RunRefusal::UpdateAndSurvey => write!(
                f,
                "{UPDATE}=1 writes the pin files and {SURVEY}=1 writes nothing, so the two are refused together. Set one."
            ),
        }
    }
}

fn run_from(update: Option<&OsStr>, survey: Option<&OsStr>, ci: Option<&OsStr>) -> Result<Run, RunRefusal> {
    let on = |value: Option<&OsStr>| value.is_some_and(|value| value == "1");
    let in_ci = ci.is_some_and(|value| !value.is_empty());
    match (on(update), on(survey)) {
        (true, true) => Err(RunRefusal::UpdateAndSurvey),
        (true, false) if in_ci => Err(RunRefusal::UpdateInCi),
        (true, false) => Ok(Run::Update),
        (false, true) => Ok(Run::Survey),
        (false, false) => Ok(Run::Check),
    }
}

fn run() -> Run {
    let (update, survey, ci) = (std::env::var_os(UPDATE), std::env::var_os(SURVEY), std::env::var_os(CI));
    run_from(update.as_deref(), survey.as_deref(), ci.as_deref()).unwrap_or_else(|refusal| panic!("{refusal}"))
}

#[derive(Debug, PartialEq, Eq)]
enum Change {
    Added { name: String, value: String },
    Changed { name: String, old: String, new: String },
    Dropped { name: String, old: String },
    Removed { file: String },
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Change::Added { name, value } => write!(f, "added {name} = {value}"),
            Change::Changed { name, old, new } => write!(f, "changed {name} from {old} to {new}"),
            Change::Dropped { name, old } => write!(f, "dropped {name}, was {old}"),
            Change::Removed { file } => write!(f, "removed {file}, two newer builds are pinned"),
        }
    }
}

impl Change {
    fn name(&self) -> &str {
        match self {
            Change::Added { name, .. } | Change::Changed { name, .. } | Change::Dropped { name, .. } => name,
            Change::Removed { file } => file,
        }
    }
}

fn first_written(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.lines().find_map(|line| {
        line.strip_prefix("# ")?
            .strip_prefix(FIRST_WRITTEN)?
            .trim_end_matches(['\r', '.'])
            .parse()
            .ok()
    })
}

fn merge(file: &mut Snapshot, scope: &str, found: &Snapshot) -> Vec<Change> {
    let names: Vec<String> = file.names_under(scope).cloned().collect();
    let previous: BTreeMap<String, Entry> = names
        .into_iter()
        .filter_map(|name| file.values.remove_entry(&name))
        .collect();
    let mut changes = Vec::new();
    for (name, old) in &previous {
        match found.values.get(name) {
            None => changes.push(Change::Dropped {
                name: name.clone(),
                old: old.to_string(),
            }),
            Some(new) if new != old => changes.push(Change::Changed {
                name: name.clone(),
                old: old.to_string(),
                new: new.to_string(),
            }),
            Some(_) => {}
        }
    }
    for (name, value) in &found.values {
        if !previous.contains_key(name) {
            changes.push(Change::Added {
                name: name.clone(),
                value: value.to_string(),
            });
        }
    }
    changes.sort_by(|one, other| one.name().cmp(other.name()));
    file.values.extend(found.values.clone());
    changes
}

#[derive(Debug, PartialEq, Eq)]
enum Review {
    Changed {
        name: String,
        old: String,
        new: String,
    },
    Unseen {
        name: String,
        value: String,
        others: BTreeSet<String>,
    },
}

impl fmt::Display for Review {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Review::Changed { name, old, new } => write!(f, "review {name}, it changed from {old} to {new}"),
            Review::Unseen { name, value, others } if others.is_empty() => {
                write!(f, "review {name} = {value}, no other build pins it")
            }
            Review::Unseen { name, value, others } => {
                let others: Vec<&str> = others.iter().map(String::as_str).collect();
                write!(f, "review {name} = {value}, other builds pin {}", others.join(", "))
            }
        }
    }
}

fn reviews(
    found: &Snapshot,
    layout: &BTreeSet<String>,
    stored: &Snapshot,
    known: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<Review> {
    let mut reviews = Vec::new();
    for name in layout {
        let Some(Entry { text: new, .. }) = found.values.get(name) else {
            continue;
        };
        let others = known.get(name);
        match stored.values.get(name) {
            Some(Entry { text: old, .. }) if old != new => reviews.push(Review::Changed {
                name: name.clone(),
                old: old.clone(),
                new: new.clone(),
            }),
            _ if others.is_some_and(|others| others.contains(new)) => {}
            _ => reviews.push(Review::Unseen {
                name: name.clone(),
                value: new.clone(),
                others: others.cloned().unwrap_or_default(),
            }),
        }
    }
    reviews
}

enum Mode {
    Check(Snapshot),
    Update(Snapshot),
    Survey,
}

struct Target {
    path: PathBuf,
    header: String,
    label: String,
    platform: &'static str,
    variable: &'static str,
}

impl Target {
    fn known(&self) -> BTreeMap<String, BTreeSet<String>> {
        let (prefix, suffix) = pin_file_parts(self.platform);
        let folder = self.path.parent().unwrap_or(Path::new("."));
        let entries = fs::read_dir(folder).unwrap_or_else(|error| panic!("{}: {error}", folder.display()));
        let mut known: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for entry in entries {
            let path = entry
                .unwrap_or_else(|error| panic!("{}: {error}", folder.display()))
                .path();
            let ours = path
                .file_name()
                .and_then(OsStr::to_str)
                .and_then(|name| name.strip_prefix(&prefix)?.strip_suffix(suffix))
                .is_some_and(|build| !build.is_empty());
            if !ours || path == self.path {
                continue;
            }
            let snapshot = Snapshot::load(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            for (name, entry) in snapshot.values {
                known.entry(name).or_default().insert(entry.text);
            }
        }
        known
    }
}

impl Identity {
    fn target(&self) -> Target {
        Target {
            path: self.path(),
            header: self.header(),
            label: format!("{} build {}", self.platform.name(), self.build),
            platform: self.platform.name(),
            variable: self.platform.variable(),
        }
    }
}

fn named_for<T: Pinned>(name: &str, list: bool) {
    let Some(word) = T::WORD else {
        return;
    };
    let leaf = name.rsplit('.').next().unwrap_or(name);
    let plural = format!("_{word}s");
    assert!(
        leaf == word || leaf.ends_with(&format!("_{word}")) || list && leaf.ends_with(&plural),
        "{name} must end in `{word}` to say what it holds."
    );
}

static OPENED: Mutex<Vec<(PathBuf, &'static str)>> = Mutex::new(Vec::new());
static WRITING: Mutex<()> = Mutex::new(());

fn overlaps(one: &str, other: &str) -> bool {
    let under = |inner: &str, outer: &str| inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('.'));
    one == other || under(one, other) || under(other, one)
}

pub struct Pins {
    base: usize,
    target: Target,
    scope: &'static str,
    mode: Mode,
    found: Snapshot,
    layout: BTreeSet<String>,
}

impl Pins {
    pub fn open(image: &Image, scope: &'static str) -> Pins {
        let identity = identity(image).unwrap_or_else(|error| panic!("{error} So it has no pin file."));
        Pins::begin(identity.target(), image.base, scope, run())
    }

    fn begin(target: Target, base: usize, scope: &'static str, run: Run) -> Pins {
        assert!(valid_name(scope), "{scope:?} is not a valid pin scope.");
        {
            let mut opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((_, other)) = opened
                .iter()
                .find(|(at, other)| *at == target.path && overlaps(scope, other))
            {
                panic!("The pin scope {scope} overlaps {other}, every test needs its own.");
            }
            opened.push((target.path.clone(), scope));
        }
        let mode = match (Snapshot::load(&target.path), run) {
            (Ok(stored), Run::Check) => Mode::Check(stored),
            (Ok(stored), Run::Update) => Mode::Update(stored),
            (Ok(stored), Run::Survey) => Mode::Check(stored),
            (Err(PinError::NoFile { .. }), Run::Update) => Mode::Update(Snapshot::default()),
            (Err(PinError::NoFile { .. }), Run::Survey) => Mode::Survey,
            (Err(PinError::NoFile { path }), Run::Check) => panic!(
                "There are no pins for {}. Run `{UPDATE_COMMAND}` with {} set, then review the new {}. \
                 Set {SURVEY}=1 instead to only print what the locators find.",
                target.label,
                target.variable,
                path.display()
            ),
            (Err(error), _) => panic!("{}: {error}", target.path.display()),
        };
        Pins {
            base,
            target,
            scope,
            mode,
            found: Snapshot::default(),
            layout: BTreeSet::new(),
        }
    }

    fn full(&self, name: &str) -> String {
        format!("{}.{name}", self.scope)
    }

    pub fn pin<T: Pinned>(&mut self, name: &str, found: T) {
        let full = self.full(name);
        named_for::<T>(&full, false);
        self.compare(full, found);
    }

    fn compare<T: Pinned>(&mut self, full: String, found: T) {
        if let Mode::Check(stored) = &self.mode {
            let pinned: T = stored
                .get(&full)
                .unwrap_or_else(|error| panic!("{}: {error}", self.target.label));
            assert!(
                found == pinned,
                "{full} on {} is {}, pinned {}.",
                self.target.label,
                found.render(),
                pinned.render()
            );
        }
        match (&self.mode, T::KIND) {
            (Mode::Check(_), _) | (_, Kind::Address) => {}
            (Mode::Update(_) | Mode::Survey, Kind::Layout) => {
                self.layout.insert(full.clone());
            }
        }
        self.found.set(&full, &found, Origin::Located);
    }

    pub fn list<T: Pinned>(&mut self, name: &str, found: impl IntoIterator<Item = T>) {
        named_for::<T>(&self.full(name), true);
        let found: Vec<T> = found.into_iter().collect();
        self.pin(&format!("{name}.count"), Count(found.len()));
        for (index, value) in found.into_iter().enumerate() {
            self.compare(self.full(&format!("{name}.{index}")), value);
        }
    }

    pub fn address(&mut self, name: &str, at: usize) {
        let rva = at.checked_sub(self.base).expect("an address inside the image");
        self.pin(name, Address(rva));
    }

    pub fn addresses(&mut self, name: &str, found: impl IntoIterator<Item = usize>) {
        let base = self.base;
        let rvas: Vec<Address> = found
            .into_iter()
            .map(|at| Address(at.checked_sub(base).expect("an address inside the image")))
            .collect();
        self.list(name, rvas);
    }

    pub fn address_by_hand(&mut self, name: &str, how: &str) -> usize {
        let Address(rva) = self.by_hand(name, how);
        self.base + rva
    }

    pub fn by_hand<T: Pinned>(&mut self, name: &str, how: &str) -> T {
        let full = self.full(name);
        let stored = match &self.mode {
            Mode::Check(stored) | Mode::Update(stored) => stored,
            Mode::Survey => panic!(
                "{full} is found by hand, so it cannot be surveyed on {}, which has no pin file. {how}",
                self.target.label
            ),
        };
        match (stored.get::<T>(&full), stored.origin(&full)) {
            (Ok(value), Some(Origin::ByHand)) => {
                self.found.set(&full, &value, Origin::ByHand);
                value
            }
            (Ok(_), _) => panic!(
                "{full} on {} is found by hand, so its line needs `{}` at the end.",
                self.target.label,
                BY_HAND.trim_start()
            ),
            (Err(PinError::Missing { .. }), _) => panic!(
                "{full} is found by hand and {} has no value for it. {how} Add it as `{full} = <value>{BY_HAND}`.",
                self.target.path.display()
            ),
            (Err(error), _) => panic!("{}: {error}", self.target.label),
        }
    }

    fn report(&self) -> Vec<String> {
        let lines: Vec<String> = match &self.mode {
            Mode::Update(stored) => {
                let reviews = reviews(&self.found, &self.layout, stored, &self.target.known());
                let changes = self.write();
                let changes = changes.iter().map(ToString::to_string);
                changes.chain(reviews.iter().map(ToString::to_string)).collect()
            }
            Mode::Survey => {
                let reviews = reviews(&self.found, &self.layout, &Snapshot::default(), &self.target.known());
                let surveyed = self.found.values.iter();
                let surveyed = surveyed.map(|(name, entry)| format!("survey {name} = {entry}"));
                surveyed.chain(reviews.iter().map(ToString::to_string)).collect()
            }
            Mode::Check(stored) => {
                let unchecked: Vec<&String> = stored
                    .names_under(self.scope)
                    .filter(|name| !self.found.values.contains_key(*name))
                    .collect();
                assert!(
                    unchecked.is_empty(),
                    "{} pins {unchecked:?}, which no test checked. Run with {UPDATE}=1 to drop them.",
                    self.target.label
                );
                Vec::new()
            }
        };
        lines
            .into_iter()
            .map(|line| format!("{}: {line}", self.target.label))
            .collect()
    }

    fn write(&self) -> Vec<Change> {
        let path = &self.target.path;
        let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut file, written) = match Snapshot::load(path) {
            Ok(snapshot) => (snapshot, None),
            Err(PinError::NoFile { .. }) => (
                Snapshot::default(),
                Some(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()),
            ),
            Err(error) => panic!("{}: {error}", path.display()),
        };
        let mut changes = merge(&mut file, self.scope, &self.found);
        let header = match written.or_else(|| first_written(path)) {
            Some(at) => format!("{}\n{FIRST_WRITTEN}{at}.", self.target.header),
            None => self.target.header.clone(),
        };
        fs::create_dir_all(path.parent().expect("a pin file has a folder")).unwrap();
        let temporary = path.with_extension("txt.tmp");
        fs::write(&temporary, file.render(&header)).unwrap();
        fs::rename(&temporary, path).unwrap();
        let Some((platform, _)) = written
            .and(path.file_name())
            .and_then(OsStr::to_str)
            .and_then(|name| name.split_once('-'))
        else {
            return changes;
        };
        let mut others: Vec<(Option<u64>, PathBuf)> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|other| {
                other != path
                    && other.extension().is_some_and(|extension| extension == "txt")
                    && other
                        .file_name()
                        .and_then(OsStr::to_str)
                        .is_some_and(|name| name.starts_with(&format!("{platform}-")))
            })
            .map(|other| (first_written(&other), other))
            .collect();
        others.sort_by(|one, other| other.cmp(one));
        for (_, old) in others.into_iter().skip(1) {
            fs::remove_file(&old).unwrap();
            changes.push(Change::Removed {
                file: old.file_name().unwrap().to_string_lossy().into_owned(),
            });
        }
        changes
    }
}

impl Drop for Pins {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let lines = self.report();
        let mut report = std::io::stderr().lock();
        for line in lines {
            let _ = writeln!(report, "{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Address, Byte, Change, Count, IdentityError, Index, Offset, Origin, PinError, Pins, Review, Run, RunRefusal,
        Size, Snapshot, Target, identity, merge, reviews, run_from,
    };
    use crate::utils::image::Image;
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::OsStr;
    use std::path::Path;

    fn elf(entry_size: u16, note: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x100];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        bytes[0x36..0x38].copy_from_slice(&entry_size.to_le_bytes());
        bytes[0x38..0x3a].copy_from_slice(&1u16.to_le_bytes());
        bytes[0x40..0x44].copy_from_slice(&4u32.to_le_bytes());
        bytes[0x50..0x58].copy_from_slice(&0x80u64.to_le_bytes());
        bytes[0x60..0x68].copy_from_slice(&(note.len() as u64).to_le_bytes());
        bytes[0x80..0x80 + note.len()].copy_from_slice(note);
        bytes
    }

    fn build_id_note(id: &[u8]) -> Vec<u8> {
        let mut note = Vec::new();
        note.extend(4u32.to_le_bytes());
        note.extend((id.len() as u32).to_le_bytes());
        note.extend(3u32.to_le_bytes());
        note.extend(b"GNU\0");
        note.extend(id);
        note
    }

    fn identify(bytes: &[u8]) -> Result<String, IdentityError> {
        identity(&Image::new(bytes.as_ptr() as usize, bytes.len())).map(|identity| identity.build)
    }

    fn scratch_folder() -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("equicord-pins-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn fresh_folder(test: &str) -> std::path::PathBuf {
        let folder = scratch_folder().join(test);
        match std::fs::remove_dir_all(&folder) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => panic!("{}: {error}", folder.display()),
            _ => {}
        }
        std::fs::create_dir(&folder).unwrap();
        folder
    }

    fn scratch(test: &str, text: &str) -> Target {
        let folder = scratch_folder();
        let path = folder.join(format!("{test}.txt"));
        std::fs::write(&path, text).unwrap();
        Target {
            path,
            header: "A made-up build.".to_owned(),
            label: "made-up build 1".to_owned(),
            platform: "made-up",
            variable: "KITTYCORD_TEST_PE",
        }
    }

    #[test]
    #[should_panic(
        expected = "There are no pins for made-up build 1. Run `KITTYCORD_UPDATE_PINS=1 cargo test -p kittycord-loader -- --test-threads=1` with KITTYCORD_TEST_PE set"
    )]
    fn a_build_without_pins_names_the_command_that_writes_them() {
        let mut target = scratch("no_file", "");
        std::fs::remove_file(&target.path).unwrap();
        target.path.set_extension("absent");
        Pins::begin(target, 0, "a", Run::Check);
    }

    #[test]
    fn a_value_that_matches_its_pin_passes() {
        let target = scratch("matches", "a.at = 0x10\n");
        Pins::begin(target, 0x1000, "a", Run::Check).address("at", 0x1010);
    }

    #[test]
    #[should_panic(expected = "a.at on made-up build 1 is 0x20, pinned 0x10.")]
    fn a_value_that_differs_from_its_pin_fails() {
        let target = scratch("differs", "a.at = 0x10\n");
        Pins::begin(target, 0x1000, "a", Run::Check).address("at", 0x1020);
    }

    #[test]
    #[should_panic(expected = "made-up build 1: a.other is not pinned.")]
    fn a_name_missing_from_the_file_fails() {
        let target = scratch("missing_name", "a.at = 0x10\n");
        Pins::begin(target, 0, "a", Run::Check).pin("other", Address(0x10));
    }

    #[test]
    #[should_panic(expected = "made-up build 1 pins [\"a.stale\"], which no test checked.")]
    fn a_pinned_name_no_test_checks_fails() {
        let target = scratch("unchecked", "a.at = 0x10\na.stale = 0x20\nb.other = 0x30\n");
        Pins::begin(target, 0, "a", Run::Check).pin("at", Address(0x10));
    }

    #[test]
    #[should_panic(expected = "a.items.count on made-up build 1 is 1, pinned 2.")]
    fn a_shorter_list_fails_on_its_count() {
        let target = scratch(
            "shorter_list",
            "a.items.count = 2
a.items.0 = 0x10
a.items.1 = 0x20
",
        );
        let mut pins = Pins::begin(target, 0, "a", Run::Check);
        pins.list("items", [Address(0x10)]);
    }

    fn opened_scopes(folder: &Path, scopes: &mut Vec<String>) {
        const OPEN: &str = "Pins::open(&image, \"";
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                opened_scopes(&path, scopes);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for (at, _) in text.match_indices(OPEN) {
                    let rest = &text[at + OPEN.len()..];
                    scopes.push(rest[..rest.find('"').unwrap()].to_owned());
                }
            }
        }
    }

    fn orphans<'a>(snapshot: &'a Snapshot, scopes: &[String]) -> Vec<&'a String> {
        snapshot
            .values
            .keys()
            .filter(|name| {
                !scopes.iter().any(|scope| {
                    name.strip_prefix(scope.as_str())
                        .is_some_and(|rest| rest.starts_with('.'))
                })
            })
            .collect()
    }

    #[test]
    fn a_name_outside_every_opened_scope_is_an_orphan() {
        let snapshot = Snapshot::parse("a.b.c = 0x1\na.bc = 0x2\nd.e = 0x3\n").unwrap();
        let scopes = ["a.b".to_owned(), "d".to_owned()];
        assert_eq!(orphans(&snapshot, &scopes), vec!["a.bc"]);
    }

    #[test]
    fn every_pinned_name_belongs_to_a_scope_a_test_opens() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut scopes = Vec::new();
        opened_scopes(&root.join("src"), &mut scopes);
        assert!(scopes.iter().any(|scope| scope == "gpui.builders"), "{scopes:?}");
        for entry in std::fs::read_dir(root.join("tests/pins")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "txt") {
                continue;
            }
            let snapshot = Snapshot::load(&path).unwrap();
            let orphans = orphans(&snapshot, &scopes);
            assert!(
                orphans.is_empty(),
                "{} pins {orphans:?}, which no test opens a scope for.",
                path.display()
            );
        }
    }

    const HOW: &str = "It is the made-up store.";

    #[test]
    fn a_value_found_by_hand_keeps_its_mark_through_an_update() {
        let target = scratch("kept_mark", "a.store = 0x10 # by hand\na.x = 0x1\n");
        let path = target.path.clone();
        let mut pins = Pins::begin(target, 0x1000, "a", Run::Update);
        assert_eq!(pins.address_by_hand("store", HOW), 0x1010);
        pins.pin("x", Address(0x2));
        assert_eq!(
            pins.write(),
            vec![Change::Changed {
                name: "a.x".to_owned(),
                old: "0x1".to_owned(),
                new: "0x2".to_owned()
            }]
        );
        drop(pins);
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "# A made-up build.\na.store = 0x10 # by hand\na.x = 0x2\n"
        );
    }

    #[test]
    fn a_rewrite_keeps_the_time_the_file_was_first_written() {
        let target = scratch("first_written", "# First written at unix time 5.\na.x = 0x1\n");
        let path = target.path.clone();
        let mut pins = Pins::begin(target, 0, "a", Run::Update);
        pins.pin("x", Address(0x2));
        drop(pins);
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "# A made-up build.\n# First written at unix time 5.\na.x = 0x2\n"
        );
    }

    #[test]
    fn a_new_build_removes_its_platforms_files_beyond_the_newest_two() {
        let folder = std::env::temp_dir().join(format!("equicord-pins-{}-new-build", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        for (name, text) in [
            ("windows-unmarked.txt", "a.x = 0x1\n"),
            ("windows-older.txt", "# First written at unix time 100.\na.x = 0x1\n"),
            ("windows-newer.txt", "# First written at unix time 200.\na.x = 0x1\n"),
            ("linux-unmarked.txt", "a.x = 0x1\n"),
        ] {
            std::fs::write(folder.join(name), text).unwrap();
        }
        let target = Target {
            path: folder.join("windows-new.txt"),
            header: "A made-up build.".to_owned(),
            label: "made-up build 1".to_owned(),
            platform: "windows",
            variable: "KITTYCORD_TEST_PE",
        };
        let path = target.path.clone();
        let mut pins = Pins::begin(target, 0, "a", Run::Update);
        pins.pin("x", Address(0x1));
        let changes = pins.write();
        assert_eq!(
            changes[1..],
            [
                Change::Removed {
                    file: "windows-older.txt".to_owned()
                },
                Change::Removed {
                    file: "windows-unmarked.txt".to_owned()
                },
            ]
        );
        assert_eq!(
            changes[2].to_string(),
            "removed windows-unmarked.txt, two newer builds are pinned"
        );
        drop(pins);
        let mut left: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["linux-unmarked.txt", "windows-new.txt", "windows-newer.txt"]);
        assert!(
            std::fs::read_to_string(path)
                .unwrap()
                .starts_with("# A made-up build.\n# First written at unix time ")
        );
    }

    #[test]
    #[should_panic(expected = "a.store is found by hand and")]
    fn a_missing_value_found_by_hand_fails_an_update_by_name() {
        let target = scratch("missing_by_hand_update", "a.x = 0x1\n");
        Pins::begin(target, 0, "a", Run::Update).address_by_hand("store", HOW);
    }

    #[test]
    #[should_panic(expected = "has no value for it. It is the made-up store. Add it as `a.store = <value> # by hand`.")]
    fn a_missing_value_found_by_hand_says_how_to_find_it() {
        let target = scratch("missing_by_hand_check", "a.x = 0x1\n");
        Pins::begin(target, 0, "a", Run::Check).address_by_hand("store", HOW);
    }

    #[test]
    #[should_panic(expected = "a.store on made-up build 1 is found by hand, so its line needs `# by hand` at the end.")]
    fn a_value_found_by_hand_needs_its_mark() {
        let target = scratch("unmarked", "a.store = 0x10\n");
        Pins::begin(target, 0, "a", Run::Check).address_by_hand("store", HOW);
    }

    #[test]
    #[should_panic(expected = "a.field must end in `offset` to say what it holds.")]
    fn an_offset_needs_the_word_in_its_name() {
        let target = scratch("offset_name", "a.field = 0x10\n");
        Pins::begin(target, 0, "a", Run::Check).pin("field", Offset(0x10));
    }

    #[test]
    fn sizes_and_offsets_are_pinned_by_their_names() {
        let target = scratch(
            "named",
            "a.field_offset = 0x10\na.size = 0x20\na.view_offsets.count = 1\na.view_offsets.0 = 0x8\n",
        );
        let mut pins = Pins::begin(target, 0, "a", Run::Check);
        pins.pin("field_offset", Offset(0x10));
        pins.pin("size", Size(0x20));
        pins.list("view_offsets", [Offset(0x8)]);
    }

    #[test]
    fn an_update_reports_every_added_changed_and_dropped_name() {
        let mut file = Snapshot::parse(
            "a.kept = 0x1
a.moved = 0x2
a.gone = 0x3
b.other = 0x4
",
        )
        .unwrap();
        let found = Snapshot::parse(
            "a.kept = 0x1
a.moved = 0x5
a.new = 0x6
",
        )
        .unwrap();
        assert_eq!(
            merge(&mut file, "a", &found),
            vec![
                Change::Dropped {
                    name: "a.gone".to_owned(),
                    old: "0x3".to_owned()
                },
                Change::Changed {
                    name: "a.moved".to_owned(),
                    old: "0x2".to_owned(),
                    new: "0x5".to_owned()
                },
                Change::Added {
                    name: "a.new".to_owned(),
                    value: "0x6".to_owned()
                },
            ]
        );
        assert_eq!(
            file,
            Snapshot::parse(
                "a.kept = 0x1
a.moved = 0x5
a.new = 0x6
b.other = 0x4
"
            )
            .unwrap()
        );
        assert_eq!(
            Change::Changed {
                name: "a.moved".to_owned(),
                old: "0x2".to_owned(),
                new: "0x5".to_owned()
            }
            .to_string(),
            "changed a.moved from 0x2 to 0x5"
        );
    }

    #[test]
    fn update_mode_is_refused_in_ci() {
        let one = Some(OsStr::new("1"));
        assert_eq!(
            run_from(one, None, Some(OsStr::new("true"))),
            Err(RunRefusal::UpdateInCi)
        );
        assert_eq!(run_from(one, None, None), Ok(Run::Update));
        assert_eq!(run_from(one, None, Some(OsStr::new(""))), Ok(Run::Update));
        assert_eq!(run_from(None, None, Some(OsStr::new("true"))), Ok(Run::Check));
        assert_eq!(run_from(Some(OsStr::new("0")), None, None), Ok(Run::Check));
    }

    #[test]
    fn a_survey_is_accepted_in_ci() {
        let one = Some(OsStr::new("1"));
        assert_eq!(run_from(None, one, Some(OsStr::new("true"))), Ok(Run::Survey));
        assert_eq!(run_from(None, one, None), Ok(Run::Survey));
        assert_eq!(run_from(None, Some(OsStr::new("0")), None), Ok(Run::Check));
    }

    #[test]
    fn an_update_and_a_survey_together_are_refused() {
        let one = Some(OsStr::new("1"));
        assert_eq!(run_from(one, one, None), Err(RunRefusal::UpdateAndSurvey));
        assert_eq!(
            run_from(one, one, Some(OsStr::new("true"))),
            Err(RunRefusal::UpdateAndSurvey)
        );
        assert_eq!(
            RunRefusal::UpdateAndSurvey.to_string(),
            "KITTYCORD_UPDATE_PINS=1 writes the pin files and KITTYCORD_SURVEY_PINS=1 writes nothing, so the two are refused together. Set one."
        );
    }

    fn made_up(folder: &Path, build: u32) -> Target {
        Target {
            path: folder.join(format!("made-up-{build}.txt")),
            header: "A made-up build.".to_owned(),
            label: format!("made-up build {build}"),
            platform: "made-up",
            variable: "KITTYCORD_TEST_PE",
        }
    }

    #[test]
    fn an_update_reports_its_changes_and_the_layout_values_to_review() {
        let folder = fresh_folder("update_report");
        std::fs::write(folder.join("made-up-1.txt"), "a.at = 0x5\na.kept_offset = 0x8\n").unwrap();
        std::fs::write(
            folder.join("made-up-2.txt"),
            "a.at = 0x10\na.field_offset = 0x20\na.kept_offset = 0x8\na.only_offset = 0x40\n",
        )
        .unwrap();
        let mut pins = Pins::begin(made_up(&folder, 2), 0, "a", Run::Update);
        pins.pin("at", Address(0x11));
        pins.pin("field_offset", Offset(0x28));
        pins.pin("kept_offset", Offset(0x8));
        pins.pin("only_offset", Offset(0x40));
        assert_eq!(
            pins.report(),
            vec![
                "made-up build 2: changed a.at from 0x10 to 0x11",
                "made-up build 2: changed a.field_offset from 0x20 to 0x28",
                "made-up build 2: review a.field_offset, it changed from 0x20 to 0x28",
                "made-up build 2: review a.only_offset = 0x40, no other build pins it",
            ]
        );
        drop(pins);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_survey_of_a_build_without_pins_reports_what_it_found_and_writes_nothing() {
        let folder = fresh_folder("survey_report");
        std::fs::write(
            folder.join("made-up-1.txt"),
            "a.field_offset = 0x20\na.kept_offset = 0x8\n",
        )
        .unwrap();
        let target = made_up(&folder, 3);
        let path = target.path.clone();
        let mut pins = Pins::begin(target, 0x1000, "a", Run::Survey);
        pins.address("at", 0x1030);
        pins.pin("field_offset", Offset(0x28));
        pins.pin("kept_offset", Offset(0x8));
        pins.list("items", [Address(0x30)]);
        assert_eq!(
            pins.report(),
            vec![
                "made-up build 3: survey a.at = 0x30",
                "made-up build 3: survey a.field_offset = 0x28",
                "made-up build 3: survey a.items.0 = 0x30",
                "made-up build 3: survey a.items.count = 1",
                "made-up build 3: survey a.kept_offset = 0x8",
                "made-up build 3: review a.field_offset = 0x28, other builds pin 0x20",
                "made-up build 3: review a.items.count = 1, no other build pins it",
            ]
        );
        drop(pins);
        assert!(!path.exists(), "{} was written.", path.display());
        assert_eq!(
            std::fs::read_dir(&folder).unwrap().count(),
            1,
            "a survey wrote or removed a pin file."
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    #[should_panic(expected = "a.at on made-up build 1 is 0x20, pinned 0x10.")]
    fn a_survey_of_a_build_with_pins_fails_on_a_wrong_value() {
        let target = scratch("survey_differs", "a.at = 0x10\n");
        Pins::begin(target, 0x1000, "a", Run::Survey).address("at", 0x1020);
    }

    #[test]
    #[should_panic(
        expected = "a.store is found by hand, so it cannot be surveyed on made-up build 1, which has no pin file. It is the made-up store."
    )]
    fn a_value_found_by_hand_cannot_be_surveyed() {
        let mut target = scratch("survey_by_hand", "");
        std::fs::remove_file(&target.path).unwrap();
        target.path.set_extension("surveyed");
        Pins::begin(target, 0, "a", Run::Survey).address_by_hand("store", HOW);
    }

    fn names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_changed_offset_or_size_is_reviewed_and_a_changed_address_is_not() {
        let target = scratch(
            "review_changed",
            "a.at = 0x10\na.field_offset = 0x20\na.size = 0x30\na.kept_offset = 0x8\n",
        );
        let mut pins = Pins::begin(target, 0, "a", Run::Update);
        pins.pin("at", Address(0x11));
        pins.pin("field_offset", Offset(0x28));
        pins.pin("size", Size(0x38));
        pins.pin("kept_offset", Offset(0x8));
        assert_eq!(pins.layout, names(&["a.field_offset", "a.kept_offset", "a.size"]));
        let stored =
            Snapshot::parse("a.at = 0x10\na.field_offset = 0x20\na.size = 0x30\na.kept_offset = 0x8\n").unwrap();
        let known = BTreeMap::from([("a.kept_offset".to_owned(), names(&["0x8"]))]);
        let found = reviews(&pins.found, &pins.layout, &stored, &known);
        drop(pins);
        assert_eq!(
            found,
            vec![
                Review::Changed {
                    name: "a.field_offset".to_owned(),
                    old: "0x20".to_owned(),
                    new: "0x28".to_owned()
                },
                Review::Changed {
                    name: "a.size".to_owned(),
                    old: "0x30".to_owned(),
                    new: "0x38".to_owned()
                },
            ]
        );
        assert_eq!(
            found[0].to_string(),
            "review a.field_offset, it changed from 0x20 to 0x28"
        );
    }

    #[test]
    fn a_layout_value_no_other_build_pins_is_reviewed() {
        let found = Snapshot::parse(
            "a.at = 0x99\na.current_offset = 0x1460\na.users_offset = 0x1aa0\na.new_size = 0x10\na.slots.count = 2\n",
        )
        .unwrap();
        let layout = names(&["a.current_offset", "a.users_offset", "a.new_size", "a.slots.count"]);
        let known = BTreeMap::from([
            ("a.at".to_owned(), names(&["0x10"])),
            ("a.current_offset".to_owned(), names(&["0x2340", "0x2348"])),
            ("a.users_offset".to_owned(), names(&["0x1aa0"])),
            ("a.slots.count".to_owned(), names(&["2"])),
        ]);
        let found = reviews(&found, &layout, &Snapshot::default(), &known);
        assert_eq!(
            found,
            vec![
                Review::Unseen {
                    name: "a.current_offset".to_owned(),
                    value: "0x1460".to_owned(),
                    others: names(&["0x2340", "0x2348"])
                },
                Review::Unseen {
                    name: "a.new_size".to_owned(),
                    value: "0x10".to_owned(),
                    others: BTreeSet::new()
                },
            ]
        );
        assert_eq!(
            found[0].to_string(),
            "review a.current_offset = 0x1460, other builds pin 0x2340, 0x2348"
        );
        assert_eq!(found[1].to_string(), "review a.new_size = 0x10, no other build pins it");
    }

    #[test]
    fn the_values_other_builds_pin_come_from_the_other_files_of_the_same_platform() {
        let folder = fresh_folder("known");
        std::fs::write(
            folder.join("made-up-1.txt"),
            "a.field_offset = 0x20\na.store = 0x5 # by hand\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("made-up-2.txt"),
            "a.field_offset = 0x50\na.only_offset = 0x60\n",
        )
        .unwrap();
        std::fs::write(folder.join("other-1.txt"), "a.field_offset = 0x30\n").unwrap();
        std::fs::write(folder.join("made-up-3.log"), "a.field_offset = 0x38\n").unwrap();
        std::fs::write(folder.join("made-up-.txt"), "a.field_offset = 0x40\n").unwrap();
        let target = Target {
            path: folder.join("made-up-2.txt"),
            header: "A made-up build.".to_owned(),
            label: "made-up build 2".to_owned(),
            platform: "made-up",
            variable: "KITTYCORD_TEST_PE",
        };
        assert_eq!(
            target.known(),
            BTreeMap::from([
                ("a.field_offset".to_owned(), names(&["0x20"])),
                ("a.store".to_owned(), names(&["0x5"])),
            ])
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn reads_the_gnu_build_id_of_an_elf_image() {
        assert_eq!(
            identify(&elf(0x38, &build_id_note(&[0xd4, 0x21, 0x3d]))),
            Ok("d4213d".to_owned())
        );
    }

    #[test]
    fn refuses_elf_program_headers_too_small_to_read() {
        let note = build_id_note(&[0xd4]);
        assert_eq!(
            identify(&elf(0, &note)),
            Err(IdentityError::BadProgramHeaders { entry_size: 0 })
        );
        assert_eq!(
            identify(&elf(0x20, &note)),
            Err(IdentityError::BadProgramHeaders { entry_size: 0x20 })
        );
    }

    #[test]
    fn refuses_an_empty_elf_build_id() {
        assert_eq!(
            identify(&elf(0x38, &build_id_note(&[]))),
            Err(IdentityError::EmptyBuildId)
        );
    }

    #[test]
    fn refuses_an_elf_image_without_a_build_id() {
        assert_eq!(identify(&elf(0x38, &[])), Err(IdentityError::NoBuildId));
    }

    const TEXT: &str = "# A made-up build.\na.list.0 = 0x10\na.list.1 = 0x20\nb.count = 3\nb.missing = none\n";

    #[test]
    fn reads_a_mark_for_a_value_found_by_hand() {
        let snapshot = Snapshot::parse("a.store = 0x10 # by hand\na.x = 0x1\n").unwrap();
        assert_eq!(snapshot.origin("a.store"), Some(Origin::ByHand));
        assert_eq!(snapshot.origin("a.x"), Some(Origin::Located));
        assert_eq!(snapshot.get::<Address>("a.store"), Ok(Address(0x10)));
        assert_eq!(
            Snapshot::parse("a.store = 0x10 # by eye\n"),
            Err(PinError::Malformed { line: 1 })
        );
    }

    #[test]
    fn reads_each_kind_of_value_by_name() {
        let snapshot = Snapshot::parse(TEXT).unwrap();
        assert_eq!(snapshot.get::<Address>("a.list.1"), Ok(Address(0x20)));
        assert_eq!(snapshot.get::<Count>("b.count"), Ok(Count(3)));
        assert_eq!(snapshot.get::<Option<Offset>>("b.missing"), Ok(None));
        let bytes = Snapshot::parse("a.byte = 0x7f\na.index = 4\n").unwrap();
        assert_eq!(bytes.get::<Byte>("a.byte"), Ok(Byte(0x7f)));
        assert_eq!(bytes.get::<Index>("a.index"), Ok(Index(4)));
    }

    #[test]
    fn a_build_without_a_file_has_no_pins() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pins/nowhere-1.txt");
        assert_eq!(Snapshot::load(&path), Err(PinError::NoFile { path: path.clone() }));
    }

    #[test]
    fn a_name_not_in_the_file_is_missing() {
        let snapshot = Snapshot::parse(TEXT).unwrap();
        assert_eq!(
            snapshot.get::<Count>("b.counts"),
            Err(PinError::Missing {
                name: "b.counts".to_owned()
            })
        );
    }

    #[test]
    fn a_value_of_the_wrong_kind_does_not_parse() {
        let snapshot = Snapshot::parse(TEXT).unwrap();
        assert_eq!(
            snapshot.get::<Count>("a.list.0"),
            Err(PinError::Unparsable {
                name: "a.list.0".to_owned(),
                text: "0x10".to_owned()
            })
        );
        assert_eq!(
            snapshot.get::<Address>("b.count"),
            Err(PinError::Unparsable {
                name: "b.count".to_owned(),
                text: "3".to_owned()
            })
        );
        let big = Snapshot::parse("a.byte = 0x100\n").unwrap();
        assert_eq!(
            big.get::<Byte>("a.byte"),
            Err(PinError::Unparsable {
                name: "a.byte".to_owned(),
                text: "0x100".to_owned()
            })
        );
    }

    #[test]
    fn a_name_pinned_twice_is_refused() {
        assert_eq!(
            Snapshot::parse("a.b = 1\nc = 2\na.b = 3\n"),
            Err(PinError::Duplicate {
                name: "a.b".to_owned(),
                line: 3
            })
        );
    }

    #[test]
    fn refuses_lines_that_are_not_pins() {
        assert_eq!(Snapshot::parse("a.b 1\n"), Err(PinError::Malformed { line: 1 }));
        assert_eq!(Snapshot::parse("a.b = 1 2\n"), Err(PinError::Malformed { line: 1 }));
        assert_eq!(Snapshot::parse("\nA.b = 1\n"), Err(PinError::BadName { line: 2 }));
        assert_eq!(Snapshot::parse("a..b = 1\n"), Err(PinError::BadName { line: 1 }));
    }

    #[test]
    fn renders_names_sorted_with_the_header() {
        let snapshot = Snapshot::parse("b.count = 3\r\na.list.1 = 0x20\na.list.0 = 0x10\nb.missing = none\n").unwrap();
        assert_eq!(snapshot.render("A made-up build."), TEXT);
    }

    #[test]
    fn values_set_by_kind_round_trip() {
        let mut snapshot = Snapshot::default();
        snapshot.set("b.count", &Count(3), Origin::Located);
        snapshot.set("a.list.1", &Address(0x20), Origin::Located);
        snapshot.set("a.list.0", &Offset(0x10), Origin::Located);
        snapshot.set("b.missing", &None::<Offset>, Origin::Located);
        let text = snapshot.render("A made-up build.");
        assert_eq!(text, TEXT);
        assert_eq!(Snapshot::parse(&text), Ok(snapshot));
    }

    #[test]
    #[should_panic(expected = "a.b was pinned twice.")]
    fn setting_a_name_twice_fails() {
        let mut snapshot = Snapshot::default();
        snapshot.set("a.b", &Count(1), Origin::Located);
        snapshot.set("a.b", &Count(2), Origin::Located);
    }
}
