//! The one dependency a Sunbird wasm plugin needs. `sunbird_sdk::plugin` and
//! the derives expand to paths through this crate, so a plugin's
//! `wit-bindgen` and allocator always match the SDK's.
//!
//! The interface passes gateway events, tweaks, API endpoints, mount slots and
//! decoration places by name, so a new one never changes it and plugins built
//! before it keep loading. [`Event`], [`Tweak`], [`Api`], [`Slot`] and
//! [`Decoration`] type the names this SDK knows, and [`SendOp`] the opcodes.

pub use sunbird_sdk_macros::{
   Choice,
   FromJson,
   Settings,
   Tag,
   ToJson,
   plugin,
};
#[doc(hidden)]
pub use talc;
#[doc(hidden)]
pub use wit_bindgen;

macro_rules! names {
   ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident = $text:literal,)* }) => {
      $(#[$meta])*
      #[derive(Clone, Copy, Debug, PartialEq, Eq)]
      #[non_exhaustive]
      pub enum $name {
         $($(#[$doc])* $variant,)*
      }

      impl $name {
         /// The name the host takes.
         #[must_use]
         pub const fn name(self) -> &'static str {
            match self {
               $(Self::$variant => $text,)*
            }
         }
      }

      impl std::str::FromStr for $name {
         type Err = ();

         fn from_str(name: &str) -> Result<Self, ()> {
            match name {
               $($text => Ok(Self::$variant),)*
               _ => Err(()),
            }
         }
      }
   };
}

names! {
   /// Gateway events by dispatch name, for `gateway.subscribe`, `rewrite.intercept` and
   /// `rewrite.enqueue`. Any other name in the running build's registry works too.
   Event {
      Ready = "READY",
      ReadySupplemental = "READY_SUPPLEMENTAL",
      UserUpdate = "USER_UPDATE",
      UserSettingsProtoUpdate = "USER_SETTINGS_PROTO_UPDATE",
      PresenceUpdate = "PRESENCE_UPDATE",
      MessageCreate = "MESSAGE_CREATE",
      MessageUpdate = "MESSAGE_UPDATE",
      MessageDelete = "MESSAGE_DELETE",
      MessageDeleteBulk = "MESSAGE_DELETE_BULK",
      GuildCreate = "GUILD_CREATE",
      GuildDelete = "GUILD_DELETE",
      GuildMemberUpdate = "GUILD_MEMBER_UPDATE",
      GuildEmojisUpdate = "GUILD_EMOJIS_UPDATE",
      GuildStickersUpdate = "GUILD_STICKERS_UPDATE",
      ChannelCreate = "CHANNEL_CREATE",
      ChannelUpdate = "CHANNEL_UPDATE",
      ChannelDelete = "CHANNEL_DELETE",
      RelationshipAdd = "RELATIONSHIP_ADD",
      RelationshipUpdate = "RELATIONSHIP_UPDATE",
      RelationshipRemove = "RELATIONSHIP_REMOVE",
      TypingStart = "TYPING_START",
      VoiceStateUpdate = "VOICE_STATE_UPDATE",
      VoiceStateUpdateBatch = "VOICE_STATE_UPDATE_BATCH",
      PassiveUpdateV2 = "PASSIVE_UPDATE_V2",
      CallCreate = "CALL_CREATE",
      CallDelete = "CALL_DELETE",
   }
}

/// Opcodes of frames the client sends, for `gateway_send::intercept`. Any other
/// opcode works too, except Identify (2) and Resume (6), which carry the
/// session's credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SendOp {
   Heartbeat,
   PresenceUpdate,
   VoiceStateUpdate,
   RequestGuildMembers,
}

impl SendOp {
   /// The opcode the host takes.
   #[must_use]
   pub const fn op(self) -> u32 {
      match self {
         Self::Heartbeat => 1,
         Self::PresenceUpdate => 3,
         Self::VoiceStateUpdate => 4,
         Self::RequestGuildMembers => 8,
      }
   }
}

impl TryFrom<u32> for SendOp {
   type Error = u32;

   fn try_from(op: u32) -> Result<Self, u32> {
      match op {
         1 => Ok(Self::Heartbeat),
         3 => Ok(Self::PresenceUpdate),
         4 => Ok(Self::VoiceStateUpdate),
         8 => Ok(Self::RequestGuildMembers),
         other => Err(other),
      }
   }
}

names! {
   /// Switches that stay on while any plugin holds them, for `tweaks.take` and switch settings.
   /// Desktop has most of them, phones have `NoHaptics`.
   Tweak {
      HideFriendRequestCount = "hide-friend-request-count",
      HideMessageRequestCount = "hide-message-request-count",
      /// The solo DM call disconnect after 3 minutes.
      KeepDmCalls = "keep-dm-calls",
      /// The guild AFK move and disconnect.
      NoAfkMove = "no-afk-move",
      /// Avatars opened in the media viewer can be copied and saved.
      SaveAvatars = "save-avatars",
      /// Images, image links and videos offer Discord's native GIF favorite
      /// star: inline on Windows and x86-64 Linux, in the media viewer on
      /// Android.
      FavoriteMedia = "favorite-media",
      CollapseChannels = "collapse-channels",
      /// Profile popouts draw every role in their list, not just the ones that fit.
      ExpandProfileRoles = "expand-profile-roles",
      /// Forwarding to one destination keeps the current channel open.
      StayAfterForward = "stay-after-forward",
      /// Stops F1 from opening Discord's help page.
      NoF1 = "no-f1",
      /// A clicked mention of someone Discord has not loaded fetches their
      /// profile in place of "You don't have access to this link". Desktop
      /// opens the profile popout, which fetches it. Mobile fetches it and
      /// hands it to response hooks, so the mention can redraw.
      OpenUnloadedUsers = "open-unloaded-users",
      /// Every reaction you add is a super reaction. Desktop only.
      SuperReactions = "super-reactions",
      NoHaptics = "no-haptics",
      SpotifyKeepPlayingInVoice = "spotify-keep-playing-in-voice",
      SpotifyKeepActivityWhenIdle = "spotify-keep-activity-when-idle",
      /// Go Live offers its Nitro and boost tiers (1080p, 1440p, Source, 60 FPS).
      UnlockStreamQuality = "unlock-stream-quality",
      /// Wheel scrolling in the message and DM lists goes as far per line as in Settings,
      /// following Discord's zoom. Linux only.
      WheelLineHeight = "wheel-line-height",
      /// The compositor draws the window's titlebar and frame, and Discord drops its own window
      /// buttons. Applies to windows opened after it is taken, so from the next start. Linux only.
      NativeTitlebar = "native-titlebar",
      /// New and deleted messages appear and disappear without fading.
      /// x86-64 only.
      NoAnimationMessageFade = "no-animation-message-fade",
      /// In a message box Enter starts a new line and Ctrl+Enter (Command+Enter on macOS)
      /// sends. x86-64 and macOS.
      CtrlEnterSend = "ctrl-enter-send",
      /// A GIF chosen in the picker goes into the message box as its link instead of being
      /// sent. Desktop.
      GifPaste = "gif-paste",
   }
}

/// The `tweaks.take` name that shows `count` quick reactions (1 to 20) in
/// Desktop's message hover bar in place of 3.
#[must_use]
pub fn quick_reactions(count: u8) -> String {
   format!("quick-reactions-{count}")
}

/// The `tweaks.take` name that plays Discord's own sounds (notifications,
/// calls, mutes, not voice or video) at `percent` (0 to 100) of their volume
/// on Desktop. The lowest any plugin holds wins.
#[must_use]
pub fn sound_volume(percent: u8) -> String {
   format!("sound-volume-{percent}")
}

names! {
   /// API endpoints the host matches by name, for `discord.endpoint.named`.
   Api {
      /// `/channels/{channel}/messages`
      Messages = "messages",
      /// `/channels/{channel}/messages/{message}`
      Message = "message",
      /// `/channels/{channel}/messages/search` and `/guilds/{guild}/messages/search`, read with
      /// `GET`, and the `POST` `search/tabs` under those and `/users/@me/messages`.
      Search = "search",
      /// `/channels/{channel}/pins` and `/channels/{channel}/messages/pins`
      Pins = "pins",
      /// `/channels/{channel}/attachments`
      Attachments = "attachments",
      /// `/channels/{channel}/typing`
      Typing = "typing",
      /// `/users/{user}/profile`
      Profile = "profile",
      /// `/users/{user}/badges`
      Badges = "badges",
      /// `/users/@me/relationships`
      Relationships = "relationships",
      /// `/channels/{channel}/messages/{message}/reactions/{emoji}/@me`
      Reaction = "reaction",
   }
}

names! {
   /// Places `ui.mount` puts a node, by name.
   Slot {
      ComposerActions = "composer-actions",
      /// The account row at the foot of the channel list, ahead of Mute, on Desktop.
      AccountActions = "account-actions",
      HeaderActions = "header-actions",
      ServerList = "server-list",
      GifPicker = "gif-picker",
      SettingsPage = "settings-page",
   }
}

names! {
   /// Places `ui.decorate` draws, by name.
   Decoration {
      /// A line under a message's content. The id is the message's.
      MessageContent = "message-content",
      /// A line under a message's content, its text taken as Discord markup (mentions,
      /// emojis, timestamps and markdown) in the message's server and channel. Desktop draws it
      /// like a message, and phones as plain text with names. Hosts from before it refuse it as
      /// `not-found-in-this-build`.
      MessageContentMarkup = "message-content-markup",
      /// After a message's timestamp, on phones. Desktop draws it under the content.
      MessageHeader = "message-header",
      /// A message's body text, on Desktop. The id is the message's. Pieces are not drawn: the
      /// tint mixes into the text's own color with its alpha as the share, and the author's name
      /// keeps its color.
      MessageText = "message-text",
      /// After a name in the member and DM lists. The id is the user's.
      MemberName = "member-name",
      /// After the author's name in message headers. The id is the user's.
      AuthorName = "author-name",
      /// Before a channel's name in the channel list, on Desktop. The id is the channel's.
      ChannelStart = "channel-start",
      /// At the channel row's end, on Desktop.
      ChannelEnd = "channel-end",
      /// A row at the bottom of a server's tooltip, on Desktop. The id is the server's.
      ServerTooltip = "server-tooltip",
      DmHeader = "dm-header",
   }
}

/// The query that reads the account's settings out of the cache, for
/// [`UserSettings`].
pub const USER_SETTINGS: &str = "SELECT v FROM user_settings_proto WHERE k = 'settings.preloaded'";

/// The account's `PreloadedUserSettings` protobuf, as the cache keeps it.
/// A field the protobuf leaves out reads as `None`.
pub struct UserSettings<'a>(&'a [u8]);

impl<'a> UserSettings<'a> {
   #[must_use]
   pub const fn new(proto: &'a [u8]) -> Self {
      Self(proto)
   }

   /// `localization.locale`, like `en-US`.
   #[must_use]
   pub fn locale(&self) -> Option<&'a str> {
      let value = message(self.0, 12).and_then(|localization| message(localization, 1))?;
      str::from_utf8(message(value, 1)?).ok()
   }

   /// `status.show_current_game`, which Discord takes as on when unset.
   #[must_use]
   pub fn shows_current_game(&self) -> Option<bool> {
      let value = message(self.0, 11).and_then(|status| message(status, 3))?;
      Some(
         fields(value)
            .any(|(number, field)| number == 1 && matches!(field, Field::Varint(on) if on != 0)),
      )
   }
}

enum Field<'a> {
   Varint(u64),
   Bytes(&'a [u8]),
   Fixed,
}

/// The last length-delimited field `number` of `proto`, the one a reader
/// keeps.
fn message(proto: &[u8], number: u64) -> Option<&[u8]> {
   fields(proto)
      .filter_map(|(at, field)| {
         match field {
            Field::Bytes(bytes) if at == number => Some(bytes),
            _ => None,
         }
      })
      .last()
}

/// Each field of `proto` in order, stopping at the first that does not
/// decode.
fn fields(mut proto: &[u8]) -> impl Iterator<Item = (u64, Field<'_>)> {
   std::iter::from_fn(move || {
      let key = varint(&mut proto)?;
      let field = match key & 7 {
         0 => Field::Varint(varint(&mut proto)?),
         1 | 5 => {
            let width = if key & 7 == 1 { 8 } else { 4 };
            proto = proto.get(width..)?;
            Field::Fixed
         },
         2 => {
            let len = usize::try_from(varint(&mut proto)?).ok()?;
            let (bytes, rest) = proto.split_at_checked(len)?;
            proto = rest;
            Field::Bytes(bytes)
         },
         _ => return None,
      };
      Some((key >> 3, field))
   })
}

fn varint(proto: &mut &[u8]) -> Option<u64> {
   let mut value = 0u64;
   for shift in (0..64).step_by(7) {
      let (&byte, rest) = proto.split_first()?;
      *proto = rest;
      value |= u64::from(byte & 0x7F) << shift;
      if byte < 0x80 {
         return Some(value);
      }
   }
   None
}
