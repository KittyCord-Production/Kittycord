#!/bin/sh
# Vencord, a Discord client mod
# Copyright (c) 2026 Vendicated and contributors
# SPDX-License-Identifier: GPL-3.0-or-later

set -eu

cd "$(dirname "$0")/.."
cargo build --workspace --release --offline

test_dir=$(mktemp -d)
trap 'rm -rf "$test_dir"' EXIT
trap 'exit 1' HUP INT TERM

printf '%s\n' 'Checking that unrelated executables do not initialize the loader.'
KITTYCORD_HOME="$test_dir/unrelated" ./target/release/kittycord-inject /bin/sleep 1
test ! -e "$test_dir/unrelated/kittycord.log"

printf '%s\n' 'Checking that Phoenix helpers do not initialize the loader.'
cp /bin/sh "$test_dir/discord-phoenix-cef-helper"
KITTYCORD_HOME="$test_dir/helper" ./target/release/kittycord-inject \
    "$test_dir/discord-phoenix-cef-helper" -c 'sleep 1'
test ! -e "$test_dir/helper/kittycord.log"

printf '%s\n' 'Checking the main executable, inherited preload, and hook self-test.'
cp /bin/sh "$test_dir/discord-phoenix"
KITTYCORD_HOME="$test_dir/main" ./target/release/kittycord-inject \
    "$test_dir/discord-phoenix" -c 'sleep 1; :'
log_file="$test_dir/main/kittycord.log"
test "$(grep -c 'loaded into ' "$log_file")" -eq 1
grep -Fq "loaded into $test_dir/discord-phoenix " "$log_file"
grep -Eq 'Kittycord [^ ]+ on linux x86_64' "$log_file"
grep -Fq 'access gate: blocked string not unique (0 refs)' "$log_file"
grep -Fq 'hook: self-test ok' "$log_file"
grep -Fq 'build expiry: anchor not found (no candidates)' "$log_file"
grep -Fq 'settings: GPUI anchor "set-devmode" is missing' "$log_file"
grep -Eq '\(pid [0-9]+, unix_ms [0-9]+\)' "$log_file"

printf '%s\n' 'Checking the DiscordDevelopment executable.'
cp /bin/sh "$test_dir/DiscordDevelopment"
KITTYCORD_HOME="$test_dir/development" ./target/release/kittycord-inject \
    "$test_dir/DiscordDevelopment" -c 'sleep 1; :'
grep -Fq "loaded into $test_dir/DiscordDevelopment " "$test_dir/development/kittycord.log"


settings_file="$test_dir/main/settings/native.cfg"
grep -Fxq 'disableAnalytics=1' "$settings_file"
grep -Fxq 'patchBuildExpiry=1' "$settings_file"
sed -i 's/^disableAnalytics=1$/disableAnalytics=0/; s/^patchBuildExpiry=1$/patchBuildExpiry=0/' "$settings_file"
printf '%s\n' 'Checking that preferences reload in a new process.'
KITTYCORD_HOME="$test_dir/main" ./target/release/kittycord-inject \
    "$test_dir/discord-phoenix" -c 'sleep 1; :'
grep -Fq 'settings: preferences loaded (disableAnalytics=false)' "$log_file"
grep -Fxq 'disableAnalytics=0' "$settings_file"
grep -Fxq 'patchBuildExpiry=0' "$settings_file"
test "$(grep -c 'build expiry:' "$log_file")" -eq 1

printf '%s\n' 'Linux loader checks passed.'
