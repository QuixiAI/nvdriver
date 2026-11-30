#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/kernel-module-gate"
mkdir -p "$TASK_OUT"
# The gate's IBT rule is asserted case by case on assembled objects. The checker exits
# nonzero for these objects for other reasons (no protocol exports), so the test reads the
# JSON it prints and checks the IBT rule's own values, not the overall pass.
# Object-only mode (--object-only) keeps the checker from writing the committed report and from
# running the module-only checks, so fixtures are asserted without a build; a run that is not
# object-only must still require the module, which the last case below checks.
passed=0
assert () { # case, expected_resolve, expected_unresolved_targets, expected_ambiguous_names
  as "tests/kernel-module-gate/$1.s" -o "$TASK_OUT/$1.o"
  got=$(python3 tools/check_kernel_module.py "$TASK_OUT/$1.o" --object-only |
    python3 -c 'import json,sys;d=json.load(sys.stdin);print(d["checks"]["data_relocation_targets_resolve_to_instructions"],d["unresolved_code_targets"],d["ambiguous_truncated_names"])')
  want="$2 $3 $4"
  if [ "$got" != "$want" ]; then
    echo "FAIL $1: got [$got] want [$want]"
    exit 1
  fi
  echo "PASS $1"
  passed=$((passed + 1))
}
assert mid-instruction False 1 0 # addend lands inside a multi-byte instruction: must be refused
assert entry True 0 0            # addend 0 on an endbr64 entry: resolves, accepted
assert long-name True 0 0        # name over 256 chars: readelf truncates it, must still resolve
assert duplicate-prefix False 0 1 # two code sections share the first 256 chars: not a unique identity, must be refused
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
