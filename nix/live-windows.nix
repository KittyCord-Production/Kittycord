# Starts the pinned Discord for Windows with Sunbird's loader in Validation OS under QEMU, signed
# into the account of plugin-harness's Discord, and runs `plugin-harness live` inside the guest.
# The guest has no network: Discord's own names resolve to an address QEMU forwards to a TLS proxy
# in front of the harness on the builder.
{
  pkgs,
  harness,
  windowsHarness,
  windowsLoader,
  plugins,
  tls,
  distro,
  version,
}:

let
  firmware = "${pkgs.OVMF.fd}/FV";

  # Validation OS (Microsoft's free Windows 11 for hardware labs: a desktop with cmd as its shell, no
  # licence, no installer) as GenImage.cmd builds it on Windows from the 26100.10068 ISO, with every
  # common package plus BenchMarkingToolsSupport, DeveloperTools and WPF-Support, and a startup
  # command that runs run.cmd from whichever disk has one. Only DISM on desktop Windows adds those
  # packages, so builders get the image added to their store by hand.
  image = pkgs.runCommand "validation-os-26100.10068-sunbird.qcow2" {
    nativeBuildInputs = [ pkgs.zstd ];
    src = pkgs.requireFile {
      name = "validation-os-26100.10068-sunbird.qcow2.zst";
      sha256 = "52acd19def760e66b2dfe1e3c0d02bd0bc6a9aa6b2fa77d926ced3e6ee6244bc";
      message = "Add the Validation OS image with nix-store --add-fixed sha256 validation-os-26100.10068-sunbird.qcow2.zst";
    };
  } "zstd -d --long=27 $src -o $out";

  qemu = disk: ''
    qemu-system-x86_64 -enable-kvm -machine q35 -cpu host -smp 4 -m 6G -display none -vga std \
      -drive if=pflash,format=raw,readonly=on,file=${firmware}/OVMF_CODE.fd \
      -drive if=pflash,format=raw,file=vars.fd \
      -drive file=${disk},if=none,id=system,format=qcow2 -device nvme,drive=system,serial=system'';

  discord = pkgs.runCommand "discord-windows-${version}" { nativeBuildInputs = [ pkgs.brotli ]; } ''
    mkdir -p $out
    brotli -dc <${distro} | tar -x -C $out --strip-components=1 files
  '';
in
pkgs.runCommand "sunbird-live-windows-x86_64"
  {
    nativeBuildInputs = [
      pkgs.dosfstools
      pkgs.jq
      pkgs.mtools
      pkgs.qemu_kvm
      pkgs.socat
      pkgs.util-linux
      harness
    ];
    requiredSystemFeatures = [ "kvm" ];
  }
  ''
    plugin-harness serve 127.0.0.1:8080 &
    socat OPENSSL-LISTEN:8443,bind=127.0.0.1,fork,reuseaddr,cert=${tls}/proxy.pem,verify=0 \
      TCP:127.0.0.1:8080 2> /dev/null &

    mkdir -p disk/fake disk/sunbird
    plugin-harness sign-in disk/fake
    cp ${tls}/ca.pem disk/fake/
    cp ${windowsLoader}/bin/phoenix-inject.exe disk/sunbird/sunbird.exe
    cp ${windowsLoader}/lib/phoenix.dll disk/sunbird/
    echo ${version} > disk/sunbird/version.txt
    cp ${windowsHarness}/bin/plugin-harness.exe disk/
    # cmd reads a script with Unix line endings wrong.
    sed 's/$/\r/' ${./live-windows/run.cmd} > disk/run.cmd
    cp ${./live-windows/setup.ps1} disk/setup.ps1
    jq -r .runtime_executable ${discord}/discord-packaging.json > disk/client.txt

    # A fixed disk: Windows takes removable USB storage for a floppy and stops the script to
    # ask for the "right diskette".
    truncate -s 3G disk.img
    echo 'start=2048, type=c' | sfdisk -q disk.img
    mkfs.vfat -F 32 --offset 2048 disk.img $((3 * 1024 * 1024 - 1024)) > /dev/null
    mcopy -s -i disk.img@@1M disk/* ::
    mcopy -s -i disk.img@@1M ${discord} ::discord
    mcopy -s -i disk.img@@1M ${plugins}/plugins ::plugins

    qemu-img create -q -f qcow2 -b ${image} -F qcow2 system.qcow2
    cp ${firmware}/OVMF_VARS.fd vars.fd && chmod u+w vars.fd
    # run.cmd copies each step's output to COM1, so the guest's lines land in this log and its
    # last one ends the run. QEMU's own guestfwd to a TCP address carries one connection at a
    # time.
    touch serial
    ${qemu "system.qcow2"} -serial file:serial \
      -drive file=disk.img,if=none,id=disk,format=raw -device nvme,drive=disk,serial=disk \
      -netdev 'user,id=net,restrict=on,guestfwd=tcp:10.0.2.100:443-cmd:socat STDIO TCP:127.0.0.1:8443,guestfwd=tcp:10.0.2.100:8080-cmd:socat STDIO TCP:127.0.0.1:8080' \
      -device e1000e,netdev=net &
    timeout 900 tail --pid=$! -f serial | tr -d '\r' | sed '/^live exit/q' || true
    kill $! 2> /dev/null || true

    grep -q '^live exit 0' serial
    touch $out
  ''
