#!/usr/bin/env python3
"""Assemble each gate fixture and assert what the checker reports for that case alone."""
import json
import re
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "tests/kernel-module-gate"
OUT = ROOT / "target/kernel-module-gate"
CHECKER = ROOT / "tools/check_kernel_module.py"

# Cases whose result does not depend on how readelf prints a name.
CASES = {
    "entry": dict(resolves=True, unresolved=0, ambiguous=0, resolved_targets=1, endbr_rule=True),
    "long-name": dict(resolves=True, unresolved=0, ambiguous=0, resolved_targets=1, endbr_rule=True),
    "mid-instruction": dict(resolves=False, unresolved=1, ambiguous=0, resolved_targets=0, endbr_rule=True),
}
# Cases where two names share their first 256 characters. A printed name is only an identity when it
# cannot belong to more than one entity, so the expectation is taken from the printing readelf
# actually showed instead of assumed: a truncated shared form must be refused, a name printed in full
# is attributable and must resolve to the entity the relocation names. The tables below are that rule
# applied to each fixture; the last-wins mapping fails whichever branch applies (it would resolve a
# truncated form to whichever entity was disassembled last, here the ret entry).
SHARED_PREFIX = {
    "duplicate-prefix": {"truncated": dict(resolves=False, unresolved=0, ambiguous=1, resolved_targets=0, endbr_rule=True),
                         "full": dict(resolves=True, unresolved=0, ambiguous=1, resolved_targets=1, endbr_rule=True)},
    "duplicate-symbol-prefix": {"truncated": dict(resolves=False, unresolved=0, ambiguous=1, resolved_targets=0, endbr_rule=True),
                                "full": dict(resolves=True, unresolved=0, ambiguous=1, resolved_targets=2, endbr_rule=False)},
}
PRINTING = {}
CASES_RUN = []


def rule(report):
    return dict(resolves=report["checks"]["data_relocation_targets_resolve_to_instructions"],
                unresolved=report["unresolved_code_targets"],
                ambiguous=report["ambiguous_truncated_names"],
                resolved_targets=report["data_relocations_to_code"],
                endbr_rule=report["checks"]["endbr64_at_data_relocation_targets"])


# The checker is not executable in the tree, so call it through the running interpreter. Object-only
# mode keeps the committed report from being overwritten by fixture runs.
def check(object_path, module_path=None):
    args = [sys.executable, str(CHECKER), str(object_path)]
    args += [str(module_path)] if module_path else ["--object-only"]
    return json.loads(subprocess.run(args, capture_output=True, text=True).stdout)


def case_object(name):
    OUT.mkdir(parents=True, exist_ok=True)
    object_path = OUT / f"{name}.o"
    subprocess.check_call(["as", str(FIXTURES / f"{name}.s"), "-o", str(object_path)])
    return object_path


def full_names(object_path):
    return {l.split(" ", 2)[2] for l in subprocess.check_output(["nm", "--defined-only", str(object_path)],
              text=True).splitlines() if len(l.split(" ", 2)) > 2}


def observed_printing(object_path):
    names = full_names(object_path)
    fields = [l.split()[4] for l in subprocess.check_output(["readelf", "-rW", str(object_path)], text=True)
              .splitlines() if len(l.split()) > 6 and re.match(r"^[0-9a-f]{12,16}$", l.split()[0])]
    return "truncated" if any(f not in names for f in fields) else "full"


class KernelModuleGate(unittest.TestCase):
    def test_cases_that_do_not_depend_on_name_printing(self):
        for name, want in CASES.items():
            with self.subTest(case=name):
                self.assertEqual(rule(check(case_object(name))), want)
                CASES_RUN.append(name)

    def test_shared_prefix_cases_follow_the_printing_readelf_showed(self):
        for name, expected in SHARED_PREFIX.items():
            with self.subTest(case=name):
                object_path = case_object(name)
                shown = observed_printing(object_path)
                self.assertEqual(rule(check(object_path)), expected[shown], f"{name}: readelf printed {shown}")
                PRINTING[name] = shown
                CASES_RUN.append(name)

    def test_default_validation_requires_the_module(self):
        # A run that is not object-only must fail on a missing module rather than report green with
        # the GOT-relocation, runtime-symbol, module-name and PCI-alias checks skipped.
        with self.subTest(case="module-required"):
            object_path = case_object("entry")
            report = check(object_path, OUT / "no-such-module.ko")
            self.assertFalse(report["checks"]["module_present"])
            self.assertNotIn("no_PCI_aliases", report["checks"])
            self.assertTrue(check(object_path)["checks"]["module_present"])
            CASES_RUN.append("module-required")


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=2).run(
        unittest.TestLoader().loadTestsFromModule(sys.modules[__name__]))
    print(json.dumps({"kernel_module_gate_cases_passed": len(CASES_RUN), "cases": CASES_RUN,
                      "readelf_name_printing": PRINTING, "hardware_exercised": False}))
    raise SystemExit(0 if result.wasSuccessful() else 1)
