use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::brand::Brand;

// Desktops match a window to the entry named after its app id.
const APP_ID: &str = "com.discord.libdiscord";
const MARKER: &str = "X-Kittycord-Branding=true";

pub fn data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))
}

fn quoted(prefix: &str, path: &Path) -> io::Result<String> {
    let path = path
        .to_str()
        .filter(|path| !path.contains(char::is_control))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} can't go in a desktop entry", path.display()),
            )
        })?;
    let mut quoted = format!("\"{prefix}");
    for c in path.chars() {
        match c {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    Ok(quoted)
}

pub fn restore(data: &Path) -> io::Result<()> {
    let entry = data.join(format!("applications/{APP_ID}.desktop"));
    let backup = entry.with_extension("desktop.kittycord-backup");
    if !fs::read(&entry).is_ok_and(|text| String::from_utf8_lossy(&text).lines().any(|line| line == MARKER)) {
        return Ok(());
    }
    if backup.is_file() {
        fs::rename(&backup, &entry)?;
    } else {
        fs::remove_file(&entry)?;
    }
    match fs::remove_file(data.join("kittycord/branding.png")) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

pub fn install(data: &Path, brand: &Brand, lib: &Path, target: &Path, appimage: bool) -> io::Result<()> {
    let png = brand.png(512).map_err(io::Error::other)?;
    let target = fs::canonicalize(target)?;
    let icon = data.join("kittycord/branding.png");
    let text = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec=env {} {}{} %u\nIcon={}\nStartupWMClass={APP_ID}\nCategories=Network;InstantMessaging;\nMimeType=x-scheme-handler/discord;\nStartupNotify=true\nTerminal=false\n{MARKER}\n",
        brand.name.replace('\\', r"\\"),
        quoted("LD_PRELOAD=", lib)?,
        quoted("", &target)?,
        if appimage { " --appimage-extract-and-run" } else { "" },
        icon.display().to_string().replace('\\', r"\\"),
    );
    restore(data)?;
    let entry = data.join(format!("applications/{APP_ID}.desktop"));
    fs::create_dir_all(data.join("applications"))?;
    fs::create_dir_all(data.join("kittycord"))?;
    fs::write(&icon, png)?;
    let staged = entry.with_extension("desktop.kittycord-new");
    fs::write(&staged, text)?;
    if entry.is_file() {
        fs::rename(&entry, entry.with_extension("desktop.kittycord-backup"))?;
    }
    fs::rename(&staged, &entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(name: &str) -> PathBuf {
        let data = std::env::temp_dir().join(format!("kittycord-inject-desktop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        fs::create_dir_all(data.join("applications")).unwrap();
        fs::write(data.join("discord"), b"").unwrap();
        data
    }

    #[test]
    fn an_entry_that_was_there_comes_back() {
        let data = data("restore");
        let entry = data.join("applications/com.discord.libdiscord.desktop");
        fs::write(&entry, "stock").unwrap();
        for name in ["One", "Two"] {
            let brand = Brand::new(name, Path::new("")).unwrap();
            install(&data, &brand, Path::new("/lib.so"), &data.join("discord"), false).unwrap();
            assert!(
                fs::read_to_string(&entry)
                    .unwrap()
                    .contains(&format!("\nName={name}\n"))
            );
            assert!(data.join("kittycord/branding.png").is_file());
        }
        restore(&data).unwrap();
        assert_eq!(fs::read_to_string(&entry).unwrap(), "stock");
        assert!(!data.join("kittycord/branding.png").exists());
        restore(&data).unwrap();
        assert_eq!(fs::read_to_string(&entry).unwrap(), "stock");
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_new_entry_is_removed_again() {
        let data = data("new");
        let brand = Brand::new("", Path::new("")).unwrap();
        install(&data, &brand, Path::new("/lib.so"), &data.join("discord"), true).unwrap();
        restore(&data).unwrap();
        assert!(!data.join("applications/com.discord.libdiscord.desktop").exists());
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn paths_are_quoted_for_exec() {
        assert_eq!(quoted("", Path::new("/a b/$c%")).unwrap(), r#""/a b/\\$c%%""#);
    }
}
