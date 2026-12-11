use std::cell::RefCell;

use sunbird::plugin::{
   commands::{
      Branch,
      Command,
      CommandShape,
      Invocation,
      Outcome,
      Subcommand,
      declare_command,
   },
   discord::get,
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   json::Value,
   types::Place,
   ui::copy,
};

const PATH: &str = "/users/@me/invites";
const FAILED: &str = "Couldn't reach Discord.";

thread_local! {
   static HELD: RefCell<Option<Command>> = const { RefCell::new(None) };
}

fn subcommand(name: &str, description: &str) -> Branch {
   Branch::Subcommand(Subcommand {
      name:        name.to_owned(),
      description: description.to_owned(),
      options:     Vec::new(),
   })
}

fn ok(status: u16) -> bool {
   (200..300).contains(&status)
}

fn times(count: u64, unit: &str) -> String {
   format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

fn duration(seconds: u64) -> String {
   match seconds {
      s if s >= 604_800 && s % 604_800 == 0 => times(s / 604_800, "week"),
      s if s >= 86_400 && s % 86_400 == 0 => times(s / 86_400, "day"),
      s if s >= 3600 && s % 3600 == 0 => times(s / 3600, "hour"),
      s => times(s.div_ceil(60), "minute"),
   }
}

fn lifetime(invite: &Value) -> String {
   let age = invite
      .get("max_age")
      .and_then(|age| age.unsigned())
      .filter(|age| *age > 0);
   let uses = invite
      .get("max_uses")
      .and_then(|uses| uses.unsigned())
      .filter(|uses| *uses > 0);
   match (age, uses) {
      (Some(age), Some(uses)) => {
         format!("It works for {} and {}.", duration(age), times(uses, "use"))
      },
      (Some(age), None) => format!("It works for {}.", duration(age)),
      (None, Some(uses)) => format!("It works for {}.", times(uses, "use")),
      (None, None) => "It never expires.".to_owned(),
   }
}

async fn create() -> Outcome {
   let Ok(response) = send(Write {
      method: WriteMethod::Post,
      path:   PATH.to_owned(),
      body:   Some("{}".to_owned()),
   })
   .await
   else {
      return Outcome::Reply(FAILED.to_owned());
   };
   let invite = Value::parse(&response.body);
   let code = invite
      .as_ref()
      .and_then(|invite| invite.get("code")?.text());
   match (ok(response.status), invite, code) {
      (true, Some(invite), Some(code)) => {
         copy(&format!("https://discord.gg/{code}"));
         Outcome::Reply(format!("Friend invite copied. {}", lifetime(&invite)))
      },
      _ => Outcome::Reply("Couldn't create a friend invite.".to_owned()),
   }
}

async fn list() -> Outcome {
   let Ok(response) = get(PATH.to_owned()).await else {
      return Outcome::Reply(FAILED.to_owned());
   };
   let Some(invites) = Value::parse(&response.body).filter(|_| ok(response.status)) else {
      return Outcome::Reply("Couldn't load your friend invites.".to_owned());
   };
   let lines = invites
      .items()
      .iter()
      .filter_map(|invite| {
         let code = invite.get("code")?.text()?;
         let uses = invite
            .get("uses")
            .and_then(|uses| uses.unsigned())
            .unwrap_or(0);
         let max = invite
            .get("max_uses")
            .and_then(|max| max.unsigned())
            .unwrap_or(0);
         Some(if max > 0 {
            format!("{code}: {} left", max.saturating_sub(uses))
         } else {
            format!("{code}: no use limit")
         })
      })
      .collect::<Vec<_>>();
   Outcome::Reply(if lines.is_empty() {
      "You have no friend invites.".to_owned()
   } else {
      lines.join("\n")
   })
}

async fn revoke() -> Outcome {
   let sent = send(Write {
      method: WriteMethod::Delete,
      path:   PATH.to_owned(),
      body:   None,
   })
   .await;
   Outcome::Reply(match sent {
      Ok(response) if ok(response.status) => "All friend invites revoked.".to_owned(),
      Ok(_) => "Couldn't revoke your friend invites.".to_owned(),
      Err(_) => FAILED.to_owned(),
   })
}

struct FriendInvites;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [discord_read, discord_write],
   description: "Adds /friend-invite to create, list and revoke your friend invites",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for FriendInvites {
   async fn init() -> Result<(), String> {
      let command = declare_command(
         0,
         "friend-invite",
         "Manage your friend invites",
         None,
         &CommandShape::Subcommands(vec![
            subcommand("create", "Create a friend invite and copy its link"),
            subcommand("list", "Show your friend invites"),
            subcommand("revoke", "Revoke all your friend invites"),
         ]),
      )
      .map_err(|err| format!("no /friend-invite command: {err:?}"))?;
      HELD.set(Some(command));
      Ok(())
   }

   async fn invoked(_tag: u32, invocation: Invocation, _place: Place) -> Outcome {
      match invocation.path.first().map(String::as_str) {
         Some("create") => create().await,
         Some("list") => list().await,
         Some("revoke") => revoke().await,
         _ => Outcome::None,
      }
   }
}
