#!/bin/bash
# Build a public tag in isolation. Use Xcode for a notarized app in a ZIP
# or a local Developer ID identity and notarytool profile for a signed DMG.
set -euo pipefail
cd "$(dirname "$0")/.."

mode=${1:-release}
case "$mode" in
    release|--check|--build-only|--package-only|--xcode-check|--xcode|--xcode-submit|--xcode-finish) ;;
    *) echo "Usage: $0 [--check|--build-only|--package-only|--xcode-check|--xcode|--xcode-submit|--xcode-finish]" >&2; exit 2 ;;
esac
[[ $# -le 1 && "$(uname -s)" == Darwin ]] || { echo "This command requires macOS and at most one option." >&2; exit 2; }
version="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 1
tag="v$version"
repo=https://github.com/ehynds2077/forkyard-ai.git
build="$PWD/target/mac-release/$tag"
binary="$build/forkyard"
profile="${FORKYARD_NOTARY_PROFILE:-forkyard}"
identity="${FORKYARD_CODESIGN_IDENTITY:-}"
credentials=(--keychain-profile "$profile")
if [[ -n "${FORKYARD_NOTARY_KEYCHAIN:-}" ]]; then
    credentials+=(--keychain "$FORKYARD_NOTARY_KEYCHAIN")
fi

check_signing() {
    xcrun --find notarytool >/dev/null
    xcrun --find stapler >/dev/null
    local identities
    identities="$(security find-identity -v -p codesigning | awk -F'"' -v choice="$identity" '
        $2 ~ /^Developer ID Application: / {
            split($1, fields, " ")
            if (!choice || choice == $2 || choice == fields[2]) print fields[2]
        }')"
    if [[ -z "$identities" ]]; then
        echo "No matching Developer ID Application certificate with private key. Check Xcode → Settings → Accounts → Manage Certificates." >&2
        return 1
    elif [[ "$identities" == *$'\n'* ]]; then
        echo "Select one Developer ID Application certificate by setting FORKYARD_CODESIGN_IDENTITY to its fingerprint." >&2
        return 1
    fi
    identity="$identities"
    xcrun notarytool history "${credentials[@]}" --output-format json >/dev/null
    echo "Developer ID Application and notarization credentials are ready."
}

if [[ "$mode" == --xcode-check ]]; then
    exec python3 scripts/release-xcode.py --xcode-check
elif [[ "$mode" == release || "$mode" == --check || "$mode" == --package-only ]]; then
    check_signing
    if [[ "$mode" == --check ]]; then exit 0; fi
fi

mkdir -p "$build"
revision="$(git ls-remote --exit-code --refs "$repo" "refs/tags/$tag" | cut -f1)"
[[ -n "$revision" && "$revision" == "${GITHUB_SHA:-$revision}" ]] || { echo "Unexpected release commit for $tag" >&2; exit 1; }
if [[ "$mode" == --xcode || "$mode" == --xcode-* ]]; then
    exec python3 scripts/release-xcode.py "$mode" "$build" "$version" "$revision"
fi
stage="$(mktemp -d /private/tmp/forkyard-release.XXXXXXXX)"
trap 'rm -rf "$stage"' EXIT
if [[ "$mode" != --package-only ]]; then
    # The desktop embeds its git revision and source path. Keep the private
    # checkout and its history out of the public binary.
    git clone --quiet --depth 1 --branch "$tag" "$repo" "$stage/source"
    (
        cd "$stage/source"
        [[ "$(git rev-parse HEAD)" == "$revision" ]]
        export RUSTFLAGS="--remap-path-prefix=$HOME=/home/builder"
        export FORKYARD_RELEASE_BUILD=1
        cargo +1.95.0 build --release --locked -p forkyard-desktop --bin forkyard \
            --target-dir "$stage/target" \
            --target aarch64-apple-darwin --target x86_64-apple-darwin
    )
    lipo -create "$stage/target/aarch64-apple-darwin/release/forkyard" \
        "$stage/target/x86_64-apple-darwin/release/forkyard" -output "$stage/forkyard"
    mv "$stage/forkyard" "$binary"
fi
lipo "$binary" -verify_arch arm64 x86_64
"$binary" --build-info | python3 -c '
import json, sys
info = json.load(sys.stdin)
if info["dirty"] or (info["commit"], info["version"]) != tuple(sys.argv[1:]):
    sys.exit("Expected a clean build of the public release tag")
print("Universal binary verified for", info["version"], info["commit"])' "$revision" "$version"
if [[ "$mode" == --build-only ]]; then
    echo "Built $binary. Use --xcode-submit for Xcode signing or --package-only for a local Developer ID."
    exit 0
fi

notarize() {
    local file="$1" log="$2"
    xcrun notarytool submit "$file" "${credentials[@]}" --wait \
        --output-format json > "$log" || { cat "$log" >&2; return 1; }
    python3 - "$log" <<'PY'
import json, sys
with open(sys.argv[1]) as file:
    result = json.load(file)
print("Apple notarization", result["id"], result["status"])
if result["status"] != "Accepted":
    sys.exit("Notarization failed. Check the submission ID with xcrun notarytool log.")
PY
}

app="$stage/image/Forkyard.app"
name="Forkyard-$version-macos.dmg"
dmg="$stage/$name"
scripts/bundle-macos.sh "$binary" "$app" "$identity" --distribution
ditto -c -k --keepParent "$app" "$stage/Forkyard.zip"
notarize "$stage/Forkyard.zip" "$build/app-notarization.json"
xcrun stapler staple "$app"
xcrun stapler validate "$app"
codesign --verify --strict --deep "$app"
syspolicy_check distribution "$app"

# Staple the app before imaging so its ticket survives an offline install.
ln -s /Applications "$stage/image/Applications"
hdiutil create -volname Forkyard -srcfolder "$stage/image" -format UDZO "$dmg"
codesign --sign "$identity" --timestamp "$dmg"
notarize "$dmg" "$build/dmg-notarization.json"
xcrun stapler staple "$dmg"
xcrun stapler validate "$dmg"
codesign --verify --strict "$dmg"
hdiutil verify "$dmg"
spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
mkdir -p "$build/dist"
mv "$dmg" "$build/dist/$name"
shasum -a 256 "$build/dist/$name"
