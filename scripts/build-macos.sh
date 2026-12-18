#!/bin/sh
set -eu

host=${MAC_HOST:?set MAC_HOST to user@host of the Mac}
dir=${MAC_DIR:-oxide-port-1c}
name=kittycord-macos-arm64

cd "$(dirname "$0")/.."
(cd plugins && pnpm install --frozen-lockfile && pnpm run bundle)

ssh -o BatchMode=yes "$host" "rm -rf ~/$dir/src ~/$dir/$name ~/$dir/$name.zip && mkdir -p ~/$dir/src"
tree=$(git stash create)
git archive --format=tar "${tree:-HEAD}" | ssh -o BatchMode=yes "$host" "tar -x -C ~/$dir/src"
{ git ls-files -z --others --exclude-standard; printf '%s\0' Cargo.lock dist/plugins dist/quick-css; } |
    tar --null -T - -c | ssh -o BatchMode=yes "$host" "tar -x -C ~/$dir/src"

ssh -o BatchMode=yes "$host" "set -e
    export PATH=\$HOME/.cargo/bin:/usr/local/bin:/opt/homebrew/bin:\$PATH
    cd ~/$dir/src
    CARGO_TARGET_DIR=~/$dir/target cargo build --release --target aarch64-apple-darwin -p kittycord-loader -p kittycord-inject
    out=~/$dir/target/aarch64-apple-darwin/release
    mkdir ~/$dir/$name
    cp \$out/libkittycord.dylib \$out/kittycord-inject ~/$dir/$name/
    cp scripts/macos-README.md ~/$dir/$name/README.md
    codesign --force --sign - ~/$dir/$name/libkittycord.dylib ~/$dir/$name/kittycord-inject
    cd ~/$dir && zip -qr $name.zip $name"

mkdir -p dist
scp -q -o BatchMode=yes "$host:$dir/$name.zip" "dist/$name.zip"
printf '%s\n' "dist/$name.zip"
