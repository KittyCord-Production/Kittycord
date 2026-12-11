#!/bin/sh
# Unpacks the desktop loaders of older Sunbird releases, each with that
# release's version.json, into <out>/<release>/.
#
#   sh scripts/old-loaders.sh <out> [<release>...]
#
# web/discord.json's `loaders` maps a Discord build this Sunbird no longer
# runs on to the last release that did. Unpacked into web/loaders, they are
# what web/tools/bundle-plugins.ts lists in version.json's `discord_loaders`,
# and scripts/assemble-site.sh, which deploy-site.yml runs, unpacks the ones
# both channels' version.json list into the site's loaders/, where the
# launchers fetch them. They never go into
# site.tar.gz, which would carry each release twice more on a site GitHub
# Pages caps at 1 GB.
#
# Each comes from the release's site.tar.gz (circus attaches one to every
# stable release since v0.7.1), read with gh (GH_TOKEN) from
# GITHUB_REPOSITORY, so a fake gh early on PATH runs this offline.
set -eu

out=${1:?usage: $0 <out> [<release>...]}
shift
repo=${GITHUB_REPOSITORY:-sunbird-tools/sunbird}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for release in "$@"; do
   case $release in
      v[0-9]*.[0-9]*.[0-9]*) ;;
      *)
         echo "$release is not a release tag" >&2
         exit 1
         ;;
   esac
   case ${release#v} in
      *[!0-9.]*)
         echo "$release is not a release tag" >&2
         exit 1
         ;;
   esac
   [ -f "$out/$release/version.json" ] && continue
   mkdir -p "$work/$release" "$out/$release"
   if ! gh release download "$release" --repo "$repo" --pattern site.tar.gz --dir "$work/$release"; then
      echo "$release has no site.tar.gz, so its loaders can't be served" >&2
      exit 1
   fi
   # Named members only, so a stray path in the archive goes nowhere.
   tar xzf "$work/$release/site.tar.gz" -C "$work/$release" --wildcards version.json \
      'plugins/libphoenix-linux-*.so' 'plugins/libphoenix-macos-*.dylib' 'plugins/phoenix-windows-*.dll'
   for file in "$work/$release"/plugins/*; do
      if [ -f "$file" ] && [ ! -L "$file" ]; then
         cp "$file" "$out/$release/"
      fi
   done
   # Last, so a release with version.json is a complete one.
   cp "$work/$release/version.json" "$out/$release/version.json"
   rm -rf "${work:?}/$release"
   echo "Unpacked $release's desktop loaders into $out/$release"
done
