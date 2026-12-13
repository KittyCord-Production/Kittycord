{ pkgs, fenix }:

let
  inherit (pkgs) lib rustPlatform;
  fullSource = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
    ];
  };
  workspace = (lib.importTOML ../Cargo.toml).workspace;
  inherit (workspace.package) version;
  members = import ./members.nix { inherit lib; };
  cargoDeps = rustPlatform.importCargoLock {
    lockFile = ../Cargo.lock;
    allowBuiltinFetchGit = true;
  };
  buildCli =
    pname: src:
    let
      packageFlags = [
        "-p"
        pname
      ];
    in
    rustPlatform.buildRustPackage {
      inherit
        pname
        src
        version
        cargoDeps
        ;
      nativeBuildInputs = [ pkgs.llvmPackages.clang ];
      cargoBuildFlags = packageFlags;
      cargoTestFlags = packageFlags;
      meta.mainProgram = pname;
      postPatch = members.stub;
    };
in
rec {
  default = patcher;
  patcher = buildCli "patcher" fullSource;
  sigscan = buildCli "sigscan" fullSource;
  patcher-web = pkgs.callPackage ./patcher-web.nix {
    inherit
      fenix
      version
      cargoDeps
      ;
    src = fullSource;
  };
  plugins = pkgs.callPackage ./plugins.nix {
    inherit fenix version;
    pluginPack = buildCli "plugin-pack" (
      members.source {
        roots = [ "plugin-pack" ];
        config = false;
      }
    );
  };
}
