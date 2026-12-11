{
  pkgs,
  rev,
  version,
  sites,
}:

let
  inherit (pkgs) lib;
  effect =
    step: flags:
    derivation {
      name = "sunbird-${step}";
      inherit (pkgs.stdenv.hostPlatform) system;
      builder = lib.getExe pkgs.nushell;
      args = [
        "--no-config-file"
        ./publish.nu
        step
      ]
      ++ lib.cli.toGNUCommandLine { } flags;
      # nushell's rustls finds no certificates in the effect sandbox.
      SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
      isEffect = true;
      secretsMap = builtins.toJSON { git.type = "GitToken"; };
    };
in
{
  tag = effect "tag" { inherit rev version; };
  release = effect "release" {
    inherit version;
    site = sites.stable;
  };
  prerelease = effect "prerelease" {
    inherit rev;
    site = sites.prerelease;
  };
}
