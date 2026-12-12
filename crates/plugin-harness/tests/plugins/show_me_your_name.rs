use phoenix_runtime::Decoration;
use plugin_harness::{
   App,
   User,
   scenario,
};

/// What the plugin writes after `user`'s name in the member list.
fn after_name(app: &App, user: User) -> Vec<String> {
   app.decorations(Decoration::MemberName, user.id())
      .iter()
      .map(|piece| piece.text().to_owned())
      .collect()
}

scenario!(shows_the_username_of_someone_with_a_nickname, |app| {
   let user = app.user();
   app.server().member(user).nickname("Nick");

   assert_eq!(after_name(app, user), [user.username()]);
});

scenario!(shows_the_username_of_someone_with_a_display_name, |app| {
   let user = app.user();
   user.display_name("Someone Else");

   assert_eq!(after_name(app, user), [user.username()]);
});

scenario!(shows_a_matching_username_only_when_set_to, |app| {
   let user = app.user();
   user.display_name(&user.username().to_uppercase());
   assert!(after_name(app, user).is_empty());

   app.setting("always").switch(true);

   assert_eq!(after_name(app, user), [user.username()]);
});

scenario!(writes_the_username_in_the_style_picked, |app| {
   let user = app.user();
   user.display_name("Someone Else");

   app.setting("style").pick("at");

   assert_eq!(after_name(app, user), [format!("@{}", user.username())]);
});

scenario!(leaves_the_member_list_alone_when_switched_off, |app| {
   let user = app.user();
   user.display_name("Someone Else");

   app.setting("memberList").switch(false);

   assert!(after_name(app, user).is_empty());
});
