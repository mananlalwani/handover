"""Exercise both guest endpoints over real TLS on loopback."""
from pathlib import Path
import subprocess
import tempfile
import unittest

TOOL = Path(__file__).with_name("handover-guest")


class GuestTest(unittest.TestCase):
    def transfer(self, approve, existing=False, mismatch=False):
        with tempfile.TemporaryDirectory() as root:
            folder = Path(root) / "received"
            folder.mkdir()
            source = Path(root) / "fixture ✓.bin"
            source.write_bytes(bytes(range(256)) * 1024)
            target = folder / source.name
            if existing:
                target.write_bytes(b"original")
            with subprocess.Popen([TOOL, "receive", "127.0.0.1", folder],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True) as receiver:
                invite = receiver.stdout.readline()
                self.assertTrue(invite.startswith("handover-guest-v1:"))
                if mismatch:
                    fields = invite.split(":")
                    fields[3] = "0" * 64
                    invite = ":".join(fields)
                receiver.stdin.write("y\n" if approve else "n\n")
                receiver.stdin.flush()

                def send():
                    return subprocess.run([TOOL, "send", source], input=invite, text=True,
                                          capture_output=True, start_new_session=True, timeout=8)

                first = send()
                receiver.communicate(timeout=5)
                saved = approve and not existing and not mismatch
                self.assertEqual(first.returncode == 0, saved)
                self.assertEqual(receiver.returncode == 0, saved)
                self.assertNotEqual(send().returncode, 0)
                self.assertEqual(list(folder.iterdir()), [target] if saved or existing else [])
                if saved:
                    self.assertEqual(target.read_bytes(), source.read_bytes())
                if existing:
                    self.assertEqual(target.read_bytes(), b"original")

    def test_once(self):
        self.transfer(True)

    def test_decline(self):
        self.transfer(False)

    def test_no_replace(self):
        self.transfer(True, existing=True)

    def test_wrong_pin(self):
        self.transfer(True, mismatch=True)


if __name__ == "__main__":
    unittest.main()
