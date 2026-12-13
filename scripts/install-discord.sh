#!/bin/sh
# Installs or updates Discord Phoenix in a per-user folder (on macOS, its app
# in ~/Applications) and installs Sunbird for it. Lists the build Sunbird
# recommends (web/discord.json's `distros`) first, then the latest build on
# each of Discord's channels. Running it again replaces the build it installed.
#
#   curl -fsSL https://assets.sunbird.tools/plugins/install-discord.sh | sh
#   curl -fsSL https://assets.sunbird.tools/plugins/install-discord.sh | sh -s -- [--update] [--no-sunbird] [dir]
#   curl -fsSL https://assets.sunbird.tools/plugins/install-discord.sh | sh -s -- --uninstall [dir]
#   curl -fsSL https://assets.sunbird.tools/plugins/install-discord.sh | sh -s -- --channel prerelease
#
# --update skips the menu and installs the recommended build when it differs
# from the installed one, leaving Sunbird as it is. --uninstall removes the
# folder and Sunbird, and keeps Discord's data and login.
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
   update=
   uninstall=
   channel=${SUNBIRD_CHANNEL:-}
   while :; do
      case ${1:-} in
         --no-sunbird) sunbird= ;;
         --update) update=1 sunbird= ;;
         --uninstall) uninstall=1 ;;
         --channel=*) channel=${1#--channel=} ;;
         --channel)
            channel=${2:-}
            [ $# -ge 2 ] && shift
            ;;
         --*)
            echo "Unknown option '$1'. Usage: sh -s -- [--update] [--no-sunbird] [--channel stable|prerelease] [dir]" >&2
            echo "Or to remove everything: sh -s -- --uninstall [dir]" >&2
            exit 1
            ;;
         *) break ;;
      esac
      shift
   done
   if [ -n "$update" ] && [ -n "$uninstall" ]; then
      echo "--update and --uninstall can't be used together." >&2
      exit 1
   fi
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
   # Resolve an existing folder through any symlink, so replacement
   # updates the tree a launcher targets instead of replacing the link.
   if [ -d "$dir" ]; then
      dir=$(cd "$dir" 2>/dev/null && pwd -P || printf %s "$dir")
   fi

   # The channel an existing Sunbird install updates from (`launcher.conf`, as
   # sunbird-linux.sh and sunbird-macos.sh read it).
   case $os in
      linux) conf=${LIBDISCORD_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/discord-phoenix} ;;
      macos) conf=${LIBDISCORD_DATA_DIR:-$HOME/Library/Application Support/libdiscord} ;;
      windows) conf=$(cygpath -u "$LOCALAPPDATA")/DiscordPhoenix ;;
   esac
   if [ -z "$channel" ]; then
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
   pending_apps=
   dir_phys=
   legacy=
   if [ "$os" = macos ]; then
      # The marker sits beside the app it names, on its second line, the only
      # app this replaces or removes. Lines after it, while a refresh is
      # pending, name the apps launchers may still point at, one per line.
      installed=$(sed -n 1p "$dir/$stamp" 2>/dev/null || true)
      installed_app=$(sed -n 2p "$dir/$stamp" 2>/dev/null || true)
      case $installed_app in
         */* | .*) installed_app= ;;
         *.app) ;;
         *) installed_app= ;;
      esac
      pending_apps=$(sed -n '3,$p' "$dir/$stamp" 2>/dev/null |
         awk '/\.app$/ && !/\// && !/^\./')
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
      # Staged builds sit beside the physical install folder: a trailing
      # slash or symlink alias in $dir would derive the wrong siblings.
      staged_dir=$dir
      if [ -d "$staged_dir" ]; then
         staged_dir=$(cd "$staged_dir" 2>/dev/null && pwd -P || printf %s "$staged_dir")
      elif [ -n "$dir_phys" ]; then
         staged_dir=$dir_phys
      fi
      case $staged_dir in
         */) staged_dir=${staged_dir%/} ;;
      esac
      for leftover in "$staged_dir.update" "$staged_dir.old"; do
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
      # Both channels publish their own installer artifacts, so the
      # download and (for a refresh) its CRC come from the same base.
      base=$site
      [ "$channel" = stable ] || base=$site/$channel
      tmp_script=$(mktemp) ||
         { echo "Couldn't download Sunbird's installer from $site" >&2; exit 1; }
      if ! curl -fsSL -o "$tmp_script" "$base/plugins/sunbird-$os.sh"; then
         echo "Couldn't download Sunbird's installer from $site" >&2
         rm -f "$tmp_script"
         exit 1
      fi
      if [ "${1:-}" = --launcher-only ]; then
         # A refresh fetched on the user's behalf gets the same check the
         # launcher applies to its own replacement: the version.json CRC
         # for this installer, over the exact bytes about to run.
         want_crc=
         if version_json=$(curl -fsSL "$base/version.json" 2>/dev/null); then
            want_crc=$(printf '%s\n' "$version_json" |
               sed -n "s/.*\"sunbird-$os.sh\": *\([0-9]*\).*/\1/p" | head -n 1)
         fi
         have_crc=$(gzip -c <"$tmp_script" | tail -c8 | od -An -N4 -tu4 | tr -d ' \n' 2>/dev/null)
         if [ -z "$want_crc" ] || [ "$have_crc" != "$want_crc" ]; then
            echo "Couldn't verify Sunbird's installer from $base/version.json; not refreshing the launcher." >&2
            rm -f "$tmp_script"
            exit 1
         fi
      fi
      status=0
      SUNBIRD_CHANNEL=$channel SUNBIRD_APP=${SUNBIRD_APP:-} sh -s -- "$@" <"$tmp_script" || status=$?
      rm -f "$tmp_script"
      return $status
   }

   # The discord='...' line the Sunbird installers write into the launcher,
   # with single quotes decoded back to the path they were written from.
   launcher_discord() {
      sed -n "s/^discord='//p" "$1" | tail -n 1 |
         sed -e "s/'$//" -e "s/'\\\\''/'/g"
   }

   # Resolve a path's parent through any symlinks, keeping the last
   # component: the file itself may be gone after a rename, its folder not.
   # The installers store physical paths, this script may hold logical
   # ones, and the two must compare equal for the same file.
   physical_path() {
      parent=$(dirname -- "$1")
      if [ -d "$parent" ]; then
         parent=$(cd "$parent" 2>/dev/null && pwd -P || printf %s "$parent")
      fi
      case $parent in
         /) printf '/%s' "$(basename -- "$1")" ;;
         *) printf '%s/%s' "$parent" "$(basename -- "$1")" ;;
      esac
   }

   # The marker's pending app names, one per line in pending_apps. Each
   # launcher still outstanding keeps its own entry until it is repaired.
   pending_contains() {
      [ -n "$pending_apps" ] || return 1
      printf '%s\n' "$pending_apps" | grep -qxF -- "$1"
   }

   pending_add() {
      case $1 in
         '' | */* | .*) return 0 ;;
         *.app) ;;
         *) return 0 ;;
      esac
      pending_contains "$1" && return 0
      if [ -n "$pending_apps" ]; then
         pending_apps="$pending_apps
$1"
      else
         pending_apps=$1
      fi
   }

   # Rebuild the pending list aligned with the apps launchers actually
   # target, when those apps are ones this install managed (the marker's
   # current or pending apps, or apps in the legacy folder), retaining
   # every prior pending name. An independent Sunbird run may have
   # retargeted one launcher while another still needs the older name.
   align_pending() {
      old_pending=$pending_apps
      pending_apps=
      dir_real=$(cd "$dir" 2>/dev/null && pwd -P || printf %s "$dir")
      for candidate in /Applications/Sunbird.app "$HOME/Applications/Sunbird.app"; do
         [ -f "$candidate/Contents/MacOS/sunbird" ] || continue
         stored=$(launcher_discord "$candidate/Contents/MacOS/sunbird")
         base=$(basename -- "$stored")
         managed=
         case $stored in
            "$dir/$base" | "$dir_real/$base")
               if [ "$base" = "$installed_app" ] ||
                  { [ -n "$old_pending" ] && printf '%s\n' "$old_pending" | grep -qxF -- "$base"; }; then
                  managed=1
               fi
               ;;
         esac
         if [ -n "$legacy" ]; then
            case $stored in
               "$legacy/"*) managed=1 ;;
            esac
         fi
         [ -n "$managed" ] && pending_add "$base"
      done
      if [ -n "$old_pending" ]; then
         tmp_pending=$(mktemp) || return 0
         printf '%s\n' "$old_pending" >"$tmp_pending"
         while IFS= read -r pending_name || [ -n "$pending_name" ]; do
            pending_add "$pending_name"
         done <"$tmp_pending"
         rm -f "$tmp_pending"
      fi
   }

   # The launcher's own update policy, parsed as LauncherConfig reads
   # launcher.conf: trimmed key and value, last valid assignment wins.
   auto_update_off() {
      [ -n "${conf:-}" ] && [ -f "$conf/sunbird/launcher.conf" ] || return 1
      value=$(sed -n \
         -e 's/^[[:space:]]*auto_update[[:space:]]*=[[:space:]]*false[[:space:]]*$/false/p' \
         -e 's/^[[:space:]]*auto_update[[:space:]]*=[[:space:]]*true[[:space:]]*$/true/p' \
         "$conf/sunbird/launcher.conf" 2>/dev/null | tail -n 1)
      [ "$value" = false ]
   }

   # A launcher keeps the Discord path it was installed with. When this run
   # replaces that app under a new name (an app bundle on macOS, the
   # executable on Linux) and the Sunbird step is skipped, the launcher
   # would start a path that no longer exists. Refresh only its target, and
   # only for a launcher already set up for this install: --launcher-only
   # rewrites the launcher and keeps the loader, and the bundle it rewrites
   # is named through SUNBIRD_APP when both install locations exist. On
   # macOS that mode downloads a loader when none is present, so require
   # the existing one. A failed refresh leaves the replaced app's name on
   # the marker (see clear_pending_app), so the next run still recognises
   # this launcher as this install's and can finish the repair.
   refresh_launcher() {
      target=$1
      launcher_app=
      case $os in
         linux)
            launcher=${XDG_DATA_HOME:-$HOME/.local/share}/sunbird/sunbird
            [ -f "$launcher" ] || return 0
            dir_real=$(cd "$dir" 2>/dev/null && pwd -P || printf %s "$dir")
            case $(physical_path "$(launcher_discord "$launcher")") in
               "$dir/"* | "$dir_real/"*) ;;
               *) return 0 ;;
            esac
            ;;
         macos)
            [ -f "$HOME/Library/Application Support/Sunbird/libphoenix.dylib" ] || return 1
            # $dir holds every app in ~/Applications, so a launcher for a
            # different Discord there is not this install's: match the app
            # the marker names (before a rename), the target (after it),
            # or an app in the legacy folder this script made. Every
            # eligible launcher is checked, not only the first: with both
            # bundles present, one may already target the current app
            # while the other still targets a removed pending one.
            launcher=
            seen_launcher=
            eligible_found=
            failed=
            policy_note=
            dir_real=$(cd "$dir" 2>/dev/null && pwd -P || printf %s "$dir")
            legacy_real=
            if [ -n "$legacy" ]; then
               legacy_real=$(cd "$legacy" 2>/dev/null && pwd -P || printf %s "$legacy")
            fi
            for candidate in /Applications/Sunbird.app "$HOME/Applications/Sunbird.app"; do
               [ -f "$candidate/Contents/MacOS/sunbird" ] || continue
               seen_launcher=1
               stored=$(launcher_discord "$candidate/Contents/MacOS/sunbird")
               eligible=
               if [ "$stored" = "$target" ] ||
                  [ "$(physical_path "$stored")" = "$(physical_path "$target")" ]; then
                  eligible=1
               fi
               if [ -n "$installed_app" ] &&
                  { [ "$stored" = "$dir/$installed_app" ] || [ "$stored" = "$dir_real/$installed_app" ]; }; then
                  eligible=1
               fi
               if [ -n "$pending_apps" ]; then
                  base=$(basename -- "$stored")
                  case $stored in
                     "$dir/$base" | "$dir_real/$base")
                        if pending_contains "$base"; then
                           eligible=1
                        fi
                        ;;
                  esac
               fi
               if [ -z "$eligible" ] && [ -n "$legacy" ]; then
                  case $stored in
                     "$legacy/"* | "$legacy_real/"*) eligible=1 ;;
                  esac
               fi
               [ -n "$eligible" ] || continue
               eligible_found=1
               launcher=$candidate/Contents/MacOS/sunbird
               launcher_app=$candidate
               if [ "$(physical_path "$stored")" = "$(physical_path "$target")" ]; then
                  continue
               fi
               if auto_update_off; then
                  if [ -z "$policy_note" ]; then
                     echo "Sunbird's launcher is left as it is (auto_update is off in launcher.conf)."
                     policy_note=1
                  fi
                  failed=1
                  continue
               fi
               echo "Refreshing Sunbird's launcher for $target..."
               if (SUNBIRD_APP=$launcher_app sunbird_sh --launcher-only "$target"); then
                  :
               else
                  failed=1
               fi
            done
            if [ -n "$failed" ]; then
               echo "Couldn't refresh Sunbird's launcher for $target. Run the installer again to point Sunbird at it." >&2
               return 1
            fi
            # A launcher that is not this install's must not clear a
            # pending identity either: it may target an app this install
            # removed under a name the marker no longer lists, and only
            # preserving the line keeps a later alignment possible.
            if [ -z "$eligible_found" ] && [ -n "$seen_launcher" ]; then
               return 1
            fi
            return 0
            ;;
         *) return 0 ;;
      esac
      stored=$(launcher_discord "$launcher")
      if [ "$(physical_path "$stored")" = "$(physical_path "$target")" ]; then
         return 0
      fi
      if auto_update_off; then
         echo "Sunbird's launcher is left as it is (auto_update is off in launcher.conf)."
         return 1
      fi
      echo "Refreshing Sunbird's launcher for $target..."
      if (SUNBIRD_APP=$launcher_app sunbird_sh --launcher-only "$target"); then
         return 0
      else
         echo "Couldn't refresh Sunbird's launcher for $target. Run the installer again to point Sunbird at it." >&2
         return 1
      fi
   }

   # Drop the marker's pending app line once a launcher step has succeeded
   # in pointing Sunbird at the current app, by refresh or full install.
   clear_pending_app() {
      [ "$os" = macos ] || return 0
      [ -n "$pending_apps" ] || return 0
      current=$(sed -n 1p "$dir/$stamp" 2>/dev/null || true)
      named=$(sed -n 2p "$dir/$stamp" 2>/dev/null || true)
      [ -n "$current" ] && [ -n "$named" ] || return 0
      printf '%s\n%s\n' "$current" "$named" >"$dir/$stamp"
      pending_apps=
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
      # Resolved before the folder goes, for the ownership check below.
      dir_phys=$(cd "$dir" 2>/dev/null && pwd -P || printf %s "$dir")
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
      matches=
      if [ "$os" = linux ] && [ -f "$launcher" ]; then
         case $(physical_path "$(launcher_discord "$launcher")") in
            "$dir/"* | "$dir_phys/"*) matches=1 ;;
         esac
      fi
      if [ -n "$matches" ]; then
         sunbird_sh --uninstall
      elif [ "$os" != windows ]; then
         echo "Sunbird was left as it is. To remove it too, run:"
         echo "  curl -fsSL $site/plugins/sunbird-$os.sh | sh -s -- --uninstall"
      fi
      exit 0
   fi

   field() { sed -n "s/.*\"$1\": *\"\{0,1\}\([^\", }]*\).*/\1/p"; }
   # Only Discord's own package host, so a bad manifest can't point anywhere else.
   # The host is split off first, since a pattern's `*` also matches `?` or `#`.
   allowed() {
      case $1 in https://*) ;; *) return 1 ;; esac
      allowed_host=${1#https://}
      allowed_host=${allowed_host%%/*}
      case $allowed_host in *[!A-Za-z0-9.-]* | '') return 1 ;; *.dl2.discordapp.net) ;; *) return 1 ;; esac
      case ${1#https://"$allowed_host"} in /distro/phoenix/*) ;; *) return 1 ;; esac
   }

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
   if [ -n "$update" ]; then
      # --update means the supported build only, never whatever leads the
      # list when the pin couldn't be fetched.
      [ -n "$pinned" ] || { echo "Couldn't fetch the build Sunbird supports from $builds" >&2; exit 1; }
      version=$(sed -n '1p' "$list" | cut -d'|' -f2)
      # Like the launchers, never downgrade a build picked from the menu.
      if [ -n "$installed" ] && awk -v a="$installed" -v b="$version" 'BEGIN {
         n = split(a, x, "."); m = split(b, y, ".")
         for (i = 1; i <= n || i <= m; i++) if (x[i] + 0 != y[i] + 0) exit !(x[i] + 0 > y[i] + 0)
         exit 1
      }'; then
         echo "Discord $installed is newer than $version, the build Sunbird supports, so it stays."
         exit 0
      fi
      if [ "$version" = "$installed" ]; then
         echo "Discord $installed is up to date."
         # An earlier update may have replaced the app under a new name
         # without refreshing a launcher that was left pointing at it.
         case $os in
            linux)
               for candidate in bin/discord-phoenix bin/DiscordDevelopment; do
                  if [ -x "$dir/$candidate" ]; then
                     refresh_launcher "$dir/$candidate" || true
                     break
                  fi
               done
               ;;
            macos)
               if [ -n "$installed_app" ] && refresh_launcher "$dir/$installed_app"; then
                  clear_pending_app
               fi
               ;;
         esac
         exit 0
      fi
   fi

   pick=1
   count=$(wc -l <"$list" | tr -d ' ')
   # The cursor moves over the builds and then the Sunbird checkbox, row count+1.
   cursor=1
   box=$((count + 1))
   # stdin is this script under `curl | sh`, so keys come from the terminal. With
   # none, or with --update, the recommended build is taken.
   if [ -z "$update" ] && true 2>/dev/null 3<>/dev/tty; then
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

   parent=$(dirname -- "$dir")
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
      # Keep each replaced app's name on its own following line until the
      # launcher step below succeeds in pointing Sunbird at the new app:
      # a failed refresh must still be recognisable as this install's
      # launcher on the next run, per launcher. Align the names with the
      # apps launchers actually target when those apps are direct
      # children this install managed, as an independent Sunbird run may
      # have retargeted one launcher since the names were recorded.
      if [ -n "$pending_apps" ] || { [ -n "$installed_app" ] && [ "$installed_app" != "$name" ]; }; then
         align_pending
         if [ -z "$pending_apps" ] && [ -n "$installed_app" ] && [ "$installed_app" != "$name" ]; then
            pending_add "$installed_app"
         fi
      fi
      if [ -n "$pending_apps" ]; then
         { printf '%s\n%s\n' "$version" "$name"; printf '%s\n' "$pending_apps"; } >"$dir/$stamp"
      else
         printf '%s\n%s\n' "$version" "$name" >"$dir/$stamp"
      fi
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
   case $os in
      linux) app=$dir/$app ;;
      macos) ;;
      windows)
         if [ -n "$sunbird" ]; then
            echo "On Windows, install Sunbird with its launcher from $site instead."
         fi
         exit 0
         ;;
   esac
   [ -n "$app" ] || { echo "Couldn't find Discord's executable in $dir" >&2; exit 1; }
   if [ -z "$sunbird" ]; then
      # --update, --no-sunbird, or a declined prompt leaves Sunbird's
      # loader alone, but a launcher for this folder must not keep
      # pointing at the app this run replaced.
      if refresh_launcher "$app"; then
         clear_pending_app
      fi
      exit 0
   fi
   echo "Installing Sunbird..."
   sunbird_sh "$app"
   clear_pending_app
}

main "$@"
