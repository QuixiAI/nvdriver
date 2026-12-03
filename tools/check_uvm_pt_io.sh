#!/bin/sh
# Host checks of the page-table pool run helpers of kernel-open/nvidia/uvm_node.c, the C half of
# the pt=1 PTE-write fix (nv_rs_uvm_pt_io_run, _zero_qwords, _zero, _write64, _write64_batch).
# The Rust host tests stand these functions in, so nothing else compiles them before a kernel
# build. No kernel headers, no device access, no module load.
#   tools/check_uvm_pt_io.sh           cuts the five helpers out of uvm_node.c by their
#                                      definitions (exactly these five, none calling memset_io,
#                                      memset or memcpy), runs tests/uvm-pt-io/test.c on them at
#                                      -O0, at -O2 and with UBSan, then builds them with
#                                      kernel-like flags (tests/uvm-pt-io/kcode.c) and checks the
#                                      code (tools/check_uvm_pt_io_code.py). The JSON line stays
#                                      last.
#   tools/check_uvm_pt_io.sh --ko KO   the code check on the helpers of a built nvidia_rs.ko.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
if [ "${1:-}" = "--ko" ]; then
    [ $# -eq 2 ] || { echo "usage: $0 [--ko <nvidia_rs.ko>]" >&2; exit 2; }
    exec python3 -I "$ROOT/tools/check_uvm_pt_io_code.py" "$2"
fi
[ $# -eq 0 ] || { echo "usage: $0 [--ko <nvidia_rs.ko>]" >&2; exit 2; }
OUT=$ROOT/target/uvm-pt-io
mkdir -p "$OUT"
python3 -I - "$ROOT/kernel-open/nvidia/uvm_node.c" "$OUT/uvm_pt_io_helpers.c" <<'PY'
import re
import sys

src = open(sys.argv[1]).read()
want = ["nv_rs_uvm_pt_io_run", "nv_rs_uvm_pt_io_zero_qwords", "nv_rs_uvm_pt_io_zero",
        "nv_rs_uvm_pt_io_write64", "nv_rs_uvm_pt_io_write64_batch"]
if src.count("\n#define NV_RS_UVM_PT_PAGE 4096U\n") != 1:
    sys.exit("uvm-pt-io: uvm_node.c does not define NV_RS_UVM_PT_PAGE once as 4096U")
first = "\nstatic u64 __iomem *nv_rs_uvm_pt_io_run(void *io_page, u32 offset, u32 count)\n{"
last = "\nvoid nv_rs_uvm_pt_io_write64_batch(void *io_page, u32 offset, const u64 *vals, u32 count)\n{"
if src.count(first) != 1 or src.count(last) != 1:
    sys.exit("uvm-pt-io: uvm_node.c no longer defines nv_rs_uvm_pt_io_run and "
             "nv_rs_uvm_pt_io_write64_batch as this check expects; update the check with them")
a = src.index(first) + 1
b = src.index("\n}\n", src.index(last)) + 3
cut = src[a:b]
defs = re.findall(r"^[A-Za-z_][\w \t*]*?\b(nv_rs_\w+)\(", cut, re.M)
if defs != want:
    sys.exit("uvm-pt-io: the cut defines %s, expected exactly %s" % (defs, want))
code = re.sub(r"/\*.*?\*/", " ", cut, flags=re.S)
code = re.sub(r"//[^\n]*", " ", code)
calls = sorted(set(re.findall(
    r"\b(memset_io|memset|memset64|memcpy_toio|memcpy|memmove|__builtin_\w+)\b", code)))
if calls:
    sys.exit("uvm-pt-io: the helpers use %s; pool pages are zeroed and filled with writeq (a "
             "byte-wise memset_io cost 117 us per 4 KiB page in an ESXi hypervisor guest)" % ", ".join(calls))
line = src[:a].count("\n") + 1
with open(sys.argv[2], "w") as f:
    f.write('#line %d "kernel-open/nvidia/uvm_node.c"\n' % line)
    f.write(cut)
print("uvm-pt-io: cut %s from uvm_node.c lines %d-%d" % (
    ", ".join(defs), line, line + cut.count("\n") - 1))
PY
for opt in "-O0" "-O2" "-O1 -fsanitize=undefined -fno-sanitize-recover=all"; do
    n=$(printf '%s' "$opt" | tr -dc 'A-Za-z0-9')
    # shellcheck disable=SC2086
    cc -std=gnu11 -Wall -Wextra -Werror $opt -I"$OUT" "$ROOT/tests/uvm-pt-io/test.c" -o "$OUT/test-$n"
    printf 'cc %s: ' "$opt"
    "$OUT/test-$n"
done
# Kernel-like flags (x86-64, Ubuntu 6.8: no frame pointer, return thunk, IBT, no SSE).
KFLAGS="-O2 -std=gnu11 -fno-strict-aliasing -fno-common -fno-PIE -mno-sse -mno-mmx -mno-sse2 \
 -mno-3dnow -mno-avx -m64 -mno-80387 -mno-fp-ret-in-387 -mpreferred-stack-boundary=3 \
 -mskip-rax-setup -mtune=generic -mno-red-zone -mcmodel=kernel -fno-stack-protector \
 -fomit-frame-pointer -mfunction-return=thunk-extern -mindirect-branch=thunk-extern \
 -mindirect-branch-register -fcf-protection=branch -fzero-call-used-regs=used-gpr \
 -fno-asynchronous-unwind-tables"
# shellcheck disable=SC2086
cc $KFLAGS -Wall -Wextra -Werror -I"$OUT" -c "$ROOT/tests/uvm-pt-io/kcode.c" -o "$OUT/kcode.o"
python3 -I "$ROOT/tools/check_uvm_pt_io_code.py" "$OUT/kcode.o"
printf '%s\n' '{"uvm_pt_io_unit_builds":3,"uvm_pt_io_code_check":"PASS","hardware_exercised":false}'
