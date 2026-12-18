use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

use sha2::Digest;

use crate::manifest::{DeltaManifest, ManifestError, Sha256, parse_delta, printable};
use crate::path_error::PathError;

pub const MANIFEST_NAME: &str = "delta_manifest.json";
pub const FILES_DIR: &str = "files";
pub const MARKER: &str = "package.sha256";
const LIMITS: Limits = Limits {
    unpacked: 3 << 30,
    entries: 100_000,
    manifest: 16 << 20,
};
const MAX_NAME_BYTES: usize = 1024;
const MAX_COMPONENTS: usize = 64;
const RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    NameTooLong,
    TooDeep,
    NotUtf8,
    Absolute,
    ParentDir,
    EmptyOrDot,
    Backslash,
    DriveOrStream,
    ReservedChar,
    ReservedName,
    TrailingDotOrSpace,
    Link,
    Device,
    UnsupportedKind(u8),
    OutsideLayout,
    Duplicate,
    RepeatedLongName,
    LongLink,
    Pax,
    Sparse,
}

#[derive(Debug)]
pub enum UnpackError {
    Io(PathError),
    Archive(io::Error),
    Refused {
        path: String,
        refusal: Refusal,
    },
    TooLarge(u64),
    TooManyEntries(usize),
    ManifestTooLarge(u64),
    MissingManifest,
    LongNameWithoutEntry,
    Manifest(ManifestError),
    MissingFile(String),
    UnlistedFile(String),
    FileHash {
        path: String,
        expected: Sha256,
        actual: Sha256,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Limits {
    unpacked: u64,
    entries: usize,
    manifest: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    File,
    Dir,
}

pub fn check_path(raw: &[u8]) -> Result<Vec<&str>, Refusal> {
    if raw.len() > MAX_NAME_BYTES {
        return Err(Refusal::NameTooLong);
    }
    if raw.iter().filter(|byte| **byte == b'/').count() >= MAX_COMPONENTS {
        return Err(Refusal::TooDeep);
    }
    let text = std::str::from_utf8(raw).map_err(|_| Refusal::NotUtf8)?;
    if text.starts_with('/') {
        return Err(Refusal::Absolute);
    }
    let components: Vec<&str> = text.split('/').collect();
    for component in &components {
        check_component(component)?;
    }
    Ok(components)
}

fn check_component(component: &str) -> Result<(), Refusal> {
    match component {
        "" | "." => return Err(Refusal::EmptyOrDot),
        ".." => return Err(Refusal::ParentDir),
        _ => {}
    }
    if component.contains('\\') {
        return Err(Refusal::Backslash);
    }
    if component.contains(':') {
        return Err(Refusal::DriveOrStream);
    }
    if component
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(Refusal::ReservedChar);
    }
    if component.ends_with(['.', ' ']) {
        return Err(Refusal::TrailingDotOrSpace);
    }
    let stem = component.split('.').next().unwrap_or(component);
    if RESERVED_NAMES.iter().any(|name| stem.eq_ignore_ascii_case(name)) {
        return Err(Refusal::ReservedName);
    }
    Ok(())
}

fn kind(entry_type: tar::EntryType) -> Result<Kind, Refusal> {
    match entry_type {
        tar::EntryType::Regular => Ok(Kind::File),
        tar::EntryType::Directory => Ok(Kind::Dir),
        tar::EntryType::Symlink | tar::EntryType::Link => Err(Refusal::Link),
        tar::EntryType::Char | tar::EntryType::Block | tar::EntryType::Fifo => Err(Refusal::Device),
        tar::EntryType::GNULongLink => Err(Refusal::LongLink),
        tar::EntryType::XHeader | tar::EntryType::XGlobalHeader => Err(Refusal::Pax),
        tar::EntryType::GNUSparse => Err(Refusal::Sparse),
        other => Err(Refusal::UnsupportedKind(other.as_byte())),
    }
}

pub fn install(tar: impl Read, staging: &Path, tree: &Path, package: Sha256) -> Result<DeltaManifest, UnpackError> {
    remove_dir_if_present(staging)?;
    let result = unpack(tar, staging, LIMITS).and_then(|manifest| {
        let marker = staging.join(MARKER);
        fs::write(&marker, package.to_string()).map_err(PathError::at(&marker))?;
        fs::rename(staging, tree).map_err(PathError::at(tree))?;
        Ok(manifest)
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(staging);
    }
    result
}

fn remove_dir_if_present(dir: &Path) -> Result<(), UnpackError> {
    Ok(PathError::unless_missing(dir, fs::remove_dir_all(dir))?)
}

fn unpack(tar: impl Read, dest: &Path, limits: Limits) -> Result<DeltaManifest, UnpackError> {
    fs::create_dir(dest).map_err(PathError::at(dest))?;
    let mut limited = Limited {
        inner: tar,
        left: limits.unpacked,
        exceeded: false,
    };
    let result = unpack_entries(&mut limited, dest, limits);
    if limited.exceeded {
        return Err(UnpackError::TooLarge(limits.unpacked));
    }
    result
}

fn unpack_entries(reader: impl Read, dest: &Path, limits: Limits) -> Result<DeltaManifest, UnpackError> {
    let mut archive = tar::Archive::new(reader);
    let mut seen = HashSet::new();
    let mut written = BTreeMap::new();
    let mut manifest = None;
    let mut long_name: Option<Vec<u8>> = None;
    for (index, entry) in archive.entries().map_err(UnpackError::Archive)?.raw(true).enumerate() {
        if index >= limits.entries {
            return Err(UnpackError::TooManyEntries(limits.entries));
        }
        let mut entry = entry.map_err(UnpackError::Archive)?;
        if entry.header().entry_type().is_gnu_longname() {
            let header_name = entry.path_bytes().into_owned();
            let refused = refusing(&header_name);
            if long_name.is_some() {
                return Err(refused(Refusal::RepeatedLongName));
            }
            let size = entry.header().entry_size().map_err(UnpackError::Archive)?;
            if size > MAX_NAME_BYTES as u64 + 1 {
                return Err(refused(Refusal::NameTooLong));
            }
            let mut name = Vec::new();
            (&mut entry)
                .take(size)
                .read_to_end(&mut name)
                .map_err(UnpackError::Archive)?;
            while name.last() == Some(&0) {
                name.pop();
            }
            long_name = Some(name);
            continue;
        }
        let raw = match long_name.take() {
            Some(name) => name,
            None => entry.path_bytes().into_owned(),
        };
        let refused = refusing(&raw);
        let kind = kind(entry.header().entry_type()).map_err(refused)?;
        let name = match kind {
            Kind::Dir => raw.strip_suffix(b"/").unwrap_or(&raw),
            Kind::File => &raw,
        };
        let components = check_path(name).map_err(refused)?;
        if !seen.insert(components.join("/").to_lowercase()) {
            return Err(refused(Refusal::Duplicate));
        }
        let mut target = dest.to_path_buf();
        for component in &components {
            target.push(component);
        }
        match (kind, components.as_slice()) {
            (Kind::File, [only]) if *only == MANIFEST_NAME => {
                let bytes = read_manifest(&mut entry, limits.manifest)?;
                write_new(&target, &mut bytes.as_slice())?;
                manifest = Some(bytes);
            }
            (Kind::File, [first, rest @ ..]) if *first == FILES_DIR && !rest.is_empty() => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(PathError::at(parent))?;
                }
                written.insert(rest.join("/"), write_new(&target, &mut entry)?);
            }
            (Kind::Dir, [first, ..]) if *first == FILES_DIR => {
                fs::create_dir_all(&target).map_err(PathError::at(&target))?;
            }
            _ => return Err(refused(Refusal::OutsideLayout)),
        }
    }
    if long_name.is_some() {
        return Err(UnpackError::LongNameWithoutEntry);
    }
    let manifest = parse_delta(&manifest.ok_or(UnpackError::MissingManifest)?).map_err(UnpackError::Manifest)?;
    verify(&manifest, &written)?;
    Ok(manifest)
}

fn refusing(raw: &[u8]) -> impl Fn(Refusal) -> UnpackError + Copy + '_ {
    move |refusal| UnpackError::Refused {
        path: String::from_utf8_lossy(&raw[..raw.len().min(MAX_NAME_BYTES)]).into_owned(),
        refusal,
    }
}

fn read_manifest(entry: &mut impl Read, cap: u64) -> Result<Vec<u8>, UnpackError> {
    let mut bytes = Vec::new();
    entry
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(UnpackError::Archive)?;
    if bytes.len() as u64 > cap {
        return Err(UnpackError::ManifestTooLarge(cap));
    }
    Ok(bytes)
}

fn write_new(target: &Path, source: &mut impl Read) -> Result<Sha256, UnpackError> {
    let io_err = PathError::at(target);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(io_err)?;
    let mut file = BufWriter::with_capacity(1 << 20, file);
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(UnpackError::Archive(err)),
        };
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read]).map_err(io_err)?;
    }
    file.flush().map_err(io_err)?;
    Ok(Sha256::from_hasher(hasher))
}

fn verify(manifest: &DeltaManifest, written: &BTreeMap<String, Sha256>) -> Result<(), UnpackError> {
    for (path, expected) in &manifest.files {
        match written.get(path) {
            None => return Err(UnpackError::MissingFile(path.clone())),
            Some(actual) if actual != expected => {
                return Err(UnpackError::FileHash {
                    path: path.clone(),
                    expected: *expected,
                    actual: *actual,
                });
            }
            Some(_) => {}
        }
    }
    match written.keys().find(|path| !manifest.files.contains_key(*path)) {
        Some(path) => Err(UnpackError::UnlistedFile(path.clone())),
        None => Ok(()),
    }
}

struct Limited<R> {
    inner: R,
    left: u64,
    exceeded: bool,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let mut probe = [0u8; 1];
            if self.inner.read(&mut probe)? == 0 {
                return Ok(0);
            }
            self.exceeded = true;
            return Err(io::Error::other("the unpacked package is over the size cap"));
        }
        let max = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let read = self.inner.read(&mut buf[..max])?;
        self.left -= read as u64;
        Ok(read)
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NameTooLong => write!(f, "the name is over {MAX_NAME_BYTES} bytes"),
            Refusal::TooDeep => write!(f, "the path has more than {MAX_COMPONENTS} components"),
            Refusal::NotUtf8 => write!(f, "the name is not UTF-8"),
            Refusal::Absolute => write!(f, "the path is absolute"),
            Refusal::ParentDir => write!(f, "the path has a .. component"),
            Refusal::EmptyOrDot => write!(f, "the path has an empty or . component"),
            Refusal::Backslash => write!(f, "the path has a backslash"),
            Refusal::DriveOrStream => write!(f, "the path has a colon (a drive or a stream on Windows)"),
            Refusal::ReservedChar => write!(f, "the path has a character Windows does not allow in names"),
            Refusal::ReservedName => write!(f, "the path has a name Windows keeps for devices"),
            Refusal::TrailingDotOrSpace => write!(f, "a name ends in a dot or a space"),
            Refusal::Link => write!(f, "the entry is a link"),
            Refusal::Device => write!(f, "the entry is a device or a fifo"),
            Refusal::RepeatedLongName => write!(f, "two long names describe one entry"),
            Refusal::LongLink => write!(f, "the entry is a long link name, and links are refused"),
            Refusal::Pax => write!(f, "the entry is a PAX header, which no Phoenix package uses"),
            Refusal::Sparse => write!(f, "the entry is a sparse file"),
            Refusal::UnsupportedKind(byte) => write!(f, "the entry kind {:?} is not a file or a folder", *byte as char),
            Refusal::OutsideLayout => write!(f, "the entry is neither {MANIFEST_NAME} nor under {FILES_DIR}/"),
            Refusal::Duplicate => write!(f, "the path is in the package twice (letter case ignored)"),
        }
    }
}

impl From<PathError> for UnpackError {
    fn from(err: PathError) -> UnpackError {
        UnpackError::Io(err)
    }
}

impl fmt::Display for UnpackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnpackError::Io(err) => write!(f, "{err}"),
            UnpackError::Archive(err) => write!(
                f,
                "the package does not read as a Brotli tar: {}",
                printable(&err.to_string())
            ),
            UnpackError::Refused { path, refusal } => write!(f, "refused \"{}\": {refusal}", printable(path)),
            UnpackError::TooLarge(cap) => write!(f, "the unpacked package is over the {cap} byte cap"),
            UnpackError::TooManyEntries(cap) => write!(f, "the package has more than {cap} entries"),
            UnpackError::ManifestTooLarge(cap) => write!(f, "{MANIFEST_NAME} is over {cap} bytes"),
            UnpackError::MissingManifest => write!(f, "the package has no {MANIFEST_NAME}"),
            UnpackError::LongNameWithoutEntry => write!(f, "the package ends after a long name with no entry"),
            UnpackError::Manifest(err) => write!(f, "{err}"),
            UnpackError::MissingFile(path) => write!(
                f,
                "{MANIFEST_NAME} lists \"{}\" but the package lacks it",
                printable(path)
            ),
            UnpackError::UnlistedFile(path) => {
                write!(
                    f,
                    "the package has \"{}\", which {MANIFEST_NAME} does not list",
                    printable(path)
                )
            }
            UnpackError::FileHash { path, expected, actual } => {
                write!(
                    f,
                    "\"{}\" has sha256 {actual}, {MANIFEST_NAME} says {expected}",
                    printable(path)
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kittycord-images-unpack-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(out: &mut Vec<u8>, name: &[u8], kind: u8, data: &[u8]) {
        let mut header = tar::Header::new_gnu();
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_entry_type(tar::EntryType::new(kind));
        header.set_cksum();
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }

    fn manifest(files: &[(&str, &str)]) -> Vec<u8> {
        let files: Vec<String> = files
            .iter()
            .map(|(path, hash)| format!(r#""{path}":{{"New":{{"Sha256":"{hash}"}}}}"#))
            .collect();
        format!(r#"{{"manifest_version":1,"files":{{{}}}}}"#, files.join(",")).into_bytes()
    }

    fn package(entries: &[(&[u8], u8, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, kind, data) in entries {
            entry(&mut out, name, *kind, data);
        }
        out.extend_from_slice(&[0u8; 1024]);
        out
    }

    fn good_manifest() -> Vec<u8> {
        manifest(&[("bin/DiscordDevelopment", ABC), ("empty file", EMPTY)])
    }

    fn refusal_of(tar: Vec<u8>, name: &str) -> Refusal {
        let dir = scratch(name);
        let result = unpack(tar.as_slice(), &dir.join("tree"), LIMITS);
        fs::remove_dir_all(&dir).unwrap();
        match result {
            Err(UnpackError::Refused { refusal, .. }) => refusal,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn unpacks_a_good_package() {
        let dir = scratch("good");
        let manifest_bytes = good_manifest();
        let tar = package(&[
            (b"delta_manifest.json", b'\0', &manifest_bytes),
            (b"files/bin/DiscordDevelopment", b'0', b"abc"),
            (b"files/empty file", b'0', b""),
        ]);
        let tree = dir.join("2.0.4242");
        let made_up = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let package = Sha256::parse_hex(made_up).unwrap();
        let result = install(tar.as_slice(), &dir.join("staging"), &tree, package).unwrap();
        assert_eq!(fs::read_to_string(tree.join(MARKER)).unwrap(), made_up);
        assert_eq!(result.files.len(), 2);
        assert_eq!(
            fs::read(tree.join("files").join("bin").join("DiscordDevelopment")).unwrap(),
            b"abc"
        );
        assert_eq!(fs::read(tree.join("files").join("empty file")).unwrap(), b"");
        assert_eq!(fs::read(tree.join(MANIFEST_NAME)).unwrap(), manifest_bytes);
        assert!(!dir.join("staging").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_unpack_leaves_no_tree_and_no_staging() {
        let dir = scratch("failed");
        let staging = dir.join("staging");
        fs::create_dir_all(staging.join("stale")).unwrap();
        let manifest_bytes = good_manifest();
        let tar = package(&[
            (b"delta_manifest.json", b'0', &manifest_bytes),
            (b"files/bin/DiscordDevelopment", b'0', b"abd"),
            (b"files/empty file", b'0', b""),
        ]);
        let tree = dir.join("2.0.4242");
        let package = Sha256::parse_hex(EMPTY).unwrap();
        assert!(install(tar.as_slice(), &staging, &tree, package).is_err());
        assert!(!tree.exists());
        assert!(!staging.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_hash_mismatch_names_both_hashes() {
        let dir = scratch("hash");
        let manifest_bytes = good_manifest();
        let tar = package(&[
            (b"delta_manifest.json", b'0', &manifest_bytes),
            (b"files/bin/DiscordDevelopment", b'0', b""),
            (b"files/empty file", b'0', b""),
        ]);
        let err = unpack(tar.as_slice(), &dir.join("tree"), LIMITS).unwrap_err();
        let UnpackError::FileHash { path, expected, actual } = err else {
            panic!("got {err:?}")
        };
        assert_eq!(path, "bin/DiscordDevelopment");
        assert_eq!(expected.to_string(), ABC);
        assert_eq!(actual.to_string(), EMPTY);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_listed_file_that_is_missing_is_refused() {
        let dir = scratch("missing");
        let manifest_bytes = good_manifest();
        let tar = package(&[
            (b"delta_manifest.json", b'0', &manifest_bytes),
            (b"files/empty file", b'0', b""),
        ]);
        let err = unpack(tar.as_slice(), &dir.join("tree"), LIMITS).unwrap_err();
        assert!(
            matches!(&err, UnpackError::MissingFile(path) if path == "bin/DiscordDevelopment"),
            "{err:?}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unlisted_file_is_refused() {
        let dir = scratch("unlisted");
        let manifest_bytes = manifest(&[("empty file", EMPTY)]);
        let tar = package(&[
            (b"delta_manifest.json", b'0', &manifest_bytes),
            (b"files/empty file", b'0', b""),
            (b"files/extra", b'0', b"abc"),
        ]);
        let err = unpack(tar.as_slice(), &dir.join("tree"), LIMITS).unwrap_err();
        assert!(
            matches!(&err, UnpackError::UnlistedFile(path) if path == "extra"),
            "{err:?}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_package_without_a_manifest_is_refused() {
        let dir = scratch("nomanifest");
        let tar = package(&[(b"files/empty file", b'0', b"")]);
        let err = unpack(tar.as_slice(), &dir.join("tree"), LIMITS).unwrap_err();
        assert!(matches!(err, UnpackError::MissingManifest), "{err:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_package_over_the_cap_is_refused() {
        let dir = scratch("cap");
        let manifest_bytes = good_manifest();
        let tar = package(&[
            (b"delta_manifest.json", b'0', &manifest_bytes),
            (b"files/big", b'0', &[7u8; 4096]),
        ]);
        let limits = Limits {
            unpacked: 2048,
            ..LIMITS
        };
        let err = unpack(tar.as_slice(), &dir.join("tree"), limits).unwrap_err();
        assert!(matches!(err, UnpackError::TooLarge(2048)), "{err:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_package_exactly_at_the_cap_unpacks() {
        let manifest_bytes = good_manifest();
        let tar = package(&[
            (b"delta_manifest.json", b'0', &manifest_bytes),
            (b"files/bin/DiscordDevelopment", b'0', b"abc"),
            (b"files/empty file", b'0', b""),
        ]);
        let up_to_first_end_block = tar.len() as u64 - 512;
        let at = Limits {
            unpacked: up_to_first_end_block,
            ..LIMITS
        };
        let dir = scratch("at-cap");
        assert!(unpack(tar.as_slice(), &dir.join("tree"), at).is_ok());
        let under = Limits {
            unpacked: up_to_first_end_block - 1,
            ..LIMITS
        };
        let err = unpack(tar.as_slice(), &dir.join("under"), under).unwrap_err();
        assert!(matches!(err, UnpackError::TooLarge(_)), "{err:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    fn good_package() -> Vec<u8> {
        let manifest_bytes = good_manifest();
        package(&[
            (b"delta_manifest.json", b'0', &manifest_bytes),
            (b"files/bin/DiscordDevelopment", b'0', b"abc"),
            (b"files/empty file", b'0', b""),
        ])
    }

    #[test]
    fn the_entry_cap_allows_exactly_its_count() {
        let dir = scratch("entries");
        let at = Limits { entries: 3, ..LIMITS };
        assert!(unpack(good_package().as_slice(), &dir.join("at"), at).is_ok());
        let over = Limits { entries: 2, ..LIMITS };
        let err = unpack(good_package().as_slice(), &dir.join("over"), over).unwrap_err();
        assert!(matches!(err, UnpackError::TooManyEntries(2)), "{err:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_manifest_cap_allows_exactly_its_size() {
        let dir = scratch("manifest-cap");
        let size = good_manifest().len() as u64;
        let at = Limits {
            manifest: size,
            ..LIMITS
        };
        assert!(unpack(good_package().as_slice(), &dir.join("at"), at).is_ok());
        let over = Limits {
            manifest: size - 1,
            ..LIMITS
        };
        let err = unpack(good_package().as_slice(), &dir.join("over"), over).unwrap_err();
        assert!(matches!(err, UnpackError::ManifestTooLarge(_)), "{err:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_parent_dir_entry_writes_nothing_outside() {
        let dir = scratch("escape");
        let tar = package(&[(b"files/../../escaped", b'0', b"abc")]);
        let err = unpack(tar.as_slice(), &dir.join("tree"), LIMITS).unwrap_err();
        assert!(
            matches!(
                err,
                UnpackError::Refused {
                    refusal: Refusal::ParentDir,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(!dir.join("escaped").exists());
        assert!(!dir.parent().unwrap().join("escaped").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_an_absolute_entry() {
        assert_eq!(
            refusal_of(package(&[(b"/etc/passwd", b'0', b"")]), "absolute"),
            Refusal::Absolute
        );
    }

    #[test]
    fn refuses_a_symlink() {
        assert_eq!(
            refusal_of(package(&[(b"files/link", b'2', b"")]), "symlink"),
            Refusal::Link
        );
    }

    #[test]
    fn refuses_a_hard_link() {
        assert_eq!(
            refusal_of(package(&[(b"files/link", b'1', b"")]), "hardlink"),
            Refusal::Link
        );
    }

    #[test]
    fn refuses_a_character_device() {
        assert_eq!(
            refusal_of(package(&[(b"files/tty", b'3', b"")]), "char"),
            Refusal::Device
        );
    }

    #[test]
    fn refuses_a_block_device() {
        assert_eq!(
            refusal_of(package(&[(b"files/disk", b'4', b"")]), "block"),
            Refusal::Device
        );
    }

    #[test]
    fn refuses_a_fifo() {
        assert_eq!(
            refusal_of(package(&[(b"files/pipe", b'6', b"")]), "fifo"),
            Refusal::Device
        );
    }

    #[test]
    fn refuses_an_unknown_entry_kind() {
        assert_eq!(
            refusal_of(package(&[(b"files/c", b'7', b"")]), "kind"),
            Refusal::UnsupportedKind(b'7')
        );
    }

    #[test]
    fn refuses_an_entry_outside_the_layout() {
        assert_eq!(
            refusal_of(package(&[(b"other.txt", b'0', b"")]), "layout"),
            Refusal::OutsideLayout
        );
        assert_eq!(
            refusal_of(package(&[(b"files", b'0', b"")]), "layout-files"),
            Refusal::OutsideLayout
        );
    }

    #[test]
    fn refuses_a_path_twice_in_any_case() {
        let tar = package(&[(b"files/Readme", b'0', b""), (b"files/README", b'0', b"")]);
        assert_eq!(refusal_of(tar, "duplicate"), Refusal::Duplicate);
    }

    #[test]
    fn accepts_a_folder_entry_under_files() {
        let dir = scratch("folder");
        let manifest_bytes = manifest(&[("sub/empty", EMPTY)]);
        let tar = package(&[
            (b"files/sub/", b'5', b""),
            (b"files/sub/empty", b'0', b""),
            (b"delta_manifest.json", b'0', &manifest_bytes),
        ]);
        unpack(tar.as_slice(), &dir.join("tree"), LIMITS).unwrap();
        assert!(dir.join("tree").join("files").join("sub").join("empty").is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn path_check_accepts_the_real_shapes() {
        assert_eq!(
            check_path(b"files/Discord Development.app/Contents/MacOS/Discord Development"),
            Ok(vec![
                "files",
                "Discord Development.app",
                "Contents",
                "MacOS",
                "Discord Development"
            ])
        );
        assert_eq!(
            check_path(b"files/Discord Development Helper (Crash Handler).exe"),
            Ok(vec!["files", "Discord Development Helper (Crash Handler).exe"])
        );
        assert_eq!(
            check_path(b"files/consolidated.txt"),
            Ok(vec!["files", "consolidated.txt"])
        );
    }

    #[test]
    fn a_too_deep_entry_is_refused_before_any_folder_is_made() {
        let dir = scratch("deep");
        let mut name = String::from("files/");
        name.push_str(&"a/".repeat(65));
        name.push('x');
        let mut out = Vec::new();
        let mut header = tar::Header::new_gnu();
        header.set_size(0);
        header.set_entry_type(tar::EntryType::Regular);
        let mut builder = tar::Builder::new(&mut out);
        builder.append_data(&mut header, &name, &[][..]).unwrap();
        builder.finish().unwrap();
        drop(builder);
        let err = unpack(out.as_slice(), &dir.join("tree"), LIMITS).unwrap_err();
        assert!(
            matches!(
                err,
                UnpackError::Refused {
                    refusal: Refusal::TooDeep,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(!dir.join("tree").join("files").join("a").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_long_name_header_over_the_cap_is_refused_without_reading_its_body() {
        let dir = scratch("long-name-cap");
        let mut header = tar::Header::new_gnu();
        header.as_old_mut().name[..13].copy_from_slice(b"././@LongLink");
        header.set_size(1 << 30);
        header.set_entry_type(tar::EntryType::GNULongName);
        header.set_cksum();
        let tar = header.as_bytes().to_vec();
        let err = unpack(tar.as_slice(), &dir.join("tree"), LIMITS).unwrap_err();
        assert!(
            matches!(
                err,
                UnpackError::Refused {
                    refusal: Refusal::NameTooLong,
                    ..
                }
            ),
            "{err:?}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_long_name_under_the_cap_names_the_next_entry() {
        let dir = scratch("long-name");
        let long = format!("{}/{}", "Discord Development.app/Contents/Frameworks", "a".repeat(120));
        let manifest_bytes = manifest(&[(&long, EMPTY)]);
        let mut name = format!("files/{long}").into_bytes();
        name.push(0);
        let tar = package(&[
            (b"delta_manifest.json", b'0', &manifest_bytes),
            (b"././@LongLink", b'L', &name),
            (b"files/truncated", b'0', b""),
        ]);
        unpack(tar.as_slice(), &dir.join("tree"), LIMITS).unwrap();
        let mut written = dir.join("tree").join("files");
        written.extend(long.split('/'));
        assert!(written.is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_a_long_link_header() {
        let tar = package(&[(b"././@LongLink", b'K', b"target\0"), (b"files/a", b'0', b"")]);
        assert_eq!(refusal_of(tar, "long-link"), Refusal::LongLink);
    }

    #[test]
    fn refuses_a_pax_header() {
        let tar = package(&[
            (b"PaxHeaders/a", b'x', b"30 path=files/elsewhere/name\n"),
            (b"files/a", b'0', b""),
        ]);
        assert_eq!(refusal_of(tar, "pax"), Refusal::Pax);
    }

    #[test]
    fn refuses_a_global_pax_header() {
        let tar = package(&[(b"pax_global_header", b'g', b"")]);
        assert_eq!(refusal_of(tar, "pax-global"), Refusal::Pax);
    }

    #[test]
    fn refuses_a_sparse_file() {
        let tar = package(&[(b"files/sparse", b'S', b"")]);
        assert_eq!(refusal_of(tar, "sparse"), Refusal::Sparse);
    }

    #[test]
    fn a_refused_path_is_shown_escaped() {
        let err = UnpackError::Refused {
            path: "files/\u{202E}gnp.exe\u{1b}".to_owned(),
            refusal: Refusal::Link,
        };
        assert_eq!(
            err.to_string(),
            r#"refused "files/\u{202e}gnp.exe\u{1b}": the entry is a link"#
        );
        let missing = UnpackError::MissingFile("a\u{2067}b".to_owned());
        assert!(!missing.to_string().contains('\u{2067}'), "{missing}");
    }

    #[test]
    fn path_check_refuses_a_long_name() {
        let name = format!("files/{}", "a".repeat(1019));
        assert_eq!(name.len(), 1025);
        assert_eq!(check_path(name.as_bytes()), Err(Refusal::NameTooLong));
        assert!(check_path(&name.as_bytes()[..1024]).is_ok());
    }

    #[test]
    fn path_check_refuses_more_than_64_components() {
        let deep = format!("files{}", "/a".repeat(64));
        assert_eq!(check_path(deep.as_bytes()), Err(Refusal::TooDeep));
        let ok = format!("files{}", "/a".repeat(63));
        assert_eq!(check_path(ok.as_bytes()).map(|parts| parts.len()), Ok(64));
    }

    #[test]
    fn path_check_refuses_non_utf8() {
        assert_eq!(check_path(b"files/\xff"), Err(Refusal::NotUtf8));
    }

    #[test]
    fn path_check_refuses_absolute() {
        assert_eq!(check_path(b"/files/a"), Err(Refusal::Absolute));
    }

    #[test]
    fn path_check_refuses_parent_dir() {
        assert_eq!(check_path(b"files/../a"), Err(Refusal::ParentDir));
    }

    #[test]
    fn path_check_refuses_empty_and_dot() {
        assert_eq!(check_path(b"files//a"), Err(Refusal::EmptyOrDot));
        assert_eq!(check_path(b"./files/a"), Err(Refusal::EmptyOrDot));
    }

    #[test]
    fn path_check_refuses_backslash() {
        assert_eq!(check_path(b"files/..\\..\\a"), Err(Refusal::Backslash));
    }

    #[test]
    fn path_check_refuses_drive_and_stream() {
        assert_eq!(check_path(b"C:/a"), Err(Refusal::DriveOrStream));
        assert_eq!(check_path(b"files/a:stream"), Err(Refusal::DriveOrStream));
    }

    #[test]
    fn path_check_refuses_reserved_chars() {
        assert_eq!(check_path(b"files/a?b"), Err(Refusal::ReservedChar));
        assert_eq!(check_path(b"files/a\x01b"), Err(Refusal::ReservedChar));
    }

    #[test]
    fn path_check_refuses_trailing_dot_or_space() {
        assert_eq!(check_path(b"files/a."), Err(Refusal::TrailingDotOrSpace));
        assert_eq!(check_path(b"files/a "), Err(Refusal::TrailingDotOrSpace));
    }

    #[test]
    fn path_check_refuses_device_names() {
        assert_eq!(check_path(b"files/CON"), Err(Refusal::ReservedName));
        assert_eq!(check_path(b"files/nul.txt"), Err(Refusal::ReservedName));
        assert_eq!(check_path(b"files/com7.dll"), Err(Refusal::ReservedName));
    }
}
