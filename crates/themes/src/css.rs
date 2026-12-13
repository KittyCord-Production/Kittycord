//! `.theme.css` metadata, selector-scoped custom properties, and recursive
//! `var(--name, fallback)` resolution.

use std::collections::BTreeMap;

use serde::{
   Deserialize,
   Serialize,
};

use crate::{
   params::{
      self,
      Param,
   },
   read::{
      Statement,
      bare,
      comments,
      declarations,
      split_once,
      statements,
   },
};

/// Whether a theme or block targets Discord's dark or light mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
   Dark,
   Light,
}

/// Header metadata extracted from leading `/* ... */` comments in `.theme.css`
/// or from a JSON manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeMeta {
   #[serde(default)]
   pub name:        String,
   #[serde(default, skip_serializing_if = "Option::is_none")]
   pub description: Option<String>,
   #[serde(default, skip_serializing_if = "Option::is_none")]
   pub author:      Option<String>,
   #[serde(default, skip_serializing_if = "Option::is_none")]
   pub version:     Option<String>,
   #[serde(default, skip_serializing_if = "Option::is_none")]
   pub source:      Option<String>,
   #[serde(default, skip_serializing_if = "Option::is_none")]
   pub mode:        Option<ThemeMode>,
   /// The settings its `@param` tags give.
   #[serde(default, skip_serializing_if = "Vec::is_empty")]
   pub params:      Vec<Param>,
}

/// Raw custom properties extracted from a `.theme.css` stylesheet, split by
/// `:root` vs `.theme-dark` vs `.theme-light` selector blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedCss {
   pub meta:  ThemeMeta,
   pub root:  BTreeMap<String, String>,
   pub dark:  BTreeMap<String, String>,
   pub light: BTreeMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
   Both,
   Dark,
   Light,
}

impl Scope {
   pub(crate) const fn includes(self, mode: ThemeMode) -> bool {
      matches!(
         (self, mode),
         (Self::Both, _) | (Self::Dark, ThemeMode::Dark) | (Self::Light, ThemeMode::Light)
      )
   }
}

/// Returns whether a single simple selector token is a global/root or Discord
/// theme scope token (rejecting component selectors like `.sidebar`).
fn is_global_token(token: &str) -> bool {
   matches!(
      token,
      ":root"
         | "html"
         | "body"
         | "*"
         | "#app-mount"
         | ".theme-dark"
         | ".theme-light"
         | ".theme-darker"
         | ".theme-midnight"
         | ".visual-refresh"
         | ".app-focused"
   )
}

/// Splits a compound selector (like `:root.theme-dark` or `html.theme-light`)
/// into its constituent simple tokens and classifies its scope, or returns
/// `None` if it targets a component (such as `.sidebar` or `.chat`).
fn classify_single_selector(selector: &str) -> Option<Scope> {
   let trimmed = selector.trim();
   if trimmed.is_empty() {
      return None;
   }
   // Reject combinators (`>`, `+`, `~`, or descendant whitespace) unless every
   // segment is itself a global root/theme wrapper (e.g. `html body.theme-dark`).
   let mut has_dark = false;
   let mut has_light = false;
   let mut any_token = false;
   for part in trimmed.split_ascii_whitespace() {
      if matches!(part, ">" | "+" | "~") {
         return None;
      }
      // Split compound tokens at `.`, `#`, `:` boundaries.
      let lower = part.to_ascii_lowercase();
      let mut start = 0usize;
      let bytes = lower.as_bytes();
      for i in 1..bytes.len() {
         if matches!(bytes[i], b'.' | b'#' | b':') {
            let tok = &lower[start..i];
            if !is_global_token(tok) {
               return None;
            }
            has_dark |= matches!(tok, ".theme-dark" | ".theme-darker" | ".theme-midnight");
            has_light |= tok == ".theme-light";
            start = i;
         }
      }
      let last = &lower[start..];
      if !is_global_token(last) {
         return None;
      }
      has_dark |= matches!(last, ".theme-dark" | ".theme-darker" | ".theme-midnight");
      has_light |= last == ".theme-light";
      any_token = true;
   }
   if !any_token {
      return None;
   }
   match (has_dark, has_light) {
      (true, false) => Some(Scope::Dark),
      (false, true) => Some(Scope::Light),
      _ => Some(Scope::Both),
   }
}

/// The scope of a block the token reader takes, one whose every selector is
/// a global or theme scope.
pub(crate) fn global_scope(selector_list: &str) -> Option<Scope> {
   selector_list
      .split(',')
      .all(|selector| classify_single_selector(selector).is_some())
      .then(|| classify_selector(selector_list))
      .flatten()
}

/// Classifies a comma-separated selector list by unioning the scopes of all
/// global/theme selectors in the list (skipping component-only rules).
fn classify_selector(selector_list: &str) -> Option<Scope> {
   let mut want_dark = false;
   let mut want_light = false;
   for part in selector_list.split(',') {
      match classify_single_selector(part) {
         Some(Scope::Both) => {
            want_dark = true;
            want_light = true;
         },
         Some(Scope::Dark) => want_dark = true,
         Some(Scope::Light) => want_light = true,
         None => {},
      }
   }
   match (want_dark, want_light) {
      (true, true) => Some(Scope::Both),
      (true, false) => Some(Scope::Dark),
      (false, true) => Some(Scope::Light),
      (false, false) => None,
   }
}
/// Strips `/* ... */` comments while reading `@name`, `@description`,
/// `@author`, `@version`, `@source`, `@mode` and `@param` tags.
fn strip_comments_and_meta(css: &str) -> (String, ThemeMeta) {
   let mut clean = String::with_capacity(css.len());
   let mut meta = ThemeMeta::default();
   let mut kept = 0;
   for at in comments(css) {
      clean.push_str(&css[kept..at.start]);
      kept = at.end;
      let Some(comment) = css[at]
         .strip_prefix("/*")
         .and_then(|inside| inside.strip_suffix("*/"))
      else {
         continue;
      };
      for raw_line in comment.lines() {
         let line = raw_line.trim().trim_start_matches('*').trim();
         let Some(tagged) = line.strip_prefix('@') else {
            continue;
         };
         let (tag, value) = tagged
            .split_once(|c: char| c.is_ascii_whitespace())
            .unwrap_or((tagged, ""));
         let value = value.trim();
         if value.is_empty() {
            continue;
         }
         match tag.to_ascii_lowercase().as_str() {
            "name" if meta.name.is_empty() => value.clone_into(&mut meta.name),
            "description" if meta.description.is_none() => {
               meta.description = Some(value.to_owned());
            },
            "author" if meta.author.is_none() => meta.author = Some(value.to_owned()),
            "version" if meta.version.is_none() => meta.version = Some(value.to_owned()),
            "source" | "website" if meta.source.is_none() => {
               meta.source = Some(value.to_owned());
            },
            "mode" if meta.mode.is_none() => {
               meta.mode = match value.to_ascii_lowercase().as_str() {
                  "dark" => Some(ThemeMode::Dark),
                  "light" => Some(ThemeMode::Light),
                  _ => None,
               };
            },
            "param" => {
               if let Some(param) = params::parse(value) {
                  params::push(&mut meta.params, param);
               }
            },
            _ => {},
         }
      }
   }
   clean.push_str(&css[kept..]);
   (clean, meta)
}

/// Extracts `--name: value` declarations from a single declaration block body.
fn parse_declarations(body: &str, out: &mut BTreeMap<String, String>) {
   for (name, raw_val) in declarations(body, 0).filter_map(|declaration| declaration.said.ok()) {
      if !name.starts_with("--") || name.contains([' ', '\t', '\r', '\n', '{', '}', '(', ')']) {
         continue;
      }
      let val = strip_important(raw_val);
      if !val.is_empty() {
         out.insert(name.to_ascii_lowercase(), val.to_owned());
      }
   }
}

/// `value` without a trailing `!important` outside quotes and parentheses.
pub(crate) fn strip_important(value: &str) -> &str {
   let value = value.trim();
   bare(value)
      .filter(|&(_, byte)| byte == b'!')
      .last()
      .filter(|&(bang, _)| value[bang + 1..].trim().eq_ignore_ascii_case("important"))
      .map_or(value, |(bang, _)| value[..bang].trim())
}

/// The mode of an `@media` that asks for one color scheme and nothing else,
/// which would apply it in that mode whatever else it asks.
pub(crate) fn classify_media(selector: &str) -> Option<Scope> {
   let query = selector.to_ascii_lowercase();
   let query = query.strip_prefix("@media")?.replace(|c: char| c.is_ascii_whitespace(), "");
   match query.as_str() {
      "(prefers-color-scheme:dark)" => Some(Scope::Dark),
      "(prefers-color-scheme:light)" => Some(Scope::Light),
      _ => None,
   }
}

pub(crate) const MAX_MEDIA_DEPTH: usize = 8;

/// Whether `css` declares a `@shader background` block outside comments.
/// Strings and nested blocks aren't told apart, which only matters for a
/// sheet quoting that text.
#[must_use]
pub fn has_background_shader(css: &str) -> bool {
   let (clean, _) = strip_comments_and_meta(css);
   clean.match_indices("@shader").any(|(at, rule)| {
      let rest = &clean[at + rule.len()..];
      let name = rest.trim_start();
      name.len() < rest.len()
         && name
            .strip_prefix("background")
            .is_some_and(|after| after.starts_with(|c: char| c.is_ascii_whitespace() || c == '{'))
   })
}

/// Parses `.theme.css` into header metadata and scoped custom property maps.
#[must_use]
pub fn parse_css(css: &str) -> ParsedCss {
   let (clean, meta) = strip_comments_and_meta(css);
   let mut parsed = ParsedCss {
      meta,
      ..ParsedCss::default()
   };
   let found_block = parse_blocks(&clean, 0, None, &mut parsed);

   // Support bare `--var: val;` quick-css snippets without a selector block.
   if !found_block {
      parse_declarations(&clean, &mut parsed.root);
   }

   parsed
}

fn parse_blocks(
   clean: &str,
   depth: usize,
   forced_scope: Option<Scope>,
   parsed: &mut ParsedCss,
) -> bool {
   if depth > MAX_MEDIA_DEPTH {
      return false;
   }
   let mut found_block = false;
   for Statement { head, body, .. } in statements(clean, 0).0 {
      let (selector, Some((body, _))) = (head, body) else {
         continue;
      };
      found_block = true;

      // Honor `@media (prefers-color-scheme: dark|light)` up to `MAX_MEDIA_DEPTH`
      // without re-stripping comments, and skip other at-rules.
      if selector.starts_with('@') {
         if depth < MAX_MEDIA_DEPTH
            && body.contains('{')
            && let Some(media_scope) = classify_media(selector)
         {
            let combined = match (forced_scope, media_scope) {
               (None, s) => Some(s),
               (Some(prev), s) if prev == s => Some(s),
               _ => None,
            };
            if let Some(next_scope) = combined {
               parse_blocks(body, depth + 1, Some(next_scope), parsed);
            }
         }
         continue;
      }

      let Some(sel_scope) = classify_selector(selector) else {
         continue;
      };
      let effective = match (forced_scope, sel_scope) {
         (None, s) => Some(s),
         (Some(f), Scope::Both) => Some(f),
         (Some(f), s) if f == s => Some(f),
         _ => None,
      };
      let Some(scope) = effective else {
         continue;
      };
      let target = match scope {
         Scope::Both => &mut parsed.root,
         Scope::Dark => &mut parsed.dark,
         Scope::Light => &mut parsed.light,
      };
      parse_declarations(body, target);
   }
   found_block
}

const MAX_VAR_DEPTH: usize = 16;
const MAX_VAR_BYTES: usize = 16_384;

/// Finds the first ASCII-case-insensitive `var(` call in `s`.
fn find_var_call(s: &str) -> Option<usize> {
   let bytes = s.as_bytes();
   bytes
      .windows(4)
      .position(|w| w.eq_ignore_ascii_case(b"var("))
}

/// Why a `var()` has no value.
enum Unread {
   Why(String),
   /// More than `MAX_VAR_DEPTH` variables deep from where it was read, which
   /// a read from nearer the top may not be, so it is not kept and takes no
   /// fallback.
   Deep,
}

impl Unread {
   fn why(self) -> String {
      match self {
         Self::Why(why) => why,
         Self::Deep => format!("var() is not read more than {MAX_VAR_DEPTH} deep"),
      }
   }
}

/// A mode's variables with `var()` put in, as CSS reads them: one that refers
/// to itself or to one without a value has none, so `var()` takes its
/// fallback.
pub(crate) struct Vars<'a> {
   raw:  &'a BTreeMap<String, String>,
   read: BTreeMap<String, Result<String, String>>,
   /// The least number of variables above it each was too deep under.
   deep: BTreeMap<String, usize>,
   /// The variables being read, each for the one before it.
   open: Vec<String>,
}

impl<'a> Vars<'a> {
   pub(crate) const fn new(raw: &'a BTreeMap<String, String>) -> Self {
      Self {
         raw,
         read: BTreeMap::new(),
         deep: BTreeMap::new(),
         open: Vec::new(),
      }
   }

   /// `text` with each `var(--name, fallback)` put in.
   pub(crate) fn expand(&mut self, text: &str) -> Result<String, String> {
      self.text(text, 0).map_err(Unread::why)
   }

   pub(crate) fn get(&mut self, name: &str) -> Result<String, String> {
      self.value(name).map_err(Unread::why)
   }

   fn value(&mut self, name: &str) -> Result<String, Unread> {
      if let Some(at) = self.open.iter().position(|open| open == name) {
         for name in &self.open[at..] {
            self.read.insert(name.clone(), Err(format!("{name} refers to itself")));
         }
      }
      if let Some(read) = self.read.get(name) {
         return read.clone().map_err(Unread::Why);
      }
      let raw = self.raw.get(name).ok_or_else(|| Unread::Why(format!("no :root defines {name}")))?;
      let above = self.open.len();
      if above >= self.deep.get(name).copied().unwrap_or(MAX_VAR_DEPTH) {
         return Err(Unread::Deep);
      }
      self.open.push(name.to_owned());
      let value = self.text(raw, 0);
      self.open.pop();
      match value {
         Err(Unread::Deep) => {
            self.deep.insert(name.to_owned(), above);
            Err(Unread::Deep)
         },
         value => {
            let value = value.map_err(Unread::why);
            self.read.entry(name.to_owned()).or_insert(value).clone().map_err(Unread::Why)
         },
      }
   }

   /// `text`, inside `nest` fallbacks.
   fn text(&mut self, text: &str, nest: usize) -> Result<String, Unread> {
      if nest == MAX_VAR_DEPTH {
         return Err(Unread::Why(Unread::Deep.why()));
      }
      let mut out = String::with_capacity(text.len());
      let mut rest = text;
      while let Some(at) = find_var_call(rest) {
         out.push_str(&rest[..at]);
         let (inside, after) = split_once(&rest[at + 4..], b')')
            .ok_or_else(|| Unread::Why("`var(` without its `)`".to_owned()))?;
         let (name, fallback) = split_once(inside, b',')
            .map_or((inside, None), |(name, fallback)| (name, Some(fallback)));
         let value = self.value(&name.trim().to_ascii_lowercase());
         out.push_str(&match (value, fallback) {
            (Err(Unread::Why(_)), Some(fallback)) => self.text(fallback.trim(), nest + 1)?,
            (value, _) => value?,
         });
         if out.len() > MAX_VAR_BYTES {
            return Err(Unread::Why(format!("a value longer than {} KB", MAX_VAR_BYTES / 1024)));
         }
         rest = after;
      }
      out.push_str(rest);
      Ok(out)
   }
}

/// Resolves every custom property in `vars`, one without a value as empty.
#[must_use]
pub fn resolve_all_vars(vars: &BTreeMap<String, String>) -> BTreeMap<String, String> {
   let mut resolver = Vars::new(vars);
   vars.keys().map(|key| (key.clone(), resolver.get(key).unwrap_or_default())).collect()
}
