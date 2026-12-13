{
  description = "phoenix, a plugin framework for Discord's Rust mobile client";

  inputs = {
    nixpkgs.url = "https://channels.nixos.org/nixpkgs-unstable/nixexprs.tar.zst";
    fenix = {
      url = "github:nix-community/fenix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      fenix,
      crane,
      ...
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      packages =
        nixpkgs.lib.recursiveUpdate
          (forAllSystems (
            system:
            import ./nix/packages.nix {
              pkgs = nixpkgs.legacyPackages.${system};
              fenix = fenix.packages.${system};
            }
          ))
          {
            x86_64-linux = nixpkgs.lib.genAttrs [ "site" "site-prerelease" "site-local" ] (
              name:
              let
                pkgsFor = forAllSystems (
                  system:
                  import nixpkgs {
                    inherit system;
                    config = {
                      allowUnfree = true;
                      android_sdk.accept_license = true;
                    };
                  }
                );
              in
              import ./nix/release.nix {
                pkgs = pkgsFor.x86_64-linux;
                inherit pkgsFor crane;
                fenix = fenix.packages;
                commit = {
                  inherit (self) lastModified lastModifiedDate;
                  rev = self.rev or self.dirtyRev;
                };
                prerelease = name == "site-prerelease";
                local = name == "site-local";
              }
            );
          };

      devShells = forAllSystems (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            config = {
              allowUnfree = true;
              android_sdk.accept_license = true;
            };
          };
          android = import ./nix/android.nix { inherit pkgs; };
          toolchain =
            with fenix.packages.${system};
            combine [
              latest.cargo
              latest.clippy
              latest.rust-src
              latest.rustc
              latest.rustfmt
              targets.aarch64-linux-android.latest.rust-std
              targets.armv7-linux-androideabi.latest.rust-std
              targets.x86_64-linux-android.latest.rust-std
              targets.wasm32-unknown-unknown.latest.rust-std
            ];
        in
        {
          default = pkgs.mkShell {
            packages = [
              toolchain
              android.sdk
              pkgs.binaryen
              pkgs.cargo-ndk
              pkgs.esbuild
              pkgs.jdk_headless
              pkgs.llvmPackages.clang
              pkgs.nushell
              pkgs.rust-analyzer
              pkgs.typescript
              pkgs.wasm-bindgen-cli
            ];

            ANDROID_SDK_ROOT = android.sdkRoot;
            ANDROID_NDK_ROOT = android.ndkRoot;
            ANDROID_NDK_HOME = android.ndkRoot;
            LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
          };
        }
      );

      # Circus builds these on every patch set.
      checks.x86_64-linux = import ./nix/checks.nix {
        pkgs = import nixpkgs {
          system = "x86_64-linux";
          config = {
            allowUnfree = true;
            android_sdk.accept_license = true;
          };
        };
        crane = crane;
        fenix = fenix.packages.x86_64-linux;
      };

      checks.aarch64-linux = {
        inherit
          (import ./nix/checks.nix {
            pkgs = nixpkgs.legacyPackages.aarch64-linux;
            inherit crane;
            fenix = fenix.packages.aarch64-linux;
          })
          clippy-host
          test
          ;
      };

      checks.aarch64-darwin = import ./nix/darwin-checks.nix {
        pkgs = import nixpkgs {
          system = "aarch64-darwin";
          config.allowUnfreePredicate = pkg: nixpkgs.lib.getName pkg == "Xcode.app";
        };
        fenix = fenix.packages.aarch64-darwin;
        inherit crane;
        inherit
          (import ./nix/packages.nix {
            pkgs = nixpkgs.legacyPackages.x86_64-linux;
            fenix = fenix.packages.x86_64-linux;
          })
          plugins
          ;
      };

      # Circus's jobsets on GitHub: main tags each new workspace version, the tag's push releases
      # it, and every prerelease push replaces the rolling prerelease build.
      herculesCI =
        {
          branch,
          tag,
          rev,
          ...
        }:
        let
          version = "v" + (nixpkgs.lib.importTOML ./Cargo.toml).workspace.package.version;
          effects = import ./nix/publish.nix {
            pkgs = nixpkgs.legacyPackages.x86_64-linux;
            inherit rev version;
            sites = {
              stable = self.packages.x86_64-linux.site;
              prerelease = self.packages.x86_64-linux.site-prerelease;
            };
          };
        in
        {
          onPush.publish.outputs.effects =
            if tag == version then
              { inherit (effects) release; }
            else if branch == "main" then
              { inherit (effects) tag; }
            else if branch == "prerelease" then
              { inherit (effects) prerelease; }
            else
              { };
        };

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
