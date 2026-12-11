use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   entities::Message,
   log::{
      Level,
      write,
   },
   types::Icon,
   ui::{
      Action,
      Align,
      Button,
      ButtonStyle,
      Choice,
      Component,
      MessageAction,
      Mounted,
      Node,
      Space,
      Stack,
      Text,
      TextStyle,
      add_message_action,
      copy,
      open_page,
      toast,
   },
};

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Root,
   CopyRaw,
   CopyJson,
   CopyId,
}

struct Page {
   _mounted: Mounted,
   raw:      Option<String>,
   json:     String,
   id:       String,
}

thread_local! {
   static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
   static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn text_node(value: &str, style: TextStyle, tag: u32) -> Result<Node, String> {
   Node::create(
      tag,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn button(label: &str, tag: Hook) -> Result<Node, String> {
   Node::create(
      u32::from(tag),
      &Component::Button(Button {
         label:    label.to_owned(),
         icon:     None,
         style:    ButtonStyle::Secondary,
         active:   false,
         disabled: false,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn show(message: &sunbird::plugin::json::Value) -> Result<(), String> {
   let json = message.to_pretty_text();
   let raw = message
      .get("content")
      .and_then(|value| value.text())
      .unwrap_or_default()
      .to_owned();
   let author = message
      .get("author")
      .and_then(|author| author.get("global_name"))
      .and_then(|name| name.text())
      .filter(|name| !name.is_empty())
      .or_else(|| {
         message
            .get("author")
            .and_then(|author| author.get("username"))
            .and_then(|name| name.text())
            .filter(|name| !name.is_empty())
      });
   let title = match author {
      Some(author) => format!("View Raw · {author}"),
      None => "View Raw".to_owned(),
   };
   let raw_id = message
      .get("id")
      .and_then(|id| id.text())
      .unwrap_or_default()
      .to_owned();

   let root = Node::create(
      u32::from(Hook::Root),
      &Component::Column(stack(Space::Md, Align::Stretch)),
   )
   .map_err(|err| err.name())?;

   let actions = Node::create(
      100,
      &Component::Row(Stack {
         wrap: true,
         ..stack(Space::Sm, Align::Center)
      }),
   )
   .map_err(|err| err.name())?;
   if !raw.is_empty() {
      actions.insert(&button("Copy raw message", Hook::CopyRaw)?, None);
   }
   actions.insert(&button("Copy raw JSON", Hook::CopyJson)?, None);
   actions.insert(&button("Copy message ID", Hook::CopyId)?, None);

   root.insert(&text_node("Actions", TextStyle::Heading, 200)?, None);
   root.insert(&actions, None);

   if !raw.is_empty() {
      root.insert(&text_node("Raw message", TextStyle::Heading, 201)?, None);
      root.insert(&text_node(&raw, TextStyle::Code, 202)?, None);
   }
   root.insert(&text_node("Raw JSON", TextStyle::Heading, 203)?, None);
   let code = text_node(&json, TextStyle::Code, 204)?;
   code.set_code_highlight(true).map_err(|err| err.name())?;
   root.insert(&code, None);

   let mounted = open_page(&title, &root).map_err(|err| err.name())?;
   PAGE.set(Some(Page {
      _mounted: mounted,
      raw: if raw.is_empty() { None } else { Some(raw) },
      json,
      id: raw_id,
   }));
   Ok(())
}

struct ViewRaw;

#[sunbird_sdk::plugin(
   grants: [],
   tags: Hook,
   description: "Opens a message's raw text and JSON in a viewer",
   version: "1.2.3",
   author: "cmdr-chara",
)]
impl Plugin for ViewRaw {
   async fn init() -> Result<(), String> {
      let action = add_message_action(u32::from(Hook::Root), &MessageAction {
         row:         Choice {
            label:  "View raw".to_owned(),
            icon:   Some(Icon::Mana("AngleBrackets".to_owned())),
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    vec![],
      })
      .map_err(|err| err.name())?;
      ACTION.set(Some(action));
      Ok(())
   }

   async fn ui_event(tag: Hook, event: Event, _place: sunbird::plugin::types::Place) {
      if matches!(event, Event::Dismissed) && tag == Hook::Root {
         PAGE.set(None);
         return;
      }
      if !matches!(event, Event::Press) {
         return;
      }
      PAGE.with_borrow(|page| {
         let Some(page) = page.as_ref() else {
            return;
         };
         match tag {
            Hook::CopyRaw => {
               if let Some(raw) = &page.raw {
                  copy(raw);
                  toast("Copied raw message");
               }
            },
            Hook::CopyJson => {
               copy(&page.json);
               toast("Copied raw JSON");
            },
            Hook::CopyId => {
               copy(&page.id);
               toast("Copied message ID");
            },
            Hook::Root => {},
         }
      });
   }

   async fn message_action(_tag: Hook, _child: Option<u32>, message: &Message) {
      let found = message.json();
      if found.kind() != sunbird::plugin::json::Kind::Object {
         toast("Message is not cached, nothing to show");
         return;
      }
      if let Err(err) = show(&found) {
         write(Level::Warn, &format!("view-raw: open page failed: {err}"));
      }
   }
}
