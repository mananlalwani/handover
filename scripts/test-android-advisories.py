#!/usr/bin/env python3
"""Offline regression tests for the Gradle advisory gate."""
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

check = runpy.run_path(str(Path(__file__).with_name("check-android-advisories.py")))["main"]


class AdvisoryGate(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        metadata = Path(directory.name) / "verification-metadata.xml"
        metadata.write_text(
            '<verification-metadata><components>'
            '<component group="example" name="app" version="1"/>'
            '<component group="example" name="tool" version="2"/>'
            '</components></verification-metadata>'
        )
        self.runtime = Path(directory.name) / "runtime"
        self.runtime.write_text("example:app:1")
        self.enterContext(patch.dict(check.__globals__, METADATA=metadata, RUNTIME=self.runtime))
        self.enterContext(patch("sys.stdout", new_callable=io.StringIO))
        self.request = self.enterContext(patch("urllib.request.urlopen"))

    def respond(self, *results):
        self.request.return_value = io.BytesIO(json.dumps({"results": results}).encode())

    def test_clean(self):
        self.respond({}, {})
        check()

    def test_missing_runtime_component(self):
        self.runtime.write_text("example:app:2")
        with self.assertRaises(SystemExit):
            check()
        self.request.assert_not_called()

    def test_partial_result(self):
        self.respond({})
        with self.assertRaises(ValueError):
            check()

    def test_tool_match(self):
        self.respond({}, {"vulns": [{"id": "fixture"}]})
        with self.assertRaises(SystemExit):
            check()

    def test_runtime_match(self):
        self.respond({"vulns": [{"id": "fixture"}]}, {})
        with self.assertRaises(SystemExit):
            check()


if __name__ == "__main__":
    unittest.main()
