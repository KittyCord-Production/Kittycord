use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   entities::Message,
   host::{
      defer,
      local_offset,
      now,
      sleep,
   },
   settings::{
      self,
      Kind,
      Spec,
   },
   storage,
   types::{
      Icon,
      Place,
   },
   ui::{
      Action,
      Align,
      Button,
      ButtonStyle,
      Choice,
      Component,
      Dialog,
      DialogSize,
      MessageAction,
      Mounted,
      Node,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      add_message_action,
      copy,
      notify,
      open_dialog,
      toast,
   },
};

const STORED: &str = "reminders";
const SHOW_KEY: &str = "show";
const PREVIEW: usize = 200;
const CHECK_MS: u32 = 30_000;
const MINUTE_MS: u64 = 60_000;
const ROOT: u32 = 1;
const FIRST_ROW: u32 = 100;
const DELAYS: [(&str, u64); 4] = [
   ("In 30 minutes", 30 * MINUTE_MS),
   ("In 1 hour", 60 * MINUTE_MS),
   ("In 3 hours", 180 * MINUTE_MS),
   ("Tomorrow", 1440 * MINUTE_MS),
];

#[derive(Clone, PartialEq, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Reminder {
   id:      u64,
   channel: u64,
   guild:   Option<u64>,
   author:  String,
   preview: String,
   due:     u64,
}

struct Open {
   _dialog: Mounted,
   scroll:  Node,
   list:    Node,
   ids:     Vec<u64>,
}

#[derive(Default)]
struct Held {
   _action: Option<Action>,
   open:    Option<Open>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn load() -> Vec<Reminder> {
   storage::get(STORED)
      .and_then(|raw| Vec::<Reminder>::parse(&raw))
      .unwrap_or_default()
}

fn save(items: &[Reminder]) -> bool {
   storage::set(STORED, &items.to_json()).is_ok()
}

fn link(guild: Option<u64>, channel: u64, id: u64) -> String {
   let place = guild.map_or_else(|| "@me".to_owned(), |guild| guild.to_string());
   format!("https://discord.com/channels/{place}/{channel}/{id}")
}

fn preview(content: &str) -> String {
   let flat = content.split_whitespace().collect::<Vec<_>>().join(" ");
   if flat.is_empty() {
      "Attachment".to_owned()
   } else {
      flat.chars().take(PREVIEW).collect()
   }
}

fn due_at(now: u64, delay: u64) -> u64 {
   now.saturating_add(delay)
}

fn split_due(items: Vec<Reminder>, now: u64) -> (Vec<Reminder>, Vec<Reminder>) {
   items.into_iter().partition(|item| item.due <= now)
}

fn clock(ms: u64) -> String {
   let offset = local_offset(ms).map_or(0, i64::from);
   let seconds = i64::try_from(ms / 1000).unwrap_or(0) + offset;
   let minutes = seconds.rem_euclid(86_400) / 60;
   format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn when(due: u64, now: u64) -> String {
   let left = due.saturating_sub(now) / MINUTE_MS;
   let at = clock(due);
   if left < 1 {
      format!("Due now, {at}")
   } else if left < 60 {
      format!("In {left} min, {at}")
   } else {
      format!("In {} h {} min, {at}", left / 60, left % 60)
   }
}

const fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn text(value: &str, style: TextStyle) -> Result<Node, String> {
   Node::create(
      0,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn button(tag: u32, label: &str) -> Result<Node, String> {
   Node::create(
      tag,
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

fn column(gap: Space, align: Align) -> Result<Node, String> {
   Node::create(0, &Component::Column(stack(gap, align))).map_err(|err| err.name().to_owned())
}

fn rows(items: &[Reminder]) -> Result<Node, String> {
   let list = column(Space::Md, Align::Stretch)?;
   if items.is_empty() {
      list.insert(&text("No reminders set.", TextStyle::Muted)?, None);
   }
   let current = now();
   for (index, item) in (0u32..).zip(items) {
      let row = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
         .map_err(|err| err.name().to_owned())?;
      let details = column(Space::Xs, Align::Start)?;
      details.insert(&text(&item.author, TextStyle::Heading)?, None);
      details.insert(&text(&item.preview, TextStyle::Body)?, None);
      details.insert(&text(&when(item.due, current), TextStyle::Muted)?, None);
      row.insert(&details, None);
      row.insert(&button(FIRST_ROW + index * 2, "Copy link")?, None);
      row.insert(&button(FIRST_ROW + index * 2 + 1, "Cancel")?, None);
      list.insert(&row, None);
   }
   Ok(list)
}

fn show() -> Result<(), String> {
   let mut items = load();
   items.sort_by_key(|item| item.due);
   let root = Node::create(ROOT, &Component::Column(stack(Space::Md, Align::Stretch)))
      .map_err(|err| err.name().to_owned())?;
   let scroll = Node::create(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(480),
         columns:    1,
      }),
   )
   .map_err(|err| err.name().to_owned())?;
   let list = rows(&items)?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Reminders".to_owned(),
         subtitle: None,
         size:     DialogSize::Large,
      },
      &root,
      None,
   )
   .map_err(|err| err.name().to_owned())?;
   HELD.with_borrow_mut(|held| {
      held.open = Some(Open {
         _dialog: dialog,
         scroll,
         list,
         ids: items.iter().map(|item| item.id).collect(),
      });
   });
   Ok(())
}

fn redraw() {
   let mut items = load();
   items.sort_by_key(|item| item.due);
   let Ok(list) = rows(&items) else {
      return;
   };
   HELD.with_borrow_mut(|held| {
      if let Some(open) = held.open.as_mut() {
         open.scroll.remove(&open.list);
         open.scroll.insert(&list, None);
         open.list = list;
         open.ids = items.iter().map(|item| item.id).collect();
      }
   });
}

fn row_pressed(tag: u32) {
   let Some(offset) = tag.checked_sub(FIRST_ROW) else {
      return;
   };
   let Some(id) = HELD.with_borrow(|held| {
      held
         .open
         .as_ref()?
         .ids
         .get(usize::try_from(offset / 2).ok()?)
         .copied()
   }) else {
      return;
   };
   let mut items = load();
   let Some(at) = items.iter().position(|item| item.id == id) else {
      return;
   };
   if offset % 2 == 0 {
      let item = &items[at];
      copy(&link(item.guild, item.channel, item.id));
      toast("Link copied.");
      return;
   }
   items.remove(at);
   if save(&items) {
      redraw();
      toast("Reminder canceled.");
   } else {
      toast("Could not save reminders.");
   }
}

fn remind(message: &Message, delay: u64) {
   let (Some(id), Some(channel)) = (message.id(), message.channel()) else {
      toast("Could not identify the message.");
      return;
   };
   let mut items = load();
   items.retain(|item| item.id != id);
   items.push(Reminder {
      id,
      channel,
      guild: message.guild(),
      author: message
         .author()
         .and_then(|author| author.username())
         .unwrap_or_default(),
      preview: preview(&message.content().unwrap_or_default()),
      due: due_at(now(), delay),
   });
   if save(&items) {
      toast("Reminder set.");
      redraw();
   } else {
      toast("Could not save reminders.");
   }
}

fn fire_due() {
   let (due, rest) = split_due(load(), now());
   if due.is_empty() || !save(&rest) {
      return;
   }
   for item in &due {
      notify("Reminder", Some(&format!("{}: {}", item.author, item.preview)), false);
   }
   redraw();
}

struct Reminders;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Get a notification about a message later",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for Reminders {
   async fn init() -> Result<(), String> {
      settings::define(&[Spec {
         key:         SHOW_KEY.to_owned(),
         title:       "Show reminders".to_owned(),
         description: Some("Lists the reminders you have set.".to_owned()),
         kind:        Kind::Button(Some(Icon::Mana("Clock".to_owned()))),
      }]);
      let action = add_message_action(0, &MessageAction {
         row:         Choice {
            label:  "Remind me".to_owned(),
            icon:   Some(Icon::Mana("Clock".to_owned())),
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    DELAYS
            .iter()
            .map(|(label, _)| {
               Choice {
                  label:  (*label).to_owned(),
                  icon:   None,
                  danger: false,
               }
            })
            .collect(),
      })
      .map_err(|err| err.name())?;
      HELD.with_borrow_mut(|held| held._action = Some(action));
      defer(0, 0);
      Ok(())
   }

   async fn deferred(_tag: u32, _id: u64) {
      loop {
         fire_due();
         sleep(CHECK_MS).await;
      }
   }

   async fn setting_pressed(key: String) {
      if key == SHOW_KEY
         && let Err(err) = show()
      {
         toast(&format!("Could not open reminders ({err})."));
      }
   }

   async fn message_action(_tag: u32, child: Option<u32>, message: &Message) {
      let delay = child
         .and_then(|child| DELAYS.get(usize::try_from(child).ok()?))
         .map_or(DELAYS[0].1, |(_, delay)| *delay);
      remind(message, delay);
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT => HELD.with_borrow_mut(|held| held.open = None),
         Event::Press => row_pressed(tag),
         _ => {},
      }
   }
}

#[cfg(test)]
mod tests {
   use super::{
      Reminder,
      due_at,
      link,
      split_due,
   };

   fn reminder(id: u64, due: u64) -> Reminder {
      Reminder {
         id,
         channel: 2,
         guild: None,
         author: String::new(),
         preview: String::new(),
         due,
      }
   }

   #[test]
   fn links_a_server_and_a_dm() {
      assert_eq!(link(Some(1), 2, 3), "https://discord.com/channels/1/2/3");
      assert_eq!(link(None, 2, 3), "https://discord.com/channels/@me/2/3");
   }

   #[test]
   fn adds_the_delay() {
      assert_eq!(due_at(1000, 1_800_000), 1_801_000);
      assert_eq!(due_at(u64::MAX, 5), u64::MAX);
   }

   #[test]
   fn splits_overdue_from_pending() {
      let (due, rest) = split_due(vec![reminder(1, 10), reminder(2, 20), reminder(3, 30)], 20);
      assert_eq!(due.iter().map(|item| item.id).collect::<Vec<_>>(), [1, 2]);
      assert_eq!(rest.iter().map(|item| item.id).collect::<Vec<_>>(), [3]);
   }
}
