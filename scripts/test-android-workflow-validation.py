#!/usr/bin/env python3
"""Regression checks for Android workflow metadata and appops validation."""

import importlib.util
import contextlib
import io
import pathlib
import unittest


SCRIPT = pathlib.Path(__file__).with_name("android-workflow-validation.py")
SPEC = importlib.util.spec_from_file_location("android_workflow_validation", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class WorkflowValidationTests(unittest.TestCase):
    def test_accepts_realistic_aapt_package_line_with_trailing_fields(self):
        lines = [
            "package: name='org.handover.android.dev' versionCode='12345' "
            "versionName='0.5.0-dev' platformBuildVersionName='16' "
            "platformBuildVersionCode='36'",
            "sdkVersion:'23'",
        ]
        self.assertTrue(MODULE.package_matches(lines, "org.handover.android.dev", "12345"))

    def test_rejects_wrong_package_and_version(self):
        line = "package: name='org.handover.android' versionCode='12345' versionName='dev'"
        self.assertFalse(MODULE.package_matches([line], "org.handover.android.dev", "12345"))
        self.assertFalse(MODULE.package_matches([line], "org.handover.android", "12346"))

    def test_rejects_missing_or_duplicate_package_line(self):
        line = "package: name='org.handover.android.dev' versionCode='12345'"
        self.assertFalse(MODULE.package_matches([], "org.handover.android.dev", "12345"))
        self.assertFalse(MODULE.package_matches([line, line], "org.handover.android.dev", "12345"))

    def test_maps_matrix_labels_to_appops_modes(self):
        for label, expected in (("granted", "allow"), ("denied", "deny")):
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                self.assertEqual(MODULE.main(["appops", label]), 0)
            self.assertEqual(output.getvalue().strip(), expected)
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertNotEqual(MODULE.main(["appops", "unknown"]), 0)


if __name__ == "__main__":
    unittest.main()
