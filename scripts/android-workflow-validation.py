#!/usr/bin/env python3
"""Small validators shared by Android CI workflows."""

import re
import sys
from pathlib import Path
import xml.etree.ElementTree as ElementTree


def package_matches(lines, expected_name, expected_version):
    packages = [line for line in lines if line.startswith("package:")]
    if len(packages) != 1:
        return False
    fields = dict(re.findall(r"(?:^|\s)(name|versionCode)='([^']*)'(?=\s|$)", packages[0]))
    return fields == {"name": expected_name, "versionCode": expected_version}


def validate_instrumentation(permission, directory):
    if permission not in {"denied", "granted"}:
        raise ValueError("Invalid storage permission matrix value")
    suites = {}
    for path in Path(directory).glob("TEST-*.xml"):
        for suite in ElementTree.parse(path).getroot().iter("testsuite"):
            suites[suite.get("name")] = suite
    required = {
        "org.handover.android.NotificationForwardingInstrumentedTest":
            "notificationActionsRecheckKeyguardWhenInvoked",
        "org.handover.android.PhoneStorageInstrumentedTest": (
            "deniedPermissionRejectsListingsAndDownloads" if permission == "denied"
            else "grantedPermissionServesVolumesAndOriginalBytesAndStopSharingRevokesAccess"
        ),
    }
    if permission == "granted":
        required["org.handover.android.PhoneFileTransfersInstrumentedTest"] = (
            "pagedSnapshotReturnsEveryEntryBeyondLegacyLimit"
        )
    for name, required_test in required.items():
        suite = suites.get(name)
        if suite is None:
            raise ValueError(f"Missing test suite {name}")
        cases = [case for case in suite.findall("testcase")
                 if case.get("name", "").startswith(required_test)]
        if not cases or any(case.find(tag) is not None for case in cases for tag in ("skipped", "failure", "error")):
            raise ValueError(f"{name} did not pass {required_test}")


def main(args):
    if len(args) == 3 and args[0] == "package":
        if package_matches(sys.stdin.read().splitlines(), args[1], args[2]):
            return 0
        print("APK package name or version code did not match", file=sys.stderr)
        return 1
    if len(args) == 2 and args[0] == "appops":
        modes = {"granted": "allow", "denied": "deny"}
        mode = modes.get(args[1])
        if mode is None:
            print(f"Invalid storage permission matrix value: {args[1]}", file=sys.stderr)
            return 1
        print(mode)
        return 0
    if len(args) == 3 and args[0] == "instrumentation":
        try:
            validate_instrumentation(args[1], args[2])
        except (ValueError, ElementTree.ParseError) as error:
            print(str(error), file=sys.stderr)
            return 1
        return 0
    print("usage: android-workflow-validation.py package NAME VERSION | appops granted|denied | instrumentation MODE DIRECTORY", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
