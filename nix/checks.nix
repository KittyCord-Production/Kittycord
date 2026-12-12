{
  pkgs,
  crane,
  fenix,
}:

let
  inherit (pkgs) lib;
  cargo = import ./cargo.nix { inherit pkgs crane fenix; };
  inherit (cargo)
    common
    craneNightly
    craneStable
    crtStatic
    ndk
    ;
  windows = cargo.windows "x86_64";

  hostDeps = craneNightly.buildDepsOnly (common // { cargoExtraArgs = "--locked --workspace"; });
  androidChecks = lib.mapAttrs' (
    abi:
    { target, clangTarget }:
    let
      args = common // ndk target clangTarget;
    in
    lib.nameValuePair "clippy-${abi}" (
      craneNightly.cargoClippy (
        args
        // {
          cargoArtifacts = craneNightly.buildDepsOnly (args // { doCheck = false; });
          cargoClippyExtraArgs = "-- -D warnings";
        }
      )
    )
  ) cargo.androidTargets;

  windowsTest =
    common
    // windows crtStatic
    // {
      CARGO_PROFILE = "dev-fast";
      CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER = "wine";
    };
  windowsTestDeps = craneStable.buildDepsOnly (windowsTest // { doCheck = false; });
  windowsClippy = common // windows [ ];

  sigscanArgs = common // {
    CARGO_PROFILE = "dev-fast";
    cargoExtraArgs = "--locked -p sigscan";
    doCheck = false;
  };
  sigscan = craneNightly.buildPackage (
    sigscanArgs // { cargoArtifacts = craneNightly.buildDepsOnly sigscanArgs; }
  );
  # The stand-in is built optimized because the runtime reads its handlers' success word out of
  # their code, which unoptimized code computes instead of storing.
  harnessArgs = common // {
    CARGO_PROFILE = "release";
    cargoExtraArgs = "--locked -p plugin-harness -p stand-in";
    doCheck = false;
  };
  harness = craneNightly.buildPackage (
    harnessArgs // { cargoArtifacts = craneNightly.buildDepsOnly harnessArgs; }
  );
  inherit (import ./packages.nix { inherit pkgs fenix; }) plugins;
  # Starts every in-tree plugin as `host` on each Discord build a locators check left the events of.
  pluginsOn =
    name: host: locators:
    pkgs.runCommand "sunbird-plugins-${name}" { } ''
      for events in ${locators}/*.events; do
        echo "Discord $(basename "$events" .events)"
        ${lib.getExe' harness "plugin-harness"} ${harness}/lib/libstand_in.so "$events" \
          ${plugins}/plugins ${host}
      done
      touch "$out"
    '';
  pins = lib.importJSON ../web/discord.json;
  package =
    name: pin:
    pkgs.fetchurl {
      name = "discord-${name}-${pin.version}.distro";
      inherit (pin) url sha256;
    };

  # Every locator against the two Discord builds a release is tested with on each desktop
  # platform, the pin and its `previous`.
  desktopLocators = lib.mapAttrs' (
    platform: pin:
    lib.nameValuePair "locators-${platform}" (
      pkgs.runCommand "sunbird-locators-${platform}"
        {
          src = lib.fileset.toSource {
            root = ../.;
            fileset = lib.fileset.unions [
              ../scripts/check-discord.sh
              ../web/discord.json
            ];
          };
          nativeBuildInputs = [
            pkgs.brotli
            pkgs.jq
            pkgs.python3
          ];
        }
        ''
          mkdir distro
          ${lib.concatMapStrings (pin: ''
            ln -s ${package platform pin} distro/${pin.sha256}.distro
          '') ([ pin ] ++ lib.optional (pin ? previous) pin.previous)}
          sh "$src/scripts/check-discord.sh" ${platform} ${lib.getExe' sigscan "sigscan"} distro "$out"
        ''
    )
  ) pins.distros;

  androidLocators =
    lib.mapAttrs'
      (
        abi: dir:
        let
          split = "config.${abi}";
        in
        lib.nameValuePair "locators-android-${abi}" (
          pkgs.runCommand "sunbird-locators-android-${abi}"
            {
              apk = pkgs.fetchurl {
                name = "discord-${toString pins.android.versionCode}-${split}.apk";
                url = "${pins.android.url}${split}";
                inherit (pins.android.splits.${split}) sha256;
              };
              nativeBuildInputs = [ pkgs.unzip ];
            }
            ''
              unzip -p "$apk" lib/${dir}/libapp.so > host.so || true
              [ -s host.so ] || unzip -p "$apk" lib/${dir}/liblibdiscord_wasm_host.so > host.so
              ${lib.getExe' sigscan "sigscan"} host.so check
              mkdir "$out"
              ${lib.getExe' sigscan "sigscan"} host.so events > "$out/${toString pins.android.versionCode}.events"
            ''
        )
      )
      {
        arm64_v8a = "arm64-v8a";
        armeabi_v7a = "armeabi-v7a";
      };
  # One Discord build's events per client, as the plugins' tests take them. `pick` takes each
  # platform's pin or the build before it.
  eventsOf =
    name: pick:
    pkgs.runCommand "sunbird-events-${name}" { } ''
      mkdir "$out"
      ${lib.concatStrings (
        lib.mapAttrsToList
          (
            host: platform:
            let
              pin = pick pins.distros.${platform};
            in
            lib.optionalString (pin != null) ''
              cp ${desktopLocators."locators-${platform}"}/${pin.version}.events "$out/${host}.events"
              cp ${desktopLocators."locators-${platform}"}/${pin.version}.commands "$out/${host}.commands"
            ''
          )
          {
            linux = "linux-x86_64";
            macos = "macos-aarch64";
            windows = "windows-x86_64";
          }
      )}
    '';
  pinned = pkgs.runCommand "sunbird-events-pinned" { } ''
    cp -r ${eventsOf "desktop" (pin: pin)} "$out"
    chmod +w "$out"
    cp ${androidLocators.locators-android-arm64_v8a}/*.events "$out/android.events"
  '';
  pluginChecks =
    lib.mapAttrs' (
      platform: locators:
      lib.nameValuePair "plugins-${platform}" (
        pluginsOn platform (lib.head (lib.splitString "-" platform)) locators
      )
    ) (lib.mapAttrs' (name: lib.nameValuePair (lib.removePrefix "locators-" name)) desktopLocators)
    // {
      plugins-android = pluginsOn "android" "android" androidLocators.locators-android-arm64_v8a;
    };
  loaderArgs = common // {
    CARGO_PROFILE = "release";
    cargoExtraArgs = "--locked -p phoenix-loader";
    doCheck = false;
  };
  loader = craneNightly.buildPackage (
    loaderArgs // { cargoArtifacts = craneNightly.buildDepsOnly loaderArgs; }
  );
in
androidChecks
// desktopLocators
// androidLocators
// pluginChecks
// lib.optionalAttrs pkgs.stdenv.hostPlatform.isx86_64 {
  live-linux-x86_64 = import ./live.nix {
    inherit
      pkgs
      harness
      loader
      plugins
      ;
    distro = package "linux-x86_64" pins.distros."linux-x86_64";
    inherit (pins.distros."linux-x86_64") version;
  };
}
// {
  # Each plugin's own tests, crates/plugin-harness/tests/plugins/<name>.rs, as every client on
  # its pinned build and on the build before it.
  plugin-tests = craneNightly.mkCargoDerivation (
    common
    // {
      pnameSuffix = "-plugin-tests";
      cargoArtifacts = hostDeps;
      SUNBIRD_STAND_IN = "${harness}/lib/libstand_in.so";
      SUNBIRD_PLUGINS = "${plugins}/plugins";
      buildPhaseCargoCommand = ''
        for events in ${pinned} ${eventsOf "previous" (pin: pin.previous or null)}; do
          SUNBIRD_EVENTS=$events cargoWithProfile test --locked -p plugin-harness --test plugins
        done
      '';
      doInstallCargoArtifacts = false;
      installPhaseCommand = ''touch "$out"'';
    }
  );

  clippy-host = craneNightly.cargoClippy (
    common
    // {
      cargoArtifacts = hostDeps;
      cargoExtraArgs = "--locked --workspace";
      cargoClippyExtraArgs = "--all-targets -- -D warnings";
    }
  );

  test = craneNightly.cargoTest (
    common
    // {
      cargoArtifacts = hostDeps;
      cargoExtraArgs = "--locked --workspace";
    }
  );

  plugins-tsc =
    pkgs.runCommand "sunbird-plugins-tsc"
      {
        src = lib.fileset.toSource {
          root = ../.;
          fileset = lib.fileset.unions [
            ../plugins
            ../crates/runtime/phoenix.d.ts
          ];
        };
        nativeBuildInputs = [ pkgs.typescript ];
      }
      ''
        tsc -p "$src/plugins/tsconfig.json"
        touch "$out"
      '';

  windows-clippy = craneStable.cargoClippy (
    windowsClippy
    // {
      cargoArtifacts = craneStable.buildDepsOnly (windowsClippy // { doCheck = false; });
      cargoClippyExtraArgs = "--all-targets -- -D warnings";
    }
  );

  windows-test = craneStable.cargoTest (
    windowsTest
    // {
      cargoArtifacts = windowsTestDeps;
      nativeBuildInputs = windowsTest.nativeBuildInputs ++ [ pkgs.wineWow64Packages.stable ];
      preBuild = ''
        export HOME="$TMPDIR" WINEPREFIX="$TMPDIR/wine" WINEDEBUG=-all
      '';
    }
  );

  windows-build = craneStable.buildPackage (
    windowsTest
    // {
      cargoArtifacts = windowsTestDeps;
      cargoExtraArgs = "--locked -p phoenix-loader -p phoenix-inject";
      doCheck = false;
    }
  );
}
