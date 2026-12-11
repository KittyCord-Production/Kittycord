{ lib }:

let
  workspace = (lib.importTOML ../Cargo.toml).workspace;
  crate =
    lib.findFirst (crate: crate.name == "sunhook-sys") null
      (lib.importTOML ../Cargo.lock).package;
in
builtins.fetchGit {
  url = workspace.dependencies.sunhook-sys.git;
  rev = lib.last (lib.splitString "#" crate.source);
}
