#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/native-compute"
mkdir -p "$TASK_OUT"
RUSTC=${RUSTC:-$HOME/.cargo/bin/rustc}
OPEN_GPU_DOC=${OPEN_GPU_DOC:-$TASK_ROOT/target/open-gpu-doc/classes/compute}
if [ ! -f "$OPEN_GPU_DOC/clc3c0qmd.h" ]; then
  echo "test_native_compute: missing $OPEN_GPU_DOC/clc3c0qmd.h" >&2
  echo "Set OPEN_GPU_DOC to NVIDIA open-gpu-doc/classes/compute, or fetch it:" >&2
  echo "  git clone --depth 1 --filter=blob:none --sparse https://github.com/NVIDIA/open-gpu-doc target/open-gpu-doc" >&2
  echo "  (cd target/open-gpu-doc && git sparse-checkout set classes/compute)" >&2
  exit 1
fi
cc -std=c11 -Wall -Wextra -Werror -I"$OPEN_GPU_DOC" -c tests/native-compute/oracle.c -o "$TASK_OUT/oracle.o"
"$RUSTC" --edition=2021 --crate-name nv_rs_abi --crate-type=rlib src/common/abi/src/lib.rs -o "$TASK_OUT/libnv_rs_abi.rlib"
"$RUSTC" --edition=2021 --crate-name nv_rs_core --crate-type=rlib src/nvidia/src/lib.rs --extern nv_rs_abi="$TASK_OUT/libnv_rs_abi.rlib" -o "$TASK_OUT/libnv_rs_core.rlib"
"$RUSTC" --edition=2021 --test tests/native-compute/fixture.rs --extern nv_rs_core="$TASK_OUT/libnv_rs_core.rlib" --extern nv_rs_abi="$TASK_OUT/libnv_rs_abi.rlib" -L dependency="$TASK_OUT" -C link-arg="$TASK_OUT/oracle.o" -o "$TASK_OUT/fixture"
"$TASK_OUT/fixture"
