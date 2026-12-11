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
          sh "$src/scripts/check-discord.sh" ${platform} ${lib.getExe' sigscan "sigscan"} distro
          touch "$out"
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
              touch "$out"
            ''
        )
      )
      {
        arm64_v8a = "arm64-v8a";
        armeabi_v7a = "armeabi-v7a";
      };
in
androidChecks
// desktopLocators
// androidLocators
// {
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
