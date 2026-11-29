#!/usr/bin/env python3
"""Move existing signing secrets without downloading their plaintext values."""

import argparse
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile

REPOSITORY = "mananlalwani/handover"
ENVIRONMENT = "android-release"
WORKFLOW = ".github/workflows/migrate-android-signing.yml"
# This is the environment's public encryption key, not a credential.
PUBLIC_KEY = "pwlrVFIshG0/qQ6zdX4tVmZWc2BHDclV1TsIYDZZcxo="
KEY_ID = "3380204578043523366"
NAMES = (
    "HANDOVER_ANDROID_KEYSTORE_B64",
    "HANDOVER_ANDROID_STORE_PASSWORD",
    "HANDOVER_ANDROID_KEY_ALIAS",
    "HANDOVER_ANDROID_KEY_PASSWORD",
)
ENVIRONMENT_PATH = f"repos/{REPOSITORY}/environments/{ENVIRONMENT}"


def api(method, path, body=None):
    args = ["gh", "api", "--method", method, path]
    if body is not None:
        args += ["--input", "-"]
    result = subprocess.run(
        args, input=json.dumps(body) if body is not None else None,
        text=True, capture_output=True, check=True,
    )
    return json.loads(result.stdout) if result.stdout.strip() else None


def encrypt(output):
    from nacl.public import PublicKey, SealedBox

    if os.environ.get("GITHUB_REPOSITORY") != REPOSITORY:
        raise ValueError("Unexpected source repository")
    values = {name: os.environ.get(name, "") for name in NAMES}
    if not all(values.values()):
        raise ValueError("All four existing production secrets must be present")
    box = SealedBox(PublicKey(base64.b64decode(PUBLIC_KEY, validate=True)))
    payload = {
        "repository": REPOSITORY,
        "environment": ENVIRONMENT,
        "source_sha": os.environ["GITHUB_SHA"],
        "key_id": KEY_ID,
        "secrets": {
            name: base64.b64encode(box.encrypt(value.encode())).decode()
            for name, value in values.items()
        },
    }
    descriptor = os.open(output, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "w") as stream:
        json.dump(payload, stream)


def install_payload(payload, commit, request=api):
    if (
        payload.get("repository") != REPOSITORY
        or payload.get("environment") != ENVIRONMENT
        or payload.get("source_sha") != commit
        or payload.get("key_id") != KEY_ID
        or set(payload.get("secrets", {})) != set(NAMES)
    ):
        raise ValueError("Migration artifact does not match the reviewed source and destination")
    for value in payload["secrets"].values():
        if not isinstance(value, str) or len(base64.b64decode(value, validate=True)) <= 48:
            raise ValueError("Invalid sealed secret")
    protection = request("GET", ENVIRONMENT_PATH)
    if not any(rule.get("type") == "required_reviewers" and rule.get("reviewers")
               for rule in protection.get("protection_rules", [])):
        raise ValueError("The destination must require release review")
    key = request("GET", f"{ENVIRONMENT_PATH}/secrets/public-key")
    if key.get("key_id") != KEY_ID or key.get("key") != PUBLIC_KEY:
        raise ValueError("Environment encryption key changed; prepare a new migration")
    for name in NAMES:
        request("PUT", f"{ENVIRONMENT_PATH}/secrets/{name}", {
            "key_id": KEY_ID, "encrypted_value": payload["secrets"][name],
        })
    installed = request("GET", f"{ENVIRONMENT_PATH}/secrets?per_page=100")
    if not set(NAMES) <= {item["name"] for item in installed["secrets"]}:
        raise ValueError("Environment secrets are incomplete; repository copies were preserved")
    existing = request("GET", f"repos/{REPOSITORY}/actions/secrets?per_page=100")
    for name in NAMES:
        if name in {item["name"] for item in existing["secrets"]}:
            request("DELETE", f"repos/{REPOSITORY}/actions/secrets/{name}")
    remaining = request("GET", f"repos/{REPOSITORY}/actions/secrets?per_page=100")
    if set(NAMES) & {item["name"] for item in remaining["secrets"]}:
        raise ValueError("Repository signing secrets still exist; retry installation")


def install(run_id, commit):
    run = api("GET", f"repos/{REPOSITORY}/actions/runs/{run_id}")
    if (run.get("path") != WORKFLOW or run.get("event") != "workflow_dispatch"
            or run.get("head_sha") != commit or run.get("status") != "completed"
            or run.get("conclusion") != "success"):
        raise ValueError("Expected a successful migration run from the reviewed commit")
    with tempfile.TemporaryDirectory(prefix="handover-signing-migration-") as directory:
        subprocess.run([
            "gh", "run", "download", str(run_id), "--repo", REPOSITORY,
            "--name", "android-signing-migration", "--dir", directory,
        ], check=True, capture_output=True)
        payload = json.loads((Path(directory) / "migration.json").read_text())
    install_payload(payload, commit)
    print("Production signing secrets now exist only in android-release.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    encrypt_args = commands.add_parser("encrypt")
    encrypt_args.add_argument("--output", required=True)
    install_args = commands.add_parser("install")
    install_args.add_argument("--run-id", required=True, type=int)
    install_args.add_argument("--commit", required=True)
    args = parser.parse_args()
    if args.command == "encrypt":
        encrypt(args.output)
    else:
        install(args.run_id, args.commit)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError:
        raise SystemExit("GitHub command failed; no signing values were printed")
    except (ValueError, KeyError) as error:
        raise SystemExit(str(error))
