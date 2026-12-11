{
  lib,
  stdenv,
  nodejs_24,
  esbuild,
  binaryen,
  rustPlatform,
  symlinkJoin,
  fenix,
  pluginPack,
  version,
  # The site's other files, copied into web/plugins first so version.json lists them.
  natives ? null,
  # web/external.json's files under <host>/<path>, from release.nix.
  downloads ? null,
  # web/discord.json's mapped releases' desktop loaders, as scripts/old-loaders.sh unpacks them.
  loaders ? null,
}:

let
  toolchain =
    with fenix;
    combine [
      latest.cargo
      latest.rustc
      latest.rust-src
      targets.wasm32-unknown-unknown.latest.rust-std
    ];
  pluginDeps = rustPlatform.importCargoLock { lockFile = ../plugins/Cargo.lock; };
  stdDeps = rustPlatform.fetchCargoVendor {
    name = "plugin-rust-std-deps";
    src = fenix.latest.rust-src;
    cargoRoot = "lib/rustlib/src/rust/library";
    hash = "sha256-l2p6tJTG+SWjn8Aw5WA6jKKWT/FKIAVPW2+K1f4OU0g=";
  };
in
stdenv.mkDerivation {
  pname = "sunbird-plugins";
  inherit version;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../crates
      ../plugins
      ../wit
      ../web/plugins/platform-indicators
      ../web/tools/bundle-plugins.ts
      ../web/external.json
      ../web/discord.json
      ../crates/runtime/src/fetch.rs
    ];
  };

  strictDeps = true;
  nativeBuildInputs = [
    nodejs_24
    esbuild
    binaryen
    toolchain
    rustPlatform.cargoSetupHook
  ];
  # The plugin workspace rebuilds std, so Cargo uses both lockfiles' registry crates.
  cargoDeps = symlinkJoin {
    name = "cargo-vendor-dir";
    paths = [
      pluginDeps
      "${stdDeps}/source-registry-0"
    ];
  };
  cargoRoot = "plugins";
  CARGO_NET_OFFLINE = "true";
  PLUGIN_PACK = lib.getExe pluginPack;
  dontConfigure = true;
  # version.json lists the CRC-32 of every file as bundle-plugins.ts wrote it.
  dontFixup = true;
  # The sandbox has no network for web/external.json's downloads, so without them this package ships only
  # in-tree plugins.
  postPatch = lib.optionalString (downloads == null) ''
    echo '[]' > web/external.json
  '';
  DOWNLOADS = downloads;

  buildPhase = ''
    runHook preBuild
  ''
  + lib.optionalString (natives != null) ''
    cp -r --no-preserve=mode ${natives}/. web/plugins/
  ''
  + lib.optionalString (loaders != null) ''
    cp -r --no-preserve=mode ${loaders} web/loaders
  ''
  + ''
    node web/tools/bundle-plugins.ts
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out"
    cp -r web/plugins "$out/plugins"
    if [ -e web/version.json ]; then cp web/version.json web/discord.json "$out/"; fi
    runHook postInstall
  '';
}
