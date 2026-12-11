//! Slash command parameters a plugin declares, and the values a command is
//! run with: typed out after `/name` on mobile, or picked through the options
//! Desktop draws from Discord's application command index.

/// The most options Discord lists for one command.
const MAX_PARAMETERS: usize = 25;
/// Discord's limit on an option's name.
const MAX_NAME: usize = 32;
/// Discord's limit on an option's description.
const MAX_DESCRIPTION: usize = 100;

/// What a parameter takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParameterKind {
   #[default]
   Text,
   Integer,
   Number,
   Boolean,
   User,
   Channel,
   Role,
   /// A user or a role.
   Mentionable,
   /// A file, which desktop asks for once the command runs.
   Attachment,
}

impl ParameterKind {
   /// Discord's application command option type.
   #[must_use]
   pub const fn discord_type(self) -> u8 {
      match self {
         Self::Text => 3,
         Self::Integer => 4,
         Self::Boolean => 5,
         Self::User => 6,
         Self::Channel => 7,
         Self::Role => 8,
         Self::Mentionable => 9,
         Self::Number => 10,
         Self::Attachment => 11,
      }
   }

   /// The kind a JS plugin names, Discord's own `string` included.
   #[must_use]
   pub fn named(name: &str) -> Option<Self> {
      match name {
         "text" | "string" => Some(Self::Text),
         "integer" => Some(Self::Integer),
         "number" => Some(Self::Number),
         "boolean" => Some(Self::Boolean),
         "user" => Some(Self::User),
         "channel" => Some(Self::Channel),
         "role" => Some(Self::Role),
         "mentionable" => Some(Self::Mentionable),
         "attachment" => Some(Self::Attachment),
         _ => None,
      }
   }
}

/// A fixed value a parameter offers, shown by `name`.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
   pub name:  String,
   /// Text for a text parameter, a whole number or a number for those.
   pub value: Value,
}

/// One value a command takes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parameter {
   pub name:          String,
   pub description:   String,
   pub kind:          ParameterKind,
   pub required:      bool,
   /// Whether the plugin suggests values for it as it is typed, which only
   /// desktop lists.
   pub suggested:     bool,
   /// The only values it takes, at most 25.
   pub choices:       Vec<Choice>,
   /// Bounds on an integer or number parameter.
   pub min_value:     Option<f64>,
   pub max_value:     Option<f64>,
   /// Bounds on a text parameter's length, in characters.
   pub min_length:    Option<u32>,
   pub max_length:    Option<u32>,
   /// The channel types a channel parameter takes, any when empty, as
   /// Discord numbers them (0 text, 2 voice, 4 category, 5 announcement, ...).
   pub channel_types: Vec<u16>,
}

/// A subcommand, or a group of them, under a command.
#[derive(Clone, Debug, PartialEq)]
pub struct Subcommand {
   pub name:        String,
   pub description: String,
   pub kind:        SubcommandKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SubcommandKind {
   /// Runs with these parameters.
   Leaf(Vec<Parameter>),
   /// Holds subcommands, one level deep.
   Group(Vec<Subcommand>),
}

/// One runnable path through a command's subcommands.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
   /// The subcommand's name, after its group's when it has one.
   pub path:        Vec<String>,
   pub description: String,
   pub parameters:  Vec<Parameter>,
}

/// A file a command was given, read locally and never uploaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
   pub filename:     String,
   pub content_type: String,
   pub bytes:        Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
   Text(String),
   Integer(i64),
   Number(f64),
   Boolean(bool),
   User(u64),
   Channel(u64),
   Role(u64),
   /// A user's or a role's id.
   Mentionable(u64),
   Attachment(Attachment),
}

/// A parameter's value, as a command is run with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Argument {
   pub name:  String,
   pub value: Value,
}

/// How a command was invoked.
#[derive(Clone, Debug)]
pub enum Input<'a> {
   /// The text after `/name`.
   Typed(&'a str),
   /// The options picked in Discord's command UI.
   Picked(Vec<Argument>),
}

/// Checks `parameters` the way Discord checks an app's options.
pub fn validate(parameters: Vec<Parameter>) -> Result<Vec<Parameter>, String> {
   if parameters.len() > MAX_PARAMETERS {
      return Err(format!("more than {MAX_PARAMETERS} parameters"));
   }
   let mut checked = Vec::<Parameter>::with_capacity(parameters.len());
   for parameter in parameters {
      let name = checked_name(&parameter.name, "parameter")?;
      if checked.iter().any(|seen| seen.name == name) {
         return Err(format!("parameter {name:?} is declared twice"));
      }
      if parameter.required && checked.last().is_some_and(|last| !last.required) {
         return Err(format!(
            "required parameter {name:?} comes after an optional one"
         ));
      }
      let description = described(&parameter.description, &name);
      let parameter = Parameter {
         name,
         description,
         ..parameter
      };
      fits(&parameter)?;
      checked.push(parameter);
   }
   Ok(checked)
}

/// Discord's limit on choices, subcommands and groups.
const MAX_LISTED: usize = 25;

fn checked_name(name: &str, what: &str) -> Result<String, String> {
   let name = name.trim().to_lowercase();
   if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_whitespace) {
      return Err(format!(
         "{what} {name:?} needs a name of 1 to {MAX_NAME} characters without spaces"
      ));
   }
   Ok(name)
}

fn described(description: &str, name: &str) -> String {
   match description.trim() {
      "" => name.to_owned(),
      text => text.chars().take(MAX_DESCRIPTION).collect(),
   }
}

/// Whether `parameter`'s choices, bounds and channel types suit its kind.
fn fits(parameter: &Parameter) -> Result<(), String> {
   use ParameterKind as Kind;
   let name = &parameter.name;
   let numeric = matches!(parameter.kind, Kind::Integer | Kind::Number);
   if parameter.choices.len() > MAX_LISTED {
      return Err(format!("{name} has more than {MAX_LISTED} choices"));
   }
   if !parameter.choices.is_empty() && !matches!(parameter.kind, Kind::Text) && !numeric {
      return Err(format!(
         "{name} takes {}, which has no choices",
         what(parameter.kind)
      ));
   }
   for choice in &parameter.choices {
      let fitting = matches!(
         (parameter.kind, &choice.value),
         (Kind::Text, Value::Text(_))
            | (Kind::Integer, Value::Integer(_))
            | (Kind::Number, Value::Number(_) | Value::Integer(_))
      );
      if !fitting || choice.name.trim().is_empty() {
         return Err(format!(
            "{name}'s choice {:?} needs a name and {}",
            choice.name,
            what(parameter.kind)
         ));
      }
   }
   if (parameter.min_value.is_some() || parameter.max_value.is_some()) && !numeric {
      return Err(format!(
         "{name} takes {}, which has no bounds",
         what(parameter.kind)
      ));
   }
   if (parameter.min_length.is_some() || parameter.max_length.is_some())
      && parameter.kind != Kind::Text
   {
      return Err(format!(
         "{name} takes {}, which has no length",
         what(parameter.kind)
      ));
   }
   if !parameter.channel_types.is_empty() && parameter.kind != Kind::Channel {
      return Err(format!(
         "{name} takes {}, not a channel",
         what(parameter.kind)
      ));
   }
   if parameter.suggested && (parameter.kind != Kind::Text || !parameter.choices.is_empty()) {
      return Err(format!(
         "{name} only takes suggestions as text without choices"
      ));
   }
   let ordered =
      |low: Option<f64>, high: Option<f64>| low.zip(high).is_none_or(|(low, high)| low <= high);
   if !ordered(parameter.min_value, parameter.max_value)
      || !ordered(
         parameter.min_length.map(f64::from),
         parameter.max_length.map(f64::from),
      )
      || [parameter.min_value, parameter.max_value]
         .into_iter()
         .flatten()
         .any(|bound| !bound.is_finite())
   {
      return Err(format!("{name}'s bounds are out of order"));
   }
   Ok(())
}

/// Checks `subcommands` as Discord checks an app's: names as parameters', at
/// most 25 at each level, groups holding only subcommands, one level deep.
pub fn validate_subcommands(subcommands: Vec<Subcommand>) -> Result<Vec<Subcommand>, String> {
   fn level(subcommands: Vec<Subcommand>, nested: bool) -> Result<Vec<Subcommand>, String> {
      if subcommands.is_empty() || subcommands.len() > MAX_LISTED {
         return Err(format!("a group holds 1 to {MAX_LISTED} subcommands"));
      }
      let mut checked = Vec::<Subcommand>::with_capacity(subcommands.len());
      for subcommand in subcommands {
         let name = checked_name(&subcommand.name, "subcommand")?;
         if checked.iter().any(|seen| seen.name == name) {
            return Err(format!("subcommand {name:?} is declared twice"));
         }
         let kind = match subcommand.kind {
            SubcommandKind::Leaf(parameters) => SubcommandKind::Leaf(validate(parameters)?),
            SubcommandKind::Group(_) if nested => {
               return Err(format!("group {name:?} sits in another group"));
            },
            SubcommandKind::Group(inner) => SubcommandKind::Group(level(inner, true)?),
         };
         checked.push(Subcommand {
            description: described(&subcommand.description, &name),
            name,
            kind,
         });
      }
      Ok(checked)
   }
   level(subcommands, false)
}

/// Every runnable path through `subcommands`, in declared order.
#[must_use]
pub fn leaves(subcommands: &[Subcommand]) -> Vec<Leaf> {
   let mut found = Vec::new();
   for subcommand in subcommands {
      match &subcommand.kind {
         SubcommandKind::Leaf(parameters) => {
            found.push(Leaf {
               path:        vec![subcommand.name.clone()],
               description: subcommand.description.clone(),
               parameters:  parameters.clone(),
            });
         },
         SubcommandKind::Group(inner) => {
            found.extend(leaves(inner).into_iter().map(|mut leaf| {
               leaf.path.insert(0, subcommand.name.clone());
               leaf
            }));
         },
      }
   }
   found
}

/// The leaf of `subcommands` that the first words of `text` name, and the
/// text after them.
pub fn route<'a>(subcommands: &[Subcommand], text: &'a str) -> Result<(Leaf, &'a str), String> {
   let mut rest = text.trim_start();
   let mut path = Vec::new();
   let mut level = subcommands;
   loop {
      let (word, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
      let names = level
         .iter()
         .map(|sub| sub.name.as_str())
         .collect::<Vec<_>>()
         .join(", ");
      let Some(found) = level.iter().find(|sub| sub.name.eq_ignore_ascii_case(word)) else {
         return Err(format!("pick one of {names}"));
      };
      path.push(found.name.clone());
      rest = after.trim_start();
      match &found.kind {
         SubcommandKind::Leaf(parameters) => {
            return Ok((
               Leaf {
                  path,
                  description: found.description.clone(),
                  parameters: parameters.clone(),
               },
               rest,
            ));
         },
         SubcommandKind::Group(inner) => level = inner,
      }
   }
}

/// The leaf at `path`.
#[must_use]
pub fn leaf_at(subcommands: &[Subcommand], path: &[String]) -> Option<Leaf> {
   leaves(subcommands).into_iter().find(|leaf| {
      leaf.path.len() == path.len()
         && leaf
            .path
            .iter()
            .zip(path)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
   })
}

/// A command's name and the subcommand path after it, lowercase, from a name
/// like `notes config show`, as desktop names each leaf it lists.
#[must_use]
pub fn split_name(name: &str) -> (String, Vec<String>) {
   let mut words = name
      .trim()
      .trim_start_matches('/')
      .split_whitespace()
      .map(str::to_lowercase);
   let command = words.next().unwrap_or_default();
   (command, words.collect())
}

/// What a command runs with: its subcommand's path, empty for a command
/// without, and the values its parameters take.
#[derive(Clone, Debug, PartialEq)]
pub struct Invocation {
   pub path:      Vec<String>,
   pub arguments: Vec<Argument>,
}

/// What a command runs with: the line after its name when it declares no
/// parameters, else its subcommand's path and values.
pub enum Run {
   Text(String),
   Invoked(Invocation),
}

impl Run {
   /// What `path` and `input` run a command taking `parameters` (`None` for
   /// the line) or `subcommands` with, or why they don't fit it.
   pub fn of(
      parameters: Option<&[Parameter]>,
      subcommands: &[Subcommand],
      path: &[String],
      input: Input<'_>,
   ) -> Result<Self, String> {
      match (parameters, input) {
         (None, Input::Typed(text)) if path.is_empty() => Ok(Self::Text(text.trim().to_owned())),
         (None, Input::Picked(picked)) if path.is_empty() => Ok(Self::Text(joined(&picked))),
         (parameters, input) => {
            invoke(parameters.unwrap_or_default(), subcommands, path, input).map(Self::Invoked)
         },
      }
   }
}

/// Typed text after a `path` that stops short of a leaf names the rest of it,
/// so `/notes config show` typed on mobile runs desktop's `notes config show`.
fn invoke(
   parameters: &[Parameter],
   subcommands: &[Subcommand],
   path: &[String],
   input: Input<'_>,
) -> Result<Invocation, String> {
   if subcommands.is_empty() {
      if let Some(word) = path.first() {
         return Err(format!("there is no subcommand {word}"));
      }
      return parse(parameters, input).map(|arguments| {
         Invocation {
            path: Vec::new(),
            arguments,
         }
      });
   }
   match input {
      Input::Typed(text) => {
         let line = path
            .iter()
            .map(String::as_str)
            .chain([text])
            .collect::<Vec<_>>()
            .join(" ");
         let (leaf, rest) = route(subcommands, &line)?;
         let arguments = parse(&leaf.parameters, Input::Typed(rest))?;
         Ok(Invocation {
            path: leaf.path,
            arguments,
         })
      },
      Input::Picked(picked) => {
         let leaf = leaf_at(subcommands, path).ok_or_else(|| {
            let paths = leaves(subcommands)
               .into_iter()
               .map(|leaf| leaf.path.join(" "))
               .collect::<Vec<_>>()
               .join(", ");
            format!("pick one of {paths}")
         })?;
         let arguments = parse(&leaf.parameters, Input::Picked(picked))?;
         Ok(Invocation {
            path: leaf.path,
            arguments,
         })
      },
   }
}

/// The parameters of the leaf at `path`, or `parameters` for a command
/// without subcommands.
#[must_use]
pub fn parameters_at(
   parameters: &[Parameter],
   subcommands: &[Subcommand],
   path: &[String],
) -> Option<Vec<Parameter>> {
   if subcommands.is_empty() {
      return path.is_empty().then(|| parameters.to_vec());
   }
   leaf_at(subcommands, path).map(|leaf| leaf.parameters)
}

/// The arguments `input` gives `parameters`, in declared order. Typed text
/// fills each from a word or `"quoted run"`, a last text one taking the rest.
pub fn parse(parameters: &[Parameter], input: Input<'_>) -> Result<Vec<Argument>, String> {
   let picked = match input {
      Input::Typed(text) => typed(parameters, text)?,
      Input::Picked(picked) => picked,
   };
   let mut arguments = Vec::with_capacity(parameters.len());
   for parameter in parameters {
      match picked
         .iter()
         .find(|argument| argument.name == parameter.name)
      {
         Some(argument) => {
            let value = coerce(parameter, argument.value.clone())?;
            arguments.push(Argument {
               name:  parameter.name.clone(),
               value: within(parameter, value)?,
            });
         },
         None if parameter.required => return Err(format!("{} is required", parameter.name)),
         None => {},
      }
   }
   if let Some(stray) = picked.iter().find(|argument| {
      !parameters
         .iter()
         .any(|parameter| parameter.name == argument.name)
   }) {
      return Err(format!("no parameter is named {}", stray.name));
   }
   Ok(arguments)
}

fn typed(parameters: &[Parameter], text: &str) -> Result<Vec<Argument>, String> {
   let mut rest = text.trim();
   let mut arguments = Vec::new();
   for (at, parameter) in parameters.iter().enumerate() {
      if rest.is_empty() {
         break;
      }
      let last = at + 1 == parameters.len();
      let raw = if last && parameter.kind == ParameterKind::Text {
         let whole = unquote(rest).unwrap_or(rest);
         rest = "";
         whole.to_owned()
      } else {
         let (word, after) = next_word(rest)?;
         rest = after.trim_start();
         word
      };
      arguments.push(Argument {
         name:  parameter.name.clone(),
         value: within(parameter, coerce(parameter, Value::Text(raw))?)?,
      });
   }
   if !rest.is_empty() {
      return Err(format!("{rest:?} is more than the command takes"));
   }
   Ok(arguments)
}

/// `value` as `parameter` takes it: one of its choices (named ones were
/// resolved by [`coerce`]), and within its bounds.
fn within(parameter: &Parameter, value: Value) -> Result<Value, String> {
   let name = &parameter.name;
   if !parameter.choices.is_empty() {
      let same = |choice: &Choice| {
         match (&choice.value, &value) {
            (Value::Integer(left), Value::Number(right))
            | (Value::Number(right), Value::Integer(left)) => {
               #[expect(clippy::cast_precision_loss, reason = "compared as numbers")]
               let left = *left as f64;
               (left - right).abs() < f64::EPSILON
            },
            (left, right) => left == right,
         }
      };
      return parameter
         .choices
         .iter()
         .find(|choice| same(choice))
         .map(|choice| {
            match (parameter.kind, &choice.value) {
               #[expect(clippy::cast_precision_loss, reason = "a number parameter is an f64")]
               (ParameterKind::Number, Value::Integer(number)) => Value::Number(*number as f64),
               (_, value) => value.clone(),
            }
         })
         .ok_or_else(|| {
            let listed = parameter
               .choices
               .iter()
               .map(|choice| choice.name.as_str())
               .collect::<Vec<_>>()
               .join(", ");
            format!("{name} takes one of {listed}")
         });
   }
   #[expect(clippy::cast_precision_loss, reason = "bounds are f64, as Discord's")]
   let number = match &value {
      Value::Integer(number) => Some(*number as f64),
      Value::Number(number) => Some(*number),
      _ => None,
   };
   if let Some(number) = number {
      if let Some(low) = parameter.min_value.filter(|&low| number < low) {
         return Err(format!("{name} is at least {low}"));
      }
      if let Some(high) = parameter.max_value.filter(|&high| number > high) {
         return Err(format!("{name} is at most {high}"));
      }
   }
   if let Value::Text(text) = &value {
      let length = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
      if let Some(low) = parameter.min_length.filter(|&low| length < low) {
         return Err(format!("{name} takes at least {low} characters"));
      }
      if let Some(high) = parameter.max_length.filter(|&high| length > high) {
         return Err(format!("{name} takes at most {high} characters"));
      }
   }
   Ok(value)
}

/// `text` without its surrounding quotes, when it is one quoted run.
fn unquote(text: &str) -> Option<&str> {
   let inner = text.strip_prefix('"')?.strip_suffix('"')?;
   (!inner.contains('"')).then_some(inner)
}

/// The first word or `"quoted run"` of `text`, and what follows it.
fn next_word(text: &str) -> Result<(String, &str), String> {
   if let Some(quoted) = text.strip_prefix('"') {
      let end = quoted
         .find('"')
         .ok_or_else(|| "a quote is never closed".to_owned())?;
      return Ok((quoted[..end].to_owned(), &quoted[end + 1..]));
   }
   let end = text.find(char::is_whitespace).unwrap_or(text.len());
   Ok((text[..end].to_owned(), &text[end..]))
}

/// A picked value as `parameter` takes it. Discord's client sends numbers and
/// booleans as JSON values and ids as strings.
fn coerce(parameter: &Parameter, value: Value) -> Result<Value, String> {
   if let Value::Text(text) = &value
      && let Some(choice) = parameter
         .choices
         .iter()
         .find(|choice| choice.name.eq_ignore_ascii_case(text))
   {
      return Ok(choice.value.clone());
   }
   match (parameter.kind, value) {
      (_, Value::Text(text)) => value_of(parameter, &text),
      (ParameterKind::Integer, value @ Value::Integer(_))
      | (ParameterKind::Number, value @ Value::Number(_))
      | (ParameterKind::Boolean, value @ Value::Boolean(_))
      | (ParameterKind::User, value @ Value::User(_))
      | (ParameterKind::Channel, value @ Value::Channel(_))
      | (ParameterKind::Role, value @ Value::Role(_))
      | (ParameterKind::Mentionable, value @ Value::Mentionable(_))
      | (ParameterKind::Attachment, value @ Value::Attachment(_)) => Ok(value),
      (ParameterKind::Mentionable, Value::User(id) | Value::Role(id)) => Ok(Value::Mentionable(id)),
      #[expect(clippy::cast_precision_loss, reason = "a number parameter is an f64")]
      (ParameterKind::Number, Value::Integer(number)) => Ok(Value::Number(number as f64)),
      (ParameterKind::Text, Value::Integer(number)) => Ok(Value::Text(number.to_string())),
      _ => Err(format!("{} takes {}", parameter.name, what(parameter.kind))),
   }
}

fn value_of(parameter: &Parameter, raw: &str) -> Result<Value, String> {
   let wrong = || {
      format!(
         "{} takes {}, not {raw:?}",
         parameter.name,
         what(parameter.kind)
      )
   };
   let id = |prefixes: &[&str]| {
      let inner = raw
         .strip_prefix('<')
         .and_then(|inner| inner.strip_suffix('>'))
         .and_then(|inner| {
            prefixes
               .iter()
               .find_map(|prefix| inner.strip_prefix(prefix))
         })
         .unwrap_or(raw);
      inner
         .bytes()
         .all(|byte| byte.is_ascii_digit())
         .then(|| inner.parse::<u64>().ok())
         .flatten()
         .ok_or_else(wrong)
   };
   match parameter.kind {
      ParameterKind::Text => Ok(Value::Text(raw.to_owned())),
      ParameterKind::Integer => raw.parse().map(Value::Integer).map_err(|_| wrong()),
      ParameterKind::Number => {
         raw.parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(Value::Number)
            .ok_or_else(wrong)
      },
      ParameterKind::Boolean => {
         match raw.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Ok(Value::Boolean(true)),
            "false" | "no" | "off" | "0" => Ok(Value::Boolean(false)),
            _ => Err(wrong()),
         }
      },
      ParameterKind::User => id(&["@!", "@"]).map(Value::User),
      ParameterKind::Channel => id(&["#"]).map(Value::Channel),
      ParameterKind::Role => id(&["@&"]).map(Value::Role),
      ParameterKind::Mentionable => id(&["@!", "@&", "@"]).map(Value::Mentionable),
      ParameterKind::Attachment => {
         Err(format!(
            "{} takes a file, which can't be typed",
            parameter.name
         ))
      },
   }
}

const fn what(kind: ParameterKind) -> &'static str {
   match kind {
      ParameterKind::Text => "text",
      ParameterKind::Integer => "a whole number",
      ParameterKind::Number => "a number",
      ParameterKind::Boolean => "true or false",
      ParameterKind::User => "a user",
      ParameterKind::Channel => "a channel",
      ParameterKind::Role => "a role",
      ParameterKind::Mentionable => "a user or a role",
      ParameterKind::Attachment => "a file",
   }
}

/// `arguments` as one line of text, for a handler that takes the text after
/// `/name`: values in order, ids as the mentions Discord renders.
#[must_use]
pub fn joined(arguments: &[Argument]) -> String {
   arguments
      .iter()
      .map(|argument| {
         match &argument.value {
            Value::Text(text) => text.clone(),
            Value::Integer(number) => number.to_string(),
            Value::Number(number) => number.to_string(),
            Value::Boolean(flag) => flag.to_string(),
            Value::User(id) => format!("<@{id}>"),
            Value::Channel(id) => format!("<#{id}>"),
            Value::Role(id) => format!("<@&{id}>"),
            Value::Mentionable(id) => id.to_string(),
            Value::Attachment(file) => file.filename.clone(),
         }
      })
      .collect::<Vec<_>>()
      .join(" ")
}

#[cfg(test)]
mod tests {
   use super::*;

   fn parameter(name: &str, kind: ParameterKind, required: bool) -> Parameter {
      Parameter {
         name: name.to_owned(),
         kind,
         required,
         ..Parameter::default()
      }
   }

   fn argument(name: &str, value: Value) -> Argument {
      Argument {
         name: name.to_owned(),
         value,
      }
   }

   #[test]
   fn validate_fills_descriptions_and_lowercases_names() {
      let checked = validate(vec![parameter("Name", ParameterKind::Text, true)]).unwrap();
      assert_eq!(checked[0].name, "name");
      assert_eq!(checked[0].description, "name");
   }

   #[test]
   fn validate_refuses_what_discord_refuses() {
      for parameters in [
         vec![parameter("two words", ParameterKind::Text, false)],
         vec![parameter("", ParameterKind::Text, false)],
         vec![
            parameter("a", ParameterKind::Text, false),
            parameter("A", ParameterKind::Text, false),
         ],
         vec![
            parameter("a", ParameterKind::Text, false),
            parameter("b", ParameterKind::Text, true),
         ],
         vec![parameter(&"x".repeat(33), ParameterKind::Text, false)],
      ] {
         assert!(validate(parameters).is_err());
      }
   }

   #[test]
   fn typed_last_text_takes_the_rest() {
      let parameters = [
         parameter("count", ParameterKind::Integer, true),
         parameter("message", ParameterKind::Text, false),
      ];
      assert_eq!(
         parse(&parameters, Input::Typed("3  hello there ")).unwrap(),
         [
            argument("count", Value::Integer(3)),
            argument("message", Value::Text("hello there".to_owned())),
         ]
      );
      assert_eq!(parse(&parameters, Input::Typed("3")).unwrap(), [argument(
         "count",
         Value::Integer(3)
      )]);
   }

   #[test]
   fn typed_quotes_and_mentions() {
      let parameters = [
         parameter("title", ParameterKind::Text, true),
         parameter("who", ParameterKind::User, true),
         parameter("where", ParameterKind::Channel, false),
         parameter("loud", ParameterKind::Boolean, false),
      ];
      assert_eq!(
         parse(&parameters, Input::Typed(r#""two words" <@!12> <#34> yes"#)).unwrap(),
         [
            argument("title", Value::Text("two words".to_owned())),
            argument("who", Value::User(12)),
            argument("where", Value::Channel(34)),
            argument("loud", Value::Boolean(true)),
         ]
      );
   }

   #[test]
   fn typed_refuses_missing_extra_and_malformed() {
      let parameters = [
         parameter("who", ParameterKind::User, true),
         parameter("times", ParameterKind::Number, false),
      ];
      for text in [
         "", "<#12>", "@someone", "12 nan", "12 inf", "12 3 4", "\"12",
      ] {
         assert!(parse(&parameters, Input::Typed(text)).is_err(), "{text}");
      }
      assert!(parse(&[], Input::Typed("anything")).is_err());
      assert_eq!(parse(&[], Input::Typed("  ")).unwrap(), []);
   }

   #[test]
   fn picked_follows_declared_order_and_types() {
      let parameters = [
         parameter("role", ParameterKind::Role, true),
         parameter("ratio", ParameterKind::Number, true),
         parameter("note", ParameterKind::Text, false),
      ];
      let picked = vec![
         argument("ratio", Value::Integer(2)),
         argument("role", Value::Text("99".to_owned())),
      ];
      assert_eq!(parse(&parameters, Input::Picked(picked)).unwrap(), [
         argument("role", Value::Role(99)),
         argument("ratio", Value::Number(2.0)),
      ]);
   }

   #[test]
   fn picked_refuses_unknown_missing_and_mistyped() {
      let parameters = [parameter("n", ParameterKind::Integer, true)];
      for picked in [
         vec![],
         vec![argument("m", Value::Integer(1))],
         vec![argument("n", Value::Boolean(true))],
         vec![argument("n", Value::Number(1.5))],
         vec![argument("n", Value::Text("x".to_owned()))],
      ] {
         assert!(parse(&parameters, Input::Picked(picked)).is_err());
      }
   }

   #[test]
   fn picked_values_from_the_executor_hold_their_bounds() {
      // What the desktop executor reads back: a mentionable comes as a user
      // or a role id, a channel as its id, and numbers past a bound Discord's
      // picker let through are still refused.
      let parameters = validate(vec![
         parameter("who", ParameterKind::Mentionable, true),
         parameter("where", ParameterKind::Channel, true),
         Parameter {
            min_value: Some(1.0),
            max_value: Some(10.0),
            ..parameter("count", ParameterKind::Integer, false)
         },
      ])
      .unwrap();
      for (who, id) in [(Value::User(5), 5), (Value::Role(6), 6)] {
         let picked = vec![argument("where", Value::Channel(7)), argument("who", who)];
         assert_eq!(parse(&parameters, Input::Picked(picked)).unwrap(), [
            argument("who", Value::Mentionable(id)),
            argument("where", Value::Channel(7)),
         ]);
      }
      for count in [0, 11] {
         let picked = vec![
            argument("who", Value::User(5)),
            argument("where", Value::Channel(7)),
            argument("count", Value::Integer(count)),
         ];
         assert!(
            parse(&parameters, Input::Picked(picked)).is_err(),
            "{count}"
         );
      }
   }

   #[test]
   fn joined_renders_mentions() {
      assert_eq!(
         joined(&[
            argument("a", Value::Text("hi".to_owned())),
            argument("b", Value::User(1)),
            argument("c", Value::Role(2)),
            argument("d", Value::Integer(-3)),
         ]),
         "hi <@1> <@&2> -3"
      );
   }

   #[test]
   fn choices_take_values_or_names_and_bounds_hold() {
      let parameters = [
         Parameter {
            choices: vec![
               Choice {
                  name:  "Low".to_owned(),
                  value: Value::Integer(1),
               },
               Choice {
                  name:  "High".to_owned(),
                  value: Value::Integer(9),
               },
            ],
            ..parameter("level", ParameterKind::Integer, true)
         },
         Parameter {
            min_length: Some(2),
            max_length: Some(4),
            ..parameter("tag", ParameterKind::Text, false)
         },
      ];
      let parameters = validate(parameters.to_vec()).unwrap();
      assert_eq!(parse(&parameters, Input::Typed("9 abc")).unwrap(), [
         argument("level", Value::Integer(9)),
         argument("tag", Value::Text("abc".to_owned())),
      ]);
      assert_eq!(
         parse(
            &parameters,
            Input::Picked(vec![argument("level", Value::Text("low".to_owned()))])
         )
         .unwrap(),
         [argument("level", Value::Integer(1))]
      );
      for text in ["5", "1 a", "1 abcde"] {
         assert!(parse(&parameters, Input::Typed(text)).is_err(), "{text}");
      }
      let bounded = [Parameter {
         min_value: Some(0.5),
         max_value: Some(2.0),
         ..parameter("ratio", ParameterKind::Number, true)
      }];
      assert!(parse(&bounded, Input::Typed("2")).is_ok());
      assert!(parse(&bounded, Input::Typed("2.5")).is_err());
   }

   #[test]
   fn validate_refuses_misplaced_constraints() {
      for parameter in [
         Parameter {
            min_value: Some(1.0),
            ..parameter("a", ParameterKind::Text, false)
         },
         Parameter {
            max_length: Some(1),
            ..parameter("a", ParameterKind::Integer, false)
         },
         Parameter {
            channel_types: vec![0],
            ..parameter("a", ParameterKind::User, false)
         },
         Parameter {
            choices: vec![Choice {
               name:  "x".to_owned(),
               value: Value::Integer(1),
            }],
            ..parameter("a", ParameterKind::Text, false)
         },
         Parameter {
            min_value: Some(3.0),
            max_value: Some(1.0),
            ..parameter("a", ParameterKind::Number, false)
         },
      ] {
         assert!(validate(vec![parameter]).is_err());
      }
   }

   #[test]
   fn subcommands_flatten_and_route() {
      let sub = |name: &str, parameters| {
         Subcommand {
            name:        name.to_owned(),
            description: String::new(),
            kind:        SubcommandKind::Leaf(parameters),
         }
      };
      let subcommands = validate_subcommands(vec![
         sub("add", vec![parameter(
            "who",
            ParameterKind::Mentionable,
            true,
         )]),
         Subcommand {
            name:        "Config".to_owned(),
            description: String::new(),
            kind:        SubcommandKind::Group(vec![sub("show", Vec::new())]),
         },
      ])
      .unwrap();
      let paths = leaves(&subcommands)
         .into_iter()
         .map(|leaf| leaf.path.join(" "))
         .collect::<Vec<_>>();
      assert_eq!(paths, ["add", "config show"]);
      let (leaf, rest) = route(&subcommands, "add <@&5>").unwrap();
      assert_eq!(leaf.path, ["add"]);
      assert_eq!(parse(&leaf.parameters, Input::Typed(rest)).unwrap(), [
         argument("who", Value::Mentionable(5))
      ]);
      assert_eq!(route(&subcommands, "config show").unwrap().0.path, [
         "config", "show"
      ]);
      assert!(route(&subcommands, "remove").is_err());
      assert!(leaf_at(&subcommands, &["config".to_owned(), "show".to_owned()]).is_some());
      let nested = Subcommand {
         name:        "deep".to_owned(),
         description: String::new(),
         kind:        SubcommandKind::Group(vec![Subcommand {
            name:        "deeper".to_owned(),
            description: String::new(),
            kind:        SubcommandKind::Group(vec![sub("x", Vec::new())]),
         }]),
      };
      assert!(validate_subcommands(vec![nested]).is_err());
   }

   #[test]
   fn leaf_names_split_and_invoke() {
      assert_eq!(
         split_name(" /Notes  Config show"),
         ("notes".to_owned(), vec![
            "config".to_owned(),
            "show".to_owned()
         ])
      );
      assert_eq!(split_name(""), (String::new(), Vec::new()));
      let subcommands = validate_subcommands(vec![Subcommand {
         name:        "config".to_owned(),
         description: String::new(),
         kind:        SubcommandKind::Group(vec![Subcommand {
            name:        "set".to_owned(),
            description: String::new(),
            kind:        SubcommandKind::Leaf(vec![parameter("n", ParameterKind::Integer, true)]),
         }]),
      }])
      .unwrap();
      let path = ["config".to_owned(), "set".to_owned()];
      let picked = invoke(
         &[],
         &subcommands,
         &path,
         Input::Picked(vec![argument("n", Value::Integer(2))]),
      )
      .unwrap();
      assert_eq!(picked.path, path);
      let typed = invoke(&[], &subcommands, &path[..1], Input::Typed("set 4")).unwrap();
      assert_eq!(typed.arguments, [argument("n", Value::Integer(4))]);
      assert!(invoke(&[], &subcommands, &path[..1], Input::Picked(Vec::new())).is_err());
      assert!(invoke(&[], &[], &path, Input::Typed("")).is_err());
      assert_eq!(
         parameters_at(&[], &subcommands, &path).map(|found| found.len()),
         Some(1)
      );
      assert!(parameters_at(&[], &subcommands, &path[..1]).is_none());
   }
}
