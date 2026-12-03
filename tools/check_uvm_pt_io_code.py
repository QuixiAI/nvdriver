#!/usr/bin/env python3
"""Code check of the page-table pool run helpers of kernel-open/nvidia/uvm_node.c (the pt=1
PTE-write fix) in an x86-64 object: the kernel-flag build of tests/uvm-pt-io/kcode.c that
tools/check_uvm_pt_io.sh makes, or a built nvidia_rs.ko (tools/check_uvm_pt_io.sh --ko).

usage: check_uvm_pt_io_code.py <object or .ko>

From `objdump -dr --disassemble=<function>`, for nv_rs_uvm_pt_io_zero_qwords,
nv_rs_uvm_pt_io_zero and nv_rs_uvm_pt_io_write64_batch:
- each is present;
- none reaches anything outside itself but __fentry__, the return thunk and, from
  nv_rs_uvm_pt_io_zero, nv_rs_uvm_pt_io_zero_qwords: no memset_io, memset or memcpy (an
  earlier revision zeroed every pool page with memset_io, one store per byte in an ESXi hypervisor guest, 117 us a
  page) and no indirect call or jump;
- no string instruction (rep stos, rep movs), and every store that is not to the stack is 8
  bytes wide;
- nv_rs_uvm_pt_io_zero has its fence (sfence, the wmb() that keeps the zeros ahead of the PDE
  that publishes the page), and the two run helpers have none;
- nv_rs_uvm_pt_io_write64_batch has a straight run of at least 8 such stores with nothing
  between them but register-only instructions (lea and the like): no load, no other memory
  access, no call or branch. The values sit in registers and the BAR1 stores go back to back.
Prints one line per function, then UVM_PT_IO_CODE PASS or FAIL; exit status 0 only on PASS."""
import re
import subprocess
import sys

FUNCS = ("nv_rs_uvm_pt_io_zero_qwords", "nv_rs_uvm_pt_io_zero", "nv_rs_uvm_pt_io_write64_batch")
REACH = {
    "nv_rs_uvm_pt_io_zero_qwords": {"__fentry__", "__x86_return_thunk"},
    "nv_rs_uvm_pt_io_zero": {"__fentry__", "__x86_return_thunk", "nv_rs_uvm_pt_io_zero_qwords"},
    "nv_rs_uvm_pt_io_write64_batch": {"__fentry__", "__x86_return_thunk"},
}
MIN_RUN = 8
INSN = re.compile(r"^\s*([0-9a-f]+):\s+(\S.*)$")
RELOC = re.compile(r"^\s*([0-9a-f]+):\s+(R_X86_64_\S+)\s+(\S+)")
HEAD = re.compile(r"^[0-9a-f]+ <(\S+)>:$")
REG64 = re.compile(r"^%(r[abcd]x|r[sd]i|r[sb]p|r(?:[89]|1[0-5]))$")
MOVS = {"mov", "movq", "movl", "movw", "movb", "movabs", "movnti"}
WIDTH = {"movq": 8, "movabs": 8, "movl": 4, "movw": 2, "movb": 1}
PREFIXES = {"lock", "notrack", "bnd", "cs", "ds", "es", "ss", "data16", "addr32"}
STRING = re.compile(r"^(rep|repz|repe|repnz|repne)$|^(stos|movs|cmps|scas|lods)[bwlq]?$")
FENCES = {"sfence", "mfence", "lfence"}


def operands(text):
    """AT&T operands, split on the commas that are not inside parentheses."""
    out, depth, cur = [], 0, ""
    for ch in text:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        if ch == "," and depth == 0:
            out.append(cur.strip())
            cur = ""
        else:
            cur += ch
    if cur.strip():
        out.append(cur.strip())
    return out


def is_mem(op):
    return "(" in op


def is_stack(op, frame):
    """An %rsp-based address, or an %rbp-based one in a function that keeps a frame pointer
    (elsewhere %rbp is an ordinary register: -fomit-frame-pointer)."""
    return "(%rsp" in op or (frame and "(%rbp" in op)


def disasm(path, fn):
    r = subprocess.run(["objdump", "-dr", "--no-show-raw-insn", "--disassemble=" + fn, path],
                       capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit("objdump failed on %s: %s" % (path, r.stderr.strip()[:300]))
    insns, relocs, inside = [], [], False
    for line in r.stdout.splitlines():
        m = HEAD.match(line)
        if m:
            inside = m.group(1) == fn
            continue
        if not inside:
            continue
        if not line.strip():
            inside = False
            continue
        m = RELOC.match(line)
        if m:
            relocs.append((int(m.group(1), 16), m.group(2), re.split(r"[+-]0x", m.group(3))[0]))
            continue
        m = INSN.match(line)
        if m:
            text = m.group(2).split("#")[0].strip()
            words = text.split(None, 1)
            mnem, rest = words[0], (words[1] if len(words) > 1 else "")
            while mnem in PREFIXES and rest:
                words = rest.split(None, 1)
                mnem, rest = words[0], (words[1] if len(words) > 1 else "")
            # The <symbol+off> annotation of a direct branch is not an operand.
            rest = re.sub(r"\s*<[^>]*>$", "", rest)
            insns.append((int(m.group(1), 16), mnem, operands(rest), text))
    return insns, relocs


def check(path, fn):
    insns, relocs = disasm(path, fn)
    bad = []
    if not insns:
        return ["missing"], {}
    reached = sorted({sym for _, _, sym in relocs})
    for sym in reached:
        if sym not in REACH[fn]:
            bad.append("reaches %s" % sym)
    stores = wide = run = best = 0
    fences = []
    frame = any(mnem == "mov" and ops == ["%rsp", "%rbp"] for _, mnem, ops, _ in insns)
    for _, mnem, ops, text in insns:
        if STRING.match(mnem):
            bad.append("string instruction: %s" % text)
        if mnem in ("call", "jmp", "callq", "jmpq") and ops and ops[0].startswith("*"):
            bad.append("indirect branch: %s" % text)
        if mnem in FENCES:
            fences.append(mnem)
        mem = [o for o in ops if is_mem(o)] if not (mnem == "lea" or mnem.startswith("nop")) else []
        store = mnem in MOVS and len(ops) == 2 and is_mem(ops[1]) and not is_mem(ops[0])
        if store and not is_stack(ops[1], frame):
            stores += 1
            width = WIDTH.get(mnem) or (8 if REG64.match(ops[0]) else 0)
            if width == 8:
                wide += 1
                run += 1
                best = max(best, run)
            else:
                bad.append("store narrower than 8 bytes: %s" % text)
                run = 0
            continue
        branch = mnem.startswith("j") or mnem.startswith("call") or mnem.startswith("ret") or mnem.startswith("loop")
        if mem or branch or mnem in FENCES or mnem.startswith("push") or mnem.startswith("pop"):
            run = 0
    if fn == "nv_rs_uvm_pt_io_zero":
        if "sfence" not in fences and "mfence" not in fences:
            bad.append("no fence after the zero")
    elif fences:
        bad.append("fence in a run helper: %s" % ", ".join(fences))
    if fn == "nv_rs_uvm_pt_io_write64_batch" and best < MIN_RUN:
        bad.append("longest straight run of 8-byte stores is %d, not %d" % (best, MIN_RUN))
    # nv_rs_uvm_pt_io_zero either stores itself (the zero run helper inlined) or calls the zero
    # run helper, whose stores are checked on its own line.
    if stores == 0 and not (fn == "nv_rs_uvm_pt_io_zero" and "nv_rs_uvm_pt_io_zero_qwords" in reached):
        bad.append("no store")
    return bad, {"instructions": len(insns), "stores": stores, "8-byte": wide, "longest run": best,
                 "fences": ",".join(fences) or "none", "reaches": ",".join(reached) or "nothing"}


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: check_uvm_pt_io_code.py <object or .ko>")
    path = sys.argv[1]
    ok = True
    for fn in FUNCS:
        bad, info = check(path, fn)
        ok &= not bad
        print("%s %s: %s%s" % ("PASS" if not bad else "FAIL", fn,
                               ", ".join("%s %s" % (k, v) for k, v in info.items()),
                               ("; " + "; ".join(bad)) if bad else ""))
    print("UVM_PT_IO_CODE %s %s" % ("PASS" if ok else "FAIL", path))
    sys.exit(0 if ok else 1)


main()
