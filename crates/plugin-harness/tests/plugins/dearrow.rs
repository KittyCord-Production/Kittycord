use plugin_harness::{
   App,
   Event,
   Message,
   scenario,
};
use serde::Serialize;

const BRANDING: &str = "https://sponsor.ajay.app/api/branding";
const VIDEO: &str = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";

/// DeArrow's answer for a video, as far as the plugin reads it.
#[derive(Serialize)]
struct Branding {
   titles:     [Title; 1],
   thumbnails: [(); 0],
}

#[derive(Serialize)]
struct Title {
   title:    &'static str,
   original: bool,
   votes:    i64,
   locked:   bool,
}

fn crowd_says(app: &App, title: &'static str, votes: i64) {
   app.web(BRANDING, 200, &Branding {
      titles:     [Title {
         title,
         original: false,
         votes,
         locked: false,
      }],
      thumbnails: [],
   });
}

fn titles(app: &App) -> Vec<String> {
   let message = Message::new(900).video(VIDEO, "YOU WON'T BELIEVE THIS");
   let taken = app
      .receive(Event::MessageCreate, &message)
      .expect("Discord takes the message");
   app.edited()
      .unwrap_or(taken)
      .titles()
      .into_iter()
      .map(str::to_owned)
      .collect()
}

scenario!(retitles_a_video_with_the_crowds_title, |app| {
   crowd_says(app, "A Song From 1987", 12);

   assert_eq!(titles(app), ["A Song From 1987"]);
});

scenario!(keeps_the_title_when_the_crowd_voted_it_down, |app| {
   crowd_says(app, "A Song From 1987", -3);

   assert_eq!(titles(app), ["YOU WON'T BELIEVE THIS"]);
});

scenario!(keeps_the_title_when_switched_off, |app| {
   crowd_says(app, "A Song From 1987", 12);
   app.setting("titles").switch(false);

   assert_eq!(titles(app), ["YOU WON'T BELIEVE THIS"]);
});
