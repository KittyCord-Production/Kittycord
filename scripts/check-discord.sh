#!/bin/sh
# Runs `sigscan check` on the Discord builds web/discord.json pins for one
# desktop platform: the pin and its `previous`, the two builds a release is
# tested with.
#
#   sh scripts/check-discord.sh <platform> <sigscan> [<cache> [<events>]]
#
# <platform> is a `distros` key, like windows-x86_64 or macos-aarch64. Each
# package comes from Discord's updater by its pinned URL into
# <cache>/<sha256>.distro (distro/ by default), checked against the pinned
# size and SHA-256, and is kept there for the next run.
# A package is a brotli-compressed tar whose files/ is the app, as
# crates/runtime-desktop/src/discord_update.rs unpacks it. Needs jq, curl,
# brotli, tar and python3. Exits 1 when a locator misses on either build.
# With <events>, each build that passes leaves its gateway event names in
# <events>/<version>.events and its libdiscord command names in
# <events>/<version>.commands, which plugin-harness starts the plugins with.
set -eu

platform=${1:?usage: $0 <platform> <sigscan> [<cache> [<events>]]}
sigscan=${2:?usage: $0 <platform> <sigscan> [<cache> [<events>]]}
cache=${3:-distro}
events=${4:-}
here=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$cache"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The app's executable: what discord-packaging.json names on Windows, the
# bundle's CFBundleExecutable on macOS, and the binary behind Linux's
# launcher script.
executable() {
   case $platform in
      windows-*)
         name=$(jq -r '.runtime_executable // empty' "$1/discord-packaging.json" 2>/dev/null || true)
         case $name in */* | *\\* | '') name= ;; esac
         for exe in "$name" DiscordDevelopment.exe Discord.exe; do
            [ -n "$exe" ] && [ -f "$1/$exe" ] && { echo "$1/$exe"; return; }
         done
         ;;
      linux-*)
         [ -f "$1/bin/discord-phoenix" ] && echo "$1/bin/discord-phoenix"
         ;;
      macos-*)
         python3 -I - "$1" <<'PY'
import pathlib, plistlib, sys
for plist in sorted(pathlib.Path(sys.argv[1]).glob("*.app/Contents/Info.plist")):
    name = plistlib.loads(plist.read_bytes()).get("CFBundleExecutable", "")
    exe = plist.parent / "MacOS" / name
    if name and "/" not in name and exe.is_file():
        print(exe)
        break
PY
         ;;
   esac
}

missed=0
for which in pin previous; do
   # shellcheck disable=SC2016 # $p is jq's, from --arg
   filter='.distros[$p] // empty'
   [ "$which" = previous ] && filter="$filter | .previous // empty"
   entry=$(jq -c --arg p "$platform" "$filter" "$here/web/discord.json")
   if [ -z "$entry" ]; then
      echo "web/discord.json has no $which for $platform"
      continue
   fi
   version=$(printf '%s' "$entry" | jq -r .version)
   url=$(printf '%s' "$entry" | jq -r .url)
   sha=$(printf '%s' "$entry" | jq -r .sha256)
   size=$(printf '%s' "$entry" | jq -r .size)
   case $sha in
      *[!0-9a-f]* | '')
         echo "::error::$platform $which: $sha is not a SHA-256"
         missed=1
         continue
         ;;
   esac
   case $url in
      https://*.dl2.discordapp.net/distro/phoenix/*) ;;
      *)
         echo "::error::$platform $which: $url is not Discord's updater"
         missed=1
         continue
         ;;
   esac
   package=$cache/$sha.distro
   echo "::group::$platform $which $version"
   if [ ! -f "$package" ]; then
      if ! curl -fsSL --proto =https --retry 3 -o "$package.part" "$url"; then
         rm -f "$package.part"
         echo "::endgroup::"
         echo "::error::$platform $which $version: $url didn't download"
         missed=1
         continue
      fi
      mv "$package.part" "$package"
   fi
   if [ "$(wc -c <"$package" | tr -d ' ')" != "$size" ] ||
      [ "$(sha256sum "$package" | cut -d' ' -f1)" != "$sha" ]; then
      rm -f "$package"
      echo "::endgroup::"
      echo "::error::$platform $which $version: the package doesn't match its pinned size and SHA-256"
      missed=1
      continue
   fi
   rm -rf "$work/app"
   mkdir "$work/app"
   if ! brotli -dc "$package" | tar -x -C "$work/app" files; then
      echo "::endgroup::"
      echo "::error::$platform $which $version: the package didn't unpack"
      missed=1
      continue
   fi
   exe=$(executable "$work/app/files" || true)
   if [ -z "$exe" ]; then
      echo "::endgroup::"
      echo "::error::$platform $which $version: no executable in the package"
      missed=1
      continue
   fi
   echo "checking ${exe#"$work/app/files/"}"
   if ! "$sigscan" "$exe" check; then
      echo "::endgroup::"
      echo "::error::$platform $which $version: a locator missed"
      missed=1
      continue
   fi
   if [ -n "$events" ]; then
      mkdir -p "$events"
      "$sigscan" "$exe" events >"$events/$version.events"
      "$sigscan" "$exe" commands >"$events/$version.commands"
   fi
   echo "::endgroup::"
done
rm -rf "$work/app"
exit $missed
