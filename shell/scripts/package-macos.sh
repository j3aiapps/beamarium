#!/bin/sh
# Builds Beamarium.app, checks what it links to, and packs it into a DMG with a link to
# Applications, next to a .sha256 file. With a folder as its argument the two files go there,
# else to shell/target/release/dist. Prints the DMG's path last.
set -eu
shell=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-"$shell/target/release/dist"}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$shell/Cargo.toml" | head -1)
app="$shell/target/release/bundle/Beamarium.app"
dmg="$out/Beamarium-$version-macos-$(uname -m).dmg"

sh "$shell/scripts/bundle-macos.sh"
sh "$shell/scripts/check-bundle-links.sh" "$app"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
mkdir -p "$out"
rm -f "$dmg" "$dmg.sha256"
hdiutil create -quiet -volname Beamarium -srcfolder "$stage" -fs HFS+ -format UDZO "$dmg"
(cd "$out" && shasum -a 256 "$(basename "$dmg")" > "$(basename "$dmg").sha256")
echo "$dmg"
