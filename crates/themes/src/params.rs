//! Settings a theme gives with `@param` header tags, which the Themes tab
//! shows for it and saves in `themes.json`.
//!
//! ```text
//! @param speed number 1 0.25..4 Speed
//! @param glow color #ff7a3c Glow
//! @param trails switch on Trails
//! @param mood select calm|wild Mood
//! ```
//!
//! A tag gives a name, a kind, the default (the options of a select, the
//! first being the default), a `min..max` range for a number, then the label.
//! The theme's CSS reads each one as `var(--param-<name>)`: a number as
//! itself, a color as `#rrggbb`, a switch as `1` or `0` and a select as the
//! picked option. A background shader reads them as `sunbird.param.<name>`,
//! which is why names are ones WGSL takes.

use std::collections::BTreeMap;

use serde::{
   Deserialize,
   Serialize,
};
use serde_json::Value;

/// How many parameters a theme may give, and options a select may have.
pub const MAX_PARAMS: usize = 16;
pub const MAX_OPTIONS: usize = 16;
/// How long a name may be.
const MAX_NAME: usize = 32;

/// What `themes.json` keeps for one theme: a value by parameter name, as
/// [`Param::accept`] takes it.
pub type Picked = BTreeMap<String, Value>;

/// One `@param` tag.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Param {
   pub name:  String,
   #[serde(default)]
   pub label: String,
   #[serde(flatten)]
   pub kind:  ParamKind,
}

// `parse` and `push` keep every number finite, so equality is total.
impl Eq for Param {}

/// What a parameter holds, with its default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ParamKind {
   Number {
      default: f64,
      #[serde(default, skip_serializing_if = "Option::is_none")]
      min:     Option<f64>,
      #[serde(default, skip_serializing_if = "Option::is_none")]
      max:     Option<f64>,
   },
   Color {
      #[serde(with = "hex")]
      default: [u8; 3],
   },
   Switch {
      default: bool,
   },
   /// The first option is the default.
   Select {
      options: Vec<String>,
   },
}

impl Param {
   /// The custom property the theme's CSS reads it as.
   #[must_use]
   pub fn var(&self) -> String {
      format!("--param-{}", self.name)
   }

   /// `value` as this parameter holds it: a number kept in its range, a
   /// color as `#rrggbb`, or None when it isn't one this parameter takes.
   #[must_use]
   pub fn accept(&self, value: &Value) -> Option<Value> {
      match &self.kind {
         ParamKind::Number { min, max, .. } => {
            let number = value.as_f64().filter(|number| number.is_finite())?;
            serde_json::Number::from_f64(within(number, *min, *max)).map(Value::Number)
         },
         ParamKind::Color { .. } => {
            value
               .as_str()
               .and_then(parse_hex)
               .map(|color| Value::String(to_hex(color)))
         },
         ParamKind::Switch { .. } => value.as_bool().map(Value::Bool),
         ParamKind::Select { options } => {
            value
               .as_str()
               .filter(|picked| options.iter().any(|option| option == picked))
               .map(|picked| Value::String(picked.to_owned()))
         },
      }
   }

   /// What it holds until something else is picked.
   #[must_use]
   pub fn default_value(&self) -> Value {
      match &self.kind {
         ParamKind::Number { default, .. } => {
            serde_json::Number::from_f64(*default).map_or(Value::Null, Value::Number)
         },
         ParamKind::Color { default } => Value::String(to_hex(*default)),
         ParamKind::Switch { default } => Value::Bool(*default),
         ParamKind::Select { options } => {
            options
               .first()
               .map_or(Value::Null, |option| Value::String(option.clone()))
         },
      }
   }

   /// What it holds with `picked`: the value saved for it when it still
   /// takes that, else its default.
   #[must_use]
   pub fn value(&self, picked: &Picked) -> Value {
      picked
         .get(&self.name)
         .and_then(|value| self.accept(value))
         .unwrap_or_else(|| self.default_value())
   }

   /// What `var(--param-<name>)` gives with `picked`.
   #[must_use]
   pub fn css(&self, picked: &Picked) -> String {
      match self.value(picked) {
         Value::Number(number) => number.to_string(),
         Value::String(text) => text,
         Value::Bool(on) => if on { "1" } else { "0" }.to_owned(),
         _ => String::new(),
      }
   }
}

/// Reads one `@param` tag's value, None when it breaks a rule.
#[must_use]
pub fn parse(value: &str) -> Option<Param> {
   let mut words = value.split_whitespace();
   let name = words.next()?.to_owned();
   let kind = words.next()?.to_ascii_lowercase();
   let first = words.next()?;
   let mut rest: Vec<&str> = words.collect();
   let kind = match kind.as_str() {
      "number" => {
         // A word with a number on either side of ".." is a range, so one
         // that isn't finite refuses the tag instead of joining the label.
         let range = match rest.first().and_then(|word| word.split_once("..")) {
            Some((min, max)) if min.parse::<f64>().is_ok() || max.parse::<f64>().is_ok() => {
               rest.remove(0);
               Some((finite(min)?, finite(max)?))
            },
            _ => None,
         };
         let (min, max) = range.unzip();
         ParamKind::Number {
            default: finite(first)?,
            min,
            max,
         }
      },
      "color" => {
         ParamKind::Color {
            default: parse_hex(first)?,
         }
      },
      "switch" => {
         ParamKind::Switch {
            default: match first.to_ascii_lowercase().as_str() {
               "on" | "true" => true,
               "off" | "false" => false,
               _ => return None,
            },
         }
      },
      "select" => {
         ParamKind::Select {
            options: first.split('|').map(str::to_owned).collect(),
         }
      },
      _ => return None,
   };
   checked(Param {
      name,
      label: rest.join(" "),
      kind,
   })
}

/// Adds `param` to `params` unless it breaks a rule [`parse`] keeps (a
/// `.theme.json` gives it unchecked), its name is taken or there are
/// [`MAX_PARAMS`] already. Returns whether it was added.
pub fn push(params: &mut Vec<Param>, param: Param) -> bool {
   let Some(param) = checked(param) else {
      return false;
   };
   let fits = params.len() < MAX_PARAMS && params.iter().all(|known| known.name != param.name);
   if fits {
      params.push(param);
   }
   fits
}

/// `param` with an empty range dropped, its default in its range and a
/// label, or None when its name or options can't be used.
fn checked(mut param: Param) -> Option<Param> {
   if !identifier(&param.name) {
      return None;
   }
   match &mut param.kind {
      ParamKind::Number { default, min, max } => {
         if !default.is_finite()
            || [*min, *max]
               .into_iter()
               .flatten()
               .any(|end| !end.is_finite())
         {
            return None;
         }
         if let (Some(low), Some(high)) = (*min, *max)
            && low >= high
         {
            (*min, *max) = (None, None);
         }
         *default = within(*default, *min, *max);
      },
      ParamKind::Select { options } => {
         options.retain(|option| !option.is_empty());
         if options.is_empty() || options.len() > MAX_OPTIONS {
            return None;
         }
      },
      ParamKind::Color { .. } | ParamKind::Switch { .. } => {},
   }
   if param.label.trim().is_empty() {
      param.label.clone_from(&param.name);
   }
   Some(param)
}

/// `number` kept between `min` and `max`, either of which may be missing.
fn within(number: f64, min: Option<f64>, max: Option<f64>) -> f64 {
   let number = min.map_or(number, |min| number.max(min));
   max.map_or(number, |max| number.min(max))
}

/// WGSL's keywords and reserved words, sorted. naga refuses each as any
/// name, a struct member's too, so a param named one would break the whole
/// shader. From WGSL's keyword summary (2025-08-09 draft), as naga 30 lists
/// it.
const WGSL_RESERVED: [&str; 172] = [
   "NULL",
   "Self",
   "abstract",
   "active",
   "alias",
   "alignas",
   "alignof",
   "as",
   "asm",
   "asm_fragment",
   "async",
   "attribute",
   "auto",
   "await",
   "become",
   "break",
   "case",
   "cast",
   "catch",
   "class",
   "co_await",
   "co_return",
   "co_yield",
   "coherent",
   "column_major",
   "common",
   "compile",
   "compile_fragment",
   "concept",
   "const",
   "const_assert",
   "const_cast",
   "consteval",
   "constexpr",
   "constinit",
   "continue",
   "continuing",
   "crate",
   "debugger",
   "decltype",
   "default",
   "delete",
   "demote",
   "demote_to_helper",
   "diagnostic",
   "discard",
   "do",
   "dynamic_cast",
   "else",
   "enable",
   "enum",
   "explicit",
   "export",
   "extends",
   "extern",
   "external",
   "fallthrough",
   "false",
   "filter",
   "final",
   "finally",
   "fn",
   "for",
   "friend",
   "from",
   "fxgroup",
   "get",
   "goto",
   "groupshared",
   "highp",
   "if",
   "impl",
   "implements",
   "import",
   "inline",
   "instanceof",
   "interface",
   "layout",
   "let",
   "loop",
   "lowp",
   "macro",
   "macro_rules",
   "match",
   "mediump",
   "meta",
   "mod",
   "module",
   "move",
   "mut",
   "mutable",
   "namespace",
   "new",
   "nil",
   "noexcept",
   "noinline",
   "nointerpolation",
   "non_coherent",
   "noncoherent",
   "noperspective",
   "null",
   "nullptr",
   "of",
   "operator",
   "override",
   "package",
   "packoffset",
   "partition",
   "pass",
   "patch",
   "pixelfragment",
   "precise",
   "precision",
   "premerge",
   "priv",
   "protected",
   "pub",
   "public",
   "readonly",
   "ref",
   "regardless",
   "register",
   "reinterpret_cast",
   "require",
   "requires",
   "resource",
   "restrict",
   "return",
   "self",
   "set",
   "shared",
   "sizeof",
   "smooth",
   "snorm",
   "static",
   "static_assert",
   "static_cast",
   "std",
   "struct",
   "subroutine",
   "super",
   "switch",
   "target",
   "template",
   "this",
   "thread_local",
   "throw",
   "trait",
   "true",
   "try",
   "type",
   "typedef",
   "typeid",
   "typename",
   "typeof",
   "union",
   "unless",
   "unorm",
   "unsafe",
   "unsized",
   "use",
   "using",
   "var",
   "varying",
   "virtual",
   "volatile",
   "wgsl",
   "where",
   "while",
   "with",
   "writeonly",
   "yield",
];

/// A name both CSS and WGSL take, not a WGSL keyword, which can't clash
/// with what a shader's prelude declares.
fn identifier(name: &str) -> bool {
   let mut chars = name.chars();
   name.len() <= MAX_NAME
      && name != "_"
      && !name.starts_with("__")
      && chars
         .next()
         .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
      && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
      && WGSL_RESERVED.binary_search(&name).is_err()
}

fn finite(word: &str) -> Option<f64> {
   word.parse::<f64>().ok().filter(|value| value.is_finite())
}

/// `#rgb` or `#rrggbb`.
#[must_use]
pub fn parse_hex(word: &str) -> Option<[u8; 3]> {
   let hex = word.trim().strip_prefix('#')?;
   let digits: String = match hex.len() {
      3 => hex.chars().flat_map(|c| [c, c]).collect(),
      6 => hex.to_owned(),
      _ => return None,
   };
   if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
      return None;
   }
   let [_, r, g, b] = u32::from_str_radix(&digits, 16).ok()?.to_be_bytes();
   Some([r, g, b])
}

/// `#rrggbb`.
#[must_use]
pub fn to_hex([r, g, b]: [u8; 3]) -> String {
   format!("#{r:02x}{g:02x}{b:02x}")
}

mod hex {
   use serde::{
      Deserialize,
      Deserializer,
      Serializer,
   };

   #[expect(
      clippy::trivially_copy_pass_by_ref,
      reason = "serde's `with` hands a reference"
   )]
   pub fn serialize<S: Serializer>(color: &[u8; 3], out: S) -> Result<S::Ok, S::Error> {
      out.serialize_str(&super::to_hex(*color))
   }

   pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<[u8; 3], D::Error> {
      let text = String::deserialize(input)?;
      super::parse_hex(&text).ok_or_else(|| serde::de::Error::custom("not a #rrggbb color"))
   }
}

#[cfg(test)]
mod tests {
   use serde_json::json;

   use super::{
      MAX_PARAMS,
      Param,
      ParamKind,
      Picked,
      WGSL_RESERVED,
      parse,
      push,
   };

   fn param(tag: &str) -> Param {
      parse(tag).unwrap_or_else(|| panic!("{tag} should parse"))
   }

   #[test]
   fn reads_each_kind() {
      assert_eq!(
         param("speed number 1 0.25..4 Speed up").kind,
         ParamKind::Number {
            default: 1.0,
            min:     Some(0.25),
            max:     Some(4.0),
         }
      );
      assert_eq!(param("speed number 1 0.25..4 Speed up").label, "Speed up");
      assert_eq!(param("glow color #f80 Glow").kind, ParamKind::Color {
         default: [0xFF, 0x88, 0x00],
      });
      assert_eq!(param("trails switch on").kind, ParamKind::Switch {
         default: true,
      });
      assert_eq!(param("trails switch on").label, "trails");
      assert_eq!(
         param("mood select calm|wild Mood").kind,
         ParamKind::Select {
            options: vec!["calm".to_owned(), "wild".to_owned()],
         }
      );
   }

   #[test]
   fn keeps_a_number_in_its_range() {
      assert_eq!(param("x number 9 0..4").kind, ParamKind::Number {
         default: 4.0,
         min:     Some(0.0),
         max:     Some(4.0),
      });
      // An empty range is no range, and the label keeps its words.
      let empty = param("x number 2 4..1 Two words");
      assert_eq!(empty.kind, ParamKind::Number {
         default: 2.0,
         min:     None,
         max:     None,
      });
      assert_eq!(empty.label, "Two words");
      // Dots without a number are words.
      assert_eq!(param("x number 2 Wait... longer").label, "Wait... longer");
   }

   #[test]
   fn refuses_wgsl_keywords_as_names() {
      assert!(WGSL_RESERVED.is_sorted(), "binary_search needs it sorted");
      for name in [
         "active", "const", "default", "filter", "if", "loop", "NULL", "self", "Self", "switch",
         "target", "type",
      ] {
         assert!(
            parse(&format!("{name} number 1")).is_none(),
            "{name} should be refused"
         );
      }
      assert!(parse("filters number 1").is_some());
   }

   #[test]
   fn refuses_what_it_cant_read() {
      for tag in [
         "",
         "speed",
         "speed number",
         "speed number fast",
         "speed number inf",
         "speed number 1 0..inf Speed",
         "speed number 1 -inf..1 Speed",
         "speed number 1 ..5 Speed",
         "speed number 1 0.. Speed",
         "speed number 1 0..nan Speed",
         "9lives number 1",
         "my-speed number 1",
         "__x number 1",
         "_ number 1",
         "glow color red",
         "glow color #12345",
         "glow color #ggg",
         "trails switch maybe",
         "mood select |",
         "speed kind 1",
      ] {
         assert!(parse(tag).is_none(), "{tag:?} should be refused");
      }
      let many = (0..=16)
         .map(|n| n.to_string())
         .collect::<Vec<_>>()
         .join("|");
      assert!(parse(&format!("mood select {many}")).is_none());
   }

   #[test]
   fn push_keeps_the_first_of_a_name_and_a_limit() {
      let mut params = Vec::new();
      assert!(push(&mut params, param("a number 1")));
      assert!(!push(&mut params, param("a switch on")));
      for n in 1..MAX_PARAMS {
         assert!(push(&mut params, param(&format!("p{n} switch on"))));
      }
      assert!(!push(&mut params, param("late switch on")));
      assert_eq!(params.len(), MAX_PARAMS);
      assert!(!push(&mut params, Param {
         name:  "bad name".to_owned(),
         label: String::new(),
         kind:  ParamKind::Switch { default: true },
      }));
   }

   #[test]
   fn values_fall_back_to_the_default() {
      let speed = param("speed number 1 0..4");
      let glow = param("glow color #ff7a3c");
      let trails = param("trails switch off");
      let mood = param("mood select calm|wild");
      let mut picked = Picked::new();
      assert_eq!(speed.css(&picked), "1.0");
      assert_eq!(glow.css(&picked), "#ff7a3c");
      assert_eq!(trails.css(&picked), "0");
      assert_eq!(mood.css(&picked), "calm");
      picked.insert("speed".to_owned(), json!(9));
      picked.insert("glow".to_owned(), json!("#ABC"));
      picked.insert("trails".to_owned(), json!(true));
      picked.insert("mood".to_owned(), json!("wild"));
      assert_eq!(speed.css(&picked), "4.0");
      assert_eq!(glow.css(&picked), "#aabbcc");
      assert_eq!(trails.css(&picked), "1");
      assert_eq!(mood.css(&picked), "wild");
      // What a parameter doesn't take, as after the theme changed it.
      picked.insert("speed".to_owned(), json!("fast"));
      picked.insert("glow".to_owned(), json!(3));
      picked.insert("trails".to_owned(), json!("on"));
      picked.insert("mood".to_owned(), json!("gone"));
      assert_eq!(speed.css(&picked), "1.0");
      assert_eq!(glow.css(&picked), "#ff7a3c");
      assert_eq!(trails.css(&picked), "0");
      assert_eq!(mood.css(&picked), "calm");
   }

   #[test]
   fn round_trips_as_json() {
      for tag in [
         "speed number 1 0.25..4 Speed",
         "free number -2",
         "glow color #ff7a3c Glow",
         "trails switch on Trails",
         "mood select calm|wild Mood",
      ] {
         let param = param(tag);
         let text = serde_json::to_string(&param).expect("serializes");
         assert_eq!(
            serde_json::from_str::<Param>(&text).expect("deserializes"),
            param
         );
      }
      assert_eq!(
         serde_json::to_value(param("glow color #ff7a3c Glow")).expect("serializes"),
         json!({ "name": "glow", "label": "Glow", "kind": "color", "default": "#ff7a3c" })
      );
   }
}
