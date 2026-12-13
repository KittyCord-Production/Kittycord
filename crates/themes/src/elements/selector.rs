//! Selectors and the element paths they match.
//!
//! While Discord lays out or paints an element, the window holds the stack of
//! element IDs from the root down to it. That stack, with a level for each
//! container that has no ID, is the element's path, and a selector matches
//! the path as a CSS selector matches a DOM path: IDs work like classes,
//! component type names like tag names.

use crate::read::{
   bare,
   split_once,
};

/// What the last part of a selector stands for, which decides when its rule
/// is applied and what it can set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
   /// GPUI's general container, styled as it is laid out.
   Div,
   /// A flat icon, styled as it is laid out.
   Svg,
   /// Any other layout box, as the layout engine gets it.
   Node,
   /// Text painted inside an element.
   Text,
   /// An image painted inside an element.
   Image,
   /// A flat icon painted inside an element, however it was drawn.
   Icon,
   /// A background or border painted inside an element.
   Box,
   /// An element of the theme's own, first among the element's children.
   Before,
   /// An element of the theme's own, last among the element's children.
   After,
}

impl Target {
   const WORDS: [(&str, Self); 8] = [
      ("svg", Self::Svg),
      ("node", Self::Node),
      ("::text", Self::Text),
      ("::image", Self::Image),
      ("::icon", Self::Icon),
      ("::box", Self::Box),
      ("::before", Self::Before),
      ("::after", Self::After),
   ];

   fn named(word: &str) -> Self {
      Self::WORDS
         .iter()
         .find(|(name, _)| *name == word)
         .map_or(Self::Div, |&(_, target)| target)
   }

   pub(crate) fn word(self) -> &'static str {
      Self::WORDS
         .iter()
         .find(|&&(_, target)| target == self)
         .map_or("div", |&(name, _)| name)
   }

   /// Found while painting, by names alone.
   #[must_use]
   pub const fn painted(self) -> bool {
      matches!(
         self,
         Self::Text | Self::Image | Self::Icon | Self::Box | Self::Before | Self::After
      )
   }

   /// An element the theme adds rather than one of Discord's.
   #[must_use]
   pub const fn added(self) -> bool {
      matches!(self, Self::Before | Self::After)
   }

   /// What a path ends in where this is found: an added element is found by
   /// names, as what its element paints is.
   const fn found_as(self) -> Self {
      if self.added() { Self::Box } else { self }
   }
}

/// Where an element sits among its parent's children, counted from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Position {
   Nth(u32),
   NthLast(u32),
   Odd,
   Even,
}

impl Position {
   const fn holds(self, place: Option<(u32, u32)>) -> bool {
      let Some((index, count)) = place else {
         return false;
      };
      match self {
         Self::Nth(n) => index == n,
         Self::NthLast(n) => count >= index && count - index + 1 == n,
         Self::Odd => index % 2 == 1,
         Self::Even => index % 2 == 0,
      }
   }
}

/// What a part asks of a level's name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Name {
   /// Nothing: an icon, a layout node, something painted, or a `:not()` that
   /// names nothing.
   Any,
   /// `div`: a container, with an ID or without.
   Container,
   /// An ID (`#dm-list`, kept as `dm-list`) or a type name (kept whole, or as
   /// `::Avatar` when written by its last part). `*` is any run of
   /// characters, and alone any name.
   Pattern(Box<[u8]>),
}

impl Name {
   fn matches(&self, level: &Level<'_>) -> bool {
      match self {
         Self::Any => true,
         Self::Container => level.target == Target::Div && level.container,
         Self::Pattern(pattern) => {
            level.target == Target::Div
               && !level.name.is_empty()
               && name_matches(pattern, level.name)
         },
      }
   }
}

/// The simple tests of one part, which all hold of one level.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Tests {
   pub(crate) name:     Name,
   pub(crate) position: Option<Position>,
   /// `[id]`: a container that has an ID.
   pub(crate) id:       bool,
}

impl Tests {
   const fn named(name: Name) -> Self {
      Self {
         name,
         position: None,
         id: false,
      }
   }

   fn hold(&self, level: &Level<'_>) -> bool {
      self.name.matches(level)
         && (!self.id || level.container && !level.name.is_empty())
         && self.position.is_none_or(|position| position.holds(level.place))
   }

   /// One position or `[id]` from the front of `rest`, and what follows it.
   fn take<'a>(&mut self, rest: &'a str, token: &str) -> Result<&'a str, String> {
      if let Some(inside) = rest.strip_prefix('[') {
         let (inside, after) = inside
            .split_once(']')
            .ok_or_else(|| format!("{token:?}: `[` without its `]`"))?;
         if inside.trim() != "id" || self.id {
            return Err(format!(
               "{token:?}: the one attribute is `[id]`, a container that has an ID"
            ));
         }
         self.id = true;
         return Ok(after);
      }
      let end = rest
         .char_indices()
         .skip(1)
         .find(|&(_, c)| matches!(c, ':' | '[' | '('))
         .map_or(rest.len(), |(at, _)| at);
      let (word, after) = rest.split_at(end);
      let (argument, after) = match after.strip_prefix('(') {
         Some(inside) => {
            let (argument, after) = split_once(inside, b')')
               .ok_or_else(|| format!("{token:?}: `(` without its `)`"))?;
            (Some(argument.trim()), after)
         },
         None => (None, after),
      };
      let number = |text: &str| {
         text
            .parse::<u32>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| format!("{token:?}: a position is a number from 1, `odd` or `even`"))
      };
      let position = match (word, argument) {
         (":first-child", None) => Position::Nth(1),
         (":last-child", None) => Position::NthLast(1),
         (":nth-child", Some("odd")) => Position::Odd,
         (":nth-child", Some("even")) => Position::Even,
         (":nth-child", Some(n)) => Position::Nth(number(n)?),
         (":nth-last-child", Some(n)) => Position::NthLast(number(n)?),
         (":not", Some(_)) => return Err(format!("{token:?}: `:not()` holds no `:not()`")),
         _ => {
            return Err(format!(
               "{token:?}: the words after a colon are :first-child, :last-child, \
                :nth-child(n), :nth-last-child(n) and :not(…), and :hover at the end"
            ));
         },
      };
      if self.position.replace(position).is_some() {
         return Err(format!("{token:?}: one position to a part"));
      }
      Ok(after)
   }
}

/// One part of a selector: what it names, whether it sits directly under the
/// part before (`>`), and what it must not be.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Part {
   pub(crate) target: Target,
   pub(crate) child:  bool,
   pub(crate) tests:  Tests,
   pub(crate) not:    Vec<Tests>,
}

impl Part {
   /// The name pattern it asks for, if it is a named container.
   pub(crate) const fn pattern(&self) -> Option<&[u8]> {
      match &self.tests.name {
         Name::Pattern(pattern) => Some(pattern),
         _ => None,
      }
   }

   fn matches(&self, level: &Level<'_>) -> bool {
      self.target.found_as() == level.target
         && self.tests.hold(level)
         && !self.not.iter().any(|not| not.hold(level))
   }

   fn by_name(&self) -> bool {
      std::iter::once(&self.tests)
         .chain(&self.not)
         .all(|tests| tests.position.is_none() && !tests.id)
   }
}

/// A selector: its parts, the element it styles last.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Selector {
   parts: Vec<Part>,
}

impl Selector {
   /// The longest a selector may be, since it is matched each frame. The
   /// longest of Midnight and system24 is 81 bytes.
   const LONGEST: usize = 1024;

   /// Reads `select`, refusing what CSS would read as something else.
   pub(crate) fn parse(select: &str) -> Result<Self, String> {
      if select.len() > Self::LONGEST {
         return Err(format!("a selector is at most {} bytes", Self::LONGEST));
      }
      let mut parts = Vec::new();
      let mut child = false;
      for word in words(select) {
         if word == ">" {
            if child || parts.is_empty() {
               return Err(format!("{select:?}: `>` needs an element on both sides"));
            }
            child = true;
            continue;
         }
         parts.push(part(word, child)?);
         child = false;
      }
      let Some((last, above)) = parts.split_last_mut() else {
         return Err(format!("{select:?} is empty"));
      };
      if child {
         return Err(format!("{select:?}: `>` needs an element on both sides"));
      }
      if above.iter().any(|part| part.target != Target::Div) {
         return Err(format!(
            "{select:?}: `svg`, `node` and a part that starts with `::` go last"
         ));
      }
      if last.target == Target::Div && last.pattern().is_some_and(type_name) {
         return Err(format!(
            "{select:?}: a component type name is never what a rule styles: style what it \
             paints (`Avatar::image`) or a container inside it (`Avatar > div`)"
         ));
      }
      if last.target.added() {
         if above.is_empty() {
            return Err(format!(
               "{select:?}: `{}` needs the element it is added to in front",
               last.target.word()
            ));
         }
         last.child = true;
      }
      if last.target.painted() && !by_names(&parts) {
         return Err(format!(
            "{select:?}: what is painted is found by names alone, without `div`, icons or \
             positions"
         ));
      }
      Ok(Self { parts })
   }

   /// What its element paints as `ending`, `::text` or `::icon`, where that
   /// is found by names alone: a container's, or the icon an `svg` is.
   pub(crate) fn painted(&self, ending: Target) -> Option<Self> {
      let mut parts = self.parts.clone();
      let child = match self.target() {
         Target::Svg => parts.pop().filter(|svg| svg.by_name() && svg.not.is_empty())?.child,
         _ => false,
      };
      parts.push(Part {
         target: ending,
         child,
         tests:  Tests::named(Name::Any),
         not:    Vec::new(),
      });
      by_names(&parts).then_some(Self { parts })
   }

   pub(crate) fn target(&self) -> Target {
      self.last().target
   }

   pub(crate) fn last(&self) -> &Part {
      &self.parts[self.parts.len() - 1]
   }

   /// Whether it matches the element `path` ends at.
   #[must_use]
   pub fn matches(&self, path: &[Level<'_>]) -> bool {
      let last = self.parts.len() - 1;
      path.len().checked_sub(1).is_some_and(|level| {
         matches!(find(&self.parts, last, path, level), Found::Yes)
      })
   }
}

/// Whether every part is a plain name, but the last, which may name nothing.
fn by_names(parts: &[Part]) -> bool {
   parts.split_last().is_some_and(|(last, above)| {
      above.iter().all(|part| part.pattern().is_some() && part.by_name()) && last.by_name()
   })
}

/// How the search for `parts[..=at]` ending at one level came out.
enum Found {
   Yes,
   NotHere,
   /// Not here nor at any level above: ends the searches that called it, so
   /// that each `div` or `*` does not multiply the work by the path's depth.
   Nowhere,
}

/// A space is anywhere above, `>` the level directly above. A path read while
/// painting holds names only, so there `>` reaches the next name.
fn find(parts: &[Part], at: usize, path: &[Level<'_>], level: usize) -> Found {
   if !parts[at].matches(&path[level]) {
      return Found::NotHere;
   }
   if at == 0 {
      return Found::Yes;
   }
   if parts[at].child {
      return level
         .checked_sub(1)
         .map_or(Found::Nowhere, |above| find(parts, at - 1, path, above));
   }
   for above in (0..level).rev() {
      match find(parts, at - 1, path, above) {
         Found::NotHere => {},
         found => return found,
      }
   }
   Found::Nowhere
}

fn part(token: &str, child: bool) -> Result<Part, String> {
   let (word, mut rest) = head(token);
   if word.is_empty() {
      return Err(format!(
         "{token:?}: a part starts with an `#id`, a type name, `*` or `div`"
      ));
   }
   let target = Target::named(word);
   let mut tests = Tests::named(match target {
      Target::Div => named(word, token)?,
      _ => Name::Any,
   });
   let mut not = Vec::new();
   while !rest.is_empty() {
      rest = match rest.strip_prefix(":not(").map(|inside| split_once(inside, b')')) {
         Some(Some((inside, after))) => {
            not.push(negated(inside, token)?);
            after
         },
         Some(None) => return Err(format!("{token:?}: `:not(` without its `)`")),
         None => tests.take(rest, token)?,
      };
   }
   let part = Part {
      target,
      child,
      tests,
      not,
   };
   if target != Target::Div && std::iter::once(&part.tests).chain(&part.not).any(|t| t.id) {
      return Err(format!("{token:?}: `[id]` asks whether a container has an ID"));
   }
   Ok(part)
}

/// What one `:not(…)` holds: one part without combinators, its name optional.
fn negated(inside: &str, token: &str) -> Result<Tests, String> {
   if inside.contains(',') {
      return Err(format!("{token:?}: `:not(a, b)` is written `:not(a):not(b)`"));
   }
   if words(inside).len() != 1 || inside.trim() != inside {
      return Err(format!(
         "{token:?}: `:not()` holds one part, without spaces or `>`"
      ));
   }
   let (word, mut rest) = head(inside);
   let name = match (word, Target::named(word)) {
      ("", _) => Name::Any,
      (_, Target::Div) => named(word, token)?,
      _ => {
         return Err(format!(
            "{token:?}: `:not()` takes a name, `div`, `[id]` or a position"
         ));
      },
   };
   let mut tests = Tests::named(name);
   while !rest.is_empty() {
      rest = tests.take(rest, token)?;
   }
   Ok(tests)
}

/// A part's head, up to its first `[` or single colon (a type name's `::` is
/// part of it), and the tests after.
fn head(token: &str) -> (&str, &str) {
   let bytes = token.as_bytes();
   let mut at = 0;
   while at < bytes.len() && bytes[at] != b'[' {
      if bytes[at] == b':' {
         if bytes.get(at + 1) != Some(&b':') {
            break;
         }
         at += 1;
      }
      at += 1;
   }
   token.split_at(at)
}

/// What a part's head names, or what CSS would read it as instead.
fn named(word: &str, token: &str) -> Result<Name, String> {
   let ending = word
      .rsplit_once("::")
      .map(|(_, ending)| ending)
      .filter(|ending| ending.starts_with(|c: char| c.is_ascii_lowercase() || c == '-'));
   let why = if let Some(bare) = word.strip_prefix('.') {
      format!("there are no classes: an ID is written `#{bare}`")
   } else if word.contains(['+', '~']) {
      "there are no sibling combinators: a path holds an element's ancestors".to_owned()
   } else if let Some(ending) = ending {
      format!("`::{ending}` is not an ending here; the endings go last")
   } else if let Some(id) = word.strip_prefix('#').filter(|id| !id.is_empty()) {
      if id.contains(['#', ':']) {
         format!("{id:?} is not an ID")
      } else {
         return Ok(Name::Pattern(id.as_bytes().into()));
      }
   } else if let Some((_, id)) = word.rsplit_once('#') {
      format!("an ID stands alone: `#{id}`")
   } else if word == "div" {
      return Ok(Name::Container);
   } else if word == "*" || word.contains("::") {
      return Ok(Name::Pattern(word.as_bytes().into()));
   } else if word.starts_with(|c: char| c.is_ascii_uppercase()) {
      return Ok(Name::Pattern(format!("::{word}").into_bytes().into()));
   } else if word == "img" {
      "the images an element paints are `x::image`".to_owned()
   } else {
      format!(
         "an ID is written `#{word}`; a bare word is `div`, `svg`, `node` or a component type \
          name such as `Avatar`"
      )
   };
   Err(format!("{token:?}: {why}"))
}

/// The words of a selector: each element, `>` on its own, and an ending in
/// `::` apart from the element it follows (`#x::image` is `#x`, `::image`).
fn words(select: &str) -> Vec<&str> {
   let ending = |word: &str| {
      Target::WORDS
         .iter()
         .map(|&(name, _)| name)
         .find(|name| name.starts_with("::") && word.len() > name.len() && word.ends_with(name))
         .map_or(0, str::len)
   };
   let mut words = Vec::new();
   let mut start = 0;
   let cuts = bare(select).filter(|&(_, byte)| byte.is_ascii_whitespace() || byte == b'>');
   for (at, byte) in cuts.chain([(select.len(), b' ')]) {
      let word = &select[start..at];
      start = at + 1;
      if !word.is_empty() {
         let (element, painted) = word.split_at(word.len() - ending(word));
         words.push(element);
         if !painted.is_empty() {
            words.push(painted);
         }
      }
      if byte == b'>' {
         words.push(">");
      }
   }
   words
}

/// One level of an element's path: a name (an ID or a type name), or an
/// empty name for a container without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level<'a> {
   pub name:      &'a [u8],
   /// The element's position among its parent's children and their number.
   pub place:     Option<(u32, u32)>,
   pub target:    Target,
   /// A container's own level, as opposed to a name a component pushed.
   pub container: bool,
}

impl Level<'_> {
   pub const EMPTY: Self = Level {
      name:      &[],
      place:     None,
      target:    Target::Div,
      container: true,
   };
}

fn glob(pattern: &[u8], text: &[u8]) -> bool {
   let (mut p, mut t, mut star, mut mark) = (0, 0, None, 0);
   while t < text.len() {
      if p < pattern.len() && pattern[p] != b'*' && pattern[p] == text[t] {
         p += 1;
         t += 1;
      } else if p < pattern.len() && pattern[p] == b'*' {
         star = Some(p);
         mark = t;
         p += 1;
      } else if let Some(star) = star {
         p = star + 1;
         mark += 1;
         t = mark;
      } else {
         return false;
      }
   }
   pattern[p..].iter().all(|&b| b == b'*')
}

/// A Rust type name, which an ID never is: it holds `::`.
fn type_name(name: &[u8]) -> bool {
   last_part(name).is_some()
}

/// Where the last part of a type name begins, with its `::`.
fn last_part(name: &[u8]) -> Option<usize> {
   name.windows(2).rposition(|pair| pair == b"::")
}

/// A pattern matches a name of its own kind: an ID an ID, a type name a type
/// name whole or by its last part. `*` alone matches any name.
fn name_matches(pattern: &[u8], name: &[u8]) -> bool {
   match (type_name(pattern), last_part(name)) {
      _ if pattern == b"*" => true,
      (false, None) => glob(pattern, name),
      (true, Some(at)) => glob(pattern, name) || glob(pattern, &name[at..]),
      _ => false,
   }
}

/// A Bloom filter over the names on a path, 256 bits, two per name, so that
/// a rule whose names are not all on an element's path is turned away before
/// the path is read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NameSet([u64; 4]);

impl NameSet {
   fn insert(&mut self, name: &[u8]) {
      let hash = name.iter().fold(0xCBF2_9CE4_8422_2325_u64, |hash, &byte| {
         (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
      });
      for bit in [hash & 255, hash >> 32 & 255] {
         self.0[(bit >> 6) as usize] |= 1 << (bit & 63);
      }
   }

   /// Adds a path's name the ways a part can match it: whole, and a type
   /// name by its last part.
   pub fn insert_name(&mut self, name: &[u8]) {
      self.insert(name);
      if let Some(at) = last_part(name) {
         self.insert(&name[at..]);
      }
   }

   /// The plain names a selector needs on the path, outside `:not()`.
   pub(crate) fn required(selector: &Selector) -> Self {
      let mut set = Self::default();
      for pattern in selector.parts.iter().filter_map(Part::pattern) {
         if !pattern.contains(&b'*') {
            set.insert(pattern);
         }
      }
      set
   }

   #[must_use]
   pub fn contains(&self, other: &Self) -> bool {
      self.0.iter().zip(&other.0).all(|(have, need)| have & need == *need)
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   fn named(name: &str) -> Level<'_> {
      Level {
         name: name.as_bytes(),
         ..Level::EMPTY
      }
   }

   fn at(level: Level<'_>, index: u32, count: u32) -> Level<'_> {
      Level {
         place: Some((index, count)),
         ..level
      }
   }

   #[test]
   fn selectors_match_paths_as_css_matches_the_dom() {
      let nav = [named("app"), Level::EMPTY, named("nav")];
      let child = [named("app"), at(Level::EMPTY, 2, 4)];
      let avatar = [named("mana::avatar::Avatar"), named("face")];
      let painted = [named("app"), named("nav"), Level {
         target: Target::Box,
         ..Level::EMPTY
      }];
      for (select, path, want) in [
         ("#app #nav", &nav[..], true),
         ("#app > #nav", &nav, false),
         ("#app > div > #nav", &nav, true),
         ("div #nav", &nav, true),
         ("#nav #app", &nav, false),
         ("#app > div", &child, true),
         ("#app > div[id]", &child, false),
         ("#app > div:not([id])", &child, true),
         ("div[id] > div", &child, true),
         ("#app > div:nth-child(2)", &child, true),
         ("#app > div:nth-last-child(3)", &child, true),
         ("#app > div:nth-child(even)", &child, true),
         ("#app > div:first-child", &child, false),
         ("#app > div:not(:first-child)", &child, true),
         ("Avatar > #face", &avatar, true),
         ("mana::avatar::Avatar #face", &avatar, true),
         ("#Avatar #face", &avatar, false),
         ("* > #face", &avatar, true),
         ("#fa*", &avatar, true),
         ("#app #nav::box", &painted, true),
         ("#nav::after", &painted, true),
         ("#app::after", &painted, false),
         ("#app::box", &painted, true),
      ] {
         let selector = Selector::parse(select).expect(select);
         assert_eq!(selector.matches(path), want, "{select}");
      }
   }

   #[test]
   fn what_css_reads_as_something_else_is_refused_with_why() {
      for (select, why) in [
         ("#a > ", "both sides"),
         ("#a:hover:first", "after a colon"),
         ("#a::text #b", "go last"),
         ("::after", "in front"),
         ("#a[data-x]", "`[id]`"),
         ("#a:not(#b,#c)", "`:not(a):not(b)`"),
         ("#a[id]é", "after a colon"),
         ("#a:nth-child(2)é", "after a colon"),
         ("#a:not(:first-child)é", "after a colon"),
      ] {
         let err = Selector::parse(select).expect_err(select);
         assert!(err.contains(why), "{select}: {err}");
      }
   }

   #[test]
   fn names_a_rule_needs_are_known_before_the_path_is_read() {
      let selector = Selector::parse("#app > div #nav").expect("selector");
      let mut path = NameSet::default();
      path.insert_name(b"app");
      assert!(!path.contains(&NameSet::required(&selector)));
      path.insert_name(b"nav");
      assert!(path.contains(&NameSet::required(&selector)));
   }
}
