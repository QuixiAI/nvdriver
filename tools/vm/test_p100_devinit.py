import contextlib
import hashlib
import io
from pathlib import Path
import tempfile
import unittest

import p100_devinit_guest as guest


INSPECT = ("inspect: error=0 state=1 io=0 consumed=0 phase=0 last_read=100ce0:00000000 "
           "last_write=000000 post=00000000 cstatus=00000000 memory_ready=0")
RUN = ("run: error=0 state=5 io=0 consumed=1 phase=9 last_read=100ce0:00000209 "
       "last_write=10a100 post=00000002 cstatus=00000209 memory_ready=1")
AFTER = "after: boot0=130000a1 post=00000002 mailbox=00002000 pfb=00000209"


class GuestTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.dev = self.root / "sys/bus/pci/devices" / guest.BDF
        self.dev.mkdir(parents=True)
        self.module = self.root / "module.ko"
        self.module.write_bytes(b"fixture module")
        self.digest = hashlib.sha256(self.module.read_bytes()).hexdigest()
        self.actions = []
        self.logs = []
        self.results = {"inspect": (INSPECT,), "run-once": (RUN, AFTER)}
        self.cmdline = "p100_devinit_guest=1"
        for name, value in guest.PCI.items():
            (self.dev / name).write_text(value)
        self.set_config(2)

    def set_config(self, command):
        (self.dev / "config").write_bytes(bytes.fromhex("de10f815") + command.to_bytes(2, "little"))

    def load(self, module):
        self.actions.append(("load", module))
        driver = self.root / guest.DRIVER
        driver.mkdir()
        (self.dev / "driver").symlink_to(driver)
        (self.dev / "gp100_cold_devinit").touch()

    def write(self, attr, action):
        self.assertEqual(attr.name, "gp100_cold_devinit")
        self.actions.append(("write", action))
        self.logs.extend("[    0.111111] " + guest.PREFIX + line for line in self.results[action])

    def invoke(self, mode="run-once"):
        with contextlib.redirect_stdout(io.StringIO()):
            guest.run_guest(
                mode, self.root, self.module, self.digest, self.cmdline,
                self.load, self.logs.append, self.write, lambda: "\n".join(self.logs),
            )

    def test_exact_run_once_after_cold_inspection(self):
        self.invoke()
        self.assertEqual(self.actions, [("load", self.module), ("write", "inspect"), ("write", "run-once")])

    def test_inspect_only_has_no_run(self):
        self.invoke("inspect")
        self.assertEqual(self.actions, [("load", self.module), ("write", "inspect")])

    def test_wrong_environment_digest_and_bme_prevent_load(self):
        self.cmdline = ""
        with self.assertRaises(guest.Refused):
            self.invoke()
        self.cmdline = "p100_devinit_guest=1"
        self.module.write_bytes(b"wrong module")
        with self.assertRaises(guest.Refused):
            self.invoke()
        self.module.write_bytes(b"fixture module")
        self.set_config(6)
        with self.assertRaises(guest.Refused):
            self.invoke()
        self.assertEqual(self.actions, [])

    def test_inspect_rejection_does_not_issue_run(self):
        self.results["inspect"] = (INSPECT.replace("last_write=000000", "last_write=10a100"),)
        with self.assertRaises(guest.Refused):
            self.invoke()
        self.assertEqual(self.actions, [("load", self.module), ("write", "inspect")])

    def test_run_requires_ordered_fresh_readback_and_completed_state(self):
        marker = "exact-run-marker"
        for records in (
            (RUN,), (AFTER, RUN), (RUN, AFTER, AFTER), (RUN, RUN, AFTER),
            (RUN.replace("state=5", "state=4"), AFTER),
            (RUN.replace("phase=9", "phase=8"), AFTER),
            (RUN.replace("cstatus=00000209", "cstatus=00000000"), AFTER),
            (RUN, AFTER.replace("00002000", "badf5040")),
        ):
            with self.subTest(records=records), contextlib.redirect_stdout(io.StringIO()):
                log = "\n".join((marker, *(guest.PREFIX + line for line in records)))
                with self.assertRaises(guest.Unconfirmed):
                    guest.evidence(log, marker, "run", None)

    def test_bus_master_after_run_is_unconfirmed(self):
        original = self.write

        def write(attr, action):
            original(attr, action)
            if action == "run-once":
                self.set_config(6)

        self.write = write
        with self.assertRaises(guest.Unconfirmed):
            self.invoke()
        self.assertEqual(self.actions.count(("write", "run-once")), 1)


if __name__ == "__main__":
    unittest.main()
