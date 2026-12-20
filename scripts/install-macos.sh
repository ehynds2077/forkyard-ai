#!/bin/bash
# Build/update the same Applications bundle so existing Dock shortcuts keep working.
set -euo pipefail

agency_root="$(cd "$(dirname "$0")/.." && pwd)"
agency_destination="/Applications/Agency.app"
agency_profile="release"
agency_build=true
while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug) agency_profile="debug"; shift ;;
        --no-build) agency_build=false; shift ;;
        --destination) agency_destination="${2:?Missing destination app path}"; shift 2 ;;
        *) echo "Usage: $0 [--debug] [--no-build] [--destination /path/Agency.app]" >&2; exit 2 ;;
    esac
done
[[ "$(uname -s)" == Darwin ]] || { echo "This installer requires macOS." >&2; exit 1; }
[[ "$agency_destination" == /*.app ]] || { echo "Destination must be an absolute .app path." >&2; exit 1; }
cd "$agency_root"
if [[ "$agency_build" == true ]]; then
    if [[ "$agency_profile" == release ]]; then
        cargo build --release -p agency-desktop
    else
        cargo build -p agency-desktop
    fi
fi
agency_binary="$agency_root/target/$agency_profile/agency"
[[ -x "$agency_binary" ]] || { echo "Build the app before using --no-build." >&2; exit 1; }
# Production must come from one committed revision, including when reusing a
# build. This prevents one worktree's partial build replacing another's edits.
agency_build_info="$("$agency_binary" --build-info)"
if [[ "$agency_destination" == /Applications/Agency.app ]]; then
    [[ -z "$(git status --porcelain --untracked-files=all)" ]] || { echo "Commit the reconciled source before installing production. Use a Preview destination for uncommitted builds." >&2; exit 1; }
    agency_expected_commit="$(git rev-parse HEAD)"
    python3 -c 'import json,sys; i=json.loads(sys.argv[1]); assert not i["dirty"] and i["commit"] == sys.argv[2], "Rebuild production from the current clean commit"' "$agency_build_info" "$agency_expected_commit"
    for agency_main_ref in refs/heads/main refs/remotes/origin/main; do
        if git show-ref --verify --quiet "$agency_main_ref"; then
            git merge-base --is-ancestor "$agency_main_ref" "$agency_expected_commit" || { echo "Reconcile $agency_main_ref into this checkout before installing production." >&2; exit 1; }
        fi
    done
fi
agency_identity="${AGENCY_CODESIGN_IDENTITY:-}"
if [[ -e "$agency_destination" ]]; then
    agency_existing_id="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$agency_destination/Contents/Info.plist")"
    [[ "$agency_existing_id" == dev.agency.desktop ]] || { echo "Destination belongs to a different app." >&2; exit 1; }
    if [[ -z "$agency_identity" ]]; then
        # Keep using the same certificate on upgrades, including when another
        # signing identity has since been added to the login keychain.
        agency_identity="$(awk '/^Authority=/ {sub(/^Authority=/,""); print; exit}' < <(codesign -dv --verbose=2 "$agency_destination" 2>&1))"
    fi
fi
if [[ -z "$agency_identity" ]]; then
    agency_development_ids="$(security find-identity -v -p codesigning | awk '/"Apple Development: / {print $2}')"
    case "$agency_development_ids" in
        '')
            agency_identity="-"
            echo "Using ad-hoc signing. Keychain approvals may need renewal after updates." >&2 ;;
        *$'\n'*)
            agency_identity="-"
            echo "Using ad-hoc signing. Set AGENCY_CODESIGN_IDENTITY to choose an Apple Development certificate for persistent Keychain approval." >&2 ;;
        *)
            agency_identity="$agency_development_ids" ;;
    esac
fi

# Sign both bundles before touching the installed contents. A signing error
# (e.g. a locked identity) must leave the previous installation usable.
mkdir -p "$(dirname "$agency_destination")"
agency_stage="$(mktemp -d "$(dirname "$agency_destination")/.agency-install.XXXXXXXX")"
trap 'rm -rf "$agency_stage"' EXIT
agency_bundle="$agency_stage/Agency.app"
"$agency_root/scripts/bundle-macos.sh" "$agency_binary" "$agency_bundle" "$agency_identity"

# Keep the top-level bundle (and its Dock aliases) while atomically publishing
# matching GUI and backend executables, plists and signatures.
python3 - "$agency_bundle" "$agency_destination" <<'PY'
import ctypes
import os
import sys

source, destination = map(os.fsencode, sys.argv[1:])
if os.path.exists(destination):
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renamex_np(source + b"/Contents", destination + b"/Contents", 0x2):  # RENAME_SWAP
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), destination)
else:
    os.rename(source, destination)
PY
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$agency_destination"
if [[ "$agency_destination" == /Applications/Agency.app ]]; then
    agency_cli="$HOME/.local/bin/agency"
    if [[ ! -e "$agency_cli" && ! -L "$agency_cli" ]] || grep -q '^# Agency CLI launcher$' "$agency_cli" 2>/dev/null; then
        mkdir -p "$(dirname "$agency_cli")"
        install -m 755 scripts/agency "$agency_cli"
        echo "Installed command: $agency_cli"
    else
        echo "Kept the existing $agency_cli; it is not Agency's launcher." >&2
    fi
fi
echo "Installed $agency_destination ($agency_profile). Quit and reopen Agency to use the update."
