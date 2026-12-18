# Contributing

Kittycord for Discord Phoenix is a native library that runs inside Discord's process. A mistake here does not throw in a console, it crashes someone's Discord. Most of the rules below come from that.

- [docs/architecture.md](docs/architecture.md): how the loader is put together.
- [docs/style.md](docs/style.md): the rules for Rust and TypeScript code.
- [docs/plugins.md](docs/plugins.md): how to write a plugin.
- [AGENTS.md](AGENTS.md): how Phoenix code is located, the locator tests, and how not to kill normal Discord.

## Before you start

- New to Git or GitHub? Read [this guide](https://opensource.com/article/19/7/create-pull-request-github) first.
- A bug fix or a small improvement needs no ceremony. Open the pull request.
- For anything bigger, open a feature request first and say you want to build it.
- Questions go to the [Discord server](https://discord.gg/KagQ48RCSH), not to an issue.
- Security problems go through [SECURITY.md](SECURITY.md), never an issue or a pull request.

## Plugins

Writing a plugin is the main way to contribute. Before you start:

- Check the open pull requests and the [plugin requests tracker](https://discord.gg/KagQ48RCSH), so you do not build something that exists or was turned down.
- If there is no request yet, open one and say you want to build it yourself.
- Wait for feedback. Some ideas are not accepted or need changes.

> [!WARNING]
> Skipping these steps can get a plugin rejected, even when it works.

### Plugin rules

1. No niche plugins. A plugin has to be useful to a large part of the users.
2. No simple slash command plugins (like `/cat`). Make a [user-installable Discord app](https://discord.com/developers/docs/change-log#userinstallable-apps-preview) instead.
3. No simple text replacement plugins.
4. No FakeDeafen or FakeMute.
5. No StereoMic plugins.
6. No plugins that only hide or restyle parts of the UI. This one may be negotiable.
7. No plugins that work with a specific third-party bot. Official Discord apps are fine.
8. No selfbots and no API abuse: auto-replies, animated statuses, message pruning, Nitro snipers and the like.
9. No untrusted third-party APIs. Well-known services like Google or GitHub are fine.
10. No plugins that need the user to bring their own API key.
11. No new dependencies unless they are strictly needed.

**A plugin that breaks any of these is not accepted.** [docs/plugins.md](docs/plugins.md#rules) has the extra rules for a native client.

## Setup

You need:

- [Rust](https://rustup.rs) stable, with rustfmt and clippy.
- A C compiler for the plugin engine (QuickJS): the MSVC build tools on Windows, gcc or clang on Linux, the Xcode command line tools on macOS.
- [just](https://just.systems).
- [Node.js](https://nodejs.org) 22.18 or newer and [pnpm](https://pnpm.io).

```sh
git clone https://github.com/KittyCord-Production/Kittycord
cd Kittycord-2
git switch dev
just setup
just build
```

The loader embeds the bundled plugins from `dist/plugins`. The `just` recipes bundle them first. With plain `cargo`, run `just bundle` before the first build and after every plugin change.

The [README](README.md#running) says how to start Phoenix with what you built. `just` lists the other recipes.

## Checks

```sh
just test
```

That runs the format check, the plugin type-check, clippy and the tests. CI runs the same on Windows, Linux and macOS for every pull request.

- Every commit has to pass on its own.
- If you could not run a check, say so in the pull request.
- The tools under `tools/` are separate workspaces. When you change one, run `cargo fmt --check`, `cargo clippy` and `cargo test` in its folder.
- When you add or update a dependency of the loader or the injector, run `cargo deny check` ([cargo-deny](https://github.com/EmbarkStudios/cargo-deny)). [deny.toml](deny.toml) lists the allowed licenses.

## Locator tests

Addresses move with every Phoenix build, so the loader finds what it touches at run time from strings and other anchors. The locator tests run those searches against real Phoenix binaries.

- They read the binaries in `KITTYCORD_TEST_PE`, `KITTYCORD_TEST_ELF` and `KITTYCORD_TEST_MACHO`. A test whose variable is unset passes without testing anything.
- [AGENTS.md](AGENTS.md#offline-locator-tests) has the command and where each binary comes from. [tools/kittycord-images](tools/kittycord-images/README.md) fetches the newest image for all three platforms and runs the tests in one go.
- Once the `Newest images` workflow is on the default branch, it runs that tool on `dev` every day. When it fails, a new Phoenix build most likely moved something a locator reads.
- Results are pinned per build in `crates/kittycord-loader/tests/pins/`. After a Discord update, run the tests with `KITTYCORD_UPDATE_PINS=1`, review the pin diff and its `review` lines, and commit it with the fix.
- `KITTYCORD_SURVEY_PINS=1` runs a build that has no pin file without writing one: it prints what each locator found, and only broken locators and tests that need a `# by hand` value fail.
- A change that locates Phoenix code comes with a locator test in the same module.
- A pull request that touches a locator, hook, layout or image query is tested with all three variables set in one run.
- Leave another platform's pins alone unless you have its image.
- The update server's address stays out of this repository: no commits, tests, comments or pull request text.

## Platforms

Kittycord has to work on Windows, Linux and macOS. The [README](README.md#platforms) says how far each one is.

- Think a change through on all three: the `cfg` it builds under, the ABI and registers it reads, the image format (PE, ELF, Mach-O), and whether its anchor exists in each build.
- Shared locators, hooks, layouts and queries change for every platform at once. Never tune one to the image you happen to have.
- Where a platform cannot take a change yet, the code refuses there with a named log line instead of running the wrong path.
- Changes to hooking, memory or image reading are tested on a real machine. A cross `cargo check` is not a test.
- Say in the pull request where you ran it, like `tested live on windows only`.
- Normal Discord and Phoenix run under the same process name. [AGENTS.md](AGENTS.md#never-kill-normal-discord) says how to stop one without the other.

## Commits

- Lowercase, imperative, short, describing the change: `add a justfile and document it in the readme`.
- No scope prefix, no trailing period, plain ASCII, no em dash, no semicolon.
- One concern per commit.
- No build output, no `dist/`, no logs.
- Co-Authored-By is for people only. No tool or bot as an author and no "generated with" line.

## Pull requests

Branch from `dev` and open the pull request against `dev`. One concern per pull request.

The title becomes the commit on `dev` and takes the form `type(area): summary`, lowercase, imperative, no trailing period: `fix(hook): refuse frame pointer changes the argument count cannot follow`. Pick the one area the change is really about. A pull request that needs two areas is usually two pull requests. A `docs` or `ci` change with no area leaves it out: `docs: add build and run instructions to the readme`.

| Type | For |
| --- | --- |
| `feat` | Something new a user or a plugin author can use |
| `fix` | Wrong behavior made right |
| `port` | An existing feature brought to another OS or architecture |
| `update` | Anchors, offsets or pins redone for a new Phoenix build |
| `perf` | Faster or lighter, same behavior |
| `refactor` | Same behavior, different shape |
| `test` | Tests only |
| `docs` | Docs and notes only |
| `chore` | Tooling, dependencies, formatting, repository upkeep |

| Area | Covers |
| --- | --- |
| `hook` | Trampolines and code writes (`utils/hook.rs`, `utils/sys.rs`, `utils/arm64.rs`) |
| `locate` | The image reader and anchor queries (`utils/image.rs`, `components/gpui/locate.rs`) |
| `patching` | Hooked or byte-patched Phoenix behavior (`patches/`), with the patches plugins declare |
| `api` | What plugins call (`api/`: gateway, rest, users, the settings model) |
| `engine` | The QuickJS bridge that runs the TypeScript plugins (`bridge/`) |
| `ui` | The settings UI (`components/`) |
| `plugins` | The plugins, TypeScript under `plugins/` and native under `crates/kittycord-loader/src/plugins/` |
| `inject` | The launcher and installer (`crates/kittycord-inject`) |
| `devkit` | `tools/kittycord-devkit` |
| `windows`, `linux`, `macos` | Work about one platform |
| `build` | The justfile, the bundler, `build.rs`, toolchain files, `tools/kittycord-images` |
| `ci` | GitHub workflows |

Apart from the template's checklist, the description is empty by default. Add one only when a reviewer needs something the diff cannot show, like a pull request that has to land first, a setup step or where it was run.

- Lowercase, one to three short sentences: `needs #26 first. fixes text inputs, rest and the settings menu on the new windows build. tested live on windows only.`
- No test counts, image versions, diff summaries, headings, lists, bold or closing line.
- A performance change carries one table: what was measured, old, new, with the unit, and one line on how it was measured. No table, no performance claim.

## AI policy

Every rule here applies to AI output too. [AGENTS.md](AGENTS.md) has what a coding agent needs to know.

- **AI slop gets you blocked.** Code or text clearly generated without a person reviewing and cleaning it up gets you blocked from contributing: verbose text, needless comments, overcomplicated code, ignored conventions.
- **All AI use is disclosed.** Say which tool you used, like Claude Code or Codex, and how much of the work it did. Commits carry an `Assisted-by: <model>` trailer.
- **You understand all of the code.** If you cannot explain what your change does and how it fits in without an AI tool, do not send it.
- **No AI-written text in issues, discussions or pull requests.** Cut it down until it is short and to the point.

## Helping the community

Answering questions in the support channel of the [Discord server](https://discord.gg/KagQ48RCSH) always helps.

## Conduct and license

Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).

Kittycord is free software under GPL-3.0-or-later, see [LICENSE](LICENSE). What you contribute is released under the same license.
