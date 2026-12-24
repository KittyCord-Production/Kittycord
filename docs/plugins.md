# Writing a plugin

A plugin is a folder under `plugins/` with an `index.ts` that calls `definePlugin`. It is bundled at build time and embedded in the loader, so adding one means a pull request here.

Phoenix is a native client. There are no webpack modules, no React components and no Flux stores to reach into, so a plugin from Kittycord for the normal Discord app cannot be copied over. A plugin here can do what the loader has hooks for, and nothing else. When the hook you need does not exist yet, it has to be built in Rust first.

## Rules

The [plugin rules](../CONTRIBUTING.md#plugin-rules) apply here too. The ones that are never up for discussion:

- No selfbots and no API abuse: no auto-replies, no message pruning, nothing that acts on Discord without the user doing it.
- No separate client that uses the account outside of Discord, and nothing that reads the token.
- Nothing that changes how Phoenix identifies itself to Discord's servers.
- No untrusted third-party services.
- Never log message content, tokens or auth headers.

Before you write one, open a plugin request and say you want to build it.

## A minimal plugin

`plugins/quietServers/index.ts`:

```ts
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    servers: {
        type: OptionType.BOOLEAN,
        description: "Hide typing in servers.",
        default: true,
    },
});

definePlugin({
    name: "QuietServers",
    description: "Hide when people in servers are typing.",
    authors: [Devs.thororen],
    tags: ["Chat"],
    settings,
    gatewayBefore: {
        TYPING_START(data: { guild_id?: string; }) {
            if (data.guild_id && settings.store.servers) return false;
        },
    },
});
```

- `name` is letters and digits only. `description` and `authors` are required. The bundler stops when one of them is wrong.
- An author's `id` is their Discord user id. Put your own.
- The description is shown to users: capital first, period at the end.
- A plugin is off until the user turns it on, unless it sets `enabledByDefault`.
- A ported plugin sets `isVencord: true`, and `isModified: true` as well if Kittycord changed it significantly.

## What a plugin can use

[`crates/kittycord-loader/equicord.d.ts`](../crates/kittycord-loader/equicord.d.ts) is the reference. It types everything below, with the limits of each call in its comments.

Import the API the same way Kittycord plugins do. The `@api/*` and `@utils/*` modules are in `plugins/shared` and wrap the `equicord` global, which still has everything they don't export.

| You want to | Use | A plugin that does it |
| --- | --- | --- |
| React to a gateway event after Discord handled it | `gateway` in the manifest, or `addGatewayListener` from `@api/Gateway` | `plugins/messageNotifier` |
| Know when Phoenix notifies about a message, and open its channel | the `equicord:notification` event, `openChannel` from `@utils/native` | `plugins/autoJumpToMessage` |
| Change or drop a gateway event before Discord sees it | `gatewayBefore`, or `addGatewayInterceptor` | `plugins/silentTyping` |
| Watch, change or send outgoing gateway frames | `gatewaySend` and `gatewaySendBefore`, or `addGatewaySendListener`, `addGatewaySendInterceptor` and `sendGatewayPayload` | `plugins/gameActivityToggle` |
| Rewrite or stop a message before it is sent or edited | `onBeforeMessageSend` and `onBeforeMessageEdit`, or `addMessagePreSendListener` and `addMessagePreEditListener` from `@api/MessageEvents` | `plugins/writeUpperCase` |
| Rewrite or cancel a REST request before it is sent | `onBeforeRestRequest`, or `RestAPI.onBeforeRequest` | `plugins/anonymiseFileNames` |
| Read users, guilds, channels, relationships, presences, voice states, messages and profiles, including history and profiles Phoenix loaded or cached | `UserStore`, `GuildStore`, `ChannelStore`, `SelectedChannelStore`, `RelationshipStore`, `PresenceStore`, `VoiceStateStore`, `MessageStore` and `UserProfileStore` from `@api/Stores` | `plugins/unsuppressEmbeds` |
| Read your favorite GIFs | `FrecencyStore.load` and `FrecencyStore.getCurrentValue` from `@api/Stores` | `plugins/saveFavoriteGIFs` |
| Run one read-only query against Phoenix's cache database | `sql` from `@api/Stores`, or `stores.sql` | |
| Check a user's permissions in a guild or channel | `PermissionStore.can` and `PermissionStore.computePermissions` from `@api/Stores`, with `PermissionsBits` from `@utils/constants` | `plugins/betterRoleContext` |
| Check whether Phoenix's window is in the foreground | `WindowStore.isFocused` | `plugins/moyai` |
| Read or watch the chat input's text by channel | `DraftStore.getDraft` and `DraftStore.getDrafts` from `@api/Stores`, the `equicord:draft-change` event | `plugins/draftNavigator` |
| Insert text at the cursor of the chat input, or replace the whole draft | `insertTextIntoChatInputBox` from `@utils/discord`, `equicord.composer.setDraft` | `plugins/quickMention` |
| Read, watch or set streamer mode | `StreamerModeStore.enabled`, the `equicord:streamer-mode` event, `setStreamerMode` from `@utils/native` | `plugins/streamerModeOnStream` |
| Round relative times like "3 days ago" down instead of to the nearest unit | `setRelativeTimeFloor` from `@utils/native` | `plugins/dontRoundMyTimestamps` |
| Show your own activity next to Phoenix's games, music and custom status | `setLocalActivity` from `@utils/native` | `plugins/richPresence` |
| Get a user Phoenix has cached | `getCachedUser` from `@api/Users` | `plugins/relationshipNotifier` |
| Call Discord's API as the client does | `RestAPI` from `@api/RestAPI` | `plugins/relationshipNotifier` |
| Show a message only you see, change a message in this client, or feed Phoenix an event | `sendBotMessage` from `@api/Commands`, `updateMessage` from `@api/MessageUpdater`, `dispatchGatewayEvent` from `@api/Gateway` | `plugins/betterPollDetails` |
| Fetch an https URL without the token | `fetch` | `plugins/clearURLs` |
| Keep data between starts | `Storage` from `@api/Storage`, or `DataStore` from `@api/DataStore` for larger data | `plugins/relationshipNotifier` |
| Offer settings | `definePluginSettings` from `@api/Settings` | `plugins/silentTyping` |
| Show a modal, an alert or a confirmation | `openModal`, `showAlert` and `confirmAction` from `@utils/modal` | `plugins/betterBlockedUsers` |
| Add a page to the Kittycord settings section | `settingsTab` in the manifest | `plugins/inviteLeaderboard` |
| List setting keys for every registered plugin, including disabled plugins and hidden settings | `listPluginSettings?.()` from `@utils/native` returns `Record<string, string[]>` keyed by plugin name | `plugins/newPluginsManager` |
| Show a toast | `showToast` from `@utils/native` | |
| Restart Phoenix | `relaunch` from `@utils/native` | `plugins/idleAutoRestart` |
| Show a notification, in the app or from the operating system, with a click handler | `showNotification` from `@api/Notifications` | `plugins/betterSessions` |
| Show toasts stacked in a screen corner, with opacity, an icon and a click handler | `showNotification` from `@api/Notifications` with `toast` | `plugins/toastNotifications` |
| Show a notice banner at the top of the window | `showNotice` from `@api/Notices` | `plugins/customIdle` |
| Add rows, checkboxes and submenus to right click menus | `addContextMenuItem` from `@api/ContextMenu` | `plugins/cleanChannelName` |
| Read selected message text | `context.selectedText` in message menu patches and row renders | `plugins/replaceGoogleSearch` |
| Read a slash command's reply target | `ctx.messageReference` in `execute(args, ctx)` | `plugins/spotifyShareCommands` keeps the target by returning content |
| Add slash commands, with replies only you see | `commands` in the manifest, or `registerCommand` from `@api/Commands` | `plugins/betterCommands` |
| Add buttons to the chat input bar | `addChatBarButton` from `@api/ChatButtons` | `plugins/silentMessageToggle` |
| Wrap the native and plugin chat buttons | Pass `chatBarButtonWrapper: { open, priority?, hideWhenDisabled? }` to `addChatBarButton` or `updateChatBarButton`. Higher priorities wrap lower ones. The default is zero. Wrappers require a nonempty native action list. `hideWhenDisabled` hides the wrapper when Send is disabled, only its optional divider accompanies it and no plugin button is enabled. Unknown native actions keep the wrapper visible. | `plugins/hideChatButtons` |
| Add buttons to the expression picker or the GIF picker | `addExpressionPickerButton` from `@api/ExpressionPicker`, `addGifPickerButton` from `@api/GifPicker` | `plugins/favoriteAnything`, `plugins/gifProviderSwitcher` |
| Add buttons to the bar over a hovered message | `messagePopoverButton` in the manifest, or `addMessagePopoverButton` from `@api/MessagePopover` | `plugins/baseDecoder` |
| Add decorations or accessories to messages | `renderMessageDecoration` in the manifest or `addMessageDecoration` from `@api/MessageDecorations` (`refreshMessageDecorations(userId)` asks again when something else changed the answer), `renderMessageAccessory` in the manifest or `addMessageAccessory` / `addMessageAccessoryButton` from `@api/MessageAccessories`. An async factory can call `show(node)` before its first await. Its result replaces that node. Buttons accept a bundled PNG asset path in `image` and use `label` as the fallback. | `plugins/pinIcon`, `plugins/songLink`, `plugins/betterYoutubeEmbeds` |
| Draw over the main window on Windows, Linux and macOS (x64 and arm64) | `viewport()` and `draw(items)` from `@api/Overlay` | `plugins/snowfall`, `plugins/cursorBuddy` |
| Add buttons to the title bar, or to the channel header's toolbar with `location: "channeltoolbar"` | `addHeaderBarButton` from `@api/HeaderBar` | `plugins/kittyTweaks` |
| Know when someone in your voice call starts or stops speaking | the `equicord:speaking` event | `plugins/orbolayBridge` |
| Know when a channel is opened or its messages have loaded | the `equicord:channel-select` and `equicord:messages-loaded` events | `plugins/messageFetchTimer` |
| Read or toggle your own self mute and self deafen | `MediaEngineStore` and `VoiceActions` from `@api/Stores`, the `equicord:self-voice-state` event | `plugins/micLoopbackTester` |
| Add buttons to the user area at the bottom of the channel list | `addUserAreaButton` from `@api/UserArea` | `plugins/micLoopbackTester` |
| Add items to the server list | `addServerListElement` from `@api/ServerList` | `plugins/hideServers` |
| Add icons after nicknames, sections to profiles or items to the member list | `addNicknameIcon` from `@api/NicknameIcons`, `renderProfileSection` in the manifest or `addProfileSection` from `@api/ProfileSections`, `addMemberListItem` from `@api/MemberList` | `plugins/ghosted`, `plugins/voiceStats`, `plugins/memberCount` |
| Add icons and text after names in the member list and the DM list | `renderMemberListDecorator` in the manifest, or `addMemberListDecorator` from `@api/MemberListDecorators` | `plugins/platformIndicators` |
| Add badges to the badge row of user profiles | `userProfileBadges` in the manifest, or `addProfileBadge` from `@api/Badges` | `plugins/friendshipRanks` |
| Watch Phoenix window keys | `addKeyListener` and `removeKeyListener` from `@api/Keyboard`. Use `{ passive: true }` for portable keydown listeners. Text focus and keydown cancellation require Windows or Linux x64. | `plugins/partyMode`, `plugins/recentDMSwitcher` |
| Know when the mouse wheel or a touchpad scrolls | the `equicord:wheel` event | `plugins/idleAutoRestart` |
| Watch mouse buttons going up, and keep a release from Phoenix | the `equicord:mouseup` and `equicord:auxclick` events | `plugins/noMiddleClickPaste` |
| Check which modifier keys were held on a click of a context menu row, chat bar button or message button | `shiftKey`, `ctrlKey`, `altKey`, `metaKey` on the click event | `plugins/repeatMessages` |
| Add CSS to Phoenix's surfaces | `registerStyle` from `@api/Styles`, `addSurfacePropsProvider` from `@api/SurfaceClasses` | `plugins/collapsibleUi` |
| Play a URL, a data URI or one of Discord's sounds, with pause, seek, speed and volume | `createAudioPlayer` and `playAudio` from `@api/AudioPlayer` | `plugins/keyboardSounds` |
| Mix PCM WAV clips with per-clip pitch | `mixPcm` from `@api/AudioPlayer` | `plugins/animalese` |
| Change or replace any sound before it plays, Discord's own too | `audioProcessor` in the manifest, or `addAudioProcessor` | `plugins/customSounds` |
| List Discord's sound packs and the sounds each one swaps in | `equicord.audio.soundpacks()` and `equicord.audio.getSoundpackMap(pack)` | `plugins/customSounds` |
| Read or change Discord's user settings | `getUserSetting` and `updateUserSettings` from `@api/UserSettings` | `plugins/clientTheme` |
| Let the user pick or save a JSON file | `pickJson` and `saveJson` from `@api/Files` | `plugins/gifCollections` |
| Decode PNG, JPEG, WebP or GIF, render text, flip, rotate and composite RGBA layers and export PNG or looping GIF | `decode`, `text`, `canvas`, `encodePng` and `encodeGif` from `@api/Images` | `plugins/gifMaker` |
| Let the user pick files and read their bytes | `pickFiles` from `@api/Files` | `plugins/customSounds` |
| Save bytes or a zip to a file the user picks | `saveBytes` and `zipSync` from `@api/Files` | `plugins/downloadAllAttachments` |
| Talk to a desktop app on localhost | `connectWs` and `sendUdp` from `@api/LocalSocket` | `plugins/musicControls` |
| Show a built-in settings tab | `settingsTab` with `render()` and optional `onAction(action, value)`. On Windows, `equicord.openSettingsTab()` opens the tab content in a modal from the toolbox. Call `equicord.refreshSettingsTab()` after async updates. Only IconViewer, ThemeLibrary and the native StartupTimings page have sidebar slots. | `plugins/iconViewer`, `plugins/themeLibrary` |
| Ask to join a server by invite code | `openInviteModal` from `@utils/discord` | `plugins/globalBadges` |
| Add quick actions to Kittycord Toolbox | `toolboxActions` in the manifest, or a function returning them to change labels each time the toolbox opens | `plugins/globalBadges`, `plugins/idleAutoRestart` |
| Call into Rust | `@utils/native` | `plugins/silentTyping` |
| Patch Phoenix's code | `patches` in the manifest | `plugins/noAccountGate` |
| Hold a host tweak | `setTweak` and `unsetTweak` from `@api/Tweaks` | |

Not all of it works everywhere yet. The engine, the stores and toasts run on Windows and Linux. The message hooks and so slash commands, context menus, chat bar, message popover, header bar, user area and server list additions, `RestAPI`, `fetch`, desktop notifications, the typing hook, `WindowStore.isFocused` and the modifier keys of clicks are Windows only for now. Key, wheel, mouse up and aux click events work on Windows and Linux x64. `textInputFocused` reflects the last rendered frame. It is `null` when focus is unknown, including synthetic modifier events. Require `false` for shortcuts that could interrupt typing.

Three things to keep in mind:

- The data of a gateway event is Discord's raw payload, not the shape the web client's stores use.
- A handler that runs before Phoenix goes on has to answer at once. A promise is ignored, and after 100 ms the data goes through unchanged.
- Each task of a plugin has a time limit. A plugin that keeps running into it is stopped.

## Client state

There are no Flux stores to read, so the loader keeps its own copy of the client state from the gateway events Phoenix gets, from READY on, with the guilds Phoenix had cached filled in from its cache database. The stores in `@api/Stores` read it synchronously and answer in Discord's raw payload shape (`global_name`, `guild_id`, `permission_overwrites`), or `undefined` when it does not know. They only have the methods this copy can answer, not all of Kittycord's.

- It only knows the members the gateway sent or Phoenix cached, not every member of a guild, and the last 50 messages per channel it saw, not the history Phoenix loads.
- `PermissionStore.can` and `PermissionStore.computePermissions` apply Discord's rules from that copy: roles, the channel's overwrites (a thread uses its parent's), administrator and owner.
- `getCachedUser` asks Phoenix's own user cache first on Windows, then this copy.

`dispatchGatewayEvent(event, data)` makes Phoenix take in an event as if the gateway had sent it, only in this client, like a bot message only you see or a local edit. Phoenix takes it in on its gateway thread with the next frame or within half a second, whichever comes first. Nothing is sent to Discord for it. Plugins and the state copy see it like any other event. Only message, reaction, typing, presence, channel update and thread update events are taken. A channel or thread update replaces what Phoenix has, so pass the whole payload the gateway sent.

## Cache database

`stores.sql(query, args)` runs one read-only query on Phoenix's cache database, the `cache.sqlite` of the account Phoenix shows. `query` has to be a `SELECT` or a `WITH ... SELECT` and `args` bind to its `?` placeholders in order, as strings, numbers or `null`. It returns a promise of `{ columns, rows }`: each cell is `null`, a number, a string, or `{ base64 }` for a blob. At most 10000 rows come back, and a query stops after two seconds.

Writes, `PRAGMA`, `ATTACH`, `load_extension` and more than one statement are refused with an error, as is a missing or locked database. The query runs off the plugin thread, and reading the other tables of the cache database works like any `SELECT`.

## Settings

`definePluginSettings` takes Kittycord's definitions, with the same keys and defaults, so a plugin's stored settings carry over from Kittycord and back through import and export. `displayName`, `placeholder`, `restartNeeded`, `onChange`, `isValid`, `min`, `max` and `stickToMarkers` work as there. `hidden` and `disabled` can be functions, asked again each time the settings are drawn. `isValid` is asked before a value the user entered is saved, and a string it returns is shown under the setting.

| `type` | Value | Shown as |
| --- | --- | --- |
| `STRING`, `NUMBER`, `BOOLEAN`, `SELECT`, `SLIDER` | as in Kittycord | a text input, a switch, buttons or a slider |
| `BIGINT` | a bigint, stored as a decimal string | a text input |
| `CUSTOM` | any JSON | nothing |
| `COMPONENT` | none, or any JSON with a `default` | what its `render` returns, with clicks and input going to `onAction` |

A `STRING` with `multiline` gets Phoenix's multi-line text area, and one with `componentProps: { type: "password" }` a masked field with a button to reveal it. Changes inside a stored object or array, like `settings.store.words.push("x")`, are saved.

Phoenix has no React, so a `COMPONENT` returns a tree of parts from `render()` instead of a React component. A `slider` part sends the picked number to `onAction` as text. An `input` part takes `multiline` too.

A `color` part in settings accepts hex input. Click the swatch to adjust RGB sliders. The picker sends `#rrggbb` to `onAction`. With an eight-digit value it also shows an alpha slider and sends `#rrggbbaa`.

`settingsAboutComponent()` in the manifest returns a tree of parts drawn under the description in the plugin's settings modal, with clicks and input going to `onAboutAction(action, value)`.

`Settings`, `PlainSettings`, `SettingsStore` and the `migratePlugin...` functions come from `@api/Settings` as in Kittycord. A key that is not in the definitions is stored too, as with `withPrivateSettings`. `@api/SettingsSync/offline`, `cloudSync` and `cloudSetup` have Kittycord's backups as text or files, and the cloud.

Call `migrateSettingFromStorage(key, storageKey, accepts)` from `@api/Settings` after `definePlugin` to move an old storage value into a setting. The predicate checks the old value. A saved setting wins, even when it equals the default. The helper removes the old key once the setting exists.

`@api/PluginManager` has `plugins`, `isPluginEnabled` and the setting checks. A plugin starts and stops with its enabled setting, so there is no `startPlugin` or `stopPlugin`, and an entry in `plugins` has the manifest and `started`, not the plugin's code.

## Modals

`openModal({ title, size, body, footer, onAction, onClose })` from `@utils/modal` shows Phoenix's modal and returns a handle with `update(next)` and `close()`. `body` is a tree of parts like a `COMPONENT` setting returns, `footer` is a list of buttons, and clicks and input in either go to `onAction(action, value)`. `size` is `sm`, `md`, `lg` or `xl`.

`{ type: "user_mention", userId, name }` shows a custom GPUI @mention that opens the full profile. Pass the ID as a string. The name defaults to the ID. If profile opening is unavailable, the name appears as plain text.

`{ type: "plugin_card", name, isNew: true }` shows a plugin card with a NEW badge. Omit `isNew` to hide the badge. The settings button sends `settings:<name>` to `onAction`. Use `{ type: "plugin_settings", name }` to show that plugin's settings in the modal.

Besides the setting parts, a body can hold `{ type: "code", text }` for monospace lines on a code background, `{ type: "markdown", text }` for text whose `<t:seconds:style>` tags show as Discord shows them, and `{ type: "image", src }` with `size` for a square, `width` and `height` to fit the image in that box, or `height` alone to fill the width and crop.

Set `language: "json"` on a code node to color keys, strings, numbers, booleans and null. Each block displays up to 1,000 lines or 256 KiB, whichever comes first. After 4,096 spans the rest displays as plain text. These limits only affect display. ViewRaw copies the full original strings.

`showAlert(title, body)` shows a message with one button, and `confirmAction({ title, body, confirmText, onConfirm })` asks before it calls `onConfirm`.

## Settings tabs

A plugin can add one page to the Kittycord settings section by setting `settingsTab: { id, label, icon, render, onAction }` in its manifest. The page is listed while the plugin is enabled and leaves the list when it is disabled. Up to four plugin tabs are listed at once, and a tab `id` belongs to one plugin. `icon` is a bundled icon path such as `icons/Trophy.svg`.

`render()` returns a UiNode tree drawn by the same renderer as plugin modals, so it takes the same parts as the body of a modal. Return null to draw nothing. `onAction(action, value)` gets clicks, inputs and sliders from the tree. `render()` runs on the JS thread while Phoenix waits up to 100 ms, so return what is already in memory and start slow work from `onAction` or `start()`. When a result arrives later, call `redraw()` from `@api/UI` to draw the page again. A tab renders inside the settings scroll pane, so keep lists in a stack instead of a `scroll` node.

## Profile badges

The API is Kittycord's: `userProfileBadges: [badge]` in the manifest, or `addProfileBadge(badge)` and `removeProfileBadge(badge)` from `@api/Badges` with the same object. A badge has an `id`, `iconSrc` and `description` (the tooltip), and may have a `link` to open on click, `onClick(event, badge)`, `onContextMenu(event, badge)` for a right click, and `position` (`BadgePosition.START` or `END`).

`shouldShow({ userId, guildId })` and `getBadges({ userId, guildId })` are asked on the JS thread when a profile shows, at most once a second for each profile, and their answer shows from the next frame on. Answer at once, a promise is ignored. The row shows donor badges first, then GlobalBadges, the `START` badges with the last added first and the contributor badges, then Phoenix's own and the `END` badges after them. On Phoenix 2.0.101558 and newer they are all in Phoenix's badge grid, with Phoenix's badge tooltip showing `largeIconSrc` (or `iconSrc`), `description` and `infoLabel`. Older builds show ours in a row above Phoenix's. The grid tooltip also shows `name` in place of the description, `detail`, `obtainedAt` and non-common `rarity` when supplied.

`style: "round"` draws an 18px circle in the 20px slot. The grid needs the badge image hook. `contextMenu: "copy"` uses the built-in Copy Badge Name and Copy Badge Image Link actions instead of calling `onContextMenu`. Each action needs its corresponding `description` or `iconSrc`. These options also apply to the Windows x64 Badge Directory.

`openInviteModal(code)` from `@utils/discord` resolves a server invite and asks before joining. It returns a promise that resolves to true after acceptance or false on dismissal. Invalid invites, an unavailable modal and failed requests reject the promise.

## Profile sections

The API is Kittycord's: `renderProfileSection: { render, priority }` in the manifest, or `addProfileSection(id, render, priority)` and `removeProfileSection(id)` from `@api/ProfileSections`. `render({ userId, isSideBar })` returns a UiNode, text or an array of them, or a promise of one, and its answer shows from the next frame on. Sections go under Member Since in the profile popout and the DM sidebar, higher priorities first, and not in the full profile. `isSideBar` is true in the DM sidebar. A render that throws is logged and skipped. `addProfileSection(id, meta, target)` with an object instead of a function adds a button to the profile like the other UI slots.

## Member list decorators

The API is Kittycord's: `renderMemberListDecorator(props)` in the manifest, or `addMemberListDecorator(identifier, render, onlyIn)` and `removeMemberListDecorator(identifier)` from `@api/MemberListDecorators`. `onlyIn` is `"guilds"` or `"dms"`. `props` has the `type` of the list (`"guild"` or `"dm"`), the `user`, the `channel` in the DM list and `isOwner` in a member list, as raw payloads, and `guildId`.

There is no JSX here. `render` returns a decoration, an array of them or nothing. A decoration is `{ icon, text, color, background, size, tooltip, onClick }` with at least an `icon` (one of Phoenix's icon paths or an https URL) or a `text`.

`render` runs on the JS thread when a row shows, at most once a second for each row, and its answer shows right after. Answer at once, a promise is ignored. Call `refreshMemberListDecorators(userId)` when something other than the row itself changed what it would return.

## Context menus

`addContextMenuItem(navId, row)` from `@api/ContextMenu` returns a function that removes the row, and `updateContextMenuItem(navId, id, patch)`, `removeContextMenuItem(navId, id)` and `listContextMenuItems(navId)` work on it later. `navId` names the menu: `message`, `user-context`, `channel-context` (threads too), `channel-category-context`, `gdm-context`, `guild-context`, `image-context` and the others `classify_menu` returns in `plugin_api/context_menu.rs`.

A row is `{ id, label, onClick(event) }`, and `event` has the `messageId`, `channelId`, `guildId` and `userId` the menu was opened on, where known, and the modifier keys held on the click. A boolean `checked` makes it a checkbox, with `radio: true` a radio row. A click does not change `checked`, call `updateContextMenuItem` for that. `danger` draws the row red. Use `color: "#rrggbb"` to request a custom label color. Unsupported renderers use the default. `icon` is one of Phoenix's icon paths, `after` and `before` place it next to the row with that label, and `requires` (`"guild"`, `"message"` and so on, see `equicord.d.ts`) hides it where that is missing.

`render(context)` decides per opening, like the patch callbacks of Kittycord. `context` has the `navId` and the ids the menu was opened on. The optional string fields `roleId`, `emojiId`, `stickerId` and `attachmentId` identify the clicked item. They require a recognized native Copy ID row. Role menus use the Copy Role ID callback. The expression picker and media viewer need a row ID of the form `devmode-copy-id-<id>`. Hide the action when the field is absent. On message menus, `context.selectedText` holds up to 16 KiB of selected UTF-8 text. It is absent for longer selections, when Phoenix has no `search-google` row or when the selection cannot be matched to the message. The callback runs on the JS thread once each time the menu opens, while Phoenix waits up to 100 ms, and returns what to change for this opening (`label`, `checked`, `danger`, `icon`, `children`, `onClick`), `{}` to show the row as it is, or null to hide it. A row whose plugin does not answer in time is hidden.

`children` makes a submenu, with `{ type: "separator" }` for a line, and children can have children of their own. Radio rows show the same check mark as checkboxes. The server menu may show a row with `children` as a plain row.

`addContextMenuPatch(navId, patch)`, or `contextMenus: { [navId]: patch }` in the plugin, works like Kittycord's on a list of groups of rows, with a line between groups. It runs once per opening, like `render`, and gets the same `context`. The rows already in the menu carry `native` and can be moved or removed but not changed, rows you add are the rows above. `findGroupChildrenByChildId(id, children)` returns the group that holds a row, and `addGlobalContextMenuPatch(patch)` gets every menu with its `navId` first.

## Slash commands

When a command is sent as a reply, `ctx.messageReference` contains `channel_id` and `message_id` if the send hook can read them. Return `{ content }` synchronously to keep the original send and its reply settings. An async result sends a separate message.

The API is Kittycord's: `commands: [{ name, description, options, inputType, predicate, execute(args, ctx) }]`, or `registerCommand`, with `findOption`, `sendBotMessage`, `generateId` and the option types from `@api/Commands`. Commands show in Phoenix's command picker with their options, all as text. A message that starts with `/name` is cancelled before it is sent and the command runs with the options parsed from the text: `/name 3 some text` or `/name count:3 text:"some text"`. Words fill the required options first, and a string option with only optional ones after it takes the rest of the text. Content that `execute` returns is sent in place of the command, unless `inputType` is `BUILT_IN`. An error is shown as a bot message. `sendBotMessage` and the removal of the cancelled message go through `dispatchGatewayEvent`, so they show within half a second.

A command with a `usage` string reads its own text instead: `execute(ctx)` gets `rawArgs` and `args`, and returns `{ content }`, `{ reply }` or `{ cancel }`. It shows in the picker with one `args` option.

## Audio

`@api/AudioPlayer` is Kittycord's AudioPlayer API. `audio` is a name from `defaultAudioNames()` such as `"message1"`, an https or localhost URL, or a data URI. Files on disk and blob URLs are not played. Volume goes from 0 to 100 and speed from 0.0625 to 16. Players stop with the plugin.

`mixPcm(clips, duration, rate = 1)` returns a source for `playAudio` or `createAudioPlayer`. Each clip has `{ audio, offset, pitch }`. Offset and duration are in seconds. Pitch changes the speed and pitch of one clip, rate changes both for the whole mix. Later clips overwrite earlier samples where they overlap. The player uses the first channel of each integer PCM WAV. A mix can contain up to 512 clips from 32 sources of up to 1 MiB each and last up to 60 seconds before rate adjustment.

A processor gets `{ audio, type, volume, speed }` and changes it in place. The processors of all plugins run in turn for each sound a plugin loads and for each sound Phoenix plays. For Phoenix's sounds they have the same 100 ms as other handlers that run before Phoenix goes on, and Phoenix's volume already includes the user's sound volume. A Discord sound name at speed 1 plays through Phoenix, anything else through the player of the operating system.

`soundpacks()` returns Phoenix's pack ids, `"classic"` first, and `getSoundpackMap(pack)` the sounds that pack plays instead, such as `{ message1: "bit_message1" }` for `"retro"`. Both are read from Phoenix at startup and are empty if the locator fails.

The player is Media Foundation on Windows (Ogg needs the Web Media Extensions), AVFoundation on macOS and GStreamer with its good plugins on Linux.

## Native functions

When a plugin needs something only Rust can do, the Rust side registers a function and the plugin imports it from `@utils/native`:

1. Write the hook or patch in the loader, with its locator test. See [architecture.md](architecture.md#hooks-and-patches).
2. Register the function with `plugins::natives::register` once the hook is in place, the way `patches/typing.rs` registers `setSilentTyping`.
3. Add it to `Equicord.Natives` in `equicord.d.ts` as an optional member, and export it from `plugins/shared/utils/native.ts`.
4. In the plugin, check that it is there before calling it. It is missing on a build where the hook could not be installed.

## Declared patches

A manifest can carry byte patches. They are read at build time and applied by Rust before Phoenix runs, so they cannot be computed at run time. The loader puts the original bytes back when the plugin is turned off.

- `{ find, skip: "load" }` keeps Phoenix from reaching the function that uses the string `find`. `plugins/noAccountGate` is one line of this.
- `{ find, match, replace }` writes `replace` over the bytes that `match` finds, with one pattern per platform. Always give a `find` string, so a match only counts in or next to the function that uses it. A pattern needs four fixed bytes in a row and has to match exactly once.

A string anchor survives a Phoenix update far more often than a byte pattern. Use `skip` where it does the job.

## Host tweaks

A host tweak is a switch in Phoenix that a plugin holds while it runs. `setTweak(name)` holds it, `setTweak(name, false)` and `unsetTweak(name)` release the plugin's hold, and a hold is dropped when the plugin stops or is disabled. A boolean tweak stays on while any plugin holds it. `setTweak` returns `false` when the running Phoenix build has no hook for that tweak.

| Tweak | Effect |
| --- | --- |
| `composer.gift` | Hides the Nitro Gift button in the message box. |
| `dm.call` | Hides the voice and video call buttons at the top of a DM. |
| `no-f1` | Stops F1 from opening Discord's help page on Windows. |
| `no-animation-message-fade` | Shows new and deleted messages without fading them in and out. |
| `spotify-keep-playing-in-voice` | Keeps Spotify playing after talking in voice instead of pausing it. |
| `spotify-keep-activity-when-idle` | Keeps showing the Spotify activity while you are idle. |
| `stay-after-forward` | Keeps the current channel open after forwarding a message to one destination. |
| `collapse-channels` | Collapses the channel sidebar to the server rail. |
| `dm.nitro` | Hides the Nitro row in the DM list. |
| `dm.shop` | Hides the Shop row in the DM list. |
| `dm.quests` | Hides the Quests row in the DM list. |
| `Record Voice Message` | Hides the Record Voice Message button in the message box. |
| `super-reactions` | Sends every reaction you add as a super reaction. |
| `quick-reactions-N` | Sets how many quick reactions the message hover bar shows, from 1 to 20. |
| `keep-dm-calls` | Stops Discord from leaving a DM call after three minutes alone in it. |
| `no-afk-move` | Stops Discord from moving or disconnecting you for server AFK. |

## Build and try it

```sh
pnpm --dir plugins run check
pnpm --dir plugins run bundle
cargo build --release
```

Then start Phoenix as the [README](../README.md#running) says and turn the plugin on in Settings, Kittycord, Plugins. What the plugin logs and every error it throws is in `kittycord.log`.

A loader built with the `dev` feature also reads `.js` files from the `plugins` folder of the Kittycord folder and reloads one when it changes, which saves the rebuild while you work on the TypeScript:

```sh
cargo build --release -p kittycord-loader --features dev
```

Copy your bundle from `dist/plugins` into that folder. A file there replaces the built-in plugin of the same name. [architecture.md](architecture.md#files-on-disk) says where the Kittycord folder is.

## Before the pull request

- `pnpm --dir plugins run check` passes, and so do the other [checks](../CONTRIBUTING.md#checks).
- The plugin was tried in a running Phoenix. Say on which platform.
- New Rust behind it follows [style.md](style.md) and comes with its locator test.
- The title is `feat(plugins): ...`, see [CONTRIBUTING.md](../CONTRIBUTING.md#pull-requests).
