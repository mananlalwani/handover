#!/usr/bin/env python3
"""Run the native Messages window test on a private display and D-Bus."""

import json
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from cargo_test_artifacts import test_executable
from private_test_session import private_gui, run_test

ROOT = Path(__file__).resolve().parent.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--screenshot", type=Path,
                        help="save the synthetic conversation window to this PNG path")
    parser.add_argument("--dark", action="store_true", help="use the native dark appearance")
    parser.add_argument("--width", type=int, default=1120, help="fixture window width in pixels")
    args = parser.parse_args()
    if args.screenshot and not shutil.which("import"):
        raise SystemExit("ImageMagick import is required for --screenshot")
    for tool in ("cargo", "dbus-daemon", "Xvfb", "ffmpeg", "xdotool"):
        if not shutil.which(tool):
            raise SystemExit(f"Required tool is missing: {tool}")
    test_binary = test_executable(
        "handover-control",
        ["cargo", "test", "--locked", "-p", "handover-control", "--bin",
         "handover-control", "--no-run", "--message-format=json"],
        ROOT,
    )
    application_build = subprocess.run(
        ["cargo", "build", "--locked", "-p", "handover-control", "--bin",
         "handover-control", "--message-format=json"],
        cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE,
    )
    applications = [entry["executable"] for line in application_build.stdout.splitlines()
                    if (entry := json.loads(line)).get("reason") == "compiler-artifact"
                    and entry.get("executable") and entry["target"].get("name") == "handover-control"
                    and "bin" in entry["target"].get("kind", [])]
    if len(applications) != 1:
        raise SystemExit("native Messages application executable not found")

    with tempfile.TemporaryDirectory(prefix="handover-messages-ui-") as temporary:
        root = Path(temporary)
        environment = dict(os.environ, HANDOVER_MESSAGES_TEST_ROOT=str(root))
        environment["HANDOVER_MESSAGES_TEST_WIDTH"] = str(args.width)
        if args.dark:
            environment["HANDOVER_MESSAGES_TEST_DARK"] = "1"
        if args.screenshot:
            args.screenshot.parent.mkdir(parents=True, exist_ok=True)
            environment["HANDOVER_MESSAGES_TEST_SCREENSHOT"] = str(args.screenshot.resolve())
        fake_bin = root / "bin"
        fake_bin.mkdir(mode=0o700)
        messages_link = fake_bin / "handover-messages"
        messages_link.symlink_to(applications[0])
        environment["HANDOVER_MESSAGES_TEST_BINARY"] = str(messages_link)
        fake_helper = fake_bin / "handover-google-messages-setup"
        fake_helper.write_text('''#!/bin/sh
if [ "$1" = "--list-browsers" ]; then
  printf '%s\\n' '{"browsers":[{"name":"Fake Chromium","path":"/bin/true"}]}'
else
  printf '%s\\n' '{"status":"progress","message":"Fake setup progress"}'
  sleep 0.4
  printf '%s\\n' '{"status":"saved","message":"Fake setup saved"}'
fi
''')
        fake_helper.chmod(0o700)
        environment["PATH"] = str(fake_bin) + os.pathsep + environment.get("PATH", "")
        with private_gui(root, environment):
            if run_test(test_binary,
                        "messages::ui::tests::native_window_round_trips_real_frontend_actions",
                        environment, timeout=120):
                raise SystemExit("native Messages GUI integration failed")


if __name__ == "__main__":
    main()
