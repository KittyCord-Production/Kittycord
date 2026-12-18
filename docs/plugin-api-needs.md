# What the patch-free plugins still need

Covers the 120 reference plugins that have no webpack patches. Their ports match reference as far as the API allows. This lists what is left and which plugins each missing piece blocks.

## Waiting on an API from the plugin_api README

| API | Plugins | What they use |
| --- | --- | --- |
| UserSettings | autoDndWhilePlaying, statusWhileActive, commandPalette | `status.status` |
| | gameActivityToggle | `status.showCurrentGame` |
| | profileSets | `status.customStatus` |
| | inRole | `appearance.developerMode` |
| MessageEvents | writeUpperCase, talkInReverse, ingtoninator, iRememberYou, polishWording, clearURLs | pre-send listener |
| | messageClickActions | `onMessageClick` |
| Styles | clientTheme, fontLoader | `managedStyleRootNode` |
| | findReply | `enableStyle`, `disableStyle` |
| | collapsibleUi | managed style (port uses `styles.register`) |
| | quickThemeSwitcher | themes |
| MessagePopover | baseDecoder, downloadAllAttachments, husk, unitConverter, translatePlus, repeatMessages, quickMention, addAttachments, translate, triviaAI | popover button |
| MessageDecorations | showBadgesInChat, streaks, friendshipRanks (icon), showRolesInChat (role indicator) | decoration next to the name |
| ProfileCollections | reviewDB | profile card |

## Missing pieces

### Context menus

- Row label color (only default, brand, danger): lastActive
- The clicked role, emoji, sticker, image or activity in the menu context: showRolesInChat, betterRoleContext, expressionManager, copyEmojiMarkdown
- Text selection: replaceGoogleSearch

### Input

- Whether a text input has focus (binds without a modifier are ignored): randomVoice, channelTabs number keys; key events are Windows only. Still blocked for other reasons: keyboardNavigation, quickThemeSwitcher, toggleVideoBind, quickReply, f8break
- Mouse up and aux click events (the `base` surface only has mouse down): noMiddleClickPaste; messageClickActions also needs message targets
- Wheel events (idle activity): idleAutoRestart

### Composer

- Read the draft and its uploads: previewMessage, draftNavigator
- Insert or replace text from a modal or menu: sendTimestamps, quickMention, triviaAI, voiceChatUtils
- Pending reply: spotifyShareCommands, customCommands, quickReply
- Async `onBeforeMessageSend` (the port cancels and resends): translate
- Drop a cancelled send without leaving a failed message: messageBurst

### Files and images

- Add an attachment to the composer: petpet, quoter, sekaiStickers, remix, gifMaker
- Replace files on upload, drop or paste: autoZipper
- File picker that returns bytes: addAttachments, customSounds
- Save binary files and zips: downloadAllAttachments, guildPickerDumper, gifMaker
- Canvas, image decode, GIF encode: petpet, quoter, sekaiStickers, remix, gifMaker

### Voice

- Self mute and deafen state and actions: micLoopbackTester, randomVoice, orbolayBridge
- Video toggle: toggleVideoBind
- Speaking events: orbolayBridge
- followVoiceUser and voiceRejoin join with gateway op 4, untested against Phoenix's voice connection

### Client state and actions

- Streamer mode state and toggle: streamerModeOnStream, orbolayBridge
- Open the Quick Switcher: serverSearch
- Relative timestamp rounding: dontRoundMyTimestamps
- Local activity (op 3 replaces all activities): richPresence
- Frecency `favoriteGifs`: saveFavoriteGIFs
- User and member profile store: copyProfileColors
- Messages already on screen in the message store (`getMessage` and `getMessages` came back empty for #general in a live run): unsuppressEmbeds, triviaAI, translate and other menu rows that check message content
- Channel select event, messages loaded event: messageFetchTimer, recentDMSwitcher
- List every plugin with its setting definitions: newPluginsManager
- OAuth2 authorize modal: reviewDB, themeLibrary, streaks

### UI

- Settings tab entries and opening one from the toolbox: iconViewer, startupTimings, themeLibrary
- Settings nodes: password input, needs a masked mode on Phoenix's text field (triviaAI), color picker popout (the color node is a swatch and hex field), draggable slider (the slider node is marker buttons), about slot (followVoiceUser, musicRichPresence), typed values for COMPONENT settings (vcNarrator, keyboardNavigation), expandable section and multiline input (customCommands), plugin card (newPluginsManager), checkbox in confirm (translate)
- Modal nodes: code block (viewRaw), image (biggerStreamPreview, serverInfo), rendered markdown (sendTimestamps)
- Badge style, badge context menu, invite modal: friendshipRanks, globalBadges
- Toast position, opacity, image and onClick: toastNotifications
- Full window overlay with cursor position: snowfall, cursorBuddy, partyMode
- `chatBarButtonWrapper`: hideChatButtons
- Dynamic toolbox labels: idleAutoRestart
- Async re-render of accessories and image icons on buttons: songLink

### Audio

- PCM mixing and pitch shift: animalese
- Discord's soundpack list: customSounds

## Not ported

Web or dev only: arRPC, devCompanion, elementHighlighter, screenRecorder (Kittycord), userpluginInstaller, webpackTarball.

KittycordToolbox is native only, the TS copy was removed because `bridge::sources` skipped it.
