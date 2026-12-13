mod emojis;

use std::cell::RefCell;

use sunbird::plugin::{
   entities::Message,
   types::Icon,
   ui::{
      Action,
      Choice,
      MessageAction,
      add_message_action,
      choose,
      copy,
      toast,
   },
};

use emojis::{
   custom_markdown,
   scan,
};

thread_local! {
   static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

fn entries(message: &Message) -> Vec<String> {
   let mut found = Vec::new();
   let json = message.json();
   if let Some(content) = json.get("content").and_then(|value| value.text()) {
      found.extend(scan(&content));
   } else if let Some(content) = message.content() {
      found.extend(scan(&content));
   }
   if let Some(reactions) = json.get("reactions") {
      for reaction in reactions.items() {
         let Some(emoji) = reaction.get("emoji") else {
            continue;
         };
         let name = emoji.get("name").and_then(|value| value.text()).unwrap_or_default();
         if name.is_empty() {
            continue;
         }
         let text = match emoji.get("id").and_then(|value| value.unsigned().filter(|id| *id != 0)) {
            Some(id) => custom_markdown(&name, id, emoji.get("animated").and_then(|value| value.boolean()).unwrap_or(false)),
            None => name,
         };
         found.push(text);
      }
   }
   let mut unique: Vec<String> = Vec::new();
   for text in found {
      if !unique.contains(&text) {
         unique.push(text);
      }
   }
   unique
}

struct CopyLinks;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Adds Copy emoji markdown to the message menu, for custom emojis, unicode emojis and reactions in a message",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for CopyLinks {
   async fn init() -> Result<(), String> {
      let action = add_message_action(0, &MessageAction {
         row:         Choice {
            label:  "Copy emoji markdown".to_owned(),
            icon:   Some(Icon::Mana("Copy".to_owned())),
            danger: false,
         },
         priority:    0,
         conditional: true,
         children:    vec![],
      })
      .map_err(|err| format!("no message row for emojis: {}", err.name()))?;
      ACTION.set(Some(action));
      Ok(())
   }

   fn action_visible(_tag: u32, message: &Message) -> bool {
      !entries(message).is_empty()
   }

   async fn message_action(_tag: u32, _child: Option<u32>, message: &Message) {
      let found = entries(message);
      let picked = match found.len() {
         0 => {
            toast("No emoji in this message.");
            return;
         },
         1 => Some(found[0].clone()),
         _ => {
            let rows = found
               .iter()
               .map(|text| Choice {
                  label:  text.clone(),
                  icon:   None,
                  danger: false,
               })
               .collect::<Vec<_>>();
            let index = choose(Some("Copy emoji markdown".to_owned()), None, rows).await;
            index
               .and_then(|index| usize::try_from(index).ok())
               .and_then(|index| found.get(index).cloned())
         },
      };
      if let Some(text) = picked {
         copy(&text);
         toast("Copied.");
      }
   }
}

#[cfg(test)]
mod tests {
   use super::emojis::{
      custom_markdown,
      scan,
   };

   #[test]
   fn reactions_and_content_share_one_format() {
      assert_eq!(custom_markdown("party~2", 7, true), "<a:party:7>");
      assert_eq!(scan("a <a:party:7>"), vec!["<a:party:7>"]);
   }
}
