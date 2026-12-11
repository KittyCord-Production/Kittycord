use std::cell::RefCell;

use sunbird::plugin::ui::{
   Action,
   Choice,
   MenuAction,
   MenuTarget,
   add_menu_action,
   copy,
   insert_composer,
   toast,
};

const INVITE: &str = "I use Kittycord, a cute Discord mod. Get it here: https://kittycord.dev";

thread_local! {
   static MENU: RefCell<Option<Action>> = const { RefCell::new(None) };
}

struct InviteFriend;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Adds Invite to Kittycord to the right click menu of people, which puts a short invite into your message box",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for InviteFriend {
   async fn init() -> Result<(), String> {
      let action = add_menu_action(0, MenuTarget::User, &MenuAction {
         row:         Choice {
            label:  "Invite to Kittycord".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    Vec::new(),
      })
      .map_err(|err| format!("no menu row on people: {}", err.name()))?;
      MENU.set(Some(action));
      Ok(())
   }

   async fn menu_action(_tag: u32, _child: Option<u32>, _target: MenuTarget, _id: u64) {
      if insert_composer(INVITE).is_err() {
         copy(INVITE);
         toast("Invite copied.");
      }
   }
}
