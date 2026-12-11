{
  pkgs,
  fenix,
  crane,
}:

let
  inherit (import ./apple.nix { inherit pkgs fenix crane; }) check macosCrates;
in
{
  ios-loader = check {
    name = "ios-loader";
    profile = "release";
    cargoExtraArgs = "--locked --target aarch64-apple-ios -p phoenix-loader";
    env.IPHONEOS_DEPLOYMENT_TARGET = "18.0";
    loader = "aarch64-apple-ios/release/libphoenix.dylib";
    buildPhaseCargoCommand = ''
      cargoWithProfile clippy $cargoExtraArgs
      cargoWithProfile build $cargoExtraArgs
    '';
  };

  ios-sim-loader = check {
    name = "ios-sim-loader";
    profile = "dev-fast";
    cargoExtraArgs = "--locked --target aarch64-apple-ios-sim -p phoenix-loader";
    env.IPHONEOS_DEPLOYMENT_TARGET = "18.0";
    loader = "aarch64-apple-ios-sim/dev-fast/libphoenix.dylib";
    buildPhaseCargoCommand = "cargoWithProfile build $cargoExtraArgs";
  };

  macos = check {
    name = "macos";
    profile = "dev-fast";
    tests = true;
    cargoExtraArgs = "--locked ${macosCrates}";
    loader = "dev-fast/libphoenix.dylib";
    buildPhaseCargoCommand = ''
      cargoWithProfile clippy $cargoExtraArgs -p sigscan --no-deps -- -D warnings
      cargoWithProfile test $cargoExtraArgs
      cargoWithProfile build --locked -p phoenix-loader
    '';
  };

  macos-x86_64-loader = check {
    name = "macos-x86_64-loader";
    profile = "release";
    cargoExtraArgs = "--locked --target x86_64-apple-darwin -p phoenix-loader";
    env.MACOSX_DEPLOYMENT_TARGET = "13.0";
    loader = "x86_64-apple-darwin/release/libphoenix.dylib";
    buildPhaseCargoCommand = "cargoWithProfile build $cargoExtraArgs";
  };
}
