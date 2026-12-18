# Agent notes

The rules for people are the rules for agents: [CONTRIBUTING.md](CONTRIBUTING.md) for checks, commits and pull requests, [docs/style.md](docs/style.md) for code, [docs/architecture.md](docs/architecture.md) for how the loader is built. Read them before planning or writing anything. These notes add what is easy to get wrong.

## Prefer flat Rust

Use the short modern form when it reads better, and keep the main path unindented.

- `let Some(x) = y else { return };` over `match y { Some(x) => x, None => return }` or a body nested in `if let`.
- `?` over a `match` that only passes the error on. Add context with `map_err` or `ok_or_else`.
- `matches!`, `is_some_and`, `map_or` and destructuring over a `match` or `if let` that only yields a bool or a default.
- Early `return` or `continue`, or an `if let ... && let ...` chain, over nested `if`.
- Inline format arguments: `format!("{name}")` over `format!("{}", name)`.

Keep the `match` when both arms do real work or the error is needed for the log, `let else` throws it away. Use this in code you write or touch, do not rewrite the rest.

## Locating Phoenix code: avoid hex patterns

Don't rely on hex byte signatures when anything else works. Find targets through string literals, panic `Location`s, `lea_refs`, the call graph and `.rdata` vtable slots. Don't use hex instruction patterns (prologues like `55 41 57 ... 48 C7 85 .. FE FF FF FF`) when another way exists. Hex is only for the last step, reading an offset or immediate out of one instruction, or when nothing else reaches the target. `components/gpui/locate.rs` shows the style.

Patterns tie a locator to one compiler output and one ISA, need a copy per platform and break on rebuilds. String and call-graph anchors hold across builds and across Windows, Linux and macOS.

## Offline locator tests

The locator tests load real Phoenix binaries from disk and skip when the env vars are unset.

- `KITTYCORD_TEST_PE`: the Windows `Discord.exe` from `%LOCALAPPDATA%\DiscordPhoenix\app\`
- `KITTYCORD_TEST_ELF`: `discord-phoenix` extracted from the Linux AppImage (7-Zip can open it)
- `KITTYCORD_TEST_MACHO`: the executable inside the macOS app bundle's `Contents/MacOS`

```sh
KITTYCORD_TEST_PE=<PE> KITTYCORD_TEST_ELF=<ELF> KITTYCORD_TEST_MACHO=<Mach-O> cargo test -q -p kittycord-loader -- --test-threads=1
```

What the locators find on one build is kept in `crates/kittycord-loader/tests/pins/<platform>-<build>.txt`. After a Discord update, point the vars at the new binaries and run the same command with `KITTYCORD_UPDATE_PINS=1`. It writes the new build's file and prints every pin it adds, changes or drops, so review the diff before you commit it. When it writes a file for a new build, it deletes that platform's files beyond the two newest by their `First written` line and prints which. Values that are not addresses (offsets, sizes, counts, indexes, ids, bytes) also get a `review` line when they changed or no other build of that platform pins them, look at each of those first. Another build means any build of that platform with a file in `tests/pins`, so a value that falls back to `none` or to an older build's value gets no `review` line, and a run without `review` lines does not prove the values right. Lines that end in `# by hand` are inputs no test can locate. A test that needs one fails by name and says how to find it. A broken locator fails by name.

To see what the locators find on a build that has no pin file without writing anything, set `KITTYCORD_SURVEY_PINS=1` instead. A build that has a file is checked as usual, one without a file prints a `survey` line per value, and a broken locator or a test that needs a `# by hand` value still fails by name. It is allowed in CI, `KITTYCORD_UPDATE_PINS` is not, and setting both is refused.

`tools/kittycord-images` fetches the newest Windows, Linux and macOS images and runs these tests against all three in one go, see its README. With `--builds 4` it runs them on the newest build of each of the last four days, one run per build in survey mode. The `Newest images` workflow does the same daily and on every loader push to `dev`, so a locator that only fits the newest build fails before the next bump.

## Never kill normal Discord

Normal Discord and Phoenix both run as `Discord.exe`. `taskkill //IM Discord.exe` closes normal Discord too. Kill only by path:

- Phoenix: `%LOCALAPPDATA%\DiscordPhoenix\app\Discord.exe`
- Normal: `%LOCALAPPDATA%\Discord\app-*\Discord.exe`

Phoenix loads `target/release/kittycord.dll` as `version.dll`.

## Linux

Run Phoenix from the AppImage with `LD_PRELOAD=libkittycord.so`. The Linux constructor only attaches when the exe is named `discord-phoenix`. The log is `~/.local/share/kittycord/phoenix-next/kittycord.log`.

Test Linux and macOS changes on a real machine, not only with a cross `cargo check`.

## Plugins

Run `pnpm install` and `pnpm run bundle` in `plugins/` before the Rust build. RE notes are in `docs/re/`.
