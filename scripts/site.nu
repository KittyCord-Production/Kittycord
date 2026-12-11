# Builds what the site serves but does not commit, inside `nix develop`: the
# loader for arm64 and armv7 Android and the libshadowhook_nothing.so it needs, into
# `web/plugins` under the names sunbird-tools/site fetches, and the patcher as
# wasm into `web/pkg`. `--only arm64|armv7|wasm` builds one of them, which CI
# runs as parallel jobs.

const API = 28

def main [web: path, --only: string] {
   if $only not-in [null arm64 armv7 wasm] {
      error make {msg: $"--only takes arm64, armv7 or wasm, not ($only)"}
   }
   let root = $env.FILE_PWD | path dirname
   let sysroot = $"($env.ANDROID_NDK_ROOT)/toolchains/llvm/prebuilt/linux-x86_64/sysroot"
   cd $root

   let plugins = $web | path join plugins
   mkdir $plugins
   let abis = [
      {android: arm64-v8a, rust: aarch64-linux-android, name: arm64}
      {android: armeabi-v7a, rust: armv7-linux-androideabi, name: armv7}
   ]
   for abi in ($abis | where {|abi| $only == null or $only == $abi.name }) {
      # sunhook-sys's build script copies libshadowhook_nothing.so next to the loader, but CI's
      # cache restores neither that copy nor its build output, and a cached build script never
      # runs again, so make it run.
      ^cargo clean --release --target $abi.rust -p sunhook-sys
      with-env {$"BINDGEN_EXTRA_CLANG_ARGS_($abi.rust)": $"--target=($abi.rust)($API) --sysroot=($sysroot)"} {
         ^cargo ndk -t $abi.android -P $API --link-builtins build --release -p phoenix-loader
      }
      let release = $root | path join target $abi.rust release
      let probe = $release | path join libshadowhook_nothing.so
      cp ($release | path join libphoenix.so) ($plugins | path join $"libphoenix-android-($abi.name).so")
      cp $probe ($plugins | path join $"libshadowhook_nothing-($abi.name).so")
   }

   if $only == null or $only == "wasm" {
      ^cargo build --profile wasm -p patcher-web --target wasm32-unknown-unknown
      let wasm = $root | path join target wasm32-unknown-unknown wasm patcher_web.wasm
      ^wasm-bindgen --target web --out-dir ($web | path join pkg) $wasm
   }
}
