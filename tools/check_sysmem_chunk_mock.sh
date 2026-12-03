#!/bin/sh
# Host checks of Part A's C side: the session-line parser (tools/sysmem_pte_check.py) against
# the sysmem_pte format of kernel-open/nvidia/rmapi_node.c, then the order-9 chunk helpers
# (kernel-open/nvidia/rmapi_sysmem_chunk.h) against a mock buddy allocator, whose JSON line
# stays last. No kernel headers, no device access.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
python3 -I "$ROOT/tools/sysmem_pte_check.py" --self-test --source "$ROOT/kernel-open/nvidia/rmapi_node.c"
mkdir -p "$ROOT/target/sysmem-chunk-mock"
cc -std=c11 -Wall -Wextra -Werror -I"$ROOT/tests/sysmem-chunk-mock" "$ROOT/tests/sysmem-chunk-mock/test.c" -o "$ROOT/target/sysmem-chunk-mock/test"
"$ROOT/target/sysmem-chunk-mock/test"
