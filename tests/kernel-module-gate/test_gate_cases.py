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
# Cases where two names share their first 256 characters. The branch depends on how the readelf in
# use prints names (GNU 2.47 here truncates names taken from the section string table and prints
# symbol names in full; llvm-readelf 23 and GNU readelf 2.41 print both in full), so the expectation
# is taken from the branch actually observed. Both branches of the same rule: a printed form that
# belongs to two names must be refused, a unique name must resolve to the entity the fixture names,
# which is the endbr64 entry. Resolving to whichever entity was seen first fails either branch.
SHARED_PREFIX = {
    "duplicate-prefix": {"full": dict(resolves=True, resolved_targets=1), "truncated": dict(resolves=False, resolved_targets=0)},
    "duplicate-symbol-prefix": {"full": dict(resolves=True, resolved_targets=1), "truncated": dict(resolves=False, resolved_targets=0)},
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


def fixture_identity(fixture):
    names = [l.split('"')[1] if '"' in l else l.split()[1] for l in fixture.read_text().splitlines()
            if l.startswith('.section "') or l.startswith('.globl ')]
    targets = [l.split()[1] for l in fixture.read_text().splitlines() if l.startswith('.quad')]
    return names, targets


def observed_branch(fixture, object_path):
    # nm does not list section symbols, so the section names come from the section table (objdump,
    # which prints them in full) and the symbol identities from the fixture itself, in the order the
    # relocation entries appear. Comparing each printed field with the name the fixture intended tells
    # truncation from a complete name of exactly 256 characters, which no text-only comparison can.
    names, targets = fixture_identity(fixture)
    full = [l.split(" ", 3)[3] for l in subprocess.check_output(["objdump", "-dr", str(object_path)],
              text=True).splitlines() if l.startswith("Disassembly of section ")]
    fields = [l.split()[4] for l in subprocess.check_output(["readelf", "-rW", str(object_path)],
              text=True).splitlines() if len(l.split()) > 6 and re.match(r"^[0-9a-f]{12,16}$", l.split()[0])]
    identity = [t if t in names else t for t in targets]
    seen = [f for f in fields]
    truncated = any(f != t for f, t in zip(seen, identity)) or any(f not in full + names for f in seen)
    return names, "truncated" if truncated else "full"


class KernelModuleGate(unittest.TestCase):
    def test_cases_that_do_not_depend_on_name_printing(self):
        for name, want in CASES.items():
            with self.subTest(case=name):
                self.assertEqual(rule(check(case_object(name))), want)
                CASES_RUN.append(name)

    def test_shared_prefix_cases_follow_the_branch_readelf_showed(self):
        for name, branches in SHARED_PREFIX.items():
            with self.subTest(case=name):
                fixture = FIXTURES / f"{name}.s"
                object_path = case_object(name)
                names, branch = observed_branch(fixture, object_path)
                self.assertEqual(len(names), 2, f"{name}: the case needs two names sharing a prefix")
                self.assertEqual(names[0][:256], names[1][:256], f"{name}: the two names must share 256 characters")
                got = rule(check(object_path))
                want = branches[branch]
                self.assertEqual(got["ambiguous"], 1, f"{name}: shared prefix must be recorded")
                self.assertEqual(got["unresolved"], 0, f"{name}: nothing may be dropped")
                self.assertEqual((got["resolves"], got["resolved_targets"]),
                                 (want["resolves"], want["resolved_targets"]),
                                 f"{name}: readelf printed {branch}")
                self.assertTrue(got["endbr_rule"], f"{name}: a resolved target must be the entity the fixture names")
                PRINTING[name] = branch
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
