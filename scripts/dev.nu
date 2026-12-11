# Desktop Phoenix dev loop on Windows, the nushell twin of `dev.ps1 -Desktop`: build the loader
# and injector, copy plugins to Phoenix's home, restart Discord through the injector, and talk to
# the debug shell. `nu scripts/dev.nu help` lists the commands.

const SHELL = "http://127.0.0.1:4242"

def root [] { $env.FILE_PWD | path dirname }
def target [] { $env.CARGO_TARGET_DIR? | default (root | path join target) }
def home [] { $env.LOCALAPPDATA | path join DiscordPhoenix sunbird }

def esbuild [] {
   let found = [
      ($env.ESBUILD? | default "")
      ($env.APPDATA | path join npm node_modules wrangler node_modules @esbuild win32-x64 esbuild.exe)
      ($env.APPDATA | path join npm node_modules esbuild esbuild.exe)
      (which esbuild | get -o 0.path | default "")
   ] | where {|p| $p != "" and ($p | path exists) }
   if ($found | is-empty) { error make {msg: "esbuild not found, set $env.ESBUILD"} }
   $found | first
}

# Desktop's shell is always on and wants the per-start token it writes beside its plugins.
def headers [] {
   let file = home | path join debug-shell-token
   if ($file | path exists) { {X-Sunbird-Token: (open --raw $file | str trim)} } else { {} }
}

def matching [filter?: string] {
   if $filter == null { "" } else { $"?match=($filter | url encode)" }
}

def stop-phoenix [] {
   # Regular Discord is also Discord.exe, so only kill the one under DiscordPhoenix.
   ps -l
   | where name in [Discord.exe DiscordDevelopment.exe DiscordCanary.exe] and ($it.command | str contains DiscordPhoenix)
   | each {|p| kill -f $p.pid }
   | ignore
   sleep 500ms
}

def launch [profile: string] {
   stop-phoenix
   let out = target | path join $profile
   # The debug shell otherwise waits for DevTools to open, and the commands below need it.
   with-env {SUNBIRD_DEVTOOLS: "1"} {
      ^($out | path join phoenix-inject.exe) ($out | path join phoenix.dll)
   }
}

def build [profile: string] {
   let tools = target | path dirname | path join wintools
   # Git's MinGW dlltool writes raw-dylib import libraries its ld cannot link, so take dlltool
   # from the toolchain, with the `as` it runs from its own directory.
   if not ($tools | path join as.exe | path exists) {
      mkdir $tools
      let sysroot = ^rustup run stable-x86_64-pc-windows-gnu rustc --print sysroot | str trim
      cp ($sysroot | path join lib rustlib x86_64-pc-windows-gnu bin self-contained dlltool.exe) $tools
      cp (which as | get 0.path) $tools
   }
   mut path = $env.PATH | prepend $tools
   # Git's gcc builds QuickJS and SQLite. Newer Git for Windows keeps gcc's libiconv and
   # libwinpthread only beside cc1, so gcc.exe fails to start (0xc0000135) without that folder.
   let mingw = 'C:\Program Files\Git\mingw64'
   if (which gcc | is-empty) and ($mingw | path join bin gcc.exe | path exists) {
      $path = $path | append ($mingw | path join bin)
      let cc1 = $mingw | path join libexec gcc x86_64-w64-mingw32
      if ($cc1 | path exists) { $path = $path | append (ls $cc1 | where type == dir | get name) }
   }
   # A running Phoenix maps the DLL, so cargo can't replace it, but Windows lets a mapped file
   # be renamed.
   let dll = target | path join $profile phoenix.dll
   if ($dll | path exists) {
      rm -f $"($dll).old"
      try { mv -f $dll $"($dll).old" }
   }

   print $"Building phoenix-loader and phoenix-inject \(windows, profile=($profile))..."
   with-env {PATH: $path, CARGO_TARGET_DIR: (target)} {
      ^cargo +stable-x86_64-pc-windows-gnu build -p phoenix-loader -p phoenix-inject --profile $profile
   }
}

# The bundler runs esbuild, and wasm-opt for wasm plugins, which may sit in the build folder.
def --wrapped bundle [...args: string] {
   let bin = target | path dirname | path join bin
   let path = if ($bin | path exists) { $env.PATH | prepend $bin } else { $env.PATH }
   with-env {ESBUILD: (esbuild), PATH: $path} { ^node web/tools/bundle-plugins.ts ...$args }
}

def copy-plugins [] {
   bundle
   let dir = home | path join plugins
   mkdir $dir
   open web/plugins/index.json
   | where name != example
   | each {|p| glob $"web/plugins/($p.name).{js,wasm}" | each {|f| cp -f $f $dir } }
   | ignore
}

# Build dev-fast, copy plugins and restart Desktop Phoenix.
def main [
   --release      # build the release profile
   --skip-build   # only rebundle and copy plugins
   --no-launch    # leave Discord running
] {
   cd (root)
   let profile = if $release { "release" } else { "dev-fast" }
   if not $skip_build { build $profile }
   copy-plugins
   if not $no_launch { launch $profile }
}

# Restart Desktop Phoenix with the last build.
def "main launch" [--release] {
   launch (if $release { "release" } else { "dev-fast" })
}

# Print the runtime's console.
def "main logs" [] { http get -r -H (headers) $"($SHELL)/logs" }

# Patch health as reported by the runtime.
def "main health" [] { http get -H (headers) $"($SHELL)/health" }

# Run JavaScript in the runtime.
def "main eval" [js: string] { http post -r -H (headers) -t text/plain $"($SHELL)/eval" $js }

# Gateway events, Discord API requests and native hook hits.
def "main events" [filter?: string] { http get -H (headers) $"($SHELL)/events(matching $filter)" }

# Empty the debug shell's ring buffers before a repro.
def "main clear" [] { http post -H (headers) $"($SHELL)/clear" "" }

# Bundle one plugin and reload it in the running Phoenix.
def "main hot-reload" [plugin: string] {
   cd (root)
   let rust = $"plugins/($plugin)/Cargo.toml" | path exists
   if not $rust and not ($"plugins/($plugin)/src/index.ts" | path exists) {
      error make {msg: $"no plugin named ($plugin)"}
   }
   let tmp = $nu.temp-dir | path join phoenix-hot
   let file = $tmp | path join (if $rust { $"($plugin).wasm" } else { $"($plugin).js" })
   bundle --out $tmp $plugin
   let type = if $rust { "application/wasm" } else { "text/javascript; charset=utf-8" }
   let resp = http put -H (headers) -t $type $"($SHELL)/plugins/($plugin)" (open --raw $file)
   rm -f $file
   print $"Hot-reloaded ($plugin): ($resp | to json -r)"
}

# Delete launcher.conf so the first-launch modal shows again.
def "main reset" [] {
   let conf = home | path join launcher.conf
   rm -f $conf
   print $"Removed ($conf)"
}

# Host unit tests for the codec, desktop UI and wire crates.
def "main test" [] {
   cd (root)
   with-env {CARGO_TARGET_DIR: (target)} {
      ^cargo +stable-x86_64-pc-windows-gnu test -p phoenix-ui-mobile -p phoenix-ui-desktop -p phoenix-wire
   }
}
