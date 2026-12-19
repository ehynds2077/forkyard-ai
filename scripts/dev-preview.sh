#!/bin/bash
# Bootstrap the preview command directly from a fresh source checkout.
set -euo pipefail
agency_source="$(cd "$(dirname "$0")/.." && pwd)"
[[ "$(uname -s)" == Darwin ]] || { echo "The packaged preview requires macOS." >&2; exit 1; }
cd "$agency_source"
cargo build --locked -p agency-desktop --bin agency --target-dir "$agency_source/target"
exec "$agency_source/target/debug/agency" dev "$agency_source" --no-build "$@"
