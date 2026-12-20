#!/bin/bash
# Assemble and sign Agency.app from a built executable.
#
#   scripts/bundle-macos.sh EXECUTABLE DESTINATION.app SIGNING_IDENTITY
#
# The identity is a certificate's name or hash, or - to sign ad hoc.
# scripts/install-macos.sh and the release workflow both use this.
set -euo pipefail

[[ $# == 3 ]] || { echo "Usage: $0 EXECUTABLE DESTINATION.app SIGNING_IDENTITY" >&2; exit 2; }
agency_binary="$1"
agency_bundle="$2"
agency_identity="$3"
agency_root="$(cd "$(dirname "$0")/.." && pwd)"
[[ -x "$agency_binary" ]] || { echo "Build the app first: $agency_binary is missing." >&2; exit 1; }
[[ ! -e "$agency_bundle" ]] || { echo "$agency_bundle already exists." >&2; exit 1; }
agency_build_info="$("$agency_binary" --build-info)"
agency_version="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["version"])' "$agency_build_info")"

agency_icons="$agency_root/target/macos"
agency_iconset="$agency_icons/Agency.iconset"
mkdir -p "$agency_iconset"
for agency_size in 16 32 128 256 512; do
    sips -z "$agency_size" "$agency_size" "$agency_root/assets/agency-icon.png" --out "$agency_iconset/icon_${agency_size}x${agency_size}.png" >/dev/null
    agency_retina=$((agency_size * 2))
    sips -z "$agency_retina" "$agency_retina" "$agency_root/assets/agency-icon.png" --out "$agency_iconset/icon_${agency_size}x${agency_size}@2x.png" >/dev/null
done
iconutil -c icns "$agency_iconset" -o "$agency_icons/Agency.icns"

agency_contents="$agency_bundle/Contents"
agency_backend="$agency_contents/Helpers/Agency Backend.app"
mkdir -p "$agency_contents/MacOS" "$agency_contents/Resources" "$agency_backend/Contents/MacOS"
install -m 755 "$agency_binary" "$agency_backend/Contents/MacOS/agency-backend"
install -m 644 "$agency_root/packaging/macos/Backend-Info.plist" "$agency_backend/Contents/Info.plist"
codesign --force --options runtime --sign "$agency_identity" "$agency_backend"
codesign --verify --strict "$agency_backend"
install -m 755 "$agency_binary" "$agency_contents/MacOS/agency"
printf '%s\n' "$agency_build_info" > "$agency_contents/Resources/agency-build.json"
install -m 644 "$agency_root/packaging/macos/Info.plist" "$agency_contents/Info.plist"
for agency_key in CFBundleShortVersionString CFBundleVersion; do
    /usr/libexec/PlistBuddy -c "Set :$agency_key $agency_version" "$agency_contents/Info.plist"
done
install -m 644 "$agency_icons/Agency.icns" "$agency_contents/Resources/Agency.icns"
codesign --force --sign "$agency_identity" "$agency_bundle"
codesign --verify --strict --deep "$agency_bundle"
