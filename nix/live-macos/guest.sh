#!/bin/sh
# Runs in the guest, from the folder the builder filled.
set -eu
cd "$(dirname "$0")"
live=$PWD
data=$live/data
app=$live/Sunbird.app

case ${1-} in
trust)
   printf '127.0.0.1 %s\n' discord.com gateway.discord.gg remote-auth-gateway.discord.gg \
      cdn.discordapp.com media.discordapp.net status.discord.com latency.discord.media |
      sudo tee -a /etc/hosts > /dev/null
   # Only root binds 443 on 127.0.0.1, so the builder's TLS proxy arrives on 8443.
   echo 'rdr pass on lo0 inet proto tcp from any to 127.0.0.1 port 443 -> 127.0.0.1 port 8443' |
      sudo pfctl -q -e -f - 2> /dev/null || true
   # Discord takes its roots from macOS alone, and macOS 26 asks for the password in a dialog
   # on the desktop before it trusts one. The builder types it.
   exec sudo launchctl asuser "$(id -u)" sudo security add-trusted-cert -d -r trustRoot \
      -k /Library/Keychains/System.keychain fake/ca.pem
   ;;
desktop) ;;
# A keychain unlocked from ssh stays locked for the desktop's programs.
*) exec sudo launchctl asuser "$(id -u)" sudo -u "$(id -un)" sh "$live/guest.sh" desktop ;;
esac

mkdir -p "$data/sunbird/plugins"
cp fake/*.json "$data/"
cp plugins/*.wasm "$data/sunbird/plugins/"
# The probe installs the canary itself, and a first start would open Sunbird's welcome dialog.
rm "$data/sunbird/plugins/canary.wasm"
echo onboarded=true > "$data/sunbird/launcher.conf"

# The copy sunbird-macos.sh makes: Discord's own signature refuses DYLD_INSERT_LIBRARIES.
cp -cR discord "$app"
plist=$app/Contents/Info.plist
plutil -insert LSEnvironment -xml '<dict/>' "$plist" 2> /dev/null || true
plutil -replace LSEnvironment.DYLD_INSERT_LIBRARIES -string "$live/libphoenix.dylib" "$plist"
plutil -replace LSEnvironment.SUNBIRD -string "$app" "$plist"
plutil -replace LSEnvironment.SUNBIRD_DEVTOOLS -string 1 "$plist"
plutil -replace LSEnvironment.LIBDISCORD_DATA_DIR -string "$data" "$plist"
codesign --force --sign - "$app" 2> /dev/null

# Discord reads the default keychain, and macOS asks for a keychain's password before it hands
# an item to a program that is neither on the item's list nor in its partitions.
keychain=$HOME/Library/Keychains/sunbird-live.keychain-db
token=$(printf '%070d' 0)
secrets="{\"v\":1,\"entries\":{\"1\":{\"token\":\"$token\"},\"multi:1\":{\"token\":\"$token\"}}}"
hash=$(codesign -dvvv "$app" 2>&1 | sed -n 's/^CDHash=//p')
security create-keychain -p live "$keychain"
security set-keychain-settings "$keychain"
security unlock-keychain -p live "$keychain"
security list-keychains -d user -s "$keychain"
security default-keychain -d user -s "$keychain"
for service in com.discord.libdiscord.storage com.discord.libdiscord.storage.integrated; do
   security add-generic-password -a libdiscord:secrets -s "$service" -D 'Discord sign-in' \
      -w "$secrets" -T "$app" "$keychain"
   security set-generic-password-partition-list -S "apple-tool:,apple:,unsigned:,cdhash:$hash" \
      -a libdiscord:secrets -s "$service" -k live "$keychain" > /dev/null
done

# ssh ends once caffeinate is gone and Discord has dropped the connections it forwards.
caffeinate -d < /dev/null > /dev/null 2>&1 &
trap 'kill %1; pkill -f "$app/Contents/MacOS"' EXIT
open -n "$app" --args -ApplePersistenceIgnoreState YES
printf '#!/bin/sh\nexec open -a "%s" "$1"\n' "$app" > client
chmod +x client
./plugin-harness live 127.0.0.1:4242 "$data" 127.0.0.1:8080 "$live/client" plugins/canary.wasm
