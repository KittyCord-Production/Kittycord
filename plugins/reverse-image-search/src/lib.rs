use std::cell::RefCell;

use sunbird::plugin::{
   entities::Message,
   http::open_url,
   log::{
      Level,
      write,
   },
   types::Icon,
   ui::{
      Choice,
      MessageAction,
      add_message_action,
      choose,
   },
};

const ENGINES: [(&str, &str); 6] = [
   ("Google Lens", "https://lens.google.com/uploadbyurl?url="),
   ("Yandex", "https://yandex.com/images/search?rpt=imageview&url="),
   ("Bing", "https://www.bing.com/images/search?view=detailv2&iss=sbi&q=imgurl:"),
   ("TinEye", "https://www.tineye.com/search?url="),
   ("SauceNAO", "https://saucenao.com/search.php?url="),
   ("IQDB", "https://iqdb.org/?url="),
];

struct Image {
   label: String,
   url:   String,
}

fn is_image_ext(filename: &str) -> bool {
   let lower = filename.to_ascii_lowercase();
   let Some(dot) = lower.rfind('.') else {
      return false;
   };
   let rest = &lower[dot + 1..];
   let rest = rest.split(['?', '#']).next().unwrap_or(rest);
   matches!(rest, "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "avif")
}

fn images(message: &Message) -> Vec<Image> {
   let mut found = Vec::new();
   for attachment in message.attachments() {
      let content_type = attachment.content_type().unwrap_or_default();
      let filename = attachment.filename().unwrap_or_default();
      if !content_type.starts_with("image/") && !is_image_ext(&filename) {
         continue;
      }
      let Some(url) = attachment.url() else {
         continue;
      };
      found.push(Image {
         label: filename,
         url,
      });
   }
   for embed in message.embeds() {
      let media = embed.image().or_else(|| embed.thumbnail());
      let Some(media) = media else {
         continue;
      };
      let Some(url) = media.url() else {
         continue;
      };
      let label = embed.title().unwrap_or_else(|| {
         url.rsplit('/').next().unwrap_or("Embed image").to_owned()
      });
      found.push(Image { label, url });
   }
   found
}

fn open(url: &str) {
   if let Err(err) = open_url(url) {
      write(Level::Warn, &format!("reverse-image-search: {err:?}"));
   }
}

async fn pick_image(list: &[Image]) -> Option<u32> {
   if list.len() < 2 {
      return Some(0);
   }
   let options = list
      .iter()
      .map(|image| Choice {
         label: image.label.clone(),
         icon:  None,
         danger: false,
      })
      .collect::<Vec<_>>();
   choose(Some("Which image?".to_owned()), None, options).await
}

async fn search(message: &Message, engine: usize) {
   let list = images(message);
   let Some(index) = pick_image(&list).await else {
      return;
   };
   let Some(image) = list.get(index as usize) else {
      return;
   };
   let (_, base) = ENGINES[engine];
   open(&format!("{base}{}", encode(&image.url)));
}

fn encode(url: &str) -> String {
   let mut out = String::with_capacity(url.len());
   for byte in url.bytes() {
      match byte {
         b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
         _ => out.push_str(&format!("%{byte:02X}")),
      }
   }
   out
}

thread_local! {
   static ACTION: RefCell<Option<sunbird::plugin::ui::Action>> = const { RefCell::new(None) };
}

struct ReverseImageSearch;

#[sunbird_sdk::plugin(
   grants: [http],
   description: "Searches the web for an image in a message, from the message menu",
   version: "1.0.0",
   author: "Lil Poop",
)]
impl Plugin for ReverseImageSearch {
   async fn init() -> Result<(), String> {
      let children = ENGINES
         .iter()
         .map(|(label, _)| Choice {
            label:  label.to_string(),
            icon:   None,
            danger: false,
         })
         .collect::<Vec<_>>();
      let action = MessageAction {
         row: Choice {
            label:  "Reverse image search".to_owned(),
            icon:   Some(Icon::Mana("MagnifyingGlass".to_owned())),
            danger: false,
         },
         priority:   0,
         conditional: true,
         children,
      };
      match add_message_action(0, &action) {
         Ok(handle) => ACTION.set(Some(handle)),
         Err(err) => write(Level::Info, &format!("reverse-image-search: no message action: {}", err.name())),
      }
      Ok(())
   }

   fn action_visible(_tag: u32, message: &Message) -> bool {
      !images(message).is_empty()
   }

   async fn message_action(_tag: u32, child: Option<u32>, message: &Message) {
      let engine = child.unwrap_or(0) as usize;
      if child.is_none() {
         let list = images(message);
         let Some(index) = pick_image(&list).await else {
            return;
         };
         let options = ENGINES
            .iter()
            .map(|(label, _)| Choice {
               label:  label.to_string(),
               icon:   None,
               danger: false,
            })
            .collect::<Vec<_>>();
         let Some(engine) = choose(Some("Search with".to_owned()), None, options).await else {
            return;
         };
         let Some(image) = list.get(index as usize) else {
            return;
         };
         let (_, base) = ENGINES[engine as usize];
         open(&format!("{base}{}", encode(&image.url)));
         return;
      }
      search(message, engine).await;
   }
}
