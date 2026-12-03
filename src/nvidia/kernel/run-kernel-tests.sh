#!/bin/sh
# Host unit tests of the kernel crate: its #[cfg(test)] modules (gsp_bringup::tests among them)
# built as an ordinary libtest harness with --cfg feature="host". No kernel headers, no device
# access, no module load; the C functions the tested code calls are stood in by the tests.
# Extra arguments go to the test binary (a name filter, --nocapture, ...).
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
TASK_OUT="$TASK_ROOT/target/kernel-tests"
mkdir -p "$TASK_OUT"
cd "$TASK_ROOT"
RUSTC=${RUSTC:-$HOME/.cargo/bin/rustc}
"$RUSTC" --edition=2021 --crate-name nv_rs_abi --crate-type=rlib src/common/abi/src/lib.rs -o "$TASK_OUT/libnv_rs_abi.rlib"
"$RUSTC" --edition=2021 --crate-name nv_rs_core --crate-type=rlib src/nvidia/src/lib.rs --extern nv_rs_abi="$TASK_OUT/libnv_rs_abi.rlib" -o "$TASK_OUT/libnv_rs_core.rlib"
"$RUSTC" --edition=2021 --crate-name nv_rs_kernel --test --cfg 'feature="host"' src/nvidia/kernel/lib.rs --extern nv_rs_abi="$TASK_OUT/libnv_rs_abi.rlib" --extern nv_rs_core="$TASK_OUT/libnv_rs_core.rlib" -L dependency="$TASK_OUT" -o "$TASK_OUT/kernel-tests"
"$TASK_OUT/kernel-tests" --test-threads=1 "$@"
