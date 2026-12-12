use plugin_harness::{
   Event,
   Message,
   scenario,
};

scenario!(keeps_a_message_with_a_blocked_word_from_discord, |app| {
   app.setting("blockedWords").text("spoiler\nleak");

   let blocked = Message::new(900).saying("Huge SPOILER ahead");
   let fine = Message::new(901).saying("nothing to see");

   assert!(app.receive(Event::MessageCreate, &blocked).is_none());
   assert!(app.receive(Event::MessageCreate, &fine).is_some());
});

scenario!(matches_case_when_set_to, |app| {
   app.setting("blockedWords").text("spoiler");
   app.setting("caseSensitive").switch(true);

   let shouted = Message::new(900).saying("Huge SPOILER ahead");

   assert!(app.receive(Event::MessageCreate, &shouted).is_some());
});

scenario!(reads_the_words_as_regexes_when_set_to, |app| {
   app.setting("useRegex").switch(true);
   app.setting("blockedWords").text("sp[o0]iler");

   let blocked = Message::new(900).saying("sp0iler");

   assert!(app.receive(Event::MessageCreate, &blocked).is_none());
});
