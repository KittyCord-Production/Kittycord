# A workspace source holding only `crates`' files and every other member's manifest, so editing
# those members leaves a build of `crates` unchanged. Cargo still loads each member, so `stub`
# gives the bare ones an empty library before the build.
{ lib }:

let
  inherit ((lib.importTOML ../Cargo.toml).workspace) members;
  packages = lib.listToAttrs (
    map (
      dir:
      let
        path = ../. + "/${dir}";
        manifest = lib.importTOML (path + "/Cargo.toml");
      in
      lib.nameValuePair manifest.package.name { inherit path manifest; }
    ) members
  );

  dependencies =
    os: manifest:
    let
      mobile = os == "android" || os == "ios";
      excluded = [
        (
          if mobile then
            ''cfg(any(windows, target_os = "macos", target_os = "linux"))''
          else
            ''cfg(any(target_os = "android", target_os = "ios"))''
        )
      ]
      ++ lib.optional (os != "android") ''cfg(target_os = "android")'';
      tables = builtins.removeAttrs (manifest.target or { }) excluded;
      names = lib.mapAttrsToList (name: dep: dep.package or name);
      direct =
        table:
        names (table.dependencies or { })
        ++ names (table.build-dependencies or { })
        ++ names (table.dev-dependencies or { });
    in
    builtins.filter (name: packages ? ${name}) (
      lib.concatMap direct ([ manifest ] ++ lib.attrValues tables)
    );

  closure =
    os: roots:
    let
      entry = key: { inherit key; };
    in
    map (item: item.key) (
      builtins.genericClosure {
        startSet = map entry roots;
        operator = item: map entry (dependencies os packages.${item.key}.manifest);
      }
    );

  stub = ''
    for manifest in crates/*/Cargo.toml; do
      member=''${manifest%/Cargo.toml}
      [ -e "$member/src" ] || { mkdir "$member/src" && : > "$member/src/lib.rs"; }
    done
  '';

  source =
    {
      roots,
      os ? "linux",
      tests ? false,
      config ? true,
    }:
    let
      selected = closure os roots;
      has = name: builtins.elem name selected;
      files =
        name:
        if name == "plugin-harness" && !tests then
          lib.fileset.difference packages.${name}.path ../crates/plugin-harness/tests
        else
          packages.${name}.path;
    in
    lib.fileset.toSource {
      root = ../.;
      fileset = lib.fileset.unions (
        [
          ../Cargo.toml
          ../Cargo.lock
          (lib.fileset.fileFilter (file: file.name == "Cargo.toml") ../crates)
        ]
        ++ map files selected
        ++ lib.optional config ../.cargo
        ++ lib.optional (has "phoenix-hook") ../crates/platform.rs
        ++ lib.optional (has "phoenix-runtime") ../wit
        ++ lib.optional (has "phoenix-runtime-desktop") ../crates/inject
        ++ lib.optional (has "phoenix-inject") ../crates/loader/winres.rs
        ++ lib.optional (tests && has "phoenix-themes") ../docs/element-rules.md
        ++
          lib.optionals (has "plugin-harness" && builtins.pathExists ../crates/plugin-harness/src/calls.rs)
            [
              ../crates/runtime-mobile/src/lib.rs
              ../crates/runtime-desktop/src/lib.rs
            ]
      );
    };

  scope = selection: {
    src = source selection;
    postPatch = stub;
  };
in
{
  inherit source stub scope;
  flags = roots: lib.concatMapStringsSep " " (name: "-p ${name}") roots;
  cached =
    craneLib: args: selection:
    scope selection // { cargoArtifacts = craneLib.buildDepsOnly args; };
}
