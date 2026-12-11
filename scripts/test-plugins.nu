#!/usr/bin/env nu
# Runs the plugins' own tests (crates/plugin-harness/tests/plugins/<name>.rs) with no Discord
# running.
#
#   nu scripts/test-plugins.nu --linux ~/discord/bin/discord-phoenix quick_delete
#
# Each flag names a Discord binary of that client, whose gateway events and
# libdiscord commands the tests run with, and the tests run once as every client given. The rest is
# passed to the test binary, so a module name runs one plugin's tests.
def main [
   --android: path # libapp.so, or liblibdiscord_wasm_host.so before 358207
   --ios: path # PhoenixFatClient
   --linux: path # discord-phoenix
   --macos: path # Discord
   --windows: path # Discord.exe
   ...filter: string
] {
   let root = $env.FILE_PWD | path dirname
   cd $root
   let binaries = { android: $android, ios: $ios, linux: $linux, macos: $macos, windows: $windows }
      | transpose host binary
      | where binary != null
   if ($binaries | is-empty) {
      error make { msg: "name a Discord binary, like --linux <discord-phoenix>" }
   }

   let target = ^cargo metadata --format-version 1 --no-deps | from json | get target_directory
   let out = $target | path join plugin-tests
   mkdir ($out | path join events) ($out | path join plugins)

   # The stand-in is built optimized because the runtime reads its handlers'
   # success word out of their code.
   ^cargo build --release -p stand-in -p sigscan -p plugin-pack
   for client in $binaries {
      ^($target | path join release sigscan) $client.binary events
         | save --force ($out | path join events $"($client.host).events")
      # The command tables are read on desktop builds only.
      if $client.host in [linux macos windows] {
         ^($target | path join release sigscan) $client.binary commands
            | save --force ($out | path join events $"($client.host).commands")
      }
   }

   let tested = glob crates/plugin-harness/tests/plugins/*.rs
      | path parse
      | get stem
      | where $it != main
      | each {|name| $"plugins/($name | str replace --all _ -)" }
   ^($target | path join release plugin-pack) --dev ...$tested --out $"($out | path join plugins)/"
      | ignore

   with-env {
      SUNBIRD_STAND_IN: ($target | path join release libstand_in.so)
      SUNBIRD_EVENTS: ($out | path join events)
      SUNBIRD_PLUGINS: ($out | path join plugins)
   } {
      ^cargo test -p plugin-harness --test plugins -- ...$filter
   }
}
