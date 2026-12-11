#!/bin/sh
# Assembles what GitHub Pages serves at assets.sunbird.tools from GitHub
# Releases: the latest release's site.tar.gz at the root (stable) and the
# prerelease-build release's under prerelease/, each beside its archive,
# which sunbird-tools/site builds from.
#
# Each archive's discord.json (the Discord builds that channel's release is
# tested with) goes beside its version.json. Archives built before they held
# one (v0.7.1) serve none, and the runtime then reads stable's pins from
# update.sunbird.tools: a copy of a branch's web/discord.json taken now could
# pin builds the archived loader was never tested with.
#
#   sh scripts/assemble-site.sh <dist>
#
# The latest release must be a published v* release holding an archive, or
# nothing deploys. Without a prerelease-build release stable deploys alone.
#
# Either channel's version.json may map a Discord build to an older release's
# loaders (`discord_loaders`), which go into loaders/<release>/ at the root
# for the launchers of both channels, unpacked from that release's
# site.tar.gz (scripts/old-loaders.sh) and checked against the CRC-32 the map
# lists. They stay out of the channels' archives.
# Releases are read with gh (GH_TOKEN) from GITHUB_REPOSITORY, so a fake gh
# early on PATH runs this offline.
set -eu

dist=${1:-}
repo=${GITHUB_REPOSITORY:-sunbird-tools/sunbird}
[ -n "$dist" ] || { echo "usage: $0 <dist>" >&2; exit 1; }
fields='[.tag_name, .draft, .prerelease, any(.assets[]; .name == "site.tar.gz")] | map(tostring) | @tsv'

# The Windows launcher updates itself from releases/latest, so it must stay a
# stable release, and a release still in draft never deploys.
line=$(gh api "repos/$repo/releases/latest" --jq "$fields")
tab=$(printf '\t')
IFS=$tab read -r latest draft prerel has <<EOF
$line
EOF
case $latest in
   v*) ;;
   *)
      echo "releases/latest is $latest, which the Windows launcher would update from" >&2
      exit 1
      ;;
esac
if [ "$draft" != false ] || [ "$prerel" != false ]; then
   echo "releases/latest ($latest) is a draft or a prerelease" >&2
   exit 1
fi
if [ "$has" != true ]; then
   echo "$latest has no site.tar.gz yet, so stable would be lost" >&2
   exit 1
fi

# Listed first, so a failed request fails here rather than reading as no release.
releases=$(gh api --paginate "repos/$repo/releases?per_page=100" --jq ".[] | $fields")
pre=$(printf '%s\n' "$releases" | awk -F '\t' '$1 == "prerelease-build" { print $4; exit }')
case $pre in
   '') echo "There is no prerelease-build release yet, deploying stable alone." ;;
   true) pre='prerelease-build' ;;
   *)
      echo "The prerelease-build release has no site.tar.gz, so prerelease would be lost" >&2
      exit 1
      ;;
esac

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# Downloads a release's archive into $work/<tag> beside its named members.
fetch() {
   mkdir "$work/$1"
   gh release download "$1" --repo "$repo" --pattern site.tar.gz --dir "$work/$1"
   # Named members only, so a stray path in the archive goes nowhere.
   tar xzf "$work/$1/site.tar.gz" -C "$work/$1" pkg plugins version.json
   grep -q '"loader"' "$work/$1/version.json" || {
      echo "$1's site.tar.gz has no loader in its version.json" >&2
      exit 1
   }
   if tar tzf "$work/$1/site.tar.gz" | grep -qx discord.json; then
      tar xzf "$work/$1/site.tar.gz" -C "$work/$1" discord.json
      jq -e .distros "$work/$1/discord.json" >/dev/null || {
         echo "$1's site.tar.gz has a discord.json without distros" >&2
         exit 1
      }
   else
      echo "$1's site.tar.gz has no discord.json, so its channel serves none."
   fi
}
fetch "$latest"
stable=$work/$latest
prerelease=
if [ -n "$pre" ]; then
   fetch "$pre"
   prerelease=$work/$pre
fi

rm -rf "$dist"
mkdir -p "$dist"
touch "$dist/.nojekyll"
# Copies a channel's files from its unpacked archive $1 into $2.
place() {
   cp -R "$1/pkg" "$1/plugins" "$1/version.json" "$1/site.tar.gz" "$2/"
   [ ! -f "$1/discord.json" ] || cp "$1/discord.json" "$2/"
}
place "$stable" "$dist"
if [ -n "$prerelease" ]; then
   mkdir "$dist/prerelease"
   place "$prerelease" "$dist/prerelease"
fi
# Loaders older builds of Discord still need, for both channels.
maps="$dist/version.json${prerelease:+ $dist/prerelease/version.json}"
# shellcheck disable=SC2086 # one path per word, neither has spaces
olds=$(jq -r -s '[.[].discord_loaders // {} | .[].release] | unique | .[]' $maps)
if [ -n "$olds" ]; then
   # shellcheck disable=SC2086 # one release tag per word
   sh "$(dirname "$0")/old-loaders.sh" "$dist/loaders" $olds
   # shellcheck disable=SC2086 # as above
   jq -r -s '.[].discord_loaders // {} | .[] | .release as $r | .crcs | to_entries[] | "\($r) \(.key) \(.value)"' $maps |
      sort -u | while read -r release platform crc; do
         file=
         for found in "$dist/loaders/$release"/*"phoenix-$platform".*; do
            [ -f "$found" ] && file=$found && break
         done
         if [ -z "$file" ] || [ "$(gzip -c <"$file" | tail -c8 | od -An -N4 -tu4 | tr -d ' \n')" != "$crc" ]; then
            echo "loaders/$release has no $platform loader with CRC-32 $crc" >&2
            exit 1
         fi
      done
fi
echo "Assembled stable from $latest${pre:+ and prerelease from $pre}${olds:+, old loaders from $(printf '%s' "$olds" | tr '\n' ' ')} in $dist ($(du -sm "$dist" | cut -f1) MB)"
