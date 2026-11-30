#!/usr/bin/env python3
"""Assemble each gate fixture and assert what the checker reports for that case alone."""
import json
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "tests/kernel-module-gate"
OUT = ROOT / "target/kernel-module-gate"
CHECKER = ROOT / "tools/check_kernel_module.py"

# Each case states the values the IBT rule must report for that object, so a fixture that resolves
# nothing cannot satisfy an assertion about a resolved target.
CASES = {
    "entry": dict(resolves=True, unresolved=0, ambiguous=0, resolved_targets=1, endbr_rule=True),
    "long-name": dict(resolves=True, unresolved=0, ambiguous=0, resolved_targets=1, endbr_rule=True),
    "mid-instruction": dict(resolves=False, unresolved=1, ambiguous=0, resolved_targets=0, endbr_rule=True),
    "duplicate-prefix": dict(resolves=False, unresolved=0, ambiguous=1, resolved_targets=0, endbr_rule=True),
    "duplicate-symbol-prefix": dict(resolves=False, unresolved=0, ambiguous=1, resolved_targets=1, endbr_rule=True),
}


def check(object_path, module_path=None):
    # The checker exits nonzero for these objects for other reasons (no protocol exports), so the
    # assertions read the JSON it prints and check the IBT rule's own values, not the overall pass.
    # Object-only mode keeps it from running the module checks and from writing the committed report.
    args = [sys.executable, str(CHECKER), str(object_path)]
    args += [str(module_path)] if module_path else ["--object-only"]
    return json.loads(subprocess.run(args, capture_output=True, text=True).stdout)


def report_for(name, module_path=None):
    OUT.mkdir(parents=True, exist_ok=True)
    object_path = OUT / f"{name}.o"
    subprocess.check_call(["as", str(FIXTURES / f"{name}.s"), "-o", str(object_path)])
    return check(object_path, module_path)


def ibt_rule(report):
    return dict(resolves=report["checks"]["data_relocation_targets_resolve_to_instructions"],
                unresolved=report["unresolved_code_targets"],
                ambiguous=report["ambiguous_truncated_names"],
                resolved_targets=report["data_relocations_to_code"],
                endbr_rule=report["checks"]["endbr64_at_data_relocation_targets"])


class KernelModuleGate(unittest.TestCase):
    def test_each_fixture_case(self):
        for name, want in CASES.items():
            with self.subTest(case=name):
                self.assertEqual(ibt_rule(report_for(name)), want)

    def test_default_validation_requires_the_module(self):
        # A run that is not object-only must fail on a missing module rather than report green with
        # the GOT-relocation, runtime-symbol, module-name and PCI-alias checks skipped.
        with self.subTest(case="module-required"):
            report = report_for("entry", OUT / "no-such-module.ko")
            self.assertFalse(report["checks"]["module_present"])
            self.assertNotIn("no_PCI_aliases", report["checks"])
            self.assertTrue(report_for("entry")["checks"]["module_present"])


if __name__ == "__main__":
    unittest.main()
