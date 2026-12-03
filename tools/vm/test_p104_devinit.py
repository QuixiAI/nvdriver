#!/usr/bin/env python3
"""Offline tests for the guest DEVINIT command and VFIO launch plan."""

import argparse
import errno
import hashlib
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import p104_devinit_guest as guest
import prepare_p104_devinit as prepare


INSPECT = "inspect: error=0 io=0 consumed=0 phase=0 last_read=100ce0:00000000 last_write=000000 fb=00000000"
RUN = "run: error=0 io=0 consumed=1 phase=17 last_read=100ce0:00000208 last_write=10a100 fb=00000208"
AFTER = "after: boot0=134000a1 post=00000002 mailbox=00002000 pfb=00000208"


class GuestTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.dev = self.root / guest.BDF
        self.dev.mkdir()
        for name, value in zip(("vendor", "device", "subsystem_vendor", "subsystem_device"), guest.PCI_IDS):
            (self.dev / name).write_text(value + "\n")
        self.module = self.root / "nvidia_rs.ko"
        self.module.write_bytes(b"fixture module")
        self.digest = hashlib.sha256(self.module.read_bytes()).hexdigest()
        self.actions = []
        self.logs = []
        self.responses = {"inspect": [INSPECT], "run-once": [RUN, AFTER]}
        self.write_errors = {}
        self.log_markers = True
        self.binding = guest.DRIVER

    def load(self, module):
        self.actions.append(("load", module.name))
        driver = self.root / self.binding
        driver.mkdir()
        (self.dev / "driver").symlink_to(driver)
        (self.dev / "gp104_cold_devinit").touch()

    def mark(self, line):
        if self.log_markers:
            self.logs.append(line)

    def write(self, attr, action):
        self.actions.append(("write", action))
        self.logs.extend(guest.PREFIX + line for line in self.responses[action])
        if action in self.write_errors:
            raise OSError(self.write_errors[action], action)

    def run_guest(self, mode="run-once", cmdline="p104_devinit_guest=1"):
        return guest.run_guest(
            mode, self.dev, self.module, cmdline,
            self.load, self.mark, self.write, lambda: "\n".join(self.logs),
            expected_sha256=self.digest,
        )

    def test_inspect_only(self):
        self.run_guest("inspect")
        self.assertEqual(self.actions, [("load", self.module.name), ("write", "inspect")])

    def test_run_once_only_after_inspect(self):
        self.run_guest()
        self.assertEqual(self.actions[-2:], [("write", "inspect"), ("write", "run-once")])

    def test_no_dedicated_guest_marker(self):
        with self.assertRaises(guest.Refused):
            self.run_guest(cmdline="")
        self.assertEqual(self.actions, [])

    def test_wrong_subsystem(self):
        (self.dev / "subsystem_device").write_text("0xffff")
        with self.assertRaises(guest.Refused):
            self.run_guest()
        self.assertEqual(self.actions, [])

    def test_wrong_module_hash(self):
        self.module.write_bytes(b"changed")
        with self.assertRaises(guest.Refused):
            self.run_guest()
        self.assertEqual(self.actions, [])

    def test_occupied_device(self):
        (self.dev / "driver").symlink_to(self.root / "nvidia")
        with self.assertRaises(guest.Refused):
            self.run_guest()
        self.assertEqual(self.actions, [])

    def test_wrong_driver_after_load(self):
        self.binding = "nvidia_rs"
        with self.assertRaises(guest.Refused):
            self.run_guest()
        self.assertEqual(self.actions, [("load", self.module.name)])

    def test_rom_refusal_and_stale_positive_inspect(self):
        self.logs = [guest.PREFIX + INSPECT]
        self.responses["inspect"] = []
        self.write_errors["inspect"] = errno.EKEYREJECTED
        with self.assertRaises(guest.AttemptUnconfirmed):
            self.run_guest()
        self.assertEqual(self.actions[-1], ("write", "inspect"))

    def test_no_marker(self):
        self.log_markers = False
        with self.assertRaises(guest.AttemptUnconfirmed):
            self.run_guest()
        self.assertEqual(self.actions[-1], ("write", "inspect"))

    def test_timeout_after_consumption_does_not_retry(self):
        self.responses["run-once"] = [
            RUN.replace("error=0", "error=6").replace("phase=17", "phase=12")
        ]
        self.write_errors["run-once"] = errno.ETIMEDOUT
        with self.assertRaises(guest.AttemptUnconfirmed):
            self.run_guest()
        self.assertEqual(self.actions.count(("write", "run-once")), 1)

    def test_missing_after_or_bad_mmio_is_unconfirmed(self):
        for after in ([], [AFTER.replace("00002000", "badf2000")]):
            with self.subTest(after=after), self.assertRaises(guest.AttemptUnconfirmed):
                self.responses["run-once"] = [RUN, *after]
                guest.round_trip("run-once", Path("/unused"), self.mark, self.write, lambda: "\n".join(self.logs))

    def test_unconsumed_terminal_refusal(self):
        self.responses["run-once"] = [
            RUN.replace("error=0", "error=4").replace("consumed=1", "consumed=0")
            .replace("last_write=10a100", "last_write=000000")
        ]
        self.write_errors["run-once"] = errno.EIO
        with self.assertRaises(guest.Refused):
            self.run_guest()


class DigestTests(unittest.TestCase):
    def test_digest_syntax(self):
        self.assertEqual(guest.parse_sha256("A0" * 32), "a0" * 32)
        for bad in ("", "b" * 63, "g" * 64, " " + "b" * 64):
            with self.subTest(bad=bad), self.assertRaises(argparse.ArgumentTypeError):
                guest.parse_sha256(bad)

    def test_both_clis_require_explicit_digest(self):
        tests = (
            (Path(guest.__file__), ["inspect"]),
            (Path(prepare.__file__), ["--mode", "inspect", "--out", "/unused", "--qemu", "/unused"]),
        )
        for path, args in tests:
            with self.subTest(path=path):
                result = subprocess.run([sys.executable, "-B", path, *args], capture_output=True, text=True)
                self.assertEqual(result.returncode, 2)
                self.assertIn("--expected-sha256", result.stderr)

    def test_preparer_rejects_mismatch_before_creating_output(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            module = root / "nvidia_rs.ko"
            module.write_bytes(b"fixture module")
            out = root / "out"
            with self.assertRaisesRegex(SystemExit, "differs from --expected-sha256"):
                prepare.prepare("inspect", out, Path(sys.executable), module, "0" * 64)
            self.assertFalse(out.exists())

    def test_preparer_stages_snapshot_and_passes_digest_once(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            module = root / "nvidia_rs.ko"
            original = b"fixture module"
            module.write_bytes(original)
            digest = hashlib.sha256(original).hexdigest()
            out = root / "out"

            def build(cmd, _, driver, directory, image, *, guest_files, kernel_image):
                module.write_bytes(b"replaced by a concurrent build")
                self.assertEqual(driver, "gp104-devinit")
                self.assertEqual(guest_files["kmods/nvidia_rs.ko"].read_bytes(), original)
                args = shlex.split(cmd)
                self.assertEqual(args[-2:], ["--expected-sha256", digest])
                self.assertEqual(args.count(digest), 1)
                self.assertEqual(args.count("--expected-sha256"), 1)
                (directory / "root").mkdir()
                (directory / "root/init").write_text("#!/bin/sh\n")

            with patch.object(prepare, "build_initramfs", build), patch.object(
                prepare.subprocess, "check_output", return_value=os.uname().release
            ):
                prepare.prepare("inspect", out, Path(sys.executable), module, digest)


class PlanTest(unittest.TestCase):
    def test_p104_is_behind_third_port_no_repo_share_and_guarded(self):
        out = Path("/fixture output")
        args = prepare.qemu_plan(out, Path("/usr/bin/qemu-system-x86_64"))
        devices = [args[i + 1] for i, arg in enumerate(args) if arg == "-device"]
        self.assertEqual(len(devices), 4)
        self.assertEqual(devices[-1], "vfio-pci,host=0000:03:00.0,bus=rp2")
        self.assertIn("p104_devinit_guest=1", args[-1])
        self.assertFalse(any("mount_tag=repo" in arg for arg in args))
        launch = prepare.guarded_launcher(args, out, "inspect")
        self.assertIn("= vfio-pci", launch)
        self.assertIn("mkdir '/fixture output/started'", launch)
        self.assertNotIn("/unbind", launch)
        self.assertNotIn("/reset", launch)
        self.assertIn("P104_DEVINIT_RESULT inspect ok", launch)
        self.assertIn("|| exit 2", launch)

    def test_guard_does_not_start_qemu_with_wrong_pci_owner(self):
        with tempfile.TemporaryDirectory() as work:
            out = Path(work)
            pci = out / "pci"
            pci.mkdir()
            for name, value in zip(("vendor", "device", "subsystem_vendor", "subsystem_device"), guest.PCI_IDS):
                (pci / name).write_text(value)
            (pci / "driver").symlink_to(out / "nvidia")
            args = ["sh", "-c", "echo 'P104_DEVINIT_RESULT inspect ok'"]
            launch = prepare.guarded_launcher(args, out, "inspect", pci_path=pci)
            result = subprocess.run(["sh", "-c", launch], capture_output=True)
            self.assertEqual(result.returncode, 1)
            self.assertFalse((out / "started").exists())
            self.assertFalse((out / "serial.log").exists())

    def test_guard_refuses_duplicate_verdict_and_second_launch(self):
        with tempfile.TemporaryDirectory() as work:
            out = Path(work)
            pci = out / "pci"
            pci.mkdir()
            for name, value in zip(("vendor", "device", "subsystem_vendor", "subsystem_device"), guest.PCI_IDS):
                (pci / name).write_text(value)
            (pci / "driver").symlink_to(out / "vfio-pci")
            verdict = "P104_DEVINIT_RESULT inspect ok"
            args = ["sh", "-c", f"echo '{verdict}'; echo '{verdict}'"]
            launch = prepare.guarded_launcher(args, out, "inspect", pci_path=pci)
            result = subprocess.run(["sh", "-c", launch], capture_output=True)
            self.assertEqual(result.returncode, 2)
            result = subprocess.run(["sh", "-c", launch], capture_output=True)
            self.assertNotEqual(result.returncode, 0)


if __name__ == "__main__":
    unittest.main()
