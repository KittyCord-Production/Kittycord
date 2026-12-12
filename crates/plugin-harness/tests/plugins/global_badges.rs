use std::collections::BTreeMap;

use plugin_harness::{
   App,
   Read,
   User,
   scenario,
};
use serde::{
   Deserialize,
   Serialize,
};

/// What Equibadges lists for every user it knows.
#[derive(Serialize)]
struct Equibadges {
   users: BTreeMap<String, [Entry; 1]>,
}

#[derive(Clone, Copy, Serialize)]
struct Entry {
   r#mod:   &'static str,
   badge:   &'static str,
   tooltip: &'static str,
}

const CONTRIBUTOR: Entry = Entry {
   r#mod:   "vencord",
   badge:   "https://badges.vencord.dev/contributor.png",
   tooltip: "Contributor",
};

/// A profile as far as its badges go.
#[derive(Deserialize, Serialize)]
struct Profile {
   badges: Vec<ProfileBadge>,
}

#[derive(Deserialize, Serialize)]
struct ProfileBadge {
   description: String,
}

/// The badge directory of a user.
#[derive(Deserialize, Serialize)]
struct Directory {
   badges: Vec<Listed>,
}

#[derive(Deserialize, Serialize)]
struct Listed {
   name:        String,
   description: String,
}

/// Starts the plugin with `entry` as the one badge Equibadges has for a new
/// user.
fn wearing(app: &App, entry: Entry) -> User {
   let user = app.user();
   app.web("https://badges.equicord.org/users", 200, &Equibadges {
      users: BTreeMap::from([(user.id().to_string(), [entry])]),
   });
   app.restart();
   user
}

fn profile(app: &App, user: User) -> Vec<String> {
   let nitro = Profile {
      badges: vec![ProfileBadge {
         description: "Nitro".to_owned(),
      }],
   };
   app.reads::<Profile>(Read::Profile { user: user.id() }, &nitro)
      .badges
      .into_iter()
      .map(|badge| badge.description)
      .collect()
}

scenario!(puts_a_mods_badge_ahead_of_discords_on_a_profile, |app| {
   let user = wearing(app, CONTRIBUTOR);

   assert_eq!(profile(app, user), ["Vencord Contributor", "Nitro"]);
   assert_eq!(profile(app, app.user()), ["Nitro"]);
});

scenario!(leaves_out_art_from_a_host_it_does_not_know, |app| {
   let user = wearing(app, Entry {
      badge: "https://example.com/contributor.png",
      ..CONTRIBUTOR
   });

   assert_eq!(profile(app, user), ["Nitro"]);
});

scenario!(shows_badgevault_badges_once_switched_on, |app| {
   let user = wearing(app, Entry {
      r#mod:   "badgevault",
      badge:   "https://cdn.discordapp.com/emojis/1.webp",
      tooltip: "Mine",
   });
   assert_eq!(profile(app, user), ["Nitro"]);

   app.setting("badgeVault").switch(true);

   assert_eq!(profile(app, user), ["Mine", "Nitro"]);
});

scenario!(names_the_mod_in_the_badge_directory, |app| {
   let user = wearing(app, CONTRIBUTOR);
   let listed = |app: &App| {
      let empty = Directory { badges: Vec::new() };
      app.reads::<Directory>(Read::Badges { user: user.id() }, &empty)
         .badges
         .into_iter()
         .map(|badge| (badge.name, badge.description))
         .collect::<Vec<(String, String)>>()
   };
   let badge = |description: &str| vec![("Vencord Contributor".to_owned(), description.to_owned())];

   assert_eq!(listed(app), badge("Badge from Vencord."));

   app.setting("showCustom").switch(false);

   assert_eq!(listed(app), badge(""));
});
