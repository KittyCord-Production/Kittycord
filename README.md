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

The log is at `%LOCALAPPDATA%\Kittycord\phoenix-next\kittycord.log` on Windows and `~/.local/share/kittycord/phoenix-next/kittycord.log` on Linux and macOS.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md). Run `just` to list the available recipes.

## Disclaimer

Discord is a trademark of Discord Inc. and is mentioned only for descriptive purposes. Mention of Discord does not imply any affiliation with or endorsement by Discord Inc.

Client modifications are against Discord's Terms of Service. Do not post screenshots that show Kittycord in a server where client mods are not allowed.

## License

Kittycord is free software under the GNU General Public License, version 3 or any later version. See [LICENSE](LICENSE) and [NOTICE.md](NOTICE.md).
