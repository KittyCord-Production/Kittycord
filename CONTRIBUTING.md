# Contributing

> [!NOTE]
> **AI Usage Notice**
>
> Your contribution must be majority human written. Some AI assistance like inline suggestions is acceptable, but "vibecoded" contributions are not welcome.
> Also **do not** use AI to generate your pull request description or your messages to us. Ignoring this rule will lead to a permanent block.

This branch holds Kittycord for Discord Phoenix. Changes for the classic Discord app go to the `main` branch instead.

## How to contribute

Contributions come in as pull requests against the `phoenix` branch. Before working on something bigger, open an [issue](https://github.com/KittyCord-Production/Kittycord/issues) first so we can talk about it before you spend time on it.

## Plugins

Plugins live in [`plugins/`](plugins/), one folder per plugin. They are written in Rust and compiled to WebAssembly. The API a plugin can use is described in [`wit/`](wit/) and [`crates/runtime/phoenix.d.ts`](crates/runtime/phoenix.d.ts), and the existing plugins are the best examples.

Before starting a plugin:

- Check that it would be useful to many people. We do not accept niche plugins.
- Look through open pull requests and issues to see if someone already works on it.
- Open an issue for it and wait for feedback.

The plugin rules of the main Kittycord project apply here too: no selfbots or automation of user actions, no plugins that need your own API keys or untrusted third-party servers, and nothing that can be done with a built-in plugin or Discord itself.

## Building

[AGENTS.md](AGENTS.md) explains the crates, the build and debug loops and the code style. The short version for plugins on Windows:

```sh
cd plugins
cargo +nightly-2026-11-20 build --release --target wasm32-unknown-unknown -p <plugin>
```

## Bug reports

Include your Windows version, the Kittycord version shown in Kittycord Settings, the Discord Phoenix build, the plugin involved and what you did before it happened. Logs help, but remove tokens, message content and anything private first.
