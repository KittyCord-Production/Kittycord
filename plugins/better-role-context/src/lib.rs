use std::{
   cell::RefCell,
   collections::HashMap,
};

use sunbird::plugin::{
   json::Value,
   stores::{
      Cell,
      sql,
   },
   types::Place,
   ui::{
      Action,
      Choice,
      MenuAction,
      MenuTarget,
      add_menu_action,
      copy,
      current_place,
      open_url,
      toast,
   },
};

#[derive(Clone, Copy, Default, PartialEq, Eq, sunbird_sdk::Choice)]
enum IconFormat {
   #[default]
   #[choice(value = "png", label = "png")]
   Png,
   #[choice(value = "webp", label = "webp")]
   Webp,
   #[choice(value = "jpg", label = "jpg")]
   Jpg,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "roleIconFileFormat",
      title = "Role icon format",
      description = "File format used when viewing role icons.",
      default = IconFormat::Png
   )]
   format: IconFormat,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Color,
   Icon,
   Id,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RoleInfo {
   color: Option<String>,
   icon:  Option<String>,
}

struct Held {
   _actions: Vec<Action>,
   roles:    HashMap<u64, RoleInfo>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held {
      _actions: Vec::new(),
      roles:    HashMap::new(),
   });
}

mod rolebits {
   pub fn hex(number: u64) -> String {
      format!("#{:06x}", number & 0xff_ffff)
   }

   pub fn icon_url(role_id: u64, icon: &str, format: &str) -> String {
      format!("https://cdn.discordapp.com/role-icons/{role_id}/{icon}.{format}?size=128")
   }

   pub fn top_role(ids: &[u64], positions: &[(u64, u64)], everyone: u64) -> Option<u64> {
      ids.iter()
         .copied()
         .filter(|id| *id != everyone && *id != 0)
         .max_by_key(|id| positions.iter().find(|(role, _)| role == id).map(|(_, position)| *position).unwrap_or(0))
   }

   #[cfg(test)]
   mod tests {
      use super::{
         hex,
         icon_url,
         top_role,
      };

      #[test]
      fn formats_color() {
         assert_eq!(hex(0x1a2b3c), "#1a2b3c");
         assert_eq!(hex(0), "#000000");
      }

      #[test]
      fn formats_url() {
         assert_eq!(icon_url(42, "abc", "webp"), "https://cdn.discordapp.com/role-icons/42/abc.webp?size=128");
      }

      #[test]
      fn picks_top_role() {
         let positions = [(1, 5), (2, 9), (3, 2)];
         assert_eq!(top_role(&[1, 2, 3], &positions, 9), Some(2));
         assert_eq!(top_role(&[9], &positions, 9), None);
      }
   }
}

fn pad(id: u64) -> String {
   format!("{id:020}")
}

fn text_cell(cell: Option<&Cell>) -> Option<String> {
   match cell? {
      Cell::Text(text) => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      Cell::Integer(value) => Some(value.to_string()),
      Cell::Real(value) => Some(value.to_string()),
      _ => None,
   }
}

fn color_of(role: &Value) -> Option<String> {
   let direct = role.get("color").and_then(|value| value.unsigned());
   if let Some(number) = direct.filter(|number| *number != 0) {
      return Some(rolebits::hex(number));
   }
   let primary = role
      .get("colors")
      .and_then(|colors| colors.get("primary"))
      .and_then(|value| value.unsigned())
      .filter(|number| *number != 0);
   primary.map(rolebits::hex)
}

fn roles_of(guild: &Value) -> Vec<Value> {
   match guild.get("roles") {
      Some(value) if value.kind() == sunbird::plugin::json::Kind::Array => value.items(),
      Some(value) if value.kind() == sunbird::plugin::json::Kind::Object => {
         value.entries().into_iter().map(|(_, role)| role).collect()
      },
      _ => Vec::new(),
   }
}

async fn role_of(guild_id: u64, role_id: u64) -> Option<RoleInfo> {
   if let Some(info) = HELD.with_borrow(|held| held.roles.get(&role_id).cloned()) {
      return Some(info);
   }
   let rows = sql(
      "SELECT CAST(v AS TEXT) AS v FROM guilds WHERE k = ? LIMIT 1".to_owned(),
      vec![pad(guild_id)],
   )
   .await
   .ok()?;
   let guild = Value::parse(&text_cell(rows.rows.first()?.first())?)?;
   let info = roles_of(&guild)
      .iter()
      .find(|role| role.get("id").and_then(|value| value.unsigned()) == Some(role_id))
      .map(|role| RoleInfo {
         color: color_of(role),
         icon:  role
            .get("icon")
            .and_then(|value| value.text())
            .filter(|icon| !icon.is_empty()),
      });
   if let Some(info) = &info {
      HELD.with_borrow_mut(|held| {
         if held.roles.len() >= 256 {
            held.roles.clear();
         }
         held.roles.insert(role_id, info.clone());
      });
   }
   info
}

async fn guild_of(channel: Option<u64>) -> Option<u64> {
   let channel = channel?;
   let rows = sql(
      "SELECT k FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{}", pad(channel))],
   )
   .await
   .ok()?;
   let key = text_cell(rows.rows.first()?.first())?;
   let head = key.split(':').next()?;
   let stripped = head.trim_start_matches('0');
   if stripped.is_empty() {
      None
   } else {
      stripped.parse().ok()
   }
}

async fn guild_json(guild_id: u64) -> Option<Value> {
   let rows = sql(
      "SELECT CAST(v AS TEXT) AS v FROM guilds WHERE k = ? LIMIT 1".to_owned(),
      vec![pad(guild_id)],
   )
   .await
   .ok()?;
   Value::parse(&text_cell(rows.rows.first()?.first())?)
}

async fn top_role_of(guild_id: u64, user_id: u64) -> Option<u64> {
   let rows = sql(
      "SELECT CAST(v AS TEXT) AS v FROM members WHERE k = ? LIMIT 1".to_owned(),
      vec![format!("{}:{}", pad(guild_id), pad(user_id))],
   )
   .await
   .ok()?;
   let member = Value::parse(&text_cell(rows.rows.first()?.first())?)?;
   let ids: Vec<u64> = member
      .get("roles")
      .filter(|roles| roles.kind() == sunbird::plugin::json::Kind::Array)
      .map(|roles| roles.items().iter().filter_map(|value| value.unsigned()).collect())
      .unwrap_or_default();
   let guild = guild_json(guild_id).await?;
   let positions: Vec<(u64, u64)> = roles_of(&guild)
      .iter()
      .filter_map(|role| {
         Some((
            role.get("id")?.unsigned()?,
            role.get("position").and_then(|value| value.unsigned()).unwrap_or(0),
         ))
      })
      .collect();
   rolebits::top_role(&ids, &positions, guild_id)
}

fn row(label: &str) -> MenuAction {
   MenuAction {
      row:         Choice {
         label:  label.to_owned(),
         icon:   None,
         danger: false,
      },
      priority:    0,
      conditional: true,
      children:    Vec::new(),
   }
}

struct BetterRoleContext;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Adds role actions to the right click menu of people",
   version: "0.1.0",
   author: "Kittycord",
   tags: Hook,
   settings: Options,
)]
impl Plugin for BetterRoleContext {
   async fn init() -> Result<(), String> {
      let mut actions = Vec::new();
      for (tag, label) in [
         (Hook::Color, "Copy role color"),
         (Hook::Icon, "View role icon"),
         (Hook::Id, "Copy role ID"),
      ] {
         match add_menu_action(u32::from(tag), MenuTarget::User, &row(label)) {
            Ok(action) => actions.push(action),
            Err(err) => {
               if actions.is_empty() {
                  return Err(err.name().to_owned());
               }
            },
         }
      }
      HELD.with_borrow_mut(|held| held._actions = actions);
      Ok(())
   }

   fn menu_action_visible(_tag: Hook, target: MenuTarget, _id: u64) -> bool {
      target == MenuTarget::User
   }

   async fn menu_action(tag: Hook, _child: Option<u32>, _target: MenuTarget, user_id: u64) {
      let Some(guild_id) = guild_of(current_place().channel).await else {
         toast("Open a server first.");
         return;
      };
      let Some(role_id) = top_role_of(guild_id, user_id).await else {
         toast("This person has no role here.");
         return;
      };
      match tag {
         Hook::Id => {
            copy(&role_id.to_string());
            toast("Role ID copied.");
         },
         Hook::Color => match role_of(guild_id, role_id).await.and_then(|info| info.color) {
            Some(color) => {
               copy(&color);
               toast("Role color copied.");
            },
            None => toast("This role has no color."),
         },
         Hook::Icon => match role_of(guild_id, role_id).await.and_then(|info| info.icon) {
            Some(icon) => {
               let format = match Options::load().format {
                  IconFormat::Png => "png",
                  IconFormat::Webp => "webp",
                  IconFormat::Jpg => "jpg",
               };
               if open_url(&rolebits::icon_url(role_id, &icon, format)).is_err() {
                  toast("Could not open the role icon.");
               }
            },
            None => toast("This role has no icon."),
         },
      }
   }

   async fn ui_event(_tag: Hook, _event: exports::sunbird::plugin::ui_handler::Event, _place: Place) {}
}
