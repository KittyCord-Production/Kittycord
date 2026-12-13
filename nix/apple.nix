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

  cargoVendorDir = craneLib.vendorCargoDeps { inherit src; };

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

  members = import ./members.nix { inherit lib; };
  check =
    {
      name,
      roots ? [ "phoenix-loader" ],
      os,
      profile,
      cargoExtraArgs,
      buildPhaseCargoCommand,
      env ? { },
      tests ? false,
      # The library under target/ to keep, for device tests and the site.
      loader ? null,
      # The program under target/ to keep.
      bin ? null,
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
      # Clippy's dependency builds don't match `cargo check`'s, so the cached deps come from it.
      // members.cached craneLib (args // { cargoCheckCommand = "cargoWithProfile clippy"; }) {
        inherit roots os;
        config = false;
      }
      // {
        pname = "phoenix-${name}";
        preConfigure =
          args.preConfigure
          + lib.concatStrings (lib.mapAttrsToList (name: value: "export ${name}=${value}\n") stamp);
        inherit buildPhaseCargoCommand;
        doInstallCargoArtifacts = false;
        installPhaseCommand =
          "mkdir -p $out\n"
          + lib.optionalString (bin != null) "install -Dm755 target/${bin} $out/bin/${baseNameOf bin}\n"
          + lib.optionalString (loader != null) "install -Dm644 target/${loader} $out/lib/${baseNameOf loader}\n"
          + lib.optionalString sign "codesign --force --sign - $out/lib/${baseNameOf loader}";
      }
    );

  loaderTargets = {
    ios = {
      os = "ios";
      triple = "aarch64-apple-ios";
      env.IPHONEOS_DEPLOYMENT_TARGET = "16.0";
    };
    simulator = {
      os = "ios";
      triple = "aarch64-apple-ios-sim";
      env.IPHONEOS_DEPLOYMENT_TARGET = "18.0";
    };
    macos-arm64 = macos "aarch64";
    macos-x86_64 = macos "x86_64";
  };
  macos = arch: {
    os = "macos";
    triple = "${arch}-apple-darwin";
    env.MACOSX_DEPLOYMENT_TARGET = "13.0";
  };
in
{
  inherit check;
  loader =
    target:
    {
      name,
      profile ? "release",
      clippy ? false,
      stamp ? { },
      sign ? false,
    }:
    let
      inherit (loaderTargets.${target}) os triple env;
    in
    check {
      inherit
        name
        profile
        os
        env
        stamp
        sign
        ;
      cargoExtraArgs = "--locked --target ${triple} -p phoenix-loader";
      loader = "${triple}/${profile}/libphoenix.dylib";
      buildPhaseCargoCommand =
        lib.optionalString clippy "cargoWithProfile clippy $cargoExtraArgs\n"
        + "cargoWithProfile build $cargoExtraArgs";
    };
}
