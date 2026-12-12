#!/usr/bin/env python3
"""Register the local Handover native host for one Linux browser."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import shlex

parser = argparse.ArgumentParser()
parser.add_argument("browser", choices=["firefox", "chromium", "google-chrome"])
parser.add_argument("--cli", type=Path, default=Path.home() / ".local/bin/handoverctl")
args = parser.parse_args()
cli = args.cli.resolve(strict=True)
manifest = json.loads((Path(__file__).parent / "extension/manifest.json").read_text())
wrapper = Path.home() / ".local/lib/handover/browser-host"
wrapper.parent.mkdir(parents=True, exist_ok=True)
wrapper.write_text(f"#!/bin/sh\nexec {shlex.quote(str(cli))} browser-host\n")
wrapper.chmod(0o700)
host = dict(name="org.handover.pages", description="Continue with Handover",
            path=str(wrapper), type="stdio")
if args.browser == "firefox":
    directory = Path.home() / ".mozilla/native-messaging-hosts"
    host["allowed_extensions"] = [manifest["browser_specific_settings"]["gecko"]["id"]]
else:
    directory = Path.home() / ".config" / args.browser / "NativeMessagingHosts"
    digest = hashlib.sha256(base64.b64decode(manifest["key"])).hexdigest()[:32]
    identifier = "".join(chr(ord("a") + int(c, 16)) for c in digest)
    host["allowed_origins"] = [f"chrome-extension://{identifier}/"]
directory.mkdir(parents=True, exist_ok=True)
path = directory / "org.handover.pages.json"
path.write_text(json.dumps(host, indent=2) + "\n")
print(path)
