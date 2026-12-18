# Getting a crash backtrace on Linux

Use this when Discord Phoenix crashes with Kittycord loaded. The backtrace shows which function crashed, which the Phoenix crash line alone does not.

## 1. Build with symbols

Release builds are stripped. From the Kittycord checkout:

```sh
CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_DEBUG=1 cargo build --release -p kittycord-loader
```

The library is `target/release/libkittycord.so` in the checkout.

## 2. Extract the AppImage once

The `/tmp/appimage_extracted_*` folder is removed when Discord exits, so extract to a folder that stays:

```sh
cd ~
/path/to/discord-desktop-*-linux-x64.AppImage --appimage-extract
```

This creates `~/squashfs-root`.

## 3. Start Phoenix under gdb

```sh
gdb -q ~/squashfs-root/usr/bin/discord-phoenix
```

Then in gdb, with full paths (gdb does not expand `~` or `$HOME` everywhere):

```text
set environment LD_PRELOAD=/full/path/to/checkout/target/release/libkittycord.so
set pagination off
set logging file /home/you/gdb-crash.txt
set logging enabled on
handle SIGUSR1 SIGUSR2 SIGPIPE nostop noprint
run
```

If gdb stops on another signal before the crash, type `continue`.

## 4. Reproduce the crash

Do whatever crashes it. When gdb stops with `SIGSEGV` (or another fatal signal):

```text
bt 40
info registers
x/12i $pc
info symbol $pc
info sharedlibrary
quit
```

## 5. Send back

- `~/gdb-crash.txt`
- `~/.local/share/kittycord/phoenix-next/kittycord.log`
- the Phoenix build, from the AppImage file name
- the Kittycord commit: `git log --oneline -1`
