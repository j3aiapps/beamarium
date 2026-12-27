#!/bin/sh
# Signs an app for notarization: sign-macos.sh <app> <identity>. Each program and library in
# it gets the hardened runtime and a secure timestamp, the inner ones before the app that
# seals them. Erlang's emulator compiles code as it runs, so it alone may do that.
set -eu
scripts=$(cd "$(dirname "$0")" && pwd)
app=$1
identity=$2
sign() {
  codesign --force --options runtime --timestamp --sign "$identity" "$@"
}
find "$app/Contents/Resources" -type f | while IFS= read -r file; do
  file -b "$file" | grep -q Mach-O || continue
  case $file in
    */beam.smp) sign --entitlements "$scripts/beam.entitlements" "$file" ;;
    *) sign "$file" ;;
  esac
done
sign "$app"
codesign --verify --deep --strict "$app"
