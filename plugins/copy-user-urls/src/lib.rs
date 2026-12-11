use std::cell::RefCell;

use sunbird::plugin::ui::{
   Action,
   Choice,
   MenuAction,
   MenuTarget,
   add_menu_action,
   copy,
   toast,
};

const LINK: u32 = 0;
const MENTION: u32 = 1;

thread_local! {
   static MENU: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
}

fn row(label: &str) -> MenuAction {
   MenuAction {
      row:         Choice {
         label:  label.to_owned(),
         icon:   None,
         danger: false,
      },
      priority:    0,
      conditional: false,
      children:    Vec::new(),
   }
}

struct CopyUserUrls;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Adds Copy profile link and Copy mention to the right click menu of people",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for CopyUserUrls {
   async fn init() -> Result<(), String> {
      let actions = [(LINK, "Copy profile link"), (MENTION, "Copy mention")]
         .into_iter()
         .map(|(tag, label)| {
            add_menu_action(tag, MenuTarget::User, &row(label))
               .map_err(|err| format!("no menu row on people: {}", err.name()))
         })
         .collect::<Result<Vec<_>, _>>()?;
      MENU.set(actions);
      Ok(())
   }

   async fn menu_action(tag: u32, _child: Option<u32>, _target: MenuTarget, id: u64) {
      copy(&match tag {
         LINK => format!("https://discord.com/users/{id}"),
         _ => format!("<@{id}>"),
      });
      toast("Copied.");
   }
}
