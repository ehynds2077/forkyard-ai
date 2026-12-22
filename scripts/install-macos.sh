#!/bin/bash
# Build/update the same Applications bundle so existing Dock shortcuts keep working.
set -euo pipefail

forkyard_root="$(cd "$(dirname "$0")/.." && pwd)"
forkyard_destination="/Applications/Forkyard.app"
forkyard_profile="release"
forkyard_build=true
while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug) forkyard_profile="debug"; shift ;;
        --no-build) forkyard_build=false; shift ;;
        --destination) forkyard_destination="${2:?Missing destination app path}"; shift 2 ;;
        *) echo "Usage: $0 [--debug] [--no-build] [--destination /path/Forkyard.app]" >&2; exit 2 ;;
    esac
done
[[ "$(uname -s)" == Darwin ]] || { echo "This installer requires macOS." >&2; exit 1; }
[[ "$forkyard_destination" == /*.app ]] || { echo "Destination must be an absolute .app path." >&2; exit 1; }
cd "$forkyard_root"
if [[ "$forkyard_build" == true ]]; then
    if [[ "$forkyard_profile" == release ]]; then
        cargo build --release -p forkyard-desktop
    else
        cargo build -p forkyard-desktop
    fi
fi
forkyard_binary="$forkyard_root/target/$forkyard_profile/forkyard"
[[ -x "$forkyard_binary" ]] || { echo "Build the app before using --no-build." >&2; exit 1; }
# Production must come from one committed revision, including when reusing a
# build. This prevents one worktree's partial build replacing another's edits.
forkyard_build_info="$("$forkyard_binary" --build-info)"
if [[ "$forkyard_destination" == /Applications/Forkyard.app ]]; then
    [[ -z "$(git status --porcelain --untracked-files=all)" ]] || { echo "Commit the reconciled source before installing production. Use a Preview destination for uncommitted builds." >&2; exit 1; }
    forkyard_expected_commit="$(git rev-parse HEAD)"
    python3 -c 'import json,sys; i=json.loads(sys.argv[1]); assert not i["dirty"] and i["commit"] == sys.argv[2], "Rebuild production from the current clean commit"' "$forkyard_build_info" "$forkyard_expected_commit"
    for forkyard_main_ref in refs/heads/main refs/remotes/origin/main; do
        if git show-ref --verify --quiet "$forkyard_main_ref"; then
            git merge-base --is-ancestor "$forkyard_main_ref" "$forkyard_expected_commit" || { echo "Reconcile $forkyard_main_ref into this checkout before installing production." >&2; exit 1; }
        fi
    done
fi
forkyard_identity="${FORKYARD_CODESIGN_IDENTITY:-}"
if [[ -e "$forkyard_destination" ]]; then
    forkyard_existing_id="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$forkyard_destination/Contents/Info.plist")"
    [[ "$forkyard_existing_id" == ai.forkyard.desktop ]] || { echo "Destination belongs to a different app." >&2; exit 1; }
    if [[ -z "$forkyard_identity" ]]; then
        # Keep using the same certificate on upgrades, including when another
        # signing identity has since been added to the login keychain.
        forkyard_identity="$(awk '/^Authority=/ {sub(/^Authority=/,""); print; exit}' < <(codesign -dv --verbose=2 "$forkyard_destination" 2>&1))"
    fi
fi
if [[ -z "$forkyard_identity" ]]; then
    forkyard_development_ids="$(security find-identity -v -p codesigning | awk '/"Apple Development: / {print $2}')"
    case "$forkyard_development_ids" in
        '')
            forkyard_identity="-"
            echo "Using ad-hoc signing. Keychain approvals may need renewal after updates." >&2 ;;
        *$'\n'*)
            forkyard_identity="-"
            echo "Using ad-hoc signing. Set FORKYARD_CODESIGN_IDENTITY to choose an Apple Development certificate for persistent Keychain approval." >&2 ;;
        *)
            forkyard_identity="$forkyard_development_ids" ;;
    esac
fi

# Sign both bundles before touching the installed contents. A signing error
# (e.g. a locked identity) must leave the previous installation usable.
mkdir -p "$(dirname "$forkyard_destination")"
forkyard_stage="$(mktemp -d "$(dirname "$forkyard_destination")/.forkyard-install.XXXXXXXX")"
trap 'rm -rf "$forkyard_stage"' EXIT
forkyard_bundle="$forkyard_stage/Forkyard.app"
"$forkyard_root/scripts/bundle-macos.sh" "$forkyard_binary" "$forkyard_bundle" "$forkyard_identity"

# Keep the top-level bundle (and its Dock aliases) while atomically publishing
# matching GUI and backend executables, plists and signatures.
python3 - "$forkyard_bundle" "$forkyard_destination" <<'PY'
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
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$forkyard_destination"
if [[ "$forkyard_destination" == /Applications/Forkyard.app ]]; then
    forkyard_cli="$HOME/.local/bin/forkyard"
    if [[ ! -e "$forkyard_cli" && ! -L "$forkyard_cli" ]] || grep -q '^# Forkyard CLI launcher$' "$forkyard_cli" 2>/dev/null; then
        mkdir -p "$(dirname "$forkyard_cli")"
        install -m 755 scripts/forkyard "$forkyard_cli"
        echo "Installed command: $forkyard_cli"
    else
        echo "Kept the existing $forkyard_cli; it is not Forkyard's launcher." >&2
    fi
    # Forkyard was called Agency. Its app is left for you to remove, and its
    # launcher stays as long as the app does: sessions still running under
    # Agency call it.
    forkyard_earlier_cli="$HOME/.local/bin/agency"
    if [[ -d /Applications/Agency.app ]]; then
        echo "Agency.app is still in /Applications. Forkyard replaces it: move it to the Trash once Forkyard has opened." >&2
    elif grep -q '^# Agency CLI launcher$' "$forkyard_earlier_cli" 2>/dev/null; then
        rm -f "$forkyard_earlier_cli"
        echo "Removed the earlier command: $forkyard_earlier_cli"
    fi
fi
echo "Installed $forkyard_destination ($forkyard_profile). Quit and reopen Forkyard to use the update."
