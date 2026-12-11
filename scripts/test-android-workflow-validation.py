#!/usr/bin/env python3
"""Regression checks for Android workflow metadata and appops validation."""

import importlib.util
import contextlib
import io
import pathlib
import os
import subprocess
import tempfile
import xml.etree.ElementTree as ElementTree
import unittest


SCRIPT = pathlib.Path(__file__).with_name("android-workflow-validation.py")
SPEC = importlib.util.spec_from_file_location("android_workflow_validation", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class WorkflowValidationTests(unittest.TestCase):
    def write_reports(self, directory, verdict=None):
        directory.mkdir(parents=True)
        suites = ElementTree.Element("testsuites")
        storage = ElementTree.SubElement(suites, "testsuite", name="org.handover.android.PhoneStorageInstrumentedTest")
        for name in ("deniedPermissionRejectsListingsAndDownloads", "grantedPermissionServesVolumesAndOriginalBytesAndStopSharingRevokesAccess"):
            case = ElementTree.SubElement(storage, "testcase", name=name)
            if verdict is not None:
                ElementTree.SubElement(case, verdict)
        notifications = ElementTree.SubElement(suites, "testsuite", name="org.handover.android.NotificationForwardingInstrumentedTest")
        ElementTree.SubElement(notifications, "testcase", name="notificationActionsRecheckKeyguardWhenInvoked")
        files = ElementTree.SubElement(suites, "testsuite", name="org.handover.android.PhoneFileTransfersInstrumentedTest")
        ElementTree.SubElement(files, "testcase", name="pagedSnapshotReturnsEveryEntryBeyondLegacyLimit")
        ElementTree.ElementTree(suites).write(directory / "TEST-fixture.xml")

    def test_instrumentation_requires_successful_permission_cases(self):
        for verdict in ("skipped", "failure", "error"):
            with tempfile.TemporaryDirectory() as directory:
                path = pathlib.Path(directory) / "reports"
                self.write_reports(path, verdict)
                with self.assertRaises(ValueError):
                    MODULE.validate_instrumentation("granted", path)
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(ValueError):
                MODULE.validate_instrumentation("denied", directory)

    def test_keyguard_regression_cannot_be_skipped(self):
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory) / "reports"
            self.write_reports(path)
            report = path / "TEST-fixture.xml"
            tree = ElementTree.parse(report)
            case = tree.find(".//testcase[@name='notificationActionsRecheckKeyguardWhenInvoked']")
            ElementTree.SubElement(case, "skipped")
            tree.write(report)
            for mode in ("denied", "granted"):
                with self.assertRaisesRegex(ValueError, "notificationActionsRecheck"):
                    MODULE.validate_instrumentation(mode, path)

    def test_framework_action_runs_one_shell_with_directory_retries_and_validated_reports(self):
        root = SCRIPT.parent.parent
        workflow = (root / ".github/workflows/android-framework.yml").read_text()
        action = workflow.split("      - name: Run Android framework-boundary tests\n", 1)[1]
        script = action.split("          script: ", 1)[1].splitlines()[0].strip()
        for permission, mode in (("denied", "deny"), ("granted", "allow")):
            with self.subTest(permission=permission), tempfile.TemporaryDirectory(prefix="handover framework ") as directory:
                fixture = pathlib.Path(directory)
                android = fixture / "android"
                android.mkdir()
                scripts = fixture / "scripts"
                scripts.mkdir()
                for name in ("test-android-framework.sh", "android-workflow-validation.py"):
                    (scripts / name).symlink_to(root / "scripts" / name)
                (scripts / "test-android-security.sh").write_text('touch "$FIXTURE_ANDROID/security-ran"\n')
                self.write_reports(android / "app/build/outputs/androidTest-results/connected/debug")
                apk = android / "app/build/outputs/apk/debug/app-debug.apk"
                apk.parent.mkdir(parents=True)
                apk.write_bytes(b"fictional APK fixture")
                gradle = android / "gradlew"
                gradle.write_text('#!/bin/sh\nset -eu\ntest "$PWD" = "$FIXTURE_ANDROID"\nif [ "$1" = connectedDebugAndroidTest ]; then test "$(cat "$FIXTURE_ATTEMPTS")" = 2; fi\n')
                gradle.chmod(0o700)
                tools = fixture / "bin"
                tools.mkdir()
                adb = tools / "adb"
                adb.write_text('#!/bin/sh\nset -eu\ncase "$*" in *MANAGE_EXTERNAL_STORAGE*)\nfor last; do :; done\ntest "$last" = "$FIXTURE_MODE"\ncount=0\nif [ -f "$FIXTURE_ATTEMPTS" ]; then count=$(cat "$FIXTURE_ATTEMPTS"); fi\ncount=$((count+1))\nprintf "%s" "$count" > "$FIXTURE_ATTEMPTS"\ntest "$count" -gt 1\n;; esac\n')
                adb.chmod(0o700)
                sleep = tools / "sleep"
                sleep.write_text("#!/bin/sh\nexit 0\n")
                sleep.chmod(0o700)
                env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ["PATH"],
                           FIXTURE_ANDROID=str(android), FIXTURE_MODE=mode, FIXTURE_ATTEMPTS=str(fixture / "attempts"))
                command = script.replace("${{ matrix.storage_permission }}", permission)
                result = subprocess.run(["sh", "-c", command], cwd=fixture, env=env, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr.decode())
                self.assertEqual((fixture / "attempts").read_text(), "2")
                self.assertEqual((android / "security-ran").exists(), permission == "granted")

    def signature_check(self, certificate_output, signature_valid):
        root = SCRIPT.parent.parent
        workflow = (root / ".github/workflows/android-test-build.yml").read_text()
        marker = "      - name: Check Dev package and APK signature\n        run: |\n"
        lines = []
        for line in workflow.split(marker, 1)[1].splitlines():
            if not line.startswith("          "):
                break
            lines.append(line[10:])
        with tempfile.TemporaryDirectory() as directory:
            fixture = pathlib.Path(directory)
            android = fixture / "android"
            android.mkdir()
            (fixture / "scripts").symlink_to(SCRIPT.parent)
            apk = android / "app/build/outputs/apk/dev/app-dev.apk"
            apk.parent.mkdir(parents=True)
            apk.write_bytes(b"fictional APK fixture")
            tools = fixture / "sdk/build-tools/37.0.0"
            tools.mkdir(parents=True)
            aapt = tools / "aapt"
            aapt.write_text("#!/bin/sh\nprintf \"package: name='org.handover.android.dev' versionCode='12345' versionName='dev'\\n\"\n")
            aapt.chmod(0o700)
            signer = tools / "apksigner"
            signer.write_text('#!/bin/sh\nprintf "%s\\n" "$FIXTURE_CERTIFICATE_OUTPUT"\nexit "$FIXTURE_SIGNATURE_STATUS"\n')
            signer.chmod(0o700)
            env = dict(os.environ, ANDROID_HOME=str(fixture / "sdk"), HANDOVER_DEV_VERSION_CODE="12345",
                       FIXTURE_CERTIFICATE_OUTPUT=certificate_output, FIXTURE_SIGNATURE_STATUS="0" if signature_valid else "1")
            return subprocess.run(["bash", "-e", "-c", "\n".join(lines)], cwd=android, env=env, capture_output=True).returncode

    def test_valid_signature_does_not_depend_on_sdk_certificate_labels(self):
        for output in ("Signer #1 certificate SHA-256 digest: fictional", "Verified APK certificate: fictional"):
            with self.subTest(output=output):
                self.assertEqual(self.signature_check(output, True), 0)

    def test_failed_signature_verification_cannot_be_hidden_by_certificate_output(self):
        self.assertNotEqual(self.signature_check("Signer #1 certificate SHA-256 digest: fictional", False), 0)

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
