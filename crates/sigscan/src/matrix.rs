use std::{
   collections::BTreeMap,
   env::{
      args,
      current_exe,
   },
   fs::{
      read,
      read_to_string,
   },
   num::NonZeroUsize,
   path::PathBuf,
   process::Command,
   sync::Mutex,
   thread::scope,
   time::Instant,
};

use misstep::{
   OptionExt,
   Report,
   Result,
   ResultExt,
};
use pound::Parse;
use serde::Deserialize;
use serde_json::from_slice;

#[derive(Parse)]
#[pound(name = "sigscan matrix")]
struct Matrix {
   #[pound(long, default = "target/locator-inputs")]
   root:  PathBuf,
   #[pound(long)]
   extra: Vec<PathBuf>,
   #[pound(short, long, default = "2")]
   jobs:  NonZeroUsize,
}

#[derive(Deserialize)]
struct Pins {
   distros: BTreeMap<String, Pin>,
}

#[derive(Deserialize)]
struct Pin {
   version:  String,
   previous: Option<Box<Self>>,
}

fn cpu_mask() -> Result<u8> {
   let status = read_to_string("/proc/self/status").context("reading Linux CPU affinity")?;

   status
      .lines()
      .find_map(|line| line.strip_prefix("Cpus_allowed:"))
      .map(str::trim)
      .and_then(|hex| hex.get(hex.len().saturating_sub(2)..))
      .and_then(|byte| u8::from_str_radix(byte, 16).ok())
      .filter(|bits| *bits != 0)
      .context("no allowed CPU in 0-7")
}

pub fn run() -> Result<()> {
   let argv = args().skip(2).collect::<Vec<_>>();
   let options = Matrix::parse_from(argv.iter().map(String::as_str));
   let manifest = read("web/discord.json").context("reading web/discord.json")?;
   let pins: Pins = from_slice(&manifest).context("parsing web/discord.json")?;

   if pins.distros.is_empty() {
      return Err(Report::msg("web/discord.json has no desktop pins"));
   }

   let mut builds = Vec::new();

   for (platform, pin) in pins.distros {
      let dir = options.root.join(platform);
      builds.push((dir.join(pin.version), None));

      if let Some(previous) = pin.previous {
         builds.push((dir.join(previous.version), None));
      }
   }

   builds.extend(options.extra.into_iter().map(|path| (path, None)));
   let scanner = current_exe().context("finding sigscan")?;
   let mask = cpu_mask()?;
   let affinity = format!("{mask:#x}");
   let workers = options.jobs.get().min(mask.count_ones() as usize);
   let started = Instant::now();
   let queue = Mutex::new(builds.iter_mut());
   let next = || queue.lock().expect("matrix queue poisoned").next();

   scope(|pool| {
      for _ in 0..workers {
         pool.spawn(|| {
            while let Some((path, result)) = next() {
               let begin = Instant::now();

               let output = Command::new("taskset")
                  .args([affinity.as_str(), "nice", "-n", "10"])
                  .arg(&scanner)
                  .arg(path)
                  .arg("check")
                  .output();

               *result = Some((begin.elapsed(), output));
            }
         });
      }
   });

   let mut failed = 0;
   let total = builds.len();

   for (path, result) in builds {
      let (elapsed, output) = result.context("matrix worker skipped a build")?;
      let seconds = elapsed.as_secs_f64();
      let label = path.display();

      match output {
         Ok(check) => {
            let stdout = String::from_utf8_lossy(&check.stdout);

            let passed = stdout
               .lines()
               .filter(|line| line.starts_with("ok  "))
               .count();

            let misses = stdout
               .lines()
               .filter(|line| line.starts_with("MISS  "))
               .collect::<Vec<_>>();

            if check.status.success() && passed > 0 && misses.is_empty() {
               println!("ok    {seconds:6.2}s {label} ({passed} passed)");
               continue;
            }

            println!(
               "FAIL  {seconds:6.2}s {label} ({passed} passed, {})",
               check.status
            );

            if misses.is_empty() {
               println!("{}", String::from_utf8_lossy(&check.stderr).trim());
            }

            for line in misses {
               println!("      {line}");
            }
         },
         Err(error) => println!("FAIL  {seconds:6.2}s {label} starting taskset failed ({error})"),
      }

      failed += 1;
   }

   println!(
      "{total} builds, {failed} failed in {:.2}s",
      started.elapsed().as_secs_f64()
   );

   if failed > 0 {
      return Err(Report::msg("locator matrix failed"));
   }

   Ok(())
}
