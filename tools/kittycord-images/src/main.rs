// Fetches the newest Discord Phoenix image of each platform into phoenix-images/ and runs the loader's
// locator tests against them. Developer tool only, kept out of the loader build.

mod download;
mod manifest;
mod mask;
mod path_error;
mod target;
mod template;
mod unpack;

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};

use download::{Client, FetchError};
use manifest::{ManifestError, Package, Sha256, Version, parse_phoenix_index, parse_update};
use mask::{Masker, Masking};
use path_error::PathError;
use target::{DEFAULT_TARGETS, Os, Target};
use template::{ENV_VAR, LOCAL_FILE, ManifestTemplate, VERSION_VAR};
use unpack::UnpackError;

const IMAGES_DIR: &str = "phoenix-images";
const TEST_VARIABLE_PREFIX: &str = "KITTYCORD_TEST_";
const LOCK_FILE: &str = ".lock";
const SURVEY_VARIABLE: &str = "KITTYCORD_SURVEY_PINS";
const UPDATE_VARIABLE: &str = "KITTYCORD_UPDATE_PINS";
const PROBE_BATCH: usize = 32;
const MAX_PROBES: usize = 5000;
const USAGE: &str = "\
Usage: kittycord-images [--env | --list] [--builds <n>] [--repo <path>] [<target>...] [-- <test args>...]

Fetches the newest Phoenix image of each target into phoenix-images/, validates the archive and runs
`cargo test -p kittycord-loader -- --test-threads=1` with KITTYCORD_TEST_PE, KITTYCORD_TEST_ELF and
KITTYCORD_TEST_MACHO pointing at them.

  <target>       win-x64, linux-x64, osx-arm64 (the default), or another platform and arch pair
  --builds <n>   test the newest build of each of the last n days that had one, every target on each,
                 one run per build with KITTYCORD_SURVEY_PINS=1
  --list         only print the versions --builds picks, one per line
  --env          only fetch, then print the variable assignments for your shell
  --repo <path>  run the tests in another checkout (the images stay in this one)
  -- <args>      passed on to the test binary, like a test name filter";

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Test {
        repo: Option<PathBuf>,
        test_args: Vec<OsString>,
    },
    PrintEnv,
    List,
}

#[derive(Debug, PartialEq, Eq)]
struct Options {
    mode: Mode,
    targets: Vec<Target>,
    builds: usize,
}

struct Image {
    target: Target,
    version: Version,
    binary: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Summary {
    passed: u64,
    failed: u64,
    ignored: u64,
}

struct TestRun {
    summary: Option<Summary>,
    status: ExitStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunVerdict {
    NoResults,
    NothingRan(Summary),
    Failed(Summary),
    Passed(Summary),
}

#[derive(Debug)]
enum ImageError {
    Manifest(FetchError),
    BadManifest(ManifestError),
    Mask(io::Error),
    Package(FetchError),
    Probe(FetchError),
    Unpack(UnpackError),
    Io(PathError),
    Busy { dir: PathBuf },
    NoBinary { candidates: &'static [&'static str] },
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageError::Manifest(err) => write!(f, "no manifest, {err}"),
            ImageError::BadManifest(err) => write!(f, "{err}"),
            ImageError::Mask(err) => write!(
                f,
                "could not hide an address from the GitHub Actions log ({err}), so it was not used"
            ),
            ImageError::Package(err) => write!(f, "no package, {err}"),
            ImageError::Probe(err) => write!(f, "could not check whether a build exists, {err}"),
            ImageError::Unpack(err) => write!(f, "could not unpack, {err}"),
            ImageError::Io(err) => write!(f, "{err}"),
            ImageError::Busy { dir } => {
                write!(
                    f,
                    "another run is fetching into {}, try again when it is done",
                    dir.display()
                )
            }
            ImageError::NoBinary { candidates } => {
                write!(f, "the package has none of {}", candidates.join(", "))
            }
        }
    }
}

impl From<PathError> for ImageError {
    fn from(err: PathError) -> ImageError {
        ImageError::Io(err)
    }
}

fn main() -> ExitCode {
    let options = match parse_args(std::env::args_os().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let template = match ManifestTemplate::load(&tool_dir().join(LOCAL_FILE), std::env::var_os(ENV_VAR)) {
        Ok(template) => template,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let pinned = std::env::var(VERSION_VAR)
        .ok()
        .map(|text| Version::parse(&text).ok_or(text));
    let pinned = match pinned.transpose() {
        Ok(pinned) => pinned,
        Err(text) => {
            eprintln!("{VERSION_VAR} is {text:?}, not a version like 2.0.101700.");
            return ExitCode::from(2);
        }
    };
    let several = options.builds > 1 || options.mode == Mode::List;
    if several && pinned.is_some() {
        eprintln!("{VERSION_VAR} picks one build, so it does not go with --builds or --list.");
        return ExitCode::from(2);
    }
    if options.builds > 1 && std::env::var_os(UPDATE_VARIABLE).is_some_and(|value| value == "1") {
        eprintln!(
            "{UPDATE_VARIABLE}=1 writes the pins of one build and deletes the older pin files, so it does not go with --builds."
        );
        return ExitCode::from(2);
    }
    let images_root = this_repo().join(IMAGES_DIR);
    let client = Client::new();
    let mut masker = Masker::new(Masking::host(), io::stderr());
    let versions = if several {
        let mut newest = Vec::new();
        for target in &options.targets {
            match find_package(&client, &template, &mut masker, *target, None) {
                Ok(package) => newest.push(package),
                Err(err) => {
                    eprintln!("{target}: {err}");
                    return ExitCode::FAILURE;
                }
            }
        }
        let found = match discover(&client, &mut masker, &newest, options.builds) {
            Ok(found) => found,
            Err(err) => {
                eprintln!("Could not list the builds: {err}");
                return ExitCode::FAILURE;
            }
        };
        for (version, day) in &found {
            eprintln!("{version} is the newest build of {day}");
        }
        if found.len() < options.builds {
            eprintln!(
                "Found {} of {} builds in the {MAX_PROBES} versions up to {}.",
                found.len(),
                options.builds,
                newest[0].version
            );
        }
        if found.is_empty() {
            return ExitCode::FAILURE;
        }
        found.into_iter().map(|(version, _)| Some(version)).collect()
    } else {
        vec![pinned]
    };
    let (repo, test_args) = match options.mode {
        Mode::List => {
            for version in versions.iter().flatten() {
                println!("{version}");
            }
            return ExitCode::SUCCESS;
        }
        Mode::PrintEnv => {
            let (images, missing) = fetch_all(
                &client,
                &template,
                &mut masker,
                &images_root,
                &options.targets,
                versions[0].as_ref(),
            );
            for line in env_lines(Shell::host(), &images) {
                println!("{line}");
            }
            report_images(&mut io::stderr(), &images, &missing);
            return if missing.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        Mode::Test { repo, test_args } => (repo.unwrap_or_else(this_repo), test_args),
    };
    let mut results = Vec::new();
    for version in &versions {
        if let Some(version) = version.as_ref().filter(|_| several) {
            println!("\nBuild {version}");
        }
        let (images, missing) = fetch_all(
            &client,
            &template,
            &mut masker,
            &images_root,
            &options.targets,
            version.as_ref(),
        );
        let (passed, mut line) = if images.is_empty() {
            report_images(&mut io::stdout(), &images, &missing);
            let line = "No image was fetched, so no test ran.".to_owned();
            println!("{line}");
            (false, line)
        } else {
            match run_tests(&repo, &images, &test_args, several) {
                Ok(run) => {
                    let verdict = judge(run.summary, run.status.success());
                    report_images(&mut io::stdout(), &images, &missing);
                    let line = describe(verdict, &repo);
                    println!("{line}");
                    let fetched: Vec<Os> = images.iter().map(|image| image.target.os).collect();
                    for note in skipped_notes(&fetched, host_skips()) {
                        println!("{note}");
                    }
                    (run_succeeded(verdict, missing.len()), line)
                }
                Err(reason) => {
                    report_images(&mut io::stdout(), &images, &missing);
                    let line = format!("The loader tests did not run: {reason}.");
                    println!("{line}");
                    (false, line)
                }
            }
        };
        if !missing.is_empty() {
            let names: Vec<String> = missing.iter().map(|(target, _)| target.to_string()).collect();
            line.push_str(&format!(" Not fetched: {}.", names.join(", ")));
        }
        let label = version.as_ref().map(ToString::to_string).unwrap_or_default();
        results.push((label, passed, line));
    }
    if several {
        println!();
        for (label, passed, line) in &results {
            println!("{label} {}: {line}", if *passed { "passed" } else { "failed" });
        }
    }
    if results.iter().all(|(_, passed, _)| *passed) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn discover(
    client: &Client,
    masker: &mut Masker<impl Write>,
    newest: &[Package],
    count: usize,
) -> Result<Vec<(Version, String)>, ImageError> {
    let mut found: Vec<(Version, String)> = Vec::new();
    let mut next = newest.first().map(|package| package.version.clone());
    let mut probed = 0;
    while found.len() < count && probed < MAX_PROBES {
        let batch: Vec<Version> = std::iter::successors(next.take(), Version::previous)
            .take(PROBE_BATCH)
            .collect();
        let Some(last) = batch.last() else { break };
        next = last.previous();
        probed += batch.len();
        let mut urls = Vec::new();
        for version in &batch {
            let url = newest[0].at(version).map_err(ImageError::BadManifest)?.url;
            masker.mask(&url).map_err(ImageError::Mask)?;
            urls.push(url);
        }
        let days: Vec<Result<Option<String>, FetchError>> = std::thread::scope(|scope| {
            let probes: Vec<_> = urls.iter().map(|url| scope.spawn(|| client.published(url))).collect();
            probes
                .into_iter()
                .map(|probe| probe.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
                .collect()
        });
        'versions: for (version, day) in batch.into_iter().zip(days) {
            let Some(day) = day.map_err(ImageError::Probe)? else {
                continue;
            };
            if found.len() == count || found.last().is_some_and(|(_, newer)| *newer == day) {
                continue;
            }
            for other in &newest[1..] {
                let url = other.at(&version).map_err(ImageError::BadManifest)?.url;
                masker.mask(&url).map_err(ImageError::Mask)?;
                if client.published(&url).map_err(ImageError::Probe)?.is_none() {
                    continue 'versions;
                }
            }
            found.push((version, day));
        }
    }
    Ok(found)
}

fn fetch_all(
    client: &Client,
    template: &ManifestTemplate,
    masker: &mut Masker<impl Write>,
    root: &Path,
    targets: &[Target],
    version: Option<&Version>,
) -> (Vec<Image>, Vec<(Target, String)>) {
    let mut images = Vec::new();
    let mut missing = Vec::new();
    for target in targets {
        match fetch(client, template, masker, root, *target, version) {
            Ok(image) => images.push(image),
            Err(err) => {
                eprintln!("{target}: not fetched, {err}");
                missing.push((*target, err.to_string()));
            }
        }
    }
    (images, missing)
}

fn judge(summary: Option<Summary>, cargo_succeeded: bool) -> RunVerdict {
    match summary {
        None => RunVerdict::NoResults,
        Some(summary) if !cargo_succeeded => RunVerdict::Failed(summary),
        Some(summary) if summary.passed == 0 && summary.failed == 0 => RunVerdict::NothingRan(summary),
        Some(summary) if summary.failed == 0 => RunVerdict::Passed(summary),
        Some(summary) => RunVerdict::Failed(summary),
    }
}

fn run_succeeded(verdict: RunVerdict, missing: usize) -> bool {
    match verdict {
        RunVerdict::Passed(_) => missing == 0,
        RunVerdict::NoResults | RunVerdict::NothingRan(_) | RunVerdict::Failed(_) => false,
    }
}

fn describe(verdict: RunVerdict, repo: &Path) -> String {
    let counts = |summary: Summary| {
        format!(
            "{} passed, {} failed, {} ignored",
            summary.passed, summary.failed, summary.ignored
        )
    };
    match verdict {
        RunVerdict::NoResults => "The loader tests did not build or run, so nothing was checked.".to_owned(),
        RunVerdict::NothingRan(summary) => format!(
            "No test ran in {} ({}), so nothing was checked. Look at the filter.",
            repo.display(),
            counts(summary)
        ),
        RunVerdict::Failed(summary) | RunVerdict::Passed(summary) => {
            format!("Loader tests in {}: {}.", repo.display(), counts(summary))
        }
    }
}

const LINUX_SKIPS: &str = "proxy, patches::ctrl_q, patches::krisp, patches::messages, patches::typing, plugins::devtools and the crate-level tests";
const MACOS_SKIPS: &str = "bridge, components, plugins, proxy, api::gateway, api::notifications, api::recognition, api::rest, api::users, patches::ctrl_q, patches::declared, patches::gateway, patches::krisp, patches::messages, patches::relaunch, patches::typing and the crate-level tests";

fn host_skips() -> Option<&'static str> {
    if cfg!(target_os = "linux") {
        Some(LINUX_SKIPS)
    } else if cfg!(target_os = "macos") {
        Some(MACOS_SKIPS)
    } else {
        None
    }
}

fn skipped_notes(fetched: &[Os], host_skips: Option<&str>) -> Vec<String> {
    let mut notes: Vec<String> = DEFAULT_TARGETS
        .iter()
        .filter(|target| !fetched.contains(&target.os))
        .map(|target| {
            format!(
                "{} was not set, so the loader skipped the tests that read it. They count as passed but did not run.",
                target.os.test_variable()
            )
        })
        .collect();
    if let Some(modules) = host_skips {
        notes.push(format!(
            "This host does not build {modules}, so their tests did not run. A full run needs a Windows host."
        ));
    }
    notes
}

fn add_result(total: &mut Option<Summary>, line: &str) {
    if let Some(result) = parse_result_line(line) {
        let total = total.get_or_insert(Summary {
            passed: 0,
            failed: 0,
            ignored: 0,
        });
        total.passed += result.passed;
        total.failed += result.failed;
        total.ignored += result.ignored;
    }
}

fn parse_args(args: impl Iterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut print_env = false;
    let mut list = false;
    let mut builds = None;
    let mut repo = None;
    let mut targets: Vec<Target> = Vec::new();
    let mut test_args = Vec::new();
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--env") => print_env = true,
            Some("--list") => list = true,
            Some("--builds") => {
                if builds.is_some() {
                    return Err("--builds is given twice.".to_owned());
                }
                let count = args.next().ok_or("--builds needs a number.")?;
                let count = count.to_str().and_then(|count| count.parse::<usize>().ok());
                builds = Some(
                    count
                        .filter(|count| *count > 0)
                        .ok_or("--builds needs a number above 0.")?,
                );
            }
            Some("--repo") => {
                if repo.is_some() {
                    return Err("--repo is given twice.".to_owned());
                }
                repo = Some(PathBuf::from(args.next().ok_or("--repo needs a path.")?));
            }
            Some("--") => {
                test_args.extend(args.by_ref());
            }
            Some(option) if option.starts_with('-') => return Err(format!("Unknown option {option}.")),
            Some(text) => {
                let target = Target::parse(text)?;
                if let Some(other) = targets.iter().find(|other| other.os == target.os) {
                    return Err(format!(
                        "{other} and {target} both set {}, pick one per platform.",
                        target.os.test_variable()
                    ));
                }
                targets.push(target);
            }
            None => return Err(format!("{} is not valid text.", arg.to_string_lossy())),
        }
    }
    if targets.is_empty() {
        targets = DEFAULT_TARGETS.to_vec();
    }
    let builds = builds.unwrap_or(1);
    let mode = match (print_env, list) {
        (true, true) => return Err("--env and --list both only print, pick one.".to_owned()),
        (true, false) if repo.is_some() || !test_args.is_empty() || builds > 1 => {
            return Err("--env only fetches one build, it takes no --builds, no --repo and no test args.".to_owned());
        }
        (false, true) if repo.is_some() || !test_args.is_empty() => {
            return Err("--list only prints versions, it takes no --repo and no test args.".to_owned());
        }
        (true, false) => Mode::PrintEnv,
        (false, true) => Mode::List,
        (false, false) => Mode::Test { repo, test_args },
    };
    Ok(Some(Options { mode, targets, builds }))
}

fn tool_dir() -> PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR")
        .filter(|_| std::env::var("CARGO_PKG_NAME").as_deref() == Ok(env!("CARGO_PKG_NAME")))
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from)
}

fn this_repo() -> PathBuf {
    tool_dir().ancestors().nth(2).map_or_else(tool_dir, Path::to_path_buf)
}

fn manifest_address(
    template: &ManifestTemplate,
    masker: &mut Masker<impl Write>,
    target: Target,
) -> Result<String, ImageError> {
    let address = template.address(target);
    masker.mask(&address).map_err(ImageError::Mask)?;
    Ok(address)
}

fn read_package(
    answer: &[u8],
    template: &ManifestTemplate,
    target: Target,
    masker: &mut Masker<impl Write>,
    version: Option<&Version>,
) -> Result<Package, ImageError> {
    let package = match template.kind() {
        template::Kind::Targeted => parse_update(answer),
        template::Kind::PhoenixIndex => parse_phoenix_index(answer, target),
    }
    .map_err(ImageError::BadManifest)?;
    let package = match version {
        Some(version) => package.at(version).map_err(ImageError::BadManifest)?,
        None => package,
    };
    masker.mask(&package.url).map_err(ImageError::Mask)?;
    Ok(package)
}

fn find_package(
    client: &Client,
    template: &ManifestTemplate,
    masker: &mut Masker<impl Write>,
    target: Target,
    version: Option<&Version>,
) -> Result<Package, ImageError> {
    let address = manifest_address(template, masker, target)?;
    let answer = client.manifest(&address).map_err(ImageError::Manifest)?;
    read_package(&answer, template, target, masker, version)
}

fn fetch(
    client: &Client,
    template: &ManifestTemplate,
    masker: &mut Masker<impl Write>,
    root: &Path,
    target: Target,
    version: Option<&Version>,
) -> Result<Image, ImageError> {
    let package = find_package(client, template, masker, target, version)?;
    let version = package.version.to_string();
    let dir = root.join(target.to_string());
    fs::create_dir_all(&dir).map_err(PathError::at(&dir))?;
    let _lock = lock_target(&dir)?;
    let tree = dir.join(&version);
    let file = dir.join(format!("{version}.distro"));
    let candidates = target.os.binary_candidates();
    let binary = match cached(&tree, package.sha256, target.os)? {
        Cached::Ready(binary) => {
            eprintln!("{target}: {version} is already unpacked");
            remove_file_if_present(&file)?;
            binary
        }
        Cached::NoBinary => {
            remove_file_if_present(&file)?;
            return Err(ImageError::NoBinary { candidates });
        }
        Cached::NoMarker | Cached::OtherPackage => {
            if tree.exists() {
                eprintln!("{target}: {version} is not a finished install, fetching it again");
                remove_tree(&tree)?;
            }
            let integrity = match (package.size, package.sha256) {
                (Some(size), Some(sha256))
                    if download::file_matches(&file, size, sha256).map_err(ImageError::Package)? =>
                {
                    eprintln!("{target}: {version} is already downloaded");
                    download::DownloadInfo { size, sha256 }
                }
                _ => {
                    remove_file_if_present(&file)?;
                    if let Some(size) = package.size {
                        eprintln!("{target}: downloading {version} ({} MiB)", size.div_ceil(1 << 20));
                    } else {
                        eprintln!("{target}: downloading {version}");
                    }
                    client
                        .package(&package, &dir.join(format!("{version}.part")), &file)
                        .map_err(ImageError::Package)?
                }
            };
            if package.size.is_none() {
                eprintln!("{target}: downloaded {} bytes", integrity.size);
            }
            eprintln!("{target}: unpacking {version}");
            let reader = File::open(&file).map_err(PathError::at(&file))?;
            let tar = brotli_decompressor::Decompressor::new(BufReader::new(reader), 64 * 1024);
            let staging = dir.join(format!("{version}.unpacking"));
            let manifest = unpack::install(tar, &staging, &tree, integrity.sha256).map_err(ImageError::Unpack)?;
            eprintln!(
                "{target}: {version} has {} files, every file hash matches",
                manifest.files.len()
            );
            remove_file_if_present(&file)?;
            find_binary(&tree, target.os).ok_or(ImageError::NoBinary { candidates })?
        }
    };
    let binary = std::path::absolute(&binary).map_err(PathError::at(&binary))?;
    Ok(Image {
        target,
        version: package.version,
        binary,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Cached {
    NoMarker,
    OtherPackage,
    NoBinary,
    Ready(PathBuf),
}

fn cached(tree: &Path, sha256: Option<Sha256>, os: Os) -> Result<Cached, ImageError> {
    let path = tree.join(unpack::MARKER);
    let io_err = PathError::at(&path);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Cached::NoMarker),
        Err(err) => return Err(io_err(err).into()),
    };
    let mut marker = Vec::new();
    file.take(128).read_to_end(&mut marker).map_err(io_err)?;
    let marker = Sha256::parse_hex(String::from_utf8_lossy(&marker).trim());
    if marker.is_none() || sha256.is_some_and(|sha256| marker != Some(sha256)) {
        return Ok(Cached::OtherPackage);
    }
    Ok(find_binary(tree, os).map_or(Cached::NoBinary, Cached::Ready))
}

fn remove_tree(tree: &Path) -> Result<(), ImageError> {
    remove_file_if_present(&tree.join(unpack::MARKER))?;
    Ok(PathError::unless_missing(tree, fs::remove_dir_all(tree))?)
}

fn find_binary(tree: &Path, os: Os) -> Option<PathBuf> {
    os.binary_candidates()
        .iter()
        .map(|path| {
            let mut binary = tree.join(unpack::FILES_DIR);
            binary.extend(path.split('/'));
            binary
        })
        .find(|path| path.is_file())
}

fn remove_file_if_present(path: &Path) -> Result<(), ImageError> {
    Ok(PathError::unless_missing(path, fs::remove_file(path))?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NameCase {
    Exact,
    Ignored,
}

impl NameCase {
    fn host() -> NameCase {
        if cfg!(windows) {
            NameCase::Ignored
        } else {
            NameCase::Exact
        }
    }
}

fn is_test_variable(name: &str, case: NameCase) -> bool {
    match case {
        NameCase::Exact => name.starts_with(TEST_VARIABLE_PREFIX),
        NameCase::Ignored => name.to_ascii_uppercase().starts_with(TEST_VARIABLE_PREFIX),
    }
}

fn lock_target(dir: &Path) -> Result<File, ImageError> {
    let path = dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(PathError::at(&path))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(ImageError::Busy { dir: dir.to_path_buf() }),
        Err(TryLockError::Error(err)) => Err(PathError::at(&path)(err).into()),
    }
}

fn test_command(repo: &Path, images: &[Image], test_args: &[OsString], survey: bool) -> Command {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let mut command = Command::new(cargo);
    command
        .current_dir(repo)
        .args(["test", "-p", "kittycord-loader", "--", "--test-threads=1"])
        .args(test_args)
        .stdout(Stdio::piped());
    for (name, _) in std::env::vars_os() {
        if name
            .to_str()
            .is_some_and(|name| is_test_variable(name, NameCase::host()))
        {
            command.env_remove(name);
        }
    }
    command.env_remove(ENV_VAR);
    for image in images {
        command.env(image.target.os.test_variable(), &image.binary);
    }
    if survey {
        command.env(SURVEY_VARIABLE, "1");
    }
    command
}

fn run_tests(repo: &Path, images: &[Image], test_args: &[OsString], survey: bool) -> Result<TestRun, String> {
    let mut command = test_command(repo, images, test_args, survey);
    let mut child = command.spawn().map_err(|err| format!("could not start cargo: {err}"))?;
    let mut summary: Option<Summary> = None;
    let mut read_error = None;
    if let Some(stdout) = child.stdout.take() {
        let mut stdout = BufReader::new(stdout);
        let mut raw = Vec::new();
        loop {
            raw.clear();
            match stdout.read_until(b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {}
                Err(err) => {
                    read_error = Some(err);
                    break;
                }
            }
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end();
            println!("{line}");
            add_result(&mut summary, line);
        }
    }
    let status = child.wait().map_err(|err| format!("cargo did not finish: {err}"))?;
    if let Some(err) = read_error {
        return Err(format!("could not read the test output: {err}"));
    }
    Ok(TestRun { summary, status })
}

fn parse_result_line(line: &str) -> Option<Summary> {
    let rest = line.trim().strip_prefix("test result: ")?;
    let (_, counts) = rest.split_once(". ")?;
    let count = |label: &str| -> Option<u64> {
        counts
            .split("; ")
            .find_map(|part| part.strip_suffix(label)?.trim().parse().ok())
    };
    Some(Summary {
        passed: count(" passed")?,
        failed: count(" failed")?,
        ignored: count(" ignored")?,
    })
}

fn report_images(out: &mut impl Write, images: &[Image], missing: &[(Target, String)]) {
    let _ = writeln!(out);
    for image in images {
        let _ = writeln!(
            out,
            "{:<11} {}: {} was set to {}",
            image.target.to_string(),
            image.version,
            image.target.os.test_variable(),
            image.binary.display()
        );
    }
    for (target, reason) in missing {
        let _ = writeln!(out, "{:<11} not fetched, {reason}", target.to_string());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shell {
    PowerShell,
    Sh,
}

impl Shell {
    fn host() -> Shell {
        if cfg!(windows) { Shell::PowerShell } else { Shell::Sh }
    }
}

fn assignment(shell: Shell, name: &str, path: &Path) -> String {
    let path = path.display().to_string();
    match shell {
        Shell::PowerShell => {
            let mut quoted = String::with_capacity(path.len());
            for c in path.chars() {
                if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
                    quoted.push(c);
                }
                quoted.push(c);
            }
            format!("$env:{name} = '{quoted}'")
        }
        Shell::Sh => format!("export {name}='{}'", path.replace('\'', r"'\''")),
    }
}

fn env_lines(shell: Shell, images: &[Image]) -> Vec<String> {
    let mut lines: Vec<String> = images
        .iter()
        .map(|image| assignment(shell, image.target.os.test_variable(), &image.binary))
        .collect();
    lines.extend(
        DEFAULT_TARGETS
            .iter()
            .filter(|target| !images.iter().any(|image| image.target.os == target.os))
            .map(|target| unset(shell, target.os.test_variable())),
    );
    lines
}

fn unset(shell: Shell, name: &str) -> String {
    match shell {
        Shell::PowerShell => format!("Remove-Item Env:{name} -ErrorAction SilentlyContinue"),
        Shell::Sh => format!("unset {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use target::Arch;

    fn args(list: &[&str]) -> impl Iterator<Item = OsString> {
        list.iter().map(OsString::from).collect::<Vec<_>>().into_iter()
    }

    #[test]
    fn defaults_to_the_three_newest_images() {
        let options = parse_args(args(&[])).unwrap().unwrap();
        assert_eq!(
            options.mode,
            Mode::Test {
                repo: None,
                test_args: Vec::new()
            }
        );
        assert_eq!(options.targets, DEFAULT_TARGETS.to_vec());
    }

    #[test]
    fn reads_targets_repo_and_test_args() {
        let options = parse_args(args(&[
            "linux-arm64",
            "--repo",
            "../other",
            "--",
            "gpui",
            "--nocapture",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            options.targets,
            vec![Target {
                os: Os::Linux,
                arch: Arch::Arm64
            }]
        );
        assert_eq!(
            options.mode,
            Mode::Test {
                repo: Some(PathBuf::from("../other")),
                test_args: vec![OsString::from("gpui"), OsString::from("--nocapture")]
            }
        );
    }

    #[test]
    fn refuses_two_images_for_one_platform() {
        let err = parse_args(args(&["osx-arm64", "osx-x64"])).unwrap_err();
        assert_eq!(
            err,
            "osx-arm64 and osx-x64 both set KITTYCORD_TEST_MACHO, pick one per platform."
        );
    }

    #[test]
    fn refuses_test_args_in_env_mode() {
        assert!(parse_args(args(&["--env", "--", "gpui"])).is_err());
        assert_eq!(parse_args(args(&["--env"])).unwrap().unwrap().mode, Mode::PrintEnv);
    }

    #[test]
    fn reads_the_build_count_and_list_mode() {
        let options = parse_args(args(&["--list", "--builds", "4"])).unwrap().unwrap();
        assert_eq!((options.mode, options.builds), (Mode::List, 4));
        assert_eq!(parse_args(args(&[])).unwrap().unwrap().builds, 1);
        assert_eq!(
            parse_args(args(&["--builds", "0"])).unwrap_err(),
            "--builds needs a number above 0."
        );
        assert!(parse_args(args(&["--env", "--builds", "2"])).is_err());
        assert!(parse_args(args(&["--env", "--list"])).is_err());
        assert!(parse_args(args(&["--list", "--", "gpui"])).is_err());
    }

    #[test]
    fn refuses_a_second_repo() {
        assert_eq!(
            parse_args(args(&["--repo", "a", "--repo", "b"])).unwrap_err(),
            "--repo is given twice."
        );
    }

    #[test]
    fn the_host_picks_its_own_rules() {
        if cfg!(windows) {
            assert_eq!(NameCase::host(), NameCase::Ignored);
            assert_eq!(Shell::host(), Shell::PowerShell);
        } else {
            assert_eq!(NameCase::host(), NameCase::Exact);
            assert_eq!(Shell::host(), Shell::Sh);
        }
    }

    #[test]
    fn clears_inherited_test_variables_by_the_host_rules() {
        assert!(is_test_variable("KITTYCORD_TEST_PE", NameCase::Exact));
        assert!(!is_test_variable("kittycord_test_pe", NameCase::Exact));
        assert!(is_test_variable("kittycord_test_pe", NameCase::Ignored));
        assert!(is_test_variable("Kittycord_Test_Macho", NameCase::Ignored));
        assert!(!is_test_variable("KITTYCORD_IMAGES_MANIFEST_URL", NameCase::Ignored));
        assert!(!is_test_variable("MY_KITTYCORD_TEST_PE", NameCase::Ignored));
    }

    #[test]
    fn refuses_an_unknown_option() {
        assert_eq!(parse_args(args(&["--fast"])).unwrap_err(), "Unknown option --fast.");
    }

    #[test]
    fn reads_cargo_result_lines() {
        let summary = parse_result_line(
            "test result: FAILED. 180 passed; 41 failed; 4 ignored; 0 measured; 0 filtered out; finished in 9.10s",
        )
        .unwrap();
        assert_eq!((summary.passed, summary.failed, summary.ignored), (180, 41, 4));
        assert!(parse_result_line("test gpui::locate::tests::finds_root ... ok").is_none());
    }

    #[test]
    fn names_each_state_of_a_cached_tree() {
        let abc = Sha256::parse_hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad").unwrap();
        let other = Sha256::parse_hex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855").unwrap();
        let tree = std::env::temp_dir().join(format!("kittycord-images-cached-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tree);
        assert!(matches!(cached(&tree, Some(abc), Os::Linux), Ok(Cached::NoMarker)));
        let bin = tree.join("files").join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("DiscordDevelopment"), b"elf").unwrap();
        assert!(matches!(cached(&tree, Some(abc), Os::Linux), Ok(Cached::NoMarker)));
        fs::write(tree.join(unpack::MARKER), other.to_string()).unwrap();
        assert!(matches!(cached(&tree, Some(abc), Os::Linux), Ok(Cached::OtherPackage)));
        fs::write(tree.join(unpack::MARKER), [0xff, 0xfe, 0x20, 0x6e]).unwrap();
        assert!(matches!(cached(&tree, Some(abc), Os::Linux), Ok(Cached::OtherPackage)));
        fs::write(tree.join(unpack::MARKER), abc.to_string()).unwrap();
        assert!(
            matches!(cached(&tree, Some(abc), Os::Linux), Ok(Cached::Ready(path)) if path == bin.join("DiscordDevelopment"))
        );
        assert!(matches!(cached(&tree, Some(abc), Os::Windows), Ok(Cached::NoBinary)));
        fs::remove_file(bin.join("DiscordDevelopment")).unwrap();
        assert!(matches!(cached(&tree, Some(abc), Os::Linux), Ok(Cached::NoBinary)));
        fs::remove_file(tree.join(unpack::MARKER)).unwrap();
        fs::create_dir(tree.join(unpack::MARKER)).unwrap();
        assert!(matches!(cached(&tree, Some(abc), Os::Linux), Err(ImageError::Io(_))));
        assert!(tree.join("files").is_dir());
        fs::remove_dir_all(tree).unwrap();
    }

    #[test]
    fn removing_a_tree_takes_the_marker_first() {
        let tree = std::env::temp_dir().join(format!("kittycord-images-remove-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tree);
        fs::create_dir_all(tree.join("files")).unwrap();
        fs::write(tree.join(unpack::MARKER), b"x").unwrap();
        remove_tree(&tree).unwrap();
        assert!(!tree.exists());
        remove_tree(&tree).unwrap();
    }

    #[test]
    fn a_second_fetch_of_one_target_is_refused_while_the_first_runs() {
        let dir = std::env::temp_dir().join(format!("kittycord-images-lock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = lock_target(&dir).unwrap();
        let second = lock_target(&dir);
        assert!(
            matches!(&second, Err(ImageError::Busy { dir: busy }) if *busy == dir),
            "{second:?}"
        );
        drop(first);
        drop(lock_target(&dir).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_run_where_no_test_ran_is_a_failure() {
        let mut summary = None;
        add_result(
            &mut summary,
            "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 12 filtered out",
        );
        let verdict = judge(summary, true);
        assert_eq!(
            verdict,
            RunVerdict::NothingRan(Summary {
                passed: 0,
                failed: 0,
                ignored: 0
            })
        );
        assert!(!run_succeeded(verdict, 0));
        assert_eq!(
            describe(verdict, Path::new("repo")),
            "No test ran in repo (0 passed, 0 failed, 0 ignored), so nothing was checked. Look at the filter."
        );
    }

    #[test]
    fn a_failed_cargo_wins_over_a_run_where_nothing_ran() {
        let nothing = Summary {
            passed: 0,
            failed: 0,
            ignored: 0,
        };
        assert_eq!(judge(Some(nothing), false), RunVerdict::Failed(nothing));
    }

    #[test]
    fn names_the_platforms_whose_tests_the_loader_skipped() {
        assert_eq!(
            skipped_notes(&[Os::Windows], None),
            [
                "KITTYCORD_TEST_ELF was not set, so the loader skipped the tests that read it. They count as passed but did not run.",
                "KITTYCORD_TEST_MACHO was not set, so the loader skipped the tests that read it. They count as passed but did not run.",
            ]
        );
        assert_eq!(
            skipped_notes(&[Os::Windows, Os::Linux, Os::Macos], Some("bridge")),
            ["This host does not build bridge, so their tests did not run. A full run needs a Windows host."]
        );
        assert!(skipped_notes(&[Os::Macos, Os::Linux, Os::Windows], None).is_empty());
    }

    #[test]
    fn a_run_without_result_lines_is_a_failure() {
        assert_eq!(judge(None, false), RunVerdict::NoResults);
        assert!(!run_succeeded(RunVerdict::NoResults, 0));
    }

    #[test]
    fn a_failing_test_or_cargo_fails_the_run() {
        let ran = Summary {
            passed: 3,
            failed: 0,
            ignored: 1,
        };
        assert_eq!(judge(Some(ran), false), RunVerdict::Failed(ran));
        let failed = Summary { failed: 2, ..ran };
        assert_eq!(judge(Some(failed), true), RunVerdict::Failed(failed));
        assert!(!run_succeeded(RunVerdict::Failed(failed), 0));
    }

    #[test]
    fn a_passing_run_succeeds_only_with_every_image() {
        let ran = Summary {
            passed: 3,
            failed: 0,
            ignored: 1,
        };
        assert_eq!(judge(Some(ran), true), RunVerdict::Passed(ran));
        assert!(run_succeeded(RunVerdict::Passed(ran), 0));
        assert!(!run_succeeded(RunVerdict::Passed(ran), 1));
    }

    #[test]
    fn quotes_the_path_for_powershell() {
        let path = Path::new("C:/work/it's \u{2018}a\u{2019} \u{201A}b\u{201B}/Discord Development");
        assert_eq!(
            assignment(Shell::PowerShell, "KITTYCORD_TEST_MACHO", path),
            "$env:KITTYCORD_TEST_MACHO = 'C:/work/it''s \u{2018}\u{2018}a\u{2019}\u{2019} \u{201A}\u{201A}b\u{201B}\u{201B}/Discord Development'"
        );
    }

    #[test]
    fn quotes_the_path_for_sh() {
        let path = Path::new("/work/it's \u{2018}a\u{2019}/Discord Development");
        assert_eq!(
            assignment(Shell::Sh, "KITTYCORD_TEST_MACHO", path),
            "export KITTYCORD_TEST_MACHO='/work/it'\\''s \u{2018}a\u{2019}/Discord Development'"
        );
    }

    #[test]
    fn env_mode_unsets_every_variable_it_did_not_set() {
        let image = Image {
            target: Target {
                os: Os::Windows,
                arch: Arch::X64,
            },
            version: manifest::parse_update(
                br#"{"full":{"host_version":[2,0,7],"package_sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","package_size":1,"url":"https://example.invalid/p"}}"#,
            )
            .unwrap()
            .version,
            binary: PathBuf::from("/images/DiscordDevelopment.exe"),
        };
        assert_eq!(
            env_lines(Shell::Sh, &[image]),
            [
                "export KITTYCORD_TEST_PE='/images/DiscordDevelopment.exe'",
                "unset KITTYCORD_TEST_ELF",
                "unset KITTYCORD_TEST_MACHO",
            ]
        );
        assert_eq!(
            env_lines(Shell::PowerShell, &[]),
            [
                "Remove-Item Env:KITTYCORD_TEST_PE -ErrorAction SilentlyContinue",
                "Remove-Item Env:KITTYCORD_TEST_ELF -ErrorAction SilentlyContinue",
                "Remove-Item Env:KITTYCORD_TEST_MACHO -ErrorAction SilentlyContinue",
            ]
        );
    }

    #[test]
    fn the_loader_tests_do_not_get_the_manifest_address() {
        let image = Image {
            target: Target {
                os: Os::Linux,
                arch: Arch::X64,
            },
            version: read_package(
                answer("https://packages.invalid/full.distro").as_bytes(),
                &mask_template(),
                Target {
                    os: Os::Linux,
                    arch: crate::target::Arch::X64,
                },
                &mut Masker::new(Masking::Off, Vec::new()),
                None,
            )
            .unwrap()
            .version,
            binary: PathBuf::from("/images/discord-phoenix"),
        };
        let command = test_command(Path::new("repo"), &[image], &[], true);
        let envs: Vec<(&std::ffi::OsStr, Option<&std::ffi::OsStr>)> = command.get_envs().collect();
        assert!(
            envs.contains(&("KITTYCORD_IMAGES_MANIFEST_URL".as_ref(), None)),
            "{envs:?}"
        );
        assert!(
            envs.contains(&("KITTYCORD_TEST_ELF".as_ref(), Some("/images/discord-phoenix".as_ref()))),
            "{envs:?}"
        );
        assert!(
            envs.contains(&("KITTYCORD_SURVEY_PINS".as_ref(), Some("1".as_ref()))),
            "{envs:?}"
        );
    }

    #[test]
    fn unsets_a_variable_for_each_shell() {
        assert_eq!(
            unset(Shell::PowerShell, "KITTYCORD_TEST_ELF"),
            "Remove-Item Env:KITTYCORD_TEST_ELF -ErrorAction SilentlyContinue"
        );
        assert_eq!(unset(Shell::Sh, "KITTYCORD_TEST_ELF"), "unset KITTYCORD_TEST_ELF");
    }
    const MASK_TEMPLATE: &str = "https://example.invalid/{channel}/{platform}-{arch}.json";

    fn mask_template() -> ManifestTemplate {
        ManifestTemplate::load(Path::new("no-such-file"), Some(OsString::from(MASK_TEMPLATE))).unwrap()
    }

    fn answer(url: &str) -> String {
        format!(
            r#"{{"full":{{"host_version":[2,0,7],"package_sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","package_size":1,"url":"{url}"}}}}"#
        )
    }

    fn mask_every_default_target(masking: Masking) -> (Vec<String>, Vec<String>, String) {
        let template = mask_template();
        let mut masker = Masker::new(masking, Vec::new());
        let mut addresses = Vec::new();
        let mut packages = Vec::new();
        for target in DEFAULT_TARGETS {
            addresses.push(manifest_address(&template, &mut masker, target).unwrap());
            let url = format!("https://packages.invalid/{target}/full.distro");
            packages.push(
                read_package(answer(&url).as_bytes(), &template, target, &mut masker, None)
                    .unwrap()
                    .url,
            );
        }
        (addresses, packages, String::from_utf8(masker.into_inner()).unwrap())
    }

    #[test]
    fn under_actions_every_address_is_masked_before_it_is_used() {
        let (addresses, packages, written) = mask_every_default_target(Masking::Runner);
        assert_eq!(
            addresses,
            [
                "https://example.invalid/canary/win-x64.json",
                "https://example.invalid/canary/linux-x64.json",
                "https://example.invalid/canary/osx-arm64.json",
            ]
        );
        assert_eq!(
            packages,
            [
                "https://packages.invalid/win-x64/full.distro",
                "https://packages.invalid/linux-x64/full.distro",
                "https://packages.invalid/osx-arm64/full.distro",
            ]
        );
        assert_eq!(
            written,
            "::add-mask::https://example.invalid/canary/win-x64.json\n\
             ::add-mask::https://packages.invalid/win-x64/full.distro\n\
             ::add-mask::https://example.invalid/canary/linux-x64.json\n\
             ::add-mask::https://packages.invalid/linux-x64/full.distro\n\
             ::add-mask::https://example.invalid/canary/osx-arm64.json\n\
             ::add-mask::https://packages.invalid/osx-arm64/full.distro\n"
        );
    }

    #[test]
    fn outside_actions_nothing_is_written() {
        let (addresses, packages, written) = mask_every_default_target(Masking::Off);
        assert_eq!(addresses.len(), 3);
        assert_eq!(packages.len(), 3);
        assert_eq!(written, "");
    }

    #[test]
    fn a_refused_manifest_answer_masks_nothing() {
        let mut masker = Masker::new(Masking::Runner, Vec::new());
        let template = mask_template();
        let target = DEFAULT_TARGETS[0];
        let err = read_package(
            answer("http://packages.invalid/full.distro").as_bytes(),
            &template,
            target,
            &mut masker,
            None,
        )
        .unwrap_err();
        assert!(
            matches!(err, ImageError::BadManifest(ManifestError::NotHttps)),
            "{err:?}"
        );
        assert!(read_package(b"{}", &template, target, &mut masker, None).is_err());
        assert!(masker.into_inner().is_empty());
    }

    #[test]
    fn an_address_that_cannot_be_masked_is_not_used() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut masker = Masker::new(Masking::Runner, Closed);
        let target = DEFAULT_TARGETS[0];
        let err = manifest_address(&mask_template(), &mut masker, target).unwrap_err();
        assert!(matches!(err, ImageError::Mask(_)), "{err:?}");
        assert!(!err.to_string().contains("example.invalid"), "{err}");
        let err = read_package(
            answer("https://packages.invalid/full.distro").as_bytes(),
            &mask_template(),
            target,
            &mut masker,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, ImageError::Mask(_)), "{err:?}");
    }
}
