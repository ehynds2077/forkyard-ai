"""Xcode signing and notarization for scripts/release-macos.sh."""

import datetime
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import time


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def signature(app):
    output = run("codesign", "-dvv", app, stderr=subprocess.PIPE, text=True).stderr
    fields = {}
    for line in output.splitlines():
        key, _, value = line.partition("=")
        fields.setdefault(key, value)  # The first Authority is the leaf certificate.
    return fields


def check_build(binary, version, revision):
    run("lipo", binary, "-verify_arch", "arm64", "x86_64")
    info = json.loads(subprocess.check_output([binary, "--build-info"]))
    if info["dirty"] or (info["version"], info["commit"]) != (version, revision):
        sys.exit("Expected a clean universal build of the public release tag.")


def development_identity():
    team = os.environ.get("FORKYARD_TEAM_ID", "")
    installed = Path("/Applications/Forkyard.app")
    if not team and installed.exists():
        signing = signature(installed)
        if signing.get("Identifier") == "ai.forkyard.desktop":
            team = signing.get("TeamIdentifier", "")
    if not re.fullmatch(r"[A-Z0-9]{10}", team):
        sys.exit("Set FORKYARD_TEAM_ID to the Apple Developer team to use for distribution.")
    identities = subprocess.check_output(["security", "find-identity", "-v", "-p", "codesigning"], text=True)
    choices = re.findall(r'([0-9A-Fa-f]{40}) "Apple Development: ', identities)
    identity = os.environ.get("FORKYARD_DEVELOPMENT_IDENTITY")
    if not identity and len(choices) == 1:
        identity = choices[0]
    if identity not in choices:
        sys.exit("Select a valid Apple Development fingerprint with FORKYARD_DEVELOPMENT_IDENTITY.")
    return team, identity


def prepare(build, stage, version, revision):
    team, identity = development_identity()
    binary = build / "forkyard"
    if not binary.is_file():
        sys.exit("Run scripts/release-macos.sh --build-only first.")
    check_build(binary, version, revision)
    archive = stage / "Forkyard.xcarchive"
    app = archive / "Products/Applications/Forkyard.app"
    run("scripts/bundle-macos.sh", binary, app, identity, "--archive")
    signing = signature(app)
    if signing.get("TeamIdentifier") != team:
        sys.exit("Apple Development identity belongs to a different team. Nothing submitted.")

    # Forkyard is built with Cargo, so supply the archive metadata Xcode
    # normally generates for a native app target.
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    properties = {key: info[key] for key in ("CFBundleIdentifier", "CFBundleVersion", "CFBundleShortVersionString")}
    properties.update(ApplicationPath="Applications/Forkyard.app", Architectures=["arm64", "x86_64"],
                      SigningIdentity=signing["Authority"], Team=team,
                      IconPaths=["Applications/Forkyard.app/Contents/Resources/Forkyard.icns"])
    now = datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None)
    metadata = dict(ApplicationProperties=properties, ArchiveVersion=2, CreationDate=now,
                    Name="Forkyard", SchemeName="Forkyard")
    (archive / "Info.plist").write_bytes(plistlib.dumps(metadata))
    options = dict(method="developer-id", destination="upload", teamID=team, signingStyle="automatic",
                   manageAppVersionAndBuildNumber=False, uploadSymbols=False)
    (stage / "upload.plist").write_bytes(plistlib.dumps(options))
    return archive


def export_approved(archive, destination, wait):
    deadline = time.monotonic() + 3600
    while True:
        result = subprocess.run(
            ["xcodebuild", "-exportNotarizedApp", "-archivePath", archive, "-exportPath", destination],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if result.returncode == 0:
            return
        if not wait or "is processing and not ready for distribution" not in result.stdout:
            sys.exit(result.stdout)
        if time.monotonic() >= deadline:
            sys.exit("Apple is still processing the submission. Keep the archive and resume later.")
        print("Waiting for Apple notarization…", flush=True)
        time.sleep(30)


def finish(archive, stage, version, revision, wait=False):
    if not archive.is_dir():
        sys.exit("Missing Xcode archive. Run --xcode-submit first.")
    metadata = plistlib.loads((archive / "Info.plist").read_bytes())
    team = metadata["ApplicationProperties"]["Team"]
    # Export the exact submission with its ticket. Re-signing would invalidate it.
    export_approved(archive, stage / "export", wait)
    app = stage / "export/Forkyard.app"
    run("chmod", "-R", "a+rX", app)
    package = stage / f"Forkyard-{version}-macos.zip"
    run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, package)
    verify_zip(package, stage / "check", version, revision, team)
    output = archive.parent / "dist" / package.name
    output.parent.mkdir(exist_ok=True)
    package.replace(output)
    run("shasum", "-a", "256", output)


def verify_zip(package, destination, version, revision, team=None):
    run("ditto", "-x", "-k", package, destination)
    extracted = destination / "Forkyard.app"
    if set(destination.iterdir()) != {extracted} or extracted.is_symlink():
        sys.exit("Expected only Forkyard.app in the Mac ZIP.")
    run("codesign", "--verify", "--strict", "--deep", "--all-architectures", extracted)
    run("xcrun", "stapler", "validate", extracted)
    run("syspolicy_check", "distribution", extracted)
    run("spctl", "--assess", "--type", "execute", "--verbose=2", extracted)
    info = json.loads((extracted / "Contents/Resources/forkyard-build.json").read_bytes())
    if info["dirty"] or (info["version"], info["commit"]) != (version, revision):
        sys.exit("The signed Mac build does not match the release tag.")
    # CI checks signed metadata without executing anything from a release asset.
    local = team is not None
    for bundle, executable, identifier in [
        (extracted, "forkyard", "ai.forkyard.desktop"),
        (extracted / "Contents/Helpers/Forkyard Backend.app", "forkyard-backend", "ai.forkyard.backend"),
    ]:
        signing = signature(bundle)
        if team is None:
            team = signing["TeamIdentifier"]
        if (signing.get("Identifier") != identifier or signing.get("TeamIdentifier") != team
                or not signing.get("Timestamp")
                or not signing.get("Authority", "").startswith("Developer ID Application: ")):
            sys.exit(f"Unexpected signing identity for {bundle.name}.")
        binary = bundle / "Contents/MacOS" / executable
        if local:
            check_build(binary, version, revision)
        else:
            run("lipo", binary, "-verify_arch", "arm64", "x86_64")


def select_xcode():
    if os.environ.get("DEVELOPER_DIR"):
        return
    selected = Path(subprocess.check_output(["xcode-select", "-p"], text=True).strip())
    if (selected / "usr/bin/xcodebuild").is_file():
        return
    installs = list(Path("/Applications").glob("Xcode*.app/Contents/Developer"))
    if len(installs) != 1:
        sys.exit("Set DEVELOPER_DIR to the full Xcode installation's Contents/Developer folder.")
    os.environ["DEVELOPER_DIR"] = str(installs[0])


def main(mode, directory=None, version=None, revision=None):
    select_xcode()
    if mode == "--xcode-check":
        development_identity()
        run("xcrun", "--find", "stapler")
        run("xcodebuild", "-version")
        return
    if mode == "--verify-zip":
        with tempfile.TemporaryDirectory() as folder:
            return verify_zip(Path(directory), Path(folder) / "check", version, revision)
    build = Path(directory)
    archive = build / "Forkyard.xcarchive"
    with tempfile.TemporaryDirectory(dir=build) as folder:
        stage = Path(folder)
        if mode == "--xcode-finish":
            return finish(archive, stage, version, revision)
        if mode not in ("--xcode", "--xcode-submit"):
            sys.exit("Use scripts/release-macos.sh --xcode.")
        if mode == "--xcode-submit" and archive.exists():
            sys.exit("Archive already exists. Check --xcode-finish before moving it aside to retry.")
        if not archive.exists():
            if mode == "--xcode":
                run("scripts/release-macos.sh", "--build-only")
            prepare(build, stage, version, revision).rename(archive)
            run("xcodebuild", "-exportArchive", "-archivePath", archive, "-exportPath", stage / "upload",
                "-exportOptionsPlist", stage / "upload.plist", "-allowProvisioningUpdates")
            print("Submitted to Apple.", flush=True)
        if mode == "--xcode":
            team, _ = development_identity()
            if plistlib.loads((archive / "Info.plist").read_bytes())["ApplicationProperties"]["Team"] != team:
                sys.exit("The existing archive is for a different Apple Developer team.")
            package = build / "dist" / f"Forkyard-{version}-macos.zip"
            if package.exists():
                return verify_zip(package, stage / "check", version, revision, team)
            finish(archive, stage, version, revision, wait=True)


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
