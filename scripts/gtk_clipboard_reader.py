"""Read Handover's synthetic Wayland selection through a focused GTK client."""

import os
from pathlib import Path
import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk


def main():
    if os.environ.get("WAYLAND_DISPLAY") != "handover-clipboard-test":
        raise SystemExit("Private Wayland display required")
    Gtk.init()
    window = Gtk.Window(title="Clipboard recipient")
    window.set_default_size(320, 160)
    clipboard = window.get_clipboard()
    loop = GLib.MainLoop()
    expected = ({"image/png": Path(sys.argv[1]).read_bytes()} if len(sys.argv) > 1 else {
        "text/plain": "Example ✓".encode(),
        "text/html": "<b>Example ✓</b>".encode(),
        "text/uri-list": b"https://example.org/page#section",
    })
    pending = set(expected)

    def received(source, result):
        stream, mime = source.read_finish(result)
        data = bytearray()
        while len(data) <= len(expected[mime]):
            chunk = stream.read_bytes(8192, None).get_data()
            if not chunk:
                break
            data.extend(chunk)
        if data != expected[mime]:
            loop.quit()
            return
        pending.remove(mime)
        if not pending:
            loop.quit()

    def ready(*_):
        if window.is_active() and all(clipboard.get_formats().contain_mime_type(m) for m in expected):
            window.disconnect(active)
            clipboard.disconnect(changed)
            for mime in expected:
                clipboard.read_async([mime], GLib.PRIORITY_DEFAULT, None, received)

    active = window.connect("notify::is-active", ready)
    changed = clipboard.connect("changed", ready)
    GLib.timeout_add_seconds(5, loop.quit)
    window.present()
    loop.run()
    window.close()
    if pending:
        raise SystemExit(f"GTK did not receive expected formats: {sorted(pending)}")


if __name__ == "__main__":
    main()
