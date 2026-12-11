use std::cell::RefCell;

use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      now,
      sleep,
   },
   ui::{
      Panel,
      UserPanel,
      add_user_panel,
   },
};
use sunbird_sdk::Event;

#[derive(Default)]
struct State {
   hooks:   Vec<Subscription>,
   panel:   Option<UserPanel>,
   me:      Option<u64>,
   /// READY's voice session. A voice state for another session is another
   /// device's call.
   session: Option<String>,
   channel: Option<u64>,
   /// When the current call started, 0 outside one. A tick loop stops once it
   /// no longer matches.
   started: u64,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

/// `M:SS`, or `H:MM:SS` past an hour.
fn format(ms: u64) -> String {
   let seconds = ms / 1000;
   let minutes = seconds / 60;
   if minutes >= 60 {
      format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds % 60)
   } else {
      format!("{minutes}:{:02}", seconds % 60)
   }
}

fn drawn(since: u64) -> Panel {
   Panel {
      image:    None,
      title:    "In call".to_owned(),
      subtitle: format(now().saturating_sub(since)),
      progress: None,
      buttons:  Vec::new(),
   }
}

/// Moves to `channel`, and returns when the call started if a new one did.
fn follow(state: &mut State, channel: Option<u64>, session: Option<String>) -> Option<u64> {
   // You have one voice state, so a call another device took ends this one.
   let channel = if session.is_some() && session != state.session {
      None
   } else {
      channel
   };
   if channel == state.channel {
      return None;
   }
   state.channel = channel;
   state.started = if channel.is_some() { now() } else { 0 };
   if state.started == 0 {
      if let Some(panel) = &state.panel {
         panel.update(None);
      }
      return None;
   }
   Some(state.started)
}

struct CallTimer;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Shows how long you have been in a voice call (Desktop, after a restart)",
   version: "0.3.0",
   author: "pieter0101",
)]
impl Plugin for CallTimer {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let panel = add_user_panel(None)?;
      let hooks = vec![
         subscribe(0, Event::Ready.name(), all)?,
         subscribe(0, Event::VoiceStateUpdate.name(), all)?,
      ];

      STATE.with_borrow_mut(|state| {
         state.hooks = hooks;
         state.panel = Some(panel);
         state.me = current_user();
      });
      Ok(())
   }

   async fn gateway_event(_tag: u32, payload: &Payload) {
      let json = payload.json();
      if payload.event() == Event::Ready.name() {
         let me = json
            .get("user")
            .and_then(|user| user.get("id"))
            .and_then(|id| id.unsigned());
         let session = json.get("session_id").and_then(|id| id.text());
         STATE.with_borrow_mut(|state| {
            state.me = me.or(state.me);
            state.session = session;
         });
         return;
      }

      let user = json.get("user_id").and_then(|id| id.unsigned());
      let channel = json.get("channel_id").and_then(|id| id.unsigned());
      let session = json.get("session_id").and_then(|id| id.text());
      let Some(since) = STATE.with_borrow_mut(|state| {
         if user.is_none() || user != state.me {
            return None;
         }
         follow(state, channel, session)
      }) else {
         return;
      };

      while STATE.with_borrow(|state| {
         let live = state.started == since;
         if live && let Some(panel) = &state.panel {
            panel.update(Some(&drawn(since)));
         }
         live
      }) {
         let wait = 1000 - now().saturating_sub(since) % 1000;
         sleep(u32::try_from(wait).unwrap_or(1000)).await;
      }
   }
}
