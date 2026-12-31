"""Pass the locally notarized ZIP to the public Release workflow."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

REPO = "ehynds2077/forkyard-ai"


def api(path, data=None):
    command = ["gh", "api", f"repos/{REPO}/{path}"]
    if data is not None:
        command += ["--method", "POST", "--input", "-"]
    body = json.dumps(data).encode() if data is not None else None
    return json.loads(subprocess.check_output(command, input=body))


def digest(file):
    checksum = hashlib.sha256()
    with file.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(block)
    return checksum.hexdigest()


def check_draft(draft, tag, allowed):
    if not draft["draft"] or draft["tag_name"] != tag or draft["prerelease"]:
        sys.exit("Expected an unpublished draft for the release tag.")
    assets = {asset["name"]: asset for asset in draft["assets"]}
    if len(assets) != len(draft["assets"]) or assets.keys() - set(allowed):
        sys.exit("Unexpected draft assets. Inspect the draft before continuing.")
    return assets


def check_asset(assets, name, expected):
    asset = assets.get(name, {})
    if asset.get("state") != "uploaded" or asset.get("digest") != f"sha256:{expected}":
        sys.exit(f"Missing or mismatched draft asset {name}.")
    return asset["id"]


def stage(tag, package):
    # Only the private publisher invokes this step, after verifying the ZIP.
    checksum = digest(package)
    matches = [r for r in api("releases?per_page=100") if r["tag_name"] == tag]
    if len(matches) > 1:
        sys.exit("Multiple releases for this tag. Inspect the drafts before continuing.")
    if matches:
        draft = matches[0]
    else:
        notes = subprocess.check_output(["git", "log", "-1", "--format=%b", os.environ["GITHUB_SHA"]], text=True)
        draft = api("releases", dict(tag_name=tag, name=f"Forkyard {tag}", body=notes, draft=True,
                                     target_commitish=os.environ["GITHUB_SHA"]))
    assets = check_draft(draft, tag, [package.name])
    if package.name not in assets:
        subprocess.run(["gh", "release", "upload", tag, str(package), "--repo", REPO], check=True)
        assets = check_draft(api(f"releases/{draft['id']}"), tag, [package.name])
    check_asset(assets, package.name, checksum)
    inputs = dict(draft_id=str(draft["id"]), mac_sha256=checksum)
    run = api("actions/workflows/release.yml/dispatches", dict(ref=tag, inputs=inputs, return_run_details=True))
    print(run["html_url"], flush=True)
    subprocess.run(["gh", "run", "watch", str(run["workflow_run_id"]), "--repo", REPO,
                    "--interval", "15", "--exit-status"], check=True)
    published = api(f"releases/{draft['id']}")
    if published["draft"] or published["tag_name"] != tag:
        sys.exit("Workflow ended without publishing the expected release.")
    check_asset({a["name"]: a for a in published["assets"]}, package.name, checksum)
    print(published["html_url"])


def workflow(mode, tag, mac, windows):
    draft_id = os.environ["DRAFT_ID"]
    expected = os.environ["MAC_SHA256"]
    if not re.fullmatch(r"[1-9][0-9]*", draft_id) or not re.fullmatch("[0-9a-f]{64}", expected):
        sys.exit("Invalid release workflow inputs.")
    endpoint = f"releases/{draft_id}"
    allowed = [mac.name, windows.name, "SHA256SUMS.txt"]
    assets = check_draft(api(endpoint), tag, allowed)
    asset_id = check_asset(assets, mac.name, expected)
    if mode == "download":
        mac.parent.mkdir(exist_ok=True)
        with mac.open("xb") as output:
            subprocess.run(["gh", "api", f"repos/{REPO}/releases/assets/{asset_id}",
                            "-H", "Accept: application/octet-stream"], stdout=output, check=True)
    if digest(mac) != expected:
        sys.exit("Mac ZIP differs from the verified local build.")
    if mode == "download":
        return

    sums = mac.parent / "SHA256SUMS.txt"
    sums.write_text(f"{expected}  {mac.name}\n{digest(windows)}  {windows.name}\n")
    # A retry may have already uploaded either file. Never overwrite one.
    pending = []
    for file in [windows, sums]:
        if file.name in assets:
            check_asset(assets, file.name, digest(file))
        else:
            pending.append(str(file))
    if pending:
        subprocess.run(["gh", "release", "upload", tag, *pending, "--repo", REPO], check=True)
    assets = check_draft(api(endpoint), tag, allowed)
    for file in [mac, windows, sums]:
        check_asset(assets, file.name, digest(file))
    check_tag(tag)
    subprocess.run(["gh", "api", "--silent", "-X", "PATCH", f"repos/{REPO}/{endpoint}",
                    "-F", "draft=false"], check=True)


def check_tag(tag):
    if api(f"git/ref/tags/{tag}")["object"]["sha"] != os.environ["GITHUB_SHA"]:
        sys.exit("The public release tag moved.")


def main(mode, tag):
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag):
        sys.exit("Invalid release tag.")
    check_tag(tag)
    prefix = f"Forkyard-{tag[1:]}-"
    mac = prefix + "macos.zip"
    if mode == "stage":
        stage(tag, Path("target/mac-release") / tag / "dist" / mac)
    elif mode in ("download", "publish"):
        workflow(mode, tag, Path("dist") / mac, Path("dist") / (prefix + "windows-x64.zip"))
    else:
        sys.exit("Expected stage, download or publish.")


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
