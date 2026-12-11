//! `/debug`: posts this install's details and recent log where it runs.
//!
//! The log is the console's, which already scrubbed secret settings, and
//! session headers never reach it.

use std::fmt::Write as _;

use serde::Serialize;

pub const COMMAND: &str = "debug";
pub const DESCRIPTION: &str = "Send Kittycord's recent log and this device's details here";

const FILE: &str = "sunbird-debug.txt";
const BOUNDARY: &str = "sunbird-debug-report-boundary";

/// Posts the report to `channel` and toasts how it went. Blocks on the
/// network, so it runs off Phoenix's threads.
pub fn send(channel: &str) {
   match post(channel) {
      Ok(()) => crate::toast("Sent the debug report"),
      Err(err) => {
         log::error!("/debug: {err}");
         crate::toast("Could not send the debug report");
      },
   }
}

fn post(channel: &str) -> Result<(), String> {
   let platform = crate::platform().ok_or("no platform")?;
   let about = platform.about();
   let plugins = crate::plugins();
   let on = plugins
      .iter()
      .filter(|plugin| plugin.state.is_on())
      .map(|plugin| plugin.name.as_str())
      .collect::<Vec<_>>();
   let failed = plugins
      .iter()
      .filter_map(|plugin| plugin.state.error().map(|_| plugin.name.as_str()))
      .collect::<Vec<_>>();

   let mut summary = format!(
      "**Kittycord debug report**\nKittycord {}",
      crate::update::VERSION
   );
   for (key, value) in &about {
      let _ = write!(summary, "\n{key}: {value}");
   }
   let _ = write!(
      summary,
      "\nPlugins on ({} of {}): {}\nErrors logged: {}",
      on.len(),
      plugins.len(),
      if on.is_empty() {
         "none".to_owned()
      } else {
         on.join(", ")
      },
      crate::console::problems()
   );
   if !failed.is_empty() {
      let _ = write!(summary, "\nFailed to load: {}", failed.join(", "));
   }

   let mut file = format!("Kittycord {}\n", crate::update::VERSION);
   for (key, value) in &about {
      let _ = writeln!(file, "{key}: {value}");
   }
   file.push_str("\nPlugins\n");
   for plugin in &plugins {
      let state = match plugin.state.error() {
         Some(error) => format!("failed: {error}"),
         None if plugin.state.is_on() => "on".to_owned(),
         None => "off".to_owned(),
      };
      let version = plugin.header.version.as_deref().unwrap_or("?");
      let _ = writeln!(file, "{} {version} ({state})", plugin.name);
   }
   file.push_str("\nLog, oldest first\n");
   for line in crate::console::lines().iter().rev() {
      let _ = writeln!(file, "{} {:<5} {}", line.time, line.level, line.text);
   }

   let response = platform
      .discord(
         "POST",
         &format!("/channels/{channel}/messages"),
         vec![(
            "Content-Type".to_owned(),
            format!("multipart/form-data; boundary={BOUNDARY}"),
         )],
         multipart(&summary, &file)?,
      )
      .map_err(|err| err.to_string())?;
   if (200..300).contains(&response.status) {
      Ok(())
   } else {
      Err(format!("Discord answered {}", response.status))
   }
}

#[derive(Serialize)]
struct Payload<'a> {
   content:     &'a str,
   attachments: [Attachment; 1],
}

#[derive(Serialize)]
struct Attachment {
   id:       u8,
   filename: &'static str,
}

/// The message as `payload_json` and the log as `files[0]`.
fn multipart(summary: &str, file: &str) -> Result<Vec<u8>, String> {
   let payload = serde_json::to_string(&Payload {
      content:     summary,
      attachments: [Attachment {
         id:       0,
         filename: FILE,
      }],
   })
   .map_err(|err| err.to_string())?;
   Ok(format!(
      "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: \
       application/json\r\n\r\n{payload}\r\n--{BOUNDARY}\r\nContent-Disposition: form-data; \
       name=\"files[0]\"; filename=\"{FILE}\"\r\nContent-Type: \
       text/plain\r\n\r\n{file}\r\n--{BOUNDARY}--\r\n"
   )
   .into_bytes())
}
