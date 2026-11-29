#!/usr/bin/env python3
"""Small validators shared by Android CI workflows."""

import re
import sys


def package_matches(lines, expected_name, expected_version):
    packages = [line for line in lines if line.startswith("package:")]
    if len(packages) != 1:
        return False
    fields = dict(re.findall(r"(?:^|\s)(name|versionCode)='([^']*)'(?=\s|$)", packages[0]))
    return fields == {"name": expected_name, "versionCode": expected_version}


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
    print("usage: android-workflow-validation.py package NAME VERSION | appops granted|denied", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
