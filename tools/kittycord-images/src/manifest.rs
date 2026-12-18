use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde_json::error::Category;
use sha2::Digest;

pub const MAX_PACKAGE_SIZE: u64 = 2 << 30;
const MAX_VERSION_PARTS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sha256([u8; 32]);

impl Sha256 {
    pub fn parse_hex(text: &str) -> Option<Sha256> {
        if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let mut out = [0u8; 32];
        let (pairs, _) = text.as_bytes().as_chunks::<2>();
        for (byte, pair) in out.iter_mut().zip(pairs) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        Some(Sha256(out))
    }

    pub fn from_hasher(hasher: sha2::Sha256) -> Sha256 {
        Sha256(hasher.finalize().into())
    }
}

impl fmt::Display for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl<'de> Deserialize<'de> for Sha256 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Sha256::parse_hex(&text)
            .ok_or_else(|| de::Error::custom(format!("\"{}\" is not a sha256 in hex", printable(&text))))
    }
}

const MAX_SHOWN: usize = 200;

pub fn printable(text: &str) -> String {
    let mut shown = String::new();
    for (index, c) in text.chars().enumerate() {
        if index == MAX_SHOWN {
            shown.push_str("...");
            break;
        }
        if c.is_control() || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') {
            shown.extend(c.escape_unicode());
        } else {
            shown.push(c);
        }
    }
    shown
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Version(Vec<u32>);

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let parts: Option<Vec<u32>> = text.split('.').map(|part| part.parse().ok()).collect();
        parts
            .filter(|parts| !parts.is_empty() && parts.len() <= MAX_VERSION_PARTS)
            .map(Version)
    }

    pub fn previous(&self) -> Option<Version> {
        let (last, rest) = self.0.split_last()?;
        let mut parts = rest.to_vec();
        parts.push(last.checked_sub(1)?);
        Some(Version(parts))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.0.iter().map(u32::to_string).collect();
        f.write_str(&parts.join("."))
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let parts = Vec::<u32>::deserialize(deserializer)?;
        if parts.is_empty() || parts.len() > MAX_VERSION_PARTS {
            return Err(de::Error::custom(format!(
                "a version has 1 to {MAX_VERSION_PARTS} parts, not {}",
                parts.len()
            )));
        }
        Ok(Version(parts))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub version: Version,
    pub url: String,
    pub size: Option<u64>,
    pub sha256: Option<Sha256>,
}

impl Package {
    pub fn at(&self, version: &Version) -> Result<Package, ManifestError> {
        if *version == self.version {
            return Ok(self.clone());
        }
        let url = self
            .url
            .replacen(&format!("/{}/", self.version), &format!("/{version}/"), 1);
        if url == self.url {
            return Err(ManifestError::UnpinnableUrl);
        }
        Ok(Package {
            version: version.clone(),
            url,
            size: None,
            sha256: None,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ManifestError {
    Json(String),
    Answer {
        category: Category,
        line: usize,
        column: usize,
    },
    NotHttps,
    EmptyPackage,
    PackageTooLarge(u64),
    UnsupportedVersion(u32),
    MissingPhoenixTarget(String),
    InvalidPhoenixVersion,
    UnpinnableUrl,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Json(reason) => write!(f, "the manifest does not parse: {reason}"),
            ManifestError::Answer { category, line, column } => {
                let problem = match category {
                    Category::Io => "could not be read",
                    Category::Syntax => "is not JSON",
                    Category::Data => "does not have the expected fields",
                    Category::Eof => "ends too early",
                };
                write!(
                    f,
                    "the manifest answer {problem} at line {line} column {column} \
                     (its text is hidden because it can carry an address)"
                )
            }
            ManifestError::NotHttps => write!(f, "the package address is not https"),
            ManifestError::EmptyPackage => write!(f, "the manifest says the package is empty"),
            ManifestError::PackageTooLarge(size) => {
                write!(
                    f,
                    "the manifest says the package is {size} bytes, over the {MAX_PACKAGE_SIZE} byte cap"
                )
            }
            ManifestError::UnsupportedVersion(version) => {
                write!(f, "delta_manifest.json has manifest_version {version}, only 1 is known")
            }
            ManifestError::MissingPhoenixTarget(target) => {
                write!(f, "the tracker has no Phoenix image for {target}")
            }
            ManifestError::InvalidPhoenixVersion => write!(f, "the tracker has an invalid Phoenix version"),
            ManifestError::UnpinnableUrl => write!(
                f,
                "the package address does not contain its version, so no other build can be picked"
            ),
        }
    }
}

#[derive(Deserialize)]
struct RawUpdate {
    full: RawFull,
}

#[derive(Deserialize)]
struct RawFull {
    host_version: Version,
    url: String,
    package_size: u64,
    package_sha256: Sha256,
}

pub fn parse_update(bytes: &[u8]) -> Result<Package, ManifestError> {
    let raw: RawUpdate = serde_json::from_slice(bytes).map_err(|err| ManifestError::Answer {
        category: err.classify(),
        line: err.line(),
        column: err.column(),
    })?;
    let full = raw.full;
    if !full.url.starts_with("https://") {
        return Err(ManifestError::NotHttps);
    }
    if full.package_size == 0 {
        return Err(ManifestError::EmptyPackage);
    }
    if full.package_size > MAX_PACKAGE_SIZE {
        return Err(ManifestError::PackageTooLarge(full.package_size));
    }
    Ok(Package {
        version: full.host_version,
        url: full.url,
        size: Some(full.package_size),
        sha256: Some(full.package_sha256),
    })
}

#[derive(Deserialize)]
struct RawPhoenixIndex {
    phoenix: BTreeMap<String, BTreeMap<String, BTreeMap<String, Option<RawPhoenixTarget>>>>,
}

#[derive(Deserialize)]
struct RawPhoenixTarget {
    version: String,
    url: String,
}

pub fn parse_phoenix_index(bytes: &[u8], target: crate::target::Target) -> Result<Package, ManifestError> {
    let raw: RawPhoenixIndex = serde_json::from_slice(bytes).map_err(|err| ManifestError::Answer {
        category: err.classify(),
        line: err.line(),
        column: err.column(),
    })?;
    let entry = raw
        .phoenix
        .get(&crate::template::channel())
        .and_then(|platforms| platforms.get(target.os.server_name()))
        .and_then(|arches| arches.get(target.arch.server_name()))
        .and_then(Option::as_ref)
        .ok_or_else(|| ManifestError::MissingPhoenixTarget(target.to_string()))?;
    if !entry.url.starts_with("https://") {
        return Err(ManifestError::NotHttps);
    }
    Ok(Package {
        version: Version::parse(&entry.version).ok_or(ManifestError::InvalidPhoenixVersion)?,
        url: entry.url.clone(),
        size: None,
        sha256: None,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct DeltaManifest {
    pub files: BTreeMap<String, Sha256>,
}

#[derive(Deserialize)]
struct RawDelta {
    manifest_version: u32,
    #[serde(deserialize_with = "unique_files")]
    files: BTreeMap<String, RawChange>,
}

#[derive(Deserialize)]
enum RawChange {
    New {
        #[serde(rename = "Sha256")]
        sha256: Sha256,
    },
}

fn unique_files<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, RawChange>, D::Error> {
    struct Files;
    impl<'de> Visitor<'de> for Files {
        type Value = BTreeMap<String, RawChange>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map of file paths")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut files = BTreeMap::new();
            while let Some((path, change)) = map.next_entry::<String, RawChange>()? {
                if files.contains_key(&path) {
                    return Err(de::Error::custom(format!("\"{}\" is listed twice", printable(&path))));
                }
                files.insert(path, change);
            }
            Ok(files)
        }
    }
    deserializer.deserialize_map(Files)
}

pub fn parse_delta(bytes: &[u8]) -> Result<DeltaManifest, ManifestError> {
    let raw: RawDelta =
        serde_json::from_slice(bytes).map_err(|err| ManifestError::Json(printable(&err.to_string())))?;
    if raw.manifest_version != 1 {
        return Err(ManifestError::UnsupportedVersion(raw.manifest_version));
    }
    let files = raw
        .files
        .into_iter()
        .map(|(path, change)| match change {
            RawChange::New { sha256 } => (path, sha256),
        })
        .collect();
    Ok(DeltaManifest { files })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn update(url: &str, size: u64) -> String {
        format!(
            r#"{{"full":{{"host_version":[2,0,4242],"package_sha256":"{ABC}","package_size":{size},"url":"{url}"}},
               "deltas":[],"modules":{{}},"required_modules":[],"metadata_version":null,"required_update":true}}"#
        )
    }

    #[test]
    fn reads_the_full_package() {
        let package = parse_update(update("https://example.invalid/pkg/full.distro", 246205679).as_bytes()).unwrap();
        assert_eq!(package.version.to_string(), "2.0.4242");
        assert_eq!(package.url, "https://example.invalid/pkg/full.distro");
        assert_eq!(package.size, Some(246205679));
        assert_eq!(package.sha256, Some(Sha256::parse_hex(ABC).unwrap()));
    }

    #[test]
    fn refuses_a_plain_http_package() {
        let err = parse_update(update("http://example.invalid/full.distro", 10).as_bytes()).unwrap_err();
        assert_eq!(err, ManifestError::NotHttps);
    }

    #[test]
    fn refuses_an_empty_or_huge_package() {
        let url = "https://example.invalid/full.distro";
        assert_eq!(
            parse_update(update(url, 0).as_bytes()).unwrap_err(),
            ManifestError::EmptyPackage
        );
        assert_eq!(
            parse_update(update(url, 3 << 30).as_bytes()).unwrap_err(),
            ManifestError::PackageTooLarge(3221225472)
        );
    }

    #[test]
    fn refuses_a_bad_hash_or_version() {
        let short =
            r#"{"full":{"host_version":[2],"package_sha256":"abcd","package_size":1,"url":"https://x.invalid"}}"#;
        assert!(matches!(
            parse_update(short.as_bytes()),
            Err(ManifestError::Answer {
                category: Category::Data,
                ..
            })
        ));
        let empty = format!(
            r#"{{"full":{{"host_version":[],"package_sha256":"{ABC}","package_size":1,"url":"https://x.invalid"}}}}"#
        );
        assert!(matches!(
            parse_update(empty.as_bytes()),
            Err(ManifestError::Answer {
                category: Category::Data,
                ..
            })
        ));
    }

    #[test]
    fn a_manifest_answer_that_does_not_parse_shows_none_of_its_text() {
        let swapped =
            r#"{"full":{"host_version":[2],"package_sha256":"https://example.invalid/a","package_size":1,"url":7}}"#;
        let err = parse_update(swapped.as_bytes()).unwrap_err();
        assert_eq!(
            err,
            ManifestError::Answer {
                category: Category::Data,
                line: 1,
                column: 72
            }
        );
        assert_eq!(
            err.to_string(),
            "the manifest answer does not have the expected fields at line 1 column 72 (its text is hidden because it \
             can carry an address)"
        );
        let cut = r#"{"full":{"url":"https://example.invalid/a"#;
        let err = parse_update(cut.as_bytes()).unwrap_err();
        assert!(
            matches!(
                err,
                ManifestError::Answer {
                    category: Category::Eof,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(!err.to_string().contains("example.invalid"), "{err}");
        let garbage = b"<html>https://example.invalid/a</html>";
        let err = parse_update(garbage).unwrap_err();
        assert!(
            matches!(
                err,
                ManifestError::Answer {
                    category: Category::Syntax,
                    ..
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn picks_another_build_by_the_version_in_the_address() {
        let newest = parse_update(update("https://example.invalid/canary/2.0.4242/full.distro", 7).as_bytes()).unwrap();
        let older = newest.at(&Version::parse("2.0.4100").unwrap()).unwrap();
        assert_eq!(older.url, "https://example.invalid/canary/2.0.4100/full.distro");
        assert_eq!((older.size, older.sha256), (None, None));
        let same = newest.at(&newest.version).unwrap();
        assert_eq!(same, newest);
        let unversioned = parse_update(update("https://example.invalid/full.distro", 7).as_bytes()).unwrap();
        assert_eq!(unversioned.at(&older.version), Err(ManifestError::UnpinnableUrl));
    }

    #[test]
    fn steps_a_version_back_by_its_last_part() {
        assert_eq!(
            Version::parse("2.0.101700").and_then(|version| version.previous()),
            Version::parse("2.0.101699")
        );
        assert_eq!(Version::parse("2.0.0").unwrap().previous(), None);
        assert_eq!(Version::parse("2.x.1"), None);
        assert_eq!(Version::parse("1.2.3.4.5"), None);
    }

    #[test]
    fn reads_every_file_hash() {
        let delta = format!(
            r#"{{"manifest_version":1,"files":{{"bin/DiscordDevelopment":{{"New":{{"Sha256":"{ABC}"}}}},
               "Discord Development.app/Contents/Info.plist":{{"New":{{"Sha256":"{EMPTY}"}}}}}}}}"#
        );
        let manifest = parse_delta(delta.as_bytes()).unwrap();
        let files: Vec<(&str, String)> = manifest
            .files
            .iter()
            .map(|(path, hash)| (path.as_str(), hash.to_string()))
            .collect();
        assert_eq!(
            files,
            [
                ("Discord Development.app/Contents/Info.plist", EMPTY.to_owned()),
                ("bin/DiscordDevelopment", ABC.to_owned()),
            ]
        );
    }

    #[test]
    fn refuses_a_change_kind_a_full_package_does_not_use() {
        let delta = format!(r#"{{"manifest_version":1,"files":{{"a":{{"Patch":{{"Sha256":"{ABC}"}}}}}}}}"#);
        assert!(matches!(parse_delta(delta.as_bytes()), Err(ManifestError::Json(_))));
    }

    #[test]
    fn printable_escapes_bidi_controls_and_caps_the_length() {
        let shown = printable("a\u{202E}b\u{2066}c\u{2069}d");
        assert_eq!(shown, r"a\u{202e}b\u{2066}c\u{2069}d");
        let long = printable(&"x".repeat(1000));
        assert_eq!(long, format!("{}...", "x".repeat(200)));
    }

    #[test]
    fn a_bad_hash_from_the_server_is_shown_short_and_escaped() {
        let hash = format!("\u{202E}{}", "f".repeat(5000));
        let answer = format!(
            r#"{{"full":{{"host_version":[2],"package_sha256":"{hash}","package_size":1,"url":"https://x.invalid"}}}}"#
        );
        let err = parse_update(answer.as_bytes()).unwrap_err().to_string();
        assert!(!err.contains('\u{202E}'), "{err}");
        assert!(err.chars().count() < 300, "{} chars", err.chars().count());
    }

    #[test]
    fn an_error_carries_no_control_characters_from_the_package() {
        let delta = format!(r#"{{"manifest_version":1,"files":{{"a":{{"X\u001b]0;T\u0007":{{"Sha256":"{ABC}"}}}}}}}}"#);
        let err = parse_delta(delta.as_bytes()).unwrap_err().to_string();
        assert!(!err.contains('\u{1b}'), "{err:?}");
        assert!(!err.contains('\u{7}'), "{err:?}");
        assert!(err.contains(r"X\u{1b}]0;T\u{7}"), "{err:?}");
    }

    #[test]
    fn refuses_an_unknown_manifest_version() {
        let delta = format!(r#"{{"manifest_version":2,"files":{{"a":{{"New":{{"Sha256":"{ABC}"}}}}}}}}"#);
        assert_eq!(
            parse_delta(delta.as_bytes()).unwrap_err(),
            ManifestError::UnsupportedVersion(2)
        );
    }

    #[test]
    fn refuses_a_file_listed_twice() {
        let delta = format!(
            r#"{{"manifest_version":1,"files":{{"a":{{"New":{{"Sha256":"{ABC}"}}}},"a":{{"New":{{"Sha256":"{EMPTY}"}}}}}}}}"#
        );
        let Err(ManifestError::Json(reason)) = parse_delta(delta.as_bytes()) else {
            panic!("duplicate accepted")
        };
        assert!(reason.contains("\"a\" is listed twice"), "{reason}");
    }

    #[test]
    fn hashes_match_known_vectors() {
        let mut hasher = sha2::Sha256::new();
        hasher.update(b"abc");
        assert_eq!(Sha256::from_hasher(hasher).to_string(), ABC);
        assert_eq!(
            Sha256::parse_hex(EMPTY).map(|hash| hash.to_string()),
            Some(EMPTY.to_owned())
        );
        assert_eq!(Sha256::parse_hex(&ABC[..62]), None);
        assert_eq!(Sha256::parse_hex(&format!("zz{}", &ABC[2..])), None);
        assert_eq!(Sha256::parse_hex(&format!("+a{}", &ABC[2..])), None);
    }
}
