{
  pkgs,
  fenix,
  crane,
}:

let
  inherit (pkgs) lib;

  # The Mac builders hold this Xcode in their store (dotfiles' modules/darwin/xcode.nix, same
  # hash) and advertise the "xcode" system feature. Dropping the string context keeps Xcode out of
  # the checks' inputs, so CI never copies its 9 GB into the cache.
  xcode = builtins.unsafeDiscardStringContext "${pkgs.requireFile {
    name = "Xcode.app";
    hashMode = "recursive";
    hash = "sha256-UBDey19uBljjRw84bY4rzxetFEkHiXLEj39Q578jYL8=";
    message = "Add Xcode to the store with: nix store add --name Xcode.app ./Xcode.app";
  }}";
  developerDir = "${xcode}/Contents/Developer";
  xcodeToolchain = "${developerDir}/Toolchains/XcodeDefault.xctoolchain";

  toolchain =
    with fenix;
    combine [
      stable.cargo
      stable.clippy
      stable.rustc
      targets.aarch64-apple-ios.stable.rust-std
      targets.aarch64-apple-ios-sim.stable.rust-std
      targets.x86_64-apple-darwin.stable.rust-std
    ];

  craneLib = ((crane.mkLib pkgs).overrideToolchain (_: toolchain)).overrideScope (
    _: _: {
      # The default darwin stdenv points SDKROOT and DEVELOPER_DIR at nixpkgs' SDK, which has no
      # iOS platform.
      stdenvSelector = p: p.stdenvNoCC;
    }
  );

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
      ../wit
    ];
  };

  cargoVendorDir = craneLib.vendorCargoDeps {
    inherit src;
    # sunhook-sys's build script reads the C sources two directories above its manifest, which
    # vendoring leaves behind, so they move into the crate.
    overrideVendorGitCheckout =
      _: drv:
      drv.overrideAttrs (old: {
        postInstall = (old.postInstall or "") + ''
          if [ -d "$out/sunhook-sys-0.1.0" ]; then
            cp -r shadowhook "$out/sunhook-sys-0.1.0/shadowhook"
            substituteInPlace "$out/sunhook-sys-0.1.0/build.rs" \
              --replace-fail '"../../shadowhook/' '"shadowhook/'
          fi
        '';
      });
  };

  common = {
    inherit src cargoVendorDir;
    pname = "phoenix-apple";
    version = (lib.importTOML ../Cargo.toml).workspace.package.version;
    strictDeps = true;
    requiredSystemFeatures = [ "xcode" ];
    # /usr/bin's cc, ld and xcrun are shims that follow DEVELOPER_DIR into the store's Xcode and
    # pick each target's SDK, which Xcode's own clang leaves to the caller.
    __noChroot = true;
    preConfigure = ''
      export DEVELOPER_DIR=${developerDir}
      export LIBCLANG_PATH=${xcodeToolchain}/usr/lib
      unset SDKROOT
      mkdir -p "$NIX_BUILD_TOP/xcode-bin"
      for tool in ar c++ cc clang clang++ codesign ld lipo ranlib strip xcrun; do
        ln -sf "/usr/bin/$tool" "$NIX_BUILD_TOP/xcode-bin/$tool"
      done
      export PATH="$NIX_BUILD_TOP/xcode-bin:$PATH"
    '';
  };

  check =
    {
      name,
      profile,
      cargoExtraArgs,
      buildPhaseCargoCommand,
      env ? { },
      tests ? false,
      # The library under target/ to keep, for device tests and the site.
      loader ? null,
      # Exported for the final crates only, so a new version reuses the cached dependencies.
      stamp ? { },
      # Ad-hoc signs the loader. The linker's signature loads, but AMFI logs a complaint about it.
      sign ? false,
    }:
    let
      # stdenv exports its own MACOSX_DEPLOYMENT_TARGET, so these go in after its setup.
      args = common // {
        inherit cargoExtraArgs;
        CARGO_PROFILE = profile;
        # Builds the dependencies' test targets too, so `cargo test` finds them cached.
        doCheck = tests;
        preConfigure =
          common.preConfigure
          + lib.concatStrings (lib.mapAttrsToList (name: value: "export ${name}=${value}\n") env);
      };
    in
    craneLib.mkCargoDerivation (
      args
      // {
        pname = "phoenix-${name}";
        # Clippy's dependency builds don't match `cargo check`'s, so the cached deps come from it.
        cargoArtifacts = craneLib.buildDepsOnly (
          args // { cargoCheckCommand = "cargoWithProfile clippy"; }
        );
        preConfigure =
          args.preConfigure
          + lib.concatStrings (lib.mapAttrsToList (name: value: "export ${name}=${value}\n") stamp);
        inherit buildPhaseCargoCommand;
        doInstallCargoArtifacts = false;
        installPhaseCommand =
          if loader == null then
            "mkdir -p $out"
          else
            ''
              install -Dm644 target/${loader} $out/lib/${baseNameOf loader}
            ''
            + lib.optionalString sign "codesign --force --sign - $out/lib/${baseNameOf loader}";
      }
    );
in
{
  inherit check;
  macosCrates = "-p phoenix-hook -p phoenix-sigs -p phoenix-runtime -p phoenix-runtime-desktop -p phoenix-ui-desktop -p phoenix-loader";
}
