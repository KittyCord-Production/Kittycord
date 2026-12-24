# Kittycord

Kittycord is a client mod for Discord Phoenix, Discord's native desktop client. It is in beta. Plugins are being ported from the classic Kittycord client and some features are incomplete or missing.

Website: https://kittycord.dev
Discord: https://discord.gg/KagQ48RCSH

## Platforms

| Platform | State |
| --- | --- |
| Windows | Most complete. Features are built here first. |
| Linux | Plugins, gateway events and the settings pages work. Some hooks and integrations are not ported yet. |
| macOS | The loader attaches. Plugins and the settings pages are not ported yet. |

## Building

Requirements: Git, Rust, just, Node.js 22.18 or newer and pnpm.

```shell
git clone https://github.com/KittyCord-Production/Kittycord
cd Kittycord
just setup
just build
```

## Running

Windows

```shell
just inject
```

Close Discord Phoenix first. `just uninject` removes the installed loader, and `just launch` starts Phoenix with Kittycord once.

Linux

```shell
just launch /path/to/discord-phoenix
```

Or start Phoenix with `LD_PRELOAD=/path/to/libkittycord.so`.

macOS

```shell
just launch "/path/to/Discord Phoenix.app"
```

This copies Phoenix to `~/Applications/Kittycord Phoenix.app`, signs the copy and starts it with Kittycord loaded.

To use your own name and icon, add `--name` and `--icon` (or `--image`). PNG, JPEG, WebP, GIF and ICO files work.

```shell
target\release\kittycord-inject.exe --install --name "My Chat" --icon C:\path\to\icon.png
just launch --name "My Chat" --icon /path/to/icon.png /path/to/discord-phoenix
```

On Windows, `just inject` also takes them, but a name with spaces only works with the command above. On Linux and macOS, launching without them goes back to the default.

The log is at `%LOCALAPPDATA%Kittycordphoenix-nextkittycord.log` on Windows and `~/.local/share/kittycord/phoenix-next/kittycord.log` on Linux and macOS.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md). Run `just` to list the available recipes.

## Disclaimer

Discord is a trademark of Discord Inc. and is mentioned only for descriptive purposes. Mention of Discord does not imply any affiliation with or endorsement by Discord Inc.

Client modifications are against Discord's Terms of Service. Do not post screenshots that show Kittycord in a server where client mods are not allowed.

## License

Kittycord is free software under the GNU General Public License, version 3 or any later version. See [LICENSE](LICENSE) and [NOTICE.md](NOTICE.md).
