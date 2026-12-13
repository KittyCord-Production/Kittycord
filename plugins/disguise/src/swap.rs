#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cover {
   pub id: String,
   pub username: String,
   pub global: String,
   pub avatar: String,
   pub banner: String,
   pub nick: String,
   pub skin: Vec<(&'static str, String)>,
}

pub const BLANK_FIELDS: [&str; 9] = [
   "banner",
   "accent_color",
   "theme_colors",
   "avatar_decoration_data",
   "collectibles",
   "display_name_styles",
   "primary_guild",
   "profile_effect",
   "nameplate",
];

#[cfg(test)]
pub fn blank_skin() -> Vec<(&'static str, String)> {
   BLANK_FIELDS
      .iter()
      .map(|field| (*field, "null".to_owned()))
      .collect()
}

pub fn json_text(text: &str) -> String {
   let mut out = String::with_capacity(text.len() + 2);
   out.push('"');
   for ch in text.chars() {
      match ch {
         '"' => out.push_str("\\\""),
         '\\' => out.push_str("\\\\"),
         '\n' => out.push_str("\\n"),
         '\r' => out.push_str("\\r"),
         '\t' => out.push_str("\\t"),
         c if (c as u32) < 0x20 => {
            out.push_str(&format!("\\u{:04x}", c as u32));
         },
         c => out.push(c),
      }
   }
   out.push('"');
   out
}

fn swapped(key: &str, cover: &Cover) -> Option<String> {
   match key {
      "username" => Some(json_text(&cover.username)),
      "global_name" => Some(json_text(&cover.global)),
      "avatar" => Some(if cover.avatar.is_empty() {
         "null".to_owned()
      } else {
         json_text(&cover.avatar)
      }),
      "banner" => Some(if cover.banner.is_empty() {
         "null".to_owned()
      } else {
         json_text(&cover.banner)
      }),
      "discriminator" => Some(json_text("0")),
      "bot" => Some("false".to_owned()),
      "public_flags" => Some("0".to_owned()),
      _ => None,
   }
}

pub fn swap_user(user: &str, cover: &Cover) -> String {
   let mut parts: Vec<String> = Vec::new();
   let mut seen: Vec<String> = Vec::new();
   let mut quote = false;
   let mut escaped = false;
   let mut depth = 0_i32;
   let mut token = String::new();
   let mut key: Option<String> = None;
   let mut value = String::new();
   let chars: Vec<char> = user.chars().collect();
   for &ch in &chars {
      if quote {
         if escaped {
            escaped = false;
            token.push(ch);
            if key.is_some() {
               value.push(ch);
            }
         } else if ch == '\\' {
            escaped = true;
            token.push(ch);
            if key.is_some() {
               value.push(ch);
            }
         } else if ch == '"' {
            quote = false;
            token.push(ch);
            if key.is_some() {
               value.push(ch);
            }
         } else {
            token.push(ch);
            if key.is_some() {
               value.push(ch);
            }
         }
      } else if ch == '"' {
         quote = true;
         if key.is_none() {
            token.push(ch);
         } else {
            value.push(ch);
         }
      } else if ch == '{' || ch == '[' {
         let outer = depth == 0 && ch == '{';
         depth += 1;
         if !outer {
            token.push(ch);
            if key.is_some() {
               value.push(ch);
            }
         }
      } else if ch == '}' || ch == ']' {
         depth -= 1;
         if depth > 0 {
            token.push(ch);
            if key.is_some() {
               value.push(ch);
            }
         }
      } else if ch == ':' && depth == 1 && key.is_none() {
         let raw = token.trim();
         let name = raw
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or(raw)
            .to_owned();
         seen.push(name.clone());
         key = Some(name);
         token.clear();
         value.clear();
      } else if ch == ',' && depth == 1 {
         if let Some(name) = key.take() {
            match swapped(&name, cover) {
               Some(text) => parts.push(format!("\"{}\":{}", name, text)),
               None => {
                  let trimmed = value.trim();
                  if !trimmed.is_empty() {
                     parts.push(format!("\"{name}\":{trimmed}"));
                  }
               },
            }
         }
         token.clear();
         value.clear();
      } else {
         token.push(ch);
         if key.is_some() {
            value.push(ch);
         }
      }
   }
   if let Some(name) = key.take() {
      match swapped(&name, cover) {
         Some(text) => parts.push(format!("\"{}\":{}", name, text)),
         None => {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
               parts.push(format!("\"{name}\":{trimmed}"));
            }
         },
      }
   }
   for (field, text) in &cover.skin {
      if *field == "banner" && !cover.banner.is_empty() {
         continue;
      }
      if !seen.iter().any(|name| name == field) {
         parts.push(format!("\"{field}\":{text}"));
      }
   }
   for field in ["username", "global_name", "avatar", "banner"] {
      if !seen.iter().any(|name| name == field)
         && let Some(text) = swapped(field, cover)
      {
         parts.push(format!("\"{field}\":{text}"));
      }
   }
   format!("{{{}}}", parts.join(","))
}

#[cfg(test)]
mod tests {
   use super::{Cover, blank_skin, swap_user};

   fn cover() -> Cover {
      Cover {
         id: "222222222222222222".to_owned(),
         username: "covername".to_owned(),
         global: "Cover Name".to_owned(),
         avatar: "a".repeat(32),
         banner: "b".repeat(32),
         nick: String::new(),
         skin: blank_skin(),
      }
   }

   #[test]
   fn swaps_identity_fields_and_keeps_the_rest() {
      let user = "{\"id\":\"111111111111111111\",\"username\":\"real\",\"global_name\":\"Real\",\"avatar\":null,\"banner\":null,\"discriminator\":\"0\",\"bot\":true,\"public_flags\":64,\"extra\":{\"x\":\"a,b:c\"},\"collectibles\":{\"punctuation\":\"x,y\"}}";
      let text = swap_user(user, &cover());
      assert!(text.contains("\"id\":\"111111111111111111\""), "{text}");
      assert!(text.contains("\"username\":\"covername\""), "{text}");
      assert!(text.contains("\"global_name\":\"Cover Name\""), "{text}");
      assert!(
         text.contains("\"avatar\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\""),
         "{text}"
      );
      assert!(
         text.contains("\"banner\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\""),
         "{text}"
      );
      assert!(text.contains("\"bot\":false"), "{text}");
      assert!(text.contains("\"public_flags\":0"), "{text}");
      assert!(text.contains("\"extra\":{\"x\":\"a,b:c\"}"), "{text}");
      assert_eq!(text.matches("\"collectibles\"").count(), 1, "{text}");
      assert!(text.contains("\"accent_color\":null"), "{text}");
      assert!(text.contains("222222222222222222") == false, "{text}");
   }

   #[test]
   fn escapes_quotes_in_names() {
      let mut item = cover();
      item.global = "A \"quoted\" \\ name".to_owned();
      let text = swap_user("{\"id\":\"1\",\"username\":\"x\"}", &item);
      assert!(text.contains("A \\\"quoted\\\" \\\\ name"), "{text}");
      assert!(
         text.contains("\"banner\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\""),
         "{text}"
      );
   }

   #[test]
   fn keeps_escaped_value_text() {
      let text = swap_user(
         "{\"id\":\"1\",\"username\":\"x\",\"bio\":\"a\\\"b, c:d\"}",
         &cover(),
      );
      assert!(text.contains("\"bio\":\"a\\\"b, c:d\""), "{text}");
   }
}
