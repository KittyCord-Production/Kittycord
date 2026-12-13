#!/bin/sh
# Installs Sunbird for Desktop Phoenix on Linux: a launcher that preloads the
# loader into Discord, and a desktop entry for it. Discord's own files stay
# untouched apart from its desktop entry, so its updates never undo Sunbird.
#
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh -s -- /path/to/Discord.AppImage
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh -s -- --no-runtime
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh -s -- --uninstall
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh -s -- --channel prerelease
#
# The launcher runs a newer copy of this with --launcher-only, which rewrites
# the launcher and the desktop entries and keeps the loader it has.
#
# --channel stable|prerelease (or SUNBIRD_CHANNEL) picks where Sunbird updates
# from and saves it in launcher.conf, where Sunbird's settings switch it too.
# The launcher takes SUNBIRD_CHANNEL as well, so a prerelease that won't start
# goes back with `SUNBIRD_CHANNEL=stable ~/.local/share/sunbird/sunbird`.
#
# SUNBIRD_SITE points it at a local server for testing.
set -eu

site=${SUNBIRD_SITE:-https://assets.sunbird.tools}
data=${XDG_DATA_HOME:-$HOME/.local/share}
home=$data/sunbird
terminal_entry=$HOME/.local/bin/sunbird
# Discord rewrites this entry on every start while it has X-Discord-AppImage.
# Hidden: desktops match Discord's window to it by name, so it gives the
# taskbar Discord's icon while the menu lists Sunbird's own entry.
entry=$data/applications/com.discord.libdiscord.desktop
menu_entry=$data/applications/sunbird.desktop
gate_entry=$data/applications/sunbird-gate-only.desktop
icon=$data/icons/hicolor/scalable/apps/tools.sunbird.Sunbird.svg

if [ "${1:-}" = --uninstall ]; then
   if [ -L "$terminal_entry" ] && [ "$(readlink "$terminal_entry")" = "$home/sunbird" ]; then
      rm -f "$terminal_entry"
   fi
   # The login entry Sunbird's settings add (`crates/ui-desktop/src/linux.rs`).
   rm -rf "$home" "$entry" "$menu_entry" "$gate_entry" "$icon" "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/sunbird.desktop"
   echo "Sunbird is uninstalled. Discord itself was not changed."
   exit 0
fi

no_runtime=''
launcher_only=''
channel=${SUNBIRD_CHANNEL:-}
while :; do
   case ${1:-} in
      --no-runtime | --gate-only) no_runtime=1 ;;
      --launcher-only) launcher_only=1 ;;
      --channel=*) channel=${1#--channel=} ;;
      --channel)
         channel=${2:-}
         [ $# -ge 2 ] && shift
         ;;
      *) break ;;
   esac
   shift
done
case $channel in
   '' | stable | prerelease) ;;
   *)
      echo "There is no Sunbird channel named '$channel'. Use stable or prerelease." >&2
      exit 1
      ;;
esac
# A refresh keeps the menu entry starting without the runtime if it did.
if [ -n "$launcher_only" ] && grep -qs '^Exec=.* --no-runtime' "$entry" "$menu_entry"; then
   no_runtime=1
fi

# What the site serves is loaded into Discord, so only https, or plain http to
# this machine for testing.
case $site in
   https://*) proto='=https' ;;
   http://127.0.0.1 | http://127.0.0.1[:/]* | http://localhost | http://localhost[:/]*) proto='=http' ;;
   *)
      echo "SUNBIRD_SITE must be https:// or a localhost server, not $site" >&2
      exit 1
      ;;
esac

# LD_PRELOAD splits on spaces and colons, and the desktop entry's Exec= would
# need escaping for the rest.
case $home in
   *[[:space:]:\"\$\`\\\']*)
      echo "Sunbird can't be installed under $home: set XDG_DATA_HOME to a path without spaces, colons or quotes." >&2
      exit 1
      ;;
esac

script="curl -fsSL $site/plugins/sunbird-linux.sh | sh -s --"
discord=${1:-}
if [ -n "$discord" ] && [ ! -f "$discord" ]; then
   echo "No file at $discord. Pass the path of Discord Phoenix's AppImage:" >&2
   echo "  $script /path/to/discord-desktop.AppImage" >&2
   exit 1
fi
if [ -z "$discord" ]; then
   # The official launcher installs Phoenix next to its other builds in the
   # channel's config folder, even when the launcher itself is in /usr/bin.
   opt=$HOME/.local/opt/discord-phoenix/bin
   found=$(
      {
         command -v discord-phoenix || true
         command -v DiscordDevelopment || true
         ls "$opt/discord-phoenix" "$opt/DiscordDevelopment" || true
         ls -t "$PWD"/*[Dd]iscord*.AppImage "$HOME"/Applications/*[Dd]iscord*.AppImage \
            "$HOME"/AppImages/*[Dd]iscord*.AppImage "$HOME"/Downloads/*[Dd]iscord*.AppImage \
            "$HOME"/Desktop/*[Dd]iscord*.AppImage || true
         for root in "${DISCORD_USER_DATA_DIR:-}" "${XDG_CONFIG_HOME:-}" "$HOME/.config"; do
            [ -n "$root" ] || continue
            for channel_dir in discord discordcanary discordptb discorddevelopment; do
               # Patterns inside $( ) open with a paren: macOS's sh is bash 3.2,
               # which ends the substitution at a bare one.
               for build in "$root/$channel_dir"/phoenix-[0-9]*.[0-9]*.[0-9]*; do
                  case ${build##*/phoenix-} in (*[!0-9.]* | *.*.*.*) continue ;; esac
                  for exe in bin/discord-phoenix bin/DiscordDevelopment \
                     Discord DiscordCanary DiscordPTB DiscordDevelopment; do
                     [ -f "$build/$exe" ] && [ -x "$build/$exe" ] || continue
                     printf '%s\n' "$build/$exe"
                     break
                  done
               done
            done
         done
      } 2>/dev/null | while IFS= read -r path; do
         [ ! -f "$path" ] || realpath "$path"
      done | awk '!seen[$0]++'
   )
   count=$(printf '%s' "$found" | grep -c '' || true)
   pick=1
   # stdin is this script under `curl | sh`, so keys come from the terminal,
   # as in install-discord.sh's menu. Without one, the first is taken.
   if [ "$count" -gt 1 ] && true 2>/dev/null 3<>/dev/tty; then
      exec 3<>/dev/tty
      echo "Found $count Discord Phoenix installs (arrows to move, Enter to use one):"
      tty_mode=$(stty -g <&3)
      # Keys typed meanwhile are dropped instead of landing on the prompt.
      restore() {
         stty min 0 time 0 <&3
         dd bs=4096 count=1 <&3 >/dev/null 2>&1
         stty "$tty_mode" <&3
         printf '\033[?25h' >&3
      }
      trap restore EXIT
      trap 'exit 130' INT TERM
      stty -icanon -echo min 1 <&3
      esc=$(printf '\033')
      printf '\033[?25l' >&3
      while :; do
         printf '%s\n' "$found" | awk -v c="$pick" '{
            printf (NR == c ? "\033[1;36m> %s\033[0m" : "  %s"), $0; printf "\033[K\n"
         }' >&3
         key=$(dd bs=1 count=1 <&3 2>/dev/null)
         case $key in
            "$esc") key=$(dd bs=1 count=2 <&3 2>/dev/null) ;;
         esac
         case $key in
            '') break ;;
            '[A' | OA | k) [ "$pick" -gt 1 ] && pick=$((pick - 1)) || : ;;
            '[B' | OB | j) [ "$pick" -lt "$count" ] && pick=$((pick + 1)) || : ;;
            q) exit 1 ;;
         esac
         printf '\033[%dA' "$count" >&3
      done
      restore
      trap - EXIT INT TERM
      exec 3<&-
   fi
   discord=$(printf '%s\n' "$found" | sed -n "${pick}p")
fi
if [ -z "$discord" ]; then
   cat >&2 <<EOF
Couldn't find Discord Phoenix. Looked for discord-phoenix and DiscordDevelopment
on PATH and in ~/.local/opt/discord-phoenix, for in-app installs in Discord's
config folders, and for a Discord AppImage in $PWD, ~/Applications, ~/AppImages,
~/Downloads and ~/Desktop.

Download Discord Phoenix's AppImage, then run this again with its path:
  $script /path/to/discord-desktop.AppImage
EOF
   exit 1
fi
discord=$(realpath "$discord")
[ -x "$discord" ] || chmod +x "$discord"
echo "Using Discord Phoenix at $discord"

# The loader has to match Discord's own architecture, which its ELF header
# names (e_machine at byte 18). A wrapper script falls back to this machine's.
machine=$(od -An -tx1 -j18 -N2 "$discord" 2>/dev/null | tr -d ' \n')
[ "$(head -c 4 "$discord" 2>/dev/null | od -An -c | tr -d ' ')" = '177ELF' ] || machine=
case ${machine:-$(uname -m)} in
   3e00 | x86_64 | amd64) platform=linux-x86_64 ;;
   b700 | aarch64 | arm64) platform=linux-aarch64 ;;
   *)
      echo "Sunbird has Linux loaders for x86-64 and arm64 only, and $discord is neither." >&2
      exit 1
      ;;
esac
loader=libphoenix-$platform.so

# NixOS has no /usr/lib for the AppImage's libraries (libxkbcommon and the
# rest), so it only starts inside appimage-run's FHS environment. A wrapper
# script already sets that up, and appimage-run refuses anything without the
# AppImage magic ("AI" and a type at byte 8).
runner=
appimage_type=$(od -An -c -j8 -N3 "$discord" 2>/dev/null | tr -d ' ')
if { [ -e /etc/NIXOS ] || grep -qx 'ID=nixos' /etc/os-release 2>/dev/null; } &&
   { [ "$appimage_type" = 'AI002' ] || [ "$appimage_type" = 'AI001' ]; }; then
   runner=$(command -v appimage-run 2>/dev/null || true)
   if [ -z "$runner" ]; then
      echo "On NixOS, Discord Phoenix's AppImage needs appimage-run. Add pkgs.appimage-run" >&2
      echo "to your packages (or enable programs.appimage), then run this again." >&2
      exit 1
   fi
   echo "Running it through $runner"
fi

# Single-quotes a value for the generated launcher.
q() { printf "'%s'" "$(printf %s "$1" | sed "s/'/'\\\\''/g")"; }

mkdir -p "$home" "$data/applications"
# The launcher brings the loader up to the site's version before each start,
# and keeps the one it has when offline. Each run downloads to its own file, so
# two starts at once never load a half-written one. It is written beside and
# renamed into place, since a running launcher may be what rewrites it.
cat >"$home/sunbird.new" <<EOF
#!/bin/sh
home=$(q "$home")
site=$(q "$site")
discord=$(q "$discord")
loader=$(q "$loader")
platform=$(q "$platform")
fetch() { curl -fsSL --proto $proto --proto-redir =https "\$@" 2>/dev/null; }
# CRC-32 as version.json lists it: gzip's trailer holds it, little-endian.
crc32() { gzip -c <"\$1" | tail -c8 | od -An -N4 -tu4 | tr -d ' \\n'; }
# "<release> <version> <crc>" of the loader version.json's discord_loaders
# keeps for Discord build \$1 on platform \$2, the last release that ran on a
# build the newest no longer does. The map comes last in version.json and
# pretty-printed (web/tools/bundle-plugins.ts), one key per line.
mapped() {
   printf '%s\n' "\$manifest" | awk -v build="\"\$1\":" -v key="\"\$2\":" '
      { line = \$0; gsub(/[ \t\r]/, "", line) }
      !map { if (line == "\"discord_loaders\":{") { map = 1; depth = 1 }; next }
      {
         if (depth == 1 && index(line, build) == 1) entry = 1
         if (entry && depth == 2 && index(line, "\"release\":\"") == 1) { release = substr(line, 12); sub(/".*/, "", release) }
         if (entry && depth == 2 && index(line, "\"version\":\"") == 1) { version = substr(line, 12); sub(/".*/, "", version) }
         if (entry && depth == 3 && index(line, key) == 1) { crc = substr(line, length(key) + 1); sub(/[^0-9].*/, "", crc) }
         depth += gsub(/[{]/, "", line) - gsub(/[}]/, "", line)
         if ((entry && depth == 1) || depth <= 0) exit
      }
      END { if (release != "" && version != "" && crc != "") print release, version, crc }'
}
# The Discord build discord.json on stdin pins for platform \$1, read the same
# way from its pretty-printed distros (web/discord.json), skipping previous.
pinned() {
   awk -v key="\"\$1\":" '
      { line = \$0; gsub(/[ \t\r]/, "", line) }
      !map { if (line == "\"distros\":{") { map = 1; depth = 1 }; next }
      {
         if (depth == 1 && index(line, key) == 1) entry = 1
         if (entry && depth == 2 && index(line, "\"version\":\"") == 1) { pin = substr(line, 12); sub(/".*/, "", pin); print pin; exit }
         depth += gsub(/[{]/, "", line) - gsub(/[}]/, "", line)
         if ((entry && depth == 1) || depth <= 0) exit
      }'
}
# Whether Discord build \$1 is older than \$2, both dotted numbers.
older() {
   awk -v a="\$1" -v b="\$2" 'BEGIN {
      n = split(a, x, "."); m = split(b, y, ".")
      for (i = 1; i <= n || i <= m; i++) if (x[i] + 0 != y[i] + 0) exit !(x[i] + 0 < y[i] + 0)
      exit 1
   }'
}
# Sunbird's settings write this into the runtime's home; a loader that is
# already here is kept when they turn updates off. --update always checks.
conf="\${LIBDISCORD_DATA_DIR:-\${XDG_DATA_HOME:-\$HOME/.local/share}/discord-phoenix}/sunbird/launcher.conf"
# The update channel is launcher.conf's, or SUNBIRD_CHANNEL's (the installer's
# --channel), which is saved there for Sunbird's settings and later starts. It
# is unset after, so a restart follows a switch made in the settings since.
channel=\$(sed -n 's/^ *channel *= *//p' "\$conf" 2>/dev/null | tail -n 1 | tr -d ' \\r')
[ "\$channel" = prerelease ] || channel=stable
case \${SUNBIRD_CHANNEL:-} in
   '') ;;
   stable | prerelease)
      if [ "\$SUNBIRD_CHANNEL" != "\$channel" ]; then
         mkdir -p "\${conf%/*}" &&
            { grep -v '^ *channel *=' "\$conf" 2>/dev/null; echo "channel=\$SUNBIRD_CHANNEL"; } >"\$conf.\$\$" &&
            mv -f "\$conf.\$\$" "\$conf"
      fi
      channel=\$SUNBIRD_CHANNEL
      ;;
   *) echo "Ignoring SUNBIRD_CHANNEL=\$SUNBIRD_CHANNEL, which is neither stable nor prerelease." >&2 ;;
esac
unset SUNBIRD_CHANNEL
base=\$site
[ "\$channel" = prerelease ] && base=\$site/prerelease
# Prerelease loaders carry -pre. in their version, so a loader from the other
# channel is replaced even with updates off.
case \$(cat "\$home/version" 2>/dev/null) in
   *-pre.*) have=prerelease ;;
   *) have=stable ;;
esac
manifest= version= kept=
if [ "\${1:-}" = --update ] || [ ! -f "\$home/libphoenix.so" ] || [ "\$have" != "\$channel" ] ||
   ! grep -qx 'auto_update=false' "\$conf" 2>/dev/null; then
   manifest=\$(fetch --max-time 5 "\$base/version.json")
   version=\$(printf '%s\\n' "\$manifest" | sed -n 's/.*"loader": *"\([^"]*\)".*/\1/p')
fi
# A changed installer on the site rewrites this launcher, and the new one
# carries on with this start. Any failure keeps this one.
crc=\$(printf '%s\\n' "\$manifest" | sed -n 's/.*"sunbird-linux.sh": *\([0-9]*\).*/\1/p')
if [ -n "\$crc" ] && [ "\${1:-}" != --update ] && [ -z "\${SUNBIRD_SELF_UPDATED:-}" ] &&
   ! grep -qx 'auto_update=false' "\$conf" 2>/dev/null &&
   [ "\$crc" != "\$(cat "\$home/installer.crc" 2>/dev/null)" ]; then
   tmp=\$(mktemp "\$home/installer.XXXXXX")
   if fetch --max-time 30 -o "\$tmp" "\$base/plugins/sunbird-linux.sh" &&
      [ "\$(head -c 9 "\$tmp")" = '#!/bin/sh' ] && [ "\$(crc32 "\$tmp")" = "\$crc" ] &&
      SUNBIRD_SITE=\$site sh "\$tmp" --launcher-only "\$discord" >/dev/null 2>&1; then
      rm -f "\$tmp"
      exec env SUNBIRD_SELF_UPDATED=1 "\$home/sunbird" "\$@"
   fi
   rm -f "\$tmp"
fi
unset SUNBIRD_SELF_UPDATED
# Discord's own installer adds a phoenix-<version> folder for each build and
# deletes old ones, so a saved build there gives way to the newest one.
case \$discord in
   */phoenix-[0-9]*/*)
      builds=\${discord%/phoenix-[0-9]*/*}
      rest=\${discord#"\$builds"/phoenix-*/}
      newest=\$(for dir in "\$builds"/phoenix-[0-9]*.[0-9]*.[0-9]*; do
         case \${dir##*/phoenix-} in (*[!0-9.]* | *.*.*.*) continue ;; esac
         [ -e "\$dir/\$rest" ] && printf '%s\\n' "\${dir##*/phoenix-}"
      done | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)
      [ -n "\$newest" ] && discord=\$builds/phoenix-\$newest/\$rest
      ;;
esac
# The Discord build this start runs: one Sunbird's Updater tab staged, which
# the swap below moves in, else the one install-discord.sh recorded, else the
# one Sunbird last saw in this AppImage (its runtime keys that by the file's
# size and time).
root=\${discord%/bin/*}
build=
if [ "\$root" != "\$discord" ] && [ -f "\$root/.install-discord" ]; then
   for staged in "\$root.update"/*/; do
      staged=\${staged%/}
      case \$staged in *.partial) continue ;; esac
      if [ -f "\$staged/.install-discord" ] && [ -x "\$staged\${discord#"\$root"}" ]; then
         build=\$(cat "\$staged/.install-discord")
         break
      fi
   done
   [ -n "\$build" ] || build=\$(cat "\$root/.install-discord" 2>/dev/null)
else
   seen=\$(cat "\${conf%/*}/discord-build" 2>/dev/null)
   [ "\${seen%% *}" = "\$(stat -Lc '%s-%Y' "\$discord" 2>/dev/null)" ] && build=\${seen#* }
fi
case \$build in *[!0-9.]* | .* | *.) build= ;; esac
# A build the newest loader no longer runs on gets the last one that did,
# which the site keeps at its root for every channel.
from=\$base/plugins/\$loader
want=\$(printf '%s\\n' "\$manifest" | sed -n "s/.*\"\$loader\": *\([0-9]*\).*/\1/p")
old=
[ -n "\$build" ] && [ -n "\$version" ] && old=\$(mapped "\$build" "\$platform")
case \$old in
   v[0-9]*' '*' '[0-9]*)
      release=\${old%% *} rest=\${old#* }
      case \$release\${rest%% *} in
         *[!A-Za-z0-9.-]*) ;;
         *)
            version=\${rest%% *} want=\${rest#* }
            from=\$site/loaders/\$release/\$loader
            ;;
      esac
      ;;
esac
# A Discord older than the channel's pin keeps the loader it has until
# Sunbird's Updater tab stages that pin, so the start that swaps it in brings
# the new loader too. Only a loader marked as downloading the pin by itself
# (runtime-desktop/src/discord_update.rs) is kept, since an older one asks
# only once, and only a folder install-discord.sh made can be staged.
# Offline the newest loader comes as before.
if [ "\$from" = "\$base/plugins/\$loader" ] && [ -n "\$version" ] && [ -n "\$build" ] &&
   [ "\$have" = "\$channel" ] && grep -qaF 'sunbird-fetches-discord;' "\$home/libphoenix.so" 2>/dev/null &&
   [ "\$root" != "\$discord" ] && [ -f "\$root/.install-discord" ] &&
   [ "\$version" != "\$(cat "\$home/version" 2>/dev/null)" ]; then
   pin=\$(fetch --max-time 5 "\$base/discord.json" | pinned "\$platform")
   case \$pin in *[!0-9.]* | .* | *.) pin= ;; esac
   if [ -n "\$pin" ] && older "\$build" "\$pin"; then
      echo "Keeping Sunbird \$(cat "\$home/version") until Discord \$pin is downloaded." >&2
      version= kept=1
   fi
fi
if [ -n "\$version" ] && { [ "\${1:-}" = --update ] || [ ! -f "\$home/libphoenix.so" ] ||
   [ "\$version" != "\$(cat "\$home/version" 2>/dev/null)" ]; }; then
   # A captive portal's page would otherwise replace the loader, and ld.so
   # skips a preload it can't map, starting Discord without Sunbird.
   tmp=\$(mktemp "\$home/libphoenix.so.XXXXXX")
   if fetch --max-time 60 -o "\$tmp" "\$from" &&
      [ -n "\$want" ] && [ "\$(crc32 "\$tmp")" = "\$want" ]; then
      # Stage the version before replacing the loader. Renaming it also works
      # when the previous version file is read-only.
      if [ ! -d "\$home/version" ] && printf '%s\\n' "\$version" >"\$tmp.version" &&
         mv -f "\$tmp" "\$home/libphoenix.so" &&
         mv -fT "\$tmp.version" "\$home/version"; then
         :
      else
         rm -f "\$tmp" "\$tmp.version"
         echo "Couldn't install the verified Sunbird loader in \$home." >&2
         [ "\${1:-}" != --update ] || exit 1
      fi
   else
      rm -f "\$tmp"
      [ "\${1:-}" != --update ] || exit 1
   fi
fi
if [ "\${1:-}" = --update ]; then
   { [ -n "\$version" ] || [ -n "\$kept" ]; } && [ -f "\$home/libphoenix.so" ]
   exit \$?
fi
# Without the loader Discord would only show its access gate.
if [ ! -f "\$home/libphoenix.so" ]; then
   msg="Sunbird hasn't been downloaded yet. Check your connection and open Sunbird again."
   command -v notify-send >/dev/null 2>&1 && notify-send -a Sunbird Sunbird "\$msg"
   echo "\$msg" >&2
   exit 1
fi
while [ "\${1:-}" = --no-runtime ] || [ "\${1:-}" = --gate-only ]; do
   export SUNBIRD_GATE_ONLY=1
   shift
done
# A second Discord hands off to the running one and exits, so one running
# without Sunbird is restarted with it.
pids= sunbird=
# Forking readlink, tr, and grep per process took seconds on a busy desktop.
# awk reads each exe target literally from the first " -> ".
exes=\$(QUOTING_STYLE=literal ls -l /proc/[0-9]*/exe 2>/dev/null | D=" -> \$discord" awk '
   substr(\$0, index(\$0, " -> ")) == ENVIRON["D"] {
      match(\$0, /\\/proc\\/[0-9]+\\/exe/); print substr(\$0, RSTART, RLENGTH - 4) }')
envs=\$(grep -lxzF "APPIMAGE=\$discord" /proc/[0-9]*/environ 2>/dev/null | sed 's|/environ\$||')
for p in \$(printf '%s\\n' \$exes \$envs | sort -u); do
   pids="\$pids \${p#/proc/}"
   grep -q libphoenix "\$p/maps" 2>/dev/null && sunbird=1
done
if [ -n "\$pids" ] && [ -z "\$sunbird" ]; then
   kill \$pids 2>/dev/null
   for _ in 1 2 3 4 5 6 7 8 9 10; do
      alive=
      for pid in \$pids; do kill -0 "\$pid" 2>/dev/null && alive=1; done
      [ -z "\$alive" ] && break
      sleep 0.5
   done
fi
# A build Sunbird's Updater tab staged beside the folder install-discord.sh
# made replaces that folder while no Discord with Sunbird runs from it. Both
# carry the script's marker, so nothing else is ever moved or removed.
root=\${discord%/bin/*}
if [ -z "\$sunbird" ] && [ "\$root" != "\$discord" ] && [ -f "\$root/.install-discord" ]; then
   for staged in "\$root.update"/*/; do
      staged=\${staged%/}
      case \$staged in *.partial) continue ;; esac
      [ -f "\$staged/.install-discord" ] && [ -x "\$staged\${discord#"\$root"}" ] || continue
      rm -rf "\$root.old"
      if mv "\$root" "\$root.old"; then
         if mv "\$staged" "\$root"; then
            rm -rf "\$root.old" "\$root.update"
         else
            mv "\$root.old" "\$root"
         fi
      fi
      break
   done
fi
# Discord 2.0.100825 reads its login from a keyring service named for its
# channel and never from the one earlier builds wrote, so its first start
# would sign out. Each login is copied there once, and the original stays for
# an older build.
case \$build in
   [2-9].* | [1-9][0-9]*.*)
      if [ ! -e "\$home/login-copied" ]; then
         old=com.discord.libdiscord.storage new=com.discord.libdiscord.storage.integrated failed=
         if command -v secret-tool >/dev/null 2>&1; then
            for user in \$(secret-tool search --all --unlock service "\$old" 2>&1 >/dev/null |
               sed -n 's/^attribute\\.username = //p'); do
               [ -z "\$(secret-tool search service "\$new" username "\$user" 2>&1 >/dev/null)" ] || continue
               login=\$(secret-tool lookup service "\$old" username "\$user" 2>/dev/null)
               [ -n "\$login" ] && printf %s "\$login" | secret-tool store --label="\$user@\$new:default" \\
                  application rust-keyring service "\$new" target default username "\$user" || failed=1
            done
            login=
         else
            failed=1
         fi
         if [ -n "\$failed" ]; then
            msg="Sunbird couldn't carry your login over to Discord \$build, so it may ask you to sign in again."
            command -v notify-send >/dev/null 2>&1 && notify-send -a Sunbird Sunbird "\$msg"
            echo "\$msg" >&2
         fi
         : >"\$home/login-copied"
      fi
      ;;
esac
export LD_PRELOAD="\$home/libphoenix.so\${LD_PRELOAD:+:\$LD_PRELOAD}"
EOF
if [ -n "$runner" ]; then
   echo "exec $(q "$runner") \"\$discord\" \"\$@\"" >>"$home/sunbird.new"
else
   echo 'exec "$discord" "$@"' >>"$home/sunbird.new"
fi
chmod +x "$home/sunbird.new"
mv -f "$home/sunbird.new" "$home/sunbird"

# Expose the installed launcher on desktop-less systems without replacing a
# command that a package or the user already put there.
if [ ! -e "$terminal_entry" ] && [ ! -L "$terminal_entry" ]; then
   mkdir -p "${terminal_entry%/*}" && ln -sT "$home/sunbird" "$terminal_entry" || true
fi
if [ -L "$terminal_entry" ] && [ "$(readlink "$terminal_entry")" = "$home/sunbird" ]; then
   echo "Terminal launcher: $terminal_entry"
else
   echo "Terminal launcher: $home/sunbird"
fi
exec_args=
[ -n "$no_runtime" ] && exec_args=" --no-runtime"
# The logo in .github/assets on a filled square, so it shows on light and
# dark panels. Only the menu needs it, so an unwritable icon folder never
# stops the entries or the loader download.
if mkdir -p "${icon%/*}" 2>/dev/null && cat 2>/dev/null >"$icon" <<'EOF'
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
  <rect x="4" y="4" width="112" height="112" rx="26" fill="#2b2d31"/>
  <circle cx="74" cy="36" r="17" fill="#f2b04e"/>
  <path d="M16 82 C 35 56, 52 56, 63 74 C 74 56, 91 54, 105 66" fill="none" stroke="#f2f2f0" stroke-width="9" stroke-linecap="round" stroke-linejoin="round"/>
</svg>
EOF
then
   :
else
   echo "Couldn't write Sunbird's icon to $icon, so the menu shows a generic one." >&2
fi
cat >"$menu_entry" <<EOF
[Desktop Entry]
Type=Application
Name=Sunbird
Comment=Discord with Sunbird
Exec="$home/sunbird"$exec_args %U
Icon=tools.sunbird.Sunbird
Terminal=false
Categories=Network;InstantMessaging;
MimeType=x-scheme-handler/discord;
EOF
# Whether an icon named $1 resolves under every theme: in hicolor, which all
# themes inherit, or in pixmaps, on any folder of the icon search path.
has_icon() (
   IFS=:
   for share in "$data" ${XDG_DATA_DIRS:-/usr/local/share:/usr/share}; do
      for found in "$share"/icons/hicolor/*/apps/"$1".* "$share"/pixmaps/"$1".*; do
         [ -e "$found" ] && return 0
      done
   done
   for found in "$HOME"/.icons/hicolor/*/apps/"$1".*; do
      [ -e "$found" ] && return 0
   done
   return 1
)
# Discord's packages carry no icon, so outside an AppImage, which installs
# com.discord.libdiscord, the theme's discord icon stands in.
discord_icon=discord
has_icon com.discord.libdiscord && discord_icon=com.discord.libdiscord
cat >"$entry" <<EOF
[Desktop Entry]
Type=Application
Name=Discord
Comment=Discord with Sunbird
Exec="$home/sunbird"$exec_args %U
Icon=$discord_icon
StartupWMClass=com.discord.libdiscord
NoDisplay=true
Terminal=false
Categories=Network;InstantMessaging;
# Kept so a discord:// default saved for this entry still opens Sunbird.
MimeType=x-scheme-handler/discord;
EOF
# For when the plugin runtime crashes on a Discord build it doesn't know yet.
cat >"$gate_entry" <<EOF
[Desktop Entry]
Type=Application
Name=Sunbird (access gate only)
Comment=Discord past the access gate, without plugins
Exec="$home/sunbird" --no-runtime %U
Icon=tools.sunbird.Sunbird
Terminal=false
Categories=Network;InstantMessaging;
EOF
command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
# The launcher compares this with the site's installer to know when to
# replace itself. A piped install has no file to hash, so its first start
# fetches the installer once. Written after the entries, so a refresh that
# stops before them runs again on the next start.
if [ "${0#*/}" != "$0" ] && [ -f "$0" ]; then
   gzip -c <"$0" | tail -c8 | od -An -N4 -tu4 | tr -d ' \n' >"$home/installer.crc"
else
   rm -f "$home/installer.crc"
fi

if [ -n "$launcher_only" ]; then
   echo "Sunbird's launcher is refreshed."
   exit 0
fi

# First download now, so a missing network shows up here rather than as a
# Discord without Sunbird.
echo "Downloading Sunbird${channel:+ ($channel)}..."
if SUNBIRD_CHANNEL=$channel "$home/sunbird" --update; then
   echo "Sunbird is installed. Open \"Sunbird\" from your app menu to start Discord with it."
else
   echo "Couldn't complete the Sunbird loader update. Run the installer again to retry." >&2
   exit 1
fi
echo "It runs Discord from $discord: if you move or replace that file, run this again."
