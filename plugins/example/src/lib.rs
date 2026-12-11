use std::cell::RefCell;

use exports::sunbird::plugin::{
   messages_handler::Verdict as SendVerdict,
   rewrite_handler::Verdict,
   ui_handler::Event,
};
use sunbird::plugin::{
   commands::{
      Argument,
      Branch,
      Choice as OptionChoice,
      ChoiceValue,
      Command,
      CommandOption,
      CommandShape,
      Invocation,
      OptionKind,
      OptionValue,
      Outcome,
      Parameter,
      ParameterKind,
      Subcommand,
      SubcommandGroup,
      Suggestion,
      Value as CommandValue,
      declare,
      declare_command,
   },
   entities::Message,
   gateway::{
      Filter,
      Payload,
      Subscription,
   },
   messages::{
      SendHook,
      hook_send,
   },
   regex::{
      Pattern,
      PatternFlags,
   },
   rewrite::intercept,
   storage,
   types::{
      Icon,
      Place,
   },
   ui::{
      Action,
      Align,
      Badge,
      Button,
      ButtonStyle,
      Checkbox,
      Choice,
      Component,
      Decorator,
      Dialog,
      DialogSize,
      MessageAction,
      Mounted,
      Node,
      Piece,
      Progress,
      Rendered,
      Select,
      SelectEntry,
      Slider,
      SliderMark,
      Space,
      Stack,
      Text,
      TextStyle,
      UiError,
      add_message_action,
      add_profile_section,
      decorate,
      insert_composer,
      mount,
      open_dialog,
      toast,
   },
};
use sunbird_sdk::{
   Decoration,
   Event as GatewayEvent,
   Slot,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "shout",
      title = "Shout",
      description = "Upper-case incoming messages",
      default = true
   )]
   shout:  bool,
   #[setting(
      key = "suffix",
      title = "Suffix",
      description = "Appended to each message",
      default = "[phoenix]"
   )]
   suffix: String,
   #[setting(
      key = "every",
      title = "Every nth message",
      description = "Change 1 in this many",
      default = 1.0
   )]
   every:  f64,
}

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   Incoming,
   Header,
   Shrug,
   MessageId,
   CopyId,
   Profile,
   Echo,
   Notes,
   Send,
   Dialog,
   Color,
   Range,
   Alerts,
   Tagged,
   Size,
   Cancel,
   Done,
}

/// What the plugin holds. Dropping any of it takes it back down.
struct Held {
   _incoming: Subscription,
   _header:   Option<(Node, Mounted)>,
   _shrug:    Option<(Node, Mounted)>,
   _id:       Decorator,
   _copy:     Option<Action>,
   _profile:  Option<Decorator>,
   _echo:     Option<Command>,
   _notes:    Option<Command>,
   _send:     SendHook,
   typo:      Pattern,
}

/// The dialog the header button opens, the line naming the pick, and the
/// bar following the range and the badge the checkbox shows, where this build
/// has them.
struct Demo {
   _dialog: Mounted,
   picked:  Node,
   bar:     Option<Node>,
   /// What the text size slider last moved to.
   sized:   Option<Node>,
   /// The checkbox's row and the badge it shows.
   tagged:  (Node, Option<Node>),
}

thread_local! {
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
   static DEMO: RefCell<Option<Demo>> = const { RefCell::new(None) };
}

const COLORS: [(&str, &str); 3] = [("blurple", "Blurple"), ("green", "Green"), ("red", "Red")];
const RANGES: [(&str, &str); 3] = [("day", "Day"), ("week", "Week"), ("month", "Month")];
const ALERTS: [(&str, &str); 3] = [
   ("all", "All messages"),
   ("mentions", "Only @mentions"),
   ("none", "Nothing"),
];

/// How much of a month `range` covers.
fn filled(range: &str) -> Progress {
   let at = RANGES.iter().position(|entry| entry.0 == range).unwrap_or(0);
   #[expect(clippy::cast_precision_loss, reason = "three ranges")]
   let value = (at + 1) as f32 / RANGES.len() as f32;
   Progress {
      value,
      label: "Range covered".to_owned(),
   }
}

/// Discord's chat text sizes, which its own slider marks.
const SIZES: [f32; 7] = [12.0, 14.0, 15.0, 16.0, 18.0, 20.0, 24.0];

/// A text size slider at `px`, marked at each of [`SIZES`].
fn text_size(px: f32) -> Slider {
   Slider {
      min:   SIZES[0],
      max:   SIZES[SIZES.len() - 1],
      step:  1.0,
      value: px,
      marks: SIZES
         .iter()
         .map(|&px| {
            SliderMark {
               value: px,
               label: Some(format!("{px}px")),
            }
         })
         .collect(),
   }
}

fn sized(px: &str) -> Component {
   line(format!("Messages at {px}px"), TextStyle::Muted)
}

/// `entries` as a pick list, `selected` picked.
fn pick(entries: &[(&str, &str)], selected: &str) -> Select {
   Select {
      entries:  entries
         .iter()
         .map(|&(value, label)| {
            SelectEntry {
               value: value.to_owned(),
               label: label.to_owned(),
            }
         })
         .collect(),
      selected: Some(selected.to_owned()),
   }
}

fn line(value: String, style: TextStyle) -> Component {
   Component::Text(Text {
      value,
      style,
      color: None,
   })
}

fn picked(value: &str) -> Component {
   let label = COLORS
      .iter()
      .find(|color| color.0 == value)
      .map_or(value, |color| color.1);
   line(format!("Picked {label}"), TextStyle::Muted)
}

/// A dialog with a select, and Cancel and Done in its footer.
fn open_demo() -> Result<Demo, UiError> {
   let stack = |gap| {
      Stack {
         gap,
         align: Align::Stretch,
         wrap: false,
      }
   };
   let root = Node::create(Hook::Dialog.into(), &Component::Column(stack(Space::Sm)))?;
   root.insert(
      &Node::create(
         Hook::Dialog.into(),
         &line("Accent color".to_owned(), TextStyle::Label),
      )?,
      None,
   );
   let select = Node::create_select(Hook::Color.into(), &pick(&COLORS, COLORS[0].0))?;
   root.insert(&select, None);
   let picked = Node::create(Hook::Dialog.into(), &picked(COLORS[0].0))?;
   root.insert(&picked, None);

   // Discord's own controls, which a build without them refuses.
   let label = |text: &str| Node::create(Hook::Dialog.into(), &line(text.to_owned(), TextStyle::Label));
   if let Ok(range) = Node::create_segmented(Hook::Range.into(), &pick(&RANGES, "week")) {
      root.insert(&label("Range")?, None);
      root.insert(&range, None);
   }
   let bar = Node::create_progress(Hook::Dialog.into(), &filled("week")).ok();
   if let Some(bar) = &bar {
      root.insert(bar, None);
   }
   let mut sized_at = None;
   if let Ok(size) = Node::create_slider(Hook::Size.into(), &text_size(16.0)) {
      root.insert(&label("Text size")?, None);
      root.insert(&size, None);
      let at = Node::create(Hook::Dialog.into(), &sized("16"))?;
      root.insert(&at, None);
      sized_at = Some(at);
   }
   if let Ok(alerts) = Node::create_radio(Hook::Alerts.into(), &pick(&ALERTS, "mentions")) {
      root.insert(&label("Notifications")?, None);
      root.insert(&alerts, None);
   }
   let row = Node::create(Hook::Dialog.into(), &Component::Row(Stack {
      gap:   Space::Sm,
      align: Align::Center,
      wrap:  false,
   }))?;
   if let Ok(tagged) = Node::create_checkbox(Hook::Tagged.into(), &Checkbox {
      label:   "Tag it as new".to_owned(),
      checked: true,
   }) {
      row.insert(&tagged, None);
   }
   let badge = Node::create_badge(Hook::Dialog.into(), &Badge {
      text:  "NEW".to_owned(),
      color: None,
   })
   .ok();
   if let Some(badge) = &badge {
      row.insert(badge, None);
   }
   root.insert(&row, None);

   let footer = Node::create(Hook::Dialog.into(), &Component::Row(stack(Space::Sm)))?;
   for (tag, label, style) in [
      (Hook::Cancel, "Cancel", ButtonStyle::Secondary),
      (Hook::Done, "Done", ButtonStyle::Primary),
   ] {
      let button = Node::create(tag.into(), &Component::Button(Button {
         label: label.to_owned(),
         icon: None,
         style,
         active: false,
         disabled: false,
      }))?;
      footer.insert(&button, None);
   }
   let dialog = open_dialog(
      &Dialog {
         title:    "Example dialog".to_owned(),
         subtitle: Some("Discord's own controls, from ui.open-dialog".to_owned()),
         size:     DialogSize::Medium,
      },
      &root,
      Some(&footer),
   )?;
   Ok(Demo {
      _dialog: dialog,
      picked,
      bar,
      sized: sized_at,
      tagged: (row, badge),
   })
}

/// `/example-notes`, with every kind of option across its subcommands:
/// `add`, `roll`, and the `about` group's `who` and `file`.
fn notes() -> CommandShape {
   let leaf = |name: &str, description: &str, options| {
      Subcommand {
         name: name.to_owned(),
         description: description.to_owned(),
         options,
      }
   };
   let option = |name: &str, kind| {
      CommandOption {
         name: name.to_owned(),
         description: format!("The {name}"),
         kind,
         required: true,
         ..Default::default()
      }
   };
   let sides = [4, 6, 20].map(|sides| {
      OptionChoice {
         name:  format!("d{sides}"),
         value: ChoiceValue::Integer(sides),
      }
   });
   CommandShape::Subcommands(vec![
      Branch::Subcommand(leaf("add", "Adds a note", vec![
         CommandOption {
            max_length: Some(200),
            ..option("text", OptionKind::Text)
         },
         CommandOption {
            required: false,
            autocomplete: true,
            ..option("color", OptionKind::Text)
         },
      ])),
      Branch::Subcommand(leaf("roll", "Rolls a die", vec![
         CommandOption {
            choices: sides.to_vec(),
            ..option("sides", OptionKind::Integer)
         },
         CommandOption {
            required: false,
            min_value: Some(1.0),
            max_value: Some(10.0),
            ..option("times", OptionKind::Number)
         },
      ])),
      Branch::Group(SubcommandGroup {
         name:        "about".to_owned(),
         description: "Reads what you point at".to_owned(),
         subcommands: vec![
            leaf("who", "Names a user or a role", vec![
               option("target", OptionKind::Mentionable),
               CommandOption {
                  required: false,
                  channel_types: vec![0, 5],
                  ..option("in", OptionKind::Channel)
               },
            ]),
            leaf("file", "Sizes up a file, read locally", vec![option(
               "file",
               OptionKind::Attachment,
            )]),
         ],
      }),
   ])
}

fn button(tag: Hook, label: &str, icon: &str) -> Result<(Node, Mounted), String> {
   let node = Node::create(tag.into(), &Component::Button(Button {
      label:    label.to_owned(),
      icon:     Some(Icon::Mana(icon.to_owned())),
      style:    ButtonStyle::Icon,
      active:   false,
      disabled: false,
   }))
   .map_err(|err| err.name().to_owned())?;
   let slot = match tag {
      Hook::Header => Slot::HeaderActions.name(),
      _ => Slot::ComposerActions.name(),
   };
   let mounted = mount(slot, &node).map_err(|err| err.name().to_owned())?;
   Ok((node, mounted))
}

fn text(text: String) -> Rendered {
   Rendered {
      pieces: vec![Piece {
         text,
         color: None,
         icons: Vec::new(),
      }],
      tint:   None,
   }
}

struct Example;

#[sunbird_sdk::plugin(
   tags: Hook,
   settings: Options,
   grants: [rewrite, messages],
   description: "Demo plugin covering settings, UI, gateway rewrites and slash commands",
   version: "0.3.0",
   author: "amaanq",
   enabled: false,
   unlisted: true,
)]
impl Plugin for Example {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let ui = |err: sunbird::plugin::ui::UiError| err.name().to_owned();
      let held = Held {
         _incoming: intercept(Hook::Incoming.into(), GatewayEvent::MessageCreate.name(), all)
            .map_err(|err| err.name().to_owned())?,
         _header:   button(Hook::Header, "Example", "PuzzlePiecePlus").ok(),
         _shrug:    button(Hook::Shrug, "Shrug", "AngleBrackets").ok(),
         _id:       decorate(Hook::MessageId.into(), Decoration::MessageHeader.name(), 0)
            .map_err(ui)?,
         _copy:     add_message_action(Hook::CopyId.into(), &MessageAction {
            row:         Choice {
               label:  "Copy id to chat".to_owned(),
               icon:   Some(Icon::Mana("Id".to_owned())),
               danger: false,
            },
            priority:    0,
            conditional: false,
            children:    Vec::new(),
         })
         .ok(),
         _profile:  add_profile_section(Hook::Profile.into(), "Phoenix", 0).ok(),
         _echo:     declare(
            Hook::Echo.into(),
            "echo",
            "Sends its arguments back to you only",
            None,
            &[Parameter {
               name:        "text".to_owned(),
               description: "What to send back".to_owned(),
               kind:        ParameterKind::Text,
               required:    false,
            }],
         )
         .ok(),
         _notes:    declare_command(
            Hook::Notes.into(),
            "example-notes",
            "Shows what each kind of option gives a plugin",
            None,
            &notes(),
         )
         .ok(),
         _send:     hook_send(Hook::Send.into()),
         typo:      Pattern::parse(r"\bteh\b", PatternFlags::GLOBAL)?,
      };
      HELD.set(Some(held));
      Ok(())
   }

   fn rewrite(_tag: Hook, payload: &Payload) -> Verdict {
      let Some(content) = payload.content() else {
         return Verdict::Keep;
      };
      let options = Options::load();
      let seen = storage::get("seen")
         .and_then(|json| json.parse::<u64>().ok())
         .unwrap_or(0)
         + 1;
      let _ = storage::set("seen", &seen.to_string());
      #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a small count")]
      let every = options.every.round().max(1.0) as u64;
      if !seen.is_multiple_of(every) {
         return Verdict::Keep;
      }
      let content = if options.shout { content.to_uppercase() } else { content };
      let _ = sunbird::plugin::rewrite::set_content(
         payload,
         &format!("{content} {} #{seen}", options.suffix),
      );
      Verdict::Keep
   }

   async fn ui_event(tag: Hook, event: Event, place: Place) {
      match (tag, &event) {
         (Hook::Color, Event::Input(value)) => {
            DEMO.with_borrow(|demo| {
               if let Some(demo) = demo {
                  let _ = demo.picked.update(&picked(value));
               }
            });
         },
         (Hook::Tagged, Event::Toggled(on)) => {
            DEMO.with_borrow(|demo| {
               if let Some((row, Some(badge))) = demo.as_ref().map(|demo| &demo.tagged) {
                  if *on {
                     row.insert(badge, None);
                  } else {
                     row.remove(badge);
                  }
               }
            });
         },
         (Hook::Range, Event::Input(value)) => {
            DEMO.with_borrow(|demo| {
               if let Some(bar) = demo.as_ref().and_then(|demo| demo.bar.as_ref()) {
                  let _ = bar.update_progress(&filled(value));
               }
            });
         },
         (Hook::Size, Event::Input(px)) => {
            DEMO.with_borrow(|demo| {
               if let Some(at) = demo.as_ref().and_then(|demo| demo.sized.as_ref()) {
                  let _ = at.update(&sized(px));
               }
            });
         },
         (Hook::Cancel | Hook::Done, Event::Press) | (Hook::Dialog, Event::Dismissed) => {
            DEMO.take();
         },
         _ => {},
      }
      if !matches!(event, Event::Press) {
         return;
      }
      match tag {
         Hook::Header => {
            match open_demo() {
               Ok(demo) => DEMO.set(Some(demo)),
               Err(err) => {
                  let channel = place.channel.map_or_else(String::new, |id| id.to_string());
                  toast(&format!("no dialog in {channel}: {}", err.name()));
               },
            }
         },
         Hook::Shrug => {
            let _ = insert_composer(r"¯\_(ツ)_/¯");
         },
         _ => {},
      }
   }

   fn render(tag: Hook, id: u64) -> Option<Rendered> {
      match tag {
         Hook::MessageId => Some(text(format!("#{:04}", id % 10_000))),
         Hook::Profile => Some(text(format!("user {id}"))),
         _ => None,
      }
   }

   async fn message_action(_tag: Hook, _child: Option<u32>, message: &Message) {
      let author = message
         .author()
         .and_then(|author| author.username())
         .unwrap_or_else(|| "someone".to_owned());
      let id = message.id().unwrap_or(0);
      let _ = insert_composer(&format!("message {id} by {author}"));
   }

   async fn command_with(_tag: Hook, arguments: Vec<Argument>, _place: Place) -> Outcome {
      let text = arguments.into_iter().find_map(|argument| {
         match argument.value {
            CommandValue::Text(text) => Some(text),
            _ => None,
         }
      });
      Outcome::Reply(text.unwrap_or_else(|| "(nothing)".to_owned()))
   }

   async fn invoked(_tag: Hook, invocation: Invocation, _place: Place) -> Outcome {
      let values = invocation
         .arguments
         .into_iter()
         .map(|argument| {
            let value = match argument.value {
               OptionValue::Text(text) => text,
               OptionValue::Integer(number) => number.to_string(),
               OptionValue::Number(number) => number.to_string(),
               OptionValue::Boolean(flag) => flag.to_string(),
               OptionValue::User(id)
               | OptionValue::Channel(id)
               | OptionValue::Role(id)
               | OptionValue::Mentionable(id) => id.to_string(),
               OptionValue::Attachment(file) => {
                  format!(
                     "{} ({}, {} bytes)",
                     file.filename,
                     file.content_type,
                     file.bytes.len()
                  )
               },
            };
            format!("{} = {value}", argument.name)
         })
         .collect::<Vec<_>>();
      Outcome::Reply(format!(
         "{}: {}",
         invocation.path.join(" "),
         values.join(", ")
      ))
   }

   async fn option_suggestions(
      _tag: Hook,
      _invocation: Invocation,
      _option: String,
      typed: String,
      _place: Place,
   ) -> Vec<Suggestion> {
      let typed = typed.to_lowercase();
      COLORS
         .iter()
         .filter(|color| color.0.starts_with(&typed))
         .map(|&(value, label)| {
            Suggestion {
               label: label.to_owned(),
               value: value.to_owned(),
            }
         })
         .collect()
   }

   fn send(_tag: Hook, text: String, _place: Place) -> SendVerdict {
      let fixed = HELD.with_borrow(|held| {
         held.as_ref().map(|held| held.typo.replace(&text, "the"))
      });
      match fixed {
         Some(fixed) if fixed != text => SendVerdict::Replace(fixed),
         _ => SendVerdict::Keep,
      }
   }
}
