#!/usr/bin/env python3
"""Offline Codex stand-in: the merge queue integration test must never launch it."""
from pathlib import Path
import subprocess
import sys
import time
import traceback

root = Path(__file__).resolve().parent


def git(*args, cwd=root):
    return subprocess.check_output(
        ["git", "-c", "user.name=Queue test", "-c", "user.email=test@example.invalid", *args],
        cwd=cwd, text=True, stderr=subprocess.STDOUT,
    ).strip()


def run():
    if sys.argv[1:] == ["setup"]:
        git("init", "--bare", "-b", "main", "upstream")
        git("clone", "upstream", "repo")
        git("commit", "--allow-empty", "-m", "base", cwd=root / "repo")
        git("push", "origin", "HEAD:main", cwd=root / "repo")
        git("remote", "rename", "origin", "production", cwd=root / "repo")
        git("worktree", "add", "-b", "feature", root / "topic", cwd=root / "repo")
        git("commit", "--allow-empty", "-m", "submission", cwd=root / "topic")
        return
    if "app-server" not in sys.argv:
        time.sleep(20)
        return
    # The mechanical queue lands clean, passing work without any language model.
    raise AssertionError(f"Unexpected agent launch: {sys.argv}")


try:
    run()
except Exception:
    (root / "fixture-error").write_text(traceback.format_exc())
    raise
