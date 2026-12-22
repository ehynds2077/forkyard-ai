#!/bin/bash
# Bootstrap the preview command directly from a fresh source checkout.
set -euo pipefail
forkyard_source="$(cd "$(dirname "$0")/.." && pwd)"
[[ "$(uname -s)" == Darwin ]] || { echo "The packaged preview requires macOS." >&2; exit 1; }
cd "$forkyard_source"
cargo build --locked -p forkyard-desktop --bin forkyard --target-dir "$forkyard_source/target"
exec "$forkyard_source/target/debug/forkyard" dev "$forkyard_source" --no-build "$@"
