//! What a platform crate gives the core: its HTTP stack, its view of
//! Phoenix's cache, its share of the `phoenix` API and its way of telling the
//! user things. `phoenix-runtime-mobile` and `phoenix-runtime-desktop`
//! implement it and pass it to [`crate::start`].

use std::{
   ffi::c_void,
   path::Path,
   str::FromStr,
   sync::Arc,
   time::Instant,
};

use phoenix_hook::image::Image;
use serde::{
   Deserialize,
   Serialize,
};
use rquickjs::{
   Ctx,
   Object,
};

use crate::{
   account::FrontAccount,
   discord::{
      Authorization,
      DiscordError,
   },
   fetch::{
      FetchError,
      Request,
      Response,
   },
   permissions::Permissions,
   remote,
   store::{
      Rows,
      StoreError,
   },
   update::{
      LoaderUpdates,
      Slot,
      Update,
   },
};

/// A Discord build and the `web/discord.json` `distros` key of the client
/// running it, `linux-aarch64`.
#[derive(Clone, Debug)]
pub struct DiscordBuild {
   pub build:  String,
   pub distro: &'static str,
}

/// Where a wasm plugin's button goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MountSlot {
   ComposerActions,
   /// The account row at the foot of the channel list, ahead of Mute.
   /// Desktop only.
   AccountActions,
   HeaderActions,
   ServerList,
   /// Beside the search bar in the GIF picker.
   GifPicker,
}

#[derive(Clone, Debug)]
pub enum IconSpec {
   /// A Mana icon by its name in the running build.
   Mana(String),
   Svg(String),
   Url(String),
}

/// A wasm plugin's button, as the platform draws it.
#[derive(Clone, Debug)]
pub struct ButtonSpec {
   pub label:    String,
   pub icon:     Option<IconSpec>,
   /// `Danger` draws an icon button in the theme's danger color.
   pub style:    ButtonStyle,
   /// Drawn in the accent tint, like a toggle that is on.
   pub active:   bool,
   pub disabled: bool,
   /// Rows the button opens as a dropdown instead of sending `press`, from the node's `toggle`
   /// children. Only the GIF picker draws them.
   pub menu:     Vec<MenuEntry>,
}

/// A row in a mounted button's dropdown, sending `toggled` to `tag` when pressed.
#[derive(Clone, Debug)]
pub struct MenuEntry {
   pub label: String,
   pub on:    bool,
   pub tag:   u32,
}

/// A bar filled to `value` (0 to 1), with `start` and `end` under its ends.
#[derive(Clone, Debug)]
pub struct ProgressSpec {
   pub value: f32,
   pub start: String,
   pub end:   String,
}

/// A button on a wasm plugin's user panel. A press reaches
/// [`crate::wasm_button_pressed`] with its `id`.
#[derive(Clone, Debug)]
pub struct PanelButtonSpec {
   pub id:     u64,
   pub label:  String,
   pub icon:   Option<IconSpec>,
   pub active: bool,
}

/// A wasm plugin's panel above the account row, as the platform draws it.
#[derive(Clone, Debug)]
pub struct PanelSpec {
   /// Drawn square before the title and subtitle.
   pub image:    Option<String>,
   pub title:    String,
   pub subtitle: String,
   pub progress: Option<ProgressSpec>,
   pub buttons:  Vec<PanelButtonSpec>,
}

/// Why the platform could not do what a wasm plugin asked.
#[derive(Clone, Copy, Debug)]
pub enum UiRefusal {
   NotOnThisPlatform,
   NotFoundInThisBuild,
   Failed,
}

/// A switch that stays on while any plugin holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tweak {
   HideFriendRequestCount,
   HideMessageRequestCount,
   KeepDmCalls,
   NoAfkMove,
   SaveAvatars,
   FavoriteMedia,
   CollapseChannels,
   /// Keeps the profile popout's role list drawn whole.
   ExpandProfileRoles,
   StayAfterForward,
   /// Stops F1 from opening Discord's help page.
   NoF1,
   /// Pressing a mention of a user Discord has not loaded fetches their profile.
   OpenUnloadedUsers,
   /// Every reaction added goes out as a super reaction.
   SuperReactions,
   /// The compositor draws the window's titlebar and frame.
   NativeTitlebar,
   NoHaptics,
   SpotifyKeepPlayingInVoice,
   SpotifyKeepActivityWhenIdle,
   UnlockStreamQuality,
   /// Wheel scrolling in the message and DM lists goes GPUI's line height per
   /// line, as Settings does, in place of a fixed 53/3 px. Linux only.
   WheelLineHeight,
   /// New and deleted messages appear and disappear without fading.
   NoAnimationMessageFade,
   /// In a message box Enter starts a new line and Ctrl+Enter sends.
   CtrlEnterSend,
   /// A GIF chosen in the picker goes into the message box instead of being
   /// sent.
   GifPaste,
   /// The message hover bar shows this many quick reactions.
   QuickReactions(u8),
   /// Discord's own sounds play at this percentage of their volume.
   SoundVolume(u8),
}

/// The name of [`Tweak::QuickReactions`] before its count, like
/// `quick-reactions-5`.
const QUICK_REACTIONS: &str = "quick-reactions-";
const SOUND_VOLUME: &str = "sound-volume-";

/// The names wasm plugins take tweaks by, in `tweaks.take`.
impl FromStr for Tweak {
   type Err = ();

   fn from_str(name: &str) -> Result<Self, ()> {
      Ok(match name {
         "hide-friend-request-count" => Self::HideFriendRequestCount,
         "hide-message-request-count" => Self::HideMessageRequestCount,
         "keep-dm-calls" => Self::KeepDmCalls,
         "no-afk-move" => Self::NoAfkMove,
         "save-avatars" => Self::SaveAvatars,
         "favorite-media" => Self::FavoriteMedia,
         "collapse-channels" => Self::CollapseChannels,
         "expand-profile-roles" => Self::ExpandProfileRoles,
         "stay-after-forward" => Self::StayAfterForward,
         "no-f1" => Self::NoF1,
         "open-unloaded-users" => Self::OpenUnloadedUsers,
         "super-reactions" => Self::SuperReactions,
         "native-titlebar" => Self::NativeTitlebar,
         "no-haptics" => Self::NoHaptics,
         "spotify-keep-playing-in-voice" => Self::SpotifyKeepPlayingInVoice,
         "spotify-keep-activity-when-idle" => Self::SpotifyKeepActivityWhenIdle,
         "unlock-stream-quality" => Self::UnlockStreamQuality,
         "wheel-line-height" => Self::WheelLineHeight,
         "no-animation-message-fade" => Self::NoAnimationMessageFade,
         "ctrl-enter-send" => Self::CtrlEnterSend,
         "gif-paste" => Self::GifPaste,
         _ => {
            if let Some(percent) = name.strip_prefix(SOUND_VOLUME) {
               return percent.parse().map(Self::SoundVolume).map_err(drop);
            }
            let count = name.strip_prefix(QUICK_REACTIONS).ok_or(())?;
            return count.parse().map(Self::QuickReactions).map_err(drop);
         },
      })
   }
}

/// Where a wasm plugin's decorator draws, and what an item's id names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoration {
   /// Under a message's content, by message id.
   MessageContent,
   /// After a message's timestamp, by message id.
   MessageHeader,
   /// A message's body text, which a decorator's tint mixes into, by message
   /// id.
   MessageText,
   /// After a name in the member and DM lists, by user id.
   MemberName,
   /// After the author's name in message headers, by user id.
   AuthorName,
   /// Before a channel's name, by channel id.
   ChannelStart,
   /// At a channel row's end, by channel id.
   ChannelEnd,
   /// A row of a server's tooltip, by server id.
   ServerTooltip,
   /// A titled section on phone profiles, by user id.
   ProfileSection,
   /// Under a message's content like [`Self::MessageContent`], its text
   /// taken as Discord markup in the message's server and channel.
   MessageContentMarkup,
   DmHeader,
}

/// An icon a decoration draws, filled with `color` (32-bit ARGB). Phones show
/// `uri` as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glyph {
   /// SVG sources, one unless it animates.
   pub frames:   Vec<String>,
   pub frame_ms: u32,
   pub color:    Option<u32>,
   pub uri:      Option<String>,
}

/// One run of what a wasm decorator drew. Colors are 32-bit ARGB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
   pub text:  String,
   pub color: Option<u32>,
   pub icons: Vec<Glyph>,
}

/// What one wasm decorator drew for one item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
   pub priority: i32,
   pub pieces:   Vec<Piece>,
   pub tint:     Option<u32>,
}

impl Rendered {
   /// The pieces' text as one run, for places that draw one.
   #[must_use]
   pub fn text(&self) -> String {
      self.pieces.iter().map(|piece| piece.text.as_str()).collect()
   }

   /// The first piece's color, for places that draw one run.
   #[must_use]
   pub fn color(&self) -> Option<u32> {
      self.pieces.iter().find_map(|piece| piece.color)
   }

   pub fn icons(&self) -> impl Iterator<Item = &Glyph> {
      self.pieces.iter().flat_map(|piece| &piece.icons)
   }
}

/// A wasm plugin's decorator, as platforms see it.
#[derive(Clone, Debug)]
pub struct WasmDecorator {
   pub id:         u64,
   pub plugin:     String,
   pub decoration: Decoration,
   pub priority:   i32,
   /// A profile section's heading, empty at other decorations.
   pub title:      String,
}

/// A GPUI key name held with Ctrl or Alt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutSpec {
   pub key:   Arc<str>,
   pub ctrl:  bool,
   pub shift: bool,
   pub alt:   bool,
}

impl ShortcutSpec {
   /// How the keys read on a settings page and as a shortcut setting saves
   /// them, like `Ctrl+Shift+T`.
   #[must_use]
   pub fn label(&self) -> String {
      let mac = cfg!(target_os = "macos");
      let mut parts = Vec::new();
      if self.ctrl {
         parts.push(if mac { "Cmd" } else { "Ctrl" }.to_owned());
      }
      if self.alt {
         parts.push(if mac { "Option" } else { "Alt" }.to_owned());
      }
      if self.shift {
         parts.push("Shift".to_owned());
      }
      let mut chars = self.key.chars();
      parts.push(
         chars
            .next()
            .map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect()),
      );
      parts.join("+")
   }

   /// Reads a [`Self::label`] back in any case, `None` without one key or
   /// without Ctrl or Alt.
   #[must_use]
   pub fn parse(text: &str) -> Option<Self> {
      let (mut ctrl, mut shift, mut alt, mut key) = (false, false, false, None);
      for part in text.split('+') {
         match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "cmd" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            "" => return None,
            other => {
               if key.replace(other.to_owned()).is_some() {
                  return None;
               }
            },
         }
      }
      (ctrl || alt).then(|| {
         Some(Self {
            key: key?.into(),
            ctrl,
            shift,
            alt,
         })
      })?
   }
}

/// A wasm plugin's profile tab, as platforms see it.
#[derive(Clone, Debug)]
pub struct WasmTab {
   pub id:       u64,
   pub plugin:   String,
   pub title:    String,
   pub priority: i32,
}

/// A wasm plugin's page: its title and the node tree it built.
#[derive(Clone, Debug)]
pub struct PageSpec {
   pub title:  String,
   pub root:   PageNode,
   /// Set when the plugin opened it as a dialog.
   pub dialog: Option<DialogSpec>,
}

/// What makes a page a dialog.
#[derive(Clone, Debug)]
pub struct DialogSpec {
   pub subtitle: Option<String>,
   pub size:     DialogSize,
   /// Its buttons go in the footer in place of Close.
   pub footer:   Option<PageNode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogSize {
   Small,
   Medium,
   Large,
}

/// One node of a page. `key` names it in [`PageEvent`]s.
#[derive(Clone, Debug)]
pub struct PageNode {
   pub key:      u32,
   pub kind:     PageKind,
   pub children: Vec<Self>,
}

/// One entry of a select.
#[derive(Clone, Debug)]
pub struct SelectEntry {
   pub value: String,
   pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
   None,
   Xs,
   Sm,
   Md,
   Lg,
   Xl,
}

impl Space {
   /// In logical pixels, Discord's spacing scale.
   #[must_use]
   pub const fn px(self) -> f32 {
      match self {
         Self::None => 0.0,
         Self::Xs => 4.0,
         Self::Sm => 8.0,
         Self::Md => 12.0,
         Self::Lg => 16.0,
         Self::Xl => 24.0,
      }
   }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
   Start,
   Center,
   End,
   Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextStyle {
   Body,
   Muted,
   Heading,
   Label,
   Code { highlight: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonStyle {
   Primary,
   Secondary,
   Ghost,
   Pill,
   Icon,
   Danger,
}

#[derive(Clone, Debug)]
pub enum PageKind {
   Row {
      gap:   Space,
      align: Align,
      wrap:  bool,
   },
   Column {
      gap:   Space,
      align: Align,
   },
   Text {
      text:  String,
      style: TextStyle,
      /// 0xRRGGBB.
      color: Option<u32>,
   },
   Button {
      label:    String,
      icon:     Option<IconSpec>,
      style:    ButtonStyle,
      active:   bool,
      disabled: bool,
   },
   Input {
      text:        String,
      placeholder: String,
      search:      bool,
      multiline:   bool,
   },
   Scroll {
      max_height: Option<u32>,
      columns:    u8,
   },
   Image {
      url:    String,
      width:  u32,
      height: u32,
   },
   Icon(IconSpec),
   Toggle {
      label: String,
      on:    bool,
   },
   Divider,
   /// Picks report [`PageEvent::Typed`] with the entry's value.
   Select {
      entries:  Vec<SelectEntry>,
      selected: Option<String>,
   },
   /// Discord's segmented control. Picks report [`PageEvent::Typed`] like a
   /// select.
   Segmented {
      entries:  Vec<SelectEntry>,
      selected: Option<String>,
   },
   /// Discord's progress bar, `value` from 0 to 1, `label` for screen readers.
   Progress {
      value: f32,
      label: String,
   },
   /// Discord's slider over `min..=max` in `step`s, at `value`. A drag
   /// reports [`PageEvent::Typed`] with the value as a decimal.
   Slider {
      min:   f32,
      max:   f32,
      step:  f32,
      value: f32,
      marks: Vec<SliderMark>,
   },
   /// A radio group. Picks report [`PageEvent::Typed`] like a select.
   Radio {
      entries:  Vec<SelectEntry>,
      selected: Option<String>,
   },
   /// A checkbox and its label. Clicks report [`PageEvent::Toggled`].
   Checkbox {
      label:   String,
      checked: bool,
   },
   /// Discord's text badge, filled with `color` (0xRRGGBB) or the theme's.
   Badge {
      text:  String,
      color: Option<u32>,
   },
}

/// A tick under a [`PageKind::Slider`].
#[derive(Clone, Debug, PartialEq)]
pub struct SliderMark {
   pub value: f32,
   pub label: Option<String>,
}

/// A page control only the client's own component draws, which a platform
/// offers where it has that component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageControl {
   Segmented,
   Progress,
   Slider,
   Radio,
   Checkbox,
   Badge,
}

/// What the user did on a wasm plugin's page.
#[derive(Clone, Debug)]
pub enum PageEvent {
   Pressed(u32),
   Toggled(u32, bool),
   Typed(u32, String),
   Dismissed,
}

/// A row in a menu or a picker.
#[derive(Clone, Debug)]
pub struct ChoiceSpec {
   pub label:  String,
   pub icon:   Option<IconSpec>,
   pub danger: bool,
}

impl ChoiceSpec {
   /// A row without an icon.
   #[must_use]
   pub fn new(label: &str, danger: bool) -> Self {
      Self {
         label: label.to_owned(),
         icon: None,
         danger,
      }
   }
}

/// Which context menu a plugin's row belongs in. Every menu but the
/// message one is Desktop only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuTarget {
   /// The message menu, which every platform has.
   Message,
   /// A person, wherever one is right clicked.
   User,
   /// A channel in the server's channel list.
   Channel,
   /// A server in the server list.
   Guild,
}

/// A wasm plugin's row in a context menu.
#[derive(Clone, Debug)]
pub struct WasmAction {
   pub id:          u64,
   pub plugin:      String,
   pub row:         ChoiceSpec,
   pub priority:    i32,
   /// Shown only where [`crate::wasm_action_asked`] (or, for the other
   /// menus, [`crate::wasm_menu_asked`]) answers `Some(true)`.
   pub conditional: bool,
   /// A submenu on Desktop.
   pub children:    Vec<ChoiceSpec>,
   /// Which menu it sits in.
   pub target:      MenuTarget,
}

/// A wasm plugin's row in the menu a GIF in the GIF picker opens.
#[derive(Clone, Debug)]
pub struct WasmGifAction {
   pub id:     u64,
   pub plugin: String,
   pub row:    ChoiceSpec,
}

/// The GIF a picker menu row was pressed on.
#[derive(Clone, Debug)]
pub struct PickedGif {
   /// What sending it posts, like a Tenor page.
   pub url:    String,
   /// The animated picture the picker draws, when the platform saw it drawn.
   pub src:    Option<String>,
   pub width:  u32,
   pub height: u32,
}

/// A row in the message box's `:` autocomplete.
#[derive(Clone, Debug)]
pub struct Completion {
   /// What the text after `:` matches by prefix, like `jolly`.
   pub name:   String,
   /// What picking it puts in the message box, like `:jolly:`.
   pub insert: String,
}

/// A wasm plugin's rows in the message box's `:` autocomplete.
#[derive(Clone, Debug)]
pub struct WasmCompletions {
   pub id:     u64,
   pub plugin: String,
   pub rows:   Vec<Completion>,
}

/// Why a theme or font change did not happen.
#[derive(Clone, Debug)]
pub enum LookError {
   NotOnThisPlatform,
   Failed(String),
}

/// A `.theme.css` or `.theme.json` file in the themes folder.
#[derive(Clone, Debug)]
pub struct ThemeInfo {
   pub file:        String,
   pub name:        String,
   pub description: Option<String>,
   pub author:      Option<String>,
}

/// Colors or fonts a wasm plugin sets, taken back by the id it set them with.
#[derive(Clone, Debug)]
pub enum Look {
   ThemeFile(String),
   ThemeCss(String),
   Fonts { main: String, mono: String },
}

/// A picker under the message box whose presses plugins take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
   Emoji,
   Sticker,
}

/// What a double tap on a message starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
   Reply,
   Edit,
}

/// Keyboard state captured before dispatching a desktop double click.
#[derive(Clone, Copy, Debug, Default)]
pub struct TapModifiers {
   pub ctrl:  bool,
   pub shift: bool,
}

/// What a phone draws in place of gg sans.
#[derive(Clone, Copy, Debug)]
pub enum Face {
   Discord,
   System,
   Imported,
}

/// A hold a platform handed out, which it takes back by the same value.
#[derive(Clone, Copy, Debug)]
pub enum Holding {
   Tweak(u64),
   Hidden(u64),
}

/// What the user has open.
#[derive(Clone, Debug, Default)]
pub struct Here {
   pub channel: Option<String>,
   pub guild:   Option<String>,
   pub me:      Option<String>,
}

/// Something the user should hear about outside the settings page.
pub enum Notice<'a> {
   /// The site has a newer loader or newer plugins.
   UpdateAvailable(&'a Update),
   /// Plugins updated in place.
   PluginsUpdated(&'a [String]),
}

/// A picture on a plugin's banner, like an avatar or a server icon.
#[derive(Clone, Copy, Debug)]
pub struct BannerPicture<'a> {
   /// An `https` URL the plugin may load images from.
   pub url:   &'a str,
   /// A circle, else a square with rounded corners.
   pub round: bool,
}

/// Why the platform could not register a wasm slash command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandRefusal {
   NotOnThisPlatform,
   Taken,
}

/// A wasm plugin's registered slash command.
#[derive(Clone, Debug)]
pub struct WasmCommand {
   pub id:          u64,
   pub name:        String,
   pub description: String,
   pub icon:        Option<IconSpec>,
   pub plugin:      String,
   /// What `declare` declared, or `None` for a `register`ed command, which
   /// takes the text typed after its name.
   pub parameters:  Option<Vec<crate::arguments::Parameter>>,
   /// The subcommands it declared, run by the path after its name, none for
   /// a command without.
   pub subcommands: Vec<crate::arguments::Subcommand>,
}

/// What a wasm slash command left to do once its reply was shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
   Nothing,
   Send(String),
}

pub trait Platform: Sync {
   /// Sends `request` through the platform's own HTTP stack.
   fn send(&self, request: &Request) -> Result<Response, FetchError>;

   /// Runs `sql` with `args` bound to its `?`s over the cache at `database`.
   fn query(&self, database: &Path, sql: &str, args: &[String]) -> Result<Rows, StoreError>;

   /// Sends `method path` with Phoenix's session headers and waits for the
   /// answer.
   fn discord(
      &self,
      method: &str,
      path: &str,
      headers: Vec<(String, String)>,
      body: Vec<u8>,
   ) -> Result<Response, DiscordError>;

   /// Opens Phoenix's `OAuth2` authorize flow and returns the redirect URL.
   fn authorize(&self, request: &Authorization) -> Result<String, DiscordError>;

   /// Marks each server in `guilds` read the way the client's own Mark As
   /// Read does.
   fn mark_read(&self, _guilds: &[u64]) -> Result<(), DiscordError> {
      Err(DiscordError::NotOnThisPlatform)
   }

   /// The account in front, on a platform that keeps several signed in at
   /// once. Plugin hooks ask from Discord's own threads, so it reads only
   /// what the platform already holds and never calls into Discord.
   fn front_account(&self) -> FrontAccount {
      FrontAccount::Untracked
   }

   /// The OS and CPU plugins are matched against, as `std::env::consts`
   /// names them.
   fn host(&self) -> (&'static str, &'static str) {
      (std::env::consts::OS, std::env::consts::ARCH)
   }

   /// Keeps the platform's own JS state in `ctx`'s userdata.
   fn init(&self, ctx: &Ctx<'_>) -> rquickjs::Result<()>;

   /// Adds the platform's namespaces to a plugin's `phoenix` object, the
   /// ones `permissions` grants.
   fn api<'js>(
      &self,
      ctx: &Ctx<'js>,
      plugin: &str,
      permissions: &Permissions,
      api: &Object<'js>,
      messages: &Object<'js>,
   ) -> rquickjs::Result<()>;

   /// Adds what only the console prompt's `phoenix` object gets.
   fn console<'js>(&self, _ctx: &Ctx<'js>, _phoenix: &Object<'js>) -> rquickjs::Result<()> {
      Ok(())
   }

   /// Drops what `plugin` registered with the platform.
   fn unload(&self, ctx: &Ctx<'_>, plugin: &str);

   /// Starts the staff unlock against `image`.
   fn staff(&self, image: &'static Image<'static>);

   /// Runs first in every gateway handler call, with the store it received.
   fn gateway(&self, store: *mut c_void);

   /// Hands a queued gateway event to every open gateway until `expires`, where
   /// the platform can, instead of waiting for the next dispatch.
   fn deliver(&self, _event: &str, _data: &str, _expires: Instant) {}

   /// A plugin hook changed the text of a message from `original` to `shown`.
   fn rewritten(&self, _original: String, _shown: String) {}

   /// Runs before the plugins load, with phoenix's home directory.
   fn before_plugins(&self, _home: &Path) {}

   /// Runs once the plugins loaded. `first_run` is true when the user had no
   /// saved choices yet.
   fn started(&self, first_run: bool, plugins: &[String]);

   /// A plugin was turned on or off, installed, or removed after the start.
   fn plugins_changed(&self) {}

   /// Redraws the settings pages, after what they show changed.
   fn refresh(&self);

   /// A line was logged by the module `target`.
   fn logged(&self, _target: &str) {}

   fn toast(&self, message: &str);

   fn notify(&self, notice: Notice<'_>);

   /// Shows plugin `plugin`'s banner, closing it after a few seconds unless
   /// `sticky`, with `picture` on its left where the platform draws one.
   fn banner(
      &self,
      _plugin: &str,
      _title: &str,
      _body: Option<&str>,
      _sticky: bool,
      _picture: Option<BannerPicture<'_>>,
   ) {
   }

   /// The Discord build this runs in, as `web/discord.json` and the site's
   /// `discord_loaders` name it, when the platform reads one.
   fn discord_build(&self) -> Option<DiscordBuild> {
      None
   }

   /// What replaces the running loader with the site's newer one.
   fn loader_updates(&self) -> LoaderUpdates {
      LoaderUpdates::ByHand
   }

   /// How the user gets a newer loader when [`Self::loader_updates`] is
   /// [`LoaderUpdates::ByHand`].
   fn loader_update_hint(&self) -> &'static str {
      "restart Kittycord to update"
   }

   /// Installs the site's loader `version`, with `update`'s plugins, and
   /// releases `slot` when done.
   fn update_loader(&self, _slot: Slot, _version: &str, _update: &Update) {}

   /// Answers a debug shell request the core does not know.
   fn route(&self, _request: &remote::Request) -> Option<remote::Reply> {
      None
   }

   /// The endpoints [`Self::route`] answers, for the debug shell's help.
   fn routes(&self) -> &'static str {
      ""
   }

   /// What support asks about this device and Discord first, as labeled
   /// lines for `/debug`.
   fn about(&self) -> Vec<(&'static str, String)> {
      Vec::new()
   }

   /// Adds or replaces the wasm button `id` in `slot`. A press reaches
   /// [`crate::wasm_button_pressed`].
   fn mount_button(
      &self,
      _plugin: &str,
      _slot: MountSlot,
      _id: u64,
      _button: &ButtonSpec,
   ) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Redraws the mounted wasm button `id` in place.
   fn update_button(&self, _id: u64, _button: &ButtonSpec) {}

   fn unmount(&self, _id: u64) {}

   /// Draws the picture at `url`, an `http(s)` URL the plugin may load, in
   /// place of server folder `folder`'s icons as picture `id`, until
   /// [`Self::unmount`] takes `id` down. The latest picture for a folder
   /// shows.
   fn set_folder_icon(&self, _id: u64, _folder: u64, _url: &str) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Takes `shortcut` from Discord as wasm shortcut `id`. A press reaches
   /// [`crate::wasm_button_pressed`].
   fn add_shortcut(&self, _id: u64, _shortcut: ShortcutSpec) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   fn remove_shortcut(&self, _id: u64) {}

   /// Whether this platform can draw wasm user panels now.
   fn user_panels(&self) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Draws wasm user panel `id` as `panel`, adding it the first time, or
   /// hides it with `None`.
   fn show_user_panel(&self, _id: u64, _panel: Option<&PanelSpec>) {}

   fn remove_user_panel(&self, _id: u64) {}

   /// Opens wasm page `id`. What the user does there reaches
   /// [`crate::wasm_page_event`].
   fn open_page(&self, _id: u64, _page: &PageSpec) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Redraws open page `id` from `page`.
   fn update_page(&self, _id: u64, _page: &PageSpec) {}

   fn close_page(&self, _id: u64) {}

   fn here(&self) -> Here {
      Here::default()
   }

   fn insert_composer(&self, _text: &str) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Registers a wasm plugin's slash command with the platform's `/` list.
   fn command_added(&self, _command: &WasmCommand) -> Result<(), CommandRefusal> {
      Err(CommandRefusal::NotOnThisPlatform)
   }

   fn command_removed(&self, _id: u64) {}

   fn copy(&self, _text: &str) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   fn open_url(&self, _url: &str) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Holds `tweak` for plugin `plugin`.
   fn take(&self, _plugin: &str, _tweak: Tweak) -> Result<Holding, UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Hides the views with accessibility id `id` for plugin `plugin`.
   fn hide(&self, _plugin: &str, _id: &str) -> Result<Holding, UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   fn let_go(&self, _holding: Holding) {}

   /// Turns double taps on messages on or off. On, each reaches [`crate::wasm_double_tap`].
   fn double_taps(&self, _on: bool) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Turns voice channel join interception on or off. On, each user-initiated
   /// join reaches [`crate::wasm_voice_join`].
   fn voice_joins(&self, _on: bool) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Whether wasm plugins take `picker`'s presses, through
   /// [`crate::wasm_emoji_pick`] and [`crate::wasm_sticker_pick`].
   fn pickers(&self, _picker: Picker, _on: bool) {}

   fn themes(&self) -> Result<Vec<ThemeInfo>, LookError> {
      Err(LookError::NotOnThisPlatform)
   }

   /// Shows `look` until [`Self::drop_look`] with the same `id`, or a newer look of its kind.
   fn set_look(&self, _id: u64, _look: &Look) -> Result<(), LookError> {
      Err(LookError::NotOnThisPlatform)
   }

   fn drop_look(&self, _id: u64) {}

   fn open_themes_folder(&self) -> Result<(), LookError> {
      Err(LookError::NotOnThisPlatform)
   }

   fn font_families(&self) -> Result<Vec<String>, LookError> {
      Err(LookError::NotOnThisPlatform)
   }

   /// Asks for a font file and keeps it as plugin `plugin`'s. Blocks.
   fn import_font(&self, _plugin: &str) -> Result<bool, LookError> {
      Err(LookError::NotOnThisPlatform)
   }

   /// Blocks.
   fn set_face(&self, _plugin: &str, _face: Face) -> Result<(), LookError> {
      Err(LookError::NotOnThisPlatform)
   }

   fn restart(&self) -> Result<(), LookError> {
      Err(LookError::NotOnThisPlatform)
   }

   /// What a native library's `query` asks the platform, like a locator's
   /// result as JSON. `None` for what the platform doesn't know.
   fn native_query(&self, _what: &str) -> Option<String> {
      None
   }

   /// Message `id` as JSON, as the client last drew it, for messages its
   /// cache never stored. `None` sends `stores.find-message` to the cache.
   fn drawn_message(&self, _id: u64) -> Option<Arc<str>> {
      None
   }

   /// Asks every visible window for a frame, for a native library drawing
   /// something that moves.
   fn request_frames(&self) {}

   /// Keeps visible windows presenting on every display refresh (turning off
   /// GPUI's damage tracking, hooking `Window::present`, and running a frame
   /// pump) while `on`, or puts things back when `!on`. Returns whether this
   /// build supports it.
   fn animate_frames(&self, _on: bool) -> bool {
      false
   }

   /// From inside a window's draw: asks for that window to present again once
   /// `Window::present` finishes, without re-laying out its UI. When
   /// `pace_with_display`, Wayland chains the next frame on the compositor's
   /// frame callback instead of waiting for a timer.
   fn present_again(&self, _pace_with_display: bool) {}

   /// What `native::backdrop` answers or a plugin's native consent may have
   /// changed, so a theme counting on a background shader can show opaque
   /// while none draws. Runs off Discord's UI and render threads.
   fn backdrop_changed(&self) {}

   /// Shows a picker of `options`, or with `message` a dialog, and waits for
   /// the index picked, `None` when dismissed. Blocks, so call it off
   /// Discord's UI threads.
   fn choose(
      &self,
      _title: Option<&str>,
      _message: Option<&str>,
      _options: &[ChoiceSpec],
   ) -> Result<Option<u32>, UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Whether pages can hold `control`, drawn by the client's own component.
   fn page_control(&self, _control: PageControl) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   fn action_added(&self, _action: &WasmAction) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   fn action_removed(&self, _action: &WasmAction) {}

   /// Adds `action` to the GIF picker's menu. Pressing it reaches
   /// [`crate::wasm_gif_press`].
   fn gif_action_added(&self, _action: &WasmGifAction) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   fn gif_action_removed(&self, _action: &WasmGifAction) {}

   /// Adds `completions` to the message box's `:` autocomplete.
   fn completions_added(&self, _completions: WasmCompletions) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   fn completions_removed(&self, _id: u64) {}

   fn decorator_added(&self, _decorator: &WasmDecorator) {}

   fn decorator_removed(&self, _decorator: &WasmDecorator) {}

   /// Adds `tab` to profiles. Opening it reaches [`crate::wasm_tab_opened`].
   fn tab_added(&self, _tab: &WasmTab) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   fn tab_removed(&self, _tab: &WasmTab) {}

   /// Draws `page` as `tab`'s page on `user`'s profile, redrawn through
   /// [`Self::update_page`] and taken down through [`Self::close_page`].
   fn show_tab(
      &self,
      _tab: &WasmTab,
      _user: u64,
      _id: u64,
      _page: &PageSpec,
   ) -> Result<(), UiRefusal> {
      Err(UiRefusal::NotOnThisPlatform)
   }

   /// Forgets what `decorator` drew for item `id`, or for every item, and
   /// asks it again.
   fn redecorate(&self, _decorator: &WasmDecorator, _id: Option<u64>) {}
}

#[cfg(test)]
mod tests {
   use super::ShortcutSpec;

   #[test]
   fn a_shortcut_reads_back_what_its_label_says() {
      let spec = ShortcutSpec {
         key:   "t".into(),
         ctrl:  true,
         shift: true,
         alt:   false,
      };
      let label = spec.label();
      assert!(label.ends_with("+Shift+T"), "{label}");
      assert_eq!(ShortcutSpec::parse(&label), Some(spec));
      assert_eq!(
         ShortcutSpec::parse("alt + PageDown").map(|spec| spec.key),
         Some("pagedown".into())
      );
      for refused in ["", "T", "Shift+T", "Ctrl+", "Ctrl+A+B", "Ctrl++"] {
         assert_eq!(ShortcutSpec::parse(refused), None, "{refused}");
      }
   }
}
