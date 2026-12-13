//! Which friends are online, from `READY_SUPPLEMENTAL`'s friend presences and
//! the guild-less `PRESENCE_UPDATE`s after it, which are friends' own.

use std::{
   collections::HashMap,
   sync::{
      Mutex,
      PoisonError,
   },
};

use serde::Deserialize;

/// By user id, whether that friend is online. `None` before
/// `READY_SUPPLEMENTAL`.
static FRIENDS: Mutex<Option<HashMap<u64, bool>>> = Mutex::new(None);

#[derive(Deserialize)]
struct Supplemental {
   merged_presences: Merged,
}

#[derive(Deserialize)]
struct Merged {
   #[serde(default)]
   friends: Vec<FriendPresence>,
}

#[derive(Deserialize)]
struct FriendPresence {
   user_id: String,
   status:  String,
}

#[derive(Deserialize)]
struct PresenceUpdate {
   user:     User,
   status:   String,
   guild_id: Option<String>,
}

#[derive(Deserialize)]
struct User {
   id: String,
}

fn online(status: &str) -> bool {
   status != "offline" && status != "invisible"
}

fn friends() -> std::sync::MutexGuard<'static, Option<HashMap<u64, bool>>> {
   FRIENDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts over from the friend presences in `READY_SUPPLEMENTAL`'s `json`.
pub fn ready_supplemental(json: &str) {
   let supplemental = match serde_json::from_str::<Supplemental>(json) {
      Ok(supplemental) => supplemental,
      Err(err) => {
         log::warn!("presence: READY_SUPPLEMENTAL does not parse: {err}");
         return;
      },
   };
   let statuses = supplemental
      .merged_presences
      .friends
      .iter()
      .filter_map(|presence| Some((presence.user_id.parse().ok()?, online(&presence.status))))
      .collect();
   *friends() = Some(statuses);
}

/// Takes a friend's new status from a guild-less `PRESENCE_UPDATE`'s `json`.
pub fn presence_update(json: &str) {
   // Members' presences carry their server and outnumber friends' by far.
   if json.contains("\"guild_id\":\"") {
      return;
   }
   let Ok(update) = serde_json::from_str::<PresenceUpdate>(json) else {
      return;
   };
   let (None, Ok(id)) = (update.guild_id, update.user.id.parse()) else {
      return;
   };
   if let Some(statuses) = friends().as_mut() {
      statuses.insert(id, online(&update.status));
   }
}

/// How many friends are online, idle or busy. `None` before
/// `READY_SUPPLEMENTAL`.
#[must_use]
pub fn online_friends() -> Option<u32> {
   friends().as_ref().map(|statuses| {
      u32::try_from(statuses.values().filter(|&&online| online).count()).unwrap_or(u32::MAX)
   })
}
