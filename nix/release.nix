# One update channel's site.tar.gz, and for stable the files its GitHub release carries beside it.
{
  pkgs,
  pkgsFor,
  crane,
  fenix,
  # The commit's `lastModified`, `lastModifiedDate` and `rev`.
  commit,
  prerelease,
  # Leaves out the Apple loaders, which need the Mac builders' Xcode.
  local ? false,
}:

let
  inherit (pkgs) lib;
  cargo = import ./cargo.nix {
    inherit pkgs crane;
    fenix = fenix.x86_64-linux;
  };
  apple = import ./apple.nix {
    pkgs = pkgsFor.aarch64-darwin;
    fenix = fenix.aarch64-darwin;
    inherit crane;
  };
  members = import ./members.nix { inherit lib; };
  packages = import ./packages.nix {
    inherit pkgs;
    fenix = fenix.x86_64-linux;
  };

  # What crates/runtime/build.rs reads from git, which Nix sources lack.
  date = commit.lastModifiedDate;
  part = start: length: builtins.substring start length date;
  stamp = {
    SUNBIRD_VERSION = "${part 0 4}.${part 4 2}.${part 6 2}.${part 8 4}-${
      builtins.substring 0 9 commit.rev
    }";
  }
  // lib.optionalAttrs prerelease { SUNBIRD_PRERELEASE = toString commit.lastModified; };

  release =
    craneLib: args: install:
    let
      releaseArgs = args // {
        CARGO_PROFILE = "release";
        doCheck = false;
      };
    in
    craneLib.mkCargoDerivation (
      releaseArgs
      // stamp
      // {
        cargoArtifacts = craneLib.buildDepsOnly releaseArgs;
        buildPhaseCargoCommand = args.buildPhaseCargoCommand or "cargoWithProfile build $cargoExtraArgs";
        doInstallCargoArtifacts = false;
        installPhaseCommand = install;
        # Users' systems load these, never the store, so they keep the bytes the linker wrote.
        dontFixup = true;
      }
    );

  android = lib.mapAttrs' (
    abi:
    { target, clangTarget }:
    let
      env = lib.toUpper (builtins.replaceStrings [ "-" ] [ "_" ] target);
      dir = "target/${target}/release";
    in
    lib.nameValuePair "android-${abi}" (
      release cargo.craneNightly
        (
          cargo.common
          // cargo.ndk target clangTarget
          // {
            pname = "sunbird-android-${abi}";
            cargoExtraArgs = "--locked --target ${target} -p phoenix-loader";
            # `cargo ndk --link-builtins`.
            preConfigure = ''
              export CARGO_TARGET_${env}_RUSTFLAGS="-C link-arg=$(${cargo.ndkBin}/${clangTarget}28-clang --rtlib=compiler-rt -print-libgcc-file-name)"
            '';
          }
        )
        ''
          install -Dm644 ${dir}/libphoenix.so $out/libphoenix-android-${abi}.so
          install -Dm644 ${dir}/libshadowhook_nothing.so $out/libshadowhook_nothing-${abi}.so
        ''
    )
  ) cargo.androidTargets;

  windows =
    arch:
    let
      dir = "target/${arch}-pc-windows-msvc/release";
    in
    release cargo.craneStable
      (
        cargo.common
        // cargo.windows arch cargo.crtStatic
        // {
          pname = "sunbird-windows-${arch}";
          cargoExtraArgs = "--locked ${members.flags cargo.windowsApps}";
        }
      )
      ''
        install -Dm644 ${dir}/phoenix.dll $out/phoenix-windows-${arch}.dll
        install -Dm755 ${dir}/phoenix-inject.exe $out/sunbird-windows-${arch}.exe
      '';

  # Linked against glibc 2.35, Ubuntu 22.04's, so the loader starts anywhere Discord's AppImage does.
  linux =
    arch:
    let
      craneLib = (crane.mkLib pkgs).overrideToolchain (
        with fenix.x86_64-linux;
        combine (
          [
            stable.cargo
            stable.rustc
          ]
          ++ lib.optional (arch != "x86_64") targets."${arch}-unknown-linux-gnu".stable.rust-std
        )
      );
      target = "${arch}-unknown-linux-gnu.2.35";
      # sunhook-sys compiles with `clang` by name, and nixpkgs' clang declares the store's newer
      # glibc, whose symbols (`__isoc23_sscanf`) 2.35 lacks, so the target's C goes to zig.
      clang = pkgs.writeShellScriptBin "clang" ''
        case " $* " in
          *" --target=${arch}-unknown-linux-gnu "*) ;;
          *) exec ${lib.getExe pkgs.llvmPackages.clang} "$@" ;;
        esac
        args=()
        for arg; do
          case $arg in
            --target=*) ;;
            *) args+=("$arg") ;;
          esac
        done
        exec ${lib.getExe pkgs.zig} cc -target ${arch}-linux-gnu.2.35 "''${args[@]}"
      '';
    in
    release craneLib
      {
        inherit (cargo.common) src version;
        cargoVendorDir = cargo.vendor craneLib;
        pname = "sunbird-linux-${arch}";
        strictDeps = true;
        # sunhook-sys compiles with `clang` by name, and zig links.
        nativeBuildInputs = [
          pkgs.cargo-zigbuild
          pkgs.zig
          clang
        ];
        cargoExtraArgs = "--locked --target ${target} -p phoenix-loader";
        # cargo rejects zigbuild's glibc suffix.
        cargoCheckCommand = "true";
        cargoBuildCommand = "cargo zigbuild --profile release";
        buildPhaseCargoCommand = "cargo zigbuild --profile release $cargoExtraArgs";
        preConfigure = ''
          export HOME="$TMPDIR" ZIG_GLOBAL_CACHE_DIR="$TMPDIR/zig" ZIG_LOCAL_CACHE_DIR="$TMPDIR/zig-local"
        '';
      }
      ''
        install -Dm644 target/${arch}-unknown-linux-gnu/release/libphoenix.so $out/libphoenix-linux-${arch}.so
      '';

  appleLoader =
    target:
    apple.loader target {
      name = "site-${target}";
      inherit stamp;
      sign = true;
    };

  parts =
    android
    // {
      windows-x86_64 = windows "x86_64";
      windows-aarch64 = windows "aarch64";
      linux-x86_64 = linux "x86_64";
      linux-aarch64 = linux "aarch64";
    }
    // lib.optionalAttrs (!local) {
      macos-arm64 = appleLoader "macos-arm64";
      macos-x86_64 = appleLoader "macos-x86_64";
      ios = appleLoader "ios";
    };

  # Loaders up to 0.6.0 fetch these names, and get 0.5.1's stepping stone to the current loader.
  steppingStone =
    abi: hash:
    pkgs.fetchurl {
      url = "https://github.com/sunbird-tools/sunbird/releases/download/v0.5.1/libphoenix-${abi}.so";
      inherit hash;
    };

  committed = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../scripts/sunbird-linux.sh
      ../scripts/sunbird-macos.sh
      ../scripts/install-discord.sh
      (lib.fileset.fileFilter (file: lib.hasPrefix "frida-" file.name) ../web/plugins)
    ];
  };

  natives = pkgs.runCommand "sunbird-site-natives" { } ''
    mkdir $out
    cp ${committed}/scripts/* ${committed}/web/plugins/frida-* $out/
    ${lib.concatMapStrings (part: "cp ${part}/* $out/\n") (
      lib.attrValues (lib.filterAttrs (name: _: !lib.hasPrefix "macos" name && name != "ios") parts)
    )}
    ${lib.optionalString (!local) ''
      cp ${parts.macos-arm64}/lib/libphoenix.dylib $out/libphoenix-macos-arm64.dylib
      cp ${parts.macos-x86_64}/lib/libphoenix.dylib $out/libphoenix-macos-x86_64.dylib
      cp ${parts.ios}/lib/libphoenix.dylib $out/libphoenix-ios.dylib
    ''}
    cp ${steppingStone "arm64" "sha256-TxA8qdo2Pi9UBBC5XmIkVXLMLfEqH4GBrVcTxf/c8Ck="} $out/libphoenix-arm64.so
    cp ${steppingStone "armv7" "sha256-zF87o8oHdmEAGUA32FpBUT0opbu7eVZHQxnFOYh6fZg="} $out/libphoenix-armv7.so
    ${lib.optionalString prerelease ''
      # The Windows launcher updates itself only from the latest release, which is always stable.
      rm $out/sunbird-windows-*.exe
    ''}
  '';

  # web/discord.json's `loaders`, unpacked like scripts/old-loaders.sh does from each release's
  # site.tar.gz, whose sha256 the map pins.
  loaders =
    let
      releases = lib.groupBy (entry: entry.release) (
        lib.attrValues ((lib.importJSON ../web/discord.json).loaders or { })
      );
      unpack =
        release: entries:
        let
          archive = pkgs.fetchurl {
            url = "https://github.com/sunbird-tools/sunbird/releases/download/${release}/site.tar.gz";
            inherit (lib.head entries) sha256;
          };
        in
        assert lib.assertMsg (lib.all (
          entry: entry.sha256 == (lib.head entries).sha256
        ) entries) "web/discord.json maps ${release} with more than one sha256";
        ''
          mkdir -p work/${release} $out/${release}
          tar xzf ${archive} -C work/${release} --wildcards version.json \
            'plugins/libphoenix-linux-*.so' 'plugins/libphoenix-macos-*.dylib' 'plugins/phoenix-windows-*.dll'
          cp work/${release}/plugins/* work/${release}/version.json $out/${release}/
        '';
    in
    pkgs.runCommand "sunbird-old-loaders" { } (
      "mkdir $out\n" + lib.concatStrings (lib.mapAttrsToList unpack releases)
    );

  site = packages.plugins.override { inherit natives loaders; };
in
pkgs.runCommand "sunbird-site${lib.optionalString prerelease "-prerelease"}"
  {
    nativeBuildInputs = [ pkgs.gnutar ];
    passthru = {
      inherit
        parts
        natives
        loaders
        site
        ;
    };
  }
  ''
    mkdir -p web $out
    cp -r --no-preserve=mode ${site}/. web/
    cp -r --no-preserve=mode ${packages.patcher-web}/pkg web/pkg
    ${lib.optionalString (!prerelease) ''
      # Google Safe Browsing flagged the whole site for serving the unsigned launchers, so they ship as
      # release assets, with the Linux loaders, whose release URLs never change bytes for Nix fetches.
      mkdir $out/assets
      mv web/plugins/sunbird-windows-*.exe $out/assets/
      cp web/plugins/libphoenix-linux-*.so $out/assets/
    ''}
    tar --sort=name --mtime=@${toString commit.lastModified} --owner=0 --group=0 --numeric-owner \
      -cf - -C web pkg plugins version.json discord.json | gzip -9n > $out/site.tar.gz
  ''
