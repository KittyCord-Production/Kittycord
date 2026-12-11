# The circus effects behind flake.nix's herculesCI, one subcommand per step. Each reads the
# GitToken that nix/publish.nix maps to `git` from the effect's secrets file.

const REPO = "https://api.github.com/repos/sunbird-tools/sunbird"
const PRERELEASE = "prerelease-build"

def headers [] {
   let token = open --raw $env.HERCULES_CI_SECRETS_JSON | from json | get git.data.token
   [Authorization $"Bearer ($token)" Accept application/vnd.github+json]
}

# The response body, or null on a 404.
def lookup [path: string] {
   let response = http get --full --allow-errors --headers (headers) $"($REPO)/($path)"
   match $response.status {
      200 => $response.body
      404 => null
      $status => { error make {msg: $"GET ($path) answered ($status)"} }
   }
}

def send [method: string, path: string, body: record] {
   let url = $"($REPO)/($path)"
   match $method {
      post => { http post --content-type application/json --headers (headers) $url $body }
      patch => { http patch --content-type application/json --headers (headers) $url $body }
   }
}

def create-tag [name: string, rev: string] {
   send post git/refs {ref: $"refs/tags/($name)", sha: $rev} | ignore
}

# Replaces the release's asset of the same name only once the new one is up, so a failed upload
# leaves the channel serving the old one. GitHub refuses chunked uploads, and nu sends a length
# only for a body passed as an argument.
def upload [release: record, file: path] {
   let name = $file | path basename
   let staged = $"($name).new"
   let delete = {|names|
      for asset in ($release.assets | where name in $names) {
         http delete --headers (headers) $"($REPO)/releases/assets/($asset.id)" | ignore
      }
   }
   do $delete [$staged]

   let url = $release.upload_url | str replace --regex '\{.*\}$' ''
   let uploaded = (
      http post --content-type application/octet-stream --headers (headers)
         $"($url)?name=($staged)" (open --raw $file | into binary)
   )
   do $delete [$name]
   send patch $"releases/assets/($uploaded.id)" {name: $name} | ignore
}

# deploy-site.yml publishes both channels from their releases.
def deploy [] {
   send post dispatches {event_type: deploy-site} | ignore
}

def main [] {
   error make {msg: "usage: publish.nu tag | release | prerelease"}
}

# Tags main's workspace version once, so only that tag's push builds and releases the site.
def "main tag" [--rev: string, --version: string] {
   let tagged = lookup $"git/ref/tags/($version)"
   if $tagged != null {
      print $"($version) is already tagged at ($tagged.object.sha)"
      return
   }
   create-tag $version $rev
}

# Attaches stable's site and the launchers to the tag's release.
def "main release" [--version: string, --site: path] {
   let existing = lookup $"releases/tags/($version)"
   let release = if $existing != null { $existing } else {
      let previous = lookup git/matching-refs/tags/v
      | get ref
      | parse --regex '^refs/tags/(?<tag>v(?<major>\d+)\.(?<minor>\d+)\.(?<patch>\d+))$'
      | where tag != $version
      | into int major minor patch
      | sort-by major minor patch
      | last
      let notes = send post releases/generate-notes {
         tag_name: $version
         previous_tag_name: $previous.tag
      }
      send post releases {
         tag_name: $version
         name: $version
         body: $notes.body
         make_latest: "true"
      }
   }
   upload $release ($site | path join site.tar.gz)
   for asset in (ls ($site | path join assets) | get name) {
      upload $release $asset
   }
   deploy
}

# Moves the rolling prerelease-build release to this push. The Windows launcher updates itself
# from releases/latest, so this release never becomes it.
def "main prerelease" [--rev: string, --site: path] {
   if (lookup $"git/ref/tags/($PRERELEASE)") == null {
      create-tag $PRERELEASE $rev
   } else {
      send patch $"git/refs/tags/($PRERELEASE)" {sha: $rev, force: true} | ignore
   }
   let spec = {
      tag_name: $PRERELEASE
      name: Prerelease
      body: $"Rolling prerelease build of ($rev). Testers switch to it with the Prerelease channel; it is never the latest release."
      draft: false
      prerelease: true
      make_latest: "false"
   }
   let release = match (lookup $"releases/tags/($PRERELEASE)") {
      null => { send post releases $spec }
      $existing => { send patch $"releases/($existing.id)" $spec }
   }
   upload $release ($site | path join site.tar.gz)
   deploy
}
