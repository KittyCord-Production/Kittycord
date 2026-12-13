#!/bin/sh
# Boots a Tart guest for each live check that asks for one. Virtualization.framework gives a
# guest only to a user signed in to the desktop, which a nix build's user never is, so a Mac
# that builds the check runs this as a LaunchAgent of its signed-in user, with tart on PATH and
# TART_HOME=/Users/Shared/sunbird-live, and advertises the system feature tart-guests.
set -u
asks=$TART_HOME/asks
mkdir -p "$asks"
chmod 777 "$asks"

while sleep 1; do
   for ask in "$asks"/*/; do
      [ -e "$ask/image" ] || continue
      guest=live-$(basename "$ask")
      if [ -e "$ask/done" ] || [ -n "$(find "$ask" -maxdepth 0 -mmin +30)" ]; then
         tart stop "$guest" 2> /dev/null
         tart delete "$guest" 2> /dev/null
         rm -rf "$ask"
      elif [ ! -e "$ask/asked" ]; then
         touch "$ask/asked"
         # The first clone of an image pulls it, and each later one costs no disk.
         if tart clone "$(cat "$ask/image")" "$guest"; then
            # Tart's own screen server types as the guest's keyboard, which a password dialog
            # takes and the guest's Screen Sharing does not give it.
            tart run --no-graphics --vnc-experimental "$guest" > "$ask/screen" 2>&1 &
            tart ip --wait 180 "$guest" > "$ask/address.new" && mv "$ask/address.new" "$ask/address"
         fi
         [ -e "$ask/address" ] || touch "$ask/failed"
      fi
   done
done
