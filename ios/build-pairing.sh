#!/bin/bash
set -euo pipefail
agency_root="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
agency_libraries=()
for agency_arch in $ARCHS; do
    case "$PLATFORM_NAME/$agency_arch" in
        iphoneos/arm64) agency_target=aarch64-apple-ios ;;
        iphonesimulator/arm64) agency_target=aarch64-apple-ios-sim ;;
        iphonesimulator/x86_64) agency_target=x86_64-apple-ios ;;
        *) echo "Unsupported Rust pairing target: $PLATFORM_NAME/$agency_arch" >&2; exit 1 ;;
    esac
    cargo build --manifest-path "$agency_root/Cargo.toml" --locked --release -p agency-pairing --features ffi --target "$agency_target" --target-dir "$agency_root/target/ios-rust"
    agency_libraries+=("$agency_root/target/ios-rust/$agency_target/release/libagency_pairing.a")
done
mkdir -p "$BUILT_PRODUCTS_DIR"
xcrun lipo -create "${agency_libraries[@]}" -output "$BUILT_PRODUCTS_DIR/libagency_pairing.a"
