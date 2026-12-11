#!/usr/bin/env python3
"""Recheck the Gradle SHA-256 inventory against the publishing repositories."""
from concurrent.futures import ThreadPoolExecutor
from hashlib import file_digest, sha256
from pathlib import Path
import re
import sys
import time
from urllib.error import URLError
from urllib.request import urlopen
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
METADATA = ROOT / "android/gradle/verification-metadata.xml"
GOOGLE = "https://dl.google.com/dl/android/maven2"
CENTRAL = "https://repo.maven.apache.org/maven2"


def artifacts():
    tree = ET.parse(METADATA)
    if tree.findtext(".//{*}verify-metadata") != "true":
        raise ValueError("Gradle must verify metadata")
    if tree.findall(".//{*}trust") or tree.findall(".//{*}also-trust"):
        raise ValueError("Review trust exceptions before changing verification policy")
    for component in tree.findall(".//{*}component"):
        group, name, version = (component.attrib[k] for k in ("group", "name", "version"))
        google = group.startswith(("androidx.", "com.android.")) or group in {
            "com.android", "com.google.testing.platform"
        }
        base = GOOGLE if google else CENTRAL
        for artifact in component.findall("{*}artifact"):
            filename = artifact.attrib["name"]
            for field in (group, name, version, filename):
                if not re.fullmatch(r"[A-Za-z0-9_+-][A-Za-z0-9_.+-]*", field):
                    raise ValueError(f"Unexpected Maven coordinate {field!r}")
            url = f"{base}/{group.replace('.', '/')}/{name}/{version}/{filename}"
            digest, = artifact.findall("{*}sha256")
            yield url, digest.attrib["value"]


def verify(item):
    url, expected = item
    for attempt in range(3):
        try:
            with urlopen(url, timeout=60) as response:
                actual = file_digest(response, "sha256").hexdigest()
            break
        except (URLError, TimeoutError) as error:
            if attempt == 2:
                raise RuntimeError(f"Cannot verify {url}") from error
            time.sleep(2 ** attempt)
    if actual != expected:
        raise ValueError(f"SHA-256 mismatch for {url}")
    return f"{actual}  {url}"


if __name__ == "__main__":
    with ThreadPoolExecutor(max_workers=6) as pool:
        records = list(pool.map(verify, artifacts()))
    if not records:
        raise SystemExit("No Gradle artifacts found")
    report = "\n".join(records) + "\n"
    digest = sha256(report.encode()).hexdigest()
    if sys.argv[1:] == ["--report"]:
        print(report, end="")
    elif sys.argv[1:]:
        raise SystemExit("usage: verify-gradle-origin.py [--report]")
    else:
        if report != METADATA.with_name("verified-origins.txt").read_text():
            raise SystemExit("Gradle origin report differs from the checked-in inventory")
        if digest != METADATA.with_name("verified-origins.sha256").read_text().strip():
            raise SystemExit("Gradle origin report changed. Review the upstream hashes before updating the receipt.")
        print(f"Verified {len(records)} upstream artifacts. Origin report SHA-256 {digest}")
        print(report, end="")
