use phoenix_runtime::Decoration;
use plugin_harness::{
   App,
   Change,
   scenario,
};

const SPEAKER: &str = "\u{1F50A}";
const STRUCK: &str = "\u{1F507}";

fn beside(app: &App, spot: Decoration, user: u64) -> Vec<String> {
   app.decorations(spot, user)
      .iter()
      .map(|drawn| drawn.text())
      .collect()
}

scenario!(marks_someone_while_they_are_in_voice, |app| {
   let user = app.user().id();

   app.change(Change::Voice {
      user,
      channel: Some(500),
   });
   assert_eq!(beside(app, Decoration::MemberName, user), [SPEAKER]);
   assert_eq!(beside(app, Decoration::AuthorName, user), [SPEAKER]);

   app.change(Change::Voice {
      user,
      channel: None,
   });
   assert_eq!(beside(app, Decoration::MemberName, user), [""; 0]);
});

scenario!(strikes_the_speaker_for_a_muted_microphone, |app| {
   let user = app.user().id();

   app.change(Change::VoiceMuted { user, channel: 500 });

   assert_eq!(beside(app, Decoration::MemberName, user), [STRUCK]);
});

scenario!(draws_only_where_it_is_switched_on, |app| {
   let user = app.user().id();
   app.change(Change::Voice {
      user,
      channel: Some(500),
   });

   app.setting("memberList").switch(false);

   assert_eq!(beside(app, Decoration::MemberName, user), [""; 0]);
   assert_eq!(beside(app, Decoration::AuthorName, user), [SPEAKER]);
});
