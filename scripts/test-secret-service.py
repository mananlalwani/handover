#!/usr/bin/env python3
"""Run credential-store integration against GNOME Keyring on a private D-Bus."""

import os
from pathlib import Path
import shutil
import tempfile
from cargo_test_artifacts import test_executable
from private_test_session import private_bus, run_test

ROOT = Path(__file__).resolve().parent.parent


def main():
    for tool in ("cargo", "dbus-daemon", "gnome-keyring-daemon"):
        if not shutil.which(tool):
            raise SystemExit(f"Required tool is missing: {tool}")
    binary = test_executable(
        "desktop_credential_store",
        ["cargo", "test", "--locked", "-p", "handover-google-messages", "--test",
         "desktop_credential_store", "--no-run", "--message-format=json"],
        ROOT,
    )
    with tempfile.TemporaryDirectory(prefix="handover-keyring-") as temporary:
        root = Path(temporary)
        environment = dict(os.environ, HANDOVER_SECRET_SERVICE_TEST_ROOT=str(root))
        for name in ("DATA_HOME", "CONFIG_HOME", "STATE_HOME", "CACHE_HOME", "RUNTIME_DIR"):
            path = root / name.lower()
            path.mkdir(mode=0o700)
            environment["XDG_" + name] = str(path)
        # GNOME Keyring can fall back to ~/.gnome2/keyrings if this is absent.
        (root / "data_home/keyrings").mkdir(mode=0o700)
        for name in ("GNOME_KEYRING_CONTROL", "GNOME_KEYRING_PID", "DISPLAY", "WAYLAND_DISPLAY"):
            environment.pop(name, None)
        with private_bus(root / "runtime_dir", environment, timeout=5):
            if run_test(binary, "desktop_store_lifecycle", environment, timeout=90):
                raise SystemExit("real Secret Service integration failed")


if __name__ == "__main__":
    main()
