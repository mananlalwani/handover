#!/usr/bin/env python3
"""Exercise the release/candidate boundary without publishing GitHub assets."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent


class ReleaseWorkflowTest(unittest.TestCase):
    def verify(self, event, corrupt=False):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        block = workflow.split("      - name: Verify and publish the complete release\n", 1)[1]
        block = block.split("        run: |\n", 1)[1]
        lines = []
        for line in block.splitlines():
            if not line.startswith("          "):
                break
            lines.append(line[10:])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "handoverd").mkdir()
            (root / "handoverd/Cargo.toml").write_text('[package]\nversion = "0.4.5"\n')
            dist = root / "dist"
            dist.mkdir()
            names = ["handover-0.4.5-x86_64-unknown-linux-gnu.tar.gz", "handover_0.4.5_amd64.deb", "handover-android-0.4.5.apk", "RELEASE_NOTES.md"]
            for name in names:
                (dist / name).write_text("fictional candidate bytes")
            (dist / "SHA256SUMS").write_text("".join(
                f"{hashlib.sha256((dist / name).read_bytes()).hexdigest()}  {name}\n" for name in names
            ))
            if corrupt:
                (dist / names[0]).write_text("changed candidate bytes")
            binary = root / "bin"
            binary.mkdir()
            gh = binary / "gh"
            gh.write_text('''#!/usr/bin/env python3
import json,os,sys
with open(os.environ['CALLS'], 'a') as stream: stream.write(json.dumps(sys.argv[1:])+'\\n')
if sys.argv[1:3] == ['release','view']:
    if 'isDraft' in sys.argv: print('true')
    else: print('handover-0.4.5-x86_64-unknown-linux-gnu.tar.gz\\nhandover_0.4.5_amd64.deb\\nSHA256SUMS\\nhandover-android-0.4.5.apk')
''')
            gh.chmod(0o700)
            log = root / "calls"
            env = dict(os.environ, EVENT=event, TAG="v0.4.5", GITHUB_REPOSITORY="mananlalwani/handover",
                       CALLS=str(log), PATH=str(binary) + os.pathsep + os.environ["PATH"])
            result = subprocess.run(["bash", "-e", "-c", "\n".join(lines)], cwd=root, env=env, capture_output=True)
            calls = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
            return result.returncode, calls

    def test_candidate_verifies_every_asset_without_publishing(self):
        status, calls = self.verify("workflow_dispatch")
        self.assertEqual(status, 0)
        self.assertEqual(len(calls), 5)
        self.assertTrue(all(call[:2] == ["attestation", "verify"] for call in calls))

    def test_bad_checksum_stops_before_release_operations(self):
        status, calls = self.verify("push", corrupt=True)
        self.assertNotEqual(status, 0)
        self.assertFalse(calls)

    def test_tagged_release_uses_the_complete_notes_file(self):
        status, calls = self.verify("push")
        self.assertEqual(status, 0)
        edits = [call for call in calls if call[:2] == ["release", "edit"]]
        self.assertEqual(len(edits), 1)
        self.assertIn("--notes-file", edits[0])
        self.assertIn("dist/RELEASE_NOTES.md", edits[0])


class ReleaseMetadataTest(unittest.TestCase):
    def test_published_body_is_preserved_and_empty_notes_stop_upload(self):
        workflow = (ROOT / ".github/workflows/release-metadata.yml").read_text()
        blocks = []
        for name in ("Export published notes and update checksums", "Verify and publish updated metadata"):
            block = workflow.split(f"      - name: {name}\n", 1)[1].split("        run: |\n", 1)[1]
            lines = []
            for line in block.splitlines():
                if not line.startswith("          "):
                    break
                lines.append(line[10:])
            blocks.append("\n".join(lines))
        for body in ("# Edited on GitHub\n\nUser's notes: `literal` $value.\n", ""):
            with self.subTest(body=body), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                dist = root / "dist"
                dist.mkdir()
                for name in ("handover-0.4.5.tar.gz", "handover-android-0.4.5.apk"):
                    (dist / name).write_text("existing signed artifact fixture")
                binary = root / "bin"
                binary.mkdir()
                gh = binary / "gh"
                gh.write_text('''#!/usr/bin/env python3
import json,os,sys
with open(os.environ['CALLS'], 'a') as stream: stream.write(json.dumps(sys.argv[1:])+'\\n')
if sys.argv[1:3] == ['release','view']: print(os.environ['BODY'], end='')
if sys.argv[1:3] == ['release','edit']: sys.exit(9)
''')
                gh.chmod(0o700)
                log = root / "calls"
                env = dict(os.environ, BODY=body, CALLS=str(log), TAG="v0.4.5",
                           GITHUB_REPOSITORY="mananlalwani/handover", GITHUB_SHA="fixture",
                           PATH=str(binary) + os.pathsep + os.environ["PATH"])
                result = subprocess.run(["bash", "-e", "-c", "\n".join(blocks)], cwd=root,
                                        env=env, capture_output=True)
                calls = [json.loads(line) for line in log.read_text().splitlines()]
                self.assertEqual((dist / "RELEASE_NOTES.md").read_text(), body)
                self.assertFalse(any(call[:2] == ["release", "edit"] for call in calls))
                uploads = [call for call in calls if call[:2] == ["release", "upload"]]
                if body:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(uploads, [["release", "upload", "v0.4.5",
                                               "dist/RELEASE_NOTES.md", "dist/SHA256SUMS", "--clobber"]])
                else:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertFalse(uploads)


if __name__ == "__main__":
    unittest.main()
