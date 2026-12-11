<#
.SYNOPSIS
Fast build, patch, install, hot-reload, and live debug CLI for Phoenix Unlock.

.EXAMPLE
.\scripts\dev.ps1                     # Fast dev-fast Rust build + patch + install + launch
.\scripts\dev.ps1 -Release            # Release build + update web/plugins/libphoenix-android-arm64.so + install
.\scripts\dev.ps1 -SkipBuild          # Bundle plugins + patch + install (no Rust compile)
.\scripts\dev.ps1 -HotReload taptap   # Bundle & hot-reload one plugin over ADB (<0.5s)
.\scripts\dev.ps1 -Logs               # Print live logs from 127.0.0.1:4242
.\scripts\dev.ps1 -Ops banner         # Inspect recent decoded UI-op batches matching "banner"
.\scripts\dev.ps1 -Events view        # Inspect recent view/host events
.\scripts\dev.ps1 -Tree               # Dump live Phoenix view tree from root
.\scripts\dev.ps1 -Eval "phoenix.ui.root()"
.\scripts\dev.ps1 -Test               # Run fast desktop Rust unit tests (phoenix-ui-mobile, phoenix-ui-desktop, phoenix-wire)
.\scripts\dev.ps1 -Desktop            # Same loop for Desktop Phoenix: build, copy plugins, restart Discord through the injector
.\scripts\dev.ps1 -Desktop -Logs      # Any debug-shell command above, against Desktop Phoenix (no adb)
.\scripts\dev.ps1 -Desktop -Events MESSAGE  # Gateway events, Discord's API requests and native hook hits on desktop
.\scripts\dev.ps1 -Desktop -Eval "phoenix.native.strings('MESSAGE_CREATE')"
.\scripts\dev.ps1 -Sigscan strings "some text"   # Offline Discord.exe lookups: check, strings, refs, dis
.\scripts\dev.ps1 -Change 1569        # Run a Gerrit change's circus-built Windows loader in Desktop Phoenix (no local build)
#>
[CmdletBinding()]
param(
   [switch]$Release,
   [switch]$SkipBuild,
   [switch]$NoInstall,
   [switch]$NoLaunch,
   [switch]$Test,
   [switch]$Desktop,
   [switch]$NoRuntime,
   [string]$HotReload,
   [string]$Eval,
   [switch]$Logs,
   [switch]$Health,
   [switch]$ResetOnboarding,
   [switch]$Ops,
   [switch]$Events,
   [switch]$Tree,
   [switch]$Clear,
   [switch]$Sigscan,
   [int]$Change,
   [Parameter(Position = 0)]
   [string]$Arg,
   [Parameter(Position = 1, ValueFromRemainingArguments = $true)]
   [string[]]$Rest
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "E:\phoenix-build\target" }
$OutApk = if ($env:PHOENIX_OUT_APK) { $env:PHOENIX_OUT_APK } else { "E:\phoenix-build\phoenix-updated.apk" }
$SplitDir = if ($env:PHOENIX_SPLITS) { $env:PHOENIX_SPLITS } else { Join-Path (Split-Path $RepoRoot -Parent) "arm64\dl" }

function Find-Esbuild {
   if ($env:ESBUILD -and (Test-Path $env:ESBUILD)) { return $env:ESBUILD }
   $candidates = @(
      "$env:APPDATA\npm\node_modules\wrangler\node_modules\@esbuild\win32-x64\esbuild.exe",
      "$env:APPDATA\npm\node_modules\esbuild\esbuild.exe"
   )
   foreach ($c in $candidates) {
      if (Test-Path $c) { return $c }
   }
   $cmd = Get-Command esbuild -ErrorAction SilentlyContinue
   if ($cmd) { return $cmd.Source }
   throw "esbuild not found; set `$env:ESBUILD"
}

function Forward-DebugShell {
   # Desktop Phoenix listens on this machine's own 127.0.0.1:4242, which a
   # forward would take.
   if ($Desktop) { return }
   adb start-server | Out-Null
   adb forward tcp:4242 tcp:4242 | Out-Null
}

# Desktop's shell is always on, so it wants the per-start token it writes
# beside its plugins.
function Get-DebugHeaders {
   if (-not $Desktop) { return @{} }
   # The loader writes the token under the running install's data folder:
   # DiscordPhoenix for the official install, <channel>\phoenix for a Discord
   # channel install. Take the most recently written, which is the live one.
   $roots = @("DiscordPhoenix\sunbird")
   foreach ($ch in 'Discord', 'DiscordCanary', 'DiscordPTB', 'DiscordDevelopment') {
      $roots += "$ch\phoenix\sunbird"
   }
   $tokenFile = $roots |
      ForEach-Object { Join-Path $env:LOCALAPPDATA "$_\debug-shell-token" } |
      Where-Object { Test-Path $_ } |
      Sort-Object { (Get-Item $_).LastWriteTime } -Descending |
      Select-Object -First 1
   if (-not $tokenFile) { return @{} }
   @{ "X-Sunbird-Token" = (Get-Content $tokenFile -Raw).Trim() }
}

function Invoke-DebugGet([string]$Path) {
   Forward-DebugShell
   Invoke-RestMethod -Uri "http://127.0.0.1:4242$Path" -Headers (Get-DebugHeaders)
}

function Invoke-DebugPost([string]$Path, [string]$Body = "", [string]$ContentType = "text/plain") {
   Forward-DebugShell
   Invoke-RestMethod -Uri "http://127.0.0.1:4242$Path" -Method Post -Body $Body -ContentType $ContentType -Headers (Get-DebugHeaders)
}

# Fast host unit tests
if ($Test) {
   Push-Location $RepoRoot
   try {
      $env:CARGO_TARGET_DIR = $TargetDir
      cargo +stable-x86_64-pc-windows-gnu test -p phoenix-ui-mobile -p phoenix-ui-desktop -p phoenix-wire
      exit $LASTEXITCODE
   } finally {
      Pop-Location
   }
}

# Remote debug shell commands
if ($Clear) {
   Invoke-DebugPost "/clear" | ConvertTo-Json -Depth 4
   exit 0
}
if ($Logs) {
   Invoke-DebugGet "/logs"
   exit 0
}
if ($Health) {
   Invoke-DebugGet "/health" | ConvertTo-Json -Depth 6
   exit 0
}
if ($ResetOnboarding) {
   $conf = Join-Path $env:LOCALAPPDATA "DiscordPhoenix\sunbird\launcher.conf"
   Remove-Item $conf -ErrorAction SilentlyContinue
   Write-Host "Removed $conf"
   if (-not $Desktop) { exit 0 }
}
if ($Sigscan) {
   $tools = Join-Path (Split-Path $TargetDir -Parent) "wintools"
   if (Test-Path $tools) { $env:PATH = "$tools;$env:PATH" }
   $env:CARGO_TARGET_DIR = $TargetDir
   & cargo +stable-x86_64-pc-windows-gnu build -q --release -p sigscan
   if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
   # Package 2.0.2 renamed the executable and Canary packages name it DiscordCanary;
   # the newest one wins when several are there.
   # FileVersionRaw has 16-bit parts (2.0.100825 reads 2.0.35289.0), so the
   # FileVersion string decides when it parses.
   $exe = Get-Item (Join-Path $env:LOCALAPPDATA "DiscordPhoenix\app\*") -Include Discord.exe, DiscordDevelopment.exe, DiscordCanary.exe |
      Sort-Object {
         $parsed = $null
         $text = "$($_.VersionInfo.FileVersion)".Trim() -split '\s+' | Select-Object -First 1
         if ([version]::TryParse($text, [ref]$parsed)) { $parsed } else { $_.VersionInfo.FileVersionRaw }
      }, Name | Select-Object -Last 1 -ExpandProperty FullName
   $sigscanArgs = @($exe)
   if ($Arg) { $sigscanArgs += $Arg }
   if ($Rest) { $sigscanArgs += $Rest }
   & (Join-Path $TargetDir "release\sigscan.exe") @sigscanArgs
   exit $LASTEXITCODE
}
if ($Eval) {
   Invoke-DebugPost "/eval" $Eval
   exit 0
}
if ($Ops) {
   $q = if ($Arg) { "?match=$([uri]::EscapeDataString($Arg))" } else { "" }
   Invoke-DebugGet "/ops$q" | ConvertTo-Json -Depth 12
   exit 0
}
if ($Events) {
   $q = if ($Arg) { "?match=$([uri]::EscapeDataString($Arg))" } else { "" }
   Invoke-DebugGet "/events$q" | ConvertTo-Json -Depth 12
   exit 0
}
if ($Tree) {
   $p = if ($Arg) { "/tree/$Arg" } else { "/tree" }
   Invoke-DebugGet $p | ConvertTo-Json -Depth 16
   exit 0
}

# Sub-second plugin hot-reload via Remote Debug Shell
if ($HotReload) {
   $rust = Test-Path (Join-Path $RepoRoot "plugins\$HotReload\Cargo.toml")
   $entry = Join-Path $RepoRoot "plugins\$HotReload\src\index.ts"
   if (-not $rust -and -not (Test-Path $entry)) { throw "Plugin entry not found: $entry" }
   $env:ESBUILD = Find-Esbuild
   $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) "phoenix-hot"
   $tmp = Join-Path $tmpDir $(if ($rust) { "$HotReload.wasm" } else { "$HotReload.js" })
   try {
      & node (Join-Path $RepoRoot "web\tools\bundle-plugins.ts") --out $tmpDir $HotReload
      if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
      $body = [System.IO.File]::ReadAllBytes($tmp)
      $type = if ($rust) { "application/wasm" } else { "text/javascript; charset=utf-8" }
      Forward-DebugShell
      $resp = Invoke-RestMethod -Uri "http://127.0.0.1:4242/plugins/$HotReload" -Method Put -Body $body -ContentType $type -Headers (Get-DebugHeaders)
      Write-Host "Hot-reloaded $HotReload`: $($resp | ConvertTo-Json -Compress)"
   } finally {
      Remove-Item $tmp -Force -ErrorAction SilentlyContinue
   }
   exit 0
}

# A change's loader and injector from circus's windows-build check, run with
# the installed plugins. Only the current patch set counts, so an upload after
# review can't swap in a binary nobody read.
if ($Change) {
   $review = "https://review.sunbird.tools/changes/sunbird-tools%2Fsunbird~$Change"
   # Gerrit prefixes its JSON with )]}' against script inclusion.
   $info = (Invoke-WebRequest "$review`?o=CURRENT_REVISION" -UseBasicParsing).Content.Substring(4) | ConvertFrom-Json
   $sha = $info.current_revision
   # One folder per patch set: its output never changes, and the running
   # Discord may hold an earlier download's DLL open.
   $outDir = Join-Path $TargetDir "change\$sha"
   if (-not (Test-Path (Join-Path $outDir "phoenix.dll"))) {
      New-Item -ItemType Directory -Force $outDir | Out-Null
      foreach ($file in "lib/phoenix.dll", "bin/phoenix-inject.exe") {
         $url = "$review/revisions/$sha/circus-checks~ci-artifact?check=windows-build&path=$file"
         try {
            Invoke-WebRequest $url -OutFile (Join-Path $outDir (Split-Path $file -Leaf)) -UseBasicParsing
         } catch {
            Remove-Item $outDir -Recurse -Force
            throw "no $file from windows-build on change $Change (has it passed?): $($_.Exception.Message)"
         }
      }
   }
   Write-Host "Change $Change at $($sha.Substring(0, 8))"
   Get-Process Discord, DiscordDevelopment, DiscordCanary -ErrorAction SilentlyContinue |
      Where-Object { $_.Path -like "*DiscordPhoenix*" } |
      Stop-Process -Force
   Start-Sleep -Milliseconds 500
   $env:SUNBIRD_DEVTOOLS = "1"
   & (Join-Path $outDir "phoenix-inject.exe") (Join-Path $outDir "phoenix.dll")
   exit $LASTEXITCODE
}

# Desktop Phoenix: build the loader and injector, copy plugins to its home and
# restart Discord through the injector.
if ($Desktop) {
   Push-Location $RepoRoot
   try {
      $profileName = if ($Release) { "release" } else { "dev-fast" }
      if (-not $SkipBuild) {
         # Git's MinGW dlltool writes raw-dylib import libraries its ld cannot
         # link, so take dlltool from the toolchain, with the `as` it runs from
         # its own directory, and keep Git's gcc for QuickJS and SQLite.
         $tools = Join-Path (Split-Path $TargetDir -Parent) "wintools"
         if (-not (Test-Path (Join-Path $tools "as.exe"))) {
            New-Item -ItemType Directory -Force $tools | Out-Null
            $sysroot = rustup run stable-x86_64-pc-windows-gnu rustc --print sysroot
            Copy-Item (Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained\dlltool.exe") $tools -Force
            Copy-Item (Get-Command as.exe).Source $tools -Force
         }
         $env:PATH = "$tools;$env:PATH"
         if (-not (Get-Command gcc.exe -ErrorAction SilentlyContinue) -and (Test-Path "C:\Program Files\Git\mingw64\bin\gcc.exe")) {
            # Newer Git for Windows keeps gcc's libiconv and libwinpthread only
            # beside cc1, so gcc.exe fails to start (0xc0000135) without it.
            $env:PATH = "$env:PATH;C:\Program Files\Git\mingw64\bin"
            Get-ChildItem "C:\Program Files\Git\mingw64\libexec\gcc\x86_64-w64-mingw32" -Directory -ErrorAction SilentlyContinue |
               ForEach-Object { $env:PATH = "$env:PATH;$($_.FullName)" }
         }
         # wasm-opt for the plugin bundler.
         $buildBin = Join-Path (Split-Path $TargetDir -Parent) "bin"
         if (Test-Path $buildBin) { $env:PATH = "$buildBin;$env:PATH" }
         $env:CARGO_TARGET_DIR = $TargetDir
         # A running Phoenix maps the DLL, so cargo can't replace it, but Windows
         # lets a mapped file be renamed.
         $dll = Join-Path $TargetDir "$profileName\phoenix.dll"
         if (Test-Path $dll) {
            Remove-Item "$dll.old" -Force -ErrorAction SilentlyContinue
            Move-Item $dll "$dll.old" -Force -ErrorAction SilentlyContinue
         }
         Write-Host "Building phoenix-loader and phoenix-inject (windows, profile=$profileName)..."
         $cargoArgs = @("+stable-x86_64-pc-windows-gnu", "build", "-p", "phoenix-loader", "-p", "phoenix-inject")
         if ($Release) { $cargoArgs += "--release" } else { $cargoArgs += @("--profile", "dev-fast") }
         & cargo @cargoArgs
         if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
      }

      $env:ESBUILD = Find-Esbuild
      node web/tools/bundle-plugins.ts
      if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
      $pluginDir = Join-Path $env:LOCALAPPDATA "DiscordPhoenix\sunbird\plugins"
      New-Item -ItemType Directory -Force $pluginDir | Out-Null
      (Get-Content (Join-Path $RepoRoot "web\plugins\index.json") -Raw | ConvertFrom-Json) |
         Where-Object { $_.name -ne "example" } |
         ForEach-Object { Copy-Item (Resolve-Path (Join-Path $RepoRoot "web\plugins\$($_.name).*") | Where-Object { $_.Path -match '\.(js|wasm)$' }) $pluginDir -Force }

      if (-not $NoLaunch) {
         Get-Process Discord, DiscordDevelopment, DiscordCanary -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -like "*DiscordPhoenix*" } |
            Stop-Process -Force
         Start-Sleep -Milliseconds 500
         $outDir = Join-Path $TargetDir $profileName
         $injectArgs = @()
         if ($NoRuntime) { $injectArgs += "--no-runtime" }
         # The debug shell otherwise waits for DevTools to open; -Eval and friends need it.
         $env:SUNBIRD_DEVTOOLS = "1"
         $injectArgs += (Join-Path $outDir "phoenix.dll")
         & (Join-Path $outDir "phoenix-inject.exe") @injectArgs
         exit $LASTEXITCODE
      }
   } finally {
      Pop-Location
   }
   exit 0
}

# Build + bundle + patch + install loop
Push-Location $RepoRoot
try {
   $profileName = if ($Release) { "release" } else { "dev-fast" }
   $soPath = Join-Path $TargetDir "aarch64-linux-android\$profileName\libphoenix.so"

   if (-not $SkipBuild) {
      $ndk = if ($env:ANDROID_NDK_HOME -and (Test-Path $env:ANDROID_NDK_HOME)) {
         $env:ANDROID_NDK_HOME
      } elseif (Test-Path "C:/Users/manti/AppData/Local/Android/Sdk/ndk/26.0.10792818") {
         "C:/Users/manti/AppData/Local/Android/Sdk/ndk/26.0.10792818"
      } else {
         (Get-ChildItem "$env:LOCALAPPDATA\Android\Sdk\ndk" | Sort-Object Name -Descending | Select-Object -First 1).FullName.Replace('\', '/')
      }
      $clangVer = (Get-ChildItem "$ndk/toolchains/llvm/prebuilt/windows-x86_64/lib/clang" | Select-Object -First 1).Name
      $env:ANDROID_NDK_HOME = $ndk
      $env:CARGO_TARGET_DIR = $TargetDir
      if (-not $env:LIBCLANG_PATH) { $env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin" }
      [Environment]::SetEnvironmentVariable(
         "BINDGEN_EXTRA_CLANG_ARGS_aarch64-linux-android",
         "--target=aarch64-linux-android28 --sysroot=$ndk/toolchains/llvm/prebuilt/windows-x86_64/sysroot -isystem $ndk/toolchains/llvm/prebuilt/windows-x86_64/lib/clang/$clangVer/include",
         "Process"
      )
      $cleanPath = ($env:PATH -split ';' | Where-Object { $_ -notmatch 'mingw' }) -join ';'
      $buildBin = Join-Path (Split-Path $TargetDir -Parent) "bin"
      if (Test-Path $buildBin) {
         $env:PATH = "$buildBin;$cleanPath"
      } else {
         $env:PATH = $cleanPath
      }

      Write-Host "Building phoenix-loader (arm64-v8a, profile=$profileName)..."
      $cargoArgs = @("+stable-x86_64-pc-windows-gnu", "ndk", "-t", "arm64-v8a", "-P", "28", "--link-builtins", "build", "-p", "phoenix-loader")
      if ($Release) { $cargoArgs += "--release" } else { $cargoArgs += @("--profile", "dev-fast") }
      & cargo @cargoArgs
      if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

      if ($Release) {
         Copy-Item $soPath (Join-Path $RepoRoot "web\plugins\libphoenix-android-arm64.so") -Force
         Write-Host "Updated web/plugins/libphoenix-android-arm64.so"
      }
   }

   $env:ESBUILD = Find-Esbuild
   node web/tools/bundle-plugins.ts
   if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

   $loader = if (Test-Path $soPath) { $soPath } else { Join-Path $RepoRoot "web\plugins\libphoenix-android-arm64.so" }
   $plugins = (Get-Content (Join-Path $RepoRoot "web\plugins\index.json") -Raw | ConvertFrom-Json) |
      Where-Object { $_.name -ne "example" } |
      ForEach-Object { Resolve-Path (Join-Path $RepoRoot "web\plugins\$($_.name).*") | Where-Object { $_.Path -match '\.(js|wasm)$' } | ForEach-Object { "--plugin"; $_.Path } }

   $splits = @(
      (Join-Path $SplitDir "base.apk"),
      (Join-Path $SplitDir "config.arm64_v8a.apk"),
      (Join-Path $SplitDir "config.xxhdpi.apk"),
      (Join-Path $SplitDir "config.en.apk")
   ) | Where-Object { Test-Path $_ }
   & cargo +stable-x86_64-pc-windows-gnu run --release -p patcher -- --merge --out $OutApk `
      --loader $loader --lib "libshadowhook_nothing.so=$(Join-Path $RepoRoot "web\plugins\libshadowhook_nothing-arm64.so")" `
      @plugins @splits
   if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

   if (-not $NoInstall) {
      adb start-server | Out-Null
      adb install -r $OutApk
      if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
      if (-not $NoLaunch) {
         adb shell am force-stop com.discord
         adb shell monkey -p com.discord -c android.intent.category.LAUNCHER 1 | Out-Null
      }
   }
} finally {
   Pop-Location
}
