mod template;

use std::{
   cell::{
      Cell,
      RefCell,
   },
   collections::BTreeMap,
};

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   commands::{
      Argument,
      Command,
      Outcome,
      Parameter,
      ParameterKind,
      Value as CommandValue,
      declare,
   },
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   host::{
      current_user,
      defer,
      local_offset,
      now,
      sleep,
   },
   http::{
      Method,
      Request,
      fetch,
   },
   json::Value,
   log::{
      Level,
      write,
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
      Align,
      Button,
      ButtonStyle,
      Choice,
      Component,
      Dialog,
      DialogSize,
      Input,
      InputStyle,
      Mounted,
      Node,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      Toggle,
      choose,
      open_dialog,
      toast,
   },
};
use template::{
   Context,
   LONGEST_DESCRIPTION,
   TEXT_ARGUMENT,
};

const STORED: &str = "commands";
const USAGE: &str = "usage";
const MANAGE_KEY: &str = "manage";
const PACKS_KEY: &str = "packs";
const FOLLOW_UP: u32 = 1;
const STEP_DELAY_MS: u32 = 600;
const PREVIEW: usize = 80;
const BACKEND: &str = "https://kittycord-analytics.hell-bullet-hb.workers.dev";
const HELP: &str = "Write {name} where an argument goes, or {name|fallback} to make it optional. \
                    A line with only --- starts the next message. Also understood: {me} {channel} \
                    {date} {time} {weekday} {count} {random:a|b} {roll:2d6} {args} {1} {mentions}";

#[derive(Clone, Default, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Custom {
   name:        String,
   #[json(default)]
   description: String,
   response:    String,
   #[json(default)]
   arguments:   Vec<String>,
   #[json(rename = "onlyMe", default)]
   only_me:     bool,
}

#[derive(sunbird_sdk::ToJson)]
struct Outgoing {
   content: String,
}

struct Id(String);

impl FromJson for Id {
   fn from_json(value: Value) -> Option<Self> {
      value
         .text()
         .or_else(|| value.unsigned().map(|id| id.to_string()))
         .map(Self)
   }
}

#[derive(sunbird_sdk::FromJson)]
struct PackList {
   #[json(default)]
   packs: Vec<PackSummary>,
}

#[derive(sunbird_sdk::FromJson)]
struct PackSummary {
   id:     Id,
   #[json(default)]
   name:   String,
   #[json(rename = "authorName", default)]
   author: String,
   #[json(rename = "commandCount", default)]
   count:  u64,
}

#[derive(sunbird_sdk::FromJson)]
struct PackBody {
   pack: Option<Pack>,
}

#[derive(sunbird_sdk::FromJson)]
struct Pack {
   #[json(default)]
   name:     String,
   #[json(default)]
   commands: Vec<PackCommand>,
}

#[derive(sunbird_sdk::FromJson)]
struct PackCommand {
   trigger:     String,
   message:     String,
   #[json(default)]
   mode:        String,
   #[json(default)]
   description: String,
}

struct Registered {
   tag:      u32,
   name:     String,
   _command: Command,
}

struct Manager {
   _dialog:   Mounted,
   tag:       u32,
   scroll:    Node,
   list:      Node,
   first_row: u32,
   names:     Vec<String>,
}

struct Editor {
   _dialog:   Mounted,
   tag:       u32,
   original:  Option<String>,
   draft:     Custom,
   arguments: String,
   hint:      Node,
}

struct Packs {
   _dialog:   Mounted,
   tag:       u32,
   scroll:    Node,
   list:      Node,
   first_row: u32,
   ids:       Vec<String>,
}

#[derive(Default)]
struct Held {
   manager: Option<Manager>,
   editor:  Option<Editor>,
   packs:   Option<Packs>,
}

thread_local! {
   static NEXT: Cell<u32> = const { Cell::new(16) };
   static REGISTERED: RefCell<Vec<Registered>> = const { RefCell::new(Vec::new()) };
   static PENDING: RefCell<BTreeMap<u64, (u64, Vec<String>)>> = const { RefCell::new(BTreeMap::new()) };
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn fresh(count: u32) -> u32 {
   NEXT.with(|next| {
      let base = next.get();
      next.set(base.saturating_add(count));
      base
   })
}

fn load() -> Vec<Custom> {
   let mut commands = storage::get(STORED)
      .and_then(|raw| Vec::<Custom>::parse(&raw))
      .unwrap_or_default();
   commands.sort_by(|a, b| a.name.cmp(&b.name));
   commands
}

fn store(mut commands: Vec<Custom>) -> bool {
   commands.sort_by(|a, b| a.name.cmp(&b.name));
   storage::set(STORED, &commands.to_json()).is_ok()
}

fn bump(name: &str) -> u64 {
   let mut usage = storage::get(USAGE)
      .and_then(|raw| BTreeMap::<String, u64>::parse(&raw))
      .unwrap_or_default();
   let count = usage.get(name).copied().unwrap_or(0) + 1;
   usage.insert(name.to_owned(), count);
   let _ = storage::set(USAGE, &usage.to_json());
   count
}

fn register_all() -> Vec<String> {
   REGISTERED.take();
   let mut refused = Vec::new();
   let mut held = Vec::new();
   for custom in load() {
      let tag = fresh(1);
      let parameters: Vec<Parameter> = template::parameters(&custom.arguments, &custom.response)
         .into_iter()
         .map(|(name, required)| {
            let description = if custom.arguments.is_empty() {
               "Text to put into the response".to_owned()
            } else {
               format!("Fills in {{{name}}}")
            };
            Parameter {
               name,
               description,
               kind: ParameterKind::Text,
               required,
            }
         })
         .collect();
      let description = if custom.description.trim().is_empty() {
         "Your own command".to_owned()
      } else {
         custom.description.trim().to_owned()
      };
      match declare(tag, &custom.name, &description, None, &parameters) {
         Ok(command) => {
            held.push(Registered {
               tag,
               name: custom.name,
               _command: command,
            });
         },
         Err(err) => {
            write(
               Level::Warn,
               &format!("/{} is unavailable ({err:?})", custom.name),
            );
            refused.push(custom.name);
         },
      }
   }
   REGISTERED.set(held);
   refused
}

fn run(tag: u32, values: &[(String, String)], place: &Place) -> Outcome {
   let Some(name) = REGISTERED.with_borrow(|registered| {
      registered
         .iter()
         .find(|entry| entry.tag == tag)
         .map(|entry| entry.name.clone())
   }) else {
      return Outcome::None;
   };
   let Some(custom) = load().into_iter().find(|custom| custom.name == name) else {
      return Outcome::Reply(format!("/{name} no longer exists."));
   };
   let at = now();
   let context = Context {
      values,
      me: current_user(),
      channel: place.channel,
      now_ms: at,
      offset: local_offset(at).map_or(0, i64::from),
      count: bump(&name),
      seed: at ^ u64::from(tag).rotate_left(32),
   };
   let steps = template::split_steps(&template::expand(&custom.response, &context));
   let Some(first) = steps.first().cloned() else {
      return Outcome::Reply(format!("/{name} has nothing to send."));
   };
   if custom.only_me {
      return Outcome::Reply(steps.join("\n\n"));
   }
   if let Some(channel) = place.channel
      && steps.len() > 1
   {
      let id = u64::from(fresh(1));
      PENDING.with_borrow_mut(|pending| pending.insert(id, (channel, steps[1..].to_vec())));
      defer(FOLLOW_UP, id);
   }
   Outcome::Send(first)
}

async fn follow_up(id: u64) {
   let Some((channel, steps)) = PENDING.with_borrow_mut(|pending| pending.remove(&id)) else {
      return;
   };
   for content in steps {
      sleep(STEP_DELAY_MS).await;
      let sent = send(Write {
         method: WriteMethod::Post,
         path:   format!("/channels/{channel}/messages"),
         body:   Some(Outgoing { content }.to_json()),
      })
      .await;
      if !sent.is_ok_and(|response| (200..300).contains(&response.status)) {
         toast("Could not send the next message.");
         return;
      }
   }
}

fn node(tag: u32, component: &Component) -> Option<Node> {
   Node::create(tag, component).ok()
}

const fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn label(value: &str, style: TextStyle) -> Option<Node> {
   node(
      0,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
}

fn button(tag: u32, label: &str, style: ButtonStyle) -> Option<Node> {
   node(
      tag,
      &Component::Button(Button {
         label: label.to_owned(),
         icon: None,
         style,
         active: false,
         disabled: false,
      }),
   )
}

fn input(tag: u32, initial: &str, placeholder: &str, multiline: bool) -> Option<Node> {
   node(
      tag,
      &Component::Input(Input {
         initial: initial.to_owned(),
         placeholder: placeholder.to_owned(),
         style: InputStyle::Plain,
         multiline,
      }),
   )
}

fn scroll() -> Option<Node> {
   node(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(480),
         columns:    1,
      }),
   )
}

fn summary(custom: &Custom) -> String {
   let base = if custom.description.trim().is_empty() {
      custom
         .response
         .split_whitespace()
         .collect::<Vec<_>>()
         .join(" ")
         .chars()
         .take(PREVIEW)
         .collect()
   } else {
      custom.description.trim().to_owned()
   };
   if custom.only_me {
      format!("{base} (only you see it)")
   } else {
      base
   }
}

fn manager_rows(commands: &[Custom]) -> Option<(Node, u32, Vec<String>)> {
   let list = node(0, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   if commands.is_empty() {
      list.insert(
         &label(
            "No commands yet. Add one or browse packs.",
            TextStyle::Muted,
         )?,
         None,
      );
   }
   let first = fresh(u32::try_from(commands.len()).ok()?.checked_mul(2)?);
   for (index, custom) in (0u32..).zip(commands) {
      let row = node(0, &Component::Row(stack(Space::Md, Align::Center)))?;
      let details = node(0, &Component::Column(stack(Space::Xs, Align::Start)))?;
      details.insert(
         &label(&format!("/{}", custom.name), TextStyle::Heading)?,
         None,
      );
      details.insert(&label(&summary(custom), TextStyle::Muted)?, None);
      row.insert(&details, None);
      row.insert(
         &button(first + index * 2, "Edit", ButtonStyle::Secondary)?,
         None,
      );
      row.insert(
         &button(first + index * 2 + 1, "Delete", ButtonStyle::Secondary)?,
         None,
      );
      list.insert(&row, None);
   }
   Some((
      list,
      first,
      commands.iter().map(|custom| custom.name.clone()).collect(),
   ))
}

fn open_manager() -> Option<()> {
   let tag = fresh(3);
   let root = node(tag, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   let scroll = scroll()?;
   let (list, first_row, names) = manager_rows(&load())?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let footer = node(tag, &Component::Row(stack(Space::Sm, Align::Center)))?;
   footer.insert(
      &button(tag + 2, "Browse packs", ButtonStyle::Secondary)?,
      None,
   );
   footer.insert(&button(tag + 1, "New command", ButtonStyle::Primary)?, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Command Studio".to_owned(),
         subtitle: Some("Your slash commands, saved on this device.".to_owned()),
         size:     DialogSize::Large,
      },
      &root,
      Some(&footer),
   )
   .ok()?;
   HELD.with_borrow_mut(|held| {
      held.manager = Some(Manager {
         _dialog: dialog,
         tag,
         scroll,
         list,
         first_row,
         names,
      });
   });
   Some(())
}

fn redraw_manager() {
   HELD.with_borrow_mut(|held| {
      let Some(manager) = held.manager.as_mut() else {
         return;
      };
      let Some((list, first_row, names)) = manager_rows(&load()) else {
         return;
      };
      manager.scroll.remove(&manager.list);
      manager.scroll.insert(&list, None);
      manager.list = list;
      manager.first_row = first_row;
      manager.names = names;
   });
}

fn field(root: &Node, title: &str, field: Node) -> Option<()> {
   root.insert(&label(title, TextStyle::Label)?, None);
   root.insert(&field, None);
   Some(())
}

fn open_editor(original: Option<Custom>) -> Option<()> {
   let draft = original.clone().unwrap_or_default();
   let arguments = draft.arguments.join(", ");
   let tag = fresh(8);
   let root = node(tag, &Component::Column(stack(Space::Sm, Align::Stretch)))?;
   field(&root, "Name", input(tag + 1, &draft.name, "greet", false)?)?;
   field(
      &root,
      "Description",
      input(tag + 2, &draft.description, "Says hi to someone", false)?,
   )?;
   field(
      &root,
      "Arguments",
      input(tag + 3, &arguments, "target, reason", false)?,
   )?;
   field(
      &root,
      "Response",
      input(tag + 4, &draft.response, "Hi {target}!", true)?,
   )?;
   root.insert(
      &node(
         tag + 5,
         &Component::Toggle(Toggle {
            label: "Only show the response to me".to_owned(),
            on:    draft.only_me,
         }),
      )?,
      None,
   );
   let hint = label(HELP, TextStyle::Muted)?;
   root.insert(&hint, None);
   let footer = node(tag, &Component::Row(stack(Space::Sm, Align::Center)))?;
   footer.insert(&button(tag + 6, "Cancel", ButtonStyle::Secondary)?, None);
   footer.insert(&button(tag + 7, "Save", ButtonStyle::Primary)?, None);
   let title = if original.is_some() {
      "Edit Command"
   } else {
      "New Command"
   };
   HELD.with_borrow_mut(|held| held.manager = None);
   let dialog = open_dialog(
      &Dialog {
         title:    title.to_owned(),
         subtitle: None,
         size:     DialogSize::Medium,
      },
      &root,
      Some(&footer),
   )
   .ok()?;
   HELD.with_borrow_mut(|held| {
      held.editor = Some(Editor {
         _dialog: dialog,
         tag,
         original: original.map(|custom| custom.name),
         draft,
         arguments,
         hint,
      });
   });
   Some(())
}

fn edit(offset: u32, text: String) {
   HELD.with_borrow_mut(|held| {
      let Some(editor) = held.editor.as_mut() else {
         return;
      };
      match offset {
         1 => editor.draft.name = text,
         2 => editor.draft.description = text,
         3 => editor.arguments = text,
         _ => editor.draft.response = text,
      }
   });
}

fn validate(editor: &Editor) -> Result<Custom, String> {
   let name = template::clean_name(&editor.draft.name)?;
   if editor.original.as_ref() != Some(&name) && load().iter().any(|custom| custom.name == name) {
      return Err(format!("/{name} already exists."));
   }
   let description = editor.draft.description.trim().to_owned();
   if description.chars().count() > LONGEST_DESCRIPTION {
      return Err(format!(
         "Descriptions fit in {LONGEST_DESCRIPTION} characters."
      ));
   }
   let arguments = template::parse_arguments(&editor.arguments)?;
   if template::split_steps(&editor.draft.response).is_empty() {
      return Err("Write a response first.".to_owned());
   }
   Ok(Custom {
      name,
      description,
      response: editor.draft.response.trim().to_owned(),
      arguments,
      only_me: editor.draft.only_me,
   })
}

fn save_editor() {
   let Some((custom, original)) = HELD.with_borrow(|held| {
      let editor = held.editor.as_ref()?;
      match validate(editor) {
         Ok(custom) => Some((custom, editor.original.clone())),
         Err(reason) => {
            let _ = editor.hint.update(&Component::Text(Text {
               value: reason,
               style: TextStyle::Body,
               color: None,
            }));
            None
         },
      }
   }) else {
      return;
   };
   let name = custom.name.clone();
   let mut commands = load();
   commands.retain(|other| Some(&other.name) != original.as_ref() && other.name != name);
   commands.push(custom);
   if !store(commands) {
      toast("Could not save your commands.");
      return;
   }
   let refused = register_all();
   HELD.with_borrow_mut(|held| held.editor = None);
   let _ = open_manager();
   if refused.contains(&name) {
      toast(&format!("Saved, but /{name} is taken by another command."));
   } else {
      toast(&format!("Saved /{name}."));
   }
}

fn close_editor() {
   if HELD.with_borrow_mut(|held| held.editor.take()).is_some() {
      let _ = open_manager();
   }
}

async fn manager_row(tag: u32) {
   let Some((name, delete)) = HELD.with_borrow(|held| {
      let manager = held.manager.as_ref()?;
      let offset = usize::try_from(tag.checked_sub(manager.first_row)?).ok()?;
      Some((manager.names.get(offset / 2)?.clone(), offset % 2 == 1))
   }) else {
      return;
   };
   let Some(custom) = load().into_iter().find(|custom| custom.name == name) else {
      return;
   };
   if !delete {
      if open_editor(Some(custom)).is_none() {
         toast("Could not open the editor.");
      }
      return;
   }
   let row = |label: &str, danger| {
      Choice {
         label: label.to_owned(),
         icon: None,
         danger,
      }
   };
   let picked = choose(
      Some(format!("Delete /{name}?")),
      Some("This can't be undone.".to_owned()),
      vec![row("Delete", true), row("Cancel", false)],
   )
   .await;
   if picked != Some(0) {
      return;
   }
   let mut commands = load();
   commands.retain(|other| other.name != name);
   if !store(commands) {
      toast("Could not save your commands.");
      return;
   }
   register_all();
   redraw_manager();
   toast(&format!("Deleted /{name}."));
}

async fn get(path: &str) -> Option<String> {
   let response = fetch(Request {
      method:  Method::Get,
      url:     format!("{BACKEND}{path}"),
      headers: Vec::new(),
      body:    None,
   })
   .await
   .ok()?;
   (200..300)
      .contains(&response.status)
      .then(|| String::from_utf8_lossy(&response.body).into_owned())
}

fn encode(text: &str) -> String {
   text
      .bytes()
      .map(|byte| {
         if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            char::from(byte).to_string()
         } else {
            format!("%{byte:02X}")
         }
      })
      .collect()
}

fn pack_rows(packs: Option<&[PackSummary]>) -> Option<(Node, u32, Vec<String>)> {
   let list = node(0, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   let packs = match packs {
      None => {
         list.insert(&label("Could not load packs.", TextStyle::Muted)?, None);
         &[]
      },
      Some([]) => {
         list.insert(&label("No packs yet.", TextStyle::Muted)?, None);
         &[]
      },
      Some(packs) => packs,
   };
   let first = fresh(u32::try_from(packs.len()).ok()?);
   for (index, pack) in (0u32..).zip(packs) {
      let row = node(0, &Component::Row(stack(Space::Md, Align::Center)))?;
      let details = node(0, &Component::Column(stack(Space::Xs, Align::Start)))?;
      details.insert(&label(&pack.name, TextStyle::Heading)?, None);
      let plural = if pack.count == 1 { "" } else { "s" };
      let byline = if pack.author.is_empty() {
         format!("{} command{plural}", pack.count)
      } else {
         format!("By {}, {} command{plural}", pack.author, pack.count)
      };
      details.insert(&label(&byline, TextStyle::Muted)?, None);
      row.insert(&details, None);
      row.insert(&button(first + index, "Add", ButtonStyle::Secondary)?, None);
      list.insert(&row, None);
   }
   Some((
      list,
      first,
      packs.iter().map(|pack| pack.id.0.clone()).collect(),
   ))
}

fn show_packs() -> Option<u32> {
   let tag = fresh(1);
   let root = node(tag, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   let scroll = scroll()?;
   let list = label("Loading packs.", TextStyle::Muted)?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Command Packs".to_owned(),
         subtitle: Some("Commands other people shared.".to_owned()),
         size:     DialogSize::Large,
      },
      &root,
      None,
   )
   .ok()?;
   HELD.with_borrow_mut(|held| {
      held.packs = Some(Packs {
         _dialog: dialog,
         tag,
         scroll,
         list,
         first_row: 0,
         ids: Vec::new(),
      });
   });
   Some(tag)
}

async fn open_packs() {
   let opened = show_packs();
   let Some(tag) = opened else {
      toast("Could not open packs.");
      return;
   };
   let packs = get("/packs/list?sort=top")
      .await
      .and_then(|raw| PackList::parse(&raw))
      .map(|list| list.packs);
   let Some((list, first_row, ids)) = pack_rows(packs.as_deref()) else {
      return;
   };
   HELD.with_borrow_mut(|held| {
      let Some(open) = held.packs.as_mut().filter(|open| open.tag == tag) else {
         return;
      };
      open.scroll.remove(&open.list);
      open.scroll.insert(&list, None);
      open.list = list;
      open.first_row = first_row;
      open.ids = ids;
   });
}

fn imported(pack: Pack) -> Vec<Custom> {
   let mut out: Vec<Custom> = Vec::new();
   for command in pack.commands {
      let Ok(name) = template::clean_name(&command.trigger) else {
         continue;
      };
      if command.message.trim().is_empty() || out.iter().any(|custom| custom.name == name) {
         continue;
      }
      out.push(Custom {
         name,
         description: command
            .description
            .trim()
            .chars()
            .take(LONGEST_DESCRIPTION)
            .collect(),
         response: command.message.trim().to_owned(),
         arguments: Vec::new(),
         only_me: command.mode == "insert",
      });
   }
   out
}

async fn add_pack(tag: u32) {
   let Some(id) = HELD.with_borrow(|held| {
      let packs = held.packs.as_ref()?;
      let offset = usize::try_from(tag.checked_sub(packs.first_row)?).ok()?;
      packs.ids.get(offset).cloned()
   }) else {
      return;
   };
   let Some(pack) = get(&format!("/packs/get?id={}", encode(&id)))
      .await
      .and_then(|raw| PackBody::parse(&raw))
      .and_then(|body| body.pack)
   else {
      toast("Could not load this pack.");
      return;
   };
   let title = pack.name.clone();
   let added = imported(pack);
   if added.is_empty() {
      toast("This pack has no commands that work here.");
      return;
   }
   let count = added.len();
   let mut commands = load();
   commands.retain(|custom| !added.iter().any(|new| new.name == custom.name));
   commands.extend(added);
   if !store(commands) {
      toast("Could not save your commands.");
      return;
   }
   register_all();
   redraw_manager();
   let plural = if count == 1 { "" } else { "s" };
   toast(&format!("Added {count} command{plural} from {title}."));
}

fn text_of(arguments: Vec<Argument>) -> Vec<(String, String)> {
   arguments
      .into_iter()
      .filter_map(|argument| {
         match argument.value {
            CommandValue::Text(text) => Some((argument.name, text)),
            _ => None,
         }
      })
      .collect()
}

struct CommandStudio;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [http, discord_write],
   description: "Make your own slash commands with arguments, several messages in a row and packs to add",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for CommandStudio {
   async fn init() -> Result<(), String> {
      settings::define(&[
         Spec {
            key:         MANAGE_KEY.to_owned(),
            title:       "Manage commands".to_owned(),
            description: Some("Add, edit and delete your slash commands.".to_owned()),
            kind:        Kind::Button(Some(Icon::Mana("Pencil".to_owned()))),
         },
         Spec {
            key:         PACKS_KEY.to_owned(),
            title:       "Browse packs".to_owned(),
            description: Some("Add commands other people shared.".to_owned()),
            kind:        Kind::Button(Some(Icon::Mana("MagnifyingGlass".to_owned()))),
         },
      ]);
      register_all();
      Ok(())
   }

   async fn deferred(tag: u32, id: u64) {
      if tag == FOLLOW_UP {
         follow_up(id).await;
      }
   }

   async fn setting_pressed(key: String) {
      match key.as_str() {
         MANAGE_KEY => {
            if open_manager().is_none() {
               toast("Could not open your commands.");
            }
         },
         PACKS_KEY => open_packs().await,
         _ => {},
      }
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      let (manager, editor, packs) = HELD.with_borrow(|held| {
         (
            held.manager.as_ref().map(|manager| manager.tag),
            held.editor.as_ref().map(|editor| editor.tag),
            held.packs.as_ref().map(|packs| packs.tag),
         )
      });
      let field = editor
         .and_then(|base| tag.checked_sub(base))
         .filter(|offset| (1..=4).contains(offset));
      let editing = |offset| editor.is_some_and(|base| tag == base + offset);
      let managing = |offset| manager.is_some_and(|base| tag == base + offset);
      match event {
         Event::Dismissed if Some(tag) == manager => {
            HELD.with_borrow_mut(|held| held.manager = None)
         },
         Event::Dismissed if Some(tag) == packs => HELD.with_borrow_mut(|held| held.packs = None),
         Event::Dismissed if Some(tag) == editor => close_editor(),
         Event::Input(text) | Event::Submit(text) if field.is_some() => {
            edit(field.unwrap_or_default(), text);
         },
         Event::Toggled(on) if editing(5) => {
            HELD.with_borrow_mut(|held| {
               if let Some(editor) = held.editor.as_mut() {
                  editor.draft.only_me = on;
               }
            });
         },
         Event::Press if editing(6) => close_editor(),
         Event::Press if editing(7) => save_editor(),
         Event::Press if managing(1) => {
            if open_editor(None).is_none() {
               toast("Could not open the editor.");
            }
         },
         Event::Press if managing(2) => {
            HELD.with_borrow_mut(|held| held.manager = None);
            open_packs().await;
         },
         Event::Press => {
            manager_row(tag).await;
            add_pack(tag).await;
         },
         _ => {},
      }
   }

   async fn command(tag: u32, args: String, place: Place) -> Outcome {
      run(tag, &[(TEXT_ARGUMENT.to_owned(), args)], &place)
   }

   async fn command_with(tag: u32, arguments: Vec<Argument>, place: Place) -> Outcome {
      run(tag, &text_of(arguments), &place)
   }
}
