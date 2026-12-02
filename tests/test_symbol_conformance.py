#!/usr/bin/env python3
"""Unit tests for CONFIG_MODVERSIONS=y and CONFIG_MODVERSIONS=n handling in
tools/check_uvm_symbol_conformance.py and tools/check_modeset_symbol_conformance.py (#180)."""
from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import check_modeset_symbol_conformance as modeset_check  # noqa: E402
import check_uvm_symbol_conformance as uvm_check  # noqa: E402


class SymbolConformanceModversionsTest(unittest.TestCase):
    MODULES = (uvm_check, modeset_check)

    def test_compare_modversions_enabled_matching(self) -> None:
        for mod in self.MODULES:
            mismatches, enabled = mod.compare_modversions(
                ["sym_a", "sym_b"],
                {"sym_a": "0x12345678", "sym_b": "0xabcdef01"},
                True,
                {"sym_a": "0x12345678", "sym_b": "0xabcdef01"},
                "stock_crc",
                "bridge_crc",
            )
            self.assertTrue(enabled)
            self.assertEqual(mismatches, [])

    def test_compare_modversions_enabled_mismatch_fails_closed(self) -> None:
        for mod in self.MODULES:
            mismatches, enabled = mod.compare_modversions(
                ["sym_a", "sym_b"],
                {"sym_a": "0x12345678", "sym_b": "0xdeadbeef"},
                True,
                {"sym_a": "0x12345678", "sym_b": "0xabcdef01"},
                "stock_crc",
                "bridge_crc",
            )
            self.assertTrue(enabled)
            self.assertEqual(len(mismatches), 1)
            self.assertEqual(mismatches[0]["symbol"], "sym_b")

    def test_compare_modversions_disabled_both_sides_passes(self) -> None:
        for mod in self.MODULES:
            mismatches, enabled = mod.compare_modversions(
                ["sym_a", "sym_b"],
                {},
                False,
                {"sym_a": "0x00000000", "sym_b": "0x00000000"},
                "stock_crc",
                "bridge_crc",
            )
            self.assertFalse(enabled)
            self.assertEqual(mismatches, [])

    def test_compare_modversions_asymmetric_fails_closed(self) -> None:
        for mod in self.MODULES:
            mismatches, enabled = mod.compare_modversions(
                ["sym_a"],
                {"sym_a": "0x12345678"},
                True,
                {"sym_a": "0x00000000"},
                "stock_crc",
                "bridge_crc",
            )
            self.assertTrue(enabled)
            self.assertEqual(len(mismatches), 1)
            self.assertEqual(mismatches[0]["reason"], "modversions_state_mismatch")

            mismatches2, enabled2 = mod.compare_modversions(
                ["sym_a"],
                {},
                False,
                {"sym_a": "0x12345678"},
                "stock_crc",
                "bridge_crc",
            )
            self.assertTrue(enabled2)
            self.assertEqual(len(mismatches2), 1)
            self.assertEqual(mismatches2[0]["reason"], "modversions_state_mismatch")

    def test_parse_modversions_enodata_without_versions_section(self) -> None:
        fake_ko = Path("/tmp/fake.ko")
        failed = subprocess.CompletedProcess(
            ["modprobe", "--dump-modversions", str(fake_ko)],
            1,
            stdout="",
            stderr="modprobe: FATAL: could not get modversions of /tmp/fake.ko: No data available\n",
        )
        for mod in self.MODULES:
            with (
                mock.patch.object(mod.subprocess, "run", return_value=failed),
                mock.patch.object(mod, "elf_has_versions_section", return_value=False),
            ):
                crcs, has_mv = mod.parse_modversions(fake_ko)
                self.assertEqual(crcs, {})
                self.assertFalse(has_mv)

    def test_parse_modversions_error_with_versions_section_raises(self) -> None:
        fake_ko = Path("/tmp/corrupt.ko")
        failed = subprocess.CompletedProcess(
            ["modprobe", "--dump-modversions", str(fake_ko)],
            1,
            stdout="",
            stderr="modprobe: FATAL: corrupt module\n",
        )
        for mod in self.MODULES:
            with (
                mock.patch.object(mod.subprocess, "run", return_value=failed),
                mock.patch.object(mod, "elf_has_versions_section", return_value=True),
            ):
                with self.assertRaises(subprocess.CalledProcessError):
                    mod.parse_modversions(fake_ko)


if __name__ == "__main__":
    unittest.main()
