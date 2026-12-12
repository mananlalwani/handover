#!/usr/bin/env python3
"""Run the native control center window test on a private display and D-Bus."""

import argparse
import os
from pathlib import Path
import shutil
import tempfile
from cargo_test_artifacts import test_executable
from private_test_session import private_gui, run_test

ROOT = Path(__file__).resolve().parent.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--screenshot", type=Path,
                        help="save the synthetic control center to this PNG path")
    parser.add_argument("--dark", action="store_true", help="use the native dark appearance")
    parser.add_argument("--width", type=int, default=1120, help="fixture window width in pixels")
    parser.add_argument("--page",choices=["overview","notifications","sharing","contacts","clipboard","calls","phone-files","media","connection"],default="notifications")
    parser.add_argument("--viewer-drop", action="store_true", help="drag a file onto the viewer using xdotool")
    args = parser.parse_args()
    if args.viewer_drop and not shutil.which("xdotool"):
        raise SystemExit("xdotool is required for --viewer-drop")
    if args.screenshot and not shutil.which("import"):
        raise SystemExit("ImageMagick import is required for --screenshot")
    for tool in ("cargo", "dbus-daemon", "Xvfb"):
        if not shutil.which(tool):
            raise SystemExit(f"Required tool is missing: {tool}")
    test_binary = test_executable(
        "handover-control",
        ["cargo", "test", "--locked", "-p", "handover-control", "--bin",
         "handover-control", "--no-run", "--message-format=json"],
        ROOT,
    )
    with tempfile.TemporaryDirectory(prefix="handover-control-ui-") as temporary:
        root = Path(temporary)
        environment = dict(os.environ, HANDOVER_CONTROL_TEST_ROOT=str(root))
        environment["HANDOVER_CONTROL_TEST_WIDTH"] = str(args.width)
        environment["HANDOVER_CONTROL_TEST_PAGE"] = args.page
        if args.dark:
            environment["HANDOVER_CONTROL_TEST_DARK"] = "1"
        if args.screenshot:
            args.screenshot.parent.mkdir(parents=True, exist_ok=True)
            environment["HANDOVER_CONTROL_TEST_SCREENSHOT"] = str(args.screenshot.resolve())
        with private_gui(root, environment):
            if run_test(test_binary,
                        "phone_viewer::drop_test::drag_file_to_phone" if args.viewer_drop else
                        "ui::tests::native_control_center_uses_daemon_state_and_never_replays_commands",
                        environment, timeout=120):
                raise SystemExit("native control center GUI integration failed")


if __name__ == "__main__":
    main()
