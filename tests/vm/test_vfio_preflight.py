"""Exercise VFIO target checks without opening or binding a GPU."""

from contextlib import redirect_stdout
from io import StringIO
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/vm"))
import run_vfio_guest


class VfioPreflightTests(unittest.TestCase):
    bdf = "0000:b3:00.0"

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.device = self.root / self.bdf
        self.members = self.device / "iommu_group/devices"
        (self.members / self.bdf).mkdir(parents=True)
        (self.device / "vendor").write_text("0x10de\n")
        (self.device / "class").write_text("0x030200\n")
        patcher = patch.object(run_vfio_guest, "PCI_DEVICES", self.root)
        self.addCleanup(patcher.stop)
        patcher.start()

    def bind_fixture(self, driver):
        target = self.root / driver
        target.mkdir()
        (self.device / "driver").symlink_to(target)

    def test_no_rebind_refuses_stock_driver(self):
        self.bind_fixture("nvidia")
        with self.assertRaisesRegex(RuntimeError, "--no-rebind requires vfio-pci"):
            run_vfio_guest.validate_device(self.bdf, no_rebind=True)

    def test_no_rebind_accepts_already_bound_vfio_device(self):
        self.bind_fixture("vfio-pci")
        self.assertEqual(run_vfio_guest.validate_device(self.bdf, no_rebind=True), "vfio-pci")

    def test_shared_iommu_group_is_refused_even_if_bound_to_vfio(self):
        self.bind_fixture("vfio-pci")
        (self.members / "0000:b3:00.1").mkdir()
        with self.assertRaisesRegex(RuntimeError, "IOMMU group is not isolated"):
            run_vfio_guest.validate_device(self.bdf, no_rebind=True)

    def test_non_nvidia_endpoint_is_refused(self):
        (self.device / "vendor").write_text("0x1af4\n")
        with self.assertRaisesRegex(RuntimeError, "not an NVIDIA display or 3D controller"):
            run_vfio_guest.validate_device(self.bdf, no_rebind=False)


class VfioGuestTests(unittest.TestCase):
    def test_workload_deadline_reserves_boot_and_shutdown_time(self):
        self.assertEqual(run_vfio_guest.workload_timeout(125, None), 90)
        self.assertEqual(run_vfio_guest.workload_timeout(125, 60), 60)
        for host, guest in [(35, None), (125, 91), (125, 0)]:
            with self.subTest(host=host, guest=guest), self.assertRaises(ValueError):
                run_vfio_guest.workload_timeout(host, guest)

    def test_missing_or_duplicate_completion_is_incomplete(self):
        for log in ["not NV_RS_VFIO_RUN_END rc=0", "NV_RS_VFIO_RUN_END rc=",
                    "NV_RS_VFIO_RUN_END rc=0\nNV_RS_VFIO_RUN_END rc=0"]:
            with self.subTest(log=log):
                self.assertIsNone(run_vfio_guest.guest_result(log)[0])

    def test_requires_unload_marker_on_its_own_line(self):
        self.assertFalse(run_vfio_guest.guest_result("output NV_RS_VFIO_RMMOD_OK")[1])
        log = 'NV_RS_VFIO_RUN_START\n{"passed": true}\nNV_RS_VFIO_RUN_END rc=0\nNV_RS_VFIO_RMMOD_OK\n'
        self.assertEqual(run_vfio_guest.guest_result(log), (0, True, {"passed": True}))

    def test_requires_ordered_vfio_run_and_unload_markers(self):
        for log in [
            "NV_RS_VFIO_RUN_END rc=0\nNV_RS_VFIO_RMMOD_OK\n",
            "NV_RS_VFIO_RUN_END rc=0\nNV_RS_VFIO_RUN_START\nNV_RS_VFIO_RMMOD_OK\n",
            "NV_RS_VFIO_RUN_START\nNV_RS_VFIO_RMMOD_OK\nNV_RS_VFIO_RUN_END rc=0\n",
            "NV_RS_VFIO_RUN_START\nNV_RS_VFIO_RUN_END rc=0\nNV_RS_VFIO_RMMOD_OK\nNV_RS_VFIO_RMMOD_FAIL\n",
        ]:
            with self.subTest(log=log):
                status, unload, _ = run_vfio_guest.guest_result(log)
                self.assertFalse(status == 0 and unload)

    def test_suite_result_must_come_from_workload_and_preserves_failures(self):
        start = "NV_RS_VFIO_RUN_START\n"
        end = "NV_RS_VFIO_RUN_END rc=0\nNV_RS_VFIO_RMMOD_OK\n"
        good = '{"passed": true}\n'
        self.assertIsNone(run_vfio_guest.guest_result(start + end + good)[2])
        self.assertEqual(run_vfio_guest.guest_result(start + '{"passed": false}\n' + good + end),
                         (0, True, {"passed": False}))
        self.assertEqual(run_vfio_guest.guest_result(start + good + '{"passed": true, "codec": "hevc"}\n' + end),
                         (0, True, {"passed": True, "codec": "hevc"}))

    def test_qemu_launch_failure_replaces_a_stale_success_report(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "taint").write_text("0\n")
            (root / "kvm").touch()
            (root / "reports").mkdir()
            report = root / "reports/vfio-guest-0000_b3_00_0-rust.json"
            report.write_text('{"passed": true}')
            paths = {"/proc/sys/kernel/tainted": root / "taint", "/dev/kvm": root / "kvm"}
            with (
                patch.object(sys, "argv", ["run_vfio_guest.py", "--no-rebind"]),
                patch.object(run_vfio_guest, "ROOT", root),
                patch.object(run_vfio_guest, "OUT", root / "target"),
                patch.object(run_vfio_guest, "Path", side_effect=paths.__getitem__),
                patch.object(run_vfio_guest, "validate_device", return_value="vfio-pci"),
                patch.object(run_vfio_guest, "build_initramfs"),
                patch.object(run_vfio_guest.shutil, "which", return_value="/fixture/qemu"),
                patch.object(run_vfio_guest.subprocess, "check_output", return_value=""),
                patch.object(run_vfio_guest.subprocess, "run", side_effect=[
                    subprocess.CompletedProcess([], 0), FileNotFoundError("synthetic missing launcher"),
                ]),
                redirect_stdout(StringIO()),
            ):
                self.assertEqual(run_vfio_guest.main(), 1)
            current = json.loads(report.read_text())
            self.assertIs(current["passed"], False)
            self.assertIn("synthetic missing launcher", current["qemu_launch_error"])

    def test_guest_timeout_falls_back_to_old_busybox_syntax(self):
        stanza = run_vfio_guest.workload_script("exit 7", 12)
        with tempfile.TemporaryDirectory() as dirname:
            root = Path(dirname)
            for name, script in {
                "timeout": 'exit 125',
                "busybox": 'test "$1/$2/$3/$4" = "timeout/-s/KILL/12" || exit 98\nshift 4\nexec "$@"',
            }.items():
                path = root / name
                path.write_text(f'#!/bin/sh\n{script}\n')
                path.chmod(0o755)
            stanza = stanza.replace("/usr/bin/timeout", str(root / "timeout"))
            stanza = stanza.replace("/bin/busybox", str(root / "busybox"))
            result = subprocess.run(["sh", "-c", stanza], timeout=5)
            self.assertEqual(result.returncode, 7)

    def test_stages_busybox_loader_before_mounting_host_usr(self):
        with tempfile.TemporaryDirectory() as dirname:
            root = Path(dirname)
            fs = root / "guest"
            (fs / "bin").mkdir(parents=True)
            (fs / "lib64").symlink_to("usr/lib64")
            binary = root / "busybox"
            binary.write_bytes(b"busybox")
            deps = subprocess.CompletedProcess([], 0, "    /lib64/ld-linux.so (0x1234)\n", "")
            with patch.object(run_vfio_guest.subprocess, "run", return_value=deps), \
                 patch.object(run_vfio_guest.shutil, "copy2") as copy:
                run_vfio_guest.stage_busybox(fs, binary)
            copy.assert_any_call(Path("/lib64/ld-linux.so"), fs / "usr/lib64/ld-linux.so")
            self.assertTrue((fs / "usr/lib64").is_dir())


if __name__ == "__main__":
    unittest.main()
