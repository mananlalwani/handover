#!/usr/bin/env python3
"""Check that signing migration preserves values and never deletes early."""

import base64
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "signing_migration", Path(__file__).with_name("migrate-android-signing.py")
)
MIGRATION = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MIGRATION)
COMMIT = "a" * 40


def fixture():
    return {
        "repository": MIGRATION.REPOSITORY,
        "environment": MIGRATION.ENVIRONMENT,
        "source_sha": COMMIT,
        "key_id": MIGRATION.KEY_ID,
        "secrets": {name: base64.b64encode(bytes(range(64))).decode() for name in MIGRATION.NAMES},
    }


class SigningMigrationTest(unittest.TestCase):
    def request(self, method, path, body=None):
        self.calls.append((method, path, body))
        if method == "GET" and path == MIGRATION.ENVIRONMENT_PATH:
            return {"protection_rules": [{"type": "required_reviewers", "reviewers": [{"type": "User"}]}]}
        if path.endswith("/public-key"):
            return {"key_id": MIGRATION.KEY_ID, "key": MIGRATION.PUBLIC_KEY}
        if method == "PUT":
            if self.fail_put == path.rsplit("/", 1)[-1]:
                raise RuntimeError("Synthetic failed secret write")
            self.installed.add(path.rsplit("/", 1)[-1])
        if method == "GET" and path.startswith(MIGRATION.ENVIRONMENT_PATH):
            names = self.installed if not self.hide_installed else set()
            return {"secrets": [{"name": name} for name in names]}
        if method == "DELETE":
            self.repository.remove(path.rsplit("/", 1)[-1])
        if method == "GET":
            return {"secrets": [{"name": name} for name in self.repository]}

    def setUp(self):
        self.calls = []
        self.repository = set(MIGRATION.NAMES) | {"HANDOVER_DEV_KEYSTORE_B64"}
        self.installed = set()
        self.fail_put = None
        self.hide_installed = False

    def test_all_secrets_are_installed_and_verified_before_repository_copies_are_deleted(self):
        MIGRATION.install_payload(fixture(), COMMIT, self.request)
        self.assertEqual(self.installed, set(MIGRATION.NAMES))
        self.assertEqual(self.repository, {"HANDOVER_DEV_KEYSTORE_B64"})
        deletion = next(i for i, call in enumerate(self.calls) if call[0] == "DELETE")
        self.assertEqual(sum(call[0] == "PUT" for call in self.calls[:deletion]), 4)
        self.assertEqual(self.calls[deletion - 2][1], MIGRATION.ENVIRONMENT_PATH + "/secrets?per_page=100")

    def test_failed_write_preserves_every_repository_secret(self):
        self.fail_put = MIGRATION.NAMES[2]
        with self.assertRaises(RuntimeError):
            MIGRATION.install_payload(fixture(), COMMIT, self.request)
        self.assertTrue(set(MIGRATION.NAMES) <= self.repository)
        self.assertFalse(any(call[0] == "DELETE" for call in self.calls))

    def test_incomplete_environment_verification_preserves_repository_copies(self):
        self.hide_installed = True
        with self.assertRaises(ValueError):
            MIGRATION.install_payload(fixture(), COMMIT, self.request)
        self.assertTrue(set(MIGRATION.NAMES) <= self.repository)

    def test_partial_deletion_can_be_resumed(self):
        self.repository.remove(MIGRATION.NAMES[0])
        MIGRATION.install_payload(fixture(), COMMIT, self.request)
        self.assertEqual(self.repository, {"HANDOVER_DEV_KEYSTORE_B64"})

    def test_destination_and_source_tampering_cannot_write_secrets(self):
        for name, wrong in (("repository", "other/repo"), ("environment", "other"),
                            ("source_sha", "b" * 40), ("key_id", "other"), ("secrets", {})):
            payload = fixture()
            payload[name] = wrong
            with self.assertRaises(ValueError):
                MIGRATION.install_payload(payload, COMMIT, self.request)
        self.assertEqual(self.calls, [])

    def test_changed_key_or_missing_review_gate_prevents_writes(self):
        for response in ({"key_id": "changed", "key": MIGRATION.PUBLIC_KEY}, {"protection_rules": []}):
            def request(method, path, body=None):
                if path.endswith("/public-key") or path == MIGRATION.ENVIRONMENT_PATH and "protection_rules" in response:
                    return response
                return self.request(method, path, body)
            with self.assertRaises(ValueError):
                MIGRATION.install_payload(fixture(), COMMIT, request)
        self.assertFalse(any(call[0] in {"PUT", "DELETE"} for call in self.calls))

    def test_run_must_match_reviewed_workflow_commit_and_success(self):
        valid = {"path": MIGRATION.WORKFLOW, "event": "workflow_dispatch", "head_sha": COMMIT,
                 "status": "completed", "conclusion": "success"}
        for name, wrong in (("path", ".github/workflows/other.yml"), ("event", "pull_request"),
                            ("head_sha", "b" * 40), ("status", "in_progress"), ("conclusion", "failure")):
            run = dict(valid, **{name: wrong})
            with patch.object(MIGRATION, "api", return_value=run), patch.object(MIGRATION.subprocess, "run") as download:
                with self.assertRaises(ValueError):
                    MIGRATION.install(123, COMMIT)
                download.assert_not_called()

    def test_sealed_values_decrypt_to_the_same_signing_material(self):
        try:
            from nacl.public import PrivateKey, SealedBox
        except ImportError:
            self.skipTest("Requires PyNaCl, installed by the migration workflow")

        key = PrivateKey.generate()
        values = {name: f"fictional fixture for {name}" for name in MIGRATION.NAMES}
        environment = dict(values, GITHUB_REPOSITORY=MIGRATION.REPOSITORY, GITHUB_SHA=COMMIT)
        with tempfile.TemporaryDirectory() as directory, patch.dict(os.environ, environment), \
                patch.object(MIGRATION, "PUBLIC_KEY", base64.b64encode(bytes(key.public_key)).decode()):
            path = Path(directory) / "migration.json"
            MIGRATION.encrypt(path)
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            payload = json.loads(path.read_text())
            for name, ciphertext in payload["secrets"].items():
                self.assertNotIn(values[name], path.read_text())
                self.assertEqual(SealedBox(key).decrypt(base64.b64decode(ciphertext)).decode(), values[name])


if __name__ == "__main__":
    unittest.main()
