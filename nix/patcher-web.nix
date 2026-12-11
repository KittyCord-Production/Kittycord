{
  stdenv,
  rustPlatform,
  wasm-bindgen-cli,
  fenix,
  src,
  version,
  cargoDeps,
}:

let
  target = "wasm32-unknown-unknown";
  toolchain =
    with fenix;
    combine [
      latest.cargo
      latest.rustc
      targets.${target}.latest.rust-std
    ];
in
stdenv.mkDerivation {
  pname = "patcher-web";
  inherit src version cargoDeps;
  strictDeps = true;
  nativeBuildInputs = [
    toolchain
    rustPlatform.cargoSetupHook
    wasm-bindgen-cli
  ];
  dontConfigure = true;

  buildPhase = ''
    runHook preBuild
    cargo build --locked --offline --profile wasm --target ${target} -p patcher-web
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    wasm-bindgen --target web --out-dir "$out/pkg" target/${target}/wasm/patcher_web.wasm
    runHook postInstall
  '';
}
