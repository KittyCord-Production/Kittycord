use std::{
   cell::RefCell,
   collections::HashMap,
};

use sunbird::plugin::{
   discord::get,
   json::{
      Kind,
      Value,
   },
   stores::{
      Cell,
      sql,
   },
   ui::{
      Action,
      Choice,
      MenuAction,
      MenuTarget,
      add_menu_action,
      copy,
      open_url,
      toast,
   },
};

const CDN: &str = "https://cdn.discordapp.com";

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   ViewAvatar,
   CopyAvatar,
   ViewBanner,
   CopyBanner,
}

#[derive(Default, Clone)]
struct Profile {
   avatar:   Option<String>,
   banner:   Option<String>,
   username: Option<String>,
   loaded:   bool,
}

#[derive(Default)]
struct State {
   actions:  Vec<Action>,
   profiles: HashMap<u64, Profile>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

fn row(tag: Hook, label: &str) -> Result<Action, String> {
   add_menu_action(
      tag.into(),
      MenuTarget::User,
      &MenuAction {
         row:         Choice {
            label:  label.to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: true,
         children:    Vec::new(),
      },
   )
   .map_err(|err| format!("no menu rows on people: {}", err.name()))
}

fn find_string(value: &Value, key: &str) -> Option<String> {
   match value.kind() {
      Kind::Object => {
         if let Some(found) = value.get(key).and_then(|field| field.text()) {
            return Some(found.to_owned());
         }
         for (_, item) in value.entries() {
            if let Some(found) = find_string(&item, key) {
               return Some(found);
            }
         }
         None
      },
      Kind::Array => value.items().iter().find_map(|item| find_string(item, key)),
      _ => None,
   }
}

fn extension(hash: &str) -> &'static str {
   if hash.starts_with("a_") { "gif" } else { "png" }
}

fn avatar_url(user: u64, hash: Option<&str>) -> String {
   match hash {
      Some(hash) => format!("{CDN}/avatars/{user}/{hash}.{}?size=4096", extension(hash)),
      None => {
         let index = (user >> 22) % 6;
         format!("{CDN}/embed/avatars/{index}.png")
      },
   }
}

fn banner_url(user: u64, hash: &str) -> String {
   format!("{CDN}/banners/{user}/{hash}.{}?size=4096", extension(hash))
}

fn cached(user: u64) -> Profile {
   STATE.with_borrow(|state| state.profiles.get(&user).cloned().unwrap_or_default())
}

fn store(user: u64, profile: Profile) {
   STATE.with_borrow_mut(|state| {
      let entry = state.profiles.entry(user).or_default();
      if profile.avatar.is_some() {
         entry.avatar = profile.avatar;
      }
      if profile.banner.is_some() {
         entry.banner = profile.banner;
      }
      if profile.username.is_some() {
         entry.username = profile.username;
      }
      entry.loaded = true;
   });
}

fn has_banner(user: u64) -> bool {
   cached(user).banner.is_some()
}

async fn fetch_json(path: &str) -> Option<Value> {
   let response = get(path.to_owned()).await.ok()?;
   if !(200..300).contains(&response.status) {
      return None;
   }
   Value::parse(&response.body)
}

async fn cached_user(user: u64) -> Option<Profile> {
   let rows = sql(
      "SELECT json_extract(CAST(v AS TEXT), '$.avatar'), json_extract(CAST(v AS TEXT), '$.banner'), \
       json_extract(CAST(v AS TEXT), '$.username') FROM users WHERE k = ? LIMIT 1"
         .to_owned(),
      vec![format!("{user:020}")],
   )
   .await
   .ok()?;
   let row = rows.rows.first()?;
   let text = |index: usize| match row.get(index) {
      Some(Cell::Text(text)) => Some(text.clone()),
      Some(Cell::Blob(bytes)) => String::from_utf8(bytes.clone()).ok().filter(|s| !s.is_empty()),
      _ => None,
   };
   Some(Profile {
      avatar:   text(0),
      banner:   text(1),
      username: text(2),
      loaded:   true,
   })
}

async fn load_profile(user: u64) {
   if let Some(profile) = cached_user(user).await {
      store(user, profile);
      return;
   }
   if let Some(value) = fetch_json(&format!("/users/{user}/profile")).await {
      store(
         user,
         Profile {
            avatar:   find_string(&value, "avatar"),
            banner:   find_string(&value, "banner"),
            username: find_string(&value, "username"),
            loaded:   true,
         },
      );
      return;
   }
   if let Some(value) = fetch_json(&format!("/users/{user}")).await {
      store(
         user,
         Profile {
            avatar:   find_string(&value, "avatar"),
            banner:   None,
            username: find_string(&value, "username"),
            loaded:   true,
         },
      );
   }
}

async fn ensure(user: u64) {
   if !cached(user).loaded {
      load_profile(user).await;
   }
}

async fn avatar_for(user: u64) -> String {
   ensure(user).await;
   avatar_url(user, cached(user).avatar.as_deref())
}

async fn banner_for(user: u64) -> Option<String> {
   ensure(user).await;
   cached(user).banner.as_deref().map(|hash| banner_url(user, hash))
}

fn visible(tag: Hook, user: u64) -> bool {
   match tag {
      Hook::ViewBanner | Hook::CopyBanner => has_banner(user),
      _ => true,
   }
}

fn open_image(url: &str) {
   if open_url(url).is_err() {
      copy(url);
      toast("Copied.");
   }
}

struct ProfileMedia;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [discord_read, gateway],
   description: "View and copy full resolution avatars and banners from the user right-click menu",
   version: "0.1.0",
   author: "Kittycord",
   tags: Hook,
)]
impl Plugin for ProfileMedia {
   async fn init() -> Result<(), String> {
      let actions = vec![
         row(Hook::ViewAvatar, "View Avatar")?,
         row(Hook::CopyAvatar, "Copy Avatar Link")?,
         row(Hook::ViewBanner, "View Banner")?,
         row(Hook::CopyBanner, "Copy Banner Link")?,
      ];
      STATE.with_borrow_mut(|state| {
         state.actions = actions;
      });
      Ok(())
   }

   fn menu_action_visible(tag: Hook, target: MenuTarget, id: u64) -> bool {
      target == MenuTarget::User && visible(tag, id)
   }

   async fn menu_action(tag: Hook, _child: Option<u32>, _target: MenuTarget, id: u64) {
      match tag {
         Hook::ViewAvatar => open_image(&avatar_for(id).await),
         Hook::CopyAvatar => {
            copy(&avatar_for(id).await);
            toast("Copied.");
         },
         Hook::ViewBanner => match banner_for(id).await {
            Some(url) => open_image(&url),
            None => toast("No banner."),
         },
         Hook::CopyBanner => match banner_for(id).await {
            Some(url) => {
               copy(&url);
               toast("Copied.");
            },
            None => toast("No banner."),
         },
      }
   }
}
