//! Plugin repositories the user adds beside the official catalog.
//!
//! A repository is an https URL to a JSON array of plugins, shaped like the
//! site's `plugins/index.json` or the `external.json` a GitHub release carries
//! (`web/tools/bundle-plugins.ts`). Each entry has a `name` and may have a
//! `description`, `warning`, `platform`, `format`, a `url` (absolute, or
//! relative to the index, else `<name>.js` or `<name>.wasm` beside it) and a
//! `sha256` the download must match. `owner/repo` stands for that GitHub
//! repo's latest release `external.json`.
//!
//! `repos.json` in Sunbird's home lists the repositories, and
//! `plugin-sources.json` the repository each installed plugin came from, so
//! its updates come from there and never from the official site.

use std::{
   collections::BTreeMap,
   io::{
      self,
      ErrorKind,
   },
   path::{
      Path,
      PathBuf,
   },
   sync::{
      Mutex,
      MutexGuard,
      PoisonError,
   },
   thread,
};

use sha2::Digest;

use crate::{
   atomic_file,
   update::{
      Format,
      Listed,
   },
};

/// Indexes list a few dozen plugins, so anything far larger is a wrong URL.
const INDEX_LIMIT: usize = 1 << 20;
const LIST_FILE: &str = "repos.json";
const SOURCES_FILE: &str = "plugin-sources.json";

#[derive(Debug, flub::Error)]
pub enum RepoError {
   #[error("{0}: give an https:// link to a plugin index, or a GitHub owner/repo")]
   Address(String),
   #[error("{0} is already added")]
   Duplicate(String),
   /// The index did not download or parse, which the message says with its
   /// URL.
   #[error("{0}")]
   Fetch(String),
   #[error("{0} lists no plugins Kittycord can install")]
   Empty(String),
   #[error("the runtime has not started")]
   NotStarted,
   #[error("{path}: {source}")]
   Io {
      path:   PathBuf,
      #[source]
      source: io::Error,
   },
}

/// Where a repository serves a plugin, and the SHA-256 it must have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
   pub url:    String,
   /// Lowercase hex.
   pub sha256: Option<String>,
}

/// What the last fetch of a repository's index found.
#[derive(Clone)]
pub enum Fetch {
   Unfetched,
   Loading,
   Loaded(Vec<Listed>),
   Failed(String),
}

#[derive(Clone)]
pub struct Repo {
   /// The index's URL, as `repos.json` keeps it.
   pub url:   String,
   pub state: Fetch,
}

impl Repo {
   /// `owner/repo` for a GitHub release index, else the URL.
   #[must_use]
   pub fn label(&self) -> String {
      label(&self.url)
   }
}

/// One plugin as an index lists it.
#[derive(serde::Deserialize)]
struct Entry {
   name:        String,
   #[serde(default)]
   description: String,
   #[serde(default)]
   warning:     Option<String>,
   #[serde(default)]
   platform:    crate::PluginPlatform,
   #[serde(default)]
   format:      Option<Format>,
   #[serde(default)]
   url:         Option<String>,
   #[serde(default)]
   sha256:      Option<String>,
}

impl Entry {
   /// The entry as the catalog lists it, its download resolved against
   /// `index`.
   fn resolve(self, index: &str) -> Result<Listed, String> {
      if !plugin_name(&self.name) {
         return Err(format!("{:?} is not a plugin name", self.name));
      }
      let format = self.format.unwrap_or_else(|| {
         if self.url.as_deref().is_some_and(names_wasm) {
            Format::Wasm
         } else {
            Format::Js
         }
      });
      let url = match &self.url {
         Some(url) => crate::fetch::resolve(index, url.trim()),
         None => crate::fetch::resolve(index, &format!("{}.{}", self.name, format.extension())),
      };
      if !url.starts_with("https://") {
         return Err(format!("{}: {url} is not an https:// link", self.name));
      }
      let sha256 = self
         .sha256
         .map(|hash| {
            let hash = hash.trim().to_ascii_lowercase();
            if hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
               Ok(hash)
            } else {
               Err(format!("{}: {hash:?} is not a SHA-256", self.name))
            }
         })
         .transpose()?;
      Ok(Listed {
         name: self.name,
         description: self.description,
         warning: self.warning.filter(|warning| !warning.is_empty()),
         platform: self.platform,
         format,
         repo: Some(index.to_owned()),
         download: Some(Download { url, sha256 }),
      })
   }
}

/// Whether `name` is safe as a file stem under `plugins/`.
pub(crate) fn plugin_name(name: &str) -> bool {
   (1..=64).contains(&name.len())
      && name
         .bytes()
         .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn names_wasm(url: &str) -> bool {
   url.split(['?', '#'])
      .next()
      .unwrap_or_default()
      .to_ascii_lowercase()
      .ends_with(".wasm")
}

/// A GitHub owner or repository name.
fn github_name(part: &str) -> bool {
   !part.is_empty()
      && part != "."
      && part != ".."
      && part
         .bytes()
         .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// The latest release's `external.json`, which `bundle-plugins.ts` reads for
/// `{ "repo": "owner/repo" }` too.
fn release_index(owner: &str, repo: &str) -> String {
   format!("https://github.com/{owner}/{repo}/releases/latest/download/external.json")
}

/// The index URL `input` names: an https URL, `owner/repo`, or a GitHub repo
/// page, both of which stand for its latest release's `external.json`.
pub fn index_url(input: &str) -> Result<String, RepoError> {
   let input = input.trim();
   let bad = || RepoError::Address(input.to_owned());
   if input.is_empty() || input.chars().any(char::is_whitespace) {
      return Err(bad());
   }
   if let Some(rest) = input.strip_prefix("https://") {
      let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
      if host.is_empty() {
         return Err(bad());
      }
      let path = path.split(['?', '#']).next().unwrap_or_default();
      let segments = path
         .split('/')
         .filter(|segment| !segment.is_empty())
         .collect::<Vec<_>>();
      if host.eq_ignore_ascii_case("github.com")
         && let [owner, repo] = segments.as_slice()
         && github_name(owner)
         && github_name(repo)
      {
         return Ok(release_index(owner, repo.trim_end_matches(".git")));
      }
      return Ok(input.to_owned());
   }
   match input.split_once('/') {
      Some((owner, repo)) if github_name(owner) && github_name(repo) => {
         Ok(release_index(owner, repo))
      },
      _ => Err(bad()),
   }
}

/// `owner/repo` for a GitHub release index, else `url`.
#[must_use]
pub fn label(url: &str) -> String {
   url.strip_prefix("https://github.com/")
      .and_then(|rest| rest.strip_suffix("/releases/latest/download/external.json"))
      .filter(|repo| repo.split('/').count() == 2)
      .unwrap_or(url)
      .to_owned()
}

/// The plugins index `index` lists. An entry that names no safe plugin or
/// download is left out, and the rest still load.
pub fn parse_index(index: &str, body: &[u8]) -> Result<Vec<Listed>, String> {
   if body.len() > INDEX_LIMIT {
      return Err(format!("the index is over {} KiB", INDEX_LIMIT >> 10));
   }
   let entries = serde_json::from_slice::<Vec<Entry>>(body)
      .map_err(|err| format!("not a plugin index: {err}"))?;
   let mut listed = Vec::<Listed>::new();
   for entry in entries {
      match entry.resolve(index) {
         Ok(item) if listed.iter().any(|other| other.name == item.name) => {
            log::info!("plugin repo {index}: {} is listed twice", item.name);
         },
         Ok(item) => listed.push(item),
         Err(err) => log::info!("plugin repo {index}: {err}"),
      }
   }
   Ok(listed)
}

fn fetch_index(url: &str) -> Result<Vec<Listed>, String> {
   let body = crate::fetch::get(url).map_err(|err| err.to_string())?;
   parse_index(url, &body)
}

fn home_file(name: &str) -> Option<PathBuf> {
   crate::state().map(|state| state.home.join(name))
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> RepoError + '_ {
   move |source| {
      RepoError::Io {
         path: path.to_owned(),
         source,
      }
   }
}

/// A JSON file in Sunbird's home, or `T`'s default when it is missing or
/// does not parse.
fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
   match std::fs::read(path) {
      Ok(bytes) => {
         serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            log::warn!("{}: {err}", path.display());
            T::default()
         })
      },
      Err(err) if err.kind() == ErrorKind::NotFound => T::default(),
      Err(err) => {
         log::warn!("{}: {err}", path.display());
         T::default()
      },
   }
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<(), RepoError> {
   let bytes = serde_json::to_vec_pretty(value)
      .map_err(|err| io_error(path)(io::Error::new(ErrorKind::InvalidData, err)))?;
   atomic_file::write_if_changed(path, &bytes).map_err(io_error(path))
}

/// The repositories `path` lists, without any that are not https.
fn read_list(path: &Path) -> Vec<String> {
   let mut urls = read_json::<Vec<String>>(path);
   urls.retain(|url| url.starts_with("https://"));
   urls.dedup();
   urls
}

/// The user's repositories, read from `repos.json` once the runtime started.
static REPOS: Mutex<Option<Vec<Repo>>> = Mutex::new(None);

fn with_repos<T>(f: impl FnOnce(&mut Vec<Repo>) -> T) -> T {
   let mut guard = REPOS.lock().unwrap_or_else(PoisonError::into_inner);
   if guard.is_none()
      && let Some(path) = home_file(LIST_FILE)
   {
      *guard = Some(
         read_list(&path)
            .into_iter()
            .map(|url| {
               Repo {
                  url,
                  state: Fetch::Unfetched,
               }
            })
            .collect(),
      );
   }
   match guard.as_mut() {
      Some(repos) => f(repos),
      None => f(&mut Vec::new()),
   }
}

/// The user's repositories and what each last fetch found.
#[must_use]
pub fn list() -> Vec<Repo> {
   with_repos(|repos| repos.clone())
}

/// Adds the repository `input` names once its index loads and lists a
/// plugin, so a wrong address is never saved. It downloads the index, so
/// call it off Discord's UI thread. Returns its index URL.
pub fn add(input: &str) -> Result<String, RepoError> {
   let url = index_url(input)?;
   let path = home_file(LIST_FILE).ok_or(RepoError::NotStarted)?;
   let added = |repos: &[Repo]| repos.iter().any(|repo| repo.url == url);
   if with_repos(|repos| added(repos)) {
      return Err(RepoError::Duplicate(label(&url)));
   }
   let listed = fetch_index(&url).map_err(RepoError::Fetch)?;
   if listed.is_empty() {
      return Err(RepoError::Empty(label(&url)));
   }
   with_repos(|repos| {
      // Another add of the same address may have finished while this one
      // downloaded.
      if added(repos) {
         return Err(RepoError::Duplicate(label(&url)));
      }
      let mut urls = repos
         .iter()
         .map(|repo| repo.url.clone())
         .collect::<Vec<_>>();
      urls.push(url.clone());
      write_json(&path, &urls)?;
      repos.push(Repo {
         url:   url.clone(),
         state: Fetch::Loaded(listed),
      });
      Ok(())
   })?;
   log::info!("added plugin repo {url}");
   crate::refresh_settings();
   Ok(url)
}

/// Removes repository `url`. Plugins installed from it stay, without updates.
pub fn remove(url: &str) -> Result<(), RepoError> {
   let path = home_file(LIST_FILE).ok_or(RepoError::NotStarted)?;
   with_repos(|repos| {
      let urls = repos
         .iter()
         .map(|repo| repo.url.clone())
         .filter(|other| other != url)
         .collect::<Vec<_>>();
      write_json(&path, &urls)?;
      repos.retain(|repo| repo.url != url);
      Ok::<_, RepoError>(())
   })?;
   log::info!("removed plugin repo {url}");
   crate::refresh_settings();
   Ok(())
}

/// Fetches repository `url`'s index in the background.
fn fetch(url: &str) {
   let set = |url: &str, state: Fetch| {
      with_repos(|repos| {
         if let Some(repo) = repos.iter_mut().find(|repo| repo.url == url) {
            repo.state = state;
         }
      });
      crate::refresh_settings();
   };
   set(url, Fetch::Loading);
   let url = url.to_owned();
   thread::spawn(move || {
      let state = match fetch_index(&url) {
         Ok(listed) => Fetch::Loaded(listed),
         Err(err) => {
            log::info!("plugin repo {url}: {err}");
            Fetch::Failed(err)
         },
      };
      set(&url, state);
   });
}

/// Fetches every repository not fetched yet, or with `again` every one not
/// on its way.
pub fn fetch_all(again: bool) {
   let due = with_repos(|repos| {
      repos
         .iter()
         .filter(|repo| {
            match repo.state {
               Fetch::Unfetched => true,
               Fetch::Loading => false,
               Fetch::Loaded(_) | Fetch::Failed(_) => again,
            }
         })
         .map(|repo| repo.url.clone())
         .collect::<Vec<_>>()
   });
   for url in due {
      fetch(&url);
   }
}

/// Plugin `name` as repository `repo` last listed it.
#[must_use]
pub fn find(repo: &str, name: &str) -> Option<Listed> {
   with_repos(|repos| {
      repos
         .iter()
         .find(|other| other.url == repo)
         .and_then(|repo| {
            match &repo.state {
               Fetch::Loaded(listed) => listed.iter().find(|item| item.name == name).cloned(),
               Fetch::Unfetched | Fetch::Loading | Fetch::Failed(_) => None,
            }
         })
   })
}

/// Each plugin installed from a repository, with that repository's index.
pub type Sources = BTreeMap<String, String>;

/// Read from `plugin-sources.json` once the runtime started.
static SOURCES: Mutex<Option<Sources>> = Mutex::new(None);

fn sources_lock() -> Option<(MutexGuard<'static, Option<Sources>>, PathBuf)> {
   let path = home_file(SOURCES_FILE)?;
   let mut guard = SOURCES.lock().unwrap_or_else(PoisonError::into_inner);
   if guard.is_none() {
      *guard = Some(read_json(&path));
   }
   Some((guard, path))
}

/// The repository each plugin installed from one came from.
#[must_use]
pub fn sources() -> Sources {
   sources_lock()
      .and_then(|(guard, _)| guard.clone())
      .unwrap_or_default()
}

/// Records that plugin `name` came from `repo`, or from no repository.
pub(crate) fn record(name: &str, repo: Option<&str>) {
   let Some((mut guard, path)) = sources_lock() else {
      return;
   };
   let Some(sources) = guard.as_mut() else {
      return;
   };
   let changed = match repo {
      Some(repo) => sources.insert(name.to_owned(), repo.to_owned()).as_deref() != Some(repo),
      None => sources.remove(name).is_some(),
   };
   if changed && let Err(err) = write_json(&path, &*sources) {
      log::error!("recording where {name} came from: {err}");
   }
}

#[must_use]
pub fn sha256(bytes: &[u8]) -> String {
   crate::hex(&sha2::Sha256::digest(bytes))
}

/// Downloads `download` and checks it against its SHA-256, when known.
pub fn fetch_verified(download: &Download) -> Result<Vec<u8>, crate::Error> {
   let bytes = crate::fetch::get(&download.url)?;
   if let Some(expected) = &download.sha256 {
      let actual = sha256(&bytes);
      if actual != *expected {
         return Err(crate::Error::HashMismatch {
            url: download.url.clone(),
            expected: expected.clone(),
            actual,
         });
      }
   }
   Ok(bytes)
}

/// Installs plugin `name` from repository `repo` through the same checks as
/// any other install, and remembers the repository for its updates.
pub fn install(
   repo: &str,
   name: &str,
   download: &Download,
) -> Result<crate::installer::Installed, crate::Error> {
   let bytes = fetch_verified(download)?;
   crate::add(name.to_owned(), bytes, &download.url, Some(repo))
}

/// A newer copy of a plugin installed from a repository.
pub(crate) struct Newer {
   pub name:     String,
   /// With the SHA-256 of what this check downloaded, so the update installs
   /// those bytes or nothing.
   pub download: Download,
   pub crc:      u32,
   pub wasm:     bool,
}

/// What the repositories in `installed` (plugin, repository) list newer than
/// the running copies. A repository the user removed, or that does not
/// answer, offers nothing.
pub(crate) fn updates(installed: &[(String, String)]) -> Vec<Newer> {
   let added = with_repos(|repos| {
      repos
         .iter()
         .map(|repo| repo.url.clone())
         .collect::<Vec<_>>()
   });
   let mut by_repo = BTreeMap::<&str, Vec<&str>>::new();
   for (name, repo) in installed {
      if added.contains(repo) {
         by_repo.entry(repo).or_default().push(name);
      }
   }
   let mut newer = Vec::new();
   for (repo, names) in by_repo {
      let listed = match fetch_index(repo) {
         Ok(listed) => listed,
         Err(err) => {
            log::info!("update check: plugin repo {repo}: {err}");
            continue;
         },
      };
      for name in names {
         let Some(download) = listed
            .iter()
            .find(|item| item.name == name)
            .and_then(|item| item.download.clone())
         else {
            continue;
         };
         if download.sha256.is_some() && download.sha256 == crate::code_sha256(name) {
            continue;
         }
         let bytes = match fetch_verified(&download) {
            Ok(bytes) => bytes,
            Err(err) => {
               log::info!("update check: {name} from {repo}: {err}");
               continue;
            },
         };
         let crc = crc32fast::hash(&bytes);
         if crate::code_crc(name).is_none_or(|running| running == crc) {
            continue;
         }
         let listed = if bytes.starts_with(crate::WASM_MAGIC) {
            crate::wasm::version_of(&bytes)
         } else {
            std::str::from_utf8(&bytes)
               .ok()
               .and_then(|source| crate::Header::from(source).version)
         };
         let running = crate::plugins()
            .into_iter()
            .find(|plugin| plugin.name == name)
            .and_then(|plugin| plugin.header.version);
         if let (Some(listed), Some(running)) = (listed, running)
            && crate::update::newer_version(&listed, &running) == Some(false)
         {
            continue;
         }
         newer.push(Newer {
            name: name.to_owned(),
            download: Download {
               url:    download.url,
               sha256: Some(sha256(&bytes)),
            },
            crc,
            wasm: bytes.starts_with(crate::WASM_MAGIC),
         });
      }
   }
   newer
}

#[cfg(test)]
mod tests {
   use super::*;

   const INDEX: &str = "https://example.com/sunbird/index.json";

   #[test]
   fn reads_addresses() {
      assert_eq!(
         index_url(" someone/plugins ").unwrap(),
         "https://github.com/someone/plugins/releases/latest/download/external.json"
      );
      assert_eq!(
         index_url("https://github.com/someone/plugins.git").unwrap(),
         "https://github.com/someone/plugins/releases/latest/download/external.json"
      );
      assert_eq!(index_url(INDEX).unwrap(), INDEX);
      for bad in [
         "",
         "http://example.com/index.json",
         "someone",
         "some one/plugins",
         "../plugins",
         "a/b/c",
         "https://",
      ] {
         assert!(index_url(bad).is_err(), "{bad}");
      }
      assert_eq!(
         label("https://github.com/someone/plugins/releases/latest/download/external.json"),
         "someone/plugins"
      );
      assert_eq!(label(INDEX), INDEX);
   }

   #[test]
   fn reads_site_and_release_indexes() {
      let site = br#"[
         {"name": "translate", "description": "Translates", "warning": ""},
         {"name": "shader", "description": "Shades", "format": "wasm",
          "platform": ["linux-x86_64"]}
      ]"#;
      let listed = parse_index(INDEX, site).unwrap();
      assert_eq!(listed.len(), 2);
      assert_eq!(listed[0].warning, None);
      assert_eq!(listed[0].repo.as_deref(), Some(INDEX));
      assert_eq!(
         listed[0].download,
         Some(Download {
            url:    "https://example.com/sunbird/translate.js".to_owned(),
            sha256: None,
         })
      );
      assert_eq!(
         listed[1].download.as_ref().unwrap().url,
         "https://example.com/sunbird/shader.wasm"
      );

      let hash = "AB".repeat(32);
      let release = format!(
         r#"[{{"name": "pin-dms", "url": "dist/pin.wasm?raw=1", "sha256": "{hash}"}},
            {{"name": "abs", "url": "https://cdn.example.org/abs.js"}}]"#
      );
      let listed = parse_index(INDEX, release.as_bytes()).unwrap();
      assert!(listed[0].format == Format::Wasm);
      assert_eq!(
         listed[0].download,
         Some(Download {
            url:    "https://example.com/sunbird/dist/pin.wasm?raw=1".to_owned(),
            sha256: Some(hash.to_ascii_lowercase()),
         })
      );
      assert_eq!(
         listed[1].download.as_ref().unwrap().url,
         "https://cdn.example.org/abs.js"
      );
   }

   #[test]
   fn leaves_out_unsafe_entries() {
      let body = br#"[
         {"name": "../escape"},
         {"name": "plain-http", "url": "http://example.com/a.js"},
         {"name": "bad-hash", "sha256": "1234"},
         {"name": "good"},
         {"name": "good", "url": "other.js"}
      ]"#;
      let listed = parse_index(INDEX, body).unwrap();
      assert_eq!(
         listed
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>(),
         ["good"]
      );
      assert!(parse_index(INDEX, b"{\"plugins\": []}").is_err());
      assert!(parse_index(INDEX, b"<html>").is_err());
      let huge = format!("[{}]", " ".repeat(INDEX_LIMIT));
      assert!(parse_index(INDEX, huge.as_bytes()).is_err());
   }

   #[test]
   fn keeps_lists_and_sources_on_disk() {
      let dir = std::env::temp_dir().join(format!(
         "sunbird-repos-{}-{}",
         std::process::id(),
         std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
      ));
      std::fs::create_dir_all(&dir).unwrap();
      let list = dir.join(LIST_FILE);
      assert_eq!(read_list(&list), Vec::<String>::new());
      write_json(&list, &[INDEX, "http://example.com/old.json"]).unwrap();
      assert_eq!(read_list(&list), [INDEX]);
      std::fs::write(&list, b"not json").unwrap();
      assert_eq!(read_list(&list), Vec::<String>::new());

      let sources = dir.join(SOURCES_FILE);
      let mut map = BTreeMap::new();
      map.insert("pin-dms".to_owned(), INDEX.to_owned());
      write_json(&sources, &map).unwrap();
      assert_eq!(read_json::<Sources>(&sources), map);
      std::fs::remove_dir_all(dir).unwrap();
   }

   #[test]
   fn checks_downloads_against_their_hash() {
      assert_eq!(
         sha256(b"abc"),
         "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
      );
   }
}
