/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{fs, io, io::Write, thread};

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_ARM64;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, IsWow64Process2, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    TerminateProcess, WaitForSingleObject,
};

use crate::http;

const REPO: &str = "/KittyCord-Production/Kittycord/releases";
const PHOENIX_FILE: &str = "kittycord-phoenix-windows-x86_64.exe";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    NotPatched,
    Kittycord,
    OtherMod,
}

#[derive(Clone, Debug)]
pub struct Install {
    pub name: &'static str,
    pub root: PathBuf,
    pub exe: &'static str,
    pub phoenix: bool,
    pub state: State,
    /// The `resources` folders, newest version first.
    pub resources: Vec<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Missing {
    StoreVersion,
    NotSetUp,
    NoDiscord,
}

#[derive(Debug)]
pub enum Event {
    /// Percent across everything this run downloads.
    Downloading(u32),
    Installing(&'static str),
    Removing(&'static str),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    Network(String),
    NoChecksum,
    BadChecksum,
    NoAsar(&'static str),
    Files(&'static str, String),
    Phoenix,
}

pub struct Core {
    pub local_app_data: PathBuf,
    pub app_data: PathBuf,
}

fn version(name: &str, prefix: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = name.strip_prefix(prefix)?.split('.').map(|part| part.parse().ok()).collect();
    parts.filter(|parts| parts.len() > 1)
}

fn folders(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .collect()
}

fn read_state(resources: &Path) -> State {
    match fs::read_to_string(resources.join("app").join("index.js")) {
        Err(_) => State::NotPatched,
        Ok(index) if index.to_lowercase().contains("kittycord") => State::Kittycord,
        Ok(_) => State::OtherMod,
    }
}

pub fn valid_creator_code(code: &str) -> bool {
    (3..=20).contains(&code.len())
        && code.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

impl Core {
    fn home(&self) -> PathBuf {
        self.local_app_data.join("Kittycord")
    }

    fn asar(&self) -> PathBuf {
        self.home().join("desktop.asar")
    }

    fn phoenix_exe(&self) -> PathBuf {
        self.home().join("phoenix").join("kittycord-phoenix.exe")
    }

    fn phoenix_setup(&self) -> PathBuf {
        self.home().join("phoenix-setup").join("kittycord-phoenix-setup.exe")
    }

    pub fn find_installs(&self) -> Vec<Install> {
        let mut found = Vec::new();
        for (name, dir, exe) in [
            ("Discord", "Discord", "Discord.exe"),
            ("Discord PTB", "DiscordPTB", "DiscordPTB.exe"),
            ("Discord Canary", "DiscordCanary", "DiscordCanary.exe"),
        ] {
            let root = self.local_app_data.join(dir);
            let mut builds: Vec<_> = folders(&root)
                .into_iter()
                .filter_map(|(name, path)| Some((version(&name, "app-")?, path.join("resources"))))
                .filter(|(_, path)| path.is_dir())
                .collect();
            builds.sort_by(|a, b| b.0.cmp(&a.0));
            let resources: Vec<_> = builds.into_iter().map(|(_, path)| path).collect();
            if let Some(newest) = resources.first() {
                found.push(Install { name, root, exe, phoenix: false, state: read_state(newest), resources });
            }
        }
        found.extend(self.find_phoenix());
        found
    }

    fn find_phoenix(&self) -> Option<Install> {
        // Kittycord for Phoenix only exists for x64, and Windows on ARM hides itself from x64 programs
        let (mut process, mut native) = (0, 0);
        unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut native) };
        if native == IMAGE_FILE_MACHINE_ARM64 {
            return None;
        }
        [
            ("Discord", "Discord.exe"),
            ("DiscordPhoenix", "Discord.exe"),
            ("DiscordCanary", "DiscordCanary.exe"),
            ("DiscordPTB", "DiscordPTB.exe"),
        ]
        .into_iter()
        .find_map(|(dir, exe)| {
            let root = self.local_app_data.join(dir);
            let is_build = |(name, path): &(String, PathBuf)| {
                (name == "app" || version(name, "phoenix-").is_some()) && path.join(exe).is_file()
            };
            folders(&root).iter().any(is_build).then(|| Install {
                name: "Discord Phoenix (Beta)",
                root,
                exe,
                phoenix: true,
                state: if self.phoenix_exe().is_file() { State::Kittycord } else { State::NotPatched },
                resources: Vec::new(),
            })
        })
    }

    /// Why `find_installs` came back empty.
    pub fn why_missing(&self) -> Missing {
        let store = folders(&self.local_app_data.join("Packages")).iter().any(|(name, _)| name.contains("Discord"));
        if store {
            Missing::StoreVersion
        } else if ["Discord", "DiscordPTB", "DiscordCanary"].iter().any(|dir| self.local_app_data.join(dir).is_dir()) {
            Missing::NotSetUp
        } else {
            Missing::NoDiscord
        }
    }

    /// The client claims the code for its owner on the first start.
    pub fn save_creator_code(&self, code: &str) -> io::Result<()> {
        let dir = self.app_data.join("Kittycord");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("referral.json"), format!(r#"{{"code":"{code}"}}"#))
    }

    pub fn install(&self, selected: &[Install], report: &dyn Fn(Event)) -> Vec<Problem> {
        let (phoenix, classic): (Vec<_>, Vec<_>) = selected.iter().partition(|install| install.phoenix);
        let downloads = u32::from(!classic.is_empty()) + u32::from(!phoenix.is_empty());
        let finished = Cell::new(0);
        let progress = |percent: u32| report(Event::Downloading((finished.get() * 100 + percent) / downloads));
        let mut problems = Vec::new();

        if !classic.is_empty() {
            let result = self.download_asar(&progress);
            finished.set(1);
            match result {
                Err(problem) => problems.push(problem),
                Ok(partial) => {
                    for install in &classic {
                        report(Event::Installing(install.name));
                        stop_discord(install);
                    }
                    if let Err(error) = fs::rename(&partial, self.asar()) {
                        problems.push(Problem::Files("Kittycord", error.to_string()));
                    }
                    for install in &classic {
                        report(Event::Installing(install.name));
                        if problems.is_empty()
                            && let Err(problem) = self.patch(install)
                        {
                            problems.push(problem);
                        }
                        start_discord(install);
                    }
                }
            }
        }

        for install in phoenix {
            let result = self.download_phoenix(&progress).and_then(|()| {
                report(Event::Installing(install.name));
                self.run_phoenix_setup(&["--discord".as_ref(), install.root.as_os_str()])?;
                if self.phoenix_exe().is_file() { Ok(()) } else { Err(Problem::Phoenix) }
            });
            problems.extend(result.err());
        }
        problems
    }

    pub fn uninstall(&self, selected: &[Install], report: &dyn Fn(Event)) -> Vec<Problem> {
        let mut problems = Vec::new();
        for install in selected {
            report(Event::Removing(install.name));
            let result = if install.phoenix {
                self.uninstall_phoenix(install)
            } else {
                stop_discord(install);
                install.resources.iter().try_for_each(|resources| unpatch(resources)).map_err(files(install))
            };
            problems.extend(result.err());
        }
        problems
    }

    /// The installed program can't delete itself while it runs, so a copy next to it does the work.
    fn uninstall_phoenix(&self, install: &Install) -> Result<(), Problem> {
        let setup = self.phoenix_setup();
        let folder = self.home().join("phoenix-setup");
        fs::create_dir_all(&folder).and_then(|()| fs::copy(self.phoenix_exe(), &setup)).map_err(files(install))?;
        self.run_phoenix_setup(&["--uninstall".as_ref()])?;
        fs::remove_dir_all(folder).map_err(files(install))
    }

    fn run_phoenix_setup(&self, arguments: &[&std::ffi::OsStr]) -> Result<(), Problem> {
        match Command::new(self.phoenix_setup()).args(arguments).status() {
            Ok(status) if status.success() => Ok(()),
            _ => Err(Problem::Phoenix),
        }
    }

    fn download_asar(&self, progress: &dyn Fn(u32)) -> Result<PathBuf, Problem> {
        let path = format!("{REPO}/latest/download/desktop.asar");
        let checksum = fetch_text("github.com", &format!("{path}.sha256"))?;
        let partial = self.home().join("desktop.asar.download");
        download(&path, checksum.trim(), &partial, progress)?;
        Ok(partial)
    }

    fn download_phoenix(&self, progress: &dyn Fn(u32)) -> Result<(), Problem> {
        // GitHub publishes a SHA-256 for every release file through its API
        let release = fetch_text("api.github.com", &format!("/repos{REPO}/tags/phoenix-beta"))?;
        let checksum = asset_checksum(&release, PHOENIX_FILE).ok_or(Problem::NoChecksum)?;
        download(&format!("{REPO}/download/phoenix-beta/{PHOENIX_FILE}"), checksum, &self.phoenix_setup(), progress)
    }

    fn patch(&self, install: &Install) -> Result<(), Problem> {
        let resources = &install.resources[0];
        let (original, backup) = (resources.join("app.asar"), resources.join("_app.asar"));
        let app = resources.join("app");
        let asar = self.asar().to_string_lossy().replace('\\', "/");

        let write = || -> io::Result<()> {
            if app.is_dir() {
                fs::remove_dir_all(&app)?;
            }
            fs::create_dir(&app)?;
            fs::write(app.join("package.json"), r#"{"name":"discord","main":"index.js","private":true}"#)?;
            fs::write(
                app.join("index.js"),
                format!(
                    "try {{\n    require(\"{asar}\");\n}} catch (err) {{\n    console.error(\"[Kittycord] Failed to load patcher, starting vanilla Discord:\", err);\n    require(\"../_app.asar\");\n}}\n"
                ),
            )
        };

        if original.is_file() && !backup.is_file() {
            fs::rename(&original, &backup).map_err(files(install))?;
        }
        if !backup.is_file() {
            return Err(Problem::NoAsar(install.name));
        }
        write().map_err(files(install))
    }
}

fn files(install: &Install) -> impl Fn(io::Error) -> Problem {
    let name = install.name;
    move |error| Problem::Files(name, error.to_string())
}

fn unpatch(resources: &Path) -> io::Result<()> {
    let (original, backup) = (resources.join("app.asar"), resources.join("_app.asar"));
    let app = resources.join("app");
    if app.is_dir() {
        fs::remove_dir_all(&app)?;
    }
    if backup.is_file() && !original.is_file() {
        fs::rename(&backup, &original)?;
    }
    Ok(())
}

fn asset_checksum<'a>(release: &'a str, file: &str) -> Option<&'a str> {
    let compact = [format!("\"name\":\"{file}\""), format!("\"name\": \"{file}\"")];
    let start = compact.iter().find_map(|name| release.find(name.as_str()))?;
    let asset = &release[start..];
    let asset = &asset[..asset.find("\"browser_download_url\"")?];
    let digest = &asset[asset.find("\"sha256:")? + 8..];
    digest.get(..64)
}

fn fetch_text(host: &str, path: &str) -> Result<String, Problem> {
    let mut body = Vec::new();
    http::get(host, path, &mut |chunk, _| {
        body.extend_from_slice(chunk);
        Ok(())
    })
    .map_err(|error| if error.starts_with("HTTP ") { Problem::NoChecksum } else { Problem::Network(error) })?;
    String::from_utf8(body).map_err(|_| Problem::NoChecksum)
}

/// Leaves a file at `target` only when its SHA-256 matches.
fn download(path: &str, checksum: &str, target: &Path, progress: &dyn Fn(u32)) -> Result<(), Problem> {
    let disk = |error: io::Error| Problem::Files("Kittycord", error.to_string());
    if let Some(folder) = target.parent() {
        fs::create_dir_all(folder).map_err(disk)?;
    }
    let mut file = fs::File::create(target).map_err(disk)?;
    let mut hash = Sha256::new();
    let mut done = 0u64;
    progress(0);
    let result = http::get("github.com", path, &mut |chunk, total| {
        hash.update(chunk);
        done += chunk.len() as u64;
        if let Some(percent) = (done * 100).checked_div(total) {
            progress(percent as u32);
        }
        file.write_all(chunk).map_err(|error| error.to_string())
    });
    drop(file);

    let actual: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    let problem = match result {
        Err(error) => Problem::Network(error),
        Ok(()) if actual.eq_ignore_ascii_case(checksum) => return Ok(()),
        Ok(()) => Problem::BadChecksum,
    };
    fs::remove_file(target).map_err(disk)?;
    Err(problem)
}

/// Only touches processes that run from the selected Discord folder.
fn stop_discord(install: &Install) {
    let prefix = format!("{}\\", install.root.to_string_lossy()).to_lowercase();
    let mut stopped = false;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let length = entry.szExeFile.iter().position(|unit| *unit == 0).unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..length]).eq_ignore_ascii_case(install.exe) {
                let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
                let process = OpenProcess(access, 0, entry.th32ProcessID);
                if !process.is_null() {
                    let mut path = [0u16; 1024];
                    let mut size = path.len() as u32;
                    if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size) != 0
                        && String::from_utf16_lossy(&path[..size as usize]).to_lowercase().starts_with(&prefix)
                    {
                        TerminateProcess(process, 0);
                        WaitForSingleObject(process, 5000);
                        stopped = true;
                    }
                    CloseHandle(process);
                }
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    if stopped {
        // Windows releases the files a moment after the process is gone
        thread::sleep(Duration::from_millis(1200));
    }
}

fn start_discord(install: &Install) {
    // when this fails, the final message already tells people to start Discord themselves
    let _ = Command::new(install.root.join("Update.exe")).args(["--processStart", install.exe]).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(Core);

    impl Fixture {
        fn new(name: &str) -> Self {
            let base = std::env::temp_dir().join(format!("kittycord-installer-{name}-{}", std::process::id()));
            Self(Core { local_app_data: base.join("local"), app_data: base.join("roaming") })
        }

        fn discord(&self, folder: &str, version: &str, content: &str) -> PathBuf {
            let resources = self.0.local_app_data.join(folder).join(version).join("resources");
            fs::create_dir_all(&resources).unwrap();
            fs::write(resources.join("app.asar"), content).unwrap();
            resources
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.local_app_data.parent().unwrap());
        }
    }

    fn read(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn patches_and_restores() {
        let fixture = Fixture::new("classic");
        let core = &fixture.0;
        let old = fixture.discord("Discord", "app-1.0.9999", "OLD");
        let new = fixture.discord("Discord", "app-1.0.10000", "NEW");
        let ptb = fixture.discord("DiscordPTB", "app-1.0.1", "PTB");
        fixture.discord("DiscordCanary", "app-old", "JUNK");

        let installs = core.find_installs();
        assert_eq!(installs.iter().map(|i| i.name).collect::<Vec<_>>(), ["Discord", "Discord PTB"]);
        assert_eq!(installs[0].resources, [new.clone(), old.clone()]);

        for _ in 0..2 {
            core.patch(&installs[0]).unwrap();
            assert_eq!(read(new.join("_app.asar")), "NEW");
            assert!(!new.join("app.asar").exists());
        }
        assert_eq!(read(old.join("app.asar")), "OLD");
        assert_eq!(read(ptb.join("app.asar")), "PTB");
        assert_eq!(core.find_installs()[0].state, State::Kittycord);

        // the client patches new versions by itself, so an older folder can be patched too
        core.patch(&Install { resources: vec![old.clone()], ..installs[0].clone() }).unwrap();
        assert_eq!(core.uninstall(&installs, &|_| {}), []);
        for (resources, content) in [(new, "NEW"), (old, "OLD"), (ptb, "PTB")] {
            assert_eq!(read(resources.join("app.asar")), content);
            assert!(!resources.join("app").exists() && !resources.join("_app.asar").exists());
        }
    }

    #[test]
    fn writes_the_same_files_as_the_client() {
        let source = include_str!("../../../src/main/applyHostPatch.ts");
        let stub = &source[source.find("`try {").unwrap() + 1..];
        let stub = stub[..stub.find("`;").unwrap()].replace("\\n", "\n");

        let fixture = Fixture::new("stub");
        let resources = fixture.discord("Discord", "app-1.0.1", "");
        fixture.0.patch(&fixture.0.find_installs()[0]).unwrap();
        let asar = fixture.0.asar().to_string_lossy().replace('\\', "/");
        let expected = stub.replace("${JSON.stringify(patcherPath)}", &format!("\"{asar}\""));
        assert!(expected.contains(&asar));
        assert_eq!(read(resources.join("app").join("index.js")), expected);
        assert_eq!(read(resources.join("app").join("package.json")), r#"{"name":"discord","main":"index.js","private":true}"#);
    }

    #[test]
    #[ignore = "downloads from GitHub"]
    fn downloads_and_installs() {
        let fixture = Fixture::new("download");
        let resources = fixture.discord("Discord", "app-1.0.1", "VANILLA");
        let last = Cell::new(0);
        let track = |event: Event| {
            if let Event::Downloading(percent) = event {
                assert!(percent >= last.get() && percent <= 100);
                last.set(percent);
            }
        };
        assert_eq!(fixture.0.install(&fixture.0.find_installs(), &track), []);
        assert_eq!(last.get(), 100);
        assert!(fs::metadata(fixture.0.asar()).unwrap().len() > 1_000_000);
        assert!(!fixture.0.home().join("desktop.asar.download").exists());
        assert_eq!(read(resources.join("_app.asar")), "VANILLA");
    }

    #[test]
    fn takes_over_another_mod() {
        let fixture = Fixture::new("takeover");
        let resources = fixture.discord("Discord", "app-1.0.1", "VANILLA");
        fs::rename(resources.join("app.asar"), resources.join("_app.asar")).unwrap();
        fs::create_dir(resources.join("app")).unwrap();
        fs::write(resources.join("app").join("index.js"), "require('other')").unwrap();
        let installs = fixture.0.find_installs();
        assert_eq!(installs[0].state, State::OtherMod);
        fixture.0.patch(&installs[0]).unwrap();
        assert_eq!(fixture.0.find_installs()[0].state, State::Kittycord);
        assert_eq!(read(resources.join("_app.asar")), "VANILLA");
    }

    #[test]
    fn leaves_discord_alone_without_its_own_file() {
        let fixture = Fixture::new("noasar");
        let resources = fixture.discord("Discord", "app-1.0.1", "");
        fs::remove_file(resources.join("app.asar")).unwrap();
        let installs = fixture.0.find_installs();
        assert_eq!(fixture.0.patch(&installs[0]), Err(Problem::NoAsar("Discord")));
        assert!(!resources.join("app").exists());
    }

    #[test]
    fn explains_why_nothing_was_found() {
        let fixture = Fixture::new("missing");
        let local = &fixture.0.local_app_data;
        assert_eq!(fixture.0.why_missing(), Missing::NoDiscord);
        fs::create_dir_all(local.join("Discord")).unwrap();
        assert_eq!(fixture.0.why_missing(), Missing::NotSetUp);
        fs::create_dir_all(local.join("Packages").join("DiscordInc.Discord_x")).unwrap();
        assert_eq!(fixture.0.why_missing(), Missing::StoreVersion);
    }

    #[test]
    #[ignore = "downloads from GitHub"]
    fn downloads_phoenix_only_with_its_checksum() {
        let fixture = Fixture::new("phoenix");
        let root = fixture.0.local_app_data.join("DiscordPhoenix");
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(root.join("app").join("Discord.exe"), "").unwrap();
        assert!(fixture.0.find_installs()[0].phoenix);

        fixture.0.download_phoenix(&|_| {}).unwrap();
        assert!(fs::metadata(fixture.0.phoenix_setup()).unwrap().len() > 100_000);

        let target = fixture.0.home().join("wrong.exe");
        let path = format!("{REPO}/download/phoenix-beta/{PHOENIX_FILE}");
        assert_eq!(download(&path, &"0".repeat(64), &target, &|_| {}), Err(Problem::BadChecksum));
        assert!(!target.exists());
    }

    #[test]
    #[ignore = "downloads from GitHub"]
    fn reports_a_missing_file_as_missing_checksum() {
        assert_eq!(fetch_text("github.com", &format!("{REPO}/latest/download/nope.sha256")), Err(Problem::NoChecksum));
    }

    #[test]
    fn checks_and_saves_creator_codes() {
        assert!(valid_creator_code("kitty_1-a"));
        for bad in ["ab", "a b c", "Kitty", "ünicode", r#"a"b"#, "aaaaaaaaaaaaaaaaaaaaa"] {
            assert!(!valid_creator_code(bad), "{bad}");
        }
        let fixture = Fixture::new("code");
        fixture.0.save_creator_code("kitty").unwrap();
        assert_eq!(read(fixture.0.app_data.join("Kittycord").join("referral.json")), r#"{"code":"kitty"}"#);
    }
}
