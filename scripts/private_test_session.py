"""Private D-Bus/display sessions and process cleanup for integration launchers."""

from contextlib import contextmanager
import os
import selectors
import signal
import subprocess


def stop_group(process):
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait(timeout=5)
    # Clean up descendants even if the test exited before stopping them.
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def read_line(process, description, timeout=8):
    with selectors.DefaultSelector() as selector:
        selector.register(process.stdout, selectors.EVENT_READ)
        if not selector.select(timeout=timeout):
            raise RuntimeError(f"{description} did not start")
        return process.stdout.readline().strip()


@contextmanager
def private_bus(runtime, environment, timeout=8):
    configuration = runtime.parent / "bus.conf"
    configuration.write_text(f'''<busconfig>
  <type>session</type>
  <listen>unix:path={runtime}/bus</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>
''')
    # No service directories: the private bus cannot activate desktop services.
    bus = subprocess.Popen(["dbus-daemon", "--nofork", "--print-address=1",
                            "--config-file=" + str(configuration)],
                           stdout=subprocess.PIPE, text=True, start_new_session=True)
    try:
        address = read_line(bus, "private D-Bus", timeout)
        if not address.startswith(f"unix:path={runtime}/bus"):
            raise RuntimeError("private D-Bus returned an unexpected address")
        environment["DBUS_SESSION_BUS_ADDRESS"] = address
        yield
    finally:
        stop_group(bus)


@contextmanager
def private_gui(root, environment):
    environment.update(GDK_BACKEND="x11", GSK_RENDERER="cairo", GTK_A11Y="none")
    for name in ("DATA_HOME", "CONFIG_HOME", "STATE_HOME", "CACHE_HOME"):
        path = root / name.lower()
        path.mkdir(mode=0o700)
        environment["XDG_" + name] = str(path)
    runtime = root / "runtime"
    runtime.mkdir(mode=0o700)
    (runtime / "handover").mkdir(mode=0o700)
    environment["XDG_RUNTIME_DIR"] = str(runtime)
    for name in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS",
                 "DBUS_STARTER_ADDRESS", "DBUS_STARTER_BUS_TYPE"):
        environment.pop(name, None)
    with private_bus(runtime, environment):
        display = subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0",
                                    "1280x900x24", "-nolisten", "tcp"],
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   text=True, start_new_session=True)
        try:
            environment["DISPLAY"] = ":" + read_line(display, "private Xvfb")
            yield
        finally:
            stop_group(display)


def run_test(binary, test_name, environment, timeout):
    test = subprocess.Popen([binary, "--ignored", "--exact", test_name, "--nocapture"],
                            env=environment, start_new_session=True)
    try:
        return test.wait(timeout=timeout)
    finally:
        stop_group(test)
