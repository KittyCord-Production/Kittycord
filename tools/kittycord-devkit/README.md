# Kittycord Developer Kit

## NOTE

This whole devkit tool sucks right now and shouldnt be used it wasnt used by any of us on the kittycord team and it shouldnt be used by you it is VERY underdeveloped currently hence why you should ignore it.

It has an MCP server because being completely honest here we cant beat ai users, they will use it and honestly im okay with it as long as its not absolute slop if its readable and good code there is 0 reason to deny it.

## The Actual Readme

A workbench for finding things in a Discord Phoenix `Discord.exe` so the loader
signatures can be re-derived after an update. Loads a PE, extracts strings,
disassembles, generates masked signatures, and finds them back in `.text`.

It is a standalone crate (its own workspace), so building it does not pull the
GUI deps into the loader builds.

## GUI

```
cargo run --release -- "%LOCALAPPDATA%\DiscordPhoenix\app\Discord.exe"
```

- Left: string search (substring, ASCII + optional UTF-16). Click a hit to see
  its rip-relative `lea`/`mov` references and seed the signature box.
- Signature: pick a VA and length, get an IDA-style pattern plus a
  `SIG`/`MASK` pair ready to paste into the loader, with the match count in
  `.text` (1 means unique).
- Find: paste `48 8B ?? ?? C3` to locate it.
- Disassemble: N instructions from a VA.

## MCP server

For driving the same queries from an AI client over stdio.

```
cargo run --release -- mcp --image "%LOCALAPPDATA%\DiscordPhoenix\app\Discord.exe"
```

Tools: `load`, `search_strings`, `find`, `make_sig`, `xrefs`, `disasm`.
Addresses are VAs, hex (`0x...`) or decimal. Build without the GUI with
`--no-default-features` if you only want the server.

Example client entry:

```json
{
  "mcpServers": {
    "kittycord-devkit": {
      "command": "kittycord-devkit",
      "args": ["mcp", "--image", "C:\\Users\\you\\AppData\\Local\\DiscordPhoenix\\app\\Discord.exe"]
    }
  }
}
```
