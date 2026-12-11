use std::{
   cell::RefCell,
   collections::HashMap,
};

use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   http::{
      Method as HttpMethod,
      Request as HttpRequest,
      fetch,
   },
   log::{
      Level,
      write,
   },
   ui::{
      Action,
      Choice as UiChoice,
      Decorator,
      MessageAction,
      Piece,
      Rendered,
      add_message_action,
      decorate,
   },
};
use sunbird_sdk::{
   Decoration,
   Event,
};

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum Service {
   #[choice(value = "google", label = "Google Translate")]
   Google,
   #[choice(value = "kagi", label = "Kagi, standard quality")]
   Kagi,
   #[choice(
      value = "kagi-best",
      label = "Kagi, best quality (about 10x the usage)"
   )]
   KagiBest,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "channels",
      title = "Channels",
      description = "Channel IDs to translate, separated by commas",
      default = ""
   )]
   channels:   String,
   #[setting(
      key = "target",
      title = "Target language",
      description = "Language code to translate into, like en or de",
      default = "en"
   )]
   target:     String,
   #[setting(key = "service", title = "Service", default = Service::Google)]
   service:    Service,
   #[setting(
      key = "kagiToken",
      title = "Kagi session token",
      description = "The token from the Session Link in kagi.com/settings/user_details",
      default = "",
      secret
   )]
   kagi_token: String,
}

const GOOGLE_KEY: &str = "AIzaSyDLEeFI5OtFBwYBIoK_jj5m32rZK5CkCXA";
const MAX_NOTES: usize = 512;

#[derive(sunbird_sdk::FromJson)]
struct SupportedLanguages {
   #[json(rename = "sourceLanguages", default)]
   source_languages: Vec<SourceLanguage>,
}

#[derive(sunbird_sdk::FromJson)]
struct SourceLanguage {
   language: String,
   name:     String,
}

#[derive(sunbird_sdk::FromJson)]
struct GoogleResponse {
   translation:     String,
   #[json(rename = "sourceLanguage")]
   source_language: String,
}

#[derive(sunbird_sdk::FromJson)]
struct KagiResponse {
   translation:       String,
   #[json(rename = "detected_language")]
   detected_language: Option<KagiLanguage>,
}

#[derive(sunbird_sdk::FromJson)]
struct KagiLanguage {
   iso:   String,
   label: String,
}

#[derive(sunbird_sdk::ToJson)]
struct KagiBody {
   text:            String,
   #[json(rename = "source_lang")]
   source_lang:     String,
   #[json(rename = "target_lang")]
   target_lang:     String,
   #[json(rename = "skip_definition")]
   skip_definition: bool,
   model:           String,
}

struct Translation {
   text:  String,
   from:  String,
   label: String,
}

thread_local! {
   static NOTES: RefCell<Vec<(u64, String)>> = const { RefCell::new(Vec::new()) };
   static LANGUAGE_NAMES: RefCell<Option<HashMap<String, String>>> = const { RefCell::new(None) };
   static DECORATOR: RefCell<Option<Decorator>> = const { RefCell::new(None) };
   static HOOKS: RefCell<Option<Subscription>> = const { RefCell::new(None) };
   static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

fn base_language(code: &str) -> String {
   code.split('-').next().unwrap_or(code).to_ascii_lowercase()
}

async fn language_names() -> HashMap<String, String> {
   if let Some(map) = LANGUAGE_NAMES.with_borrow(|map| map.clone()) {
      return map;
   }
   let response = fetch(HttpRequest {
      method:  HttpMethod::Get,
      url:     format!("https://translate-pa.googleapis.com/v1/supportedLanguages?client=gtx&display_language=en&key={GOOGLE_KEY}"),
      headers: vec![],
      body:    None,
   })
   .await;
   let Ok(response) = response else {
      return HashMap::new();
   };
   let body = String::from_utf8_lossy(&response.body);
   let Some(parsed) = SupportedLanguages::parse(&body) else {
      return HashMap::new();
   };
   let map = parsed
      .source_languages
      .into_iter()
      .map(|entry| (entry.language, entry.name))
      .collect::<HashMap<_, _>>();
   LANGUAGE_NAMES.with_borrow_mut(|slot| *slot = Some(map.clone()));
   map
}

async fn language_name(code: &str) -> String {
   let map = language_names().await;
   map.get(code).cloned().unwrap_or_else(|| code.to_owned())
}

async fn google(text: &str, target: &str) -> Result<Translation, String> {
   let query = [
      ("params.client", "gtx"),
      ("dataTypes", "TRANSLATION"),
      ("key", GOOGLE_KEY),
      ("query.sourceLanguage", "auto"),
      ("query.targetLanguage", target),
      ("query.text", text),
   ]
   .iter()
   .map(|(name, value)| format!("{name}={}", url_encode(value)))
   .collect::<Vec<_>>()
   .join("&");
   let response = fetch(HttpRequest {
      method:  HttpMethod::Get,
      url:     format!("https://translate-pa.googleapis.com/v1/translate?{query}"),
      headers: vec![],
      body:    None,
   })
   .await?;
   if response.status != 200 {
      return Err(format!("Google answered {}", response.status));
   }
   let body = String::from_utf8_lossy(&response.body);
   let Some(parsed) = GoogleResponse::parse(&body) else {
      return Err("Google answered something that is not JSON".to_owned());
   };
   let label = language_name(&parsed.source_language).await;
   Ok(Translation {
      text: parsed.translation,
      from: parsed.source_language,
      label,
   })
}

async fn kagi(token: &str, best: bool, text: &str, target: &str) -> Result<Translation, String> {
   let body = KagiBody {
      text:            text.to_owned(),
      source_lang:     "auto".to_owned(),
      target_lang:     target.to_owned(),
      skip_definition: true,
      model:           if best {
         "best".to_owned()
      } else {
         "standard".to_owned()
      },
   }
   .to_json();
   let response = fetch(HttpRequest {
      method:  HttpMethod::Post,
      url:     format!(
         "https://translate.kagi.com/api/translate?token={}",
         url_encode(token)
      ),
      headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
      body:    Some(body.into_bytes()),
   })
   .await?;
   match response.status {
      200 => {},
      429 => {
         write(Level::Warn, "Kagi quota exceeded, using Google");
         return google(text, target).await;
      },
      401 | 403 => return Err("Kagi rejected the session token".to_owned()),
      status => {
         let text = String::from_utf8_lossy(&response.body).into_owned();
         return Err(format!("Kagi answered {status}: {text}"));
      },
   }
   let body = String::from_utf8_lossy(&response.body);
   let Some(parsed) = KagiResponse::parse(&body) else {
      return Err("Kagi answered something that is not JSON".to_owned());
   };
   let detected = parsed.detected_language;
   Ok(Translation {
      text:  parsed.translation,
      from:  detected
         .as_ref()
         .map(|lang| lang.iso.clone())
         .unwrap_or_default(),
      label: detected.map(|lang| lang.label).unwrap_or_default(),
   })
}

async fn translate(
   text: &str,
   target: &str,
   service: Service,
   token: &str,
) -> Result<Translation, String> {
   match service {
      Service::Google => google(text, target).await,
      Service::Kagi => {
         if token.trim().is_empty() {
            write(
               Level::Warn,
               "Kagi is selected without a session token, using Google",
            );
            google(text, target).await
         } else {
            kagi(token.trim(), false, text, target).await
         }
      },
      Service::KagiBest => {
         if token.trim().is_empty() {
            write(
               Level::Warn,
               "Kagi is selected without a session token, using Google",
            );
            google(text, target).await
         } else {
            kagi(token.trim(), true, text, target).await
         }
      },
   }
}

fn url_encode(value: &str) -> String {
   let mut out = String::with_capacity(value.len());
   for byte in value.as_bytes() {
      match *byte {
         b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
            out.push(*byte as char)
         },
         _ => out.push_str(&format!("%{byte:02X}")),
      }
   }
   out
}

fn show_under(id: u64, text: String) {
   NOTES.with_borrow_mut(|notes| {
      notes.retain(|(key, _)| *key != id);
      notes.push((id, text));
      if notes.len() > MAX_NOTES {
         notes.remove(0);
      }
   });
   DECORATOR.with_borrow(|slot| {
      if let Some(decorator) = slot.as_ref() {
         decorator.invalidate(Some(id));
      }
   });
}

async fn translate_message(id: u64, content: &str, quiet: bool) {
   if content.trim().is_empty() {
      return;
   }
   let options = Options::load();
   let target = options.target.trim();
   let target = if target.is_empty() { "en" } else { target };
   let translation =
      match translate(content.trim(), target, options.service, &options.kagi_token).await {
         Ok(translation) => translation,
         Err(err) => {
            if !quiet {
               show_under(id, format!("Translation failed: {err}"));
            } else {
               write(Level::Warn, &format!("translating {id}: {err}"));
            }
            return;
         },
      };
   if base_language(&translation.from) == base_language(target)
      || translation.text.trim() == content.trim()
   {
      if !quiet {
         let name = language_name(&base_language(target)).await;
         show_under(id, format!("Already in {name}"));
      }
      return;
   }
   show_under(id, format!("{} ({})", translation.text, translation.label));
}

struct Translate;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [gateway, http],
   description: "Translates messages from the message menu, or every message in selected channels, using Kagi or Google",
   version: "0.3.1",
   author: "amaanq",
)]
impl Plugin for Translate {
   async fn init() -> Result<(), String> {
      let subscription = subscribe(0, Event::MessageCreate.name(), Filter {
         channel: None,
         guild:   None,
         author:  None,
      })?;
      let decorator = decorate(0, Decoration::MessageContent.name(), 0)?;
      let action = add_message_action(0, &MessageAction {
         row:         UiChoice {
            label:  "Translate".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: true,
         children:    vec![],
      })?;
      DECORATOR.set(Some(decorator));
      HOOKS.set(Some(subscription));
      ACTION.set(Some(action));
      Ok(())
   }

   async fn gateway_event(_tag: u32, payload: &Payload) {
      let Some(message) = payload.message() else {
         return;
      };
      let Some(id) = message.id() else {
         return;
      };
      let Some(channel) = message.channel() else {
         return;
      };
      let options = Options::load();
      let enabled = options
         .channels
         .split(',')
         .filter_map(|part| part.trim().parse::<u64>().ok())
         .any(|id| id == channel);
      if !enabled {
         return;
      }
      let content = message.content().unwrap_or_default();
      translate_message(id, &content, true).await;
   }

   fn action_visible(_tag: u32, message: &sunbird::plugin::entities::Message) -> bool {
      message
         .content()
         .is_some_and(|content| !content.trim().is_empty())
   }

   async fn message_action(
      _tag: u32,
      _child: Option<u32>,
      message: &sunbird::plugin::entities::Message,
   ) {
      let Some(id) = message.id() else {
         return;
      };
      let content = message.content().unwrap_or_default();
      translate_message(id, &content, false).await;
   }

   fn render(_tag: u32, id: u64) -> Option<Rendered> {
      NOTES.with_borrow(|notes| {
         notes.iter().find(|(key, _)| *key == id).map(|(_, text)| {
            Rendered {
               pieces: vec![Piece {
                  text:  text.clone(),
                  color: None,
                  icons: vec![],
               }],
               tint:   None,
            }
         })
      })
   }
}
