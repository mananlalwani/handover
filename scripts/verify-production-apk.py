#!/usr/bin/env python3
"""Verify the finished production APK independently of the signing keystore."""
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys

# Matched the attested v0.5.2 and v0.5.3 production releases.
CERTIFICATE = "39ea07656f55c15d3fb5cbfd99e28fc6886a9a11c73cf7fee3b2c1b8ffea2234"


def check_identity(certs, badging, version, code):
    # Build Tools 37 labels certificates by signature scheme. Count all
    # certificate lines first so an unknown second signer cannot be ignored.
    lines = [line for line in certs.splitlines() if "certificate SHA-256 digest:" in line]
    if len(lines) != 1 or not re.fullmatch(
        rf"(?:Signer #1|V[23] Signer:) certificate SHA-256 digest: {CERTIFICATE}", lines[0], re.I
    ):
        raise ValueError("Expected exactly one production signing certificate")
    package, = (line for line in badging.splitlines() if line.startswith("package:"))
    fields = dict(re.findall(r"(\w+)='([^']*)'", package))
    expected = {"name": "org.handover.android", "versionCode": str(code), "versionName": version}
    if not expected.items() <= fields.items():
        raise ValueError("Unexpected production package or version")


def main(apk):
    tools = Path(os.environ["ANDROID_HOME"]) / "build-tools"
    sdk = max((p for p in tools.iterdir() if re.fullmatch(r"\d+\.\d+\.\d+", p.name)),
              key=lambda p: tuple(map(int, p.name.split("."))))
    release = runpy.run_path(str(Path(__file__).with_name("check-android-release.py")))
    version, code = release["android_version"](release["ANDROID_BUILD"].read_text())
    certs = subprocess.check_output([sdk / "apksigner", "verify", "--print-certs", apk], text=True)
    badging = subprocess.check_output([sdk / "aapt", "dump", "badging", apk], text=True)
    check_identity(certs, badging, version, code)
    print(f"Verified production signer and package for {version} ({code})")


if __name__ == "__main__":
    main(sys.argv[1])
