// The discord-packaging.json at the root of a Phoenix build names its executable in
// runtime_executable, relative to that root. Shared with equicord-inject by #[path].

use std::fmt;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

pub const PACKAGING: &str = "discord-packaging.json";
const PACKAGING_MAX_BYTES: u64 = 1 << 20;

#[derive(Debug)]
pub enum PackagingError {
    Missing(PathBuf),
    Unreadable(PathBuf, std::io::Error),
    TooLarge(PathBuf),
    Malformed(PathBuf, serde_json::Error),
    NoRuntimeExecutable(PathBuf),
    OutsideBuild(PathBuf, String),
}

impl fmt::Display for PackagingError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            PackagingError::Missing(path) => write!(f, "{} is missing", path.display()),
            PackagingError::Unreadable(path, err) => write!(f, "could not read {}: {err}", path.display()),
            PackagingError::TooLarge(path) => {
                write!(f, "{} is larger than {PACKAGING_MAX_BYTES} bytes", path.display())
            }
            PackagingError::Malformed(path, err) => write!(f, "{} is not valid JSON: {err}", path.display()),
            PackagingError::NoRuntimeExecutable(path) => {
                write!(f, "{} has no runtime_executable", path.display())
            }
            PackagingError::OutsideBuild(path, name) => write!(
                f,
                "{} names a runtime_executable outside its folder: {name:?}",
                path.display()
            ),
        }
    }
}

pub fn runtime_executable(build: &Path) -> Result<PathBuf, PackagingError> {
    let packaging = build.join(PACKAGING);
    let file = std::fs::File::open(&packaging).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => PackagingError::Missing(packaging.clone()),
        _ => PackagingError::Unreadable(packaging.clone(), err),
    })?;
    let mut text = Vec::new();
    file.take(PACKAGING_MAX_BYTES + 1)
        .read_to_end(&mut text)
        .map_err(|err| PackagingError::Unreadable(packaging.clone(), err))?;
    if text.len() as u64 > PACKAGING_MAX_BYTES {
        return Err(PackagingError::TooLarge(packaging));
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(&text).map_err(|err| PackagingError::Malformed(packaging.clone(), err))?;
    let Some(name) = parsed
        .get("runtime_executable")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
    else {
        return Err(PackagingError::NoRuntimeExecutable(packaging));
    };
    let relative = Path::new(name);
    let inside = relative.components().next().is_some()
        && relative.components().all(|part| matches!(part, Component::Normal(_)));
    if !inside {
        return Err(PackagingError::OutsideBuild(packaging, name.to_owned()));
    }
    Ok(build.join(relative))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS: &str = r#"{"bundle_id": null, "channel": "canary", "platform": "win", "runtime_executable": "DiscordCanary.exe", "version": 2}"#;
    const LINUX: &str = r#"{"bundle_id": null, "channel": "canary", "platform": "linux", "runtime_executable": "DiscordCanary", "version": 2}"#;
    const MACOS: &str = r#"{"bundle_id": "com.hnc.DiscordCanary", "channel": "canary", "platform": "osx", "runtime_executable": "Discord Canary.app/Contents/MacOS/Discord Canary", "version": 2}"#;

    fn build_with(name: &str, packaging: &[u8]) -> PathBuf {
        let build = std::env::temp_dir().join(format!("equicord-packaging-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&build);
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join(PACKAGING), packaging).unwrap();
        build
    }

    fn read(name: &str, packaging: &[u8]) -> (PathBuf, Result<PathBuf, PackagingError>) {
        let build = build_with(name, packaging);
        let found = runtime_executable(&build);
        std::fs::remove_dir_all(&build).unwrap();
        (build, found)
    }

    #[test]
    fn every_platform_shape_names_its_executable() {
        let shapes = [
            ("windows", WINDOWS, "DiscordCanary.exe"),
            ("linux", LINUX, "DiscordCanary"),
            ("macos", MACOS, "Discord Canary.app/Contents/MacOS/Discord Canary"),
        ];
        for (name, packaging, executable) in shapes {
            let (build, found) = read(name, packaging.as_bytes());
            assert_eq!(found.unwrap(), build.join(executable), "{name}");
        }
    }

    #[test]
    fn a_runtime_executable_that_leaves_the_build_is_refused() {
        let hostile = [
            "../DiscordCanary.exe",
            "Discord Canary.app/../../x",
            "/usr/bin/sh",
            "./DiscordCanary",
        ];
        for (case, name) in hostile.into_iter().enumerate() {
            let packaging = serde_json::json!({ "runtime_executable": name }).to_string();
            let (_, found) = read(&format!("hostile-{case}"), packaging.as_bytes());
            assert!(
                matches!(&found, Err(PackagingError::OutsideBuild(_, named)) if named == name),
                "{name:?} gave {found:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_absolute_or_drive_path_is_refused() {
        for (case, name) in [
            r"C:\Windows\explorer.exe",
            r"C:explorer.exe",
            r"\\server\share\x.exe",
            r"..\x.exe",
        ]
        .into_iter()
        .enumerate()
        {
            let packaging = serde_json::json!({ "runtime_executable": name }).to_string();
            let (_, found) = read(&format!("drive-{case}"), packaging.as_bytes());
            assert!(matches!(found, Err(PackagingError::OutsideBuild(..))), "{name:?}");
        }
    }

    #[test]
    fn an_oversized_file_is_refused_before_parsing() {
        let mut packaging = WINDOWS.as_bytes().to_vec();
        packaging.resize(PACKAGING_MAX_BYTES as usize + 1, b' ');
        let (build, found) = read("oversized", &packaging);
        assert!(matches!(found, Err(PackagingError::TooLarge(path)) if path == build.join(PACKAGING)));
    }

    #[test]
    fn a_missing_file_says_where_it_looked() {
        let build = std::env::temp_dir().join(format!("equicord-packaging-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&build);
        let found = runtime_executable(&build);
        assert!(matches!(&found, Err(PackagingError::Missing(path)) if *path == build.join(PACKAGING)));
        assert_eq!(
            found.unwrap_err().to_string(),
            format!("{} is missing", build.join(PACKAGING).display())
        );
    }

    #[test]
    fn a_file_without_a_string_runtime_executable_is_refused() {
        let (_, found) = read("no-name", br#"{"runtime_executable": 7}"#);
        assert!(matches!(found, Err(PackagingError::NoRuntimeExecutable(_))));
        let (_, found) = read("empty-name", br#"{"runtime_executable": ""}"#);
        assert!(matches!(found, Err(PackagingError::NoRuntimeExecutable(_))));
        let (_, found) = read("not-json", b"runtime_executable = DiscordCanary.exe");
        assert!(matches!(found, Err(PackagingError::Malformed(..))));
    }
}
