{ pkgs, sigscan }:

let
  inherit (pkgs) lib;
  tls = import ./live-tls.nix { inherit pkgs; };
  pins = lib.importJSON ../web/discord.json;
  package =
    name: pin:
    pkgs.fetchurl {
      name = "discord-${name}-${pin.version}.distro";
      inherit (pin) url sha256;
    };

  # Every locator against the two Discord builds a release is tested with on each desktop
  # platform, the pin and its `previous`.
  desktopBuilds = lib.mapAttrs (
    platform: pin:
    let
      check =
        build:
        lib.nameValuePair build.version (
          pkgs.runCommand "sunbird-locators-${platform}-${build.version}"
            {
              DISCORD_PINS = builtins.toFile "discord.json" (builtins.toJSON { distros.${platform} = build; });
              nativeBuildInputs = [
                pkgs.brotli
                pkgs.jq
                pkgs.python3
              ];
            }
            ''
              mkdir distro
              ln -s ${package platform build} distro/${build.sha256}.distro
              sh ${../scripts/check-discord.sh} ${platform} ${lib.getExe' sigscan "sigscan"} distro "$out"
            ''
        );
    in
    lib.listToAttrs (
      map check ([ (removeAttrs pin [ "previous" ]) ] ++ lib.optional (pin ? previous) pin.previous)
    )
  ) pins.distros;

  desktopLocators = lib.mapAttrs' (
    platform: builds:
    lib.nameValuePair "locators-${platform}" (
      pkgs.symlinkJoin {
        name = "sunbird-locators-${platform}";
        paths = lib.attrValues builds;
      }
    )
  ) desktopBuilds;

  androidLocators =
    lib.mapAttrs'
      (
        abi: dir:
        let
          split = "config.${abi}";
        in
        lib.nameValuePair "locators-android-${abi}" (
          pkgs.runCommand "sunbird-locators-android-${abi}"
            {
              apk = pkgs.fetchurl {
                name = "discord-${toString pins.android.versionCode}-${split}.apk";
                url = "${pins.android.url}${split}";
                inherit (pins.android.splits.${split}) sha256;
              };
              nativeBuildInputs = [ pkgs.unzip ];
            }
            ''
              unzip -p "$apk" lib/${dir}/libapp.so > host.so || true
              [ -s host.so ] || unzip -p "$apk" lib/${dir}/liblibdiscord_wasm_host.so > host.so
              mkdir "$out"
              ${lib.getExe' sigscan "sigscan"} host.so check "$out/${toString pins.android.versionCode}"
            ''
        )
      )
      {
        arm64_v8a = "arm64-v8a";
        armeabi_v7a = "armeabi-v7a";
      };

in
{
  inherit
    pins
    package
    tls
    desktopLocators
    desktopBuilds
    androidLocators
    ;
}
