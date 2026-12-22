"""Exercise Forkyard startup from a real background launchd job in an empty workspace."""
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import time
import uuid


def verify(binary, root):
    label = f"ai.forkyard.test-priority.{uuid.uuid4()}"
    domain = f"gui/{os.getuid()}"
    plist = root / "launcher.plist"
    receipt = root / "exit"
    job = {
        "Label": label,
        "ProcessType": "Background",
        "RunAtLoad": True,
        "ProgramArguments": [
            "/bin/sh", "-c",
            '/bin/ps -o pri= -p $$ > "$1/priority"\n'
            '"$2" backend start --data-dir "$1"\n'
            'echo $? > "$1/exit.tmp" && /bin/mv "$1/exit.tmp" "$1/exit"',
            "launcher", str(root), str(binary),
        ],
        "StandardErrorPath": str(root / "launcher.log"),
    }
    plist.write_bytes(plistlib.dumps(job))
    subprocess.run(["/bin/launchctl", "bootstrap", domain, plist], check=True)
    try:
        deadline = time.monotonic() + 90
        while not receipt.exists():
            if time.monotonic() >= deadline:
                raise TimeoutError("Background launcher did not finish")
            time.sleep(0.1)
        if receipt.read_text().strip() != "0":
            raise RuntimeError((root / "launcher.log").read_text())
        background = int((root / "priority").read_text())
        priorities = {}
        for role in ("backend", "session-host"):
            pid = json.loads((root / role / "endpoint.json").read_bytes())["pid"]
            priorities[role] = int(subprocess.check_output(["/bin/ps", "-o", "pri=", "-p", str(pid)]))
        print(f"Background launcher priority {background}, service priorities {priorities}")
        if min(priorities.values()) <= background:
            raise AssertionError("A terminal service inherited background scheduling")
    finally:
        subprocess.run(["/bin/launchctl", "bootout", f"{domain}/{label}"], check=True)
        if (root / "backend/endpoint.json").exists():
            subprocess.run([binary, "backend", "stop-all", "--data-dir", root], check=True)
        elif (root / "session-host/endpoint.json").exists():
            subprocess.run([binary, "host", "stop", "--data-dir", root], check=True)
        deadline = time.monotonic() + 15
        while any((root / role / "endpoint.json").exists() for role in ("backend", "session-host")):
            if time.monotonic() >= deadline:
                raise TimeoutError("Test services did not stop")
            time.sleep(0.1)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="forkyard priority ") as directory:
        verify(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
