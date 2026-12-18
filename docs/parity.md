# Plugin parity

How the plugins and plugin APIs here compare with the classic Kittycord web client. Checked by reading the code of both on 2026-12-16, not by running them, so a feature counted as there may still break in Phoenix.

- `parity`: everything the reference has is there.
- `partial`: the main purpose works, the listed features are missing.
- `stub`: name and settings only, or the main purpose does not work.

## APIs

7 at parity, 16 partial, 5 not ported. Gaps that need React, JSX, a DOM or Electron are left out. Notes for the APIs in the [plugin API README](../crates/kittycord-loader/src/plugin_api/README.md) come from it.

At parity: DataStore, HeaderBar, MemberListDecorators, MessageUpdater, Notices, PluginManager, Settings.

| Partial | Missing |
| --- | --- |
| AudioPlayer | audioProcessorFunctions not exported |
| Badges | name, detail, obtainedAt and rarity are never shown, reference adds plugin badges to the Badge Directory and that needs live checks here |
| ChatButtons | README Not Parity: chat "any" (isAnyChat) does not show in every composer; Kittycord Buttons submenu in the textarea context menu not showing. Needs Tested: action row on Linux and macOS |
| Commands | ATTACHMENT options always fail, plugin commands run as built-ins and Phoenix only splits attachments out for application commands; native option values not checked live |
| ContextMenu | relabeling native rows and the native row id field not checked live |
| MessageAccessories | native hook not on Windows arm64 or Linux arm64; on Intel macOS message content is not passed and it is not checked live |
| MessageDecorations | README Needs Tested: inline in the message header on Windows x64, Linux x64 and macOS arm64, above the message elsewhere; render returns UiNode trees instead of arbitrary JSX |
| MessagePopover | README Needs Tested: only the plugin buttons scroll, once wider than ten buttons instead of when the bar overflows the message; arrows jump instead of scrolling smoothly; tooltipText is text only and the tooltip events follow the pointer; ariaLabel is not read out; icons are bundled icon paths instead of components |
| NicknameIcons | README Needs Tested: native profile rendering on live Linux x64 and Apple Silicon macOS; account popout and DM sidebar coverage in Phoenix |
| Notifications | README Not Parity: desktop notifications Windows x64 only, no image, onClose never called; card hover pause and close button do not work on Windows. Needs Tested: timeout and log limit sliders; bottom right and card appearing while Phoenix is idle on Linux and macOS |
| ProfileSections | isSideBar is always false, the DM sidebar is not told apart from the popout; README Needs Tested: placement under Member Since in the popout and the DM sidebar on every platform |
| ServerList | README Not Parity: nudgeOnClick; tile shape and colour on hover and when selected on arm64; Questify selected state and Queue All Quests in the right click menu |
| SettingsSync | logger export missing |
| SurfaceClasses | box-shadow in style is dropped, Phoenix's BoxShadow layout not mapped yet |
| Themes | popout windows should get theme CSS through the shared hooks, not checked live |
| UserArea | README Needs Tested: orangeGlow; removeButtonTooltips on Linux and macOS |

Not ported: MessageEvents, ProfileCollections, Styles, UserSettingDefinitions, UserSettings. MessageEvents, Styles and UserSettings still have a reduced module in `plugins/shared/api` that plugins use, so a plugin built on one can be at parity.

## Plugins

355 plugins: 76 at parity, 157 partial, 120 stubs, 2 with no reference.

### At parity

advancedPermissions, altKrispSwitch, alwaysExpandProfiles, alwaysExpandRoles, autoDndWhilePlaying, autoJumpToMessage, autoZipper, baseDecoder, betterGifPicker, biggerStreamPreview, blockKrisp, bypassPinPrompt, bypassStatus, cleanerChannelGroups, clearURLs, clickableRoles, clientTheme, collapsibleUi, colorSighted, copyProfileColors, copyUserMention, copyUserURLs, duplicateCategory, fixFileExtensions, fontLoader, forceOwnerCrown, friendInvites, friendshipRanks, gifPaste, gifProviderSwitcher, googleThat, husk, ingtoninator, keyboardSounds, lastActive, messageLatency, messageNotifier, musicRichPresence, neverPausePreviews, noNitroUpsell, noPushToTalk, noRPC, notificationVolume, noTypingAnimation, overrideForumDefaults, pauseInvitesForever, pendingFriendRequest, pingNotifications, plainFolderIcon, polishWording, readAllNotificationsButton, repeatMessages, replyPingControl, secretRingTone, serverListIndicators, showMessageEmbeds, showResourceChannels, signature, silenceUsers, silentMessageToggle, spotifyShareCommands, statusWhileActive, steamStatusSync, stopAutoUnread, streamingCodecDisabler, translatePlus, unitConverter, unlimitedAccounts, unlockedAvatarZoom, unsuppressEmbeds, viewRaw, voiceDownload, voiceJoinMessages, volumeBooster, writeUpperCase, xsOverlay.

### Partial

| Plugin | Missing |
| --- | --- |
| accountPanelServerProfile | shows a text alert instead of the real server profile popout, left click on the account panel ignores prioritizeServerProfile, view item not disabled outside a guild |
| alwaysTrust | confirmModal setting not read (no own delete confirm modal, noDeleteSafety only skips the name check) |
| anonymiseFileNames | FixFileExtensions reverse extension mapping not applied when both are enabled |
| atSomeone | @someone autocomplete suggestion, @someone parsed as a mention in markdown |
| betterActivities | userPopout all activities in profile popout (carousel or list), allActivitiesStyle and hideTooltip not read, no activity tooltips on member list icons |
| betterBlockedUsers | skip blocked profile prompt, merging of consecutive blocked or ignored message groups, Show Profile opens a text alert instead of the real profile; search lives in plugin settings, not the blocked list |
| betterCommands | autoFillArguments not read, /refresh only fetches the command index over REST and does not refresh the client command cache (unclear), plugin filter variant is fake |
| betterForwards | dontFollowForwards and selfForward not read, attachment and embed picker in the forward modal, forward footer with source guild, client side NSFW block not bypassed (only rewrites the request, unclear it is reached) |
| betterGifAltText | only rewrites live gateway messages, not history or the image modal; for gifv embeds it sets the embed title instead of alt text (unclear whether Phoenix exposes alt text at all) |
| betterImageEditor | rememberCrop not applied (no crop zoom or position restore in the editor), originals not captured before cropping, shelf lives in plugin settings instead of the image editor |
| betterInvites | preview (lurk) discoverable servers by clicking the name, clickable inviter avatar to open profile; info is shown as an extra rich embed on live gateway messages only, not in the invite card |
| betterPlusReacts | emoji autocomplete after multiple plusses, unicode shortcodes like ++:smile: not resolved (only custom guild emoji names) |
| betterPollDetails | native vote counts and percentages not shown; counts are appended to answer text only for live gateway messages and vote events, not for polls loaded from history |
| betterRoleContext | items ask you to pick a role instead of acting on the right clicked role, member list role header context menu (copy role id), Edit Role opens a discord:// link instead of server role settings (unclear), View Role Icon copies or opens in browser instead of the image modal, role members shown as text alert |
| betterSessions | nothing changes in the real Devices panel (custom names, NEW badge, OS colored icon with platform badge, exact timestamp tooltip); these live in a plugin settings list instead; notification click does not open the sessions panel |
| betterTimeMention | no @time autocomplete rows to pick the timestamp format, text is rewritten on send with a fixed format instead |
| betterUploadButton | right click does not open the attach menu (single and double click are swapped instead) |
| betterYoutubeEmbeds | blockAds not read, fixBlockedEmbeds only rewrites embed URLs to youtube-nocookie and does not restore blocked players (unclear); description is a message accessory, not inside the embed |
| blockKeywords | only live gateway messages are filtered, messages loaded from history are not; matches are replaced with placeholder text instead of being collapsed like a blocked user message |
| blurNsfw | uses Phoenix media obscuring, so media is revealed by click rather than hover and blurAmount only toggles it on or off (no pixel radius) |
| cleanChannelName | original name not restored while editing the channel (cleaned name is in the data, so saving could rename it), Keep Original Name and ignoredChannels only apply after the next READY or channel update, no live revert |
| clientSideBlock | messages loaded from history are not filtered (only gateway events), hideVc drops the blocked users voice state instead of hiding the channel, blocked message count bar and mutual friends list not filtered |
| clipsEnhancements | extra clip durations, resolutions and framerates not added to clips settings, Clips settings link only shows a toast; RPC tagging is applied at upload time (unclear Phoenix uploads carry is_clip) |
| consoleShortcuts | channel, channelId, guild, guildId, messages follow the last gateway MESSAGE_CREATE or sent message instead of the selected channel (SelectedChannelStore unused); no find/findByProps/findStore/wp helpers, reload, restart, setExperiment, preEnable, fakeRender, testPatch, canonicalize helpers, switchBranch |
| contentWarning | uses spoiler markup on live MESSAGE_CREATE/UPDATE only, so loaded history is not blurred; hover reveal and onClick setting not implemented (onClick never read); embeds and attachments of flagged messages not blurred |
| copyFileContents | single message popover button copies only the first text attachment, other text attachments on the same message cannot be copied; no per-attachment or preview modal button |
| customCommands | unclear whether the tag response is sent as a reply to the pending reply and clears it as reference does; no MessageTags settings migration |
| customIdle | idle timeout only rewrites outgoing presence: values under 10 min cannot make Phoenix go idle earlier, and for longer values the blocked idle is never re-sent once the timeout passes (unclear); decoupling phone notification afk not done |
| customRPC | no toolbox actions (Show Custom RPC toggle, profile switcher) though toolboxActions exists; own activity buttons stay hidden on your profile (reference patch); no settings about/preview component |
| customSounds | no audio file upload, so the custom sound option can never be used (only existing stored files); soundpack list is hardcoded instead of read from Discord |
| dearrow | dearrow by default only applies to live MESSAGE_CREATE/UPDATE embeds, not messages loaded from history (those need the manual toggle); toggle is a popover button with no on/off state shown on the embed |
| declutter | only profile cosmetics (decorations, nameplates, effects, frames, clan tags, name styles) stripped from gateway payloads and boost bar; not read: alwaysShowUsername, shop/quests/library/family center above DMs, billing settings, gift button, unavailable emoji picker categories, audio menus, account popout badges/orbs/invisible warning; button tooltips only removed for plugin user-area buttons; REST-loaded history and profiles not decluttered |
| disableCameras | unclear match: reference forces self_video false in the RTC connection identify, port rewrites other users gateway voice states to self_video false, so their cameras may be hidden entirely instead of off by default and cannot be opened |
| downloadAllAttachments | no zip or file save: copies links and opens each attachment in the browser; non-media attachments skipped unless downloadAllFileTypes is on (reference only uses it to allow the original URL); button shown on messages without attachments |
| editUsers | avatar URL, banner URL, username colour and override role colour are saved but never applied; profile effect, nameplate and profile frame never applied; no local image upload or image backup export/import; no cosmetics from shop link or copy from another user; keepServerAvatar/keepServerBanner unused; overrides only hit live gateway payloads, not REST-loaded history or profiles |
| kittycordHelper | enable/disable plugin buttons only show an alert instead of toggling the plugin; plugin cards lack the enable toggle and settings of reference cards; unofficial guild warning modal missing; buttons only added for live MESSAGE_CREATE, not loaded history; VC support warning fires on send instead of channel select and opens the support channel externally |
| kittyTweaks | works: account standing button, no bullet points, no onboarding (gateway features), autocorrect menu toggle (label only, autoCorrect never applied to the editor); not implemented: noMirroredCamera, removeActivitySection, showYourOwnActivityButtons, forceRoleIcon, restoreFileDownloadButton, noModalAnimation, disableAdoptTagPrompt, disableHolidayNotifications, jsonGateway, hideVoiceIndicatorForMutedChannels, removeChannelSuggestions, showAllBadges, gifPickerTyping; /refresh-commands only reports a count and refreshes nothing |
| exitSounds | Set as global exit sound menu gets no sound id from the loader (event.value is item metadata), so it opens a manual entry modal instead of taking the right-clicked sound; server picked by typed ID rather than a searchable server list (unclear) |
| experiments | only sets the staff flag on your user in READY/USER_UPDATE, unclear whether Phoenix then exposes experiments or dev menus; toolbarDevMenu never read; no experiment search, treatment override, server assignment or dev:// experiment link fixes |
| exportMessages | openFileAfterExport setting never read (file not shown after export) |
| fakeNitro | disableEmbedPermissionCheck never read (no embed permission check either); APNG stickers not converted to GIF; nitro client gradient themes and custom app icons not unlocked; picker unlocking of locked emojis/stickers unclear; fake emoji/sticker transform only on live MESSAGE_CREATE/UPDATE, not loaded history; fake notices on transformed items missing |
| fastDeleteChannels | no trash icon on channel rows shown while the keybind is held; keyBind, reqCtrl, reqShift, reqAlt never read; delete goes through a context menu item and a confirm dialog instead of one click |
| favEmojiFirst | favorite emojis are not put first in emoji autocomplete (the plugin namesake); aliases are not offered in autocomplete, only expanded on send/edit; Set alias menu gets no clicked emoji from expression-picker (unclear target detection) |
| favoriteAnything | favorites kept in local DataStore instead of the synchronized Discord favorite GIFs protobuf; no per-attachment or per-embed star button, the message menu toggles every attachment at once; localThumbnails never read; GIF tab split and filtering favorites out of the GIF tab missing |
| fixImagesQuality | only rewrites proxy URLs in live MESSAGE_CREATE/UPDATE, not history loaded over REST; image modal original resolution not handled; freeze (animated=false) when unfocused not kept; unclear whether Phoenix keeps the rewritten URL or re-adds its own size params |
| followVoiceUser | moves by sending raw gateway op 4 instead of Phoenix voice channel selection, unclear whether Phoenix actually connects audio in the new channel (docs/plugin-api-needs.md marks it untested) |
| gameActivityToggle | does not change the synchronized showCurrentGame user setting, only filters game activities from this client presence, so other clients and the Discord setting are unaffected |
| ghosted | ghost icon is a nickname icon on the author instead of on the DM list entry and never shows for group DMs; ghosted users list is a text confirm dialog with only Clear All, no per DM clear button or click to open the DM |
| githubRepos | profile section is a generic button shown for every user instead of a repo preview with language icons; no GitHub profile tab with repo cards, org sub tabs or sort toggle; repos are a text dialog capped at 10 personal and 5 per org; showStars and showLanguage only affect that text |
| globalBadges | badges are built without description so they have no tooltip and no Copy Badge Name item; Join server button opens an external link instead of the invite modal; no CSP allow host notice |
| guildPickerDumper | saves each asset as a separate file in Downloads instead of one server-named zip; no gif fallback for apng stickers |
| hideAttachments | hidden messages fetched from history after start are not re-hidden (only cached messages and MESSAGE_CREATE or UPDATE are stripped); popover button shows on messages without media and does not switch to Show Media |
| hideChatButtons | only hides plugin chat bar buttons, native Discord buttons (gift, GIF, sticker, emoji, apps) stay visible |
| hideMessages | Hide DM does not remove the DM from the DM list, it drops new messages and typing in it instead; no show or hide hidden DMs toggle by the Direct Messages header; hidden messages remain as a [Hidden Message] placeholder instead of disappearing |
| hideServers | hiding strips the guild from READY so it only applies after a reconnect and unloads the whole server instead of hiding its icon, unhiding also needs a reconnect; server list indicator opens a text dialog without per server unhide buttons |
| hopOn | your own matching messages never trigger the URL, reference triggers on them |
| idleAutoRestart | no toolbox enable or disable item; scroll wheel does not count as activity |
| ignoreActivities | no toggle button on embedded activities in the app launcher; registered game menu item is unclear about which game was clicked and falls back to a picker of current activities; Import CustomRPC reads the live presence or clipboard instead of the CustomRPC app ID; does not re-enable game detection when un-ignoring |
| ignoreCalls | no Ignore button on the incoming call popup to dismiss a single ring |
| iLoveSpam | only clears the spammer flag on gateway events, messages and users fetched over REST (channel history, search, profiles) keep it; unclear whether that is enough for Phoenix to show them |
| imageLink | only rewrites live MESSAGE_CREATE and UPDATE events, messages loaded from channel history or search still hide the link; also edits message content with a zero width space instead of changing rendering |
| inRole | /inrole is a text command that shows a toast with up to 12 names instead of the members modal and has no role picker option; modal rows copy the ID instead of being mentions that open profiles; does not turn on developer mode for the role menu |
| invisibleChat | uses its own zero width XOR encoding instead of StegCloak, so messages are not compatible with reference InvisibleChat users; no hidden message indicator on messages; no decrypt modal to enter a password when saved passwords fail; popover button shows on every message |
| inviteDefaults | forces the values on every invite create request instead of setting the invite dialog defaults, so changes made in the dialog are overwritten and the dialog does not show the defaults |
| iRememberYou | users are kept in a flat list with only their last server instead of grouped per server; no avatars, click to open profile or View Profile item; capped at 1500 users so older entries are dropped; list lives in plugin settings instead of its own settings tab |
| jumpTo | jumps by opening a discord:// link through the OS handler, which on Windows and Linux may open normal Discord instead of navigating Phoenix (unclear); forum channel menu does not target the open forum post |
| jumpToTop | jumps by opening a discord:// link through the OS handler, which on Windows and Linux may open normal Discord instead of navigating Phoenix (unclear); button still shows on forum posts and only errors when clicked |
| keepCurrentChannel | does not navigate back automatically, only shows a notice whose Jump button opens a discord:// link through the OS handler (unclear if it reaches Phoenix); current channel is guessed from REST requests instead of channel selection; account switch still goes home |
| keywordNotify | no Keywords tab in the inbox popout, the match log is a text list in plugin settings instead of rendered messages; jump from the log goes through a link (unclear) |
| limitlessScreenshare | only unlocks the stream quality check; no resolution or FPS slider and no custom presets in the stream option or stream settings menus, so maxFPS, maxResolution, roundResolution and the preset lists are edited but never used |
| loginWithQR | no QR image decoding, cannot drop, choose or paste an image of the code, only a typed or pasted login link is accepted; no Scan QR Code entry in the settings sidebar |
| memberCount | no count on the server tooltip, toolTip setting not read; member list shows the guild wide online count instead of the current channel or thread member list count |
| messageBurst | the merged send is cancelled, which per the API leaves a failed message in the chat; replies are not detected (OutgoingMessage has no message_reference) so a reply gets merged into the previous message |
| messageLinkEmbeds | only messages arriving live over the gateway get previews, links in channel history get none; automod embed mode only changes the footer instead of the compact automod style; messageBackgroundColor only sets a fixed embed color |
| messageLogger | no Clear history button in the message popover; edit history modal only from a context menu item instead of clicking the edited marker |
| messageLoggerEnhanced | logged deleted and edited messages not re-added to chat after a refetch; images not downloaded or cached (only URLs kept), image cache and logs folder not selectable or openable; ignoreMutedGuilds, ignoreMutedCategories, ignoreMutedChannels and permanentlyRemoveLogByDefault declared but not read; no toolbox action |
| messageTranslate | only messages arriving over the gateway are translated, not history already loaded; no-orig mode cannot replace the message content, translation is shown in an accessory instead |
| micLoopbackTester | does not self deafen while in a voice channel and undeafen after |
| middleClickTweaks | middle click paste blocking not implemented, pasteScope not read, pasteThreshold only used as the link open window |
| moreCommands | imgtogif only replies that it is unavailable, friendcloud sends a text list instead of an avatar cloud image, uwuEverything setting not read |
| musicControls | Spotify playback controls and polling only on macOS through AppleScript, Windows and Linux fall back to presence data; no song, artist and album context menus (copy name or link, view cover), no volume slider, no lyrics context menu (copy lyric, provider switch) or lyrics modal |
| mutualGroupDMs | no mutual groups tab with count in the profile, list is plain text in a dialog, only the most recent group can be opened, no group icons |
| newGuildSettings | voiceChannels (hide names in voice channels) not read, no Apply NewGuildSettings to Folder menu item |
| newPluginsManager | only detects plugins that are enabled or registered commands, UI or badges, so new disabled plugins are likely missed (unclear); no new settings detection, no plugin cards with descriptions, no required or dependency locking, no restart prompt |
| noBlockedMessages | only gateway MESSAGE_CREATE and MESSAGE_UPDATE are filtered, messages loaded from history are not hidden; thread starter regrouping not done; BlockKeywords ignoreBlockedMessages integration missing |
| noF1 | F1 is only suppressed on macOS through the AppKit sendEvent hook, not on Windows or Linux |
| noMaskedUrlPaste | does not change paste over selected text; only unmasks links whose label is itself a URL on send and edit, a masked link with plain selected text as label is kept |
| noMosaic | inlineVideo only registers web class CSS, unclear it has any effect on Phoenix, videos not played inline |
| noPendingCount | hides the incoming friend requests themselves (dropped from READY and RELATIONSHIP_ADD) instead of only the count; message requests are turned into normal DMs instead of keeping the requests tab and hiding only the badge |
| noReplyMention | applied at send by rewriting allowed_mentions, so the reply mention toggle does not show the default and a manual toggle is overridden; dmMentionToggle not read |
| noRoleHeaders | native header hook is refused on the current canary build because the row renderer signature changed, so headers likely still show there; the CSS fallback targets web classes |
| noServerEmojis | strips all guild emojis from gateway payloads, which removes them everywhere (picker, rendering) not only autocomplete; currentServer option does nothing |
| noSystemBadge | only the macOS Dock badge is suppressed; Windows taskbar overlay and tray icon badge and Linux badge not handled |
| notificationTitle | does not change Phoenix's own notification; sends a second notification with its own rules that ignore mutes, channel notification settings and window focus, so duplicates are likely; reply title not localized |
| onePingPerDM | repeat messages get the silent flag, which also drops their desktop notification instead of only the sound; alwaysPlaySound plays its own sound on top of Phoenix's instead of only when sounds are disabled; unread state not seeded from read state |
| openInMpv | openOnClick not read, no Open in mpv hover button on video attachments; message menu item shows on every message and opens the first media of the message, not the clicked one |
| orbolayBridge | no speaking updates; streamer mode always sent as off; mute, deafen and disconnect are sent as raw gateway voice state ops, unclear that Phoenix's own mic and UI follow, and no sound effect |
| permissionsViewer | no right-click menu on roles and users in the modal (copy role ID, view as role, copy user ID); profile button opens the roles modal instead of the per-permission popout showing which role grants each permission, with its sort toggle and role details |
| pinIcon | icon only for pinned messages seen over the gateway or cached at start (50 per channel, 200 total); messages loaded later from history get no icon (unclear) |
| platformIndicators | message indicators only on messages that arrive after start, not history, and show one platform icon; colorMobileIndicator colors the plugin's icons instead of making the avatar mobile status follow the user status |
| questify | no Quests page changes (tile colors, reordering, tile context menu, saved filters and sort); declared but not read: questButtonMiddleClickAction, makeMobileVideoQuestsDesktopCompatible, preventVideoQuestsPausing, resumeInterruptedQuests, autoCompleteQuestCombinations, hideNonAutoCompletableQuests, newExcludedQuestAlertSound and volume |
| randomVoice | autoStream not read (no screen share on join), no right-click menu on the button (servers, state filters, join settings, parameters), autoCamera only sets self_video in the gateway payload so camera start is unclear, keybinds without a modifier are ignored |
| recentDMSwitcher | no Alt+Tab style overlay (default visualStyle), overlayMode, overlayRowLength, overlayShowAvatars and toastDurationMs not read, recent list is ordered by DM messages not by opening a DM |
| relationshipNotifier | roles setting and lost-role notifications missing, clicking a friend notification does not open the user profile |
| replaceGoogleSearch | searches the whole message content instead of the selected text, does not replace the built-in Search with Google item, no engine favicons |
| reverseImageSearch | searches the message first image (or last channel image or clipboard) instead of the clicked image, so other images in a multi-image message cannot be searched |
| richMagnetLinks | adds an extra non-clickable embed instead of an inline clickable magnet chip, only applied to live gateway messages so history loaded from the API is not decorated, dn name not plus-decoded |
| richPresence | shows only the first enabled service with a track instead of one activity per service, sends a raw presence update with only that activity so it replaces other activities (games, custom status) instead of adding a local activity, no migration of old per-plugin settings |
| rpcEditor | edits only the outbound presence update, not the local activity store, so your own client keeps showing the unedited activity (unclear) |
| saveFavoriteGIFs | GIF list is a URL scrape of the settings proto accumulated in storage, so unfavorited GIFs are never dropped and media src URLs are exported next to the favorite URLs (unclear) |
| scheduledMessages | attachments are not scheduled, no phantom messages in chat (only a status button on the latest message for the next item), no reactions on phantom messages |
| sedEnhanced | does not edit the replied-to own message when replying, always targets the last own message |
| sendTimestamps | no Insert button to put the timestamp into the chat box (copy only), plain text date input instead of a date picker, format buttons show labels instead of rendered previews |
| serverInfo | no server icon or banner (and no click to view them full size), user rows do not open profiles, mutual users tab shows no mutual server icons, owner avatar not clickable |
| showAllMessageButtons | only forces the delete button and hides quick reacts, the rest of the shift-expanded hover bar is not forced (unclear), pin is a separate plugin button rather than the native pin button |
| showConnections | no connection icon row in profiles, a profile button opens a text list instead; iconSize, iconSpacing and showOnModal have no effect; individual connections cannot be clicked to open their URL or copy their name; GitHub orgs only as text |
| showHiddenChannels | no hidden channel lock screen (topic, last message, slowmode, allowed users and roles, permission details), channelStyle (muted) not read, lock and eye markers are emoji in the channel name instead of icons, hidden voice channel connected users unclear |
| showHiddenThings | works by faking Moderate Members and Manage Server on every role, so whether timeout icons, the invites paused tooltip and mod view appear is unclear, and it also exposes moderator and server settings controls that reference does not |
| showMeYourName | names are rewritten into live gateway payloads only (history loaded over REST is not changed); per-name colors (custom, friend, nickname, display, username) not applied; searchAutocomplete, profilePopout, style* hover options, hideDefaultAtSign, ignoreFonts, ignoreEffects, animateEffects, alwaysAnimateEffects and gradientGlow not read; DM list, friends list and Active Now names unclear |
| showRolesInChat | only decorates messages received live (MESSAGE_CREATE), not history, no right-click menu on the role indicator (hide this role, unhide hidden roles), menu label always says Hide even when the role is hidden |
| showSongName | overwrites the Spotify activity state with the song name in every presence, so full activity cards lose the artist line instead of only the short status text changing |
| showTimeoutDuration | Tooltip display style shows nothing, inline label is a static snapshot not a live countdown, only added to messages that arrive live (not history), not attached to the timeout icon tooltip |
| silentTyping | the three hide-indicator options are not per location, any of them drops the whole TYPING_START event so indicators vanish everywhere (chat bar, member list and DM list together); chat context menu is a single item, not the submenu of setting checkboxes (unclear) |
| songLink | service buttons only added to messages received live (MESSAGE_CREATE and UPDATE), not to history loaded when opening a channel; provider logos replaced by generic icons |
| songSpotlight | no authorization with the Song Spotlight API, your songs are saved locally only and never uploaded so others cannot see them; profiles show a button that opens a text list instead of song cards with art and inline previews; no Song Spotlight tab in the full profile modal |
| sortFriendRequests | showDates does nothing (only registers CSS, no dates on requests); sorting works by reordering the READY relationships payload, whether Phoenix keeps that order is unclear |
| splitLargeMessages | no bypass of the client message length check or long-text-to-file conversion, so whether oversized messages reach the send hook is unclear; unsent parts go to the clipboard, never back into the chat box |
| spotifyCrack | no free listen along (Spotify premium spoof missing); auto-pause block relies on the Discord REST hook seeing Spotify player pause calls, which is unclear |
| startupTimings | the native Startup Timings settings tab shows regardless of whether the plugin is enabled, no Server Trace section (READY _trace) |
| statusPresets | presets can only be created and applied from the plugin settings page; no presets submenu on Set/Edit Custom Status in the status menu, no Keep button in the custom status modal |
| stickerBlocker | only scrubs stickers from live gateway messages, stickers in fetched message history still show; menu label not Block or Unblock by state; expression picker item depends on a sticker id value (unclear) |
| stickerPaste | sticker is not inserted into the chat box, it is staged invisibly and attached to the next sent message |
| superReactionTweaks | superReactByDefault does not set the picker default, it turns every reaction PUT into a super reaction; play limit strips burst from incoming reactions instead of skipping animations, so they show as normal reactions (unclear) |
| talkInReverse | toggle starts enabled on every start, reference starts disabled |
| textReplace | rules for others messages only apply to live gateway messages, not to fetched message history |
| tidalEmbeds | no in-message playable TIDAL player, a button opens the embed in the browser; only live gateway messages are handled, not fetched history |
| timezones | message header time only added to live gateway messages, not fetched history; Set Local Timezone has no timezone picker, it only takes a timezone from the clipboard or the system timezone |
| title | window title prefix only applied on macOS (NSWindow setTitle hook), nothing on Windows or Linux |
| toastNotifications | uses the plain Phoenix toast: no avatar or rich message card, no click to jump to the channel; position and opacity not read; timeout only used for counting, not the toast display time |
| toneIndicators | no inline tooltip on the indicator text, meanings shown as a message accessory instead; only live gateway messages are handled, not fetched history |
| translate | no Translate button in the message hover popover (context menu item only) |
| triviaAI | default Replace Chatbar Text mode does nothing with the answer; no Answer With AI button in the message hover popover |
| unindent | received code blocks only unindented on live gateway messages, not in fetched history |
| universalMention | no users added to the mention autocomplete, typed @name is only rewritten to a mention on send |
| urlHighlighter | pattern colors not applied, matching URLs are only underlined or bolded via markdown; only live gateway messages are processed, not fetched history |
| userMessagesPronouns | pronouns only added to live gateway messages, not fetched history; falls back to PronounDB lookups instead of the Discord profile pronouns (unclear) |
| userVoiceShow | no indicator in the friends list; tooltip only names the channel, no guild name or list of users in the channel |
| validReply | only replies in live gateway messages are hydrated, replies in fetched history still show could not be loaded; deleted referenced messages are not marked deleted in the reply |
| validUser | only mentions in live gateway messages are hydrated, not fetched history; no fetch on hover; fetched users get no profile fill-in (badges, banner, accent color, premium) |
| vcDoubleClick | first click is blocked by dropping the outbound voice state, Phoenix still runs its join path (client state unclear); voice invites still auto-join; Active Now voice entries not changed to navigate only |
| vcNarrator | voice is a free text field instead of a picker of installed voices; no warning when no or no English voices are installed |
| viewIcons | no click to open on profile avatars, banners and DM or group DM header icons; no avatar edit context menu entries in the profile editor |
| voiceButtons | no local mute or local deafen for other users, only server mute with permission; muteSoundboard and disableVideo not read; buttons are a member list header row, not per user buttons in the voice list; Chat opens a discord.com URL externally; showButtonsSelf hide vs disable not distinguished |
| voiceChannelLog | no play or download buttons on soundboard log entries, soundboardFileType and soundboardVolume not read |
| voiceChatUtils | no Mention all Users item |
| voiceMessagesInBackground | native voice message player is not kept playing across chats, playback starts from a separate popover button; mini player has only play and pause, no seek bar, speed cycle or stop button; playback rate not synchronized from Discord |
| voiceRejoin | rejoin only queues a raw op 4 voice state on the gateway, whether Phoenix then connects voice audio is unclear |
| waitForSlot | join when a slot opens only queues a raw op 4 voice state on the gateway, whether Phoenix connects voice is unclear |

### Stubs

| Plugin | Missing |
| --- | --- |
| addAttachments | no implementation, no add attachment button or upload while editing |
| alwaysAnimate | only forces the animate emoji and sticker user settings, icons, avatars, decor, server banners, nameplates and role gradients are not forced to animate |
| bannersEverywhere | no banners rendered in the member list (only registers CSS), animate and preferNameplate not read, no usrbg banners |
| betterAudioPlayer | no oscilloscope or spectrograph visualizer on audio players, only settings and CSS |
| betterBackreading | no scroll or loading behaviour: image preload distance, message load buffer, message count, channel opening position, saved position history, jump to present sooner all unread; only the chatbar button and clear history control exist |
| betterBanReasons | custom reasons not added to the ban modal options, isTextInputDefault not read; only applies a reason delete duration when the typed reason matches |
| betterFolders | folder sidebar, sidebarAnim, closeAllFolders, closeAllHomeButton, closeServerFolder, forceOpen, keepIcons, showFolderIcon; only closeOthers works |
| betterMutualServers | no roles or join dates in the mutual servers list, only CSS |
| betterRoleDot | no implementation: copy role color on dot click, bothStyles, copyRoleColorInProfilePopout |
| betterSearch | no implementation of the extra channel search options |
| betterSettings | organizeMenu not read (no categorized settings cog menu), disableFade is web CSS with no clear effect on Phoenix settings (unclear), eagerLoad only reads plugin settings and theme lists, not the settings menu |
| callTimer | no implementation: no timer in the connection status panel, no per user timers in voice channels, no hover card duration |
| channelBadges | no badges rendered on channels, only settings and CSS |
| channelTabs | no tab bar or bookmark bar in the client UI (tabs only listed in plugin settings), tab and bookmark context menus, drag and drop, compact tabs, status indicators, tab sizing, bar position, animations; keybinds, Open in New Tab menu item and persistence exist |
| characterCounter | no counter rendered in the chat input, colorEffects not read, premium length upsell not hidden |
| clipUpload | cannot upload a local video as a clip; only sends a clipboard video URL as a plain message; no clip metadata modal (title, participants, game, thumbnail, date) |
| commandPalette | no palette: hotkey never registered, no command list, search, navigation, status, theme, plugin management, custom commands or DM sending |
| consoleJanitor | only wraps the plugin runtime QuickJS console, Discord native loggers, Spotify logger and the listed noisy Discord messages are not filtered |
| copyEmojiMarkdown | expression-picker menu click gets no emoji from the loader (event.value is the item metadata), so it guesses from message content or first reaction or shows an error; the right-clicked emoji is not copied; unicode shortcode conversion is a 25-entry table |
| copyStatusUrls | metadata only, no right-click copy of activity button URLs |
| crashHandler | listens for an APP_CRASH gateway event the loader never emits (unclear, nothing in Rust); no crash recovery: drafts, expression picker, context menus, modals, layers, devtools not reset, navigate-to-home setting does nothing, no update prompt |
| cursorBuddy | settings only, no sprite is drawn: no oneko or fat horse following the cursor, no fade, freeroam or window shake |
| customFolderIcons | icon is applied through a web DOM CSS selector (data-list-item-id, folderIconWrapper), unclear whether the Phoenix CSS engine exposes those on folders, so the icon likely never shows; menu is on guild-context (not the folder menu), no URL input, size slider or preview modal (clipboard URL and confirm dialog instead) |
| customStatusTimeouts | settings only, no extra timeout presets added to the status menu and Forever ordering not applied |
| customTimestamps | settings editor with preview only, formats are never applied to message timestamps, tooltips, aria labels or <t:> markdown tooltips |
| customUserColors | colors are stored but never applied: no colored names in messages, replies, DM list or servers; dmList and colorInServers settings never read; color is taken from clipboard instead of a color picker modal |
| decor | Decor decorations are fetched but never rendered on any avatar (yours or others); no create decoration modal or image upload; OAuth opens a browser and needs a pasted token instead of the in-app authorize modal; no decoration context menu on grid items; picker is a select list capped at 80 entries |
| directFileDownload | metadata only, download links are not intercepted to save files directly (unclear whether Phoenix already does this natively) |
| disableCallIdle | only keeps outgoing presence non-idle while in voice; the client-side 3 minute DM call idle timeout and the client idle move to the AFK channel are not disabled (unclear whether presence rewriting affects either) |
| discordDevBanner | format editor and preview only, no developer banner is shown in the client; build channel, number and hash are placeholders instead of the real Phoenix build |
| dontRoundMyTimestamps | metadata only, relative timestamps are not rounded down |
| draftNavigator | metadata only, no toolbox action or modal to search, preview and jump to unsent drafts |
| dragFavoriteEmotes | metadata only, favorite emotes cannot be reordered by dragging |
| dragify | settings only, dragging users, channels or servers into chat does nothing: no mention, link or invite insertion |
| expressionManager | Clone only copies CDN URLs, nothing is uploaded to a server and there is no clone modal with server picker; Upload as Emoji opens the image in a browser; Remove From Recents only shows a toast; expression-picker items get no clicked emoji or sticker so edit/delete cannot find their target (only message content); status emoji image-context unclear |
| f8break | metadata only, F8 does not pause the client |
| fakeProfileThemes | settings only: no decoding of 3y3 colors from bios into profile themes, no profile editor color pickers or copy-3y3 button, nitroFirst never read |
| fileUpload | only re-hosts remote URLs via Catbox, Litterbox or ShareX; Zipline, Nest, EzHost, encrypting host, S3, 0x0, Gofile, PixelVault, PixelDrain, WebDAV not implemented; no local file upload (Choose File), no upload interception of attachments, paste auto-upload, Discord size limit bypass (setting only toggled), progress bar, autoSend/autoFormat, APNG to GIF |
| findReply | never jumps to the reply, only copies message links and shows a dialog; no bottom-bar navigator to step between replies; hideButtonIfNoReply passed as button metadata, unclear if the loader honors it |
| fixCodeblockGap | only registers web CSS for pre/br elements, unclear whether the Phoenix CSS engine has such elements; markdown parse rule that swallows the newline after a codeblock not changed |
| fixSpotifyEmbeds | volume is applied through the audio processor, which per equicord.d.ts covers plugin audio and Discord sounds, not Spotify embed playback; unclear whether Phoenix embed audio passes through it |
| frequentQuickSwitcher | metadata only, quick switcher results are not replaced with your most frequent channels |
| friendCodes | metadata only, no friend code panel to generate, list or delete friend codes |
| friendTags | tags can be managed but the quick switcher & filter (the plugin purpose) is not implemented, so tags are never used |
| fullSearchContext | search results do not get the full message context menu, port only adds a Copy Author ID item to the normal message menu; unclear if Phoenix search results open that menu |
| fullVcPfp | only registers web CSS for data-selenium-video-tile selectors that no Phoenix surface exposes, voice tiles do not get full avatars; speaking avatar variant not used |
| gifCollections | collections never appear in the GIF picker so saved GIFs cannot be browsed or sent; no create collection modal, rename, move, collection or gif info, remove gif or delete collection items; onlyShowCollections and stopWarnings not read; add menu limited to first 12 collections |
| gifMaker | settings only, no Make GIF or Edit GIF menu items, no editor modal, no captions, encoder, send or export |
| greetStickerPicker | no list of welcome stickers to pick from, the message menu item only sends the default Wumpus sticker or IDs from hidden settings; not attached to the Wave to say hi button; no greet mode radio or Unholy Multi-Greet checkbox submenu |
| homeTyping | name only, home button never shows a typing indicator |
| iconViewer | name only, no icons settings tab, icon search, preview modal or toolbox action |
| imageFilename | settings only, no filename or URL tooltip on images |
| imageZoom | no magnifier lens on images, scroll zoom or shift scroll lens size; only image menu items that cycle settings and CSS for a lens class nothing renders; invertScroll unused |
| implicitRelationships | settings only, no Implicit section in the Friends tab, no affinity fetch or sort |
| instantScreenshare | only sends a raw gateway stream create op, the client never captures or sends the chosen source so the stream likely does not work (unclear); streamMedia source, includeVideoDevices and focusDiscord are not read; no Instant Screenshare keybind; auto mute and deafen send a raw voice state op instead of toggling the client mute or deafen; sound and preview settings not applied |
| ircColors | settings only, usernames in chat and member list are never recolored |
| keyboardNavigation | settings only, the hotkey is never listened for and there is no command palette or any of its actions |
| loadingQuotes | settings only, loading screen quotes are never replaced |
| markdownTables | settings only, tables are never rendered and there is no Table or Raw toggle |
| mediaPlaybackSpeed | no playback speed button on voice messages, audio or video embeds; default speeds only go through the audio processor, which covers plugin players and Phoenix sounds, unclear whether any media embed is affected |
| mentionAvatars | only registers web CSS, avatar and role icon helpers are never called, mentions in chat and the input box get no avatars or role icons; showAtSymbol not read |
| messageClickActions | settings only, no single, double or triple click actions on messages and no react emoji picker setting |
| messageColors | only registers web CSS, color codes in messages are never parsed or rendered as text color, block or background |
| messageFetchTimer | settings only, fetch time is never measured or shown in the chat bar |
| messageLinkTooltip | only registers web CSS, no message preview tooltip on links, replies or forwards |
| messagePeek | no implementation, no message preview or timestamp in the DM list, hideMuted not read |
| moreQuickReactions | no implementation, settings only; reaction count, frequent emojis, rows, columns, compact mode and scroll not read |
| moreStickers | only pack import, export and removal in settings; no sticker picker tab or chat bar button, stickers cannot be sent, promptToUpload not read, no GIF conversion, no dynamic pack sets |
| moreUserTags | settings UI only, no tags rendered in messages, member list or profiles; dontShowForBots, dontShowBotTag, showWebhookTagFully and noAppsAllowed not read |
| mutedServersActivityBadge | no implementation, activity badge still hidden for muted servers |
| noDevtoolsWarning | no implementation; unclear whether Phoenix has a devtools warning or token hiding to disable |
| noMiddleClickPaste | no implementation, Linux middle click paste not blocked |
| noOnboardingDelay | only web class CSS that zeroes animations, unclear it has any effect on Phoenix; the onboarding delay itself is not skipped |
| noProfileThemes | only strips theme fields from gateway payloads; profile themes come from the profile REST response, which is not filtered, so themes likely still show (unclear) |
| normalizeMessageLinks | no implementation, copied message links are not normalized (unclear whether Phoenix ever uses canary or ptb hosts) |
| noUnblockToJump | no implementation, jumping to blocked or ignored users' messages is not unblocked (unclear whether Phoenix gates it) |
| openInApp | settings only, no link interception for Spotify, Steam, Epic, Tidal, iTunes, VRCX or Telegram, no connected account view handling |
| partyMode | settings only, no party mode effects (confetti, screen shake, combos), intensity not read |
| permissionFreeWill | settings only; permission lockout and onboarding checks not bypassed, lockout and onboarding not read |
| petpet | no implementation, no /petpet command |
| pictureInPicture | no picture in picture; the popover button opens the video in the external browser and copies its URL, loop not applied, button shows on every message instead of next to the video download button |
| pinDms | pins and categories are only stored, the DM list is not reordered or split into categories; no category create, edit, delete or move menu, no collapsible DM section, canCollapseDmSection, dmSectionCollapsed and friendsSidebarGroupDms not read |
| previewMessage | previews the clipboard text instead of the composer draft, no attachment preview, button shows even when the draft is empty |
| profileSets | only lists stored presets in an alert from a profile button; no settings tab, cannot save, load, update, rename, delete, reorder, export or import presets, no server section picker, no toolbox action |
| quickMention | no implementation, no mention button in the message actions bar |
| quickReply | no implementation, no ctrl+up/down reply or ctrl+shift+up/down edit keybinds, shouldMention and ignoreBlockedAndIgnored not read |
| quickThemeSwitcher | no implementation, no theme cycling keybinds, settings not read |
| quoter | no implementation, no quote image creation from a message, settings not read |
| reactErrorDecoder | no implementation; Phoenix has no React so there are no minified React errors to decode |
| reactionTimestamps | no implementation, no reaction times in the reaction popout |
| remix | no implementation, no Remix image editor, no context menu or upload entry |
| replyTimestamp | only registers a CSS rule, no timestamp is added to reply previews |
| revealAllSpoilers | no implementation, no ctrl-click or ctrl+shift-click spoiler reveal |
| roleColorEverywhere | settings only, nothing reads them; no role colors in mentions, member list headers, voice users, reactors, poll results or message text |
| searchFix | search is a GET request whose URL cannot be rewritten, so offsets over 5000 are blocked with a toast instead of flipping sort order; the body rewrite path never applies to GET; magnifying glass error is avoided but results past 5000 are not reachable |
| sekaiStickers | settings only, no chat bar button, no sticker maker modal, AutoCloseModal not read |
| serverSearch | no implementation, no search button in the server list to open the quick switcher |
| shikiCodeblocks | no Shiki syntax highlighting, no codeblock header with language name or devicon, no copy button; only registers CSS for theme background and foreground colors; tryDiscordHighlighter and ignoredLanguages not read |
| showBadgesInChat | settings and reorder UI only, no badges are rendered beside author names in chat |
| sidebarChat | sidebar is only a header bar panel listing 8 recent messages as text, no real chat view, no sending or live updates; popout just navigates via a discord:// link instead of opening a separate window; popoutAlwaysOnTop not read; no Open Previous Chat toolbox action |
| snowfall | settings only, no snowfall overlay is drawn, typeOfSnow, maxSize, speed and flakesPerSecond not read |
| streaks | settings only; no Streaks API login, no streak tracking or backfill, no streak badge on messages or DM list, color settings unused |
| streamerModeOnStream | no implementation, streamer mode is not toggled when you start or stop streaming |
| themeAttributes | no per element attributes: no data-tab-id on tabs, no data-author-id, data-author-username or data-is-self on messages, no per avatar --avatar-url vars; only sets root CSS vars for your own user id, name and avatar |
| toggleVideoBind | settings only, no key listener, the keybind never toggles the webcam |
| typingIndicator | settings only, no typing indicator on channels or threads, no avatars or dots, no tooltip |
| typingTweaks | settings only, no avatars or role colors in the typing indicator, no alternative several-users formatting, no amITyping |
| unreadBadgeCount | settings only, no unread count badge on channels or threads |
| userpfp | custom avatars are saved but never shown anywhere; UserPFP database never loaded; overrideServerAvatars and preferNitro not read; set avatar only via clipboard URL, no modal |
| usrbg | settings only, no USRBG banners in profiles or voice backgrounds |
| vcPanelSettings | settings only, no volume sliders or device and camera selectors in the voice panel |
| voiceMessages | no recording and no sending of voice messages, no upload of an existing audio file as a voice message; menu item only says native recorder support is needed and toggles noise suppression |
| voiceMessageTranscriber | no transcription, the button only reports that Whisper inference needs a native runtime; no language selection; model, GPU and quantized settings only shown in text; embed only shows cached results |
| voiceStats | the DM sidebar shows the popout layout of the Voice Time section, isSideBar is never true |
| whitelistedEmojis | emoji autocomplete is not filtered; instead non whitelisted emojis are stripped from incoming live message text, which reference does not do; whitelist management, context menus and import or export are present |
| whoReacted | settings only, no reactor avatars on reactions, clickableAvatars unused |
| whosWatching | settings only, no spectator list on the screenshare icon or under the stream panel |
| wigglyText | only registers web CSS keyframes, no markdown rule, <~ ~>, ^~ ~^ and )~ ~( text never wiggles; no example in settings |
| zipPreview | ZIP contents are never read or listed, no folder browsing, no file previews or downloads; only shows filename and size and opens the link externally; only live gateway messages |

### No reference

| Plugin | Missing |
| --- | --- |
| noAccountGate | no reference; skips the Phoenix No Access screen for accounts not in the client rollout |
| quick-css | no reference; not a plugin, it is the HTML/JS QuickCSS editor page used by the QuickCSS settings tab |
