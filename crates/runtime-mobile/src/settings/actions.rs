//! The runtime calls behind presses, submits and picked files.

use std::sync::atomic::Ordering;

use phoenix_runtime::{
   Chosen,
   Control,
   PluginInfo,
   installer::Installed,
   update::Catalog,
};
use phoenix_themes::{
   Param,
   ParamKind,
   Picked,
};
use serde_json::Value;

use crate::settings::{
   Field,
   Job,
   LOG_QUEUED,
   Press,
   TITLE,
   WORKER,
   settings,
   theme::Color,
};

fn plugin(index: usize) -> Option<PluginInfo> {
   settings().plugins.get(index).cloned()
}

/// Makes the runtime calls `job` asks for. They take the engine lock, so they
/// run before the settings lock is taken.
pub fn act(job: &Job) {
   match *job {
      Job::Log => LOG_QUEUED.store(false, Ordering::Relaxed),
      // The editor is multiline: Enter is a newline there, and Save saves.
      Job::Submit(Field::Code(_))
      | Job::NavigateTo(_)
      | Job::Draft(..)
      | Job::Refresh
      | Job::ThemeChanged => {},
      Job::Submit(field) => submit(field),
      Job::PickedTheme(ref picked) => {
         let result = match picked {
            Ok(Some((file, bytes))) => crate::themes::looks::import(file, bytes),
            Ok(None) => return,
            Err(err) => Err(format!("The file picker failed: {err}")),
         };
         theme_status(result);
      },
      Job::Picked(ref picked) => {
         match picked {
            Ok(Some((file, bytes))) => {
               let file = if file.is_empty() { "plugin.js" } else { file };
               installed(phoenix_runtime::install_file(file, bytes.clone()), file);
            },
            Ok(None) => {},
            Err(err) => {
               log::error!("file picker: {err}");
               settings().install_status = Some((
                  format!("The file picker failed: {err}"),
                  Color::Error.argb(),
               ));
            },
         }
      },
      Job::Press(pressed) => press(pressed),
   }
}

fn submit(field: Field) {
   let Some(draft) = settings().drafts.remove(&field) else {
      return;
   };
   let input = draft.trim();
   match field {
      Field::Eval if !input.is_empty() => phoenix_runtime::evaluate(input),
      Field::Install if !input.is_empty() => {
         installed(phoenix_runtime::install(input), input);
      },
      Field::ThemeUrl if !input.is_empty() => theme_status(crate::themes::looks::download(input)),
      Field::ThemeParam(theme, at) => pick_param(theme, at, |param, _| typed(param, input)),
      Field::Setting(index, at) => {
         let Some(plugin) = plugin(index) else {
            return;
         };
         let Some(setting) = plugin.settings.get(at) else {
            return;
         };
         let value = match setting.control {
            Control::Text(_) | Control::Secret(_) => Chosen::Text(draft.clone()),
            Control::Number(_) => {
               let Ok(number) = input.parse::<f64>() else {
                  log::error!(
                     "[{}] {}: {input:?} is not a number",
                     plugin.name,
                     setting.key
                  );
                  return;
               };
               Chosen::Number(number)
            },
            Control::Switch(_)
            | Control::Select { .. }
            | Control::Multi { .. }
            | Control::Button
            | Control::Notice { .. }
            | Control::Shortcut { .. } => return,
         };
         phoenix_runtime::set_setting(&plugin.name, &setting.key, value);
      },
      Field::Eval | Field::Install | Field::ThemeUrl | Field::Code(_) => {},
   }
}

#[expect(clippy::too_many_lines, reason = "one arm per press")]
fn press(pressed: Press) {
   match pressed {
      Press::PickFile => crate::picker::pick(crate::settings::picked),
      Press::PickTheme => crate::picker::pick(crate::settings::picked_theme),
      Press::ToggleTheme(index) => toggle_theme(index),
      Press::DeleteTheme(index) => delete_theme(index),
      Press::ThemeParam(theme, at, option) => {
         pick_param(theme, at, |param, picked| press_value(param, picked, option));
      },
      // The editor starts from the plugin's code, kept as the field's draft.
      Press::EditCode(index) => {
         if let Some(plugin) = plugin(index)
            && let Some(source) = phoenix_runtime::source(&plugin.name)
         {
            settings().drafts.insert(Field::Code(index), source);
         }
      },
      Press::SaveCode(index) => {
         let draft = settings().drafts.get(&Field::Code(index)).cloned();
         if let (Some(plugin), Some(source)) = (plugin(index), draft) {
            match phoenix_runtime::save_source(&plugin.name, source) {
               Ok(()) => log::info!("saved {} and restarted it", plugin.name),
               Err(err) => {
                  log::error!("saving {} failed: {err}", plugin.name);
                  let _ = crate::picker::toast(&err.to_string());
               },
            }
         }
      },
      Press::Toggle(index) => {
         if let Some(plugin) = plugin(index) {
            phoenix_runtime::set_enabled(&plugin.name, !plugin.state.is_on());
         }
      },
      Press::Reload(index) => {
         if let Some(plugin) = plugin(index) {
            phoenix_runtime::reload(&plugin.name);
         }
      },
      Press::Uninstall(index) => {
         if let Some(plugin) = plugin(index) {
            match phoenix_runtime::uninstall(&plugin.name) {
               Ok(outcome) => log::info!("{}", uninstalled(&plugin.name, outcome)),
               Err(err) => log::error!("uninstall failed: {err}"),
            }
         }
      },
      Press::Setting(index, at) => {
         let Some(plugin) = plugin(index) else {
            return;
         };
         match plugin
            .settings
            .get(at)
            .map(|setting| (&setting.key, &setting.control))
         {
            Some((key, Control::Switch(on))) => {
               phoenix_runtime::set_setting(&plugin.name, key, Chosen::Switch(!on));
            },
            Some((key, Control::Button)) => phoenix_runtime::press(&plugin.name, key),
            _ => {},
         }
      },
      Press::Choose(index, at, option) => {
         if let Some(plugin) = plugin(index)
            && let Some(setting) = plugin.settings.get(at)
            && let Some(value) = setting.control.pick(option)
         {
            phoenix_runtime::set_setting(&plugin.name, &setting.key, value);
         }
      },
      Press::Listed(index) => listed(index),
      Press::CheckUpdates => check_updates(),
      Press::ApplyUpdate => {
         phoenix_runtime::update::apply();
      },
      Press::OpenSite => {
         if let Err(err) = crate::picker::open(phoenix_runtime::update::SITE) {
            log::error!("opening {}: {err}", phoenix_runtime::update::SITE);
         }
      },
      Press::ToggleStaff => {
         phoenix_runtime::set_staff_enabled(!phoenix_runtime::staff_enabled());
      },
      Press::ToggleRemoteShell => {
         phoenix_runtime::set_remote_shell_enabled(!phoenix_runtime::remote_shell_enabled());
      },
      Press::ToggleChannel => toggle_channel(),
      Press::ToggleHideInstalled => {
         let mut settings = settings();
         settings.hide_installed = !settings.hide_installed;
      },
      Press::OpenInstall => phoenix_runtime::update::fetch_catalog(),
      Press::StartDiscordUpdate => {
         #[cfg(target_os = "android")]
         crate::discord_update::start();
      },
      Press::OpenMain
      | Press::OpenThemes
      | Press::OpenConsole
      | Press::OpenPlugin(_)
      | Press::OpenTheme(_)
      | Press::OpenDiscordUpdate
      | Press::Measure
      | Press::Back => {},
   }
}

fn toggle_theme(index: usize) {
   use crate::themes::looks::{
      self,
      Owner,
   };
   let Some(theme) = looks::list().into_iter().nth(index) else {
      return;
   };
   if looks::active_file().as_deref() == Some(theme.file.as_str()) {
      looks::clear();
   } else if let Err(err) = looks::apply_file(Owner::Settings, &theme.file) {
      theme_status(Err(err));
   }
}

/// Saves what `value` picks for parameter `at` of the theme showing, once
/// the parameter takes it and it differs from what is picked now.
fn pick_param(theme: usize, at: usize, value: impl FnOnce(&Param, &Picked) -> Option<Value>) {
   use crate::themes::looks;
   let Some((file, param)) = looks::list().into_iter().nth(theme).and_then(|theme| {
      let param = theme.params.into_iter().nth(at)?;
      Some((theme.file, param))
   }) else {
      return;
   };
   let mut picked = looks::picked(&file);
   let Some(value) = value(&param, &picked).and_then(|value| param.accept(&value)) else {
      return;
   };
   if param.value(&picked) != value {
      picked.insert(param.name, value);
      looks::set_picked(&file, picked);
   }
}

/// What a press on `param` picks: the other state of a switch, or option
/// `option` of a select.
fn press_value(param: &Param, picked: &Picked, option: usize) -> Option<Value> {
   match &param.kind {
      ParamKind::Switch { .. } => Some(Value::Bool(param.value(picked) != Value::Bool(true))),
      ParamKind::Select { options } => options.get(option).cloned().map(Value::String),
      ParamKind::Number { .. } | ParamKind::Color { .. } => None,
   }
}

/// What typed `text` gives a number or color parameter. A color takes six
/// digits only, so "#123" on the way to "#123456" applies nothing.
fn typed(param: &Param, text: &str) -> Option<Value> {
   match param.kind {
      ParamKind::Number { .. } => {
         serde_json::Number::from_f64(text.parse().ok()?).map(Value::Number)
      },
      ParamKind::Color { .. } => {
         let digits = text.strip_prefix('#').unwrap_or(text);
         (digits.len() == 6).then(|| Value::String(format!("#{digits}")))
      },
      ParamKind::Switch { .. } | ParamKind::Select { .. } => None,
   }
}

/// The first press arms a theme's Delete and the second deletes it.
fn delete_theme(index: usize) {
   let Some(theme) = crate::themes::looks::list().into_iter().nth(index) else {
      return;
   };
   theme_status(crate::themes::looks::delete(&theme.file));
}

/// Logs a theme import or delete and keeps it for the Themes page.
fn theme_status(result: Result<String, String>) {
   let status = match result {
      Ok(done) => {
         log::info!("themes: {done}");
         (format!("{done}."), Color::String.argb())
      },
      Err(err) => {
         log::warn!("themes: {err}");
         (err, Color::Error.argb())
      },
   };
   settings().theme_status = Some(status);
}

/// Saves the other update channel and asks it for updates, which offer its
/// loader even when it is older than this one.
fn toggle_channel() {
   use phoenix_runtime::update::{
      self,
      Channel,
   };
   let next = match update::channel() {
      Channel::Stable => Channel::Prerelease,
      Channel::Prerelease => Channel::Stable,
   };
   match update::select_channel(next) {
      Ok(()) => update::check_now(),
      Err(err) => {
         log::error!("switching to {}: {err}", next.name());
         let _ = crate::picker::toast(&format!("Couldn't switch channels: {err}"));
      },
   }
}

/// Sunbird's and its plugins' updates, and on Android Discord's.
fn check_updates() {
   phoenix_runtime::update::check_now();
   #[cfg(target_os = "android")]
   std::thread::spawn(crate::discord_update::check);
}

/// Installs a plugin the site lists, or uninstalls a downloaded copy. One
/// bundled in the APK stays.
fn listed(index: usize) {
   let Catalog::Loaded(listed) = phoenix_runtime::update::catalog() else {
      return;
   };
   let Some(plugin) = listed.get(index) else {
      return;
   };
   let present = settings()
      .plugins
      .iter()
      .find(|other| other.name == plugin.name)
      .cloned();
   match present {
      None => {
         let name = plugin.name.clone();
         {
            let mut state = settings();
            if state.installing.contains(&name) {
               return;
            }
            state.installing.push(name.clone());
         }
         // Off the worker, so the page shows the download while it runs and
         // a second tap finds it underway.
         std::thread::spawn(move || {
            installed(phoenix_runtime::update::install_listed(&name), &name);
            settings().installing.retain(|other| *other != name);
            if let Some(worker) = WORKER.get() {
               let _ = worker.send(Job::Refresh);
            }
         });
      },
      Some(info) if info.installed => {
         settings().install_status = Some(match phoenix_runtime::uninstall(&info.name) {
            Ok(outcome) => {
               (
                  format!("{}.", uninstalled(&info.name, outcome)),
                  Color::String.argb(),
               )
            },
            Err(err) => (format!("Uninstall failed: {err}"), Color::Error.argb()),
         });
      },
      Some(_) => {},
   }
}

fn uninstalled(name: &str, outcome: phoenix_runtime::Uninstalled) -> String {
   match outcome {
      phoenix_runtime::Uninstalled::Removed => format!("Uninstalled {name}"),
      phoenix_runtime::Uninstalled::RestoredBundled => format!("Restored the bundled {name}"),
   }
}

/// Logs an install's outcome and keeps it for the install page.
fn installed(result: Result<Installed, phoenix_runtime::Error>, from: &str) {
   let status = match result {
      Ok(installed) => {
         log::info!("{installed} from {from}");
         (
            format!("{installed}. It is on the {TITLE} page now."),
            Color::String.argb(),
         )
      },
      Err(err) => {
         log::error!("install failed: {err}");
         (format!("Install failed: {err}"), Color::Error.argb())
      },
   };
   settings().install_status = Some(status);
}
