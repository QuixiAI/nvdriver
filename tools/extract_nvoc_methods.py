#!/usr/bin/env python3
"""Extract every NVOC exported RM control method (methodId, paramSize, flags, accessRight, owner class) from an
open-gpu-kernel-modules tree, by compiling each `src/nvidia/generated/g_*_nvoc.c` with the tree's own include paths
and defines and printing its `__nvoc_exported_method_def_<Class>[]` arrays: the compiler evaluates every
`sizeof(..._PARAMS)` exactly as NVIDIA's build does.

    python3 tools/extract_nvoc_methods.py --root OPEN_GPU_ROOT --out methods.json
    python3 tools/extract_nvoc_methods.py --root ROOT_580 --check-dossier     # compare with the closed 580 binary
    python3 tools/extract_nvoc_methods.py --root ROOT_580 --diff ROOT_615     # what changed 580 -> 615

`--check-dossier` compares the result with `analysis/closed-driver-580/rmapi-userspace.json` (the exported method
arrays decoded from nv-kernel.o_binary 580.178.04), which validates the method on 580 before it is used on 615.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from gmc_facts import DEFINES, makefile_flags  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
DOSSIER = ROOT / "analysis/closed-driver-580/rmapi-userspace.json"
ARRAY = re.compile(r"static const struct NVOC_EXPORTED_METHOD_DEF (__nvoc_exported_method_def_(\w+))\[\]")


def extract(root: Path, jobs_dir: Path):
    rm = root.resolve() / "src/nvidia"  # the compiler runs in rm: every path handed to it is absolute
    methods, failed = [], []
    for f in sorted((rm / "generated").glob("g_*_nvoc.c")):
        arrays = ARRAY.findall(f.read_text(errors="replace"))
        if not arrays:
            continue
        body = [f'#include "generated/{f.name}"', "#include <stdio.h>", "int main(void) {", "    unsigned i;"]
        for arr, cls in arrays:
            body.append(f"    for (i = 0; i < sizeof({arr}) / sizeof({arr}[0]); i++) {{")
            body.append(f"        const struct NVOC_EXPORTED_METHOD_DEF *m = &{arr}[i];")
            body.append(f'        printf("{cls} %u %u %u %u\\n", (unsigned)m->methodId, (unsigned)m->paramSize, '
                        "(unsigned)m->flags, (unsigned)m->accessRight);")
            body.append("    }")
        body += ["    return 0;", "}"]
        src, exe = jobs_dir / f"{f.stem}.c", jobs_dir / f.stem
        src.write_text("\n".join(body) + "\n")
        r = subprocess.run(["gcc", "-std=gnu11", "-w", *DEFINES, *makefile_flags(rm), "-I", str(rm),
                            "-I", str(rm / "arch/nvalloc/common/inc"), "-include", "stdatomic.h", str(src),
                            "-o", str(exe), "-no-pie", "-Wl,--unresolved-symbols=ignore-all"],
                           cwd=rm, capture_output=True, text=True)
        if r.returncode != 0:
            failed.append((f.name, r.stderr.strip().splitlines()[-1] if r.stderr.strip() else "?"))
            continue
        run = subprocess.run([str(exe)], capture_output=True, text=True)
        if run.returncode != 0:
            failed.append((f.name, f"probe exited with {run.returncode}"))
            continue
        out = run.stdout
        for line in out.splitlines():
            cls, mid, size, flags, access = line.split()
            methods.append({"class": cls, "id": int(mid), "size": int(size), "flags": int(flags),
                            "access": int(access), "file": f.name})
    return methods, failed


def by_key(methods):
    """(exporting class, methodId) -> rows: one control can be exported by several classes with different
    sizes, flags or access rights, and each export is its own entry point."""
    d = {}
    for m in methods:
        d.setdefault((m["class"], m["id"]), []).append(m)
    return d


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", required=True)
    ap.add_argument("--out")
    ap.add_argument("--check-dossier", action="store_true")
    ap.add_argument("--diff", help="second tree: report methods added, removed or changed in it")
    args = ap.parse_args()
    with tempfile.TemporaryDirectory() as d:
        methods, failed = extract(Path(args.root), Path(d))
        for name, err in failed:
            print(f"compile failed: {name}: {err}")
        print(f"{len(methods)} methods from {args.root}")
        if failed:
            # a partial method list would read as methods the release removed
            print(f"FAILED: {len(failed)} NVOC file(s) not extracted; nothing written or compared")
            return 1
        if args.out:
            Path(args.out).write_text(json.dumps(methods, indent=0))
        rc = 0
        if args.check_dossier:
            dossier = json.loads(DOSSIER.read_text())["methods"]
            # dossier rows: method, handler, flags, access, size, owner, name
            want = {(m, f, a, s) for m, _h, f, a, s, _o, _n in dossier}
            got = {(m["id"], m["flags"], m["access"], m["size"]) for m in methods}
            print(f"dossier {len(want)} entries, source {len(got)}; only in dossier {len(want - got)}, "
                  f"only in source {len(got - want)}")
            for e in sorted(want - got)[:20]:
                print("  only in binary:", [hex(x) for x in e])
            for e in sorted(got - want)[:20]:
                print("  only in source:", [hex(x) for x in e])
            rc = 1 if want != got else 0
        if args.diff:
            other, failed2 = extract(Path(args.diff), Path(d))
            for name, err in failed2:
                print(f"compile failed (second tree): {name}: {err}")
            if failed2:
                print(f"FAILED: {len(failed2)} NVOC file(s) of the second tree not extracted; no diff")
                return 1
            a, b = by_key(methods), by_key(other)
            added = sorted(set(b) - set(a))
            removed = sorted(set(a) - set(b))
            changed = sorted(i for i in set(a) & set(b)
                             if {(m["size"], m["flags"], m["access"]) for m in a[i]}
                             != {(m["size"], m["flags"], m["access"]) for m in b[i]})
            print(f"second tree: {len(other)} methods; added {len(added)}, removed {len(removed)}, "
                  f"changed {len(changed)}")
            for k in changed:
                sa = sorted({(m["size"], m["flags"], m["access"]) for m in a[k]})
                sb = sorted({(m["size"], m["flags"], m["access"]) for m in b[k]})
                print(f"  changed {k[1]:#010x} {k[0]}: (size, flags, access) {sa} -> {sb}")
            for k in added:
                print(f"  added   {k[1]:#010x} {k[0]} size {b[k][0]['size']}")
            for k in removed:
                print(f"  removed {k[1]:#010x} {k[0]} size {a[k][0]['size']}")
        return rc


if __name__ == "__main__":
    raise SystemExit(main())
