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

- Verify LastActive label color (`#aa6746`) on channel, thread and user menus, including hover.
- Verify activity and role settings targets, expressions without a dynamic Copy ID row and images without a Copy Attachment ID row: showRolesInChat, betterRoleContext, expressionManager, copyEmojiMarkdown

### Input

- On macOS, Windows arm64 and Linux arm64, key events are passive only. randomVoice and channelTabs need cancellable keydown and text focus on these platforms. keyboardNavigation, quickThemeSwitcher, quickReply and f8break have other blockers.
- Message targets on mouse up and aux click events: messageClickActions

### Composer

- Read the uploads waiting in the composer: previewMessage
- Read, set and clear the reply target and mention toggle before sending: quickReply
- Async `onBeforeMessageSend` (the port cancels and resends): translate
- Drop a cancelled send without leaving a failed message: messageBurst

### Files and images

- Add an attachment to the composer: petpet, quoter, sekaiStickers, remix, gifMaker
- Replace files on upload, drop or paste: autoZipper
- Custom fonts and arbitrary rotation for quoter and sekaiStickers. Brush paths, cropping and pointer input for remix. Google Fonts, speech bubbles and video frames for gifMaker.

### Voice

- followVoiceUser and voiceRejoin join with gateway op 4, untested against Phoenix's voice connection

### Client state and actions

- Open the Quick Switcher: serverSearch
- OAuth2 authorize modal: reviewDB, themeLibrary, streaks

### UI

- Navigate the full settings window from the toolbox. IconViewer and ThemeLibrary open their tabs in a GPUI modal. How to open an Kittycord page through `user_settings::OpenUserSettings` remains unverified.
- Allow text selection in viewRaw code blocks.
- Verify live overlay rendering for snowfall, cursorBuddy and partyMode on Windows arm64, Linux arm64 and Intel Mac. Check cursor alignment, idle redraw and click-through.
- Verify hideChatButtons on Linux and Windows arm64 in a running client. Both passed offline composer checks. Verify other native actions before suppressing the toggle.

## Not ported

Web or dev only: arRPC, devCompanion, elementHighlighter, screenRecorder (Kittycord), userpluginInstaller, webpackTarball.

KittycordToolbox is native only, the TS copy was removed because `bridge::sources` skipped it.
