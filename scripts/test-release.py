"""Exercise the draft handoff without credentials or network access."""

import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch, Mock


def load(name):
    spec = spec_from_file_location(name, Path(__file__).with_name(name + ".py"))
    module = module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


release = load("release-draft")
xcode = load("release-xcode")


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(folder.name)
        self.tag = "v1.2.3"
        self.mac = Path("target/mac-release/v1.2.3/dist/Forkyard-1.2.3-macos.zip")
        self.mac.parent.mkdir(parents=True)
        self.mac.write_bytes(b"notarized")
        self.windows = Path("dist/Forkyard-1.2.3-windows-x64.zip")
        self.draft = dict(id=1, tag_name=self.tag, draft=True, prerelease=False, assets=[], html_url="release")
        self.revision = "a" * 40
        self.submissions = []
        self.patch(patch.dict(os.environ, GITHUB_SHA=self.revision, DRAFT_ID="1", MAC_SHA256=release.digest(self.mac)))
        self.patch(patch.object(release, "api", side_effect=self.api))
        self.patch(patch.object(release.subprocess, "run", side_effect=self.command))
        self.patch(patch.object(release.subprocess, "check_output", return_value="release notes"))

    def patch(self, change):
        self.addCleanup(change.stop)
        return change.start()

    def api(self, path, data=None):
        if path == f"git/ref/tags/{self.tag}":
            return {"object": {"sha": self.revision}}
        if path == "releases?per_page=100":
            return []
        if path == "releases":
            self.assertTrue(data["draft"])
            self.assertEqual(data["target_commitish"], self.revision)
            return self.draft
        if path == "releases/1":
            return self.draft
        if path == "actions/workflows/release.yml/dispatches":
            self.assertEqual(data["ref"], self.tag)
            self.assertEqual(data["inputs"], dict(draft_id="1", mac_sha256=release.digest(self.mac)))
            self.submissions.append(data)
            return dict(html_url="workflow", workflow_run_id=2)
        self.fail(path)

    def command(self, argv, **kwargs):
        if argv[:3] == ["gh", "release", "upload"]:
            for filename in argv[4:argv.index("--repo")]:
                file = Path(filename)
                self.draft["assets"].append(dict(id=3, name=file.name, state="uploaded",
                                                 digest="sha256:" + release.digest(file)))
        elif argv[:3] == ["gh", "run", "watch"]:
            release.main("download", self.tag)
            self.windows.write_bytes(b"windows")
            release.main("publish", self.tag)
        elif argv[:2] == ["gh", "api"] and "PATCH" in argv:
            self.assertIn("draft=false", argv)
            self.draft["draft"] = False
        elif argv[:2] == ["gh", "api"] and argv[2].endswith("/assets/3"):
            kwargs["stdout"].write(self.mac.read_bytes())
        else:
            self.fail(argv)

    def test_release(self):
        release.main("stage", self.tag)
        self.assertFalse(self.draft["draft"])
        self.assertEqual(len(self.submissions), 1)
        self.assertEqual(len(self.draft["assets"]), 3)
        sums = Path("dist/SHA256SUMS.txt").read_text().splitlines()
        self.assertEqual(len(sums), 2)
        for line, file in zip(sums, [self.mac, self.windows]):
            self.assertEqual(line, f"{hashlib.sha256(file.read_bytes()).hexdigest()}  {file.name}")

    def test_moved_tag_is_rejected(self):
        self.revision = "b" * 40
        with self.assertRaisesRegex(SystemExit, "tag moved"):
            release.main("stage", self.tag)

    def test_partial_upload_can_resume_without_overwriting_any_asset(self):
        self.windows.parent.mkdir()
        self.windows.write_bytes(b"windows")
        mac = self.windows.parent / self.mac.name
        mac.write_bytes(self.mac.read_bytes())
        for file in [mac, self.windows]:
            self.draft["assets"].append(dict(id=4, name=file.name, state="uploaded",
                                             digest="sha256:" + release.digest(file)))
        release.main("publish", self.tag)
        self.assertEqual(len(self.draft["assets"]), 3)
        self.assertFalse(self.draft["draft"])

    def test_missing_windows_package_leaves_draft_unpublished(self):
        self.draft["assets"].append(dict(id=3, name=self.mac.name, state="uploaded",
                                         digest="sha256:" + release.digest(self.mac)))
        release.main("download", self.tag)
        with self.assertRaises(FileNotFoundError):
            release.main("publish", self.tag)
        self.assertTrue(self.draft["draft"])

    def test_published_release_and_unexpected_assets_are_rejected(self):
        for change in [dict(draft=False), dict(tag_name="v2.0.0"), dict(assets=[dict(name="extra")])]:
            with self.assertRaises(SystemExit):
                release.check_draft({**self.draft, **change}, self.tag, [self.mac.name])

    def test_replaced_asset_is_rejected(self):
        self.draft["assets"].append(dict(name=self.mac.name, state="uploaded", digest="sha256:wrong"))
        with self.assertRaisesRegex(SystemExit, "mismatched"):
            release.main("download", self.tag)

    def test_only_retry_pending_notarization(self):
        pending = Mock(returncode=65, stdout="Archive is processing and not ready for distribution.")
        rejected = Mock(returncode=65, stdout="Rejected")
        with patch.object(xcode.subprocess, "run", side_effect=[pending, rejected]), patch.object(xcode.time, "sleep") as sleep:
            with self.assertRaisesRegex(SystemExit, "Rejected"):
                xcode.export_approved("archive", "out", wait=True)
            sleep.assert_called_once()


if __name__ == "__main__":
    unittest.main()
