//! `phoenix.commands` on desktop: the commands [`crate::commands`] lists in
//! Discord's `/` list, and running them when picked or typed out.

use std::sync::mpsc;

use phoenix_runtime::{
   CommandOutcome,
   arguments::{
      self,
      Input,
   },
   js::{
      commands::{
         Declared,
         arguments_of,
         declared,
         fill_context,
      },
      restart_budget,
   },
   wasm::commands::{
      MAX_SUGGESTIONS,
      SUGGEST_TIMEOUT,
      Suggestion,
   },
};
use rquickjs::{
   Array,
   CatchResultExt,
   Ctx,
   Exception,
   Function,
   Object,
   Value,
};

use crate::{
   commands::{
      self,
      Entry,
   },
   discord,
   js::{
      Desktop,
      ui,
   },
};

pub fn object<'js>(ctx: &Ctx<'js>, plugin: &str) -> rquickjs::Result<Object<'js>> {
   let object = Object::new(ctx.clone())?;
   let owner = plugin.to_owned();
   object.set(
      "register",
      Function::new(ctx.clone(), move |ctx: Ctx<'js>, options: Object<'js>| {
         let name = options
            .get::<_, Option<String>>("name")?
            .map(|name| name.trim_start_matches('/').to_lowercase())
            .filter(|name| !name.is_empty() && !name.contains(char::is_whitespace));
         let execute = options.get::<_, Option<Function<'js>>>("execute")?;
         let (Some(name), Some(execute)) = (name, execute) else {
            return Err(Exception::throw_type(
               &ctx,
               "commands.register({name, execute}) expected, with a name without spaces",
            ));
         };
         let description = options
            .get::<_, Option<String>>("description")?
            .unwrap_or_default();
         let declared = declared(&ctx, &options)?;
         let registry = ctx
            .userdata::<Desktop<'js>>()
            .ok_or_else(|| Exception::throw_internal(&ctx, "no registry"))?;
         registry
            .commands
            .borrow_mut()
            .insert(name.clone(), Registered {
               plugin: owner.clone(),
               description,
               declared,
               execute: execute.clone(),
            });
         sync(&registry);
         drop(registry);
         Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            let Some(registry) = ctx.userdata::<Desktop<'js>>() else {
               return;
            };
            let mut registered = registry.commands.borrow_mut();
            if registered
               .get(&name)
               .is_some_and(|current| current.execute == execute)
            {
               registered.remove(&name);
               drop(registered);
               sync(&registry);
            }
         })
      })?,
   )?;
   object.set(
      "list",
      Function::new(ctx.clone(), |ctx: Ctx<'js>| {
         let list = Array::new(ctx.clone())?;
         for (at, entry) in commands::entries().into_iter().enumerate() {
            let info = Object::new(ctx.clone())?;
            info.set("name", entry.name)?;
            info.set("description", entry.description)?;
            info.set("plugin", entry.plugin)?;
            list.set(at, info)?;
         }
         Ok::<_, rquickjs::Error>(list)
      })?,
   )?;
   Ok(object)
}

/// A `phoenix.commands.register` call still in effect.
pub struct Registered<'js> {
   pub plugin:      String,
   pub description: String,
   /// The declared `options` or `subcommands`.
   pub declared:    Declared<'js>,
   pub execute:     Function<'js>,
}

fn sync(registry: &Desktop<'_>) {
   let mut entries = registry
      .commands
      .borrow()
      .iter()
      .map(|(name, registered)| {
         Entry {
            name:        name.clone(),
            description: registered.description.clone(),
            plugin:      registered.plugin.clone(),
            parameters:  registered.declared.parameters.clone().unwrap_or_default(),
            subcommands: registered.declared.subcommands.clone(),
         }
      })
      .collect::<Vec<_>>();
   entries.sort_by(|left, right| left.name.cmp(&right.name));
   commands::sync(entries);
}

pub fn unload(registry: &Desktop<'_>, plugin: &str) {
   let mut registered = registry.commands.borrow_mut();
   let before = registered.len();
   registered.retain(|_, command| command.plugin != plugin);
   let changed = registered.len() != before;
   drop(registered);
   if changed {
      sync(registry);
   }
}

/// What a command's `execute` asked to send.
pub enum Outcome {
   /// No plugin registered the name.
   Unknown,
   Nothing,
   Send(String),
}

/// The command `text` types out, like `/name args`.
pub fn typed(text: &str) -> Option<(&str, &str)> {
   let rest = text.strip_prefix('/')?;
   let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
   Some((name, args.trim()))
}

/// Runs the command `name`, which may carry a subcommand's path, with `input`
/// for a message to `channel`.
pub fn run(ctx: &Ctx<'_>, name: &str, input: Input<'_>, channel: &str) -> Outcome {
   let Some(registry) = ctx.userdata::<Desktop<'_>>() else {
      return Outcome::Unknown;
   };
   let (command, path) = arguments::split_name(name);
   let Some((plugin, execute, parsed)) = registry.commands.borrow().get(&command).map(|command| {
      (
         command.plugin.clone(),
         command.execute.clone(),
         arguments_of(
            command.declared.parameters.as_deref(),
            &command.declared.subcommands,
            &path,
            input,
         ),
      )
   }) else {
      if name.eq_ignore_ascii_case(phoenix_runtime::debug::COMMAND) {
         let channel = channel.to_owned();
         std::thread::spawn(move || phoenix_runtime::debug::send(&channel));
         return Outcome::Nothing;
      }
      return Outcome::Unknown;
   };
   drop(registry);
   let parsed = match parsed {
      Ok(parsed) => parsed,
      Err(why) => {
         phoenix_runtime::toast(&format!("/{name}: {why}"));
         return Outcome::Nothing;
      },
   };
   let Ok(context) = ui::send_context(ctx, channel) else {
      return Outcome::Nothing;
   };
   if let Err(err) = fill_context(ctx, &context, &parsed) {
      log::error!("[{plugin}] /{name}: {err}");
      return Outcome::Nothing;
   }
   restart_budget(ctx);
   let result = match execute
      .call::<_, Value<'_>>((parsed.args.as_str(), context))
      .catch(ctx)
   {
      Ok(result) => result,
      Err(err) => {
         log::error!("[{plugin}] /{name}: {err}");
         phoenix_runtime::toast(&format!("/{name} failed, see the console"));
         return Outcome::Nothing;
      },
   };
   if result.is_promise() {
      return Outcome::Nothing;
   }
   let outgoing = match result.as_object() {
      Some(object) if !result.is_string() => {
         object.get::<_, Option<String>>("content").ok().flatten()
      },
      _ => result.as_string().and_then(|text| text.to_string().ok()),
   };
   outgoing
      .filter(|text| !text.is_empty())
      .map_or(Outcome::Nothing, Outcome::Send)
}

/// Runs the JS or else the wasm command `name` with `input`.
pub fn run_any(ctx: Option<&Ctx<'_>>, name: &str, input: Input<'_>, channel: &str) -> Outcome {
   let js = ctx.map_or(Outcome::Unknown, |ctx| {
      run(ctx, name, input.clone(), channel)
   });
   let Outcome::Unknown = js else {
      return js;
   };
   match phoenix_runtime::wasm::commands::run(name, input, channel.parse().ok()) {
      Some(CommandOutcome::Send(text)) => Outcome::Send(text),
      Some(CommandOutcome::Nothing) => Outcome::Nothing,
      None => Outcome::Unknown,
   }
}

/// Runs the JS or else the wasm command `name` with `input`, on the JS engine
/// when there is one.
pub fn run_now(name: &str, input: Input<'_>, channel: &str) -> Outcome {
   match phoenix_runtime::engine() {
      Some(engine) => engine.with(|ctx| run_any(Some(&ctx), name, input, channel)),
      None => run_any(None, name, input, channel),
   }
}

/// Values for `parameter` of the JS or else the wasm command `name` while
/// `typed` is in it; `None` when none suggests for it or it took too long.
/// Waits on a promise, so call it off Discord's threads and the JS engine.
pub fn suggest(
   name: &str,
   parameter: &str,
   typed: String,
   channel: Option<u64>,
) -> Option<Vec<Suggestion>> {
   let (command, path) = arguments::split_name(name);
   let (tx, rx) = mpsc::sync_channel(1);
   let asked = phoenix_runtime::engine().and_then(|engine| {
      engine.with(|ctx| {
         let registry = ctx.userdata::<Desktop<'_>>()?;
         let commands = registry.commands.borrow();
         let registered = commands.get(&command)?;
         let function = registered
            .declared
            .autocomplete_of(&path, parameter)?
            .clone();
         let plugin = registered.plugin.clone();
         drop(commands);
         drop(registry);
         let channel = channel.map_or_else(String::new, |channel| channel.to_string());
         let asked = ui::send_context(&ctx, &channel).and_then(|context| {
            context.set("subcommand", path.clone())?;
            phoenix_runtime::js::commands::autocomplete(&ctx, &function, &typed, context, tx)
         });
         if let Err(err) = asked {
            log::error!("[{plugin}] /{name} {parameter}: {err}");
         }
         Some(())
      })
   });
   if asked.is_none() {
      return phoenix_runtime::wasm::commands::suggest(name, parameter, typed, Vec::new(), channel);
   }
   let mut suggestions = rx.recv_timeout(SUGGEST_TIMEOUT).ok()?;
   suggestions.truncate(MAX_SUGGESTIONS);
   Some(suggestions)
}

/// Sends `text` a command returned too late for Discord to send it, through
/// the `onSend` hooks as the user's message.
pub fn send_late(name: &str, text: String, channel: &str) {
   let text = match phoenix_runtime::engine() {
      Some(engine) => engine.with(|ctx| ui::intercept_text(&ctx, channel, text)),
      None => Some(text),
   };
   let Some(text) = text.and_then(|text| phoenix_runtime::wasm_on_send(text, Some(channel))) else {
      return;
   };
   let Ok(body) = serde_json::to_vec(&Message { content: &text }) else {
      return;
   };
   let headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
   if let Err(err) = discord::send(
      "POST",
      &format!("/channels/{channel}/messages"),
      headers,
      body,
   ) {
      log::error!("/{name}: {err}");
   }
}

#[derive(serde::Serialize)]
struct Message<'a> {
   content: &'a str,
}
