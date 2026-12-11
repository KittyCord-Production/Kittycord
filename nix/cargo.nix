{
  pkgs,
  crane,
  fenix,
}:

let
  inherit (pkgs) lib;
  android = import ./android.nix { inherit pkgs; };
  sunhook = import ./sunhook.nix { inherit lib; };
  inherit ((lib.importTOML ../Cargo.toml).workspace.package) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../.cargo
      ../Cargo.toml
      ../Cargo.lock
      ../crates
      ../wit
    ];
  };

  nightlyToolchain =
    with fenix;
    combine [
      latest.cargo
      latest.clippy
      latest.rustc
      latest.rust-src
      targets.aarch64-linux-android.latest.rust-std
      targets.armv7-linux-androideabi.latest.rust-std
    ];
  stableToolchain =
    with fenix;
    combine [
      stable.cargo
      stable.clippy
      stable.rustc
      targets.x86_64-pc-windows-msvc.stable.rust-std
      targets.aarch64-pc-windows-msvc.stable.rust-std
    ];
  craneNightly = (crane.mkLib pkgs).overrideToolchain nightlyToolchain;
  craneStable = (crane.mkLib pkgs).overrideToolchain stableToolchain;

  vendor =
    craneLib:
    craneLib.vendorCargoDeps {
      inherit src;
      overrideVendorGitCheckout =
        _: drv:
        drv.overrideAttrs {
          postPatch = ''
            substituteInPlace rust/sunhook-sys/build.rs \
              --replace-fail '"../../shadowhook/src/main/cpp"' '"${sunhook}/shadowhook/src/main/cpp"'
          '';
        };
    };

  # bindgen asks `clang` for its include paths, and Nix's wrapped clang answers with the host's
  # glibc, so cross builds point it at an unwrapped clang.
  crossBindgen = clang: {
    LIBCLANG_PATH = "${lib.getLib pkgs.llvmPackages.libclang}/lib";
    CLANG_PATH = clang;
  };

  ndkBin = "${android.ndkRoot}/toolchains/llvm/prebuilt/linux-x86_64/bin";
  ndkSysroot = "${android.ndkRoot}/toolchains/llvm/prebuilt/linux-x86_64/sysroot";

  # Microsoft's CRT and Windows SDK, as cargo-xwin downloads them.
  msvc =
    arch: hash:
    pkgs.stdenvNoCC.mkDerivation {
      name = "msvc-crt-sdk" + lib.optionalString (arch != "x86_64") "-${arch}";
      nativeBuildInputs = [
        pkgs.xwin
        pkgs.cacert
      ];
      dontUnpack = true;
      buildPhase = ''
        xwin --accept-license --cache-dir "$TMPDIR/xwin" --arch ${arch} \
          --manifest-version 17 --sdk-version 10.0.26100 --crt-version 14.44.17.14 \
          splat --output "$TMPDIR/splat"
        cp -a "$TMPDIR/splat" "$out"
      '';
      dontInstall = true;
      outputHashMode = "recursive";
      outputHash = hash;
      meta.license = lib.licenses.unfree;
    };
  msvcs = {
    x86_64 = msvc "x86_64" "sha256-4ZY5Fxo3LG44GIVPMKyEPg1UR1QDVrZXdq+TQgOrbe0=";
    aarch64 = msvc "aarch64" "sha256-0YWdIOGL6phwjVfg7ppnWtaohD3RtI9H4E3fXuW7FYI=";
  };
in
{
  inherit
    android
    ndkBin
    src
    version
    craneNightly
    craneStable
    crossBindgen
    vendor
    ;

  common = {
    inherit src version;
    cargoVendorDir = vendor craneNightly;
    pname = "sunbird";
    strictDeps = true;
    CARGO_PROFILE = "dev";
    nativeBuildInputs = [
      pkgs.llvmPackages.clang
      pkgs.rustPlatform.bindgenHook
    ];
  };

  androidTargets = {
    arm64 = {
      target = "aarch64-linux-android";
      clangTarget = "aarch64-linux-android";
    };
    armv7 = {
      target = "armv7-linux-androideabi";
      clangTarget = "armv7a-linux-androideabi";
    };
  };

  # What `cargo ndk -t <abi> -P 28` exports. Clippy never reaches its link step.
  ndk =
    target: clangTarget:
    let
      env = builtins.replaceStrings [ "-" ] [ "_" ] target;
      cc = "${ndkBin}/${clangTarget}28-clang";
    in
    crossBindgen "${ndkBin}/clang"
    // {
      nativeBuildInputs = [ ];
      cargoExtraArgs = "--locked --workspace --exclude sigscan --target ${target}";
      "CC_${env}" = cc;
      "CXX_${env}" = "${cc}++";
      "AR_${env}" = "${ndkBin}/llvm-ar";
      "CARGO_TARGET_${lib.toUpper env}_LINKER" = cc;
      "BINDGEN_EXTRA_CLANG_ARGS_${env}" = "--target=${clangTarget}28 --sysroot=${ndkSysroot}";
    };

  windows =
    arch: rustflags:
    let
      target = "${arch}-pc-windows-msvc";
      env = builtins.replaceStrings [ "-" ] [ "_" ] target;
      sdk = msvcs.${arch};
      includes = map (dir: "${sdk}/${dir}") [
        "crt/include"
        "sdk/include/ucrt"
        "sdk/include/um"
        "sdk/include/shared"
      ];
    in
    crossBindgen "${pkgs.llvmPackages.clang-unwrapped}/bin/clang"
    // {
      nativeBuildInputs = [
        pkgs.llvmPackages.clang-unwrapped
        pkgs.llvmPackages.bintools-unwrapped
      ];
      cargoExtraArgs =
        "--locked "
        + lib.concatMapStringsSep " " (crate: "-p ${crate}") [
          "phoenix-hook"
          "phoenix-sigs"
          "phoenix-runtime"
          "phoenix-runtime-desktop"
          "phoenix-ui-desktop"
          "phoenix-loader"
          "phoenix-inject"
          "phoenix-wire"
          "phoenix-ui-mobile"
          "phoenix-themes"
        ];
      CARGO_BUILD_TARGET = target;
      "CARGO_TARGET_${lib.toUpper env}_LINKER" = "lld-link";
      "CARGO_TARGET_${lib.toUpper env}_RUSTFLAGS" = toString (
        rustflags
        ++ map (dir: "-Lnative=${sdk}/${dir}/${arch}") [
          "crt/lib"
          "sdk/lib/um"
          "sdk/lib/ucrt"
        ]
      );
      "CC_${env}" = "clang-cl";
      "CXX_${env}" = "clang-cl";
      "AR_${env}" = "llvm-lib";
      "CFLAGS_${env}" = toString (
        [ "-Wno-unused-command-line-argument" ] ++ map (dir: "/imsvc${dir}") includes
      );
      "CXXFLAGS_${env}" = toString (map (dir: "/imsvc${dir}") includes);
      "BINDGEN_EXTRA_CLANG_ARGS_${env}" = toString (
        [
          "--target=${target}"
          "-fms-compatibility"
        ]
        ++ map (dir: "-isystem${dir}") includes
      );
    };

  crtStatic = [
    "-C"
    "target-feature=+crt-static"
  ];
}
