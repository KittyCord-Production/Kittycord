// The executable inside a macOS .app, from the discord-packaging.json beside the bundle when it
// names a file in this bundle, and from the bundle's own Info.plist otherwise.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::packaging::{self, PackagingError};

const INFO_PLIST: &str = "Contents/Info.plist";
const EXECUTABLES: &str = "Contents/MacOS";
const PLIST_MAX_BYTES: u64 = 1 << 20;
const EXECUTABLE_KEY: &str = "CFBundleExecutable";

#[derive(Debug)]
pub enum PackagingMiss {
    Unusable(PackagingError),
    OtherBundle(PathBuf),
}

impl std::fmt::Display for PackagingMiss {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            PackagingMiss::Unusable(err) => write!(f, "{err}"),
            PackagingMiss::OtherBundle(exe) => write!(
                f,
                "the {} beside it names {}, which is not in this bundle",
                packaging::PACKAGING,
                exe.display()
            ),
        }
    }
}

#[derive(Debug)]
pub enum BundleError {
    NoExecutable { plist: PathBuf, packaging: PackagingMiss },
    PlistUnreadable(PathBuf, std::io::Error),
    PlistTooLarge(PathBuf),
    PlistBinary(PathBuf),
    PlistNotUtf8(PathBuf),
    PlistNoExecutable(PathBuf),
    PlistUnsafeExecutable(PathBuf, String),
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            BundleError::NoExecutable { plist, packaging } => write!(
                f,
                "{} is missing and {packaging}, so the Discord executable is unknown",
                plist.display()
            ),
            BundleError::PlistUnreadable(path, err) => write!(f, "could not read {}: {err}", path.display()),
            BundleError::PlistTooLarge(path) => write!(f, "{} is larger than {PLIST_MAX_BYTES} bytes", path.display()),
            BundleError::PlistBinary(path) => {
                write!(f, "{} is a binary plist, only XML plists are read", path.display())
            }
            BundleError::PlistNotUtf8(path) => write!(f, "{} is not UTF-8 text", path.display()),
            BundleError::PlistNoExecutable(path) => {
                write!(f, "{} has no readable CFBundleExecutable string", path.display())
            }
            BundleError::PlistUnsafeExecutable(path, name) => write!(
                f,
                "{} names a CFBundleExecutable that is not one file name: {name:?}",
                path.display()
            ),
        }
    }
}

pub fn executable(bundle: &Path) -> Result<PathBuf, BundleError> {
    let build = bundle.parent().unwrap_or(Path::new(""));
    let miss = match packaging::runtime_executable(build) {
        Ok(exe) => match exe.strip_prefix(bundle) {
            Ok(inside) if inside.components().next().is_some() => return Ok(inside.to_owned()),
            _ => PackagingMiss::OtherBundle(exe),
        },
        Err(err) => PackagingMiss::Unusable(err),
    };
    from_info_plist(bundle, miss)
}

fn from_info_plist(bundle: &Path, packaging: PackagingMiss) -> Result<PathBuf, BundleError> {
    let plist = bundle.join(INFO_PLIST);
    let file = match std::fs::File::open(&plist) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(BundleError::NoExecutable { plist, packaging });
        }
        Err(err) => return Err(BundleError::PlistUnreadable(plist, err)),
    };
    let mut text = Vec::new();
    if let Err(err) = file.take(PLIST_MAX_BYTES + 1).read_to_end(&mut text) {
        return Err(BundleError::PlistUnreadable(plist, err));
    }
    if text.len() as u64 > PLIST_MAX_BYTES {
        return Err(BundleError::PlistTooLarge(plist));
    }
    if text.starts_with(b"bplist") {
        return Err(BundleError::PlistBinary(plist));
    }
    let Ok(text) = std::str::from_utf8(&text) else {
        return Err(BundleError::PlistNotUtf8(plist));
    };
    let Some(name) = executable_name(text) else {
        return Err(BundleError::PlistNoExecutable(plist));
    };
    let name = name.as_str();
    let mut parts = Path::new(name).components();
    if !matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) || name.contains(['/', '\\']) {
        return Err(BundleError::PlistUnsafeExecutable(plist, name.to_owned()));
    }
    Ok(Path::new(EXECUTABLES).join(name))
}

fn executable_name(plist: &str) -> Option<String> {
    let mut rest = plist;
    let mut depth = 0usize;
    let mut value_is_executable = false;
    while let Some(open) = rest.find('<') {
        rest = &rest[open..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = &comment[comment.find("-->")? + "-->".len()..];
            continue;
        }
        let close = rest.find('>')?;
        let tag = &rest[1..close];
        rest = &rest[close + 1..];
        match tag {
            "dict" | "array" => {
                if depth == 1 {
                    value_is_executable = false;
                }
                depth += 1;
            }
            "/dict" | "/array" => depth = depth.checked_sub(1)?,
            "key" if depth == 1 => {
                let end = rest.find("</key>")?;
                value_is_executable = decode_entities(&rest[..end])? == EXECUTABLE_KEY;
                rest = &rest[end + "</key>".len()..];
            }
            "string" if depth == 1 && value_is_executable => {
                return decode_entities(&rest[..rest.find("</string>")?]);
            }
            _ if depth == 1 && !tag.starts_with(['/', '?', '!']) => value_is_executable = false,
            _ => {}
        }
    }
    None
}

fn decode_entities(text: &str) -> Option<String> {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        decoded.push_str(&rest[..amp]);
        let entity = &rest[amp + 1..];
        let end = entity.find(';')?;
        decoded.push(match &entity[..end] {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => return None,
        });
        rest = &entity[end + 1..];
    }
    decoded.push_str(rest);
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY_PLIST: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>CFBundleDisplayName</key>\n\t<string>Discord Canary</string>\n\t<key>CFBundleExecutable</key>\n\t<string>Discord Canary</string>\n</dict>\n</plist>\n";

    fn build_with(name: &str) -> PathBuf {
        let build = std::env::temp_dir().join(format!("kittycord-inject-bundle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&build);
        std::fs::create_dir_all(build.join("Discord Canary.app/Contents")).unwrap();
        build
    }

    fn with_packaging(build: &Path, runtime_executable: &str) {
        let packaging = serde_json::json!({ "platform": "osx", "runtime_executable": runtime_executable });
        std::fs::write(build.join(packaging::PACKAGING), packaging.to_string()).unwrap();
    }

    fn with_plist(build: &Path, plist: &[u8]) {
        std::fs::write(build.join("Discord Canary.app").join(INFO_PLIST), plist).unwrap();
    }

    #[test]
    fn a_canary_bundle_runs_its_own_executable() {
        let build = build_with("canary");
        with_packaging(&build, "Discord Canary.app/Contents/MacOS/Discord Canary");
        let found = executable(&build.join("Discord Canary.app"));
        assert_eq!(found.unwrap(), Path::new("Contents/MacOS/Discord Canary"));
        std::fs::remove_dir_all(&build).unwrap();
    }

    #[test]
    fn packaging_for_another_bundle_leaves_it_to_the_info_plist() {
        for (case, runtime) in ["Other.app/Contents/MacOS/Other", "Discord Canary.app"]
            .into_iter()
            .enumerate()
        {
            let build = build_with(&format!("other-{case}"));
            with_packaging(&build, runtime);
            with_plist(&build, CANARY_PLIST.as_bytes());
            let found = executable(&build.join("Discord Canary.app"));
            assert_eq!(found.unwrap(), Path::new("Contents/MacOS/Discord Canary"), "{runtime}");
            std::fs::remove_dir_all(&build).unwrap();
        }
    }

    #[test]
    fn unusable_packaging_leaves_it_to_the_info_plist() {
        let build = build_with("unusable");
        std::fs::write(build.join(packaging::PACKAGING), b"not json").unwrap();
        with_plist(&build, CANARY_PLIST.as_bytes());
        let found = executable(&build.join("Discord Canary.app"));
        assert_eq!(found.unwrap(), Path::new("Contents/MacOS/Discord Canary"));
        std::fs::remove_dir_all(&build).unwrap();
    }

    #[test]
    fn packaging_for_another_bundle_without_a_plist_says_both() {
        let build = build_with("other-no-plist");
        with_packaging(&build, "Other.app/Contents/MacOS/Other");
        let bundle = build.join("Discord Canary.app");
        assert_eq!(
            executable(&bundle).unwrap_err().to_string(),
            format!(
                "{} is missing and the {} beside it names {}, which is not in this bundle, so the Discord executable is unknown",
                bundle.join(INFO_PLIST).display(),
                packaging::PACKAGING,
                build.join("Other.app/Contents/MacOS/Other").display()
            )
        );
        std::fs::remove_dir_all(&build).unwrap();
    }

    #[test]
    fn a_bundle_without_packaging_reads_its_info_plist() {
        let build = build_with("plist");
        with_plist(&build, CANARY_PLIST.as_bytes());
        let found = executable(&build.join("Discord Canary.app"));
        assert_eq!(found.unwrap(), Path::new("Contents/MacOS/Discord Canary"));
        std::fs::remove_dir_all(&build).unwrap();
    }

    #[test]
    fn a_bundle_without_packaging_or_plist_names_both_files() {
        let build = build_with("nothing");
        let bundle = build.join("Discord Canary.app");
        let found = executable(&bundle);
        assert_eq!(
            found.unwrap_err().to_string(),
            format!(
                "{} is missing and {} is missing, so the Discord executable is unknown",
                bundle.join(INFO_PLIST).display(),
                build.join(packaging::PACKAGING).display()
            )
        );
        std::fs::remove_dir_all(&build).unwrap();
    }

    #[test]
    fn a_plist_executable_that_is_not_one_file_name_is_refused() {
        for (case, name) in ["../../../bin/sh", "MacOS/Discord", "..", ".", "", "a\\b"]
            .into_iter()
            .enumerate()
        {
            let build = build_with(&format!("hostile-{case}"));
            with_plist(
                &build,
                CANARY_PLIST
                    .replace(
                        ">Discord Canary</string>\n</dict>",
                        &format!(">{name}</string>\n</dict>"),
                    )
                    .as_bytes(),
            );
            let found = executable(&build.join("Discord Canary.app"));
            assert!(
                matches!(&found, Err(BundleError::PlistUnsafeExecutable(_, named)) if named == name),
                "{name:?} gave {found:?}"
            );
            std::fs::remove_dir_all(&build).unwrap();
        }
    }

    #[test]
    fn a_binary_or_oversized_plist_is_refused() {
        let build = build_with("binary");
        with_plist(&build, b"bplist00\xd1\x01\x02");
        assert!(matches!(
            executable(&build.join("Discord Canary.app")),
            Err(BundleError::PlistBinary(_))
        ));
        let mut huge = CANARY_PLIST.as_bytes().to_vec();
        huge.resize(PLIST_MAX_BYTES as usize + 1, b' ');
        with_plist(&build, &huge);
        assert!(matches!(
            executable(&build.join("Discord Canary.app")),
            Err(BundleError::PlistTooLarge(_))
        ));
        with_plist(&build, b"<plist><dict></dict></plist>");
        assert!(matches!(
            executable(&build.join("Discord Canary.app")),
            Err(BundleError::PlistNoExecutable(_))
        ));
        std::fs::remove_dir_all(&build).unwrap();
    }

    fn top_level(entries: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n{entries}\n</dict>\n</plist>\n"
        )
    }

    #[test]
    fn a_commented_out_key_does_not_win() {
        let plist = top_level(
            "<!-- <key>CFBundleExecutable</key><string>Old</string> -->\n<key>CFBundleExecutable</key>\n<string>Discord Canary</string>",
        );
        assert_eq!(executable_name(&plist).as_deref(), Some("Discord Canary"));
    }

    #[test]
    fn a_nested_dict_key_does_not_win() {
        let plist = top_level(
            "<key>Nested</key>\n<dict><key>CFBundleExecutable</key><string>Inner</string></dict>\n<key>CFBundleExecutable</key>\n<string>Discord Canary</string>",
        );
        assert_eq!(executable_name(&plist).as_deref(), Some("Discord Canary"));
        let only_nested =
            top_level("<key>Nested</key>\n<dict><key>CFBundleExecutable</key><string>Inner</string></dict>");
        assert_eq!(executable_name(&only_nested), None);
    }

    #[test]
    fn the_value_of_another_key_does_not_win() {
        let plist = top_level(
            "<key>CFBundleExecutable</key>\n<array><string>Inner</string></array>\n<key>Other</key>\n<string>Other</string>",
        );
        assert_eq!(executable_name(&plist), None);
    }

    #[test]
    fn entities_are_decoded() {
        let plist =
            top_level("<key>CFBundleExecutable</key>\n<string>Discord &amp; &lt;Canary&gt; &quot;&apos;</string>");
        assert_eq!(executable_name(&plist).as_deref(), Some("Discord & <Canary> \"'"));
        let unknown = top_level("<key>CFBundleExecutable</key>\n<string>Discord &#47; Canary</string>");
        assert_eq!(executable_name(&unknown), None);
    }

    #[test]
    fn a_plist_that_is_not_utf8_says_so() {
        let build = build_with("not-utf8");
        with_plist(
            &build,
            b"<plist><dict><key>CFBundleExecutable</key><string>\xff</string></dict></plist>",
        );
        assert!(matches!(
            executable(&build.join("Discord Canary.app")),
            Err(BundleError::PlistNotUtf8(_))
        ));
        std::fs::remove_dir_all(&build).unwrap();
    }
}
