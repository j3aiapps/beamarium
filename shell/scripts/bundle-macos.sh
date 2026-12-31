#!/bin/sh
# Builds Beamarium.app in shell/target/release/bundle: the release binary, its icon, and the
# core as a Mix release that carries its own Erlang, built with the Erlang and Elixir on the
# PATH. With a folder as its argument it also copies the app there.
set -eu
shell=$(cd "$(dirname "$0")/.." && pwd)
app="$shell/target/release/bundle/Beamarium.app"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$shell/Cargo.toml" | head -1)

# BEAMARIUM_FEATURES adds cargo features, such as gpui-platform/runtime_shaders on a Mac
# without the Metal Toolchain.
(cd "$shell" && cargo build --release --locked -p beamarium-app \
  ${BEAMARIUM_FEATURES:+--features "$BEAMARIUM_FEATURES"})
core="$shell/target/release/core"
# A release keeps the files of an earlier version beside its own.
rm -rf "$core"
(cd "$shell/../core" && MIX_ENV=prod mix release --overwrite --quiet --path "$core")

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/core"
cp "$shell/target/release/beamarium" "$app/Contents/MacOS/beamarium"
cp "$shell/crates/beamarium-app/assets/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
cp -R "$core/" "$app/Contents/Resources/core/"
cp -R "$shell/../assistant" "$app/Contents/Resources/assistant"
cp -R "$shell/../docs/licenses" "$app/Contents/Resources/licenses"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Beamarium</string>
  <key>CFBundleDisplayName</key><string>Beamarium</string>
  <key>CFBundleIdentifier</key><string>dev.beamarium.Beamarium</string>
  <key>CFBundleExecutable</key><string>beamarium</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
codesign --force --sign - "$app" >/dev/null 2>&1
echo "built $app"

if [ $# -ge 1 ]; then
  rm -rf "$1/Beamarium.app"
  cp -R "$app" "$1/Beamarium.app"
  echo "copied to $1/Beamarium.app"
fi
