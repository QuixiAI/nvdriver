#!/usr/bin/env python3
"""Offline unit tests for tools/vm/run_vfio_guest.py helpers."""
from __future__ import annotations

import gzip
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/vm"))

import run_vfio_guest as vfio  # noqa: E402


class TestVfioGuestHelpers(unittest.TestCase):
    def test_resolve_and_stage_uncompressed_and_gzip_kmods(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            kbase = Path(td) / "mods"
            dst = Path(td) / "staged"
            (kbase / "kernel/fs/9p").mkdir(parents=True)
            (kbase / "kernel/fs/netfs").mkdir(parents=True)
            dst.mkdir()

            payload = b"\x7fELF-mock-kmod"
            (kbase / "kernel/fs/9p/9p.ko").write_bytes(payload)
            with gzip.open(kbase / "kernel/fs/netfs/netfs.ko.gz", "wb") as gz:
                gz.write(payload)

            p_raw = vfio.resolve_host_kmod(kbase, "kernel/fs/9p/9p.ko")
            self.assertEqual(p_raw, kbase / "kernel/fs/9p/9p.ko")
            out_raw = vfio.stage_kmod(p_raw, dst, "9p")
            self.assertEqual(out_raw.read_bytes(), payload)

            p_gz = vfio.resolve_host_kmod(kbase, "kernel/fs/netfs/netfs.ko")
            self.assertEqual(p_gz, kbase / "kernel/fs/netfs/netfs.ko.gz")
            out_gz = vfio.stage_kmod(p_gz, dst, "netfs")
            self.assertEqual(out_gz.read_bytes(), payload)

            self.assertIsNone(vfio.resolve_host_kmod(kbase, "kernel/fs/fscache/fscache.ko"))

    def test_clean_unload_supports_gsp_rm_and_gv100(self) -> None:
        # Stock driver always passes clean_unload check.
        self.assertTrue(vfio.check_clean_unload("", "stock"))
        # GV100 pre-GSP path requires 4752001a 00000000.
        self.assertTrue(vfio.check_clean_unload("4752001a 00000000\nNV_RS_VFIO_RMMOD_OK", "rust"))
        self.assertFalse(vfio.check_clean_unload("NV_RS_VFIO_RMMOD_OK", "rust"))
        # GA10x / GA107M GSP-RM path passes with GSP-RM up + RMMOD_OK and no errors.
        gsp_ok = "ga10x: GSP-RM up: ms after booter-load, result 42 0 0 0\nga10x: booter-unload: result, WPR2 lo, hi 0 0 0 0\nNV_RS_VFIO_RMMOD_OK\n"
        self.assertTrue(vfio.check_clean_unload(gsp_ok, "rust"))
        # GSP-RM unload error or kernel Oops fails even if RMMOD_OK appears.
        self.assertFalse(
            vfio.check_clean_unload(gsp_ok + "ga10x: unload: falcon reset failed\n", "rust")
        )
        self.assertFalse(
            vfio.check_clean_unload(
                gsp_ok + "ga10x: GSP-RM not confirmed stopped: its system memory is kept\n",
                "rust",
            )
        )
        self.assertFalse(vfio.check_clean_unload(gsp_ok + "Oops: 0000 [#1]\n", "rust"))

    def test_check_no_active_gpu_clients_blocks_held_node_and_allows_free_node(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            dev = Path(td)
            node = dev / "nvidia0"
            node.write_bytes(b"")
            by_path = dev / "dri/by-path"
            by_path.mkdir(parents=True)
            card = dev / "dri/card2"
            card.write_bytes(b"")
            (by_path / "pci-0000:01:00.0-card").symlink_to(card)

            # Active holder -> RuntimeError.
            with node.open("rb"):
                with self.assertRaises(RuntimeError) as ctx:
                    vfio.check_no_active_gpu_clients("0000:01:00.0", dev_root=dev)
                self.assertIn("refusing to unbind 0000:01:00.0", str(ctx.exception))

            # Closed -> allowed.
            vfio.check_no_active_gpu_clients("0000:01:00.0", dev_root=dev)

            # Unexpected fuser error -> fail closed.
            fake_err = subprocess.CompletedProcess(["fuser"], 2, "", "fuser failed")
            with mock.patch.object(vfio.subprocess, "run", return_value=fake_err):
                with self.assertRaises(RuntimeError):
                    vfio.check_no_active_gpu_clients("0000:01:00.0", dev_root=dev)


if __name__ == "__main__":
    unittest.main()
