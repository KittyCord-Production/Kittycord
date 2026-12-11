//! Which `discord.endpoint` a request path is, and the ids in it.

use std::str::FromStr;

use crate::{
   discord::RequestFilter,
   remote::percent_decode,
   wasm::bindings::sunbird::plugin::discord::{
      Endpoint,
      Method,
      Request,
   },
};

/// The endpoints `endpoint.named` can name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Known {
   Messages,
   Message,
   Search,
   Pins,
   Attachments,
   Typing,
   Profile,
   Badges,
   Relationships,
   Reaction,
}

impl Known {
   const fn name(self) -> &'static str {
      match self {
         Self::Messages => "messages",
         Self::Message => "message",
         Self::Search => "search",
         Self::Pins => "pins",
         Self::Attachments => "attachments",
         Self::Typing => "typing",
         Self::Profile => "profile",
         Self::Badges => "badges",
         Self::Relationships => "relationships",
         Self::Reaction => "reaction",
      }
   }
}

impl FromStr for Known {
   type Err = ();

   fn from_str(name: &str) -> Result<Self, ()> {
      [
         Self::Messages,
         Self::Message,
         Self::Search,
         Self::Pins,
         Self::Attachments,
         Self::Typing,
         Self::Profile,
         Self::Badges,
         Self::Relationships,
         Self::Reaction,
      ]
      .into_iter()
      .find(|known| known.name() == name)
      .ok_or(())
   }
}

/// A request path taken apart.
#[derive(Default)]
struct Parts {
   endpoint: Option<Known>,
   channel:  Option<u64>,
   guild:    Option<u64>,
   message:  Option<u64>,
   user:     Option<u64>,
}

impl Parts {
   fn of(path: &str, me: Option<u64>) -> Self {
      let id = |text: &str| text.parse::<u64>().ok();
      let segments = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
      let (endpoint, mut parts) = match segments.as_slice() {
         ["channels", channel, "messages"] => (Known::Messages, Self::channel(id(channel))),
         ["channels", channel, "messages", "search"]
         | ["channels", channel, "messages", "search", "tabs"] => {
            (Known::Search, Self::channel(id(channel)))
         },
         ["channels", channel, "pins"] | ["channels", channel, "messages", "pins"] => {
            (Known::Pins, Self::channel(id(channel)))
         },
         ["channels", channel, "messages", message] => {
            (Known::Message, Self {
               message: id(message),
               ..Self::channel(id(channel))
            })
         },
         ["channels", channel, "messages", message, "reactions", _, "@me"] => {
            (Known::Reaction, Self {
               message: id(message),
               ..Self::channel(id(channel))
            })
         },
         ["channels", channel, "attachments"] => {
            (Known::Attachments, Self::channel(id(channel)))
         },
         ["channels", channel, "typing"] => (Known::Typing, Self::channel(id(channel))),
         ["guilds", guild, "messages", "search"]
         | ["guilds", guild, "messages", "search", "tabs"] => {
            (Known::Search, Self {
               guild: id(guild),
               ..Self::default()
            })
         },
         ["users", "@me", "messages", "search", "tabs"] => (Known::Search, Self::default()),
         ["users", user, "profile"] => (Known::Profile, Self::user(user, me)),
         ["users", user, "badges"] => (Known::Badges, Self::user(user, me)),
         ["users", "@me", "relationships"] => (Known::Relationships, Self::user("@me", me)),
         _ => return Self::default(),
      };
      parts.endpoint = Some(endpoint);
      parts
   }

   fn channel(channel: Option<u64>) -> Self {
      Self {
         channel,
         ..Self::default()
      }
   }

   fn user(user: &str, me: Option<u64>) -> Self {
      Self {
         user: if user == "@me" { me } else { user.parse().ok() },
         ..Self::default()
      }
   }
}

/// The request a hook sees for `method` on `path`.
#[must_use]
pub fn request(method: Method, path: &str) -> Request {
   let (bare, query) = path.split_once('?').unwrap_or((path, ""));
   let me = crate::state().and_then(|state| crate::store::current_user(&state.files_dir()));
   let parts = Parts::of(bare, me);
   Request {
      method,
      path: path.to_owned(),
      endpoint: parts.endpoint.map(|known| known.name().to_owned()),
      channel: parts.channel,
      guild: parts.guild,
      message: parts.message,
      user: parts.user,
      query: query
         .split('&')
         .filter(|pair| !pair.is_empty())
         .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(name), percent_decode(value))
         })
         .collect(),
   }
}

/// Whether `path` is `endpoint`.
#[must_use]
pub fn is(endpoint: &Endpoint, path: &str) -> bool {
   let bare = path.split(['?', '#']).next().unwrap_or(path);
   match endpoint {
      Endpoint::Path(pattern) => {
         bare.starts_with(&pattern.prefix)
            && pattern
               .suffix
               .as_deref()
               .is_none_or(|suffix| bare.ends_with(suffix))
      },
      Endpoint::Named(name) => {
         Parts::of(bare, None).endpoint.is_some_and(|parsed| Ok(parsed) == name.parse())
      },
   }
}

/// A filter that lets through at least every path of `endpoint`, for the
/// runtime's hook lists, or `None` for a name this host doesn't know. [`is`]
/// narrows it to the endpoint itself.
#[must_use]
pub fn filter(method: Option<&str>, endpoint: &Endpoint) -> Option<RequestFilter> {
   let (prefix, suffix, known) = match endpoint {
      Endpoint::Path(pattern) => (pattern.prefix.as_str(), pattern.suffix.as_deref(), None),
      Endpoint::Named(name) => {
         let known = name.parse::<Known>().ok()?;
         let (prefix, suffix) = match known {
            Known::Messages => ("/channels/", Some("/messages")),
            Known::Message | Known::Pins => ("/channels/", None),
            Known::Search => ("/", None),
            Known::Attachments => ("/channels/", Some("/attachments")),
            Known::Typing => ("/channels/", Some("/typing")),
            Known::Profile => ("/users/", Some("/profile")),
            Known::Badges => ("/users/", Some("/badges")),
            Known::Relationships => ("/users/@me/relationships", None),
            Known::Reaction => ("/channels/", Some("/@me")),
         };
         (prefix, suffix, Some(known))
      },
   };
   Some(RequestFilter {
      method:        method.map(str::to_owned),
      path_prefix:   Some(prefix.to_owned()),
      path_suffix:   suffix.map(str::to_owned),
      path_includes: (known == Some(Known::Search)).then(|| "/messages/search".to_owned()),
   })
}
