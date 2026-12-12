# Starts the pinned Discord for Linux with Sunbird's loader in a VM, signed into the account of
# plugin-harness's Discord (`plugin-harness serve`), and runs the harness's probe against it. The
# VM has no network: Discord's own names resolve to a TLS proxy in front of the harness.
{
  pkgs,
  harness,
  loader,
  plugins,
  distro,
  version,
}:

let
  inherit (pkgs) lib;

  discord = pkgs.runCommand "discord-${version}" { nativeBuildInputs = [ pkgs.brotli ]; } ''
    mkdir -p $out
    brotli -dc <${distro} | tar -x -C $out --strip-components=1 files
  '';

  # A certificate for Discord's names that only this check trusts.
  tls = pkgs.runCommand "sunbird-live-tls" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir -p $out && cd $out
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 3650 \
      -subj "/CN=sunbird live check"
    openssl req -newkey rsa:2048 -nodes -keyout key.pem -out request.pem -subj "/CN=discord.com"
    echo "subjectAltName=DNS:discord.com,DNS:*.discord.com,DNS:*.discord.gg,DNS:*.discordapp.com,DNS:*.discordapp.net,DNS:*.discord.media" > names
    openssl x509 -req -in request.pem -CA ca.pem -CAkey ca.key -CAcreateserial -out cert.pem \
      -days 3650 -extfile names
    cat cert.pem key.pem > proxy.pem
  '';

  # The FHS env drops LD_PRELOAD on its way in, so it is set on the inside.
  inner = pkgs.writeShellScript "discord-with-sunbird" ''
    export LD_PRELOAD=${loader}/lib/libphoenix.so
    export GIO_EXTRA_MODULES=${pkgs.glib-networking}/lib/gio/modules
    exe=$(find ${discord}/bin -maxdepth 1 -type f \( -name discord-phoenix -o -name 'Discord*' \) | head -n 1)
    exec "$exe" "$@"
  '';
  fhs = pkgs.buildFHSEnv (
    pkgs.appimageTools.defaultFhsEnvArgs
    // {
      name = "discord-with-sunbird";
      runScript = inner;
    }
  );

  session = {
    XDG_RUNTIME_DIR = "/run/user/1000";
    DBUS_SESSION_BUS_ADDRESS = "unix:path=/run/user/1000/bus";
    WAYLAND_DISPLAY = "wayland-1";
    WLR_BACKENDS = "headless";
    WLR_RENDERER = "pixman";
    WLR_LIBINPUT_NO_DEVICES = "1";
    SSL_CERT_FILE = "${tls}/ca.pem";
    LIBDISCORD_DATA_DIR = "/home/alice/discord";
    SUNBIRD_DEVTOOLS = "1";
  };
  as = "sudo -u alice env ${
    lib.concatStringsSep " " (lib.mapAttrsToList (name: value: "${name}=${value}") session)
  }";
in
pkgs.testers.runNixOSTest {
  name = "sunbird-live-linux-x86_64";

  nodes.machine = {
    virtualisation = {
      memorySize = 4096;
      cores = 4;
    };

    networking.hosts."127.0.0.1" = [
      "discord.com"
      "gateway.discord.gg"
      "remote-auth-gateway.discord.gg"
      "cdn.discordapp.com"
      "media.discordapp.net"
      "status.discord.com"
      "latency.discord.media"
    ];

    time.timeZone = "UTC";
    hardware.graphics.enable = true;
    services.gnome.gnome-keyring.enable = true;
    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
    };
    environment.systemPackages = [
      pkgs.curl
      pkgs.libsecret
      pkgs.sway
      fhs
      harness
    ];

    systemd.services.harness-discord = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${lib.getExe' harness "plugin-harness"} serve 127.0.0.1:8080";
    };
    systemd.services.harness-tls = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${lib.getExe pkgs.socat} OPENSSL-LISTEN:443,bind=127.0.0.1,fork,reuseaddr,cert=${tls}/proxy.pem,verify=0 TCP:127.0.0.1:8080";
    };
  };

  testScript = ''

    machine.wait_for_unit("multi-user.target")
    machine.wait_for_open_port(443)
    machine.succeed("loginctl enable-linger alice")
    machine.wait_for_file("/run/user/1000/bus")

    # One daemon under the user manager, in place of any the bus started with no password. A
    # second one left the tokens locked on a busy builder, and Discord then came up signed out.
    machine.succeed(
        "${as} systemd-run --user --unit=keyring ${pkgs.runtimeShell} -c"
        " 'printf check | ${pkgs.gnome-keyring}/bin/gnome-keyring-daemon --replace --foreground --unlock --components=secrets'"
    )
    machine.wait_until_succeeds("${as} busctl --user status org.freedesktop.secrets", timeout=60)
    for service in ["com.discord.libdiscord.storage", "com.discord.libdiscord.storage.integrated"]:
        for name in ["1:token", "multi:1:token"]:
            machine.succeed(
                f"${as} sh -c 'printf %070d 0 | secret-tool store --label={name} application rust-keyring service {service} target default username {name}'"
            )
    held = "${as} secret-tool lookup application rust-keyring service com.discord.libdiscord.storage target default username 1:token"
    machine.succeed(f"{held} | grep -q 0")
    machine.succeed("${as} mkdir /home/alice/discord")
    machine.succeed("${as} plugin-harness sign-in /home/alice/discord")
    machine.succeed("${as} mkdir -p /home/alice/discord/sunbird/plugins")
    machine.succeed("${as} sh -c 'cp ${plugins}/plugins/*.wasm /home/alice/discord/sunbird/plugins/'")
    # The probe installs the canary itself, and a first start would open Sunbird's welcome dialog
    # over everything.
    machine.succeed("${as} rm -f /home/alice/discord/sunbird/plugins/canary.wasm")
    machine.succeed("${as} sh -c 'echo onboarded=true > /home/alice/discord/sunbird/launcher.conf'")

    machine.succeed("${as} sh -c 'sway > /home/alice/sway.log 2>&1 &'")
    machine.wait_for_file("/run/user/1000/wayland-1")
    machine.succeed("${as} sh -c 'discord-with-sunbird > /home/alice/discord.log 2>&1 &'")

    machine.succeed(f"{held} | grep -q 0")
    print(
        machine.succeed(
            "${as} plugin-harness live 127.0.0.1:4242 /home/alice/discord 127.0.0.1:8080 discord-with-sunbird ${plugins}/plugins/canary.wasm"
            " || { grep -i -E 'phoenix (WARN|ERROR)|warn\\]' /home/alice/discord.log | cut -c1-300; false; }"
        )
    )
  '';
}
