#!/usr/bin/env python3
"""Check Maven coordinates in Gradle's verification inventory against OSV."""
import json
from pathlib import Path
import urllib.request
import xml.etree.ElementTree as ET

ANDROID = Path(__file__).resolve().parents[1] / "android"
METADATA = ANDROID / "gradle/verification-metadata.xml"
RUNTIME = ANDROID / "app/build/reports/release-dependencies.txt"


def main():
    components = ET.parse(METADATA).findall(".//{*}component")
    queries = [
        {"package": {"ecosystem": "Maven", "name": f"{c.attrib['group']}:{c.attrib['name']}"},
         "version": c.attrib["version"]}
        for c in components
    ]
    if not queries:
        raise SystemExit("Gradle verification inventory is empty")

    runtime = set(RUNTIME.read_text().splitlines())
    inventory = {q["package"]["name"] + ":" + q["version"] for q in queries}
    if not runtime or runtime - inventory:
        raise SystemExit("Release runtime dependencies missing from verification inventory")

    findings = 0
    blocking = 0
    for start in range(0, len(queries), 100):
        batch = queries[start:start + 100]
        request = urllib.request.Request(
            "https://api.osv.dev/v1/querybatch",
            data=json.dumps({"queries": batch}).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(request, timeout=60) as response:
            results = json.load(response)["results"]
        for query, result in zip(batch, results, strict=True):
            for advisory in result.get("vulns", []):
                coordinate = query["package"]["name"] + ":" + query["version"]
                shipped = coordinate in runtime
                blocking += int(shipped)
                level = "error" if shipped else "warning"
                print(f"::{level}::{coordinate} {advisory['id']}")
                findings += 1

    print(f"Checked {len(queries)} Gradle components, found {findings} advisories")
    print(f"{blocking} matches in {len(runtime)} release runtime dependencies")
    if blocking:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
