use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   host::{
      defer,
      local_offset,
      now,
      running_on,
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
      Platform,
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
      Input,
      InputStyle,
      MenuAction,
      MenuTarget,
      Mounted,
      Node,
      Scroll,
      Select,
      SelectEntry,
      Space,
      Stack,
      Text,
      TextStyle,
      add_menu_action,
      current_place,
      mount,
      open_dialog,
      toast,
   },
};
use sunbird_sdk::Slot;

const STORED: &str = "scheduled";
const SHOW_KEY: &str = "show";
const CHECK_MS: u32 = 15_000;
const MINUTE_MS: u64 = 60_000;
const DAY_MS: u64 = 86_400_000;
const LIMIT: usize = 100;
const MAX_TEXT: usize = 2000;
const MAX_TRIES: u32 = 2;
const COMPOSE_ROOT: u32 = 1;
const LIST_ROOT: u32 = 2;
const COMPOSER_BUTTON: u32 = 3;
const MENU: u32 = 4;
const TEXT: u32 = 5;
const WHEN: u32 = 6;
const CUSTOM: u32 = 7;
const SCHEDULE: u32 = 8;
const CANCEL: u32 = 9;
const FIRST_ROW: u32 = 100;
const CUSTOM_VALUE: &str = "custom";
const CHOICES: [(&str, &str); 6] = [
   ("10", "In 10 minutes"),
   ("30", "In 30 minutes"),
   ("60", "In 1 hour"),
   ("180", "In 3 hours"),
   ("1440", "Tomorrow"),
   (CUSTOM_VALUE, "At a set time"),
];

#[derive(Clone, PartialEq, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Pending {
   id:      u64,
   channel: u64,
   text:    String,
   due:     u64,
   tries:   u32,
}

struct Draft {
   channel: u64,
   text:    String,
   when:    String,
   custom:  String,
   _dialog: Mounted,
}

struct Open {
   _dialog: Mounted,
   scroll:  Node,
   list:    Node,
   ids:     Vec<u64>,
}

struct Composer {
   _node:    Node,
   _mounted: Mounted,
}

#[derive(Default)]
struct Held {
   _menu:     Option<Action>,
   _composer: Option<Composer>,
   draft:     Option<Draft>,
   open:      Option<Open>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn load() -> Vec<Pending> {
   storage::get(STORED)
      .and_then(|raw| Vec::<Pending>::parse(&raw))
      .unwrap_or_default()
}

fn save(items: &[Pending]) -> bool {
   storage::set(STORED, &items.to_json()).is_ok()
}

fn offset_ms(at: u64) -> i64 {
   local_offset(at).map_or(0, i64::from) * 1000
}

fn clock(ms: u64) -> String {
   let local = i64::try_from(ms).unwrap_or(0) + offset_ms(ms);
   let minutes = local.div_euclid(60_000).rem_euclid(1440);
   format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn parse_clock(text: &str) -> Option<u64> {
   let (hours, minutes) = text.trim().split_once(':')?;
   let hours = hours.trim().parse::<u64>().ok()?;
   let minutes = minutes.trim().parse::<u64>().ok()?;
   (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

fn next_at(now: u64, minutes_of_day: u64, offset: i64) -> u64 {
   let local = i64::try_from(now).unwrap_or(0) + offset;
   let day_start = local - local.rem_euclid(i64::try_from(DAY_MS).unwrap_or(1));
   let target = day_start + i64::try_from(minutes_of_day * MINUTE_MS).unwrap_or(0) - offset;
   let mut due = u64::try_from(target).unwrap_or(0);
   if due <= now {
      due += DAY_MS;
   }
   due
}

fn resolve(now: u64, when: &str, custom: &str) -> Option<u64> {
   let offset = offset_ms(now);
   match when {
      CUSTOM_VALUE => parse_clock(custom).map(|minutes| next_at(now, minutes, offset)),
      minutes => minutes.parse::<u64>().ok().map(|minutes| now + minutes * MINUTE_MS),
   }
}

fn when(due: u64, now: u64) -> String {
   let left = due.saturating_sub(now) / MINUTE_MS;
   let at = clock(due);
   if left < 1 {
      format!("Sending now, {at}")
   } else if left < 60 {
      format!("In {left} min, {at}")
   } else if left < 1440 {
      format!("In {} h {} min, {at}", left / 60, left % 60)
   } else {
      format!("In {} d, {at}", left / 1440)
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

fn button(tag: u32, label: &str, style: ButtonStyle) -> Result<Node, String> {
   Node::create(
      tag,
      &Component::Button(Button {
         label: label.to_owned(),
         icon: None,
         style,
         active: false,
         disabled: false,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn column(gap: Space, align: Align) -> Result<Node, String> {
   Node::create(0, &Component::Column(stack(gap, align))).map_err(|err| err.name().to_owned())
}

fn input(tag: u32, placeholder: &str, multiline: bool) -> Result<Node, String> {
   Node::create(
      tag,
      &Component::Input(Input {
         initial: String::new(),
         placeholder: placeholder.to_owned(),
         style: InputStyle::Plain,
         multiline,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn rows(items: &[Pending]) -> Result<Node, String> {
   let list = column(Space::Md, Align::Stretch)?;
   if items.is_empty() {
      list.insert(&text("No scheduled messages.", TextStyle::Muted)?, None);
   }
   let current = now();
   for (index, item) in (0u32..).zip(items) {
      let row = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
         .map_err(|err| err.name().to_owned())?;
      let details = column(Space::Xs, Align::Start)?;
      let preview = item.text.split_whitespace().collect::<Vec<_>>().join(" ");
      details.insert(
         &text(&preview.chars().take(200).collect::<String>(), TextStyle::Body)?,
         None,
      );
      details.insert(&text(&when(item.due, current), TextStyle::Muted)?, None);
      row.insert(&details, None);
      row.insert(&button(FIRST_ROW + index, "Cancel", ButtonStyle::Secondary)?, None);
      list.insert(&row, None);
   }
   Ok(list)
}

fn sorted() -> Vec<Pending> {
   let mut items = load();
   items.sort_by_key(|item| item.due);
   items
}

fn show() -> Result<(), String> {
   let items = sorted();
   let root = Node::create(
      LIST_ROOT,
      &Component::Column(stack(Space::Md, Align::Stretch)),
   )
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
         title:    "Scheduled messages".to_owned(),
         subtitle: Some("Sent only while Discord is open.".to_owned()),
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
   let items = sorted();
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

fn compose(channel: u64) -> Result<(), String> {
   let root = Node::create(
      COMPOSE_ROOT,
      &Component::Column(stack(Space::Md, Align::Stretch)),
   )
   .map_err(|err| err.name().to_owned())?;
   root.insert(&input(TEXT, "Message", true)?, None);
   let select = Node::create_select(WHEN, &Select {
      entries:  CHOICES
         .iter()
         .map(|&(value, label)| {
            SelectEntry {
               value: value.to_owned(),
               label: label.to_owned(),
            }
         })
         .collect(),
      selected: Some(CHOICES[1].0.to_owned()),
   })
   .map_err(|err| err.name().to_owned())?;
   root.insert(&select, None);
   root.insert(&input(CUSTOM, "Time for a set time, like 18:30", false)?, None);
   let footer = Node::create(0, &Component::Row(stack(Space::Sm, Align::Center)))
      .map_err(|err| err.name().to_owned())?;
   footer.insert(&button(CANCEL, "Cancel", ButtonStyle::Secondary)?, None);
   footer.insert(&button(SCHEDULE, "Schedule", ButtonStyle::Primary)?, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Schedule message".to_owned(),
         subtitle: Some("Sent only while Discord is open.".to_owned()),
         size:     DialogSize::Medium,
      },
      &root,
      Some(&footer),
   )
   .map_err(|err| err.name().to_owned())?;
   HELD.with_borrow_mut(|held| {
      held.draft = Some(Draft {
         channel,
         text: String::new(),
         when: CHOICES[1].0.to_owned(),
         custom: String::new(),
         _dialog: dialog,
      });
   });
   Ok(())
}

fn start(channel: Option<u64>) {
   let Some(channel) = channel else {
      toast("Open a channel first.");
      return;
   };
   if let Err(err) = compose(channel) {
      toast(&format!("Could not open the scheduler ({err})."));
   }
}

fn submit() {
   let Some((channel, message, choice, custom)) = HELD.with_borrow(|held| {
      held
         .draft
         .as_ref()
         .map(|draft| (draft.channel, draft.text.clone(), draft.when.clone(), draft.custom.clone()))
   }) else {
      return;
   };
   let message = message.trim();
   if message.is_empty() {
      toast("Write a message first.");
      return;
   }
   let current = now();
   let Some(due) = resolve(current, &choice, &custom) else {
      toast("Enter the time like 18:30.");
      return;
   };
   let mut items = load();
   if items.len() >= LIMIT {
      toast("Too many scheduled messages.");
      return;
   }
   items.push(Pending {
      id: items.iter().map(|item| item.id).max().map_or(1, |id| id + 1),
      channel,
      text: message.chars().take(MAX_TEXT).collect(),
      due,
      tries: 0,
   });
   if !save(&items) {
      toast("Could not save scheduled messages.");
      return;
   }
   HELD.with_borrow_mut(|held| held.draft = None);
   redraw();
   toast(&format!("Scheduled for {}.", clock(due)));
}

fn row_pressed(tag: u32) {
   let Some(index) = tag.checked_sub(FIRST_ROW) else {
      return;
   };
   let Some(id) = HELD.with_borrow(|held| {
      held
         .open
         .as_ref()?
         .ids
         .get(usize::try_from(index).ok()?)
         .copied()
   }) else {
      return;
   };
   let mut items = load();
   items.retain(|item| item.id != id);
   if save(&items) {
      redraw();
      toast("Scheduled message canceled.");
   } else {
      toast("Could not save scheduled messages.");
   }
}

async fn deliver(item: &Pending) -> bool {
   let request = Write {
      method: WriteMethod::Post,
      path:   format!("/channels/{}/messages", item.channel),
      body:   Some(format!("{{\"content\":{}}}", item.text.to_json())),
   };
   matches!(send(request).await, Ok(response) if (200..300).contains(&response.status))
}

async fn fire_due() {
   let current = now();
   let (due, mut rest): (Vec<_>, Vec<_>) = load().into_iter().partition(|item| item.due <= current);
   if due.is_empty() || !save(&rest) {
      return;
   }
   let mut failed = false;
   for mut item in due {
      if deliver(&item).await {
         continue;
      }
      failed = true;
      item.tries += 1;
      if item.tries < MAX_TRIES {
         item.due = now() + u64::from(CHECK_MS);
         rest.push(item);
      }
   }
   if failed {
      toast("Couldn't send a scheduled message.");
      let mut items = load();
      items.extend(rest);
      items.dedup_by_key(|item| item.id);
      save(&items);
   }
   redraw();
}

fn mount_button() {
   if !matches!(
      running_on(),
      Platform::Windows | Platform::Linux | Platform::Macos
   ) {
      return;
   }
   let Ok(node) = Node::create(
      COMPOSER_BUTTON,
      &Component::Button(Button {
         label:    "Schedule message".to_owned(),
         icon:     Some(Icon::Mana("Clock".to_owned())),
         style:    ButtonStyle::Icon,
         active:   false,
         disabled: false,
      }),
   ) else {
      return;
   };
   if let Ok(mounted) = mount(Slot::ComposerActions.name(), &node) {
      HELD.with_borrow_mut(|held| {
         held._composer = Some(Composer {
            _node:    node,
            _mounted: mounted,
         });
      });
   }
}

struct ScheduledMessages;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [discord_write],
   description: "Send messages later while Discord is open",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for ScheduledMessages {
   async fn init() -> Result<(), String> {
      settings::define(&[Spec {
         key:         SHOW_KEY.to_owned(),
         title:       "Show scheduled messages".to_owned(),
         description: Some("Lists the messages waiting to be sent.".to_owned()),
         kind:        Kind::Button(Some(Icon::Mana("Clock".to_owned()))),
      }]);
      let menu = add_menu_action(MENU, MenuTarget::Channel, &MenuAction {
         row:         Choice {
            label:  "Schedule message".to_owned(),
            icon:   Some(Icon::Mana("Clock".to_owned())),
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    Vec::new(),
      })
      .ok();
      HELD.with_borrow_mut(|held| held._menu = menu);
      mount_button();
      defer(0, 0);
      Ok(())
   }

   async fn deferred(_tag: u32, _id: u64) {
      loop {
         fire_due().await;
         sleep(CHECK_MS).await;
      }
   }

   async fn setting_pressed(key: String) {
      if key == SHOW_KEY
         && let Err(err) = show()
      {
         toast(&format!("Could not open scheduled messages ({err})."));
      }
   }

   async fn menu_action(_tag: u32, _child: Option<u32>, _target: MenuTarget, id: u64) {
      start(Some(id));
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match (tag, event) {
         (COMPOSER_BUTTON, Event::Press) => start(current_place().channel),
         (COMPOSE_ROOT, Event::Dismissed) => HELD.with_borrow_mut(|held| held.draft = None),
         (LIST_ROOT, Event::Dismissed) => HELD.with_borrow_mut(|held| held.open = None),
         (TEXT, Event::Input(value)) => {
            HELD.with_borrow_mut(|held| {
               if let Some(draft) = held.draft.as_mut() {
                  draft.text = value;
               }
            });
         },
         (WHEN, Event::Input(value)) => {
            HELD.with_borrow_mut(|held| {
               if let Some(draft) = held.draft.as_mut() {
                  draft.when = value;
               }
            });
         },
         (CUSTOM, Event::Input(value)) => {
            HELD.with_borrow_mut(|held| {
               if let Some(draft) = held.draft.as_mut() {
                  draft.custom = value;
               }
            });
         },
         (SCHEDULE, Event::Press) => submit(),
         (CANCEL, Event::Press) => HELD.with_borrow_mut(|held| held.draft = None),
         (tag, Event::Press) => row_pressed(tag),
         _ => {},
      }
   }
}

#[cfg(test)]
mod tests {
   use super::{
      DAY_MS,
      MINUTE_MS,
      next_at,
      parse_clock,
      resolve,
   };

   #[test]
   fn reads_a_time_of_day() {
      assert_eq!(parse_clock("18:30"), Some(1110));
      assert_eq!(parse_clock(" 7:05 "), Some(425));
      assert_eq!(parse_clock("24:00"), None);
      assert_eq!(parse_clock("abc"), None);
   }

   #[test]
   fn picks_the_next_occurrence() {
      let noon = 12 * 60 * MINUTE_MS;
      assert_eq!(next_at(noon, 13 * 60, 0), 13 * 60 * MINUTE_MS);
      assert_eq!(next_at(noon, 11 * 60, 0), DAY_MS + 11 * 60 * MINUTE_MS);
   }

   #[test]
   fn adds_minutes_for_the_quick_choices() {
      assert_eq!(resolve(1000, "30", ""), Some(1000 + 30 * MINUTE_MS));
      assert_eq!(resolve(1000, "custom", "nope"), None);
   }
}
