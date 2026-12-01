#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/native-compute"
mkdir -p "$TASK_OUT"
RUSTC=${RUSTC:-rustc}
# NVIDIA open-gpu-doc checkout: NV_RS_OPEN_GPU_DOC, else the geodd03 copy, else a sibling clone.
OPEN_GPU_DOC=${NV_RS_OPEN_GPU_DOC:-/home/geodd/nvidia-driver/analysis-580.178.04/reference/open-gpu-doc}
[ -d "$OPEN_GPU_DOC" ] || OPEN_GPU_DOC="$TASK_ROOT/../open-gpu-doc"
cc -std=c11 -Wall -Wextra -Werror -I"$OPEN_GPU_DOC/classes/compute" -c tests/native-compute/oracle.c -o "$TASK_OUT/oracle.o"
"$RUSTC" --edition=2024 --crate-name nv_rs_abi --crate-type=rlib src/common/abi/src/lib.rs -o "$TASK_OUT/libnv_rs_abi.rlib"
"$RUSTC" --edition=2024 --crate-name nv_rs_core --crate-type=rlib src/nvidia/src/lib.rs --extern nv_rs_abi="$TASK_OUT/libnv_rs_abi.rlib" -o "$TASK_OUT/libnv_rs_core.rlib"
"$RUSTC" --edition=2024 --test tests/native-compute/fixture.rs --extern nv_rs_core="$TASK_OUT/libnv_rs_core.rlib" --extern nv_rs_abi="$TASK_OUT/libnv_rs_abi.rlib" -L dependency="$TASK_OUT" -C link-arg="$TASK_OUT/oracle.o" -o "$TASK_OUT/fixture"
"$TASK_OUT/fixture"
