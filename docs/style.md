# Code style

The rules for Rust in `crates/` and `tools/` and for TypeScript in `plugins/`. rustfmt and clippy are the baseline, and `tsc` in strict mode for the plugins. This file is what they cannot check.

The workflow rules (checks, commits, pull requests, platforms) are in [CONTRIBUTING.md](../CONTRIBUTING.md). How Phoenix code is located is in [AGENTS.md](../AGENTS.md).

## Do no harm

These come before everything else.

- Never break normal Discord. Act on Phoenix only, and pick it by path, never by process name. See [AGENTS.md](../AGENTS.md#never-kill-normal-discord).
- Stay inside Phoenix. Keep away from the media engine pipe, the system helper pipes, the overlay channels and the app port. Never read account secrets. Never touch checkout, card entry or captcha webviews.
- Phoenix reports itself to Discord's servers like the normal client. Leave that identity alone.
- A patch or hook that cannot find its target turns that one feature off and logs it once. It never guesses an address and never writes blind.

## Scope

- The smallest change that solves the problem. No refactor on the side, no option nobody asked for, no abstraction for one or two call sites.
- Search before you add, for the name and for the shape. The second copy of any logic becomes a helper in the module that owns it.
- Delete dead code. Do not comment it out.

## Rust

### Unsafe and hooks

Hooking a live process and writing into its code is the job, so `unsafe` is normal here. It still has to be earned.

- Every `unsafe` block has a `// SAFETY:` line above it that says why it holds: the target was matched in the host's code, the replacement is no longer than the original, the ABI matches, the pointer was set before the patch.
- A detour's type is written out as `extern "C-unwind" fn(...)` with the target's real ABI. Its trampoline sits in an atomic that is set before the entry is patched.
- A detour that Phoenix may unwind through guards its own work with `catch_unwind`. It copies what it needs and returns fast. No file I/O, no slow work, no lock held across a call back into Phoenix.
- A hook that runs plugins before Phoenix goes on holds a Phoenix thread. It has 100 ms, then the data goes through unchanged.
- Host code is written only through `utils::sys::write_code`. A byte patch keeps the original bytes and puts them back when its plugin is turned off.
- Code that is only safe when called at a certain time or in a certain way says so in its signature (`unsafe fn`, a type that proves the precondition), not only in a comment.

### Locating

- Anchors, not hex patterns. [AGENTS.md](../AGENTS.md#locating-phoenix-code-avoid-hex-patterns) has the rule and the reasons, `utils/image.rs` has the queries.
- A locator resolves once and keeps the answer (`OnceLock`). A missing or ambiguous anchor is an `Err` that names it, so the status line explains itself.
- Report what the loader did. A status line reads `name: what happened`, with the address: `typing: hooked at 0x...`, `typing: entry not unique (3 matches)`. Never say a patch applied when it did not.
- A locator comes with a locator test in the same module that pins what it found.

### Types

- Parse at the boundary into typed structs, then trust them. Enums over bools and over matching on strings, `Option` over sentinel values.
- An address is a `usize` into the loaded image. A file offset or a size says so in its name or type and is converted only through the image helpers.
- Match your own enums exhaustively. A wildcard arm is only for someone else's enum, like an iced-x86 `Mnemonic` or a serde_json `Value`.
- Give every way a step can fail a name. `patches/typing.rs` shows the shape: a `Refusal` enum with one variant per cause and a `describe` that turns it into the status line.

### Errors

- A step that can fail returns a `Result` whose message reaches the log, with what the next reader needs to fix it: the address, the anchor, what was expected. `Option` where not found is the only outcome.
- Never drop a `Result` that matters. `let _ =` is only for best-effort I/O where nothing can be done about a failure, like writing the log.
- `unwrap` and `expect` outside tests are a smell. There is a lot of old `unwrap` in the loader. Do not add more, and replace one with `?`, `let else` or a logged skip when you touch its function.
- Prefer `?`, `let else`, `matches!`, `map_or` and destructuring over nested `if let` and `match`.

### Input

Gateway events, messages, user names, cloud blobs and files on disk are hostile until parsed.

- Bound the work, not only the memory: a size limit before reading, a time limit on plugin code, no scan of a list inside a loop over input.
- Check that a length covers every byte before reading it.
- Check first, then change, then publish. A step that fails leaves the old state whole, as `declared.rs` does when a write fails halfway.

### Platforms

- Code for one platform sits behind a `cfg`: `#[cfg(windows)]` for a Windows-only module, `#[cfg(any(windows, target_os = "linux"))]` for a shared one.
- Do not assume x86-64. `utils/hook.rs` and `utils/arm64.rs` have their own arm64 paths.
- A dependency only one platform needs goes behind that platform's condition.

### Layout

- Modules with children use `mod.rs`. One file per hooked behavior in `patches/`, one per settings page in `components/settings/tabs/`.
- Lower layers know nothing of the layers above them. `utils/` does not import from `api/`, `bridge/`, `patches/`, `plugins/` or `components/`.

### Comments

- Code that reads plainly needs no comment. Put the explanation in names, and the reason for a change in the commit.
- A short header at the top of a file is fine when the file needs one, to say what Phoenix does there and why the hook sits where it sits.
- Three marker lines belong in a body: `// SAFETY:` on unsafe, `// ASM:` on hand-assembled bytes, `// TODO:` on something left unfinished.
- Older code has more comments than that. Do not take it as the pattern for new code.

### Lints

`cargo clippy --workspace --all-targets -- -D warnings` has to pass. On top of clippy's defaults, the root `Cargo.toml` turns on a few lints for both crates:

| Lint | Why |
|---|---|
| `clippy::dbg_macro` | Debug output left behind |
| `clippy::todo`, `clippy::unimplemented` | A panic inside Discord waiting to happen |
| `clippy::self_named_module_files` | One module layout, `mod.rs` |

Silence a lint only on the item it is about, never for a whole file or crate.

### Tests

- A test name is a sentence about the behavior: `a_failed_write_puts_the_earlier_sites_back_and_stays_unapplied`.
- One test per kind of failure. Fixtures differ exactly where the code must not confuse them, and expected values are written out, not computed by the code under test.
- A locator test loads the image with `image::testing::load`, returns early when its variable is unset, and pins what it found with `Pins`. A value that changes between builds goes into the pin file, a value every build shares is asserted in the test.
- A test that needs a Discord user uses id `848339671629299742`, username `thororen`. A second user that must not be confused with the first is plainly fake: id `1`, username `nobody`. No other real person in a fixture, not their id, name or avatar hash. Hashes, tokens and message text are made up.

## TypeScript

The plugin API is typed in [`crates/kittycord-loader/equicord.d.ts`](../crates/kittycord-loader/equicord.d.ts), and `pnpm --dir plugins run check` has to pass. There is no linter or formatter for the plugins, so match the files that are there:

- Four spaces, double quotes, semicolons, trailing commas in multi-line literals.
- One folder per plugin, named in camelCase, with an `index.ts`.
- Import what you use like Kittycord does: `import definePlugin from "@utils/types";`, `import { log } from "@utils/Logger";`. The modules are in `plugins/shared`, and authors come from `Devs` and `KittycordDevs` in `@utils/constants`.
- Keep the TypeScript thin. Behavior that needs Phoenix internals lives in Rust behind a native function or an `api/` surface.
- A native function can be missing on a build where its hook failed. Check before you call it and log once, as `plugins/silentTyping` does.
- `gatewayBefore`, `onBeforeMessageSend` and `onBeforeMessageEdit` answer at once. A promise is ignored, and after 100 ms Phoenix goes on without you.

## Words

This covers everything a person reads: comments, log lines, errors, toasts, plugin descriptions, docs, commit messages, issue and pull request text.

- Write like a person. Plain, direct, no filler and no hedging.
- No em dash. Use a comma, a full stop or parentheses.
- No semicolon in prose or in a commit message.
- Text shown to a user starts with a capital and ends with a period: `Hide that you are typing.`
