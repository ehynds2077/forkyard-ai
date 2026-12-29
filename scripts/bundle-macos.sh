#!/bin/bash
# Assemble and sign Forkyard.app from a built executable.
#
#   scripts/bundle-macos.sh EXECUTABLE DESTINATION.app SIGNING_IDENTITY
#
# The identity is a certificate's name or hash, or - to sign ad hoc.
# scripts/install-macos.sh and the release workflow both use this.
set -euo pipefail

[[ $# == 3 ]] || { echo "Usage: $0 EXECUTABLE DESTINATION.app SIGNING_IDENTITY" >&2; exit 2; }
forkyard_binary="$1"
forkyard_bundle="$2"
forkyard_identity="$3"
forkyard_root="$(cd "$(dirname "$0")/.." && pwd)"
[[ -x "$forkyard_binary" ]] || { echo "Build the app first: $forkyard_binary is missing." >&2; exit 1; }
[[ ! -e "$forkyard_bundle" ]] || { echo "$forkyard_bundle already exists." >&2; exit 1; }
forkyard_build_info="$("$forkyard_binary" --build-info)"
forkyard_version="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["version"])' "$forkyard_build_info")"

forkyard_icons="$forkyard_root/target/macos"
forkyard_iconset="$forkyard_icons/Forkyard.iconset"
mkdir -p "$forkyard_iconset"
for forkyard_size in 16 32 128 256 512; do
    sips -z "$forkyard_size" "$forkyard_size" "$forkyard_root/assets/forkyard-icon.png" --out "$forkyard_iconset/icon_${forkyard_size}x${forkyard_size}.png" >/dev/null
    forkyard_retina=$((forkyard_size * 2))
    sips -z "$forkyard_retina" "$forkyard_retina" "$forkyard_root/assets/forkyard-icon.png" --out "$forkyard_iconset/icon_${forkyard_size}x${forkyard_size}@2x.png" >/dev/null
done
iconutil -c icns "$forkyard_iconset" -o "$forkyard_icons/Forkyard.icns"

forkyard_contents="$forkyard_bundle/Contents"
forkyard_backend="$forkyard_contents/Helpers/Forkyard Backend.app"
mkdir -p "$forkyard_contents/MacOS" "$forkyard_contents/Resources" "$forkyard_backend/Contents/MacOS" "$forkyard_backend/Contents/Resources"
install -m 755 "$forkyard_binary" "$forkyard_backend/Contents/MacOS/forkyard-backend"
install -m 644 "$forkyard_root/packaging/macos/Backend-Info.plist" "$forkyard_backend/Contents/Info.plist"
install -m 644 "$forkyard_icons/Forkyard.icns" "$forkyard_backend/Contents/Resources/Forkyard.icns"
codesign --force --options runtime --sign "$forkyard_identity" "$forkyard_backend"
codesign --verify --strict "$forkyard_backend"
install -m 755 "$forkyard_binary" "$forkyard_contents/MacOS/forkyard"
printf '%s\n' "$forkyard_build_info" > "$forkyard_contents/Resources/forkyard-build.json"
install -m 644 "$forkyard_root/packaging/macos/Info.plist" "$forkyard_contents/Info.plist"
for forkyard_key in CFBundleShortVersionString CFBundleVersion; do
    /usr/libexec/PlistBuddy -c "Set :$forkyard_key $forkyard_version" "$forkyard_contents/Info.plist"
done
install -m 644 "$forkyard_icons/Forkyard.icns" "$forkyard_contents/Resources/Forkyard.icns"
codesign --force --sign "$forkyard_identity" "$forkyard_bundle"
codesign --verify --strict --deep "$forkyard_bundle"
