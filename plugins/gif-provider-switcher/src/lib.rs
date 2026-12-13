use std::cell::RefCell;

use exports::sunbird::plugin::{
   discord_write_handler,
   ui_handler,
};
use sunbird::plugin::{
   discord::{
      Endpoint,
      Interceptor,
      Method,
      Pattern,
      Request,
      Response,
      Route,
   },
   discord_write::{
      intercept_requests,
      intercept_responses,
   },
   entities::Body,
   host::running_on,
   http::{
      Method as HttpMethod,
      Request as HttpRequest,
   },
   json::Value,
   log::{
      Level,
      write,
   },
   storage,
   types::{
      Place,
      Platform,
   },
   ui::{
      Button,
      ButtonStyle,
      Component,
      Mounted,
      Node,
      Toggle,
      mount,
   },
};
use sunbird_sdk::Slot;

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Choice)]
enum Provider {
   #[choice(value = "tenor", label = "Tenor")]
   Tenor,
   #[choice(value = "giphy", label = "Giphy")]
   Giphy,
   #[choice(value = "klipy", label = "Klipy (Discord's own)")]
   Klipy,
}

impl Provider {
   const ALL: [Self; 3] = [Self::Tenor, Self::Giphy, Self::Klipy];

   const fn name(self) -> &'static str {
      match self {
         Self::Tenor => "Tenor",
         Self::Giphy => "Giphy",
         Self::Klipy => "Klipy",
      }
   }

   fn current() -> Self {
      let picked = storage::get(PICKED);
      Self::ALL
         .into_iter()
         .find(|provider| picked.as_deref() == Some(&Self::stored(*provider)))
         .unwrap_or_else(|| Options::load().provider)
   }

   fn stored(self) -> String {
      format!("\"{}\"", self.name())
   }

   fn pick(self) {
      if let Err(err) = storage::set(PICKED, &self.stored()) {
         write(Level::Warn, &format!("gif provider: not saved: {err:?}"));
      }
      redraw(self);
   }
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "provider",
      title = "GIF provider",
      description = "Where the GIF picker searches. The picker's own dropdown changes it too",
      default = Provider::Tenor
   )]
   provider: Provider,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Gifs,
   Select,
   Menu,
   Tenor,
   Giphy,
   Klipy,
}

impl Hook {
   const fn row(provider: Provider) -> Self {
      match provider {
         Provider::Tenor => Self::Tenor,
         Provider::Giphy => Self::Giphy,
         Provider::Klipy => Self::Klipy,
      }
   }

   const fn provider(self) -> Option<Provider> {
      match self {
         Self::Tenor => Some(Provider::Tenor),
         Self::Giphy => Some(Provider::Giphy),
         Self::Klipy => Some(Provider::Klipy),
         Self::Gifs | Self::Select | Self::Menu => None,
      }
   }
}

#[derive(Clone, Copy)]
enum External {
   Tenor,
   Giphy,
}

impl External {
   const fn of(provider: Provider) -> Option<Self> {
      match provider {
         Provider::Tenor => Some(Self::Tenor),
         Provider::Giphy => Some(Self::Giphy),
         Provider::Klipy => None,
      }
   }
}

#[derive(sunbird_sdk::ToJson)]
struct Gif {
   id:      String,
   title:   String,
   url:     String,
   src:     String,
   gif_src: String,
   width:   u32,
   height:  u32,
   preview: String,
}

#[derive(sunbird_sdk::ToJson)]
struct Category {
   name: String,
   src:  String,
}

const TENOR_KEY: &str = "3Z0688EVWYKH";
const GIPHY_KEY: &str = "Gc7131jiJuvI7IdN0HZ1D7nh0ow5BU6g";
const PAGE: usize = 50;
const SEARCH_LIMIT: usize = 100;
const TRENDING_LIMIT: usize = 50;
const SUGGESTIONS: usize = 5;
const PICKED: &str = "picked";

struct Menu {
   _node:    Node,
   rows:     Vec<Node>,
   _mounted: Mounted,
}

thread_local! {
   static INTERCEPTORS: RefCell<Vec<Interceptor>> = const { RefCell::new(Vec::new()) };
   static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

fn menu_button() -> Component {
   Component::Button(Button {
      label:    "GIF provider".to_owned(),
      icon:     None,
      style:    ButtonStyle::Icon,
      active:   false,
      disabled: false,
   })
}

fn toggle(current: Provider, provider: Provider) -> Component {
   Component::Toggle(Toggle {
      label: provider.name().to_owned(),
      on:    current == provider,
   })
}

fn redraw(current: Provider) {
   MENU.with_borrow(|menu| {
      if let Some(menu) = menu {
         for (row, provider) in menu.rows.iter().zip(Provider::ALL) {
            let _ = row.update(&toggle(current, provider));
         }
      }
   });
}

struct Query {
   q:      String,
   limit:  Option<usize>,
   format: String,
   locale: String,
}

impl Query {
   fn of(request: &Request) -> Self {
      let get = |key: &str| {
         request
            .query
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
      };
      Self {
         q:      get("q").unwrap_or_default(),
         limit:  get("limit").and_then(|limit| limit.parse().ok()),
         format: get("media_format").unwrap_or_else(|| "mp4".to_owned()),
         locale: get("locale").unwrap_or_else(|| "en-US".to_owned()),
      }
   }
}

enum Kind {
   Search,
   Suggest,
   Trending,
   TrendingGifs,
}

impl Kind {
   fn of(path: &str) -> Option<Self> {
      let path = path.split('?').next().unwrap_or(path);
      match path.trim_end_matches('/') {
         "/gifs/search" => Some(Self::Search),
         "/gifs/suggest" => Some(Self::Suggest),
         "/gifs/trending" => Some(Self::Trending),
         "/gifs/trending-gifs" => Some(Self::TrendingGifs),
         _ => None,
      }
   }
}

fn encode(text: &str) -> String {
   const HEX: &[u8; 16] = b"0123456789ABCDEF";
   let mut out = String::with_capacity(text.len());
   for byte in text.bytes() {
      if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
         out.push(char::from(byte));
      } else {
         out.push('%');
         out.push(char::from(HEX[usize::from(byte >> 4)]));
         out.push(char::from(HEX[usize::from(byte & 15)]));
      }
   }
   out
}

async fn fetch(url: String) -> Result<Value, String> {
   let response = sunbird::plugin::http::fetch(HttpRequest {
      method: HttpMethod::Get,
      url,
      headers: vec![],
      body: None,
   })
   .await
   .map_err(|err| format!("{err:?}"))?;
   if !(200..300).contains(&response.status) {
      return Err(format!("status {}", response.status));
   }
   let text = String::from_utf8(response.body).map_err(|err| err.to_string())?;
   Value::parse(&text).ok_or_else(|| "unparseable body".to_owned())
}

fn walk(value: &Value, path: &[&str]) -> Option<Value> {
   let (first, rest) = path.split_first()?;
   let mut at = value.get(first)?;
   for key in rest {
      at = at.get(key)?;
   }
   Some(at)
}

fn text(value: &Value, path: &[&str]) -> Option<String> {
   walk(value, path)?.text().filter(|text| !text.is_empty())
}

fn dimension(value: Option<Value>) -> u32 {
   value
      .and_then(|value| value.unsigned().or_else(|| value.text()?.parse().ok()))
      .and_then(|value| u32::try_from(value).ok())
      .unwrap_or(0)
}

fn push_unique(gifs: &mut Vec<Gif>, page: Vec<Gif>) -> usize {
   let before = gifs.len();
   for gif in page {
      if !gifs.iter().any(|seen| seen.id == gif.id) {
         gifs.push(gif);
      }
   }
   gifs.len() - before
}

mod tenor {
   use super::{
      Category,
      Gif,
      PAGE,
      Query,
      SUGGESTIONS,
      TENOR_KEY,
      Value,
      dimension,
      encode,
      fetch,
      push_unique,
      text,
   };

   fn url(path: &str, query: &Query, params: &str) -> String {
      let locale = query.locale.replace('-', "_").to_ascii_lowercase();
      format!(
         "https://api.tenor.com/v1{path}?key={TENOR_KEY}&locale={}{params}",
         encode(&locale)
      )
   }

   fn gif(item: &Value, format: &str) -> Option<Gif> {
      let media = item.get("media")?.items().into_iter().next()?;
      let gif = media.get("gif")?;
      let family = if format.contains("webp") {
         ["webp", "tinygif", "gif"]
      } else if format.contains("gif") {
         ["tinygif", "gif", "webp"]
      } else {
         ["tinymp4", "mp4", "tinygif"]
      };
      let chosen = std::iter::once(format)
         .chain(family)
         .into_iter()
         .find_map(|name| {
            media
               .get(name)
               .filter(|entry| text(entry, &["url"]).is_some())
         })?;
      let dims = chosen
         .get("dims")
         .map(|dims| dims.items())
         .unwrap_or_default();
      let mut dims = dims.into_iter();
      Some(Gif {
         id:      text(item, &["id"])?,
         title:   text(item, &["title"])
            .or_else(|| text(item, &["h1_title"]))
            .unwrap_or_default(),
         url:     text(item, &["itemurl"]).unwrap_or_default(),
         src:     text(&chosen, &["url"])?,
         gif_src: text(&gif, &["url"])?,
         width:   dimension(dims.next()),
         height:  dimension(dims.next()),
         preview: text(&chosen, &["preview"]).unwrap_or_default(),
      })
   }

   async fn pages(path: &str, query: &Query, base: &str, limit: usize) -> Result<Vec<Gif>, String> {
      let mut gifs = Vec::new();
      let mut pos = String::new();
      while gifs.len() < limit {
         let size = (limit - gifs.len()).min(PAGE);
         let mut params = format!("{base}&limit={size}");
         if !pos.is_empty() {
            params.push_str("&pos=");
            params.push_str(&encode(&pos));
         }
         let body = fetch(url(path, query, &params)).await?;
         let page = body
            .get("results")
            .map(|results| results.items())
            .unwrap_or_default()
            .iter()
            .filter_map(|item| gif(item, &query.format))
            .collect::<Vec<_>>();
         if page.is_empty() || push_unique(&mut gifs, page) == 0 {
            break;
         }
         let next = text(&body, &["next"]).unwrap_or_default();
         if next.is_empty() || next == "0" || next == pos {
            break;
         }
         pos = next;
      }
      gifs.truncate(limit);
      Ok(gifs)
   }

   pub async fn search(query: &Query, limit: usize) -> Result<Vec<Gif>, String> {
      pages("/search", query, &format!("&q={}", encode(&query.q)), limit).await
   }

   pub async fn trending(query: &Query, limit: usize) -> Result<Vec<Gif>, String> {
      pages("/trending", query, "", limit).await
   }

   pub async fn suggest(query: &Query) -> Result<Vec<String>, String> {
      let params = format!("&q={}&limit={SUGGESTIONS}", encode(&query.q));
      let body = fetch(url("/search_suggestions", query, &params)).await?;
      Ok(body
         .get("results")
         .map(|results| results.items())
         .unwrap_or_default()
         .iter()
         .filter_map(Value::text)
         .collect())
   }

   pub async fn categories(query: &Query) -> Result<Vec<Category>, String> {
      let body = fetch(url("/categories", query, "&type=featured")).await?;
      Ok(body
         .get("tags")
         .map(|tags| tags.items())
         .unwrap_or_default()
         .iter()
         .filter_map(|tag| {
            Some(Category {
               name: text(tag, &["searchterm"])?,
               src:  text(tag, &["image"])?,
            })
         })
         .collect())
   }
}

mod giphy {
   use super::{
      Category,
      GIPHY_KEY,
      Gif,
      PAGE,
      Query,
      SUGGESTIONS,
      Value,
      dimension,
      encode,
      fetch,
      push_unique,
      text,
      walk,
   };

   fn url(path: &str, query: &Query, params: &str) -> String {
      let locale = query.locale.as_str();
      let lang = if matches!(locale, "zh-CN" | "zh-TW") {
         locale
      } else {
         locale.split('-').next().unwrap_or("en")
      };
      format!(
         "https://api.giphy.com/v1{path}?api_key={GIPHY_KEY}&lang={}{params}",
         encode(lang)
      )
   }

   fn gif(item: &Value, format: &str) -> Option<Gif> {
      let original = text(item, &["images", "original", "url"])?;
      let sized = walk(item, &["images", "fixed_height"])?;
      let key = if format.contains("webp") {
         "webp"
      } else if format.contains("gif") {
         "url"
      } else {
         "mp4"
      };
      let src = text(&sized, &[key]).or_else(|| text(&sized, &["url"]))?;
      Some(Gif {
         id: text(item, &["id"])?,
         title: text(item, &["title"]).unwrap_or_default(),
         url: text(item, &["url"]).unwrap_or_default(),
         src,
         gif_src: original.clone(),
         width: dimension(sized.get("width")),
         height: dimension(sized.get("height")),
         preview: text(item, &["images", "fixed_height_still", "url"]).unwrap_or(original),
      })
   }

   async fn pages(path: &str, query: &Query, base: &str, limit: usize) -> Result<Vec<Gif>, String> {
      let mut gifs = Vec::new();
      let mut offset = 0;
      while gifs.len() < limit {
         let size = (limit - gifs.len()).min(PAGE);
         let params = format!("{base}&limit={size}&offset={offset}");
         let body = fetch(url(path, query, &params)).await?;
         let items = body
            .get("data")
            .map(|data| data.items())
            .unwrap_or_default();
         offset += items.len();
         let page = items
            .iter()
            .filter_map(|item| gif(item, &query.format))
            .collect::<Vec<_>>();
         if page.is_empty() || push_unique(&mut gifs, page) == 0 {
            break;
         }
      }
      gifs.truncate(limit);
      Ok(gifs)
   }

   pub async fn search(query: &Query, limit: usize) -> Result<Vec<Gif>, String> {
      pages(
         "/gifs/search",
         query,
         &format!("&q={}", encode(&query.q)),
         limit,
      )
      .await
   }

   pub async fn trending(query: &Query, limit: usize) -> Result<Vec<Gif>, String> {
      pages("/gifs/trending", query, "", limit).await
   }

   pub async fn suggest(query: &Query) -> Result<Vec<String>, String> {
      let params = format!("&q={}&limit={SUGGESTIONS}", encode(&query.q));
      let body = fetch(url("/gifs/search/tags", query, &params)).await?;
      Ok(body
         .get("data")
         .map(|data| data.items())
         .unwrap_or_default()
         .iter()
         .filter_map(|tag| text(tag, &["name"]))
         .collect())
   }

   pub async fn categories(query: &Query) -> Result<Vec<Category>, String> {
      let body = fetch(url("/gifs/categories", query, "")).await?;
      Ok(body
         .get("data")
         .map(|data| data.items())
         .unwrap_or_default()
         .iter()
         .filter_map(|category| {
            Some(Category {
               name: text(category, &["name"])?,
               src:  text(category, &["gif", "images", "fixed_height", "url"])?,
            })
         })
         .collect())
   }
}

fn values<T: ToJson>(items: &[T]) -> Vec<Value> {
   items
      .iter()
      .filter_map(|item| Value::parse(&item.to_json()))
      .collect()
}

async fn gifs(
   provider: External,
   search: bool,
   query: &Query,
   limit: usize,
) -> Result<Vec<Gif>, String> {
   match (provider, search) {
      (External::Tenor, true) => tenor::search(query, limit).await,
      (External::Tenor, false) => tenor::trending(query, limit).await,
      (External::Giphy, true) => giphy::search(query, limit).await,
      (External::Giphy, false) => giphy::trending(query, limit).await,
   }
}

async fn trending(provider: External, query: &Query) -> Result<String, String> {
   let categories = match provider {
      External::Tenor => tenor::categories(query).await?,
      External::Giphy => giphy::categories(query).await?,
   };
   let preview = gifs(provider, false, query, 1).await.unwrap_or_default();
   Ok(format!(
      r#"{{"categories":{},"gifs":{}}}"#,
      values(&categories).to_json(),
      values(&preview).to_json()
   ))
}

async fn replace(provider: External, kind: Kind, query: &Query) -> Result<String, String> {
   Ok(match kind {
      Kind::Search => {
         let limit = query.limit.unwrap_or(SEARCH_LIMIT).min(SEARCH_LIMIT);
         values(&gifs(provider, true, query, limit).await?).to_json()
      },
      Kind::TrendingGifs => {
         let limit = query.limit.unwrap_or(TRENDING_LIMIT).min(SEARCH_LIMIT);
         values(&gifs(provider, false, query, limit).await?).to_json()
      },
      Kind::Suggest => {
         match provider {
            External::Tenor => tenor::suggest(query).await?,
            External::Giphy => giphy::suggest(query).await?,
         }
         .to_json()
      },
      Kind::Trending => trending(provider, query).await?,
   })
}

struct GifProviderSwitcher;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [discord_write, http],
   description: "Searches GIFs on Tenor, Giphy, or Klipy",
   version: "0.4.0",
   author: "Kittycord",
   tags: Hook,
)]
impl Plugin for GifProviderSwitcher {
   async fn init() -> Result<(), String> {
      let gifs = intercept_responses(Hook::Gifs.into(), &Route {
         method:   Some(Method::Get),
         endpoint: Endpoint::Path(Pattern {
            prefix: "/gifs/".to_owned(),
            suffix: None,
         }),
      });
      let select = intercept_requests(Hook::Select.into(), &Route {
         method:   Some(Method::Post),
         endpoint: Endpoint::Path(Pattern {
            prefix: "/gifs/select".to_owned(),
            suffix: None,
         }),
      });
      INTERCEPTORS.set(vec![gifs, select]);

      if matches!(
         running_on(),
         Platform::Windows | Platform::Linux | Platform::Macos
      ) {
         let current = Provider::current();
         let node = Node::create(Hook::Menu.into(), &menu_button())?;
         let mut rows = Vec::new();
         for provider in Provider::ALL {
            let row = Node::create(Hook::row(provider).into(), &toggle(current, provider))?;
            node.insert(&row, None);
            rows.push(row);
         }
         match mount(Slot::GifPicker.name(), &node) {
            Ok(mounted) => {
               MENU.set(Some(Menu {
                  _node: node,
                  rows,
                  _mounted: mounted,
               }));
            },
            Err(err) => write(Level::Warn, &format!("no provider menu: {}", err.name())),
         }
      }
      Ok(())
   }

   fn discord_request(
      _tag: Hook,
      _request: Request,
      _body: &Body,
   ) -> discord_write_handler::RequestVerdict {
      if Provider::current() == Provider::Klipy {
         discord_write_handler::RequestVerdict::Keep
      } else {
         discord_write_handler::RequestVerdict::Drop
      }
   }

   async fn discord_rewrite_response(
      _tag: Hook,
      request: Request,
      _status: u16,
      _body: &Body,
   ) -> Option<Response> {
      let provider = External::of(Provider::current())?;
      let kind = Kind::of(&request.path)?;
      let query = Query::of(&request);
      match replace(provider, kind, &query).await {
         Ok(body) => Some(Response { status: 200, body }),
         Err(err) => {
            write(Level::Warn, &format!("gif provider: {err}"));
            None
         },
      }
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      options.provider.pick();
   }

   async fn ui_event(tag: Hook, event: ui_handler::Event, _place: Place) {
      if let (Some(provider), ui_handler::Event::Toggled(true)) = (tag.provider(), event) {
         provider.pick();
      }
   }
}
