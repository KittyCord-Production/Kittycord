# Kittycord Installer

| Script | Platform | For whom | What it does |
|---|---|---|---|
| `windows/` | Windows | **End users** (built into `Kittycord-Installer.exe` by CI) | Graphical installer in Rust: downloads the latest `desktop.asar` from GitHub Releases, checks its SHA-256 and patches Discord. Also sets up Kittycord for Discord Phoenix. No repo/pnpm needed. |
| `Kittycord-Install.ps1` | Windows | **Developers** | Patches Discord to load your local `dist/desktop` build (run `pnpm build` first). |
| `macos/KittycordInstaller` + `macos/dialogs.applescript` | macOS | **End users** (packed into `Kittycord Installer.app` by `build-macos-app.py`) | The app you double-click: native dialogs for Install / Repair / Uninstall, which Discord to patch and the creator code, then it drives the script below. |
| `Kittycord-Install-macOS.command` | macOS | **End users**, **Developers** | Downloads the latest `desktop.asar` and patches Discord.app. Runs inside the app, from a double-click, or over `curl`. Has Install / Repair / Uninstall built in. |

`Kittycord-Uninstall.ps1` reverts the Windows installs; the macOS script reverts itself via its Uninstall option.

## macOS

Download `Kittycord-Installer-macOS.zip` from the latest release and unzip it — inside is
`Kittycord Installer`, an app with the Kittycord icon that asks what to do in normal Mac dialogs.
Discord must be the standard app from [discord.com](https://discord.com/download) in
`/Applications` (or `~/Applications`), launched once; Stable, PTB and Canary are all supported and
can be patched in one run. Because the app isn't signed, the first launch needs
**right-click → Open** rather than a double-click; after that macOS remembers your choice. If macOS
refuses that too, open **System Settings → Privacy & Security**, scroll to the blocked app and
click **Open Anyway**. From the Terminal you can run the script inside it directly:

```sh
sh -c "$(curl -fsSL https://github.com/KittyCord-Production/Kittycord/releases/latest/download/Kittycord-Install-macOS.command)"
```

If Discord lives somewhere the script can't write, it tells you to re-run with `sudo`. When the
folder belongs to you and macOS still blocks the write, your terminal app needs **App Management**
permission under System Settings → Privacy & Security. The build is cached under
`~/Library/Application Support/Kittycord/` and verified against its SHA-256 checksum.

A big Discord update replaces the patched files. Run the script again and choose **Install or
repair** to bring Kittycord back; your plugins, themes and settings stay where they are.

## System requirements

### macOS

- **macOS with the standard Discord app** from [discord.com](https://discord.com/download) in
  `/Applications` or `~/Applications`, launched at least once. Discord Stable, PTB and Canary all work.
- **An internet connection** (the script downloads the build over HTTPS and verifies it against the
  SHA-256 checksum published with each release).
- Administrator is usually **not required**. If Discord belongs to another user, the script tells you
  to re-run it with `sudo`; if macOS itself blocks the write, grant your terminal app **App
  Management** permission instead.

### Windows

- **Windows 10 (version 1803 or newer) or Windows 11**, 64-bit. The installer is a single file and
  needs **nothing extra to install**.
- **The standard Discord desktop app** from [discord.com](https://discord.com/download), launched
  at least once so it has finished setting up. (The **Microsoft Store** version of Discord can't be
  patched — use the discord.com one.)
- **An internet connection** (the installer downloads the build over HTTPS and verifies it
  against the SHA-256 checksum published with each release, and stops if they don't match).
- Administrator is **not required**. Running as your normal user is recommended (elevation can
  affect Discord's file permissions), but the installer no longer blocks it — it just warns.
- On first launch, Windows SmartScreen may show "Windows protected your PC" because the `.exe` is
  unsigned — click **"More info" → "Run anyway"**. An antivirus can also be wary of a new, unsigned
  file. Before you allow it, compare the file with its published checksum as described in
  [SECURITY.md](../SECURITY.md#verify-your-download).

The installer checks these for you and shows a clear message if something's missing (Discord not
installed, not launched yet, Store version, or no internet).

## Easiest: prebuilt `.exe`

![Kittycord Installer](preview.png)

Download **`Kittycord-Installer.exe`** from the
[latest release](https://github.com/KittyCord-Production/Kittycord/releases/latest), run it (Administrator is
not needed), pick your Discord install and click **Install**, then start Discord. The graphical installer
downloads the latest build and patches Discord (and cleanly takes over an install that another mod
patched). It is produced automatically by [.github/workflows/release.yml](../.github/workflows/release.yml).

> The `.exe` is unsigned, so Windows SmartScreen may warn on first run — choose
> "More info" → "Run anyway".

## Developer install (from source)

1. Build Kittycord once so the output exists:
   ```powershell
   pnpm install
   pnpm build
   ```
2. Run the installer (do **not** use an Administrator terminal):
   ```powershell
   pnpm inject
   ```
3. Start Discord again. You should see the Kittycord settings section.

It patches Discord Stable, PTB and Canary if found, backing up the original `app.asar` as
`_app.asar` and injecting an `app/` folder that loads `dist/desktop/patcher.js` (with an automatic
fallback to vanilla Discord if the patcher ever fails to load).

## Uninstall

```powershell
pnpm uninject
```

This removes the injected `app/` folder and restores the original `app.asar` in every Discord
version folder it finds.

## Notes

- The injected `index.js` references the **absolute path** of this repo's `dist/desktop`. If you
  move the repo, re-run the installer.
- Discord host updates create a new `app-<version>` folder; re-run the installer after a Discord
  update if Kittycord stops loading (a host-update hook handles most cases automatically).
- A standalone custom client and a Linux installer are on the roadmap.

## Tests

Both end-user installers are covered by tests that run against a throwaway Discord fixture, never
a real install. CI runs them on every release build.

```powershell
cd installer/windows; cargo test --release
```

```sh
bash installer/test/macos-install.test.sh
```

The Windows tests live next to the code in `windows/src/core.rs`. One of them compares the injected
files byte for byte against what `src/main/applyHostPatch.ts` writes. Tests that download from GitHub
only run with `cargo test --release -- --include-ignored`.
