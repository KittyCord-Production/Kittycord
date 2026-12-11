#!/bin/sh
# Installs or updates Discord Phoenix in a per-user folder (on macOS, its app
# in ~/Applications) and installs Sunbird for it. Lists the build Sunbird
# recommends (web/discord.json's `distros`) first, then the latest build on
# each of Discord's channels. Running it again replaces the build it installed.
#
#   curl -fsSL https://assets.sunbird.tools/plugins/install-discord.sh | sh
#   curl -fsSL https://assets.sunbird.tools/plugins/install-discord.sh | sh -s -- [--no-sunbird] [dir]
#   curl -fsSL https://assets.sunbird.tools/plugins/install-discord.sh | sh -s -- --uninstall [dir]
#   curl -fsSL https://assets.sunbird.tools/plugins/install-discord.sh | sh -s -- --channel prerelease
#
# --uninstall removes the folder and Sunbird, and keeps Discord's data and
# login.
#
# --channel stable|prerelease (or SUNBIRD_CHANNEL) recommends the build that
# Sunbird channel is tested with and installs Sunbird on it. Without one, an
# install keeps the channel its launcher.conf names.
#
# Needs curl, tar, and `brotli` or node to unpack Discord's package. SUNBIRD_SITE
# points the pins and the Sunbird install at a local server for testing.
set -eu

main() {
   site=${SUNBIRD_SITE:-https://assets.sunbird.tools}
   sunbird=1
   uninstall=
   channel=${SUNBIRD_CHANNEL:-}
   while :; do
      case ${1:-} in
         --no-sunbird) sunbird= ;;
         --uninstall) uninstall=1 ;;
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

   case $(uname -s) in
      Linux) os=linux platform=linux ;;
      Darwin) os=macos platform=osx ;;
      MINGW* | MSYS* | CYGWIN*) os=windows platform=win ;;
      *) echo "No Discord Phoenix build for $(uname -s)" >&2; exit 1 ;;
   esac
   case $(uname -m) in
      x86_64 | amd64) arch=x86_64 cdn_arch=x64 ;;
      arm64 | aarch64) arch=aarch64 cdn_arch=arm64 ;;
      *) echo "No Discord Phoenix build for $(uname -m)" >&2; exit 1 ;;
   esac

   if command -v brotli >/dev/null; then
      unbrotli() { brotli -dc; }
   elif command -v node >/dev/null; then
      unbrotli() { node -e "process.stdin.pipe(require('zlib').createBrotliDecompress()).pipe(process.stdout)"; }
   elif [ -z "$uninstall" ]; then
      echo "Unpacking Discord needs brotli. Install it and run this again:" >&2
      echo "  Debian/Ubuntu: sudo apt install brotli   Fedora: sudo dnf install brotli" >&2
      echo "  Arch: sudo pacman -S brotli              macOS: brew install brotli" >&2
      exit 1
   fi
   if command -v sha256sum >/dev/null; then
      sha256() { sha256sum "$1" | cut -d' ' -f1; }
   else
      sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
   fi

   # One folder per user, replaced on each run, so Sunbird's launcher keeps finding
   # Discord after an update.
   case $os in
      # Not under XDG_DATA_HOME, where Discord keeps its data in discord-phoenix.
      linux) dir=$HOME/.local/opt/discord-phoenix ;;
      # The app itself goes here, like any other.
      macos) dir="$HOME/Applications" ;;
      windows)
         [ -n "${LOCALAPPDATA:-}" ] || { echo "LOCALAPPDATA isn't set" >&2; exit 1; }
         dir="$(cygpath -u "$LOCALAPPDATA")/Programs/Discord Phoenix"
         ;;
   esac
   dir=${1:-$dir}

   # The channel an existing Sunbird install updates from (`launcher.conf`, as
   # sunbird-linux.sh and sunbird-macos.sh read it).
   if [ -z "$channel" ]; then
      case $os in
         linux) conf=${LIBDISCORD_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/discord-phoenix} ;;
         macos) conf=${LIBDISCORD_DATA_DIR:-$HOME/Library/Application Support/libdiscord} ;;
         windows) conf=$(cygpath -u "$LOCALAPPDATA")/DiscordPhoenix ;;
      esac
      channel=$(sed -n 's/^ *channel *= *//p' "$conf/sunbird/launcher.conf" 2>/dev/null | tail -n 1 | tr -d ' \r')
   fi
   [ "$channel" = prerelease ] || channel=stable
   # Each channel's build publishes the pins its release is tested with.
   # Stable's archives from before that have none, so stable then takes main's.
   builds=$site/discord.json
   [ "$channel" = stable ] || builds=$site/$channel/discord.json
   # Marks what this script installed, the only thing it replaces or removes,
   # with the version.
   stamp=.install-discord
   installed_app=
   legacy=
   if [ "$os" = macos ]; then
      # The marker sits beside the app it names, on its second line, the only
      # app this replaces or removes.
      installed=$(sed -n 1p "$dir/$stamp" 2>/dev/null || true)
      installed_app=$(sed -n 2p "$dir/$stamp" 2>/dev/null || true)
      case $installed_app in
         */* | .*) installed_app= ;;
         *.app) ;;
         *) installed_app= ;;
      esac
      # Earlier versions installed into a folder of its own, removed once the
      # app is in place.
      [ ! -s "$dir/Discord Phoenix/$stamp" ] || legacy="$dir/Discord Phoenix"
      [ -n "$installed" ] || [ -z "$legacy" ] || installed=$(cat "$legacy/$stamp")
   else
      if [ -n "$(ls -A "$dir" 2>/dev/null)" ] && [ ! -s "$dir/$stamp" ]; then
         echo "$dir has files this script didn't put there, so it won't touch it." >&2
         exit 1
      fi
      installed=$(cat "$dir/$stamp" 2>/dev/null || true)
   fi

   # What Sunbird's Updater tab leaves beside the folder (scripts/sunbird-linux.sh),
   # removed only when it carries the marker: a staged build would otherwise
   # replace a fresh install on the next start.
   clear_staged() {
      for leftover in "$dir.update" "$dir.old"; do
         if [ -n "$(find "$leftover" -maxdepth 2 -name "$stamp" -print 2>/dev/null | head -n 1)" ]; then
            rm -rf "$leftover"
         fi
      done
   }

   # Runs Sunbird's installer for this OS. Fetched whole first, so a failed
   # download is an error instead of an empty script that does nothing.
   sunbird_sh() {
      case $site in
         https://* | http://127.0.0.1 | http://127.0.0.1[:/]* | http://localhost | http://localhost[:/]*) ;;
         *)
            echo "SUNBIRD_SITE must be https:// or a localhost server, not $site" >&2
            exit 1
            ;;
      esac
      script=$(curl -fsSL "$site/plugins/sunbird-$os.sh") ||
         { echo "Couldn't download Sunbird's installer from $site" >&2; exit 1; }
      printf '%s\n' "$script" | SUNBIRD_CHANNEL=$channel sh -s -- "$@"
   }

   replace_with_backup() {
      src=$1
      dest=$2
      backup=
      if [ -e "$dest" ]; then
         backup=$unpacked.old
         mv "$dest" "$backup"
      fi
      if ! mv "$src" "$dest"; then
         if [ -n "$backup" ] && ! mv "$backup" "$dest"; then
            echo "Couldn't restore the previous Discord installation. It remains at $backup." >&2
         fi
         exit 1
      fi
      [ -z "$backup" ] || rm -rf "$backup"
   }

   if [ -n "$uninstall" ]; then
      if [ -n "$installed" ]; then
         if [ "$os" = macos ]; then
            [ -z "$installed_app" ] || rm -rf "${dir:?}/$installed_app"
            [ -z "$legacy" ] || rm -rf "$legacy"
            rm -f "$dir/$stamp"
         else
            rm -rf "$dir"
         fi
         clear_staged
         echo "Removed Discord $installed from $dir${installed_app:+/$installed_app}"
      else
         echo "Discord isn't installed in $dir"
      fi
      # Sunbird goes too only when its launcher starts this Discord: one set up for
      # another Discord (an AppImage, say) stays.
      launcher=${XDG_DATA_HOME:-$HOME/.local/share}/sunbird/sunbird
      if [ "$os" = linux ] && grep -qF "discord='$dir/" "$launcher" 2>/dev/null; then
         sunbird_sh --uninstall
      elif [ "$os" != windows ]; then
         echo "Sunbird was left as it is. To remove it too, run:"
         echo "  curl -fsSL $site/plugins/sunbird-$os.sh | sh -s -- --uninstall"
      fi
      exit 0
   fi

   field() { sed -n "s/.*\"$1\": *\"\{0,1\}\([^\", }]*\).*/\1/p"; }
   # Only Discord's own package host, so a bad manifest can't point anywhere else.
   allowed() { case $1 in https://*.dl2.discordapp.net/distro/phoenix/*) ;; *) return 1 ;; esac; }

   # Lines of `label|version|url|sha256|size`, the recommended build first.
   list=$(mktemp)
   package=
   unpacked=
   decode_status=
   tty_mode=
   # Keys stay hidden until the end, and ones typed meanwhile are dropped instead
   # of echoing as escape codes or landing on the shell prompt afterwards.
   cleanup() {
      rm -f "$list" "$package" "$decode_status"
      [ -z "$unpacked" ] || rm -rf "$unpacked"
      if [ -n "$tty_mode" ]; then
         stty min 0 time 0 <&3
         dd bs=4096 count=1 <&3 >/dev/null 2>&1
         stty "$tty_mode" <&3
         printf '\033[?25h' >&3
      fi
   }
   trap cleanup EXIT
   pins=$(curl -fsSL "$builds" 2>/dev/null) || {
      [ "$channel" = stable ] && builds=https://update.sunbird.tools/discord.json &&
         pins=$(curl -fsSL "$builds")
   } || pins=
   # Each pin nests the build it replaced, whose fields would otherwise win.
   pin=$(printf '%s' "$pins" | tr -d '\n' | sed 's/"previous": *{[^}]*}//g' |
      sed -n "s/.*\"$os-$arch\": *{\([^}]*\)}.*/\1/p")
   pinned=
   if [ -n "$pin" ]; then
      url=$(echo "$pin" | field url)
      version=$(echo "$pin" | field version)
      allowed "$url" && pinned=1 &&
         echo "$version (recommended, Sunbird supported)|$version|$url|$(echo "$pin" | field sha256)|$(echo "$pin" | field size)" >>"$list"
   fi
   # Discord's release channels, kept apart from the Sunbird `channel`.
   for release in stable ptb canary development; do
      manifest=$(curl -fsS "https://discord.com/api/updates/distributions/phoenix/manifests/latest?channel=$release&platform=$platform&arch=$cdn_arch" 2>/dev/null) || continue
      full=$(echo "$manifest" | sed -n 's/.*"full": *{\([^}]*\)}.*/\1/p')
      url=$(echo "$full" | field url)
      allowed "$url" || continue
      version=$(echo "$full" | sed -n 's/.*"host_version": *\[\([^]]*\)\].*/\1/p' | tr -d ' ' | tr , .)
      echo "$release $version (latest)|$version|$url|$(echo "$full" | field package_sha256)|" >>"$list"
   done
   [ -s "$list" ] || { echo "No Discord Phoenix builds found for $os-$arch" >&2; exit 1; }
   if [ -n "$installed" ]; then
      awk -F'|' -v OFS='|' -v v="$installed" '$2 == v { $1 = $1 " [installed]" } 1' "$list" >"$list.new" && mv "$list.new" "$list"
      echo "Discord $installed is installed in $dir${installed_app:+/$installed_app}"
   fi

   pick=1
   count=$(wc -l <"$list" | tr -d ' ')
   # The cursor moves over the builds and then the Sunbird checkbox, row count+1.
   cursor=1
   box=$((count + 1))
   # stdin is this script under `curl | sh`, so keys come from the terminal. With
   # none, the recommended build is taken.
   if true 2>/dev/null 3<>/dev/tty; then
      exec 3<>/dev/tty
      echo "Discord Phoenix builds for $os-$arch (arrows to move, Space to select, Enter to install, Esc to cancel):"
      tty_mode=$(stty -g <&3)
      trap 'exit 130' INT TERM
      stty -icanon -echo min 1 time 0 <&3
      esc=$(printf '\033')
      printf '\033[?25l' >&3
      while :; do
         awk -F'|' -v c="$cursor" -v p="$pick" '{
            line = sprintf("%s %s", NR == p ? "(*)" : "( )", $1)
            printf (NR == c ? "\033[1;36m> %s\033[0m" : "  %s"), line; printf "\033[K\n"
         }' "$list" >&3
         line="[$([ -n "$sunbird" ] && echo x || echo ' ')] Install Sunbird for it"
         if [ "$cursor" = "$box" ]; then
            printf '\n\033[1;36m> %s\033[0m\033[K\n' "$line" >&3
         else
            printf '\n  %s\033[K\n' "$line" >&3
         fi
         key=$(dd bs=1 count=1 <&3 2>/dev/null)
         case $key in
            "$esc")
               # Arrow keys send two more bytes; Escape alone must not wait
               # indefinitely for a suffix or consume a later confirmation.
               stty min 0 time 1 <&3
               key=$(dd bs=1 count=2 <&3 2>/dev/null)
               [ -n "$key" ] || exit 1
               stty min 1 time 0 <&3
               ;;
         esac
         case $key in
            '') break ;;
            '[A' | OA | k) [ "$cursor" -gt 1 ] && cursor=$((cursor - 1)) || : ;;
            '[B' | OB | j) [ "$cursor" -lt "$box" ] && cursor=$((cursor + 1)) || : ;;
            ' ')
               if [ "$cursor" != "$box" ]; then
                  pick=$cursor
               elif [ -n "$sunbird" ]; then
                  sunbird=
               else
                  sunbird=1
               fi
               ;;
            q) exit 1 ;;
         esac
         printf '\033[%dA' $((count + 2)) >&3
      done
      printf '\033[?25h' >&3
   elif [ -z "$pinned" ]; then
      echo "Couldn't fetch the build Sunbird supports from $builds" >&2
      exit 1
   fi
   build=$(sed -n "${pick}p" "$list")
   [ -n "$build" ] || { echo "No build $pick" >&2; exit 1; }
   IFS='|' read -r _ version url hash size <<EOF
$build
EOF

   parent=$(dirname "$dir")
   [ "$os" != macos ] || parent=$dir
   mkdir -p "$parent"
   # A fresh name, so no file of the user's is overwritten or deleted.
   package=$(mktemp "$parent/.install-discord.XXXXXX")
   echo "Downloading Discord $version..."
   curl -fL --progress-bar -o "$package" "$url"
   if [ -n "$size" ] && [ "$(wc -c <"$package" | tr -d ' ')" != "$size" ]; then
      echo "The download has the wrong size" >&2
      exit 1
   fi
   if [ -z "$hash" ] || [ "$(sha256 "$package")" != "$hash" ]; then
      echo "The download's SHA-256 doesn't match" >&2
      exit 1
   fi

   echo "Unpacking..."
   unpacked=$(mktemp -d "$parent/.install-discord.XXXXXX")
   decode_status=$(mktemp)
   # tar can finish before brotli detects an error. Drain any remaining output
   # and require both commands to succeed before touching the current install.
   if ! { unbrotli <"$package" && printf 'ok\n' >"$decode_status"; } |
         { tar -x -C "$unpacked" --strip-components=1 files && cat >/dev/null; } ||
      [ ! -s "$decode_status" ]; then
      echo "Couldn't unpack Discord's package." >&2
      exit 1
   fi
   if [ "$os" = macos ]; then
      name=$(cd "$unpacked" && ls -d -- *.app 2>/dev/null | head -n 1)
      [ -n "$name" ] || { echo "Discord's package has no app in it" >&2; exit 1; }
      app=$dir/$name
      if [ -e "$app" ] && [ "$name" != "$installed_app" ]; then
         echo "$app is already there and this script didn't install it, so it won't replace it." >&2
         exit 1
      fi
      replace_with_backup "$unpacked/$name" "$app"
      # The app another Discord channel's build installed before.
      [ -z "$installed_app" ] || [ "$installed_app" = "$name" ] || rm -rf "${dir:?}/$installed_app"
      # A Sunbird set up for the old folder starts the app in it until the
      # Sunbird step below points it here.
      if [ -n "$legacy" ] && [ -n "$sunbird" ]; then
         rm -rf "$legacy"
      elif [ -n "$legacy" ]; then
         echo "$legacy stays: Sunbird may still start the app in it. Remove it once nothing does."
      fi
      printf '%s\n%s\n' "$version" "$name" >"$dir/$stamp"
      app=$(cd "$app" && pwd -P)
      echo "Discord $version is at $app"
   else
      if [ "$os" = linux ]; then
         # Package 2.0.2 renamed the executable. Check the extracted package
         # before replacing the working installation, including with --no-sunbird.
         for app in bin/discord-phoenix bin/DiscordDevelopment ''; do
            [ -f "$unpacked/$app" ] && [ -x "$unpacked/$app" ] && break
         done
         [ -n "$app" ] || { echo "The downloaded package has no runnable Discord executable" >&2; exit 1; }
      fi
      echo "$version" >"$unpacked/$stamp"
      replace_with_backup "$unpacked" "$dir"
      clear_staged
      dir=$(cd "$dir" && pwd)
      echo "Discord $version is in $dir"
   fi
   [ -n "$sunbird" ] || exit 0

   case $os in
      linux) app=$dir/$app ;;
      macos) ;;
      windows)
         echo "On Windows, install Sunbird with its launcher from $site instead."
         exit 0
         ;;
   esac
   [ -n "$app" ] || { echo "Couldn't find Discord's executable in $dir" >&2; exit 1; }
   echo "Installing Sunbird..."
   sunbird_sh "$app"
}

main "$@"
