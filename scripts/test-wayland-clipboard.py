#!/usr/bin/env python3
"""Exercise clipboard formats on an isolated virtual KWin display."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile
import time

from cargo_test_artifacts import test_executable
from private_test_session import private_bus, run_test, stop_group

ROOT = Path(__file__).resolve().parent.parent
DISPLAY = "handover-clipboard-test"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gtk", action="store_true", help="also verify GTK 4 paste with PyGObject")
    args = parser.parse_args()
    binary = test_executable(
        "handoverd",
        ["cargo", "test", "--locked", "-p", "handoverd", "--bin", "handoverd",
         "--no-run", "--message-format=json"], ROOT,
    )
    with tempfile.TemporaryDirectory(prefix="handover-wl-") as temporary:
        root = Path(temporary)
        runtime = root / "runtime"
        runtime.mkdir(mode=0o700)
        env = dict(os.environ, HOME=temporary, XDG_RUNTIME_DIR=str(runtime),
                   LIBGL_ALWAYS_SOFTWARE="1")
        if args.gtk:
            env.update(HANDOVER_TEST_GTK_PASTE="1", GDK_BACKEND="wayland", GSK_RENDERER="cairo", GTK_A11Y="none")
        for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_STARTER_ADDRESS",
                    "DBUS_STARTER_BUS_TYPE", "HYPRLAND_INSTANCE_SIGNATURE"):
            env.pop(key, None)
        for key in ("DATA_HOME", "CONFIG_HOME", "STATE_HOME", "CACHE_HOME"):
            env["XDG_" + key] = str(root / key.lower())
        with private_bus(runtime, env):
            compositor = subprocess.Popen(
                ["kwin_wayland", "--virtual", "--no-lockscreen", "--socket", DISPLAY],
                env=env, start_new_session=True,
            )
            try:
                deadline = time.monotonic() + 10
                while not (runtime / DISPLAY).is_socket():
                    if compositor.poll() is not None or time.monotonic() >= deadline:
                        raise SystemExit("Virtual KWin display failed to start")
                    time.sleep(0.05)
                env["WAYLAND_DISPLAY"] = DISPLAY
                if run_test(binary, "ipc_server::connection::private_wayland_clipboard_round_trip",
                            env, timeout=40):
                    raise SystemExit("Wayland clipboard integration failed")
            finally:
                stop_group(compositor)


if __name__ == "__main__":
    main()
