<div align="center">
  <a href="https://kittycord.dev">
    <img src="https://raw.githubusercontent.com/KittyCord-Production/Kittycord/main/browser/logo.png" width="440" alt="Kittycord">
  </a>
  <p><b>Kittycord for Discord Phoenix, the new Discord desktop app.</b></p>
  <p>
    <a href="https://github.com/KittyCord-Production/Kittycord/releases/tag/phoenix-beta"><img src="https://img.shields.io/badge/phoenix-beta-FF5FA6?style=for-the-badge&labelColor=1f141b" alt="Beta"></a>
    <a href="https://github.com/KittyCord-Production/Kittycord/commits/phoenix"><img src="https://img.shields.io/github/last-commit/KittyCord-Production/Kittycord/phoenix?style=for-the-badge&label=updated&color=FF8AC4&labelColor=1f141b" alt="Last commit"></a>
    <a href="https://discord.gg/KagQ48RCSH"><img src="https://img.shields.io/badge/discord-join-FF5FA6?style=for-the-badge&logo=discord&logoColor=white&labelColor=1f141b" alt="Discord"></a>
    <a href="./LICENSE"><img src="https://img.shields.io/badge/license-EUPL--1.2-FF8AC4?style=for-the-badge&labelColor=1f141b" alt="License"></a>
  </p>
  <p>
    <a href="https://github.com/KittyCord-Production/Kittycord/releases/latest"><b>Installer</b></a>
    &nbsp;·&nbsp;
    <a href="https://kittycord.dev"><b>kittycord.dev</b></a>
    &nbsp;·&nbsp;
    <a href="https://discord.gg/KagQ48RCSH"><b>Discord</b></a>
    &nbsp;·&nbsp;
    <a href="#plugins"><b>Plugins</b></a>
    &nbsp;·&nbsp;
    <a href="#faq"><b>FAQ</b></a>
  </p>
</div>

This branch is Kittycord for Discord Phoenix, the native desktop app Discord is rolling out. The classic Discord app keeps using the normal Kittycord from the `main` branch, and both can live side by side on one PC.

Kittycord Phoenix is a beta. Phoenix itself is still early, so a Discord update can switch single features off for a while. Kittycord updates itself as soon as a fix is out.

## Installing

> **Requirements:** Windows 10 or 11 (x64) and the Discord Phoenix app, started once.

1. **Download** [`Kittycord-Installer.exe`](https://github.com/KittyCord-Production/Kittycord/releases/latest) from the latest release.
2. **Run it** and tick the row **Discord Phoenix (Beta)**. You can leave your classic Discord ticked too.
3. Click **Install**. The installer puts the Kittycord Phoenix launcher in `%LOCALAPPDATA%\Kittycord\phoenix` and adds two shortcuts:
   - **Kittycord Phoenix** starts Discord with Kittycord.
   - **Kittycord Phoenix (safe mode)** starts Discord without plugins, in case something misbehaves after a Discord update.

Open **User Settings → Kittycord Settings** to turn plugins on or off and pick a theme. **Ctrl+Shift+X** opens the Kittycord DevTools.

To uninstall, run the installer again, tick **Discord Phoenix (Beta)** and click **Uninstall**. Discord's own files are never changed, so your Discord keeps working either way.

## Updates

The launcher checks the [`phoenix-beta`](https://github.com/KittyCord-Production/Kittycord/releases/tag/phoenix-beta) release every time it starts Discord and installs a newer build before Discord opens. Plugins update from the same place.

## Themes

The **Themes** tab in Kittycord Settings comes with three themes: **Kittycord**, **Kittycord Light** and **Hello Kitty**. Phoenix themes set Discord's colours (backgrounds, accent, text and borders). You can also add your own `.theme.css` files to the themes folder.

## Plugins

**Made for Kittycord**

| Plugin | What it does |
|---|---|
| Anti Move | Moves you back to your voice channel when someone drags you somewhere else. |
| Anti Ping | Hides ping badges, sounds and popups on chosen servers instead of muting them. |
| Bookmarks | Saves messages privately beyond the pin limit so you can find them again. |
| Command Studio | Your own slash commands with arguments, several messages in a row and packs to add. |
| Kittycord Badges | Shows Kittycord team, supporter and custom badges on profiles, and the team tag in DMs. |
| Kitty Search | Finds any server or channel and jumps to it with Ctrl+Shift+K. |
| Message Tags | Labels messages privately so you can find them again. |
| Move To Me | Pulls someone into your voice channel from the right click menu. |
| Reminders | Reminds you about a message later with a notification. |
| Scheduled Messages | Sends messages later while Discord is open. |
| Signature | Adds your signature line to the end of every message you send. |
| Status Watch | Notifies you when someone you watch comes online, goes idle or goes offline. |

<details>
<summary>All other plugins</summary>

| Plugin | What it does |
|---|---|
| Always Expand Roles | Always expands the role list in profile popouts. |
| Always Super | Sends every reaction you add as a super reaction. |
| Anonymise File Names | Anonymises the names of uploaded files while keeping their extensions. |
| Bigger Stream Preview | Opens the preview of someone's stream full size from the menu on them. |
| Block Keywords | Hides messages containing words or patterns you choose. |
| Blur NSFW | Blurs images, videos and GIFs in NSFW channels until clicked. |
| Call Timer | Shows how long you have been in a voice call. |
| Clear URLs | Removes tracking parameters from links you send and receive. |
| Collapse Channels | Collapses the channel list to the server rail and brings it back. |
| Ctrl Enter Send | Enter starts a new line and Ctrl+Enter sends. |
| DeArrow | Replaces YouTube titles and thumbnails in embeds using DeArrow. |
| Desktop Themes | Live `.theme.css` themes and the Themes tab. |
| Disable Call Idle | Stops Discord from leaving a DM call after 3 minutes alone and from moving idle members to AFK. |
| Emoji Spam | Reacts to a message with a series of emojis, or spells a word in letter emojis. |
| Favorite Anything | Adds the GIF favorite star to images, image links and videos. |
| Fix Embeds | Rewrites X, Instagram, TikTok and custom links for working embeds. |
| Font Changer | Changes Discord's fonts. |
| Game Activity Toggle | Adds a game activity button next to the mute button. |
| GIF Names | Names your GIFs so `:name:` in a message sends them. |
| GIF Paste | Puts a GIF chosen in the picker into the message box instead of sending it. |
| GIF Shuffle | Adds a button to the GIF picker that sends a random favorite GIF. |
| Hide Composer Buttons | Hides extra buttons in the message bar, like Gift and Voice Message. |
| Member Count | Shows how many members a server has, and how many are online, in its tooltip. |
| Message Latency | Marks messages that took long to send with a clock in their header. |
| Message Logger | Keeps deleted messages and edit history. |
| More Quick Reactions | Shows more quick reactions in the message hover bar. |
| New Guild Settings | Applies mute and notification settings when you join a new server. |
| No Accidental Calls | Hides the call buttons at the top of a DM. |
| No Ads | Hides Nitro, Shop and Quests in the DM list and the Gift button. |
| No Animations | Turns off various Discord animations. |
| No Blocked Messages | Hides messages from blocked (and optionally ignored) users completely. |
| No F1 | Stops F1 from opening Discord's help page. |
| No Pending Count | Hides the badge counts of incoming friend and message requests. |
| No Profile Themes | Strips profile themes, effects, avatar decorations and name styles. |
| No Reply Mention | Stops your replies from pinging the person you reply to. |
| No Telemetry | Blocks Discord's analytics events and client metrics. |
| Notification Volume | Plays notification, call and other app sounds quieter. |
| Platform Indicators | Shows which devices people are online from: desktop, mobile, web or console. |
| Questify | Notifies you of new and finished quests, and hides the ones you don't want. |
| Quick Delete | Deletes your message without asking to confirm. |
| Read All | Adds a button under Home that marks every server as read. |
| Reverse Image Search | Searches the web for an image in a message, from the message menu. |
| Send And Forget | Stays in the current channel after forwarding a message. |
| Send Timestamps | Turns a time in backticks, like `13:37`, into a Discord timestamp. |
| Server List Indicators | Shows online friend and server counts under Home. |
| Session Notifier | Notifies you when your account signs in on a new device. |
| Show Me Your Name | Shows people's usernames next to their nicknames. |
| Show Timeout Duration | Shows the remaining timeout next to usernames. |
| Silent Message Toggle | Sends messages without notifying anyone, always or with a prefix. |
| Silent Typing | Stops Discord from showing others that you are typing. |
| Spoiler Mode | Adds a toggle that spoilers everything you send. |
| Spotify Tweaks | Keeps Spotify playing while you talk in voice and keeps its activity while you are idle. |
| Taptap | Double-click a message to reply, or your own to edit. |
| Text Replace | Rewrites your outgoing messages by find and replace rules. |
| Translate | Translates messages from the message menu, or every message in chosen channels. |
| Typing Indicator | Shows a typing icon next to a channel while someone types in it. |
| Unsuppress Embeds | Hides or shows embeds on messages from the message menu. |
| Valid User | Fixes mentions of people Discord hasn't loaded yet showing as @unknown-user. |
| View Icons | Lets you copy and save avatars opened in the media viewer. |
| View Raw | Opens a message's raw text and JSON in a viewer. |
| Voice Indicator | Shows a speaker icon next to anyone in a voice channel you can see. |

</details>

## FAQ

<details>
<summary>Does Kittycord Phoenix replace the normal Kittycord?</summary>

No. The normal Kittycord keeps working on the classic Discord app. Kittycord Phoenix is only for the new Phoenix app, and you can have both installed.

</details>

<details>
<summary>Some features from the normal Kittycord are missing</summary>

Phoenix is a completely new app, so every feature has to be rebuilt for it. Modes, Kittycord Studio and KittyPet are planned. Some things, like custom CSS on any element, are not possible on Phoenix yet.

</details>

<details>
<summary>Discord says it is newer than Kittycord supports</summary>

Discord ships Phoenix builds often. Kittycord still starts, but single features can stay off until the next Kittycord update. You can hide the notice with **Don't show again**.

</details>

<details>
<summary>Discord doesn't start or behaves strangely</summary>

Start Discord with the **Kittycord Phoenix (safe mode)** shortcut. It runs without plugins. Then turn plugins on one by one in Kittycord Settings to find the one causing trouble, and tell us in [Discord](https://discord.gg/KagQ48RCSH).

</details>

## License

This branch is licensed under the [EUPL-1.2](./LICENSE). The Kittycord **name**, **logo**, **cat artwork** and the **kittycord.dev** brand are not part of that license. Official builds come only from [this repository's releases](https://github.com/KittyCord-Production/Kittycord/releases) and [kittycord.dev](https://kittycord.dev).

## Disclaimer

Discord is a trademark of Discord Inc. and is only mentioned here to describe what Kittycord works with. That does not imply any affiliation with or endorsement by Discord Inc.

<details>
<summary>Using Kittycord violates Discord's terms of service</summary>

Client modifications are against Discord's Terms of Service. Discord has been fairly indifferent about them and there are no known bans for using client mods, but if your account is essential to you, don't use any client mod to be safe. Avoid posting screenshots with Kittycord in servers where that could get you banned.

</details>
