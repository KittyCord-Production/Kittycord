{
  pkgs,
  craneNightly,
  harness,
  plugins,
  scenarioArgs,
  pins,
  standIn,
  desktopBuilds,
  androidLocators,
}:

let
  inherit (pkgs) lib;
  android = androidLocators.locators-android-arm64_v8a;

  # Starts every in-tree plugin as `host` on each Discord build a locators check left the events of.
  pluginsOn =
    name: host: locators:
    pkgs.runCommand "sunbird-plugins-${name}" { } ''
      for events in ${locators}/*.events; do
        echo "Discord $(basename "$events" .events)"
        ${lib.getExe' harness "plugin-harness"} ${standIn}/lib/libstand_in.so "$events" \
          ${plugins}/plugins ${host}
      done
      touch "$out"
    '';

  pluginChecks = lib.mapAttrs' (
    platform: builds:
    let
      host = lib.head (lib.splitString "-" platform);
      checks = lib.mapAttrsToList (version: pluginsOn "${platform}-${version}" host) builds;
    in
    lib.nameValuePair "plugins-${platform}" (
      pkgs.runCommand "sunbird-plugins-${platform}" { inherit checks; } ''
        touch "$out"
      ''
    )
  ) desktopBuilds;

  # The harness runs each scenario in a separate process per client, so a pin change only
  # needs the results for that client and Discord build.
  runScenarios =
    host: version: build:
    pkgs.runCommand "sunbird-plugin-tests-${host}-${version}"
      {
        SUNBIRD_STAND_IN = "${standIn}/lib/libstand_in.so";
        SUNBIRD_PLUGINS = "${plugins}/plugins";
      }
      ''
        mkdir events
        ln -s ${build}/${version}.events events/${host}.events
        SUNBIRD_EVENTS="$PWD/events" ${lib.getExe' scenarios "plugins"}
        touch "$out"
      '';

  scenarioChecks = [
    (runScenarios "android" (toString pins.android.versionCode) android)
  ]
  ++ lib.mapAttrsToList (runScenarios "linux") desktopBuilds.linux-x86_64
  ++ lib.mapAttrsToList (runScenarios "macos") desktopBuilds.macos-aarch64
  ++ lib.mapAttrsToList (runScenarios "windows") desktopBuilds.windows-x86_64;

  scenarios = craneNightly.mkCargoDerivation (
    scenarioArgs
    // {
      pnameSuffix = "-plugin-scenarios";
      buildPhaseCargoCommand = ''
        cargoWithProfile test --locked -p plugin-harness --test plugins --no-run \
          --config 'profile.dev-fast.debug-assertions=true' \
          --config 'profile.dev-fast.overflow-checks=true' \
          --config 'profile.dev-fast.package."*".debug-assertions=false' \
          --config 'profile.dev-fast.package."*".overflow-checks=false' \
          --message-format=json-render-diagnostics > artifacts.jsonl
      '';
      doInstallCargoArtifacts = false;
      installPhaseCommand = ''
        executable=$(${lib.getExe pkgs.nushell} -c '
          open --raw artifacts.jsonl | from json --objects
            | where reason == "compiler-artifact" and target.kind == ["test"] and target.name == "plugins"
            | get 0.executable
        ')
        install -Dm755 "$executable" "$out/bin/plugins"
      '';
    }
  );
in
pluginChecks
// {
  plugins-android = pluginsOn "android" "android" android;

  # Each plugin's own tests, crates/plugin-harness/tests/plugins/<name>.rs, as every client on
  # its pinned build and on the build before it.
  plugin-tests = pkgs.runCommand "sunbird-plugin-tests" { checks = scenarioChecks; } ''
    touch "$out"
  '';

  plugins-tsc =
    pkgs.runCommand "sunbird-plugins-tsc"
      {
        src = lib.fileset.toSource {
          root = ../.;
          fileset = lib.fileset.unions [
            (lib.fileset.fileFilter (
              file: file.hasExt "ts" || file.hasExt "tsx" || file.name == "tsconfig.json"
            ) ../plugins)
            ../crates/runtime/phoenix.d.ts
          ];
        };
        nativeBuildInputs = [ pkgs.typescript ];
      }
      ''
        tsc -p "$src/plugins/tsconfig.json"
        touch "$out"
      '';
}
