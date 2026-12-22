#!/bin/bash
set -euo pipefail
forkyard_root="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
forkyard_libraries=()
for forkyard_arch in $ARCHS; do
    case "$PLATFORM_NAME/$forkyard_arch" in
        iphoneos/arm64) forkyard_target=aarch64-apple-ios ;;
        iphonesimulator/arm64) forkyard_target=aarch64-apple-ios-sim ;;
        iphonesimulator/x86_64) forkyard_target=x86_64-apple-ios ;;
        *) echo "Unsupported Rust pairing target: $PLATFORM_NAME/$forkyard_arch" >&2; exit 1 ;;
    esac
    cargo build --manifest-path "$forkyard_root/Cargo.toml" --locked --release -p forkyard-pairing --features ffi --target "$forkyard_target" --target-dir "$forkyard_root/target/ios-rust"
    forkyard_libraries+=("$forkyard_root/target/ios-rust/$forkyard_target/release/libforkyard_pairing.a")
done
mkdir -p "$BUILT_PRODUCTS_DIR"
xcrun lipo -create "${forkyard_libraries[@]}" -output "$BUILT_PRODUCTS_DIR/libforkyard_pairing.a"
