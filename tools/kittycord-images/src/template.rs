use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::target::Target;

pub const LOCAL_FILE: &str = "manifest-url.local";
pub const ENV_VAR: &str = "KITTYCORD_IMAGES_MANIFEST_URL";
pub const CHANNEL: &str = "canary";
pub const CHANNEL_VAR: &str = "KITTYCORD_IMAGES_CHANNEL";
pub const VERSION_VAR: &str = "KITTYCORD_IMAGES_VERSION";

pub fn channel() -> String {
    std::env::var(CHANNEL_VAR).unwrap_or_else(|_| CHANNEL.to_owned())
}

const PLACEHOLDERS: [&str; 3] = ["{platform}", "{arch}", "{channel}"];

#[derive(Debug, PartialEq, Eq)]
pub enum Source {
    File(PathBuf),
    Env,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TemplateError {
    Missing { file: PathBuf },
    Unreadable { file: PathBuf, reason: String },
    NotOneLine(Source),
    NotHttps(Source),
    MissingPlaceholder { source: Source, placeholder: &'static str },
}

#[derive(Debug)]
pub struct ManifestTemplate(String);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Targeted,
    PhoenixIndex,
}

impl ManifestTemplate {
    pub fn load(file: &Path, env: Option<OsString>) -> Result<Self, TemplateError> {
        if let Some(value) = env.filter(|value| !value.is_empty()) {
            return Self::parse(&value.to_string_lossy(), Source::Env);
        }
        match std::fs::read_to_string(file) {
            Ok(text) => Self::parse(&text, Source::File(file.to_path_buf())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(TemplateError::Missing {
                file: file.to_path_buf(),
            }),
            Err(err) => Err(TemplateError::Unreadable {
                file: file.to_path_buf(),
                reason: err.to_string(),
            }),
        }
    }

    fn parse(text: &str, source: Source) -> Result<Self, TemplateError> {
        let text = text.trim();
        if text.is_empty() || text.contains(char::is_whitespace) {
            return Err(TemplateError::NotOneLine(source));
        }
        if !text.starts_with("https://") {
            return Err(TemplateError::NotHttps(source));
        }
        let placeholders = PLACEHOLDERS
            .iter()
            .filter(|placeholder| text.contains(**placeholder))
            .count();
        if placeholders != 0
            && placeholders != PLACEHOLDERS.len()
            && let Some(placeholder) = PLACEHOLDERS.into_iter().find(|placeholder| !text.contains(placeholder))
        {
            return Err(TemplateError::MissingPlaceholder { source, placeholder });
        }
        Ok(ManifestTemplate(text.to_owned()))
    }

    pub fn kind(&self) -> Kind {
        if PLACEHOLDERS.iter().all(|placeholder| self.0.contains(placeholder)) {
            Kind::Targeted
        } else {
            Kind::PhoenixIndex
        }
    }

    pub fn address(&self, target: Target) -> String {
        if self.kind() == Kind::PhoenixIndex {
            return self.0.clone();
        }
        self.0
            .replace("{platform}", target.os.server_name())
            .replace("{arch}", target.arch.server_name())
            .replace("{channel}", &channel())
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::File(file) => write!(f, "{}", file.display()),
            Source::Env => write!(f, "{ENV_VAR}"),
        }
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TemplateError::Missing { file } => write!(
                f,
                "No update manifest address. Create {} holding one line: the manifest address template, with \
                 {{platform}}, {{arch}} and {{channel}} where the platform, architecture and channel go (or set {ENV_VAR}).",
                file.display()
            ),
            TemplateError::Unreadable { file, reason } => {
                write!(f, "Could not read {}: {reason}.", file.display())
            }
            TemplateError::NotOneLine(source) => {
                write!(
                    f,
                    "The manifest address template in {source} has to be one line without spaces."
                )
            }
            TemplateError::NotHttps(source) => {
                write!(f, "The manifest address template in {source} has to start with https.")
            }
            TemplateError::MissingPlaceholder { source, placeholder } => {
                write!(f, "The manifest address template in {source} has no {placeholder}.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::{Arch, Os};

    const TEMPLATE: &str = "https://example.invalid/{channel}/{platform}-{arch}.json";

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kittycord-images-template-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_names_the_file_and_what_goes_in_it() {
        let file = PathBuf::from("tools")
            .join("kittycord-images")
            .join("manifest-url.local");
        let err = ManifestTemplate::load(&file, None).unwrap_err();
        assert_eq!(err, TemplateError::Missing { file: file.clone() });
        assert_eq!(
            err.to_string(),
            format!(
                "No update manifest address. Create {} holding one line: the manifest address template, with \
                 {{platform}}, {{arch}} and {{channel}} where the platform, architecture and channel go (or set \
                 KITTYCORD_IMAGES_MANIFEST_URL).",
                file.display()
            )
        );
    }

    #[test]
    fn fills_the_placeholders() {
        let template = ManifestTemplate::parse(TEMPLATE, Source::Env).unwrap();
        assert_eq!(
            template.address(Target {
                os: Os::Macos,
                arch: Arch::Arm64
            }),
            "https://example.invalid/canary/osx-arm64.json"
        );
        assert_eq!(
            template.address(Target {
                os: Os::Windows,
                arch: Arch::X64
            }),
            "https://example.invalid/canary/win-x64.json"
        );
    }

    #[test]
    fn reads_the_local_file_and_lets_the_env_win() {
        let dir = scratch("env");
        let file = dir.join(LOCAL_FILE);
        std::fs::write(&file, format!("{TEMPLATE}\n")).unwrap();
        let linux = Target {
            os: Os::Linux,
            arch: Arch::X64,
        };
        let from_file = ManifestTemplate::load(&file, None).unwrap();
        assert_eq!(
            from_file.address(linux),
            "https://example.invalid/canary/linux-x64.json"
        );
        let env = OsString::from("https://other.invalid/{platform}/{arch}/{channel}");
        let from_env = ManifestTemplate::load(&file, Some(env)).unwrap();
        assert_eq!(from_env.address(linux), "https://other.invalid/linux/x64/canary");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_plain_http() {
        let err = ManifestTemplate::parse("http://example.invalid/{platform}{arch}{channel}", Source::Env).unwrap_err();
        assert_eq!(err, TemplateError::NotHttps(Source::Env));
    }

    #[test]
    fn refuses_a_missing_placeholder() {
        let err = ManifestTemplate::parse("https://example.invalid/{platform}/{channel}", Source::Env).unwrap_err();
        assert_eq!(
            err,
            TemplateError::MissingPlaceholder {
                source: Source::Env,
                placeholder: "{arch}"
            }
        );
    }

    #[test]
    fn refuses_more_than_one_line() {
        let err = ManifestTemplate::parse(&format!("{TEMPLATE}\n{TEMPLATE}"), Source::Env).unwrap_err();
        assert_eq!(err, TemplateError::NotOneLine(Source::Env));
    }
}
