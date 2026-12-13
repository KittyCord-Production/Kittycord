//! `sigscan <old> match <new> <old check> [new check]`: proposes where each
//! function a locator found on `old` sits on `new`.
//!
//! The functions behind every address in the old build's `check` output, with
//! their callers and callees two calls out, are matched against the new
//! build's functions that load the same string literals and their neighbors.
//! A pair scores on the rare strings and constants both load, then on how many
//! of its callers and callees already match. With the new build's `check`
//! output too, it scores each proposal against what the locators found there.

use std::{
   collections::{
      BTreeMap,
      HashMap,
      HashSet,
   },
   fs,
   hash::{
      DefaultHasher,
      Hash,
      Hasher,
   },
   path::Path,
   time::Instant,
};

use misstep::{
   OptionExt,
   Report,
   ResultExt,
};
use phoenix_hook::{
   arm64,
   x86,
};
use phoenix_sigs::{
   index::{
      Index,
      Isa,
      op::Op,
   },
   locate::LOCATORS,
};

/// Callers or callees a function can have before the walk stops expanding it,
/// so `memcpy` and allocator shims don't pull in the whole binary.
const FANOUT: usize = 16;
/// Functions loading a literal before it stops telling them apart.
const RARE: usize = 64;
/// Bytes of a literal that name it.
const KEY_BYTES: usize = 48;
/// Functions loading a literal before it stops anchoring the new side. Wider
/// pulled in 219k functions and 33 GB on Linux 101557.
const ANCHOR: usize = 8;
/// Lowest score a proposal is printed with.
const FLOOR: f64 = 0.15;

/// What one function loads and calls, as hashed tokens with weights.
struct Features {
   size:    usize,
   tokens:  Vec<(u64, f64)>,
   calls:   Vec<usize>,
   callers: Vec<usize>,
}

/// One side of the match.
struct Side<'ix> {
   ix:       &'ix Index<'ix>,
   strs:     HashMap<usize, (usize, usize)>,
   literals: HashMap<usize, Option<u64>>,
   features: HashMap<usize, Option<Features>>,
}

impl<'ix> Side<'ix> {
   fn new(ix: &'ix Index<'ix>) -> Self {
      let strs = ix
         .strs()
         .iter()
         .map(|slot| (slot.slot, (slot.ptr, slot.len)))
         .collect();
      Self {
         ix,
         strs,
         literals: HashMap::new(),
         features: HashMap::new(),
      }
   }

   /// A hash of the text `target` holds or points at, when it is text.
   fn literal(&mut self, target: usize) -> Option<u64> {
      if let Some(&known) = self.literals.get(&target) {
         return known;
      }
      let key = self.literal_key(target);
      self.literals.insert(target, key);
      key
   }

   fn literal_key(&self, target: usize) -> Option<u64> {
      let bytes = match self.strs.get(&target) {
         Some(&(ptr, len)) => self.ix.image.read(ptr, len.min(KEY_BYTES)),
         None => {
            self.ix.image.read(target, KEY_BYTES).map(|bytes| {
               let end = bytes
                  .iter()
                  .position(|&byte| byte == 0)
                  .unwrap_or(bytes.len());
               &bytes[..end]
            })
         },
      };
      bytes
         .filter(|bytes| {
            bytes.len() >= 4
               && bytes[..4]
                  .iter()
                  .all(|b| b.is_ascii_graphic() || *b == b' ')
         })
         .map(|bytes| hashed(b'L', bytes))
   }

   fn features(&mut self, start: usize) -> Option<&Features> {
      if !self.features.contains_key(&start) {
         let built = self.build(start);
         self.features.insert(start, built);
      }
      self.features.get(&start).and_then(Option::as_ref)
   }

   fn build(&mut self, start: usize) -> Option<Features> {
      let func = self.ix.func(start).ok()?;
      let stack = match self.ix.isa {
         Isa::Aarch64 | Isa::Thumb2 => 31,
         Isa::X86_64 { .. } => 4,
      };
      let mut tokens = Vec::new();
      let mut calls = Vec::new();

      for step in func.steps() {
         match step.op {
            Op::Call(_) | Op::Jump(_) => calls.extend(func.callee(&step)),
            Op::Addr { target, .. } | Op::Global { target, .. } => {
               if let Some(key) = self.literal(target) {
                  tokens.push((key, 3.0));
               }
            },
            Op::Imm { value, .. } | Op::Cmp { value, .. } if value > 0xFF => {
               tokens.push((hashed(b'C', &value.to_le_bytes()), 1.0));
            },
            Op::Load {
               base, offset, size, ..
            }
            | Op::Store {
               base, offset, size, ..
            } if base != stack && (8..0x4000).contains(&offset) => {
               let mut raw = offset.to_le_bytes().to_vec();
               raw.push(size);
               tokens.push((hashed(b'O', &raw), 0.25));
            },
            _ => {},
         }
      }
      tokens.sort_unstable_by_key(|&(token, _)| token);
      tokens.dedup_by_key(|&mut (token, _)| token);
      calls.sort_unstable();
      calls.dedup();
      let callers = func.callers().iter().map(|caller| caller.start).collect();
      Some(Features {
         size: func.size(),
         tokens,
         calls,
         callers,
      })
   }

   /// `seeds` with their callers and callees `depth` calls out, each function
   /// expanded through at most `fanout` of each.
   fn around(&mut self, seeds: &[usize], depth: usize, fanout: usize) -> HashSet<usize> {
      let mut seen = seeds.iter().copied().collect::<HashSet<usize>>();
      let mut edge = seeds.to_vec();
      for _ in 0..depth {
         let mut next = Vec::new();
         for &start in &edge {
            let Some(features) = self.features(start) else {
               continue;
            };
            let near = features
               .calls
               .iter()
               .take(fanout)
               .chain(features.callers.iter().take(fanout))
               .copied()
               .collect::<Vec<usize>>();
            for other in near {
               if seen.insert(other) {
                  next.push(other);
               }
            }
         }
         edge = next;
      }
      seen.retain(|&start| self.features(start).is_some());
      seen
   }
}

fn hashed(kind: u8, bytes: &[u8]) -> u64 {
   let mut hasher = DefaultHasher::new();
   kind.hash(&mut hasher);
   bytes.hash(&mut hasher);
   hasher.finish()
}

/// A locator's line in `check` output: whether it passed, and every address
/// of 0x400000 or more it printed with the field it came from.
type Found = (bool, Vec<(String, usize)>);

pub fn check_row(line: &str) -> Option<(bool, &str, &str)> {
   let (passed, rest) = match line.split_at_checked(6)? {
      ("ok    ", rest) => (true, rest),
      ("MISS  ", rest) => (false, rest),
      _ => return None,
   };

   let (name, values) = rest.split_at_checked(21)?;

   if !name.ends_with(' ') {
      let full = LOCATORS
         .iter()
         .map(|entry| entry.name)
         .filter(|key| {
            rest
               .strip_prefix(key)
               .is_some_and(|tail| tail.starts_with(' '))
         })
         .max_by_key(|key| key.len())?;
      return Some((passed, full, rest.get(full.len() + 1..)?));
   }

   Some((passed, name.trim_end(), values))
}

fn parse_check(text: &str) -> BTreeMap<String, Found> {
   let mut out = BTreeMap::new();
   for (ok, name, values) in text.lines().filter_map(check_row) {
      let mut found = Vec::new();
      let mut key = String::new();
      for (index, word) in values
         .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
         .filter(|word| !word.is_empty())
         .enumerate()
      {
         if let Some(field) = word.strip_suffix(':') {
            field.clone_into(&mut key);
            continue;
         }
         let digits = word.trim_start_matches("0x");
         if digits.len() >= 6
            && let Ok(value) = usize::from_str_radix(digits, 16)
            && value >= 0x40_0000
         {
            let field = if key.is_empty() {
               format!("#{index}")
            } else {
               key.clone()
            };
            found.push((field, value));
         }
         key.clear();
      }
      out.insert(name.to_owned(), (ok, found));
   }
   out
}

/// Each old function start's proposed new start and score.
type Matches = HashMap<usize, (usize, f64)>;
/// Each old function start's best new starts by content alone, best first.
type Candidates = HashMap<usize, Vec<(usize, f64)>>;

#[expect(
   clippy::too_many_lines,
   clippy::cast_precision_loss,
   reason = "one pass per stage of the match, and counts far below 2^52"
)]
fn propose(old: &mut Side<'_>, new: &mut Side<'_>, seeds: &[usize]) -> (Matches, Candidates) {
   let near_old = old.around(seeds, 2, FANOUT);
   let old_features = near_old
      .iter()
      .filter_map(|start| {
         old.features
            .get(start)?
            .as_ref()
            .map(|features| (*start, features))
      })
      .collect::<HashMap<usize, &Features>>();

   let wanted = old_features
      .values()
      .flat_map(|features| features.tokens.iter().map(|&(token, _)| token))
      .collect::<HashSet<u64>>();
   let mut loaders = HashMap::<u64, HashSet<usize>>::new();
   let mut previous = None;
   let mut literal = None;

   for (site, target) in new.ix.all_loads() {
      if previous != Some(target) {
         previous = Some(target);
         literal = new.literal_key(target).filter(|key| wanted.contains(key));
      }

      let Some(key) = literal else {
         continue;
      };
      let group = loaders.entry(key).or_default();

      if group.len() <= ANCHOR && let Some(func) = new.ix.function(site) {
         group.insert(func.start);
      }
   }

   let anchors = loaders
      .values()
      .filter(|funcs| funcs.len() <= ANCHOR)
      .flatten()
      .copied()
      .collect::<Vec<usize>>();
   let near_new = new.around(&anchors, 1, FANOUT);
   let new_features = near_new
      .iter()
      .filter_map(|start| {
         new.features
            .get(start)?
            .as_ref()
            .map(|features| (*start, features))
      })
      .collect::<HashMap<usize, &Features>>();

   let mut df = HashMap::<u64, usize>::new();
   for features in new_features.values() {
      for &(token, _) in &features.tokens {
         *df.entry(token).or_default() += 1;
      }
   }
   let idf = |token: u64| {
      let count = df.get(&token).copied().unwrap_or(0) as f64;
      (new_features.len() as f64 / (1.0 + count)).ln_1p()
   };
   let norm = |features: &Features| {
      features
         .tokens
         .iter()
         .map(|&(token, weight)| (weight * idf(token)).powi(2))
         .sum::<f64>()
         .sqrt()
   };
   let new_norms = new_features
      .iter()
      .map(|(&start, features)| (start, norm(features)))
      .collect::<HashMap<usize, f64>>();
   let mut posting = HashMap::<u64, Vec<usize>>::new();
   for (&start, features) in &new_features {
      for &(token, _) in &features.tokens {
         posting.entry(token).or_default().push(start);
      }
   }

   let shape = |a: &Features, b: &Features| {
      let ratio = |x: usize, y: usize| {
         let (low, high) = (x.min(y) as f64, x.max(y) as f64);
         if high == 0.0 { 1.0 } else { low / high }
      };
      (ratio(a.size, b.size)
         + ratio(a.calls.len(), b.calls.len())
         + ratio(a.callers.len(), b.callers.len()))
         / 3.0
   };

   let mut content = Candidates::new();
   for (&start, features) in &old_features {
      let own = norm(features);
      if own == 0.0 {
         continue;
      }
      let mut dot = HashMap::<usize, f64>::new();
      for &(token, weight) in &features.tokens {
         let Some(hits) = posting.get(&token) else {
            continue;
         };
         if hits.len() > RARE * 4 {
            continue;
         }
         let value = (weight * idf(token)).powi(2);
         for &hit in hits {
            *dot.entry(hit).or_default() += value;
         }
      }
      let mut scored = dot
         .into_iter()
         .map(|(hit, dot)| {
            let cosine = dot / (own * new_norms[&hit]).max(f64::MIN_POSITIVE);
            (
               hit,
               0.8f64.mul_add(cosine, 0.2 * shape(features, new_features[&hit])),
            )
         })
         .collect::<Vec<(usize, f64)>>();
      scored.sort_unstable_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));
      scored.truncate(8);
      content.insert(start, scored);
   }

   let mut to = Matches::new();
   // A matched neighbor with more than FANOUT callers or callees casts no
   // votes. Without the cap the rounds ran past 580 s on Linux 101557.
   for round in 0..4 {
      let mut pairs = Vec::new();
      for (&start, features) in &old_features {
         let mut votes = HashMap::<usize, f64>::new();
         for (hit, score) in content.get(&start).into_iter().flatten() {
            *votes.entry(*hit).or_default() += score;
         }
         if round > 0 {
            let neighbors = |of: &[usize], pick: fn(&Features) -> &[usize]| {
               of.iter()
                  .take(FANOUT)
                  .filter_map(|other| to.get(other))
                  .filter_map(|&(image, _)| new_features.get(&image).copied())
                  .map(pick)
                  .filter(|near| near.len() <= FANOUT)
                  .flatten()
                  .copied()
                  .collect::<Vec<usize>>()
            };
            for near in neighbors(&features.calls, |f| &f.callers)
               .into_iter()
               .chain(neighbors(&features.callers, |f| &f.calls))
            {
               *votes.entry(near).or_default() += 0.35;
            }
         }
         for (hit, vote) in votes {
            if let Some(other) = new_features.get(&hit) {
               let score = vote.min(1.5) * 0.5f64.mul_add(shape(features, other), 0.5);
               pairs.push((score, start, hit));
            }
         }
      }
      pairs.sort_unstable_by(|left, right| {
         right
            .0
            .total_cmp(&left.0)
            .then((left.1, left.2).cmp(&(right.1, right.2)))
      });
      let mut taken_old = HashSet::new();
      let mut taken_new = HashSet::new();
      let mut next = Matches::new();
      for (score, start, hit) in pairs {
         if score < FLOOR || taken_old.contains(&start) || taken_new.contains(&hit) {
            continue;
         }
         taken_old.insert(start);
         taken_new.insert(hit);
         next.insert(start, (hit, score));
      }
      to = next;
   }
   eprintln!(
      "match: {} old and {} new functions compared, {} matched",
      old_features.len(),
      new_features.len(),
      to.len()
   );
   (to, content)
}

fn start_of(ix: &Index<'_>, addr: usize) -> Option<usize> {
   ix.function(addr).map(|func| func.start)
}

/// Matches the functions behind every passing locator in `old_found`.
fn match_found(
   old: &Index<'_>,
   new: &Index<'_>,
   old_found: &BTreeMap<String, Found>,
) -> (Matches, Candidates) {
   let seeds = old_found
      .values()
      .filter(|(ok, _)| *ok)
      .flat_map(|(_, found)| found.iter().filter_map(|&(_, addr)| start_of(old, addr)))
      .collect::<HashSet<usize>>()
      .into_iter()
      .collect::<Vec<usize>>();
   propose(&mut Side::new(old), &mut Side::new(new), &seeds)
}

/// The text a load of `target` names, the `&str` a slot points at or the
/// bytes at `target`.
fn text_at(ix: &Index<'_>, target: usize) -> Option<String> {
   let bytes = ix
      .strs_over(target)
      .next()
      .filter(|slot| slot.ptr == target)
      .map_or_else(
         || ix.image.read(target, 40),
         |slot| ix.image.read(slot.ptr, slot.len.min(40)),
      )?;
   let text = bytes
      .iter()
      .take_while(|byte| byte.is_ascii_graphic() || **byte == b' ')
      .map(|&byte| char::from(byte))
      .collect::<String>();
   (text.len() >= 4).then_some(text)
}

/// Five lines on the function at `start`: its size and edges, the first two
/// strings it loads, and its first three instructions past the prologue.
fn sketch(ix: &Index<'_>, start: usize) -> String {
   let Ok(func) = ix.func(start) else {
      return format!("    {start:#x} starts no function");
   };
   let mut lines = vec![format!(
      "    {start:#x}, {} bytes, {} callers, {} calls",
      func.size(),
      func.callers().iter().count(),
      func.calls().len()
   )];
   let mut texts = func
      .loads()
      .into_iter()
      .filter_map(|target| text_at(ix, target))
      .collect::<Vec<_>>();
   texts.dedup();
   lines.extend(
      texts
         .into_iter()
         .take(2)
         .map(|text| format!("      loads {text:?}")),
   );
   let code = ix
      .image
      .read(start, func.size().min(256))
      .unwrap_or_default();
   let text = match ix.isa {
      Isa::Aarch64 => arm64::disasm(code, start, 24),
      Isa::X86_64 { .. } => {
         x86::disasm(code, start, 24)
            .into_iter()
            .map(|line| (line.addr, line.text))
            .collect()
      },
      Isa::Thumb2 => Vec::new(),
   };
   let prologue = [
      "push",
      "sub rsp",
      "mov rbp,rsp",
      "and rsp",
      "stp",
      "sub sp",
      "mov x29",
      "pacibsp",
   ];
   lines.extend(
      text
         .into_iter()
         .skip_while(|(_, text)| prologue.iter().any(|head| text.starts_with(head)))
         .take(3)
         .map(|(at, text)| format!("      {at:#x}  {text}")),
   );
   lines.join("\n")
}

/// Prints why `locator` missed on `new` from its line in `new_check`, and with
/// `old` (a build it passed on and that build's `check` output) the functions
/// on `new` most like the ones it found there.
///
/// # Errors
///
/// When a `check` output can't be read or doesn't list `locator`.
pub fn explain(
   new: &Index<'_>,
   new_check: &Path,
   locator: &str,
   old: Option<(&Index<'_>, &Path)>,
   after: Option<&Path>,
   brief: bool,
) -> misstep::Result<()> {
   let clock = Instant::now();
   let read =
      |path: &Path| fs::read_to_string(path).with_context(|| format!("reading {}", path.display()));
   let text = read(new_check)?;
   let batch = locator == "misses";
   let mut rows = Vec::new();

   for line in text.lines() {
      let Some((passed, name, _)) = check_row(line) else {
         if line.starts_with("MISS  ") {
            return Err(Report::msg(format!("unrecognized failure {line}")));
         }
         continue;
      };

      let selected = if batch { !passed } else { name == locator };
      if selected {
         rows.push((name, line));
      }
   }

   if rows.is_empty() {
      if batch && text.lines().any(|line| check_row(line).is_some()) {
         println!("no misses");
         return Ok(());
      }
      return Err(Report::msg(format!(
         "{} has no line for {locator}",
         new_check.display()
      )));
   }

   let Some((previous, old_check)) = old else {
      if after.is_some() {
         return Err(Report::msg("--after requires --old"));
      }

      for (_, line) in rows {
         println!("{line}");
      }
      return Ok(());
   };

   let source = parse_check(&read(old_check)?);
   let checked = after
      .map(read)
      .transpose()?
      .map(|output| parse_check(&output));
   let (matches, candidates) = match_found(previous, new, &source);
   let mut failed = 0;

   for (name, line) in rows {
      println!("{line}");
      let Some((true, fields)) = source.get(name) else {
         println!("  no passing baseline in {}", old_check.display());
         failed += 1;
         continue;
      };

      let verified = match &checked {
         None => None,
         Some(answers) => {
            let Some(answer) = answers.get(name) else {
               println!("  locator absent after edit");
               failed += 1;
               continue;
            };
            Some(answer)
         },
      };

      let result = explain_fields(
         previous,
         new,
         fields,
         &matches,
         &candidates,
         verified,
         brief,
      );

      if let Err(error) = result {
         println!("  {error}");
         failed += 1;
      }
   }

   eprintln!("explain: {:.1} s", clock.elapsed().as_secs_f64());
   if failed > 0 {
      return Err(Report::msg(format!(
         "{failed} locators could not be matched or confirmed"
      )));
   }

   Ok(())
}

fn explain_fields(
   old: &Index<'_>,
   new: &Index<'_>,
   found: &[(String, usize)],
   matches: &Matches,
   candidates: &Candidates,
   after: Option<&Found>,
   brief: bool,
) -> misstep::Result<()> {
   let verified = match after {
      None => None,
      Some((false, _)) => return Err(Report::msg("still missing after edit")),
      Some((true, fields)) => {
         if !fields
            .iter()
            .map(|pair| &pair.0)
            .eq(found.iter().map(|pair| &pair.0))
         {
            return Err(Report::msg("locator fields changed, cannot score"));
         }
         Some(fields)
      },
   };

   let mut seen = HashSet::new();
   let mut first = 0;
   let mut covered = 0;
   let mut total = 0;

   for (slot, (field, addr)) in found.iter().enumerate() {
      let Some(func) = start_of(old, *addr) else {
         continue;
      };
      let ranked = shortlist(func, matches, candidates);
      let show = seen.insert(func);

      if show && brief {
         let choices = ranked
            .iter()
            .map(|(hit, score)| format!("{hit:#x} ({score:.2})"))
            .collect::<Vec<_>>()
            .join(", ");
         let kind = if matches.contains_key(&func) {
            "match"
         } else {
            "no match"
         };
         println!("  {field} {func:#x} {kind} [{choices}]");
      } else if show {
         println!(
            "{field} old {func:#x} (+{:#x} into it)\n{}",
            addr - func,
            sketch(old, func)
         );

         if !matches.contains_key(&func) {
            println!("  no match");
         }

         for (index, &(hit, score)) in ranked.iter().enumerate() {
            let kind = if index == 0 && matches.contains_key(&func) {
               "match"
            } else {
               "content"
            };
            println!("  {} {kind} ({score:.2})\n{}", index + 1, sketch(new, hit));
         }
      }

      if let Some(fields) = &verified {
         let want = start_of(new, fields[slot].1).context("after field is not code")?;
         total += 1;

         if let Some(rank) = ranked.iter().position(|pair| pair.0 == want) {
            first += usize::from(rank == 0);
            covered += 1;
            println!("  {field} confirmed {want:#x} at rank {}", rank + 1);
         } else {
            println!("  {field} rejected, check found {want:#x}");
         }
      }
   }
   if verified.is_some() {
      println!("{total} code fields, {first} first, {covered} top three");
      if total == 0 || first != total {
         return Err(Report::msg("not all first choices confirmed"));
      }
   }

   Ok(())
}

/// Runs the match and prints a proposal per locator address, scored against
/// `new_check` when given.
///
/// # Errors
///
/// When a `check` output can't be read.
pub fn run(
   old: &Index<'_>,
   new: &Index<'_>,
   old_check: &Path,
   new_check: Option<&Path>,
) -> misstep::Result<()> {
   let clock = Instant::now();
   let old_found = parse_check(
      &fs::read_to_string(old_check).with_context(|| format!("reading {}", old_check.display()))?,
   );
   let new_found = new_check
      .map(|path| {
         fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))
            .map(|text| parse_check(&text))
      })
      .transpose()?;
   let (matches, _) = match_found(old, new, &old_found);

   let mut tally = BTreeMap::<&str, usize>::new();
   for (name, (ok, found)) in &old_found {
      if !ok {
         continue;
      }
      let truth = new_found.as_ref().and_then(|found| found.get(name));
      let comparable = truth.filter(|(ok, fields)| {
         *ok && fields
            .iter()
            .map(|(field, _)| field)
            .eq(found.iter().map(|(field, _)| field))
      });
      let mut line = Vec::new();
      for (index, (field, addr)) in found.iter().enumerate() {
         let Some(func) = start_of(old, *addr) else {
            continue;
         };
         let proposal = matches.get(&func);
         let verdict = comparable.map(|(_, fields)| {
            match (proposal, start_of(new, fields[index].1)) {
               (_, None) => "data",
               (None, Some(_)) => "no-match",
               (Some(&(got, _)), Some(want)) if got == want => "exact",
               (Some(_), Some(_)) => "wrong",
            }
         });
         if let Some(verdict) = verdict {
            *tally.entry(verdict).or_default() += 1;
         }
         let shown = proposal.map_or_else(
            || "none".to_owned(),
            |&(got, score)| format!("{got:#x} ({score:.2})"),
         );
         let verdict = verdict.map_or_else(String::new, |verdict| format!(" {verdict}"));
         line.push(format!("{field} {func:#x} -> {shown}{verdict}"));
      }
      let state = match truth {
         Some((true, _)) if comparable.is_none() => " [new shape differs]",
         Some((false, _)) => " [MISS on new]",
         _ => "",
      };
      if !line.is_empty() {
         println!("{name}{state}: {}", line.join("; "));
      }
   }
   if new_found.is_some() {
      println!("tally: {tally:?}");
   }
   eprintln!("match: {:.1} s", clock.elapsed().as_secs_f64());
   Ok(())
}

fn shortlist(start: usize, matches: &Matches, candidates: &Candidates) -> Vec<(usize, f64)> {
   let proposal = matches.get(&start).copied();
   let mut ranked = proposal.into_iter().collect::<Vec<_>>();

   ranked.extend(
      candidates
         .get(&start)
         .into_iter()
         .flatten()
         .copied()
         .filter(|pair| proposal.is_none_or(|best| best.0 != pair.0))
         .take(3 - ranked.len()),
   );

   ranked
}
