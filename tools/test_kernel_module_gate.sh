#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/kernel-module-gate"
mkdir -p "$TASK_OUT"
# The gate's IBT rule is asserted case by case on assembled objects. The checker exits
# nonzero for these objects for other reasons (no protocol exports), so the test reads the
# JSON it prints and checks the IBT rule's own values, not the overall pass.
# A positive case must assert that a relocation was actually resolved, not only that nothing
# was refused: zero relocations also satisfies "no unresolved targets", which is the silent
# dropping this test exists to catch.
# Object-only mode (--object-only) keeps the checker from writing the committed report and from
# running the module-only checks, so fixtures are asserted without a build; a run that is not
# object-only must still require the module, which the last case below checks.
passed=0
assert () { # case, expected_resolve, expected_unresolved, expected_ambiguous, expected_relocations_to_code, expected_endbr_rule
  as "tests/kernel-module-gate/$1.s" -o "$TASK_OUT/$1.o"
  got=$(python3 tools/check_kernel_module.py "$TASK_OUT/$1.o" --object-only |
    python3 -c 'import json,sys;d=json.load(sys.stdin);print(d["checks"]["data_relocation_targets_resolve_to_instructions"],d["unresolved_code_targets"],d["ambiguous_truncated_names"],d["data_relocations_to_code"],d["checks"]["endbr64_at_data_relocation_targets"])')
  want="$2 $3 $4 $5 $6"
  if [ "$got" != "$want" ]; then
    echo "FAIL $1: got [$got] want [$want]"
    exit 1
  fi
  echo "PASS $1"
  passed=$((passed + 1))
}
assert entry True 0 0 1 True             # addend 0 on an endbr64 entry: one resolved target, accepted
assert long-name True 0 0 1 True         # name over 256 chars: readelf truncates it, must still resolve
assert mid-instruction False 1 0 0 True  # addend inside a multi-byte instruction: refused, nothing resolved
assert duplicate-prefix False 0 1 0 True # two code sections share the first 256 chars: ambiguous, refused
assert duplicate-symbol-prefix False 0 1 1 True # two symbol names share the first 256 chars: the shared printed form is refused, the unique one resolves to its own instruction
# Default validation requires the module: a missing .ko must fail, not report green with the
# module checks quietly skipped. Explicit paths without --object-only is that default path.
got=$(python3 tools/check_kernel_module.py "$TASK_OUT/entry.o" "$TASK_OUT/no-such-module.ko" |
  python3 -c 'import json,sys;print(json.load(sys.stdin)["checks"]["module_present"])')
if [ "$got" != "False" ]; then
  echo "FAIL module-required: got [$got] want [False]"
  exit 1
fi
echo PASS module-required
passed=$((passed + 1))
echo "{\"kernel_module_gate_cases_passed\":$passed,\"hardware_exercised\":false}"
