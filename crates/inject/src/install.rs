//! Installs Discord Phoenix into the official installer's folder when the
//! launcher finds none, or with `--install-discord`. Discord publishes no
//! Phoenix setup newer than the one build each embeds, but its updater CDN
//! serves every build's package: the one the channel's `discord.json` pins,
//! and the newest on each of Discord's channels. The package comes in ranges,
//! is checked against its size and SHA-256, and is unpacked beside `app`,
//! which it then replaces in one rename, so a failed or canceled install
//! leaves nothing half-written.

use std::{
   fs::{
      self,
      File,
   },
   io::{
      self,
      BufWriter,
      Read,
      Write as _,
   },
   path::{
      Path,
      PathBuf,
   },
   sync::{
      Mutex,
      PoisonError,
      atomic::{
         AtomicBool,
         AtomicU32,
         Ordering,
      },
   },
   thread,
   time::Duration,
};

use misstep::ResultExt as _;
use sha2::{
   Digest as _,
   Sha256,
};

use crate::loaders::Package;

/// Discord's manifest arch for this launcher.
const ARCH: &str = if cfg!(target_arch = "aarch64") {
   "arm64"
} else {
   "x64"
};
/// Discord's own release channels, kept apart from Sunbird's.
const CHANNELS: [&str; 4] = ["development", "canary", "ptb", "stable"];
const CHUNK: u64 = 4 << 20;
const TRIES: u32 = 3;

/// A build the picker offers.
pub struct Build {
   pub package: Package,
   pub source:  Source,
}

/// Why a build is offered.
pub enum Source {
   /// The channel's `discord.json` pins it, so Sunbird is tested with it.
   Pinned,
   /// The newest on this Discord channel.
   Latest(&'static str),
}

/// How an install is going, which the progress dialog shows.
#[derive(Default)]
pub struct Progress {
   pub text:     Mutex<String>,
   /// Out of 1000.
   pub permille: AtomicU32,
   pub cancel:   AtomicBool,
}

impl Progress {
   fn show(&self, text: String, permille: u32) {
      *self.text.lock().unwrap_or_else(PoisonError::into_inner) = text;
      self.permille.store(permille, Ordering::Relaxed);
   }

   fn canceled(&self) -> bool {
      self.cancel.load(Ordering::Relaxed)
   }
}

/// The build the channel's `discord.json` at `pins` pins for `platform`, then
/// the newest on each of Discord's channels whose version isn't listed yet.
/// Only Discord's own packages for this computer with a SHA-256 are listed.
pub fn builds(pins: Option<&str>, platform: &str) -> Vec<Build> {
   let (pinned, latest) = thread::scope(|scope| {
      let pinned = scope.spawn(|| {
         let pins = crate::http::text(pins?, Duration::from_secs(10)).ok()?;
         crate::loaders::pin(&pins, platform)
      });
      let latest = CHANNELS.map(|channel| {
         scope.spawn(move || {
            let url = format!(
               "https://discord.com/api/updates/distributions/phoenix/manifests/latest?channel={channel}&platform=win&arch={ARCH}"
            );
            crate::loaders::latest(&crate::http::text(&url, Duration::from_secs(10)).ok()?)
         })
      });
      (
         pinned.join().ok().flatten(),
         latest.map(|latest| latest.join().ok().flatten()),
      )
   });
   let found = pinned
      .map(|package| (package, Source::Pinned))
      .into_iter()
      .chain(
         latest
            .into_iter()
            .zip(CHANNELS)
            .filter_map(|(package, channel)| Some((package?, Source::Latest(channel)))),
      );
   let mut builds: Vec<Build> = Vec::new();
   for (package, source) in found {
      if usable(&package)
         && !builds
            .iter()
            .any(|build| build.package.version == package.version)
      {
         builds.push(Build { package, source });
      }
   }
   builds
}

/// Whether `package` is Discord's own, for this computer, with a SHA-256 to
/// check it by.
fn usable(package: &Package) -> bool {
   crate::distro::allowed_url(&package.url)
      && package.url.contains(&format!("/win/{ARCH}/"))
      && package.sha256.len() == 64
      && package.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Downloads `package` into `work` and unpacks it there, returning the folder
/// holding Discord.
pub fn stage(package: &Package, work: &Path, progress: &Progress) -> misstep::Result<PathBuf> {
   let _ = fs::remove_dir_all(work);
   fs::create_dir_all(work).with_context(|| format!("creating {}", work.display()))?;
   let file = work.join("full.distro");
   download(package, &file, progress)?;
   progress.show(format!("Unpacking Discord {}...", package.version), 1000);
   let app = work.join("app");
   let unpacked = File::open(&file)
      .and_then(|file| crate::distro::unpack(Cancelable(file, &progress.cancel), &app));
   let _ = fs::remove_file(&file);
   unpacked.context("unpacking Discord's package")?;
   if crate::discord::phoenix(&app).is_none() {
      misstep::bail!("Discord's package holds no Discord Phoenix");
   }
   Ok(app)
}

/// Puts the unpacked `staged` in place of `app`, moving one already there
/// aside to `aside`, and back when `staged` can't take its place.
pub fn replace(staged: &Path, app: &Path, aside: &Path) -> io::Result<()> {
   let moved = app.exists();
   if moved {
      fs::rename(app, aside)?;
   }
   if let Err(err) = fs::rename(staged, app) {
      if moved {
         let _ = fs::rename(aside, app);
      }
      return Err(err);
   }
   Ok(())
}

/// Downloads `package` to `to` in ranges, each within one response's cap,
/// and checks its size and SHA-256.
fn download(package: &Package, to: &Path, progress: &Progress) -> misstep::Result<()> {
   let mut file = BufWriter::new(File::create(to).context("creating the download")?);
   let mut hash = Sha256::new();
   let mut chunk = Vec::new();
   let mut done = 0;
   let mut total = package.size;
   while total.is_none_or(|total| done < total) {
      let end = total.map_or(done + CHUNK, |total| total.min(done + CHUNK)) - 1;
      let mut tries = 1;
      let size = loop {
         chunk.clear();
         let got = crate::http::range(&package.url, done, end, Duration::from_secs(60), |bytes| {
            if progress.canceled() {
               misstep::bail!("canceled");
            }
            chunk.extend_from_slice(bytes);
            Ok(())
         });
         match got {
            Err(_) if tries < TRIES && !progress.canceled() => {
               tries += 1;
               thread::sleep(Duration::from_secs(2));
            },
            got => break got?,
         }
      };
      // A pin's size is the one its hash was taken over.
      if size == 0
         || size > crate::distro::MAX_SIZE
         || package.size.is_some_and(|want| want != size)
      {
         misstep::bail!("Discord's server says the package is {size} bytes");
      }
      total = Some(size);
      let want = end.min(size - 1) + 1 - done;
      if chunk.len() as u64 != want {
         misstep::bail!("Discord's server sent {} bytes at {done}", chunk.len());
      }
      hash.update(&chunk);
      file.write_all(&chunk).context("writing the download")?;
      done += want;
      progress.show(
         format!(
            "Downloading Discord {}: {} of {} MB",
            package.version,
            done >> 20,
            size >> 20
         ),
         u32::try_from(done * 1000 / size).unwrap_or(1000),
      );
   }
   file.flush().context("writing the download")?;
   if !crate::distro::hex(&hash.finalize()).eq_ignore_ascii_case(&package.sha256) {
      misstep::bail!("Discord's package doesn't match its SHA-256");
   }
   Ok(())
}

/// A reader that fails once the install is canceled, so unpacking stops too.
struct Cancelable<'a, R>(R, &'a AtomicBool);

impl<R: Read> Read for Cancelable<'_, R> {
   fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
      if self.1.load(Ordering::Relaxed) {
         return Err(io::Error::other("canceled"));
      }
      self.0.read(buf)
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn installs_where_the_launcher_finds_discord() {
      let local = std::env::temp_dir().join(format!("sunbird-install-{}", std::process::id()));
      let app = local.join(r"DiscordPhoenix\app");
      let work = local.join(r"DiscordPhoenix\app.kittycord-install");
      let staged = work.join("app");
      fs::create_dir_all(&staged).unwrap();
      fs::write(staged.join("DiscordDevelopment.exe"), "new").unwrap();
      fs::write(staged.join("discord_media.exe"), "").unwrap();
      // Discord's data beside `app` stays.
      fs::create_dir_all(local.join(r"DiscordPhoenix\store")).unwrap();
      replace(&staged, &app, &work.join("old")).unwrap();
      assert_eq!(crate::discord::installs(&local), std::slice::from_ref(&app));
      assert_eq!(
         crate::discord::app_in(&local.join("DiscordPhoenix")),
         Some(app.clone())
      );

      // Replacing one moves it aside, and back when the new one is missing.
      fs::create_dir_all(&staged).unwrap();
      fs::write(staged.join("DiscordCanary.exe"), "canary").unwrap();
      fs::write(staged.join("discord_media.exe"), "").unwrap();
      replace(&staged, &app, &work.join("old")).unwrap();
      assert!(!app.join("DiscordDevelopment.exe").exists());
      assert_eq!(
         crate::discord::client(&app),
         Some(app.join("DiscordCanary.exe"))
      );
      fs::remove_dir_all(work.join("old")).unwrap();
      assert!(replace(&staged, &app, &work.join("old")).is_err());
      assert_eq!(
         crate::discord::client(&app),
         Some(app.join("DiscordCanary.exe"))
      );
      assert!(local.join(r"DiscordPhoenix\store").is_dir());
      fs::remove_dir_all(local).unwrap();
   }

   #[test]
   fn lists_only_discords_packages_for_this_computer() {
      let package = |url: &str, sha256: &str| {
         Package {
            version: "2.0.1".to_owned(),
            url:     url.to_owned(),
            sha256:  sha256.to_owned(),
            size:    None,
         }
      };
      let hash = "a".repeat(64);
      let url = format!(
         "https://development.dl2.discordapp.net/distro/phoenix/development/win/{ARCH}/2.0.1/full.distro"
      );
      assert!(usable(&package(&url, &hash)));
      assert!(!usable(&package(&url, "abc")));
      assert!(!usable(&package(&url.replace("/win/", "/linux/"), &hash)));
      assert!(!usable(&package(
         &url.replace("discordapp.net", "example.com"),
         &hash
      )));
   }
}
