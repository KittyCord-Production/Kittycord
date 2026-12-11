mod palette;

use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::ui_handler::Event;
use palette::{
   Base,
   DISCORD_ROUNDNESS,
   MAX_ROUNDNESS,
};
use sunbird::plugin::{
   appearance::{
      Look,
      LookError,
      theme_css,
   },
   http::{
      Method,
      Request,
      fetch,
   },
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
      Component,
      Dialog,
      DialogSize,
      Input,
      InputStyle,
      Mounted,
      Node,
      Scroll,
      Slider,
      SliderMark,
      Space,
      Stack,
      Text,
      TextStyle,
      Toggle,
      open_dialog,
      toast,
   },
};

const THEME: &str = "theme";
const ON: &str = "on";
const STUDIO_KEY: &str = "studio";
const GALLERY_KEY: &str = "gallery";
const OFF_KEY: &str = "off";
const GALLERY: &str = "https://kittycord-analytics.hell-bullet-hb.workers.dev/themes/list?sort=top";
const FIELDS: [&str; 4] = ["Background", "Accent", "Text", "Muted text"];
const LIGHT: u32 = 5;
const ROUNDNESS: u32 = 6;
const RESET: u32 = 7;
const APPLY: u32 = 8;

#[derive(sunbird_sdk::FromJson)]
struct List {
   #[json(default)]
   themes: Vec<Shared>,
}

#[derive(sunbird_sdk::FromJson)]
struct Shared {
   #[json(default)]
   name:   String,
   #[json(rename = "authorName", default)]
   author: String,
   params: Option<Params>,
}

#[derive(sunbird_sdk::FromJson)]
struct Params {
   colors:    Colors,
   #[json(default)]
   roundness: f64,
}

#[derive(sunbird_sdk::FromJson)]
struct Colors {
   bg:     String,
   accent: String,
   text:   String,
   muted:  String,
}

#[derive(Clone)]
struct Entry {
   name:   String,
   author: String,
   base:   Base,
}

fn roundness(value: f64) -> u32 {
   value.round().clamp(0.0, f64::from(MAX_ROUNDNESS)) as u32
}

impl Shared {
   fn entry(self) -> Option<Entry> {
      let params = self.params?;
      let colors = params.colors;
      Some(Entry {
         name:   self.name.trim().to_owned(),
         author: self.author.trim().to_owned(),
         base:   Base {
            bg:        palette::hex(&colors.bg)?,
            accent:    palette::hex(&colors.accent)?,
            text:      palette::hex(&colors.text)?,
            muted:     palette::hex(&colors.muted)?,
            roundness: roundness(params.roundness),
            light:     false,
         },
      })
   }
}

struct Editor {
   _dialog:   Mounted,
   tag:       u32,
   draft:     Base,
   inputs:    Vec<Node>,
   light:     Node,
   roundness: Node,
   slider:    bool,
   hint:      Node,
}

struct Gallery {
   _dialog:   Mounted,
   tag:       u32,
   scroll:    Node,
   list:      Node,
   first_row: u32,
   themes:    Vec<Entry>,
}

#[derive(Default)]
struct Held {
   editor:  Option<Editor>,
   gallery: Option<Gallery>,
}

thread_local! {
   static NEXT: Cell<u32> = const { Cell::new(16) };
   static SHOWN: RefCell<Option<Look>> = const { RefCell::new(None) };
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn fresh(count: u32) -> u32 {
   NEXT.with(|next| {
      let base = next.get();
      next.set(base.saturating_add(count));
      base
   })
}

fn saved() -> Base {
   storage::get(THEME)
      .and_then(|raw| Base::parse(&raw))
      .filter(Base::valid)
      .unwrap_or_else(|| Base::default_for(false))
}

fn is_on() -> bool {
   storage::get(ON).is_some_and(|raw| raw == "true")
}

fn show(base: &Base) -> Result<(), String> {
   SHOWN.set(None);
   match theme_css(&palette::css(base)) {
      Ok(look) => {
         SHOWN.set(Some(look));
         Ok(())
      },
      Err(LookError::NotOnThisPlatform) => Err("This Discord build can't be themed.".to_owned()),
      Err(LookError::Failed(why)) => Err(why),
   }
}

fn apply(base: &Base) -> bool {
   if let Err(why) = show(base) {
      toast(&why);
      return false;
   }
   if storage::set(THEME, &base.to_json()).is_err() || storage::set(ON, "true").is_err() {
      toast("Applied, but could not save it for next time.");
   }
   true
}

fn turn_off() {
   SHOWN.set(None);
   let _ = storage::set(ON, "false");
   toast("Back to Discord's look.");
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

fn text(value: &str, style: TextStyle) -> Component {
   Component::Text(Text {
      value: value.to_owned(),
      style,
      color: None,
   })
}

fn label(value: &str, style: TextStyle) -> Option<Node> {
   node(0, &text(value, style))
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

fn input(tag: u32, initial: &str, placeholder: &str) -> Option<Node> {
   node(
      tag,
      &Component::Input(Input {
         initial:     initial.to_owned(),
         placeholder: placeholder.to_owned(),
         style:       InputStyle::Plain,
         multiline:   false,
      }),
   )
}

fn light_toggle(on: bool) -> Component {
   Component::Toggle(Toggle {
      label: "Light mode".to_owned(),
      on,
   })
}

fn roundness_slider(value: u32) -> Slider {
   let mark = |at: u32, label: &str| {
      SliderMark {
         value: at as f32,
         label: Some(label.to_owned()),
      }
   };
   Slider {
      min:   0.0,
      max:   MAX_ROUNDNESS as f32,
      step:  1.0,
      value: value as f32,
      marks: vec![
         mark(0, "Square"),
         mark(DISCORD_ROUNDNESS, "Discord"),
         mark(MAX_ROUNDNESS, "Round"),
      ],
   }
}

fn colors(base: &Base) -> [&String; 4] {
   [&base.bg, &base.accent, &base.text, &base.muted]
}

fn open_editor() -> Option<()> {
   let draft = saved();
   let tag = fresh(9);
   let root = node(tag, &Component::Column(stack(Space::Sm, Align::Stretch)))?;
   let mut inputs = Vec::new();
   for (title, (offset, value)) in FIELDS.iter().zip((1u32..).zip(colors(&draft))) {
      root.insert(&label(title, TextStyle::Label)?, None);
      let field = input(tag + offset, value, "#rrggbb")?;
      root.insert(&field, None);
      inputs.push(field);
   }
   root.insert(&label("Roundness", TextStyle::Label)?, None);
   let (roundness, slider) =
      match Node::create_slider(tag + ROUNDNESS, &roundness_slider(draft.roundness)) {
         Ok(slider) => (slider, true),
         Err(_) => {
            (
               input(tag + ROUNDNESS, &draft.roundness.to_string(), "0 to 20")?,
               false,
            )
         },
      };
   root.insert(&roundness, None);
   let light = node(tag + LIGHT, &light_toggle(draft.light))?;
   root.insert(&light, None);
   let hint = label("Colors are hex codes like #1e1e2e.", TextStyle::Muted)?;
   root.insert(&hint, None);
   let footer = node(tag, &Component::Row(stack(Space::Sm, Align::Center)))?;
   footer.insert(
      &button(tag + RESET, "Reset to default", ButtonStyle::Secondary)?,
      None,
   );
   footer.insert(&button(tag + APPLY, "Apply", ButtonStyle::Primary)?, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Kittycord Studio".to_owned(),
         subtitle: Some("Pick a few colors and Discord follows.".to_owned()),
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
         draft,
         inputs,
         light,
         roundness,
         slider,
         hint,
      });
   });
   Some(())
}

fn fill(editor: &Editor) {
   for (field, value) in editor.inputs.iter().zip(colors(&editor.draft)) {
      field.set_input(value);
   }
   let _ = editor.light.update(&light_toggle(editor.draft.light));
   if editor.slider {
      let _ = editor
         .roundness
         .update_slider(&roundness_slider(editor.draft.roundness));
   } else {
      editor
         .roundness
         .set_input(&editor.draft.roundness.to_string());
   }
}

fn hint(editor: &Editor, value: &str) {
   let _ = editor.hint.update(&text(value, TextStyle::Muted));
}

fn edit(offset: u32, value: String) {
   HELD.with_borrow_mut(|held| {
      let Some(editor) = held.editor.as_mut() else {
         return;
      };
      let draft = &mut editor.draft;
      match offset {
         1 => draft.bg = value,
         2 => draft.accent = value,
         3 => draft.text = value,
         4 => draft.muted = value,
         _ => {
            if let Ok(at) = value.trim().parse() {
               draft.roundness = roundness(at);
            }
         },
      }
   });
}

fn switch_mode(light: bool) {
   HELD.with_borrow_mut(|held| {
      let Some(editor) = held.editor.as_mut() else {
         return;
      };
      if editor.draft.is_default() {
         editor.draft = Base {
            roundness: editor.draft.roundness,
            ..Base::default_for(light)
         };
         fill(editor);
      } else {
         editor.draft.light = light;
      }
   });
}

fn reset() {
   HELD.with_borrow_mut(|held| {
      let Some(editor) = held.editor.as_mut() else {
         return;
      };
      editor.draft = Base::default_for(editor.draft.light);
      fill(editor);
      hint(editor, "Back to the defaults. Apply to use them.");
   });
}

fn apply_editor() {
   HELD.with_borrow_mut(|held| {
      let Some(editor) = held.editor.as_mut() else {
         return;
      };
      if let Some((title, _)) = FIELDS
         .iter()
         .zip(colors(&editor.draft))
         .find(|(_, value)| palette::hex(value).is_none())
      {
         hint(editor, &format!("{title} needs a hex code like #1e1e2e."));
         return;
      }
      let draft = &mut editor.draft;
      for color in [
         &mut draft.bg,
         &mut draft.accent,
         &mut draft.text,
         &mut draft.muted,
      ] {
         *color = palette::hex(color).unwrap_or_default();
      }
      if apply(&editor.draft) {
         hint(editor, "Applied.");
      }
   });
}

async fn load_gallery() -> Option<Vec<Entry>> {
   let response = fetch(Request {
      method:  Method::Get,
      url:     GALLERY.to_owned(),
      headers: Vec::new(),
      body:    None,
   })
   .await
   .ok()?;
   if !(200..300).contains(&response.status) {
      return None;
   }
   let list = List::parse(&String::from_utf8_lossy(&response.body))?;
   Some(list.themes.into_iter().filter_map(Shared::entry).collect())
}

fn gallery_rows(themes: Option<&[Entry]>) -> Option<(Node, u32)> {
   let list = node(0, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   let themes = match themes {
      None => {
         list.insert(&label("Could not load themes.", TextStyle::Muted)?, None);
         &[]
      },
      Some([]) => {
         list.insert(&label("No themes yet.", TextStyle::Muted)?, None);
         &[]
      },
      Some(themes) => themes,
   };
   let first = fresh(u32::try_from(themes.len()).ok()?);
   for (index, entry) in (0u32..).zip(themes) {
      let row = node(0, &Component::Row(stack(Space::Md, Align::Center)))?;
      let details = node(0, &Component::Column(stack(Space::Xs, Align::Start)))?;
      details.insert(&label(&entry.name, TextStyle::Heading)?, None);
      if !entry.author.is_empty() {
         details.insert(
            &label(&format!("By {}", entry.author), TextStyle::Muted)?,
            None,
         );
      }
      row.insert(&details, None);
      row.insert(
         &button(first + index, "Apply", ButtonStyle::Secondary)?,
         None,
      );
      list.insert(&row, None);
   }
   Some((list, first))
}

fn show_gallery() -> Option<u32> {
   let tag = fresh(1);
   let root = node(tag, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   let scroll = node(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(480),
         columns:    1,
      }),
   )?;
   let list = label("Loading themes.", TextStyle::Muted)?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Community Themes".to_owned(),
         subtitle: Some("Themes other people made, most liked first.".to_owned()),
         size:     DialogSize::Large,
      },
      &root,
      None,
   )
   .ok()?;
   HELD.with_borrow_mut(|held| {
      held.gallery = Some(Gallery {
         _dialog: dialog,
         tag,
         scroll,
         list,
         first_row: 0,
         themes: Vec::new(),
      });
   });
   Some(tag)
}

async fn open_gallery() {
   let Some(tag) = show_gallery() else {
      toast("Could not open the gallery.");
      return;
   };
   let themes = load_gallery().await;
   let Some((list, first_row)) = gallery_rows(themes.as_deref()) else {
      return;
   };
   HELD.with_borrow_mut(|held| {
      let Some(open) = held.gallery.as_mut().filter(|open| open.tag == tag) else {
         return;
      };
      open.scroll.remove(&open.list);
      open.scroll.insert(&list, None);
      open.list = list;
      open.first_row = first_row;
      open.themes = themes.unwrap_or_default();
   });
}

fn apply_shared(tag: u32) {
   let Some(entry) = HELD.with_borrow(|held| {
      let gallery = held.gallery.as_ref()?;
      let offset = usize::try_from(tag.checked_sub(gallery.first_row)?).ok()?;
      gallery.themes.get(offset).cloned()
   }) else {
      return;
   };
   if apply(&entry.base) {
      toast(&format!("Applied {}.", entry.name));
   }
}

struct KittycordStudio;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [http],
   description: "Build your own theme from a few colors, or pick one from the community",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for KittycordStudio {
   async fn init() -> Result<(), String> {
      settings::define(&[
         Spec {
            key:         STUDIO_KEY.to_owned(),
            title:       "Open Studio".to_owned(),
            description: Some("Pick your colors and roundness.".to_owned()),
            kind:        Kind::Button(Some(Icon::Mana("Pencil".to_owned()))),
         },
         Spec {
            key:         GALLERY_KEY.to_owned(),
            title:       "Browse community themes".to_owned(),
            description: Some("Apply a theme other people shared.".to_owned()),
            kind:        Kind::Button(Some(Icon::Mana("MagnifyingGlass".to_owned()))),
         },
         Spec {
            key:         OFF_KEY.to_owned(),
            title:       "Turn off".to_owned(),
            description: Some("Go back to Discord's look.".to_owned()),
            kind:        Kind::Button(None),
         },
      ]);
      if is_on()
         && let Err(why) = show(&saved())
      {
         write(Level::Warn, &why);
      }
      Ok(())
   }

   async fn setting_pressed(key: String) {
      match key.as_str() {
         STUDIO_KEY => {
            if open_editor().is_none() {
               toast("Could not open Studio.");
            }
         },
         GALLERY_KEY => open_gallery().await,
         OFF_KEY => turn_off(),
         _ => {},
      }
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      let (editor, gallery) = HELD.with_borrow(|held| {
         (
            held.editor.as_ref().map(|editor| editor.tag),
            held.gallery.as_ref().map(|gallery| gallery.tag),
         )
      });
      let offset = editor
         .and_then(|base| tag.checked_sub(base))
         .filter(|offset| *offset <= APPLY);
      match (event, offset) {
         (Event::Dismissed, Some(0)) => HELD.with_borrow_mut(|held| held.editor = None),
         (Event::Dismissed, _) if Some(tag) == gallery => {
            HELD.with_borrow_mut(|held| held.gallery = None);
         },
         (Event::Input(value) | Event::Submit(value), Some(offset @ (1..=4 | ROUNDNESS))) => {
            edit(offset, value);
         },
         (Event::Toggled(on), Some(LIGHT)) => switch_mode(on),
         (Event::Press, Some(RESET)) => reset(),
         (Event::Press, Some(APPLY)) => apply_editor(),
         (Event::Press, _) => apply_shared(tag),
         _ => {},
      }
   }
}
