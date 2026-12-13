//! Rules, the ones derived from them, and the index that finds an element's
//! candidates.

use std::{
   collections::{
      HashMap,
      HashSet,
   },
   sync::Arc,
};

use crate::elements::{
   props::{
      Block,
      Prop,
   },
   selector::{
      NameSet,
      Selector,
      Target,
   },
};

/// One selector and one block of declarations.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
   pub selector: Selector,
   /// The plain names the selector needs on an element's path.
   pub required: NameSet,
   pub block:    Block,
   /// Shared by the selectors of a list that take the same.
   pub props:    Arc<[Prop]>,
}

impl Rule {
   pub(crate) fn new(selector: Selector, block: Block, props: Arc<[Prop]>) -> Self {
      Self {
         required: NameSet::required(&selector),
         selector,
         block,
         props,
      }
   }

   #[must_use]
   pub fn target(&self) -> Target {
      self.selector.target()
   }

   fn colors(&self) -> impl Iterator<Item = &Prop> {
      self.props.iter().filter(|prop| matches!(prop, Prop::TextColor(_)))
   }
}

/// `rules`, each followed by what a theme means by a container's `color` and
/// an icon's: most of Discord's components bring their own text and icon
/// colors, so a container's color also goes to the text painted inside it,
/// and an `svg`'s to icons however they are drawn. Painted after the hovered
/// style, so not where a `:hover` of the same selector sets a color.
pub(crate) fn with_derived(rules: Vec<Rule>) -> Vec<Rule> {
   let hovered = rules
      .iter()
      .filter(|rule| rule.block == Block::Hover && rule.colors().next().is_some())
      .map(|rule| rule.selector.clone())
      .collect::<HashSet<_>>();
   let derived = |rule: &Rule| {
      let ending = match rule.target() {
         Target::Div => Target::Text,
         Target::Svg => Target::Icon,
         _ => return None,
      };
      let colors = rule.colors().cloned().collect::<Arc<[Prop]>>();
      if rule.block == Block::Hover || colors.is_empty() || hovered.contains(&rule.selector) {
         return None;
      }
      Some(Rule::new(rule.selector.painted(ending)?, Block::Set, colors))
   };
   rules
      .into_iter()
      .flat_map(|rule| {
         let derived = derived(&rule);
         std::iter::once(rule).chain(derived)
      })
      .collect()
}

/// The rules that can apply to an element, found from the element alone: a
/// rule's last part says which elements it can end at, so rules are filed
/// under it, as browsers do with CSS.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
   /// Container rules whose last part is a plain ID.
   by_name:  HashMap<Box<[u8]>, Vec<u32>>,
   /// Container rules any named container may match: `*` patterns and `div`.
   patterns: Vec<u32>,
   /// Container rules a container without an ID may match: those ending in `div`.
   divs:     Vec<u32>,
   /// The other rules, by what they end in.
   others:   Vec<(Target, u32)>,
}

impl Index {
   #[must_use]
   pub(crate) fn new(rules: &[Rule]) -> Self {
      let mut index = Self::default();
      for (number, rule) in (0u32..).zip(rules) {
         let last = rule.selector.last();
         if last.target != Target::Div {
            index.others.push((last.target, number));
            continue;
         }
         match last.pattern() {
            None => {
               index.divs.push(number);
               index.patterns.push(number);
            },
            Some(pattern) if pattern.contains(&b'*') => index.patterns.push(number),
            Some(pattern) => index.by_name.entry(pattern.into()).or_default().push(number),
         }
      }
      index
   }

   /// The container rules that could end at a container with this name
   /// (empty: it has none), in the order they apply in.
   pub fn candidates<'a>(&'a self, name: &[u8]) -> impl Iterator<Item = u32> + use<'a> {
      let (mut exact, mut patterns) = match name {
         [] => (&[][..], &self.divs[..]),
         _ => (self.by_name.get(name).map_or(&[][..], Vec::as_slice), &self.patterns[..]),
      };
      std::iter::from_fn(move || {
         let next = match (exact.first(), patterns.first()) {
            (Some(a), Some(b)) if b < a => &mut patterns,
            (Some(_), _) => &mut exact,
            (None, _) => &mut patterns,
         };
         let (&first, rest) = next.split_first()?;
         *next = rest;
         Some(first)
      })
   }

   /// The rules ending in `target`, which is not a container.
   pub fn ending_in(&self, target: Target) -> impl Iterator<Item = u32> + '_ {
      self
         .others
         .iter()
         .filter(move |&&(ends, _)| ends == target)
         .map(|&(_, number)| number)
   }

   #[must_use]
   pub fn any_ending_in(&self, target: Target) -> bool {
      self.ending_in(target).next().is_some()
   }

   #[must_use]
   pub fn has_containers(&self) -> bool {
      !self.by_name.is_empty() || !self.patterns.is_empty()
   }
}

#[cfg(test)]
mod tests {
   use super::*;
   use crate::ThemeSpec;

   #[test]
   fn rules_are_filed_under_the_name_they_end_in_and_kept_in_order() {
      let rules = ["#a", "#b > div", "#c", "#a:not(:first-child)", "#x*"]
         .map(|text| Rule::new(Selector::parse(text).expect(text), Block::Set, Arc::default()));
      let index = Index::new(&rules);
      let candidates = |name: &[u8]| index.candidates(name).collect::<Vec<_>>();
      assert_eq!(candidates(b"a"), [0, 1, 3, 4]);
      assert_eq!(candidates(b"zzz"), [1, 4]);
      assert_eq!(candidates(b""), [1]);
   }

   #[test]
   fn a_container_color_also_goes_to_its_text_and_an_icon_color_to_its_icons() {
      let rules = ThemeSpec::parse_css(
         "#tag { color: #fff; }\n#tag > svg { color: #fff; }\n#tag > div:nth-child(2) { color: \
          #fff; }\n#tag svg:first-child { color: #fff; }\n#hover { color: #fff; }\n#hover:hover \
          { color: #f00; }",
      )
      .elements()
      .dark
      .rules;
      let selectors = rules.iter().map(|rule| &rule.selector).collect::<Vec<_>>();
      let want = ["#tag", "#tag::text", "#tag > svg", "#tag > ::icon", "#tag > div:nth-child(2)"]
         .into_iter()
         .chain(["#tag svg:first-child", "#hover", "#hover"])
         .map(|text| Selector::parse(text).expect(text))
         .collect::<Vec<_>>();
      assert_eq!(selectors, want.iter().collect::<Vec<_>>());
   }
}
