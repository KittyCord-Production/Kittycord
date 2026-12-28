<div align="center">
  <a href="https://kittycord.dev">
    <img src="./browser/logo.png" width="440" alt="Kittycord">
  </a>
  <p><b>The cutest Discord client mod — plugins, themes and a whole lot of pink.</b></p>
  <p>
    <a href="https://github.com/KittyCord-Production/Kittycord/stargazers"><img src="https://img.shields.io/github/stars/KittyCord-Production/Kittycord?style=for-the-badge&logo=github&label=stars&color=FF5FA6&labelColor=1f141b" alt="Stars"></a>
    <a href="https://github.com/KittyCord-Production/Kittycord/commits/main"><img src="https://img.shields.io/github/last-commit/KittyCord-Production/Kittycord?style=for-the-badge&label=updated&color=FF8AC4&labelColor=1f141b" alt="Last commit"></a>
    <a href="https://discord.gg/KagQ48RCSH"><img src="https://img.shields.io/badge/discord-join-FF5FA6?style=for-the-badge&logo=discord&logoColor=white&labelColor=1f141b" alt="Discord"></a>
    <a href="./LICENSE"><img src="https://img.shields.io/github/license/KittyCord-Production/Kittycord?style=for-the-badge&color=FF8AC4&labelColor=1f141b" alt="License"></a>
  </p>
  <p>
    <a href="https://github.com/KittyCord-Production/Kittycord/releases/latest"><b>⬇️ Download</b></a>
    &nbsp;·&nbsp;
    <a href="https://kittycord.dev"><b>🐾 kittycord.dev</b></a>
    &nbsp;·&nbsp;
    <a href="https://discord.gg/KagQ48RCSH"><b>💬 Discord</b></a>
    &nbsp;·&nbsp;
    <a href="#-features"><b>🌸 Features</b></a>
    &nbsp;·&nbsp;
    <a href="#-faq--troubleshooting"><b>❓ FAQ</b></a>
  </p>
</div>

Kittycord is a Discord client modification — a plugin and theme platform that adds hundreds of
features to Discord while keeping it lightweight and privacy-friendly.

## 🌸 Features

- **400+ built-in plugins** covering chat, appearance, voice, moderation and utility — toggle
  anything on or off in seconds, no extra downloads needed.
- **Themes & QuickCSS** — restyle your whole client, or live-edit your own CSS right inside
  Discord. Kittycord Studio lets you design a theme with a visual editor and publish it to a
  community gallery.
- **Kittycord exclusives** — a desktop cat companion (KittyPet), animated avatar decorations,
  custom profile badges and name colors, Modes (one-click setting profiles), CommandStudio
  (build your own text commands and share them as packs), Message Reminders, Quiet Hours,
  Message Tags, and Settings Sharing with friends.
- **Custom plugin folder** — drop in your own plugins and they build right alongside the
  built-in ones.
- **Safe auto-updates** — Kittycord keeps itself current in the background on your choice of a
  Stable or Beta channel, and every download is verified against a published SHA-256 checksum
  before it's applied.
- **A cute installer in your language** — English, Deutsch, Español, Français and Русский,
  auto-detected from your system.

## 📦 Installing

> **Requirements:** Windows 10 (1803+) / 11 or macOS, the standard Discord app from
> [discord.com](https://discord.com/download) (launched once), and an internet connection.

### Windows

1. **Download** [`Kittycord-Installer.exe`](https://github.com/KittyCord-Production/Kittycord/releases/latest)
   from the latest release.
2. **Run it**, pick your Discord install and click **Install**. (Windows SmartScreen may warn
   because the exe is unsigned — click **"More info" → "Run anyway"**.)
3. **Done!** Discord restarts on its own and comes back patched, pink and purring.

![Kittycord Installer](installer/preview.png)

### macOS

1. **Download** `Kittycord-Installer-macOS.zip` from the [latest release](https://github.com/KittyCord-Production/Kittycord/releases/latest) and unzip it — you get `Kittycord Installer`, a normal Mac app.
2. **Right-click** `Kittycord Installer` and choose **Open**, then confirm. (The app isn't signed,
   so a plain double-click is blocked the first time. If macOS refuses the right-click route as
   well, open **System Settings → Privacy & Security**, scroll to the blocked app and click
   **Open Anyway**.)
3. Choose **Install or repair**, pick which Discord to patch, and start Discord again to see
   Kittycord.

Prefer the Terminal? One line does the same thing:

```sh
sh -c "$(curl -fsSL https://github.com/KittyCord-Production/Kittycord/releases/latest/download/Kittycord-Install-macOS.command)"
```

### Linux

Works with the `.deb` and `.tar.gz` Discord from [discord.com](https://discord.com/download).
Paste this into a terminal:

```sh
bash -c "$(curl -fsSL https://github.com/KittyCord-Production/Kittycord/releases/latest/download/Kittycord-Install-Linux.sh)"
```

If Discord lives in a system folder like `/usr/share` or `/opt`, it asks you to rerun with `sudo`.
Flatpak and Snap versions of Discord are read-only and can't be patched, so use the browser
extension below for those.

To uninstall on any platform, run the installer again and choose **Uninstall** — it restores a
completely clean Discord. See [installer/README.md](installer/README.md) for all the details and
console alternatives.

## Use it in your browser

Kittycord also runs on discord.com without touching the desktop app. Every
[release](https://github.com/KittyCord-Production/Kittycord/releases/latest) ships the browser
builds next to the installer:

| File | For |
|---|---|
| `extension-chrome.zip` | Chrome, Edge, Brave and other Chromium browsers |
| `extension-firefox.zip` | Firefox |
| `Kittycord.user.js` | Tampermonkey, in any browser |

**Chromium browsers:** unzip the file somewhere permanent, open `chrome://extensions`, switch on
**Developer mode**, click **Load unpacked** and pick the unzipped folder.

**Firefox:** the zip isn't signed, so it needs Firefox Developer Edition or Nightly with
`xpinstall.signatures.required` set to `false`. To try it without that, open
`about:debugging → This Firefox → Load Temporary Add-on` and pick the zip; it stays until you
close the browser.

**Userscript:** install Tampermonkey, then open `Kittycord.user.js` from the release page and
confirm. Violentmonkey and Greasemonkey on Firefox can't run it, because they can't replace things
on `window` on a site that sends a CSP. The release also contains `Kittycord.user.css`, which the
userscript already includes, so the `.js` file is all you need.

Plugins, themes and QuickCSS all work the same way as on the desktop. Everything that needs a real
client stays behind: the installer, background updates, and importing a setup from your disk.

## Bring your setup with you

Coming from another client mod? Kittycord can take its configuration over instead of making you
rebuild it. Open **Settings → Import setup** and it lists what it finds on this computer, each
with the number of plugins, themes and custom CSS it holds — BetterDiscord, Vesktop, Equibop and
the other common mods are all read. Click **Bring it over** and tick what you want: the plugins you
had switched on with their settings, your theme files, your custom CSS, or all three. Nothing on
the other side is changed or deleted, so you can always go back.

A settings backup you exported yourself works too. The same screen has **Load a backup file** for
that.

## 🧩 Writing your own plugin

You don't need to build Kittycord from source to run your own plugin. Open
**Settings → Plugins**, switch on **Custom Plugins**, then click **Open plugins folder**. Inside
you'll find `example.plugin.js` — a commented, working plugin you can copy and rework. After every
change reload Discord with <kbd>Ctrl</kbd>+<kbd>R</kbd>; your plugin then appears in the plugin
list under the **Show Custom** filter, switched off until you enable it.

A file is plain JavaScript, no TypeScript and no JSX, and everything it needs comes from the
`Kittycord` object that gets handed to it — `Kittycord.Webpack`, `Kittycord.Webpack.Common`,
`Kittycord.Api`, `Kittycord.Util` and `Kittycord.Components`. `import` and `require` are not
available.

```js
module.exports = definePlugin({
    name: "ExamplePlugin",
    description: "Shows a toast whenever you send a message.",
    authors: [{ name: "you", id: 0n }],

    onBeforeMessageSend(channelId, message) {
        Kittycord.Webpack.Common.showToast("You said: " + message.content);
    }
});
```

> [!WARNING]
> A custom plugin runs with full access to your account, your messages and your token. Only add
> code you have read and understand. If somebody sends you a file and tells you to drop it in this
> folder, they are trying to steal your account.

## ❓ FAQ & Troubleshooting

<details>
<summary><b>Windows / my antivirus warns about the installer</b></summary>

The exe is not code-signed (certificates are expensive), so SmartScreen shows "Windows protected
your PC" on first run — click **"More info" → "Run anyway"**. Some antivirus tools flag it for
the same reason; the installer is open source (see [installer/](installer/)) and every release
is built automatically from this repository by CI, so you can verify exactly what it does.
</details>

<details>
<summary><b>Is Kittycord safe?</b></summary>

- **Open source:** every line of code, including the installers, is in this repository.
- **Built by CI, not on someone's PC:** every release comes straight from
  [GitHub Actions](https://github.com/KittyCord-Production/Kittycord/actions), in public.
- **Reproducible:** the same commit always produces a byte-identical build, so anyone can
  rebuild it and compare checksums.
- **Verified updates:** every download ships with a SHA-256 checksum that the installer and
  the updater check before applying anything. See [SECURITY.md](SECURITY.md).
- **Private:** no messages, tokens or personal data leave your client. See the
  [privacy policy](PRIVACY_POLICY.md).
- **Tested every night:** an automatic check runs every plugin against live Discord, so breakage
  after a Discord update is caught fast.

Some plugins automate things on your account (for example ghost typing or auto moving between
voice channels). They're off by default and are marked as not recommended because Discord can
flag accounts that use them. Turning them on is your call.
</details>

<details>
<summary><b>Discord updated and Kittycord is gone</b></summary>

Big Discord host updates occasionally replace the patched files. On Windows, run
`Kittycord-Installer.exe` again and click **Repair** or **Install**. On macOS, run
`Kittycord Installer` again (or the one-line Terminal command above) and choose
**Install or repair**. Your plugins, themes and settings are kept either way.
</details>

<details>
<summary><b>The installer says my Discord can't be patched</b></summary>

The **Microsoft Store** version of Discord is sandboxed and can't be modified. Uninstall it,
install Discord from [discord.com/download](https://discord.com/download), launch it once, then
run the installer again.
</details>

<details>
<summary><b>Will I get banned for using this?</b></summary>

Client mods are against Discord's Terms of Service, but there are no known cases of bans just
for using them — see the [disclaimer](#%EF%B8%8F-disclaimer) below for the honest version.
</details>

## 🛠️ Developer Build

<details>
<summary>Build and install Kittycord from source</summary>

### Dependencies

[Git](https://git-scm.com/download) and [Node.JS LTS](https://nodejs.dev/en/) are required.

Install `pnpm`:

> :exclamation: This next command may need to be run as admin/root depending on your system, and you may need to close and reopen your terminal for pnpm to be in your PATH.

```shell
npm i -g pnpm
```

> :exclamation: **IMPORTANT** Make sure you aren't using an admin/root terminal from here onwards. It **will** mess up your Discord/Kittycord instance and you **will** most likely have to reinstall.

Clone Kittycord:

```shell
git clone https://github.com/KittyCord-Production/Kittycord
cd Kittycord
```

Install dependencies:

```shell
pnpm install --frozen-lockfile
```

Build Kittycord:

```shell
pnpm build
```

Inject your local build into the Discord desktop client (Windows):

```shell
pnpm inject
```

Start Discord again and the Kittycord settings section appears. Re-run the script after
`pnpm build` whenever you want your latest changes in the client; revert everything with
`pnpm uninject`.

### Web extension / userscript

```shell
pnpm buildWeb
```

After building, locate the appropriate ZIP file in the `dist` directory and follow your
browser's guide for installing custom extensions, if supported.

Note: The Firefox extension zip requires Firefox for Developers.

</details>

## 📜 License & Branding

Kittycord's code is free software under the [GPL-3.0 license](./LICENSE). You're welcome to
use, study, change and redistribute it under that license's terms: keep the license and the
copyright notices intact, and make your source code available.

The Kittycord **name**, **logo**, **cat artwork** and the **kittycord.dev** brand are not part
of that license. If you publish a modified version, give it its own name and its own artwork,
and don't present it as official Kittycord or as affiliated with us. A short credit line like
"based on Kittycord" is appreciated, but the naming rule is not optional.

Official builds come only from [this repository's releases](https://github.com/KittyCord-Production/Kittycord/releases)
and [kittycord.dev](https://kittycord.dev) — anything else is somebody else's build, and we
can't vouch for what's in it.

## ⚠️ Disclaimer

Discord is a trademark of Discord Inc., and is solely mentioned here for the sake of descriptivity.
Mentioning it does not imply any affiliation with or endorsement by Discord Inc.

<details>
<summary>Using Kittycord violates Discord's terms of service</summary>

Client modifications are against Discord’s Terms of Service.

However, Discord is pretty indifferent about them and there are no known cases of users getting banned for using client mods! So you should generally be fine if you don’t use plugins that implement abusive behaviour. But no worries, all inbuilt plugins are safe to use!

Regardless, if your account is essential to you and getting disabled would be a disaster for you, you should probably not use any client mods (not exclusive to Kittycord), just to be safe.

Additionally, make sure not to post screenshots with Kittycord in a server where you might get banned for it.

</details>
