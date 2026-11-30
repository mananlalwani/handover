#!/usr/bin/env python3
"""Verify release notes include direct commits and merged branch history."""

import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("release_notes", Path(__file__).with_name("release-notes.py"))
NOTES = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(NOTES)


class ReleaseNotesTest(unittest.TestCase):
    def test_full_range_includes_direct_and_side_branch_commits(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def git(*args):
                return subprocess.check_output(["git", *args], cwd=root, text=True, stderr=subprocess.DEVNULL).strip()
            git("init", "-b", "main")
            git("config", "user.name", "Fixture")
            git("config", "user.email", "fixture@example.invalid")
            git("commit", "--allow-empty", "-m", "old release only")
            git("tag", "v0.4.4")
            git("switch", "-c", "feature")
            git("commit", "--allow-empty", "-m", "phone: selected files")
            side = git("rev-parse", "HEAD")
            git("switch", "main")
            git("commit", "--allow-empty", "-m", "fix: <literal> [label]")
            direct = git("rev-parse", "HEAD")
            git("merge", "--no-ff", "feature", "-m", "Merge fixture feature")
            head = git("rev-parse", "HEAD")
            notes = root / "docs/releases/0.4.5.md"
            notes.parent.mkdir(parents=True)
            notes.write_text("# Handover 0.4.5\n\nCurated highlights.\n")
            with patch.object(NOTES, "ROOT", root):
                body = NOTES.generate("v0.4.5", head)
            self.assertIn("Curated highlights.", body)
            self.assertIn("All commits since v0.4.4", body)
            self.assertNotIn("old release only", body)
            for sha in (side, direct, head):
                self.assertEqual(body.count(f"/commit/{sha}"), 1)
            self.assertIn(r"\<literal\> \[label\]", body)
            self.assertIn(f"/compare/v0.4.4...{head}", body)

    def test_non_version_tag_is_rejected_before_git(self):
        with self.assertRaises(ValueError):
            NOTES.generate("../not-a-version")


if __name__ == "__main__":
    unittest.main()
