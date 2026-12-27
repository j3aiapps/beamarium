#!/bin/sh
# Builds Beamarium.app, checks what it links to, and packs it into a DMG with a link to
# Applications, next to a .sha256 file. With a folder as its argument the two files go there,
# else to shell/target/release/dist. Prints the DMG's path last.
#
# BEAMARIUM_SKIP_BUILD=1 packs the app bundle-macos.sh built before.
# BEAMARIUM_SIGN_IDENTITY, a Developer ID Application identity, signs the app and the DMG.
# NOTARY_KEY_FILE, NOTARY_KEY_ID and NOTARY_ISSUER_ID, an App Store Connect API key, then
# have Apple notarize the DMG, and staple the ticket to it. On a Mac, NOTARY_PROFILE can name
# a key that `xcrun notarytool store-credentials <profile>` keeps in the keychain instead.
set -eu
shell=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-"$shell/target/release/dist"}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$shell/Cargo.toml" | head -1)
app="$shell/target/release/bundle/Beamarium.app"
dmg="$out/Beamarium-$version-macos-$(uname -m).dmg"
identity=${BEAMARIUM_SIGN_IDENTITY:-}
notarize=${NOTARY_PROFILE:-}${NOTARY_KEY_FILE:-}
if [ -n "$notarize" ] && [ -z "$identity" ]; then
  echo "notarizing needs BEAMARIUM_SIGN_IDENTITY" >&2
  exit 1
fi

[ "${BEAMARIUM_SKIP_BUILD:-}" = 1 ] || sh "$shell/scripts/bundle-macos.sh"
sh "$shell/scripts/check-bundle-links.sh" "$app"
[ -z "$identity" ] || sh "$shell/scripts/sign-macos.sh" "$app" "$identity"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
mkdir -p "$out"
rm -f "$dmg" "$dmg.sha256"
hdiutil create -quiet -volname Beamarium -srcfolder "$stage" -fs HFS+ -format UDZO "$dmg"
[ -z "$identity" ] || codesign --timestamp --sign "$identity" "$dmg"

if [ -n "$notarize" ]; then
  notary() {
    if [ -n "${NOTARY_PROFILE:-}" ]; then
      xcrun notarytool "$@" --keychain-profile "$NOTARY_PROFILE"
    else
      xcrun notarytool "$@" \
        --key "$NOTARY_KEY_FILE" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER_ID"
    fi
  }
  result="$stage/notary.plist"
  notary submit "$dmg" --wait --timeout 30m --output-format plist > "$result" || cat "$result"
  status=$(/usr/libexec/PlistBuddy -c "Print status" "$result" || true)
  if [ "$status" != Accepted ]; then
    echo "Apple did not notarize the DMG: ${status:-no answer}" >&2
    id=$(/usr/libexec/PlistBuddy -c "Print id" "$result" || true)
    [ -z "$id" ] || notary log "$id" >&2
    exit 1
  fi
  xcrun stapler staple "$dmg"
  spctl --assess --type open --context context:primary-signature --verbose "$dmg"
fi

# The digest comes last, since signing and stapling change the DMG.
(cd "$out" && shasum -a 256 "$(basename "$dmg")" > "$(basename "$dmg").sha256")
echo "$dmg"
