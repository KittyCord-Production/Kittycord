//! `#[sunbird_sdk::plugin(..)]` on a plugin's `impl Plugin` sets up the crate:
//!
//! - its world, `sunbird:plugin/base` plus one `with-*` world per grant, so the
//!   component imports exactly the interfaces its grants allow, and an export
//!   for each handler the `impl` implements
//! - the bindings for that world, through `wit_bindgen::generate!`
//! - the `sunbird:manifest` custom section the host reads its metadata from
//! - the `Plugin` trait the `impl` fills in
//!
//! ```ignore
//! struct ClearUrls;
//!
//! #[sunbird_sdk::plugin(
//!    tags: Hook,
//!    grants: [rewrite, messages],
//!    description: "Removes tracking parameters from links",
//!    version: "0.2.0",
//!    author: "amaanq",
//! )]
//! impl Plugin for ClearUrls {
//!    fn send(tag: Hook, text: String, _place: Place) -> Verdict { ... }
//! }
//! ```

mod json;
mod settings;

use proc_macro::TokenStream;
use quote::quote;
use serde::Serialize;
use syn::{
   Ident,
   LitBool,
   LitStr,
   Token,
   bracketed,
   parse::{
      Parse,
      ParseStream,
   },
   parse_macro_input,
   punctuated::Punctuated,
};

/// What a grant adds to the plugin's world.
#[derive(Clone, Copy)]
enum Grant {
   Gateway,
   Rewrite,
   DiscordRead,
   DiscordWrite,
   Http,
   Messages,
   Native,
   GatewaySend,
}

impl Grant {
   fn parse(ident: &Ident) -> syn::Result<Self> {
      match ident.to_string().as_str() {
         "gateway" => Ok(Self::Gateway),
         "rewrite" => Ok(Self::Rewrite),
         "discord_read" => Ok(Self::DiscordRead),
         "discord_write" => Ok(Self::DiscordWrite),
         "http" => Ok(Self::Http),
         "messages" => Ok(Self::Messages),
         "native" => Ok(Self::Native),
         "gateway_send" => Ok(Self::GatewaySend),
         _ => {
            Err(syn::Error::new(
               ident.span(),
               "not a grant: gateway, rewrite, discord_read, discord_write, http, messages, \
                native, gateway_send",
            ))
         },
      }
   }

   const fn world(self) -> &'static str {
      match self {
         Self::Gateway => "with-gateway",
         Self::Rewrite => "with-rewrite",
         Self::DiscordRead => "with-discord-read",
         Self::DiscordWrite => "with-discord-write",
         Self::Http => "with-http",
         Self::Messages => "with-messages",
         Self::Native => "with-native",
         Self::GatewaySend => "with-gateway-send",
      }
   }
}

/// The `sunbird:manifest` section's JSON.
#[derive(Default, Serialize)]
#[serde(rename_all = "kebab-case")]
struct Manifest {
   #[serde(skip_serializing_if = "Option::is_none")]
   description: Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   version:     Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   author:      Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   platform:    Option<Vec<String>>,
   #[serde(skip_serializing_if = "Option::is_none")]
   enabled:     Option<bool>,
   /// Shown on the site before installing.
   #[serde(skip_serializing_if = "Option::is_none")]
   warning:     Option<String>,
   /// Kept off the site and out of updates, for dev builds.
   #[serde(skip_serializing_if = "std::ops::Not::not")]
   unlisted:    bool,
   #[serde(skip_serializing_if = "Option::is_none")]
   min_sunbird: Option<String>,
   /// Offers a restart after its switch or settings change.
   #[serde(skip_serializing_if = "std::ops::Not::not")]
   restart:     bool,
}

struct Plugin {
   grants:   Vec<Grant>,
   manifest: Manifest,
   /// The type implementing the generated `Plugin` trait, from the `impl`.
   ty:       Option<syn::Path>,
   /// What the plugin's handlers receive in place of the raw `u32` tag.
   tags:     Option<syn::Path>,
   /// A `#[derive(Settings)]` struct the settings page comes from.
   settings: Option<Ident>,
}

impl Parse for Plugin {
   fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
      let (mut grants, mut manifest, mut tags, mut settings) =
         (Vec::new(), Manifest::default(), None, None);
      while !input.is_empty() {
         let key = input.parse::<Ident>()?;
         input.parse::<Token![:]>()?;
         match key.to_string().as_str() {
            "grants" => {
               let content;
               bracketed!(content in input);
               for ident in Punctuated::<Ident, Token![,]>::parse_terminated(&content)? {
                  grants.push(Grant::parse(&ident)?);
               }
            },
            "description" => manifest.description = Some(input.parse::<LitStr>()?.value()),
            "version" => manifest.version = Some(input.parse::<LitStr>()?.value()),
            "author" => manifest.author = Some(input.parse::<LitStr>()?.value()),
            "platform" => {
               let values = if input.peek(syn::token::Bracket) {
                  let content;
                  bracketed!(content in input);
                  Punctuated::<LitStr, Token![,]>::parse_terminated(&content)?
                     .into_iter()
                     .collect()
               } else {
                  vec![input.parse::<LitStr>()?]
               };
               manifest.platform = Some(values.iter().map(LitStr::value).collect());
            },
            "min_sunbird" => manifest.min_sunbird = Some(input.parse::<LitStr>()?.value()),
            "warning" => manifest.warning = Some(input.parse::<LitStr>()?.value()),
            "enabled" => manifest.enabled = Some(input.parse::<LitBool>()?.value),
            "unlisted" => manifest.unlisted = input.parse::<LitBool>()?.value,
            "restart" => manifest.restart = input.parse::<LitBool>()?.value,
            "tags" => tags = Some(input.parse::<syn::Path>()?),
            "settings" => settings = Some(input.parse::<Ident>()?),
            _ => {
               return Err(syn::Error::new(
                  key.span(),
                  "expected tags, settings, grants, description, version, author, enabled, \
                   platform, warning, unlisted, restart or min_sunbird",
               ));
            },
         }
         if !input.is_empty() {
            input.parse::<Token![,]>()?;
         }
      }
      Ok(Self {
         grants,
         manifest,
         ty: None,
         tags,
         settings,
      })
   }
}

/// One handler interface: the `Plugin` methods it forwards to, which put it in
/// the plugin's world when the plugin implements any of them.
struct Handler {
   export:  &'static str,
   grant:   Option<(&'static str, bool)>,
   methods: &'static [&'static str],
   items:   proc_macro2::TokenStream,
   forward: proc_macro2::TokenStream,
}

#[proc_macro_attribute]
pub fn plugin(attr: TokenStream, item: TokenStream) -> TokenStream {
   let mut plugin = parse_macro_input!(attr as Plugin);
   let implementation = parse_macro_input!(item as syn::ItemImpl);
   let syn::Type::Path(self_ty) = &*implementation.self_ty else {
      return syn::Error::new_spanned(&implementation.self_ty, "implement Plugin for a named type")
         .into_compile_error()
         .into();
   };
   plugin.ty = Some(self_ty.path.clone());
   let implemented = implementation
      .items
      .iter()
      .filter_map(|item| {
         match item {
            syn::ImplItem::Fn(method) => Some(method.sig.ident.to_string()),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   expand(plugin, &implemented)
      .map_or_else(
         syn::Error::into_compile_error,
         |glue| quote!(#glue #implementation),
      )
      .into()
}

#[expect(
   clippy::too_many_lines,
   reason = "one template of the glue every plugin gets"
)]
fn expand(plugin: Plugin, implemented: &[String]) -> syn::Result<proc_macro2::TokenStream> {
   let manifest = serde_json::to_string(&plugin.manifest)
      .map_err(|err| syn::Error::new(proc_macro2::Span::call_site(), err))?;
   let bytes = proc_macro2::Literal::byte_string(manifest.as_bytes());
   let length = manifest.len();

   let ty = plugin
      .ty
      .ok_or_else(|| syn::Error::new(proc_macro2::Span::call_site(), "no plugin type"))?;
   let tags = plugin
      .tags
      .map_or_else(|| quote!(u32), |tags| quote!(#tags));
   let has = |grant: fn(Grant) -> bool| plugin.grants.iter().any(|&granted| grant(granted));
   let gateway = has(|grant| matches!(grant, Grant::Gateway | Grant::Rewrite));
   let rewrite = has(|grant| matches!(grant, Grant::Rewrite));
   let discord = has(|grant| matches!(grant, Grant::DiscordRead | Grant::DiscordWrite));
   let write = has(|grant| matches!(grant, Grant::DiscordWrite));
   let messages = has(|grant| matches!(grant, Grant::Messages));
   let gateway_send = has(|grant| matches!(grant, Grant::GatewaySend));

   let handlers = quote!(exports::sunbird::plugin);
   let imports = quote!(sunbird::plugin);
   let (setting_changed, on_change, define) = plugin.settings.as_ref().map_or_else(
      || {
         (
            quote!(async fn setting_changed(_key: String, _value: #imports::settings::Value) {}),
            quote! {
               async fn on_change(key: String, value: #imports::settings::Value) {
                  <#ty as Plugin>::setting_changed(key, value).await;
               }
            },
            quote!(),
         )
      },
      |settings| {
         let key = quote::format_ident!("{settings}Key");
         (
            quote! {
               /// `settings` holds every setting as it is now.
               async fn setting_changed(_key: #key, _settings: #settings) {}
            },
            quote! {
               async fn on_change(key: String, _value: #imports::settings::Value) {
                  let Ok(key) = key.parse::<#key>() else {
                     return;
                  };
                  <#ty as Plugin>::setting_changed(key, #settings::load()).await;
               }
            },
            quote!(#settings::define();),
         )
      },
   );

   let all = [
      Handler {
         export:  "settings-handler",
         grant:   None,
         methods: &["setting_changed", "setting_pressed"],
         items:   quote! {
            #setting_changed

            async fn setting_pressed(_key: String) {}
         },
         forward: quote! {
            impl #handlers::settings_handler::Guest for SunbirdExports {
               #on_change

               async fn on_press(key: String) {
                  <#ty as Plugin>::setting_pressed(key).await;
               }
            }
         },
      },
      Handler {
         export:  "ui-handler",
         grant:   None,
         methods: &[
            "ui_event",
            "render",
            "action_visible",
            "message_action",
            "double_tapped",
         ],
         items:   quote! {
            async fn ui_event(
               _tag: Tag,
               _event: #handlers::ui_handler::Event,
               _place: #imports::types::Place,
            ) {
            }

            /// What a decorator draws for item `id`.
            fn render(_tag: Tag, _id: u64) -> Option<#imports::ui::Rendered> {
               None
            }

            /// Whether a `conditional` message action shows for `message`.
            fn action_visible(_tag: Tag, _message: &#imports::entities::Message) -> bool {
               true
            }

            /// `child` is the index of the submenu row pressed, if one was.
            async fn message_action(
               _tag: Tag,
               _child: Option<u32>,
               _message: &#imports::entities::Message,
            ) {
            }

            /// What a double tap on `message` starts, if this plugin decides it.
            fn double_tapped(
               _tag: Tag,
               _message: &#imports::entities::Message,
            ) -> Option<#imports::ui::Gesture> {
               None
            }
         },
         forward: quote! {
            impl #handlers::ui_handler::Guest for SunbirdExports {
               async fn on_event(
                  tag: u32,
                  event: #handlers::ui_handler::Event,
                  place: #imports::types::Place,
               ) {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return;
                  };
                  <#ty as Plugin>::ui_event(tag, event, place).await;
               }

               fn render(tag: u32, id: u64) -> Option<#imports::ui::Rendered> {
                  <#ty as Plugin>::render(Tag::try_from(tag).ok()?, id)
               }

               fn action_visible(tag: u32, message: &#imports::entities::Message) -> bool {
                  Tag::try_from(tag)
                     .is_ok_and(|tag| <#ty as Plugin>::action_visible(tag, message))
               }

               async fn on_message_action(
                  tag: u32,
                  child: Option<u32>,
                  message: &#imports::entities::Message,
               ) {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return;
                  };
                  <#ty as Plugin>::message_action(tag, child, message).await;
               }

               fn double_tapped(
                  tag: u32,
                  message: &#imports::entities::Message,
               ) -> Option<#imports::ui::Gesture> {
                  <#ty as Plugin>::double_tapped(Tag::try_from(tag).ok()?, message)
               }
            }
         },
      },
      Handler {
         export:  "menu-handler",
         grant:   None,
         methods: &["menu_action_visible", "menu_children", "menu_action"],
         items:   quote! {
            /// Whether a `conditional` menu row shows for the person, channel
            /// or server the menu is on.
            fn menu_action_visible(
               _tag: Tag,
               _target: #imports::ui::MenuTarget,
               _id: u64,
            ) -> bool {
               true
            }

            /// The rows of a menu row's submenu, asked as it opens, so a label
            /// can say what pressing it will do for this person, channel or
            /// server. An empty list keeps the rows the plugin registered.
            fn menu_children(
               _tag: Tag,
               _target: #imports::ui::MenuTarget,
               _id: u64,
            ) -> Vec<#imports::ui::Choice> {
               Vec::new()
            }

            /// A press on a row added with `add_menu_action`, on the thing the
            /// menu is on.
            async fn menu_action(
               _tag: Tag,
               _child: Option<u32>,
               _target: #imports::ui::MenuTarget,
               _id: u64,
            ) {
            }
         },
         forward: quote! {
            impl #handlers::menu_handler::Guest for SunbirdExports {
               fn menu_action_visible(
                  tag: u32,
                  target: #imports::ui::MenuTarget,
                  id: u64,
               ) -> bool {
                  Tag::try_from(tag)
                     .is_ok_and(|tag| <#ty as Plugin>::menu_action_visible(tag, target, id))
               }

               fn menu_children(
                  tag: u32,
                  target: #imports::ui::MenuTarget,
                  id: u64,
               ) -> Vec<#imports::ui::Choice> {
                  Tag::try_from(tag).map_or_else(
                     |_| Vec::new(),
                     |tag| <#ty as Plugin>::menu_children(tag, target, id),
                  )
               }

               async fn on_menu_action(
                  tag: u32,
                  child: Option<u32>,
                  target: #imports::ui::MenuTarget,
                  id: u64,
               ) {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return;
                  };
                  <#ty as Plugin>::menu_action(tag, child, target, id).await;
               }
            }
         },
      },
      Handler {
         export:  "gif-handler",
         grant:   None,
         methods: &["gif_action"],
         items:   quote! {
            /// A press on this plugin's row in the GIF picker's menu.
            async fn gif_action(_tag: Tag, _gif: #imports::ui::PickedGif) {}
         },
         forward: quote! {
            impl #handlers::gif_handler::Guest for SunbirdExports {
               async fn on_gif_action(tag: u32, gif: #imports::ui::PickedGif) {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return;
                  };
                  <#ty as Plugin>::gif_action(tag, gif).await;
               }
            }
         },
      },
      Handler {
         export:  "voice-join-handler",
         grant:   None,
         methods: &["voice_join_requested"],
         items:   quote! {
            /// The user picked voice channel `channel` to join, before Discord
            /// connects. `Drop` cancels the join.
            fn voice_join_requested(
               _tag: Tag,
               _channel: u64,
            ) -> #handlers::voice_join_handler::Verdict {
               #handlers::voice_join_handler::Verdict::Keep
            }
         },
         forward: quote! {
            impl #handlers::voice_join_handler::Guest for SunbirdExports {
               fn on_voice_join_request(
                  tag: u32,
                  channel: u64,
               ) -> #handlers::voice_join_handler::Verdict {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return #handlers::voice_join_handler::Verdict::Keep;
                  };
                  <#ty as Plugin>::voice_join_requested(tag, channel)
               }
            }
         },
      },
      Handler {
         export:  "account-handler",
         grant:   None,
         methods: &["account_switched"],
         items:   quote! {
            /// Another signed-in account came to the front, `user`. Desktop
            /// keeps every account connected, so a switch sends no READY. By
            /// now `current_user` names `user` and Discord requests go out as
            /// it.
            async fn account_switched(_user: u64) {}
         },
         forward: quote! {
            impl #handlers::account_handler::Guest for SunbirdExports {
               async fn switched(user: u64) {
                  <#ty as Plugin>::account_switched(user).await;
               }
            }
         },
      },
      Handler {
         export:  "commands-handler",
         grant:   None,
         methods: &["command"],
         items:   quote! {
            async fn command(
               _tag: Tag,
               _args: String,
               _place: #imports::types::Place,
            ) -> #handlers::commands_handler::Outcome {
               #handlers::commands_handler::Outcome::None
            }
         },
         forward: quote! {
            impl #handlers::commands_handler::Guest for SunbirdExports {
               async fn run(
                  tag: u32,
                  args: String,
                  place: #imports::types::Place,
               ) -> #handlers::commands_handler::Outcome {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return #handlers::commands_handler::Outcome::None;
                  };
                  <#ty as Plugin>::command(tag, args, place).await
               }
            }
         },
      },
      Handler {
         export:  "arguments-handler",
         grant:   None,
         methods: &["command_with"],
         items:   quote! {
            /// A command registered with `commands::declare`, run with its
            /// parameters' values in declared order. Without it, such a
            /// command reaches `command` with the values as one line.
            async fn command_with(
               _tag: Tag,
               _arguments: Vec<#imports::commands::Argument>,
               _place: #imports::types::Place,
            ) -> #imports::commands::Outcome {
               #imports::commands::Outcome::None
            }
         },
         forward: quote! {
            impl #handlers::arguments_handler::Guest for SunbirdExports {
               async fn run(
                  tag: u32,
                  arguments: Vec<#imports::commands::Argument>,
                  place: #imports::types::Place,
               ) -> #imports::commands::Outcome {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return #imports::commands::Outcome::None;
                  };
                  <#ty as Plugin>::command_with(tag, arguments, place).await
               }
            }
         },
      },
      Handler {
         export:  "suggestions-handler",
         grant:   None,
         methods: &["suggestions"],
         items:   quote! {
            /// Values for a parameter marked with `Command::suggest`, while
            /// `typed` is in it and the other parameters hold `arguments`.
            /// Discord lists the first 25.
            async fn suggestions(
               _tag: Tag,
               _parameter: String,
               _typed: String,
               _arguments: Vec<#imports::commands::Argument>,
               _place: #imports::types::Place,
            ) -> Vec<#imports::commands::Suggestion> {
               Vec::new()
            }
         },
         forward: quote! {
            impl #handlers::suggestions_handler::Guest for SunbirdExports {
               async fn suggest(
                  tag: u32,
                  parameter: String,
                  typed: String,
                  arguments: Vec<#imports::commands::Argument>,
                  place: #imports::types::Place,
               ) -> Vec<#imports::commands::Suggestion> {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return Vec::new();
                  };
                  <#ty as Plugin>::suggestions(tag, parameter, typed, arguments, place).await
               }
            }
         },
      },
      Handler {
         export:  "invocations-handler",
         grant:   None,
         methods: &["invoked"],
         items:   quote! {
            /// A command registered with `commands::declare_command`, run
            /// with its subcommand's path and its options' values, and one
            /// registered with `commands::declare` when `command_with` is
            /// missing. Without it such a command reaches `command_with`, or
            /// else `command` with the path and values as one line.
            async fn invoked(
               _tag: Tag,
               _invocation: #imports::commands::Invocation,
               _place: #imports::types::Place,
            ) -> #imports::commands::Outcome {
               #imports::commands::Outcome::None
            }
         },
         forward: quote! {
            impl #handlers::invocations_handler::Guest for SunbirdExports {
               async fn run(
                  tag: u32,
                  invocation: #imports::commands::Invocation,
                  place: #imports::types::Place,
               ) -> #imports::commands::Outcome {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return #imports::commands::Outcome::None;
                  };
                  <#ty as Plugin>::invoked(tag, invocation, place).await
               }
            }
         },
      },
      Handler {
         export:  "option-suggestions-handler",
         grant:   None,
         methods: &["option_suggestions"],
         items:   quote! {
            /// Values for an option marked `autocomplete` while `typed` is in
            /// it. `invocation` holds the subcommand's path and the other
            /// options' values. The host prefers it to `suggestions`, and
            /// Discord lists the first 25.
            async fn option_suggestions(
               _tag: Tag,
               _invocation: #imports::commands::Invocation,
               _option: String,
               _typed: String,
               _place: #imports::types::Place,
            ) -> Vec<#imports::commands::Suggestion> {
               Vec::new()
            }
         },
         forward: quote! {
            impl #handlers::option_suggestions_handler::Guest for SunbirdExports {
               async fn suggest(
                  tag: u32,
                  invocation: #imports::commands::Invocation,
                  option_name: String,
                  typed: String,
                  place: #imports::types::Place,
               ) -> Vec<#imports::commands::Suggestion> {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return Vec::new();
                  };
                  <#ty as Plugin>::option_suggestions(tag, invocation, option_name, typed, place)
                     .await
               }
            }
         },
      },
      Handler {
         export:  "gateway-handler",
         grant:   Some(("gateway", gateway)),
         methods: &["gateway_event"],
         items:   quote! {
            async fn gateway_event(_tag: Tag, _payload: &#imports::gateway::Payload) {}
         },
         forward: quote! {
            impl #handlers::gateway_handler::Guest for SunbirdExports {
               async fn on_event(tag: u32, payload: &#imports::gateway::Payload) {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return;
                  };
                  <#ty as Plugin>::gateway_event(tag, payload).await;
               }
            }
         },
      },
      Handler {
         export:  "rewrite-handler",
         grant:   Some(("rewrite", rewrite)),
         methods: &["rewrite"],
         items:   quote! {
            fn rewrite(
               _tag: Tag,
               _payload: &#imports::gateway::Payload,
            ) -> #handlers::rewrite_handler::Verdict {
               #handlers::rewrite_handler::Verdict::Keep
            }
         },
         forward: quote! {
            impl #handlers::rewrite_handler::Guest for SunbirdExports {
               fn on_event(
                  tag: u32,
                  payload: &#imports::gateway::Payload,
               ) -> #handlers::rewrite_handler::Verdict {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return #handlers::rewrite_handler::Verdict::Keep;
                  };
                  <#ty as Plugin>::rewrite(tag, payload)
               }
            }
         },
      },
      Handler {
         export:  "gateway-send-handler",
         grant:   Some(("gateway_send", gateway_send)),
         methods: &["gateway_send"],
         items:   quote! {
            /// A frame the client is about to send, with an opcode
            /// `gateway_send::intercept` hooked. `d` is its `d` as JSON. Desktop only.
            fn gateway_send(
               _tag: Tag,
               _op: u32,
               _d: String,
            ) -> #handlers::gateway_send_handler::Verdict {
               #handlers::gateway_send_handler::Verdict::Keep
            }
         },
         forward: quote! {
            impl #handlers::gateway_send_handler::Guest for SunbirdExports {
               fn on_send(
                  tag: u32,
                  op: u32,
                  d: String,
               ) -> #handlers::gateway_send_handler::Verdict {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return #handlers::gateway_send_handler::Verdict::Keep;
                  };
                  <#ty as Plugin>::gateway_send(tag, op, d)
               }
            }
         },
      },
      Handler {
         export:  "discord-handler",
         grant:   Some(("discord_read", discord)),
         methods: &["discord_response"],
         items:   quote! {
            async fn discord_response(
               _tag: Tag,
               _request: #imports::discord::Request,
               _status: u16,
               _body: &#imports::entities::Body,
            ) {
            }
         },
         forward: quote! {
            impl #handlers::discord_handler::Guest for SunbirdExports {
               async fn on_response(
                  tag: u32,
                  request: #imports::discord::Request,
                  status: u16,
                  body: &#imports::entities::Body,
               ) {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return;
                  };
                  <#ty as Plugin>::discord_response(tag, request, status, body).await;
               }
            }
         },
      },
      Handler {
         export:  "discord-write-handler",
         grant:   Some(("discord_write", write)),
         methods: &["discord_request", "discord_rewrite_response"],
         items:   quote! {
            fn discord_request(
               _tag: Tag,
               _request: #imports::discord::Request,
               _body: &#imports::entities::Body,
            ) -> #handlers::discord_write_handler::RequestVerdict {
               #handlers::discord_write_handler::RequestVerdict::Keep
            }

            async fn discord_rewrite_response(
               _tag: Tag,
               _request: #imports::discord::Request,
               _status: u16,
               _body: &#imports::entities::Body,
            ) -> Option<#imports::discord::Response> {
               None
            }
         },
         forward: quote! {
            impl #handlers::discord_write_handler::Guest for SunbirdExports {
               fn on_request(
                  tag: u32,
                  request: #imports::discord::Request,
                  body: &#imports::entities::Body,
               ) -> #handlers::discord_write_handler::RequestVerdict {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return #handlers::discord_write_handler::RequestVerdict::Keep;
                  };
                  <#ty as Plugin>::discord_request(tag, request, body)
               }

               async fn on_response(
                  tag: u32,
                  request: #imports::discord::Request,
                  status: u16,
                  body: &#imports::entities::Body,
               ) -> Option<#imports::discord::Response> {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return None;
                  };
                  <#ty as Plugin>::discord_rewrite_response(tag, request, status, body).await
               }
            }
         },
      },
      Handler {
         export:  "messages-handler",
         grant:   Some(("messages", messages)),
         methods: &["send", "emoji_picked", "sticker_picked"],
         items:   quote! {
            fn send(
               _tag: Tag,
               _text: String,
               _place: #imports::types::Place,
            ) -> #handlers::messages_handler::Verdict {
               #handlers::messages_handler::Verdict::Keep
            }

            /// Text for the message box in place of Discord's own pick.
            fn emoji_picked(
               _tag: Tag,
               _emoji: u64,
               _place: #imports::types::Place,
            ) -> Option<String> {
               None
            }

            /// Whether this plugin takes the pick, so Discord sends nothing.
            fn sticker_picked(_tag: Tag, _sticker: u64, _place: #imports::types::Place) -> bool {
               false
            }
         },
         forward: quote! {
            impl #handlers::messages_handler::Guest for SunbirdExports {
               fn on_send(
                  tag: u32,
                  text: String,
                  place: #imports::types::Place,
               ) -> #handlers::messages_handler::Verdict {
                  let Ok(tag) = Tag::try_from(tag) else {
                     return #handlers::messages_handler::Verdict::Keep;
                  };
                  <#ty as Plugin>::send(tag, text, place)
               }

               fn on_emoji_pick(
                  tag: u32,
                  emoji: u64,
                  place: #imports::types::Place,
               ) -> Option<String> {
                  <#ty as Plugin>::emoji_picked(Tag::try_from(tag).ok()?, emoji, place)
               }

               fn on_sticker_pick(
                  tag: u32,
                  sticker: u64,
                  place: #imports::types::Place,
               ) -> bool {
                  Tag::try_from(tag)
                     .is_ok_and(|tag| <#ty as Plugin>::sticker_picked(tag, sticker, place))
               }
            }
         },
      },
   ];
   let known = ["init", "deferred"]
      .into_iter()
      .chain(all.iter().flat_map(|handler| handler.methods.iter().copied()))
      .collect::<Vec<_>>();
   if let Some(unknown) = implemented
      .iter()
      .find(|name| !known.contains(&name.as_str()))
   {
      return Err(syn::Error::new(
         proc_macro2::Span::call_site(),
         format!("`{unknown}` is no Plugin method"),
      ));
   }
   let used = all
      .into_iter()
      .filter(|handler| {
         (handler.export == "settings-handler" && plugin.settings.is_some())
            || handler
               .methods
               .iter()
               .any(|method| implemented.iter().any(|name| name == method))
      })
      .collect::<Vec<_>>();
   if let Some((grant, _)) = used
      .iter()
      .find_map(|handler| handler.grant.filter(|(_, granted)| !granted))
   {
      return Err(syn::Error::new(
         proc_macro2::Span::call_site(),
         format!("this handler needs `grants: [{grant}]`"),
      ));
   }
   let items = used
      .iter()
      .map(|handler| &handler.items)
      .collect::<Vec<_>>();
   let forwards = used
      .iter()
      .map(|handler| &handler.forward)
      .collect::<Vec<_>>();

   let includes = plugin
      .grants
      .iter()
      .map(|grant| format!("include sunbird:plugin/{}@0.1.0;", grant.world()))
      .chain(
         used
            .iter()
            .map(|handler| format!("export sunbird:plugin/{}@0.1.0;", handler.export)),
      )
      .collect::<Vec<_>>()
      .join(" ");
   let world = format!(
      "package sunbird:guest;\nworld plugin {{ include sunbird:plugin/base@0.1.0; {includes} }}"
   );
   let wit = concat!(env!("CARGO_MANIFEST_DIR"), "/../../wit");

   let mut errors = vec![
      quote!(#imports::ui::UiError),
      quote!(#imports::storage::StorageError),
      quote!(#imports::commands::CommandError),
   ];
   if gateway {
      errors.push(quote!(#imports::gateway::GatewayError));
   }
   if discord {
      errors.push(quote!(#imports::discord::RequestError));
   }
   if gateway || discord {
      errors.push(quote!(#imports::entities::EditError));
   }
   if gateway_send {
      errors.push(quote!(#imports::gateway_send::SendError));
   }
   let require_http = has(|grant| matches!(grant, Grant::Http)).then(|| {
      quote!(#imports::http::require_grant();)
   });
   let fetch_error = has(|grant| matches!(grant, Grant::Http)).then(|| {
      quote! {
         impl From<#imports::http::FetchError> for String {
            fn from(err: #imports::http::FetchError) -> Self {
               use #imports::http::FetchError;
               match err {
                  FetchError::BadUrl => "bad-url".to_owned(),
                  FetchError::Timeout => "timeout".to_owned(),
                  FetchError::TooLarge => "too-large".to_owned(),
                  FetchError::Network(reason) => reason,
               }
            }
         }
      }
   });

   let json_traits = json::traits();
   let named_endpoints = discord.then(|| {
      quote! {
         impl From<::sunbird_sdk::Api> for sunbird::plugin::discord::Endpoint {
            fn from(api: ::sunbird_sdk::Api) -> Self {
               Self::Named(api.name().to_owned())
            }
         }
      }
   });

   Ok(quote! {
      ::sunbird_sdk::wit_bindgen::generate!({
         runtime_path: "::sunbird_sdk::wit_bindgen::rt",
         inline: #world,
         path: #wit,
         world: "sunbird:guest/plugin",
         generate_all,
      });

      // Smallest allocator measured that stays flat on a fragmented heap
      // (lol_alloc's free list ran 2.4x slower per hook after churn).
      #[global_allocator]
      static SUNBIRD_ALLOCATOR: ::sunbird_sdk::talc::wasm::WasmDynamicTalc =
         ::sunbird_sdk::talc::wasm::new_wasm_dynamic_allocator();

      // Lets `init` pass host errors up with `?`. The derived `Debug` would
      // add about 10 KB of formatting code to the plugin.
      #(
         impl From<#errors> for String {
            fn from(err: #errors) -> Self {
               err.name().to_owned()
            }
         }
      )*
      #fetch_error

      #json_traits
      #named_endpoints

      /// An optional text option without choices, bounds or suggestions, to
      /// fill in with `..Default::default()`.
      impl Default for #imports::commands::CommandOption {
         fn default() -> Self {
            Self {
               name: String::new(),
               description: String::new(),
               kind: #imports::commands::OptionKind::Text,
               required: false,
               choices: Vec::new(),
               min_value: None,
               max_value: None,
               min_length: None,
               max_length: None,
               channel_types: Vec::new(),
               autocomplete: false,
            }
         }
      }

      #[unsafe(link_section = "sunbird:manifest")]
      #[used]
      static SUNBIRD_MANIFEST: [u8; #length] = *#bytes;

      /// What handlers get as `tag`, a `#[derive(sunbird_sdk::Tag)]` enum when
      /// the plugin passes `tags`. A tag outside it gets the handler's
      /// do-nothing answer.
      type Tag = #tags;

      /// The calls the host makes into the plugin. Only handlers the plugin
      /// implements are exported, and their partners default to doing nothing.
      trait Plugin {
         async fn init() -> Result<(), String> {
            Ok(())
         }

         /// Runs what `host::defer(tag, id)` asked for.
         async fn deferred(_tag: Tag, _id: u64) {}

         #(#items)*
      }

      struct SunbirdExports;

      impl #handlers::lifecycle::Guest for SunbirdExports {
         async fn init() -> Result<(), String> {
            // `plugin-pack --dev` sets the cfg. Release builds abort on panic before any hook runs.
            #[allow(unexpected_cfgs)]
            {
               #[cfg(sunbird_dev)]
               ::std::panic::set_hook(Box::new(|info| {
                  #imports::log::write(#imports::log::Level::Error, &info.to_string());
               }));
            }
            #require_http
            #define
            <#ty as Plugin>::init().await
         }

         async fn deferred(tag: u32, id: u64) {
            if let Ok(tag) = Tag::try_from(tag) {
               <#ty as Plugin>::deferred(tag, id).await;
            }
         }
      }

      #(#forwards)*

      export!(SunbirdExports);
   })
}

/// Turns a fieldless enum into the `tags` type `plugin` takes, numbering its
/// variants from 0 in order.
#[proc_macro_derive(Tag)]
pub fn tag(input: TokenStream) -> TokenStream {
   let input = parse_macro_input!(input as syn::DeriveInput);
   let ty = &input.ident;
   let syn::Data::Enum(data) = &input.data else {
      return syn::Error::new_spanned(ty, "Tag derives only for enums")
         .into_compile_error()
         .into();
   };
   if let Some(variant) = data
      .variants
      .iter()
      .find(|variant| !variant.fields.is_empty())
   {
      return syn::Error::new_spanned(variant, "a tag variant carries no fields")
         .into_compile_error()
         .into();
   }
   let variants = data
      .variants
      .iter()
      .map(|variant| &variant.ident)
      .collect::<Vec<_>>();
   let numbers = (0u32..).take(variants.len()).collect::<Vec<_>>();
   quote! {
      impl From<#ty> for u32 {
         fn from(tag: #ty) -> Self {
            match tag {
               #(#ty::#variants => #numbers,)*
            }
         }
      }

      impl TryFrom<u32> for #ty {
         type Error = u32;

         fn try_from(tag: u32) -> Result<Self, u32> {
            match tag {
               #(#numbers => Ok(Self::#variants),)*
               other => Err(other),
            }
         }
      }
   }
   .into()
}

/// A plugin's settings page as a struct.
///
/// `bool` fields are switches, `String` fields text (`multiline` or
/// `secret`), `f64` numbers, and `#[derive(Choice)]` enums selects. Each field
/// takes `#[setting(key = "..", title = "..", description = "..", default =
/// ..)]`, and the key is where the value is saved.
#[proc_macro_derive(Settings, attributes(setting))]
pub fn derive_settings(input: TokenStream) -> TokenStream {
   let input = parse_macro_input!(input as syn::DeriveInput);
   settings::derive_settings(&input)
      .unwrap_or_else(syn::Error::into_compile_error)
      .into()
}

/// The options of a select setting, each `#[choice(value = "..", label =
/// "..")]`.
#[proc_macro_derive(Choice, attributes(choice))]
pub fn derive_choice(input: TokenStream) -> TokenStream {
   let input = parse_macro_input!(input as syn::DeriveInput);
   settings::derive_choice(&input)
      .unwrap_or_else(syn::Error::into_compile_error)
      .into()
}

/// Reads a struct of named fields, or a unit enum from a string, out of JSON
/// the host parsed. Fields take `#[json(rename = "..")]` and `#[json(default)]`,
/// and missing `Option` fields read as None.
#[proc_macro_derive(FromJson, attributes(json))]
pub fn derive_from_json(input: TokenStream) -> TokenStream {
   let input = parse_macro_input!(input as syn::DeriveInput);
   json::derive_from_json(&input)
      .unwrap_or_else(syn::Error::into_compile_error)
      .into()
}

/// Writes a struct of named fields as a JSON object, or a unit enum as a
/// string. Fields take `#[json(rename = "..")]` and `#[json(skip_if_none)]`.
#[proc_macro_derive(ToJson, attributes(json))]
pub fn derive_to_json(input: TokenStream) -> TokenStream {
   let input = parse_macro_input!(input as syn::DeriveInput);
   json::derive_to_json(&input)
      .unwrap_or_else(syn::Error::into_compile_error)
      .into()
}
