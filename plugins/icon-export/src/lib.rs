use sunbird::plugin::{
   commands::{
      Choice as OptionChoice,
      ChoiceValue,
      Command,
      CommandOption,
      CommandShape,
      Invocation,
      OptionKind,
      OptionValue,
      Outcome,
      declare_command,
   },
   discord::get,
   json::Value,
   types::Place,
   ui::copy,
};

const CDN: &str = "https://cdn.discordapp.com";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
   Markdown,
   Json,
   Urls,
}

#[derive(sunbird_sdk::ToJson)]
struct Item {
   kind: String,
   id:   String,
   name: String,
   url:  String,
}

fn choice(name: &str) -> OptionChoice {
   OptionChoice {
      name:  name.to_owned(),
      value: ChoiceValue::Text(name.to_lowercase()),
   }
}

fn shape() -> CommandShape {
   CommandShape::Options(vec![CommandOption {
      name: "format".to_owned(),
      description: "How the list is written".to_owned(),
      kind: OptionKind::Text,
      required: false,
      choices: vec![choice("Markdown"), choice("Json"), choice("Urls")],
      ..Default::default()
   }])
}

fn format_of(invocation: &Invocation) -> Format {
   let chosen = invocation.arguments.iter().find_map(|argument| {
      match (&argument.value, argument.name.as_str()) {
         (OptionValue::Text(text), "format") => Some(text.as_str()),
         _ => None,
      }
   });
   match chosen {
      Some("json") => Format::Json,
      Some("urls") => Format::Urls,
      _ => Format::Markdown,
   }
}

async fn list(path: String) -> Option<Vec<Value>> {
   let response = get(path).await.ok()?;
   if !(200..300).contains(&response.status) {
      return None;
   }
   Some(Value::parse(&response.body)?.items())
}

fn text(value: &Value, key: &str) -> Option<String> {
   value.get(key)?.text()
}

fn emoji(value: &Value) -> Option<Item> {
   let id = text(value, "id")?;
   let animated = value.get("animated").and_then(|flag| flag.boolean()) == Some(true);
   Some(Item {
      kind: "emoji".to_owned(),
      url:  format!("{CDN}/emojis/{id}.{}", if animated { "gif" } else { "png" }),
      name: text(value, "name")?,
      id,
   })
}

fn sticker(value: &Value) -> Option<Item> {
   let id = text(value, "id")?;
   let extension = match value.get("format_type")?.unsigned()? {
      3 => "json",
      4 => "gif",
      _ => "png",
   };
   Some(Item {
      kind: "sticker".to_owned(),
      url:  format!("{CDN}/stickers/{id}.{extension}"),
      name: text(value, "name")?,
      id,
   })
}

fn cell(value: &str) -> String {
   value.replace('|', "\\|")
}

fn render(items: &[Item], format: Format) -> String {
   match format {
      Format::Urls => {
         items
            .iter()
            .map(|item| item.url.as_str())
            .collect::<Vec<_>>()
            .join("\n")
      },
      Format::Json => items.to_json(),
      Format::Markdown => {
         let mut lines = vec![
            "| Preview | Type | Name | ID | URL |".to_owned(),
            "|---|---|---|---|---|".to_owned(),
         ];
         for item in items {
            let preview = if item.url.ends_with(".json") {
               String::new()
            } else {
               format!("![]({}?size=48)", item.url)
            };
            lines.push(format!(
               "| {preview} | {} | {} | {} | {} |",
               item.kind,
               cell(&item.name),
               item.id,
               item.url
            ));
         }
         lines.join("\n")
      },
   }
}

struct IconExport;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [discord_read],
   description: "Adds /icons to copy a list of this server's emojis and stickers as Markdown, JSON or links",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for IconExport {
   async fn init() -> Result<(), String> {
      let command = declare_command(
         0,
         "icons",
         "Copy this server's emojis and stickers",
         None,
         &shape(),
      )
      .map_err(|err| format!("no /icons command: {err:?}"))?;
      HELD.set(Some(command));
      Ok(())
   }

   async fn invoked(_tag: u32, invocation: Invocation, place: Place) -> Outcome {
      let Some(guild) = place.guild else {
         return Outcome::Reply("Open a server first.".to_owned());
      };
      let (Some(emojis), Some(stickers)) = (
         list(format!("/guilds/{guild}/emojis")).await,
         list(format!("/guilds/{guild}/stickers")).await,
      ) else {
         return Outcome::Reply("Couldn't load this server's icons.".to_owned());
      };
      let emojis = emojis.iter().filter_map(emoji).collect::<Vec<_>>();
      let stickers = stickers.iter().filter_map(sticker).collect::<Vec<_>>();
      if emojis.is_empty() && stickers.is_empty() {
         return Outcome::Reply("This server has no emojis or stickers.".to_owned());
      }
      let summary = format!(
         "Copied {} emojis and {} stickers.",
         emojis.len(),
         stickers.len()
      );
      let items = emojis.into_iter().chain(stickers).collect::<Vec<_>>();
      copy(&render(&items, format_of(&invocation)));
      Outcome::Reply(summary)
   }
}

thread_local! {
   static HELD: std::cell::Cell<Option<Command>> = const { std::cell::Cell::new(None) };
}
