//! The parameters and subcommands a `phoenix.commands.register` call declares,
//! and the `ctx.options` and `ctx.subcommand` its `execute` gets, on every
//! platform.

use std::sync::mpsc::SyncSender;

use rquickjs::{
   Array,
   CatchResultExt,
   Ctx,
   Exception,
   Function,
   Object,
   Value,
   function::This,
};

use crate::{
   arguments::{
      self,
      Argument,
      Choice,
      Input,
      Parameter,
      ParameterKind,
      Run,
      Subcommand,
      SubcommandKind,
   },
   wasm::commands::Suggestion,
};

/// What a `register` call declares.
pub struct Declared<'js> {
   /// The declared `options`, empty for a command with subcommands, or `None`
   /// when it declares neither, which keeps `execute` taking the text after
   /// `/name`.
   pub parameters:   Option<Vec<Parameter>>,
   pub subcommands:  Vec<Subcommand>,
   /// The options' `autocomplete` functions.
   pub autocomplete: Vec<Autocomplete<'js>>,
}

/// An option's `autocomplete` function.
pub struct Autocomplete<'js> {
   /// The path of the subcommand the option is on, empty for none.
   pub path:     Vec<String>,
   pub option:   String,
   pub function: Function<'js>,
}

impl<'js> Declared<'js> {
   /// The `autocomplete` function of `option` on the subcommand at `path`.
   #[must_use]
   pub fn autocomplete_of(&self, path: &[String], option: &str) -> Option<&Function<'js>> {
      self
         .autocomplete
         .iter()
         .find(|entry| entry.path == path && entry.option == option)
         .map(|entry| &entry.function)
   }
}

/// The `options` or `subcommands` `register` declares.
pub fn declared<'js>(ctx: &Ctx<'js>, options: &Object<'js>) -> rquickjs::Result<Declared<'js>> {
   let refuse = |why: &str| Exception::throw_type(ctx, &format!("commands.register: {why}"));
   let declared_options = options.get::<_, Option<Array<'js>>>("options")?;
   let declared_subcommands = options.get::<_, Option<Array<'js>>>("subcommands")?;
   let mut autocomplete = Vec::new();
   let (parameters, subcommands) = match (declared_options, declared_subcommands) {
      (Some(_), Some(_)) => return Err(refuse("a command takes options or subcommands, not both")),
      (None, None) => (None, Vec::new()),
      (Some(declared), None) => {
         let parameters = parameters_of(ctx, &declared, &[], &mut autocomplete)?;
         let parameters = arguments::validate(parameters).map_err(|why| refuse(&why))?;
         (Some(parameters), Vec::new())
      },
      (None, Some(declared)) => {
         let subcommands = subcommands_of(ctx, &declared, &[], &mut autocomplete)?;
         let subcommands =
            arguments::validate_subcommands(subcommands).map_err(|why| refuse(&why))?;
         (Some(Vec::new()), subcommands)
      },
   };
   Ok(Declared {
      parameters,
      subcommands,
      autocomplete,
   })
}

fn subcommands_of<'js>(
   ctx: &Ctx<'js>,
   declared: &Array<'js>,
   path: &[String],
   autocomplete: &mut Vec<Autocomplete<'js>>,
) -> rquickjs::Result<Vec<Subcommand>> {
   declared
      .iter::<Object<'js>>()
      .map(|subcommand| subcommand_of(ctx, &subcommand?, path, autocomplete))
      .collect()
}

/// A name as [`arguments::validate`] keeps it, so autocomplete functions are
/// found by the names commands run with.
fn clean(name: Option<String>) -> String {
   name.unwrap_or_default().trim().to_lowercase()
}

/// A subcommand, or a group when it holds `subcommands`, under `path`.
fn subcommand_of<'js>(
   ctx: &Ctx<'js>,
   declared: &Object<'js>,
   path: &[String],
   autocomplete: &mut Vec<Autocomplete<'js>>,
) -> rquickjs::Result<Subcommand> {
   let name = clean(declared.get("name")?);
   let description = declared
      .get::<_, Option<String>>("description")?
      .unwrap_or_default();
   let here = [path, std::slice::from_ref(&name)].concat();
   let options = declared.get::<_, Option<Array<'js>>>("options")?;
   let kind = match declared.get::<_, Option<Array<'js>>>("subcommands")? {
      Some(_) if options.is_some() => {
         return Err(Exception::throw_type(
            ctx,
            &format!("commands.register: group {name:?} takes subcommands, not options"),
         ));
      },
      Some(inner) => SubcommandKind::Group(subcommands_of(ctx, &inner, &here, autocomplete)?),
      None => {
         let options = match options {
            Some(options) => parameters_of(ctx, &options, &here, autocomplete)?,
            None => Vec::new(),
         };
         SubcommandKind::Leaf(options)
      },
   };
   Ok(Subcommand {
      name,
      description,
      kind,
   })
}

/// `declared` as parameters, their `autocomplete` functions kept under `path`.
fn parameters_of<'js>(
   ctx: &Ctx<'js>,
   declared: &Array<'js>,
   path: &[String],
   autocomplete: &mut Vec<Autocomplete<'js>>,
) -> rquickjs::Result<Vec<Parameter>> {
   let mut parameters = Vec::with_capacity(declared.len());
   for option in declared.iter::<Object<'js>>() {
      let option = option?;
      let parameter = parameter_of(ctx, &option)?;
      if let Some(function) = option.get::<_, Option<Function<'js>>>("autocomplete")? {
         autocomplete.push(Autocomplete {
            path: path.to_vec(),
            option: parameter.name.clone(),
            function,
         });
      }
      parameters.push(parameter);
   }
   Ok(parameters)
}

fn parameter_of<'js>(ctx: &Ctx<'js>, option: &Object<'js>) -> rquickjs::Result<Parameter> {
   let refuse = |why: &str| Exception::throw_type(ctx, &format!("commands.register: {why}"));
   let name = clean(option.get("name")?);
   let kind = option
      .get::<_, Option<String>>("type")?
      .map_or(Some(ParameterKind::Text), |kind| {
         ParameterKind::named(&kind)
      })
      .ok_or_else(|| {
         refuse(
            "an option's type is text, integer, number, boolean, user, channel, role, mentionable \
             or attachment",
         )
      })?;
   let mut choices = Vec::new();
   if let Some(declared) = option.get::<_, Option<Array<'js>>>("choices")? {
      for choice in declared.iter::<Object<'js>>() {
         let choice = choice?;
         let value = choice.get::<_, Value<'js>>("value")?;
         let value = if let Some(text) = value.as_string() {
            arguments::Value::Text(text.to_string()?)
         } else if let Some(number) = value.as_number() {
            whole(number)
               .filter(|_| kind != ParameterKind::Number)
               .map_or(arguments::Value::Number(number), arguments::Value::Integer)
         } else {
            return Err(refuse(&format!("{name}'s choices take text or numbers")));
         };
         choices.push(Choice {
            name: choice.get::<_, Option<String>>("name")?.unwrap_or_default(),
            value,
         });
      }
   }
   let length = |key: &str| -> rquickjs::Result<Option<u32>> {
      option
         .get::<_, Option<f64>>(key)?
         .map(|bound| {
            whole(bound)
               .and_then(|bound| u32::try_from(bound).ok())
               .ok_or_else(|| refuse(&format!("{name}'s {key} is a whole number")))
         })
         .transpose()
   };
   let channel_types = option
      .get::<_, Option<Vec<f64>>>("channelTypes")?
      .unwrap_or_default()
      .into_iter()
      .map(|kind| {
         whole(kind)
            .and_then(|kind| u16::try_from(kind).ok())
            .ok_or_else(|| {
               refuse(&format!(
                  "{name}'s channelTypes are Discord's channel types"
               ))
            })
      })
      .collect::<rquickjs::Result<_>>()?;
   Ok(Parameter {
      description: option
         .get::<_, Option<String>>("description")?
         .unwrap_or_default(),
      kind,
      required: option.get::<_, Option<bool>>("required")?.unwrap_or(false),
      suggested: option
         .get::<_, Option<Function<'js>>>("autocomplete")?
         .is_some(),
      choices,
      min_value: option.get("minValue")?,
      max_value: option.get("maxValue")?,
      min_length: length("minLength")?,
      max_length: length("maxLength")?,
      channel_types,
      name,
   })
}

/// `number` when it is a whole number an `i64` holds.
fn whole(number: f64) -> Option<i64> {
   // 2^63, the first whole number past `i64::MAX`.
   let past = 2.0_f64.powi(63);
   #[expect(clippy::cast_possible_truncation, reason = "a whole number in range")]
   (number.fract() == 0.0 && (-past..past).contains(&number)).then_some(number as i64)
}

/// What `execute` gets for an input.
#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
   /// The text it takes as `args`: what was typed after the name, or the
   /// values as one line.
   pub args:    String,
   /// The values for `ctx.options`, `None` for a command declaring none.
   pub options: Option<Vec<Argument>>,
   /// The subcommand's path for `ctx.subcommand`.
   pub path:    Vec<String>,
}

/// What `execute` gets for `input` to the subcommand at `path`, or why it
/// does not fit the command.
pub fn arguments_of(
   parameters: Option<&[Parameter]>,
   subcommands: &[Subcommand],
   path: &[String],
   input: Input<'_>,
) -> Result<Parsed, String> {
   Ok(match Run::of(parameters, subcommands, path, input)? {
      Run::Text(args) => {
         Parsed {
            args,
            options: None,
            path: Vec::new(),
         }
      },
      Run::Invoked(invocation) => {
         Parsed {
            args:    arguments::joined(&invocation.arguments),
            options: Some(invocation.arguments),
            path:    invocation.path,
         }
      },
   })
}

/// Sets `ctx.options` and `ctx.subcommand` on `context` for a command that
/// declares options or subcommands.
pub fn fill_context<'js>(
   ctx: &Ctx<'js>,
   context: &Object<'js>,
   parsed: &Parsed,
) -> rquickjs::Result<()> {
   let Some(arguments) = &parsed.options else {
      return Ok(());
   };
   context.set("options", options_object(ctx, arguments)?)?;
   context.set("subcommand", parsed.path.clone())
}

/// `arguments` as `ctx.options`, by name: numbers and booleans as themselves,
/// ids as strings, files as `{ filename, contentType, data }`.
pub fn options_object<'js>(
   ctx: &Ctx<'js>,
   arguments: &[Argument],
) -> rquickjs::Result<Object<'js>> {
   let object = Object::new(ctx.clone())?;
   for argument in arguments {
      let value = match &argument.value {
         arguments::Value::Text(text) => {
            Value::from_string(rquickjs::String::from_str(ctx.clone(), text)?)
         },
         #[expect(clippy::cast_precision_loss, reason = "JS numbers are f64")]
         arguments::Value::Integer(number) => Value::new_number(ctx.clone(), *number as f64),
         arguments::Value::Number(number) => Value::new_number(ctx.clone(), *number),
         arguments::Value::Boolean(flag) => Value::new_bool(ctx.clone(), *flag),
         arguments::Value::Attachment(file) => {
            let object = Object::new(ctx.clone())?;
            object.set("filename", file.filename.as_str())?;
            object.set("contentType", file.content_type.as_str())?;
            object.set(
               "data",
               rquickjs::TypedArray::<u8>::new(ctx.clone(), file.bytes.clone())?,
            )?;
            object.into_value()
         },
         arguments::Value::User(id)
         | arguments::Value::Channel(id)
         | arguments::Value::Role(id)
         | arguments::Value::Mentionable(id) => {
            Value::from_string(rquickjs::String::from_str(ctx.clone(), &id.to_string())?)
         },
      };
      object.set(argument.name.as_str(), value)?;
   }
   Ok(object)
}

/// Calls an `autocomplete` function with `typed` and `context`, and sends
/// what it lists to `done` now, or once the promise it returns settles.
pub fn autocomplete<'js>(
   ctx: &Ctx<'js>,
   function: &Function<'js>,
   typed: &str,
   context: Object<'js>,
   done: SyncSender<Vec<Suggestion>>,
) -> rquickjs::Result<()> {
   crate::js::restart_budget(ctx);
   let result = function
      .call::<_, Value<'js>>((typed, context))
      .catch(ctx)
      .map_err(|err| Exception::throw_message(ctx, &err.to_string()))?;
   let Some(promise) = result.as_promise() else {
      let _ = done.try_send(suggestions(&result));
      return Ok(());
   };
   let listed = Function::new(ctx.clone(), move |value: Value<'js>| {
      let _ = done.try_send(suggestions(&value));
   })?;
   promise
      .then()?
      .call::<_, ()>((This(promise.clone()), listed))
}

/// The `{ name, value }` entries, or plain strings, `value` lists.
fn suggestions(value: &Value<'_>) -> Vec<Suggestion> {
   let Some(array) = value.as_array() else {
      return Vec::new();
   };
   let text = |value: &Value<'_>| {
      value
         .as_string()
         .and_then(|text| text.to_string().ok())
         .or_else(|| value.as_number().map(|number| number.to_string()))
   };
   array
      .iter::<Value<'_>>()
      .filter_map(Result::ok)
      .filter_map(|entry| {
         if let Some(label) = text(&entry) {
            return Some(Suggestion {
               value: label.clone(),
               label,
            });
         }
         let object = entry.as_object()?;
         let label = object
            .get::<_, Value<'_>>("name")
            .ok()
            .and_then(|name| text(&name))?;
         let value = object
            .get::<_, Value<'_>>("value")
            .ok()
            .and_then(|value| text(&value))
            .unwrap_or_else(|| label.clone());
         Some(Suggestion { label, value })
      })
      .collect()
}

#[cfg(test)]
mod tests {
   use std::sync::mpsc;

   use rquickjs::{
      Context,
      Runtime,
   };

   use super::*;
   use crate::arguments::Attachment;

   fn with<R>(work: impl FnOnce(Ctx<'_>) -> R) -> R {
      let runtime = Runtime::new().unwrap();
      let context = Context::full(&runtime).unwrap();
      let result = context.with(work);
      while runtime.execute_pending_job().unwrap_or(false) {}
      result
   }

   #[test]
   fn reads_every_option_field() {
      with(|ctx| {
         let options: Object<'_> = ctx
            .eval(
               r#"({
                  name: "pick",
                  options: [
                     { name: "Level", type: "integer", required: true,
                       choices: [{ name: "Low", value: 1 }, { name: "High", value: 9 }] },
                     { name: "ratio", type: "number", minValue: 0.5, maxValue: 2 },
                     { name: "tag", minLength: 2, maxLength: 4, autocomplete: () => [] },
                     { name: "where", type: "channel", channelTypes: [0, 5] },
                     { name: "who", type: "mentionable" },
                     { name: "file", type: "attachment" },
                  ],
               })"#,
            )
            .unwrap();
         let read = declared(&ctx, &options).unwrap();
         let parameters = read.parameters.clone().unwrap();
         assert_eq!(parameters[0].name, "level");
         assert_eq!(parameters[0].choices[1].value, arguments::Value::Integer(9));
         assert_eq!(parameters[1].max_value, Some(2.0));
         assert!(parameters[2].suggested);
         assert_eq!(parameters[2].max_length, Some(4));
         assert_eq!(parameters[3].channel_types, [0, 5]);
         assert_eq!(parameters[4].kind, ParameterKind::Mentionable);
         assert_eq!(parameters[5].kind, ParameterKind::Attachment);
         assert!(read.autocomplete_of(&[], "tag").is_some());
      });
   }

   #[test]
   fn reads_subcommands_and_refuses_mistakes() {
      with(|ctx| {
         let options: Object<'_> = ctx
            .eval(
               r#"({
                  name: "notes",
                  subcommands: [
                     { name: "add", options: [{ name: "text", autocomplete: () => [] }] },
                     { name: "Config", subcommands: [{ name: "show" }] },
                  ],
               })"#,
            )
            .unwrap();
         let read = declared(&ctx, &options).unwrap();
         assert_eq!(read.parameters.as_deref(), Some(&[][..]));
         let paths = arguments::leaves(&read.subcommands)
            .into_iter()
            .map(|leaf| leaf.path.join(" "))
            .collect::<Vec<_>>();
         assert_eq!(paths, ["add", "config show"]);
         assert!(read.autocomplete_of(&["add".to_owned()], "text").is_some());
         for wrong in [
            "({ options: [], subcommands: [] })",
            r#"({ options: [{ name: "n", type: "integer", autocomplete: () => [] }] })"#,
            r#"({ options: [{ name: "n", type: "text", minValue: 1 }] })"#,
            r#"({ options: [{ name: "n", type: "integer", minLength: 1.5 }] })"#,
            r#"({ options: [{ name: "n", type: "file" }] })"#,
            r#"({ subcommands: [{ name: "g", options: [], subcommands: [{ name: "s" }] }] })"#,
         ] {
            let options: Object<'_> = ctx.eval(wrong).unwrap();
            assert!(declared(&ctx, &options).is_err(), "{wrong}");
         }
      });
   }

   #[test]
   fn a_command_without_options_takes_the_line() {
      let text = Parameter {
         name: "text".to_owned(),
         required: true,
         ..Parameter::default()
      };
      let subcommands = vec![Subcommand {
         name:        "add".to_owned(),
         description: "add".to_owned(),
         kind:        SubcommandKind::Leaf(vec![text]),
      }];
      let typed = arguments_of(Some(&[]), &subcommands, &[], Input::Typed("add hi there"));
      let typed = typed.unwrap();
      assert_eq!(
         (typed.args.as_str(), typed.path.as_slice()),
         ("hi there", &["add".to_owned()][..])
      );
      let line = arguments_of(None, &[], &[], Input::Typed(" as typed ")).unwrap();
      assert_eq!((line.args.as_str(), line.options), ("as typed", None));
      assert!(arguments_of(None, &[], &["add".to_owned()], Input::Typed("")).is_err());
   }

   #[test]
   fn fills_options_and_subcommand() {
      with(|ctx| {
         let context = Object::new(ctx.clone()).unwrap();
         let parsed = Parsed {
            args:    String::new(),
            options: Some(vec![
               Argument {
                  name:  "who".to_owned(),
                  value: arguments::Value::Mentionable(5),
               },
               Argument {
                  name:  "file".to_owned(),
                  value: arguments::Value::Attachment(Attachment {
                     filename:     "a.txt".to_owned(),
                     content_type: "text/plain".to_owned(),
                     bytes:        vec![1, 2],
                  }),
               },
            ]),
            path:    vec!["config".to_owned(), "show".to_owned()],
         };
         fill_context(&ctx, &context, &parsed).unwrap();
         ctx.globals().set("ctx", context).unwrap();
         let read: String = ctx
            .eval(
               "`${ctx.options.who} ${ctx.options.file.filename} ${ctx.options.file.data.length} \
                ${ctx.subcommand.join('/')}`",
            )
            .unwrap();
         assert_eq!(read, "5 a.txt 2 config/show");
      });
   }

   #[test]
   fn autocomplete_lists_now_or_once_settled() {
      let (tx, rx) = mpsc::sync_channel(2);
      with(|ctx| {
         let now: Function<'_> = ctx
            .eval(r#"(typed) => [{ name: "Red", value: typed + "!" }, "plain", { value: 1 }]"#)
            .unwrap();
         let context = Object::new(ctx.clone()).unwrap();
         autocomplete(&ctx, &now, "r", context.clone(), tx.clone()).unwrap();
         let later: Function<'_> = ctx
            .eval(r#"async () => [{ name: "Two", value: 2 }]"#)
            .unwrap();
         autocomplete(&ctx, &later, "", context, tx).unwrap();
      });
      let suggestion = |label: &str, value: &str| {
         Suggestion {
            label: label.to_owned(),
            value: value.to_owned(),
         }
      };
      assert_eq!(rx.recv().unwrap(), [
         suggestion("Red", "r!"),
         suggestion("plain", "plain")
      ]);
      assert_eq!(rx.recv().unwrap(), [suggestion("Two", "2")]);
   }
}
