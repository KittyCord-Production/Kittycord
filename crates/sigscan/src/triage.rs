use std::{
   cmp::Reverse,
   collections::BTreeMap,
   env::args,
   fs::read_to_string,
   io::{
      Write,
      stdout,
   },
   path::{
      Path,
      PathBuf,
   },
};

use misstep::{
   OptionExt,
   Report,
   Result,
   ResultExt,
};
use pound::Parse;

use crate::matcher::check_row;

#[derive(Parse)]
#[pound(name = "sigscan triage")]
struct Triage {
   check: PathBuf,
   #[pound(long)]
   after: Option<PathBuf>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Outcome<'log> {
   Pass(&'log str),
   Miss(&'log str),
}

type Rows<'log> = BTreeMap<&'log str, Outcome<'log>>;

fn rows(log: &str) -> Result<Rows<'_>> {
   let mut entries = BTreeMap::new();

   for (index, line) in log.lines().enumerate() {
      if line.trim().is_empty() {
         continue;
      }

      let (passed, name, detail) = check_row(line)
         .filter(|(_, name, _)| !name.is_empty())
         .with_context(|| format!("invalid check output on line {}", index + 1))?;
      let value = if passed {
         Outcome::Pass(detail)
      } else {
         Outcome::Miss(detail)
      };

      if entries.insert(name, value).is_some() {
         return Err(Report::msg(format!("duplicate locator {name}")));
      }
   }

   if entries.is_empty() {
      return Err(Report::msg("no check rows"));
   }

   Ok(entries)
}

fn group(entries: &Rows<'_>) -> Result<()> {
   let mut out = stdout().lock();
   let mut groups = BTreeMap::<_, Vec<_>>::new();
   let mut misses = 0;

   for (&name, outcome) in entries {
      if let Outcome::Miss(reason) = outcome {
         groups.entry(reason).or_default().push(name);
         misses += 1;
      }
   }

   let mut ranked = groups.into_iter().collect::<Vec<_>>();
   ranked.sort_by_key(|(_, names)| Reverse(names.len()));
   writeln!(out, "{misses} misses, {} distinct reasons", ranked.len())?;

   for (reason, names) in ranked {
      writeln!(
         out,
         "{:>3}  {}\n     {reason}",
         names.len(),
         names.join(", ")
      )?;
   }

   Ok(())
}

fn compare(before: &Rows<'_>, after: &Rows<'_>) -> Result<()> {
   let mut out = stdout().lock();
   let mut fixed = 0;
   let mut regressed = 0;
   let mut missing = 0;
   let mut remaining = 0;

   for (&name, &current) in after {
      remaining += usize::from(matches!(current, Outcome::Miss(_)));
      let previous = before.get(name).copied();
      if previous == Some(current) {
         continue;
      }

      match (previous, current) {
         (Some(Outcome::Miss(_)), Outcome::Pass(_)) => {
            fixed += 1;
            writeln!(out, "FIXED    {name}")?;
         },
         (Some(Outcome::Miss(_)), Outcome::Miss(reason)) => {
            writeln!(out, "REASON   {name}  {reason}")?;
         },
         (_, Outcome::Miss(reason)) => {
            regressed += 1;
            writeln!(out, "NEW MISS {name}  {reason}")?;
         },
         (Some(Outcome::Pass(_)), Outcome::Pass(_)) => writeln!(out, "CHANGED  {name}")?,
         (None, Outcome::Pass(_)) => writeln!(out, "ADDED    {name}")?,
      }
   }

   for name in before.keys().filter(|key| !after.contains_key(*key)) {
      missing += 1;
      writeln!(out, "ABSENT   {name}")?;
   }

   writeln!(
      out,
      "{fixed} fixed, {regressed} new misses, {missing} absent, {remaining} still missing"
   )?;
   if regressed + missing > 0 {
      return Err(Report::msg("check lost coverage or introduced misses"));
   }

   Ok(())
}

pub fn run() -> Result<()> {
   let argv = args().skip(2).collect::<Vec<_>>();
   let options = Triage::parse_from(argv.iter().map(String::as_str));
   let read =
      |path: &Path| read_to_string(path).with_context(|| format!("reading {}", path.display()));
   let log = read(&options.check)?;
   let before = rows(&log)?;

   if let Some(path) = &options.after {
      return compare(&before, &rows(&read(path)?)?);
   }

   group(&before)
}
