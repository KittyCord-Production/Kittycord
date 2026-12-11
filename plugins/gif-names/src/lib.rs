use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::{
   commands_handler::Outcome,
   messages_handler::Verdict,
   ui_handler::Event,
};
use sunbird::plugin::{
   commands::{
      Argument,
      Command,
      Parameter,
      ParameterKind,
      Suggestion,
      declare,
   },
   entities::Message,
   json::{
      Kind as JsonKind,
      Value,
   },
   messages::{
      SendHook,
      hook_send,
   },
   settings::{
      self,
      Kind,
      Spec,
      SwitchSpec,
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
      Completion,
      Completions,
      Component,
      GifAction,
      Image,
      Input,
      InputStyle,
      MessageAction,
      Mounted,
      Node,
      PickedGif,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      add_completions,
      add_gif_action,
      add_message_action,
      copy,
      insert_composer,
      open_page,
      toast,
   },
};

#[derive(Clone, sunbird_sdk::ToJson)]
struct Gif {
   name:    String,
   /// What a message sends, like a Tenor page or a GIF attachment's link.
   url:     String,
   /// A still or animated picture of it on Discord's media proxy, for the
   /// library.
   preview: String,
   /// 0 when unknown.
   width:   u32,
   height:  u32,
}

/// Where the library lives in the plugin's storage.
const STORED: &str = "gifs";
const LONGEST_NAME: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Naming,
   GifCommand,
   LibraryCommand,
   Sending,
}

const SEND_KEY: &str = "replace";
const OPEN_KEY: &str = "library";
/// Tags are never reused during a plugin session, including after filtering or
/// deletion.
fn tags(count: u32) -> Option<u32> {
   thread_local! { static NEXT: Cell<u32> = const { Cell::new(16) }; }
   NEXT.with(|next| {
      let base = next.get();
      next.set(base.checked_add(count)?);
      Some(base)
   })
}

#[derive(Clone, Copy)]
enum RowAction {
   Insert,
   Copy,
   Rename,
   Delete,
}

impl RowAction {
   const ALL: [Self; 4] = [Self::Insert, Self::Copy, Self::Rename, Self::Delete];
}

/// The page naming one GIF.
struct Naming {
   _mounted:      Mounted,
   gif:           Gif,
   /// The name it had, when renaming.
   renaming:      Option<String>,
   draft:         String,
   hint:          Node,
   return_search: Option<String>,
   tag:           u32,
}

/// The library page, with its list redrawn as the search changes.
struct Library {
   _mounted:  Mounted,
   root:      Node,
   list:      Node,
   search:    String,
   /// The GIFs the list shows, in row order.
   shown:     Vec<String>,
   first_row: u32,
   tag:       u32,
}

#[derive(Default)]
struct Held {
   _name:   Option<Action>,
   _picker: Option<GifAction>,
   _send:   Option<SendHook>,
   _gif:    Option<Command>,
   _gifs:   Option<Command>,
   naming:  Option<Naming>,
   library: Option<Library>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
   static COMPLETIONS: RefCell<Option<Completions>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Saved {
   raw:  Option<String>,
   gifs: Vec<Gif>,
}

thread_local! {
   static SAVED: RefCell<Saved> = RefCell::new(Saved::default());
}

/// A newer schema or a partial decode makes the whole library read-only.
fn decode(raw: &str) -> Option<Vec<Gif>> {
   let array = Value::parse(raw)?;
   if array.kind() != JsonKind::Array {
      return None;
   }
   let expected = array.to_text().len();
   let mut length = 2; // The array brackets.
   let mut gifs = Vec::new();
   for row in array.items() {
      length += usize::from(!gifs.is_empty()) + row.to_text().len();
      let text = |key| row.get(key)?.text();
      let side = |key| {
         match row.get(key) {
            None if !row.remove(key) => Some(0),
            Some(v) if v.kind() == JsonKind::Number => u32::try_from(v.unsigned()?).ok(),
            _ => None,
         }
      };
      let gif = Gif {
         name:    text("name")?,
         url:     text("url")?,
         preview: text("preview")?,
         width:   side("width")?,
         height:  side("height")?,
      };
      for key in ["name", "url", "preview", "width", "height"] {
         row.remove(key);
      }
      if row.to_text() != "{}" || clean(&gif.name).ok().as_ref() != Some(&gif.name) {
         return None;
      }
      gifs.push(gif);
   }
   gifs.sort_unstable_by(|a, b| a.name.cmp(&b.name));
   // items() creates one host resource per row and can return a partial list.
   (length == expected && gifs.windows(2).all(|pair| pair[0].name != pair[1].name)).then_some(gifs)
}

fn store(mut gifs: Vec<Gif>) -> Result<(), String> {
   gifs.sort_unstable_by(|a, b| a.name.cmp(&b.name));
   let raw = gifs.to_json();
   if SAVED.with_borrow(|saved| storage::get(STORED) != saved.raw)
      || storage::set(STORED, &raw).is_err()
   {
      return Err("Could not save. Reload GIF Names to read the current library".to_owned());
   }
   offer(&gifs);
   SAVED.set(Saved {
      raw: Some(raw),
      gifs,
   });
   Ok(())
}

/// Offers every name in the message box's `:` autocomplete, on Desktop.
fn offer(gifs: &[Gif]) {
   let rows: Vec<Completion> = gifs
      .iter()
      .take(1024)
      .map(|gif| {
         Completion {
            name:   gif.name.clone(),
            insert: format!(":{}:", gif.name),
         }
      })
      .collect();
   COMPLETIONS.take();
   if !rows.is_empty() {
      COMPLETIONS.set(add_completions(&rows).ok());
   }
}

fn find(name: &str) -> Option<Gif> {
   SAVED.with_borrow(|saved| lookup(&saved.gifs, name).cloned())
}

fn lookup<'a>(gifs: &'a [Gif], name: &str) -> Option<&'a Gif> {
   let name = name.to_ascii_lowercase();
   gifs
      .binary_search_by(|gif| gif.name.cmp(&name))
      .ok()
      .map(|at| &gifs[at])
}

/// The name as saved, or why it can't be one.
fn clean(name: &str) -> Result<String, String> {
   let name = name.trim().trim_matches(':').to_lowercase();
   if name.is_empty() {
      return Err("Type a name first".to_owned());
   }
   if name.len() > LONGEST_NAME {
      return Err(format!("Names fit in {LONGEST_NAME} characters"));
   }
   if !name
      .chars()
      .all(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '-'))
   {
      return Err("Use letters, digits, _ and - only".to_owned());
   }
   Ok(name)
}

/// A name from the GIF's link, like `jolly-santa` from a Tenor page.
fn suggest(url: &str) -> String {
   let last = url
      .split(['?', '#'])
      .next()
      .unwrap_or_default()
      .trim_end_matches('/')
      .rsplit('/')
      .next()
      .unwrap_or_default();
   let words: Vec<&str> = last
      .trim_end_matches(".gif")
      .split(['-', '_', '.'])
      .filter(|word| {
         !word.is_empty() && *word != "gif" && !word.chars().all(|char| char.is_ascii_digit())
      })
      .take(2)
      .collect();
   clean(&words.join("-")).unwrap_or_default()
}

fn linked_gif(url: &str) -> bool {
   let path = url.split(['?', '#']).next().unwrap_or_default();
   (path.starts_with("https://") || path.starts_with("http://"))
      && path.to_ascii_lowercase().ends_with(".gif")
}

fn gif_of(message: &Message) -> Option<Gif> {
   let entry = |key, index: usize| message.json().get(key)?.items().into_iter().nth(index);
   for (i, embed) in message.embeds().into_iter().enumerate() {
      let preview = [embed.thumbnail(), embed.image(), embed.video()]
         .into_iter()
         .flatten()
         .find_map(|media| {
            media
               .proxy_url()
               .or_else(|| media.url())
               .filter(|url| !url.is_empty())
         });
      let Some(url) = embed
         .url()
         .filter(|url| !url.is_empty())
         .or_else(|| preview.clone())
      else {
         continue;
      };
      match embed.kind().as_deref() {
         Some("gifv") => {},
         Some("image") if linked_gif(&url) => {},
         _ => continue,
      }
      let media = entry("embeds", i).and_then(|e| {
         ["thumbnail", "image", "video"]
            .iter()
            .find_map(|key| e.get(key))
      });
      return Some(media_gif(url, preview, media.as_ref()));
   }
   for (i, attachment) in message.attachments().into_iter().enumerate() {
      if let Some(url) = attachment.url().filter(|url| !url.is_empty())
         && (attachment.content_type().as_deref() == Some("image/gif") || linked_gif(&url))
      {
         return Some(media_gif(
            url,
            attachment.proxy_url(),
            entry("attachments", i).as_ref(),
         ));
      }
   }
   let text = message.content()?;
   let url = text
      .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '(' | ')' | '"'))
      .map(|word| word.trim_end_matches(['.', ',', '!', ';']))
      .find(|url| linked_gif(url))?;
   Some(media_gif(url.to_owned(), Some(url.to_owned()), None))
}

/// The typed media accessors don't expose dimensions.
fn media_gif(url: String, preview: Option<String>, media: Option<&Value>) -> Gif {
   let side = |key| {
      media
         .and_then(|m| m.get(key)?.unsigned()?.try_into().ok())
         .unwrap_or(0)
   };
   let preview = preview
      .or_else(|| linked_gif(&url).then(|| url.clone()))
      .unwrap_or_default();
   Gif {
      name: suggest(&url),
      url,
      preview,
      width: side("width"),
      height: side("height"),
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

fn button(tag: u32, label: &str, icon: &str, style: ButtonStyle) -> Option<Node> {
   node(
      tag,
      &Component::Button(Button {
         label: label.to_owned(),
         icon: Some(Icon::Mana(icon.to_owned())),
         style,
         active: false,
         disabled: false,
      }),
   )
}

/// `gif`'s preview fit inside `width` by `height`, keeping its shape when it is
/// known.
fn picture(gif: &Gif, width: u32, height: u32) -> Option<Node> {
   if gif.preview.is_empty() {
      return None;
   }
   let (width, height) = if gif.width == 0 || gif.height == 0 {
      (width, height)
   } else {
      let scale =
         (f64::from(width) / f64::from(gif.width)).min(f64::from(height) / f64::from(gif.height));
      #[expect(
         clippy::cast_possible_truncation,
         clippy::cast_sign_loss,
         reason = "at most the box it fits in"
      )]
      let fit = |side: u32| (f64::from(side) * scale).round().max(1.0) as u32;
      (fit(gif.width), fit(gif.height))
   };
   node(
      0,
      &Component::Image(Image {
         url: gif.preview.clone(),
         width,
         height,
      }),
   )
}

fn input(tag: u32, initial: &str, placeholder: &str, style: InputStyle) -> Option<Node> {
   node(
      tag,
      &Component::Input(Input {
         initial: initial.to_owned(),
         placeholder: placeholder.to_owned(),
         style,
         multiline: false,
      }),
   )
}

fn usage(name: &str) -> String {
   if name.is_empty() {
      "Type the name between colons in a message to send this GIF".to_owned()
   } else {
      format!("Type :{name}: in a message to send this GIF")
   }
}

/// Opens the page that names `gif`, or renames it when it has a name.
fn open_naming(gif: Gif, renaming: Option<String>, return_search: Option<String>) -> Option<()> {
   let tag = tags(3)?;
   let root = node(tag, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   if let Some(preview) = picture(&gif, 320, 200) {
      root.insert(&preview, None);
   }
   let draft = gif.name.clone();
   root.insert(
      &input(tag + 1, &draft, "Name, like jolly", InputStyle::Plain)?,
      None,
   );
   let hint = label(&usage(&draft), TextStyle::Muted)?;
   root.insert(&hint, None);
   let save = button(tag + 2, "Save", "CheckmarkLarge", ButtonStyle::Primary)?;
   root.insert(&save, None);
   let title = if renaming.is_some() {
      "Rename GIF"
   } else {
      "Name This GIF"
   };
   let mounted = open_page(title, &root).ok()?;
   HELD.with_borrow_mut(|held| {
      held.naming = Some(Naming {
         _mounted: mounted,
         tag,
         return_search,
         gif,
         renaming,
         draft,
         hint,
      });
   });
   Some(())
}

fn set_hint(hint: &Node, value: &str, style: TextStyle) {
   let _ = hint.update(&Component::Text(Text {
      value: value.to_owned(),
      style,
      color: None,
   }));
}

fn save_naming() {
   let result = HELD.with_borrow(|held| {
      let naming = held.naming.as_ref()?;
      match save(naming) {
         Ok(name) => Some(name),
         Err(reason) => {
            set_hint(&naming.hint, &reason, TextStyle::Body);
            None
         },
      }
   });
   if let Some(name) = result {
      finish_naming();
      toast(&format!("Saved as :{name}:"));
   }
}

fn save(naming: &Naming) -> Result<String, String> {
   let name = clean(&naming.draft)?;
   let mut gifs = SAVED.with_borrow(|saved| saved.gifs.clone());
   if lookup(&gifs, &name).is_some() && naming.renaming.as_deref() != Some(&name) {
      return Err(format!(":{name}: is taken"));
   }
   if let Some(old) = &naming.renaming {
      let original = gifs
         .iter_mut()
         .find(|gif| gif.name == *old && gif.url == naming.gif.url)
         .ok_or("This GIF is no longer in the library")?;
      original.name.clone_from(&name);
   } else {
      gifs.push(Gif {
         name: name.clone(),
         ..naming.gif.clone()
      });
   }
   store(gifs)?;
   Ok(name)
}

fn finish_naming() {
   let search = HELD.with_borrow_mut(|held| held.naming.take()?.return_search);
   if let Some(search) = search {
      let _ = open_library(&search);
   } else {
      redraw_library();
   }
}

fn library_rows(gifs: &[Gif], search: &str) -> Option<(Node, u32, Vec<String>)> {
   let list = node(0, &Component::Column(stack(Space::Sm, Align::Stretch)))?;
   let search = search.trim().to_lowercase();
   let shown: Vec<&Gif> = gifs
      .iter()
      .filter(|gif| search.is_empty() || gif.name.contains(search.trim_matches(':')))
      .collect();
   if shown.is_empty() {
      let empty = if gifs.is_empty() {
         "No GIFs yet. Right-click a message with a GIF and pick Name This GIF"
      } else {
         "No GIF has that name"
      };
      list.insert(&label(empty, TextStyle::Muted)?, None);
   }
   let first = tags(u32::try_from(shown.len()).ok()?.checked_mul(4)?)?;
   for (index, gif) in (0u32..).zip(&shown) {
      let row = node(0, &Component::Row(stack(Space::Md, Align::Center)))?;
      if let Some(preview) = picture(gif, 96, 64) {
         row.insert(&preview, None);
      }
      row.insert(&label(&format!(":{}:", gif.name), TextStyle::Body)?, None);
      for (action, (title, icon)) in RowAction::ALL.into_iter().zip([
         ("Insert", "ChatArrowRight"),
         ("Copy link", "Copy"),
         ("Rename", "Pencil"),
         ("Delete", "Trash"),
      ]) {
         row.insert(
            &button(
               first + 4 * index + action as u32,
               title,
               icon,
               ButtonStyle::Icon,
            )?,
            None,
         );
      }
      list.insert(&row, None);
   }
   Some((
      list,
      first,
      shown.into_iter().map(|gif| gif.name.clone()).collect(),
   ))
}

fn open_library(filter: &str) -> Option<()> {
   let tag = tags(2)?;
   let root = node(tag, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   root.insert(
      &input(tag + 1, filter, "Search your GIFs", InputStyle::Search)?,
      None,
   );
   let scroll = node(
      0,
      &Component::Scroll(Scroll {
         max_height: None,
         columns:    1,
      }),
   )?;
   let (list, first_row, shown) = SAVED.with_borrow(|saved| library_rows(&saved.gifs, filter))?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let mounted = open_page("GIF Names", &root).ok()?;
   HELD.with_borrow_mut(|held| {
      held.library = Some(Library {
         _mounted: mounted,
         root: scroll,
         list,
         search: filter.to_owned(),
         tag,
         first_row,
         shown,
      });
   });
   Some(())
}

/// Draws the library's list again, if it is open.
fn redraw_library() {
   HELD.with_borrow_mut(|held| {
      let Some(library) = held.library.as_mut() else {
         return;
      };
      let Some((list, first_row, shown)) =
         SAVED.with_borrow(|saved| library_rows(&saved.gifs, &library.search))
      else {
         return;
      };
      library.root.remove(&library.list);
      library.root.insert(&list, None);
      library.list = list;
      library.first_row = first_row;
      library.shown = shown;
   });
}

fn row_pressed(tag: u32) {
   let Some((name, action, search)) = HELD.with_borrow(|held| {
      let library = held.library.as_ref()?;
      let offset = usize::try_from(tag.checked_sub(library.first_row)?).ok()?;
      Some((
         library.shown.get(offset / 4)?.clone(),
         RowAction::ALL[offset % 4],
         library.search.clone(),
      ))
   }) else {
      return;
   };
   let Some(gif) = find(&name) else {
      return;
   };
   match action {
      RowAction::Insert => {
         if let Err(err) = insert_composer(&format!(":{name}: ")) {
            toast(&format!("Could not insert :{name}: ({err:?})"));
         }
      },
      RowAction::Copy => {
         copy(&gif.url);
         toast("Copied the GIF's link");
      },
      RowAction::Rename => {
         if open_naming(gif, Some(name), Some(search)).is_some() {
            HELD.with_borrow_mut(|held| held.library = None);
         }
      },
      RowAction::Delete => {
         let mut gifs = SAVED.with_borrow(|saved| saved.gifs.clone());
         gifs.retain(|other| other.name != name);
         match store(gifs) {
            Ok(()) => redraw_library(),
            Err(reason) => toast(&reason),
         }
      },
   }
}

/// `text` with each `:name:` of a saved GIF replaced by its link. Custom emojis
/// like `<:name:id>` stay.
fn replace_names(text: &str, gifs: &[Gif]) -> String {
   let mut out = String::with_capacity(text.len());
   let mut rest = text;
   while let Some(start) = rest.find(':') {
      let after = &rest[start + 1..];
      let end =
         after.find(|char: char| !(char.is_ascii_alphanumeric() || matches!(char, '_' | '-')));
      let emoji = rest[..start].ends_with('<') || rest[..start].ends_with("<a");
      let found = end
         .filter(|&end| end > 0 && after[end..].starts_with(':') && !emoji)
         .and_then(|end| lookup(gifs, &after[..end]).map(|gif| (gif, end)));
      match found {
         Some((gif, end)) => {
            out.push_str(&rest[..start]);
            if out
               .chars()
               .next_back()
               .is_some_and(|char| !char.is_whitespace())
            {
               out.push(' ');
            }
            out.push_str(&gif.url);
            rest = &after[end + 1..];
            if rest
               .chars()
               .next()
               .is_some_and(|char| !char.is_whitespace())
            {
               out.push(' ');
            }
         },
         None => {
            out.push_str(&rest[..=start]);
            rest = after;
         },
      }
   }
   out.push_str(rest);
   out
}

fn replacing() -> bool {
   matches!(
      settings::get(SEND_KEY),
      settings::Value::Switch(true) | settings::Value::None
   )
}

/// Opens the naming page for `gif`, or the renaming page when it already has a
/// name.
fn name_or_rename(gif: Gif) {
   let saved = SAVED.with_borrow(|s| s.gifs.iter().find(|saved| saved.url == gif.url).cloned());
   if open_naming(
      saved.clone().unwrap_or(gif),
      saved.map(|saved| saved.name),
      None,
   )
   .is_none()
   {
      toast("Could not open the naming page");
   }
}

struct GifNames;

// Replacing a name may introduce a Tenor or other off-Discord URL into outgoing
// text.
#[sunbird_sdk::plugin(
   grants: [messages, http],
   description: "Names your GIFs so :name: in a message sends them, with a library of every name",
   version: "1.0.1",
   author: "vimjoyer",
)]
impl Plugin for GifNames {
   async fn init() -> Result<(), String> {
      let raw = storage::get(STORED);
      let gifs = match raw.as_deref() {
         None => Vec::new(),
         Some(raw) => {
            decode(raw).ok_or("Cannot read the complete GIF library. Saved data was preserved")?
         },
      };
      offer(&gifs);
      SAVED.set(Saved { raw, gifs });
      settings::define(&[
         Spec {
            key:         SEND_KEY.to_owned(),
            title:       "Send GIFs by name".to_owned(),
            description: Some("Turns :name: in a message into the GIF named so".to_owned()),
            kind:        Kind::Switch(SwitchSpec {
               default: true,
               holds:   None,
            }),
         },
         Spec {
            key:         OPEN_KEY.to_owned(),
            title:       "GIF library".to_owned(),
            description: Some(
               "Saved on this device and shared by its signed-in accounts".to_owned(),
            ),
            kind:        Kind::Button(Some(Icon::Mana("Gif".to_owned()))),
         },
      ]);
      let row = Choice {
         label:  "Name This GIF".to_owned(),
         icon:   Some(Icon::Mana("Gif".to_owned())),
         danger: false,
      };
      let picker = add_gif_action(Hook::Naming.into(), &row).ok();
      let name = add_message_action(Hook::Naming.into(), &MessageAction {
         row,
         priority: 0,
         conditional: true,
         children: Vec::new(),
      })
      .ok();
      let send = hook_send(Hook::Sending.into());
      let command = |tag: Hook, name: &str, description: &str, parameters: &[Parameter]| {
         declare(tag.into(), name, description, None, parameters)
            .inspect_err(|err| {
               sunbird::plugin::log::write(
                  sunbird::plugin::log::Level::Warn,
                  &format!("/{name} is unavailable ({err:?})"),
               );
            })
            .ok()
      };
      let gif = command(
         Hook::GifCommand,
         "namedgif",
         "Sends one of your named GIFs",
         &[Parameter {
            name:        "name".to_owned(),
            description: "The GIF's name".to_owned(),
            kind:        ParameterKind::Text,
            required:    true,
         }],
      );
      if let Some(gif) = &gif
         && let Err(err) = gif.suggest("name")
      {
         sunbird::plugin::log::write(
            sunbird::plugin::log::Level::Warn,
            &format!("/namedgif suggests no names ({err})"),
         );
      }
      let gifs = command(Hook::LibraryCommand, "gifs", "Opens your named GIFs", &[]);
      HELD.with_borrow_mut(|held| {
         held._name = name;
         held._picker = picker;
         held._send = Some(send);
         held._gif = gif;
         held._gifs = gifs;
      });
      Ok(())
   }

   async fn setting_pressed(key: String) {
      if key == OPEN_KEY && open_library("").is_none() {
         toast("Could not open the GIF library");
      }
   }

   fn action_visible(_tag: u32, message: &Message) -> bool {
      gif_of(message).is_some()
   }

   async fn message_action(_tag: u32, _child: Option<u32>, message: &Message) {
      let Some(gif) = gif_of(message) else {
         toast("No GIF in this message");
         return;
      };
      name_or_rename(gif);
   }

   async fn gif_action(_tag: u32, gif: PickedGif) {
      name_or_rename(Gif {
         name:    suggest(&gif.url),
         preview: gif
            .src
            .or_else(|| linked_gif(&gif.url).then(|| gif.url.clone()))
            .unwrap_or_default(),
         url:     gif.url,
         width:   gif.width,
         height:  gif.height,
      });
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      let (naming, library) = HELD.with_borrow(|held| {
         (
            held.naming.as_ref().map(|n| n.tag),
            held.library.as_ref().map(|l| l.tag),
         )
      });
      match (tag, event) {
         (_, Event::Input(text)) if naming.is_some_and(|base| tag == base + 1) => {
            HELD.with_borrow_mut(|held| {
               if let Some(naming) = held.naming.as_mut() {
                  let shown = clean(&text).unwrap_or_default();
                  set_hint(&naming.hint, &usage(&shown), TextStyle::Muted);
                  naming.draft = text;
               }
            });
         },
         (_, Event::Submit(text)) if naming.is_some_and(|base| tag == base + 1) => {
            HELD.with_borrow_mut(|held| {
               if let Some(naming) = held.naming.as_mut() {
                  naming.draft = text;
               }
            });
            save_naming();
         },
         (_, Event::Press) if naming.is_some_and(|base| tag == base + 2) => save_naming(),
         (_, Event::Dismissed) if Some(tag) == naming => finish_naming(),
         (_, Event::Dismissed) if Some(tag) == library => {
            HELD.with_borrow_mut(|held| held.library = None)
         },
         (_, Event::Input(text)) if library.is_some_and(|base| tag == base + 1) => {
            HELD.with_borrow_mut(|held| {
               if let Some(library) = held.library.as_mut() {
                  library.search = text;
               }
            });
            redraw_library();
         },
         (tag, Event::Press) => row_pressed(tag),
         _ => {},
      }
   }

   async fn command(tag: u32, args: String, _place: Place) -> Outcome {
      if Hook::try_from(tag) == Ok(Hook::LibraryCommand) {
         if open_library("").is_none() {
            return Outcome::Reply("Could not open the GIF library".to_owned());
         }
         return Outcome::None;
      }
      let name = args.trim().trim_matches(':');
      if name.is_empty() {
         return Outcome::Reply("Name a GIF, like /namedgif jolly. /gifs lists them".to_owned());
      }
      match find(name) {
         Some(gif) => Outcome::Send(gif.url),
         None => Outcome::Reply(format!("No GIF named :{name}:. /gifs lists yours")),
      }
   }

   /// Saved names for `/namedgif`, those starting with what was typed first.
   async fn suggestions(
      _tag: u32,
      _parameter: String,
      typed: String,
      _arguments: Vec<Argument>,
      _place: Place,
   ) -> Vec<Suggestion> {
      let typed = typed.trim().trim_matches(':').to_lowercase();
      SAVED.with_borrow(|saved| {
         let (starting, containing) = saved
            .gifs
            .iter()
            .filter(|gif| gif.name.contains(&typed))
            .partition::<Vec<_>, _>(|gif| gif.name.starts_with(&typed));
         starting
            .into_iter()
            .chain(containing)
            .take(25)
            .map(|gif| {
               Suggestion {
                  label: format!(":{}:", gif.name),
                  value: gif.name.clone(),
               }
            })
            .collect()
      })
   }

   fn send(_tag: u32, text: String, _place: Place) -> Verdict {
      if !replacing() || !text.contains(':') {
         return Verdict::Keep;
      }
      let replaced = SAVED.with_borrow(|saved| replace_names(&text, &saved.gifs));
      if replaced == text {
         Verdict::Keep
      } else {
         Verdict::Replace(replaced)
      }
   }
}
