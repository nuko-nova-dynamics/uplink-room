#!/usr/bin/env bash
# Packages the Rust app for macOS (Apple silicon): `Uplink Room.app` with the uplink,
# uplink-bridge and uplink-notetaker programs beside the app in Contents/MacOS (with launchers at the
# Electron app's Contents/Resources/bin paths), in a dmg for first
# installs and a zip for updates (Squirrel.Mac takes only a zip).
#
#   packaging/macos/package.sh <version> <folder with the release binaries> <dist folder>
#
# With SIGN_IDENTITY (a Developer ID Application identity in a keychain on the search list) every
# program, the app and the dmg are signed with the hardened runtime. With APPLE_API_KEY (the .p8
# file's path), APPLE_API_KEY_ID and APPLE_API_ISSUER as well, the app and the dmg are notarized and
# stapled. Without SIGN_IDENTITY (pull requests) the app is signed ad hoc and nothing is notarized.
#
# An installed Electron app (0.2.x) updates into this one through the zip: Squirrel.Mac installs it
# only when the new app meets the running app's designated requirement, so the bundle id stays
# com.nukonovadynamics.uplinkroom and the release must be signed by the same Developer ID team.
set -euo pipefail

version=$1
bin=$2
dist=$3
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
app="$work/Uplink Room.app"
identity=${SIGN_IDENTITY:-}

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$dist"
cp "$bin/uplink-app" "$app/Contents/MacOS/Uplink Room"
for name in uplink uplink-bridge uplink-notetaker; do
  cp "$bin/$name" "$app/Contents/MacOS/$name"
done
# The Electron app kept its commands in Contents/Resources/bin, and PATH links and agent settings
# made with it still point there, so small launchers stay at those paths.
mkdir -p "$app/Contents/Resources/bin"
for name in uplink uplink-bridge; do
  printf '#!/bin/sh\nexec "$(dirname "$(readlink -f "$0")")/../../MacOS/%s" "$@"\n' "$name" \
    > "$app/Contents/Resources/bin/$name"
done
printf '#!/bin/sh\nexec "$(dirname "$(readlink -f "$0")")/../../MacOS/uplink" mcp "$@"\n' \
  > "$app/Contents/Resources/bin/uplink-mcp"
chmod 755 "$app/Contents/Resources/bin/"*
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

iconset="$work/icon.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$here/../icon.png" --out "$iconset/icon_${size}x${size}.png" > /dev/null
  sips -z $((size * 2)) $((size * 2)) "$here/../icon.png" --out "$iconset/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/icon.icns"

sign() {
  if [ -n "$identity" ]; then
    codesign --force --timestamp --options runtime --entitlements "$here/entitlements.plist" --sign "$identity" "$@"
  else
    codesign --force --options runtime --entitlements "$here/entitlements.plist" --sign - "$@"
  fi
}
# The programs inside first, then the app, whose seal covers them.
for name in uplink uplink-bridge uplink-notetaker; do
  sign "$app/Contents/MacOS/$name"
done
sign "$app"
codesign --verify --deep --strict --verbose=2 "$app"

notarize() {
  local result="$work/notarization.plist"
  xcrun notarytool submit "$1" --key "$APPLE_API_KEY" --key-id "$APPLE_API_KEY_ID" \
    --issuer "$APPLE_API_ISSUER" --wait --output-format plist > "$result"
  local status
  status=$(plutil -extract status raw -o - "$result")
  if [ "$status" != Accepted ]; then
    echo "Notarizing $(basename "$1") ended $status:"
    xcrun notarytool log "$(plutil -extract id raw -o - "$result")" --key "$APPLE_API_KEY" \
      --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER" || true
    exit 1
  fi
}
notarizing=false
if [ -n "$identity" ] && [ -n "${APPLE_API_KEY:-}" ]; then
  notarizing=true
fi

if $notarizing; then
  ditto -c -k --keepParent "$app" "$work/notarize.zip"
  notarize "$work/notarize.zip"
  xcrun stapler staple "$app"
fi

# The update zip holds the stapled app at its top level, as Squirrel.Mac expects.
ditto -c -k --sequesterRsrc --keepParent "$app" "$dist/Uplink-Room-$version-mac-arm64.zip"

dmg="$dist/Uplink-Room-$version-mac-arm64.dmg"
stage="$work/dmg"
mkdir "$stage"
ditto "$app" "$stage/Uplink Room.app"
ln -s /Applications "$stage/Applications"
hdiutil create -volname "Uplink Room" -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$dmg"
if [ -n "$identity" ]; then
  codesign --force --timestamp --sign "$identity" "$dmg"
fi
if $notarizing; then
  notarize "$dmg"
  xcrun stapler staple "$dmg"
fi
rm -rf "$work"
ls -l "$dist"
