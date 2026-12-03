#!/usr/bin/env python3
"""Part A (sysmem_large_pte) verdict of a leg from its kernel journal.

rmapi_node.c (nv_rs_sysmem_pte_report) prints one session line at each module unload:
  nvidia_rs: sysmem_pte mode=<m> param=<p> maps=<n> ... chunk_freed_pages=<n> hist=a/b/c/d/e
It prints whenever sysmem_large_pte is not 0, with gsp_debug, or when a chunk counter moved, a
partial cut was refused or an mmu_v2 guard fired. A default load (0, no gsp_debug) without a
refused cut or a guard prints none. Give one journal per arm (or per load): `journalctl -k`
text of the leg, or a harness log holding the lines printed after the unload.

usage: sysmem_pte_check.py --param 0|1|2 [--gsp-debug] [--loads N] [--min-chunks N] [--wb95]
                           [--control JOURNAL] [--leaf BASE[:LEAVES]]... JOURNAL...
       sysmem_pte_check.py --self-test [--source kernel-open/nvidia/rmapi_node.c]

Rules for every line:
  - every field present and numeric; param= is --param; mode= is 2 for param 2, else 0;
  - v2_guard=0 (an mmu_v2 walker met an MMU v3 tree, or a level had no tree level);
  - chunk_freed_pages == chunk_record_pages: no block record left at unload (the leak check
    of the chunked free path);
  - chunk_record_pages >= 512 * chunks >= 512 * chunk_records: a record's blocks are counted
    with the record (a record made without its chunked flag moves no chunk counter);
  - mode 0: no chunk counter moved and no 2 MiB leaf (bytes_2m=0, subtable_fallbacks=0);
  - map_bytes == bytes_2m + bytes_64k + bytes_4k; wb_bytes_2m <= wb_ge2m_bytes <= ge2m_bytes
    <= map_bytes; wb_bytes_2m <= bytes_2m.
Per journal:
  - param 1 or 2, or --gsp-debug: every load prints the line, so no line is SYSMEM_PTE_MISSING
    (the leg is void), and --loads N needs exactly N lines;
  - --min-chunks N: at least N order-9 blocks over the lines (a leg whose workload makes
    write-back nv_alloc_pages requests of 2 MiB or more under sysmem_large_pte=2);
  - --wb95: at least 95 % of wb_ge2m_bytes under 2 MiB leaves (95% 2 MiB leaf acceptance threshold);
  - --control: refused_cuts at most those of the paired sysmem_large_pte=0 arm's journal (a
    refusal the control also has is not Part A's);
  - --leaf BASE[:LEAVES]: a diag 0x003a line (gsp_debug) maps BASE with LEAVES 2 MiB leaves
    (default: at least one), e.g. the uaf-sysmem buffer, 64 MiB = 32 leaves.
Output, one line per journal:
  SYSMEM_PTE_OK lines=<n> param=<p> <totals>          (exit 0)
  SYSMEM_PTE_QUIET lines=0 param=0                     (exit 0: a default load printed none)
  SYSMEM_PTE_FAIL lines=<n> param=<p> reasons=<...>    (exit 1)
  SYSMEM_PTE_MISSING lines=<n> param=<p> reasons=<...> (exit 2)
"""
import os
import re
import sys

# The fields of the line, in rmapi_node.c's order; hist has five '/'-separated values.
FIELDS = ("mode param maps map_bytes bytes_2m bytes_64k bytes_4k ge2m_bytes wb_ge2m_bytes "
          "wb_bytes_2m subtable_fallbacks refused_cuts v2_guard chunk_records chunk_record_pages "
          "chunks chunk_fails chunk_budget chunk_freed_pages hist").split()
CHUNK_FIELDS = ("chunk_records", "chunk_record_pages", "chunks", "chunk_fails", "chunk_budget",
                "chunk_freed_pages")
TOTALS = ("maps", "bytes_2m", "bytes_4k", "wb_ge2m_bytes", "wb_bytes_2m", "refused_cuts",
          "chunk_records", "chunks", "chunk_record_pages", "chunk_freed_pages", "chunk_fails",
          "chunk_budget")
CHUNK_PAGES = 512

LINE_RE = re.compile(r"nvidia_rs: sysmem_pte (mode=.*)$", re.M)
PAIR_RE = re.compile(r"(\w+)=(\S+)")
DIAG_RE = re.compile(r"nvidia_rs: gsp_diag tag=0x003a a=0x([0-9a-f]+) b=0x([0-9a-f]+) "
                     r"c=0x([0-9a-f]+) d=0x([0-9a-f]+)")
FORMAT_RE = re.compile(r'"nvidia_rs: sysmem_pte (mode=[^"]*)\\n"')


def parse_line(rest):
    """Returns (fields, problem) for the text after 'nvidia_rs: sysmem_pte '."""
    pairs = PAIR_RE.findall(rest)
    keys = [k for k, _ in pairs]
    if keys != FIELDS:
        return None, "fields=" + ",".join(keys)
    out = {}
    for k, v in pairs:
        try:
            out[k] = [int(x) for x in v.split("/")] if k == "hist" else int(v)
        except ValueError:
            return None, "bad_%s=%s" % (k, v)
    if len(out["hist"]) != 5:
        return None, "hist_values=%d" % len(out["hist"])
    return out, None


def line_rules(f, param):
    """The rules every line must keep; returns the broken ones."""
    bad = []
    if f["param"] != param:
        bad.append("param=%d" % f["param"])
    want_mode = 2 if f["param"] == 2 else 0
    if f["mode"] != want_mode:
        bad.append("mode=%d_for_param=%d" % (f["mode"], f["param"]))
    if f["v2_guard"]:
        bad.append("v2_guard=%d" % f["v2_guard"])
    if f["chunk_freed_pages"] != f["chunk_record_pages"]:
        bad.append("chunk_freed_pages=%d!=chunk_record_pages=%d"
                   % (f["chunk_freed_pages"], f["chunk_record_pages"]))
    if f["chunk_record_pages"] < CHUNK_PAGES * f["chunks"]:
        bad.append("chunk_record_pages=%d<512*chunks=%d" % (f["chunk_record_pages"], f["chunks"]))
    if f["chunks"] < f["chunk_records"]:
        bad.append("chunks=%d<chunk_records=%d" % (f["chunks"], f["chunk_records"]))
    if f["mode"] == 0:
        moved = [k for k in CHUNK_FIELDS + ("bytes_2m", "subtable_fallbacks") if f[k]]
        if moved:
            bad.append("mode0_moved=" + "+".join(moved))
    if f["map_bytes"] != f["bytes_2m"] + f["bytes_64k"] + f["bytes_4k"]:
        bad.append("map_bytes=%d!=leaf_bytes=%d"
                   % (f["map_bytes"], f["bytes_2m"] + f["bytes_64k"] + f["bytes_4k"]))
    if not f["wb_bytes_2m"] <= f["wb_ge2m_bytes"] <= f["ge2m_bytes"] <= f["map_bytes"]:
        bad.append("ge2m_terms_out_of_order")
    if f["wb_bytes_2m"] > f["bytes_2m"]:
        bad.append("wb_bytes_2m>bytes_2m")
    return bad


def lines_of(text):
    """(fields or None, problem) per sysmem_pte line, in journal order."""
    return [parse_line(m.group(1).strip()) for m in LINE_RE.finditer(text)]


def check(text, param, gsp_debug=False, loads=None, min_chunks=None, wb95=False,
          control=None, leaves=()):
    """Returns (verdict, exit code) for one journal's text."""
    parsed = lines_of(text)
    head = "lines=%d param=%d" % (len(parsed), param)
    broken, missing = [], []
    good = []
    for k, (f, problem) in enumerate(parsed):
        if problem:
            broken.append("line%d_%s" % (k + 1, problem))
            continue
        broken.extend("line%d_%s" % (k + 1, b) for b in line_rules(f, param))
        good.append(f)
    must_print = param != 0 or gsp_debug
    if must_print and not parsed:
        missing.append("no_sysmem_pte_line")
    if loads is not None and len(parsed) != loads:
        (missing if len(parsed) < loads else broken).append("lines=%d_for_loads=%d" % (len(parsed), loads))
    tot = {k: sum(f[k] for f in good) for k in TOTALS}
    if min_chunks is not None and tot["chunks"] < min_chunks:
        broken.append("chunks=%d<%d" % (tot["chunks"], min_chunks))
    if wb95:
        if not tot["wb_ge2m_bytes"]:
            broken.append("wb95_no_writeback_maps_of_2m")
        elif tot["wb_bytes_2m"] * 100 < 95 * tot["wb_ge2m_bytes"]:
            broken.append("wb95=%d/%d" % (tot["wb_bytes_2m"], tot["wb_ge2m_bytes"]))
    extra = []
    if control is not None:
        ctl = [f for f, problem in lines_of(control) if not problem]
        ctl_cuts = sum(f["refused_cuts"] for f in ctl)
        extra.append("control_refused_cuts=%d" % ctl_cuts)
        if tot["refused_cuts"] > ctl_cuts:
            broken.append("refused_cuts=%d>control=%d" % (tot["refused_cuts"], ctl_cuts))
    if leaves:
        diags = [(int(b, 16), int(c, 16) & 0xFFFFFFFF) for _, b, c, _ in DIAG_RE.findall(text)]
        for base, want in leaves:
            seen = [n for b, n in diags if b == base]
            if not seen:
                broken.append("no_0x003a_for_%x" % base)
            elif not any(n == want if want is not None else n > 0 for n in seen):
                broken.append("leaves_%x=%s" % (base, "/".join(str(n) for n in seen)))
    if broken:
        return "SYSMEM_PTE_FAIL %s reasons=%s" % (head, ",".join(broken + missing)), 1
    if missing:
        return "SYSMEM_PTE_MISSING %s reasons=%s" % (head, ",".join(missing)), 2
    if not parsed:
        return "SYSMEM_PTE_QUIET %s" % head, 0
    body = " ".join("%s=%d" % (k, tot[k]) for k in TOTALS)
    return " ".join(["SYSMEM_PTE_OK", head, body] + extra), 0


def _line(**kw):
    f = {k: 0 for k in FIELDS}
    f["hist"] = [0, 0, 0, 0, 0]
    f.update(kw)
    text = " ".join("%s=%s" % (k, "/".join(map(str, f[k])) if k == "hist" else f[k]) for k in FIELDS)
    return "[ 812.000001] nvidia_rs: sysmem_pte %s\n" % text


def _format_fields(source):
    """The field names of the pr_info format in rmapi_node.c, '=%...' pairs in order."""
    with open(source, "r", encoding="utf-8") as f:
        src = f.read()
    m = FORMAT_RE.search(src)
    if not m:
        return None
    return re.findall(r"(\w+)=%", m.group(1))


def self_test(source=None):
    if source is None:
        here = os.path.dirname(os.path.abspath(__file__))
        source = os.path.join(here, "..", "kernel-open", "nvidia", "rmapi_node.c")
    fields = _format_fields(source)
    assert fields == FIELDS, "rmapi_node.c's sysmem_pte format has %r, the parser %r" % (fields, FIELDS)
    two_mib, blocks = 1 << 21, 32
    # A 64 MiB write-back buffer under 32 leaves plus a 16 KiB tail map, and its blocks freed.
    rs2 = _line(mode=2, param=2, maps=2, map_bytes=blocks * two_mib + 0x4000, bytes_2m=blocks * two_mib,
                bytes_4k=0x4000, ge2m_bytes=blocks * two_mib, wb_ge2m_bytes=blocks * two_mib,
                wb_bytes_2m=blocks * two_mib, chunk_records=1, chunk_record_pages=blocks * 512 + 4,
                chunks=blocks, chunk_freed_pages=blocks * 512 + 4, hist=[blocks, 0, 0, 0, 0])
    diag = ("nvidia_rs: gsp_diag tag=0x003a a=0x5c000077 b=0x7a37e0000000 c=0x%x d=0x0\n" % blocks)
    cases = [
        (rs2, dict(param=2), "SYSMEM_PTE_OK lines=1 param=2", 0),
        (rs2 + diag, dict(param=2, gsp_debug=True, loads=1, min_chunks=1, wb95=True,
                          leaves=[(0x7A37E0000000, 32)]), "chunks=32", 0),
        ("", dict(param=2), "SYSMEM_PTE_MISSING", 2),
        ("", dict(param=0, gsp_debug=True), "SYSMEM_PTE_MISSING", 2),
        ("", dict(param=0), "SYSMEM_PTE_QUIET", 0),
        (rs2, dict(param=2, loads=2), "SYSMEM_PTE_MISSING", 2),
        (rs2 + rs2, dict(param=2, loads=2), "chunks=64", 0),
        (rs2 + rs2, dict(param=2, loads=1), "lines=2_for_loads=1", 1),
        # The wrong parameter for the arm voids it.
        (rs2, dict(param=0), "line1_param=2", 1),
        (_line(mode=0, param=2), dict(param=2), "mode=0_for_param=2", 1),
        (_line(mode=2, param=1), dict(param=1), "mode=2_for_param=1", 1),
        (_line(mode=0, param=1), dict(param=1), "SYSMEM_PTE_OK", 0),
        (_line(v2_guard=1), dict(param=0), "line1_v2_guard=1", 1),
        # A default load that refused a cut prints the line: reported, not failed.
        (_line(refused_cuts=3), dict(param=0), "refused_cuts=3", 0),
        (_line(refused_cuts=3), dict(param=0, control=_line(refused_cuts=3)), "control_refused_cuts=3", 0),
        (rs2.replace("refused_cuts=0", "refused_cuts=2"), dict(param=2, control=""),
         "refused_cuts=2>control=0", 1),
        # A record left at unload, and the slip where a record never gets its chunked flag (the
        # old bookkeeping then counted the record and its blocks, but none of its pages).
        (rs2.replace("chunk_freed_pages=%d" % (blocks * 512 + 4), "chunk_freed_pages=0"),
         dict(param=2), "chunk_freed_pages=0!=chunk_record_pages", 1),
        (_line(mode=2, param=2, chunk_records=1, chunks=32), dict(param=2), "512*chunks", 1),
        (_line(mode=2, param=2, chunk_records=2, chunks=1, chunk_record_pages=512, chunk_freed_pages=512),
         dict(param=2), "chunks=1<chunk_records=2", 1),
        # Under the current bookkeeping that slip leaves every chunk counter at 0: --min-chunks.
        (_line(mode=2, param=2), dict(param=2, min_chunks=1), "chunks=0<1", 1),
        (_line(mode=0, param=0, chunks=1, chunk_records=1, chunk_record_pages=512,
               chunk_freed_pages=512), dict(param=0), "mode0_moved=", 1),
        (_line(mode=0, param=0, maps=1, map_bytes=two_mib, bytes_2m=two_mib),
         dict(param=0, gsp_debug=True), "mode0_moved=bytes_2m", 1),
        (_line(mode=2, param=2, maps=1, map_bytes=two_mib, bytes_4k=0x1000), dict(param=2),
         "map_bytes=2097152!=leaf_bytes=4096", 1),
        (_line(mode=2, param=2, maps=1, map_bytes=two_mib, bytes_2m=two_mib, ge2m_bytes=two_mib,
               wb_bytes_2m=two_mib), dict(param=2), "ge2m_terms_out_of_order", 1),
        (_line(mode=2, param=2, maps=1, map_bytes=two_mib, bytes_4k=two_mib, ge2m_bytes=two_mib,
               wb_ge2m_bytes=two_mib), dict(param=2, wb95=True), "wb95=0/2097152", 1),
        (_line(mode=2, param=2), dict(param=2, wb95=True), "wb95_no_writeback_maps_of_2m", 1),
        (rs2 + diag, dict(param=2, leaves=[(0x7A37E0000000, 31)]), "leaves_7a37e0000000=32", 1),
        (rs2, dict(param=2, leaves=[(0x7A37E0000000, None)]), "no_0x003a_for_7a37e0000000", 1),
        (rs2.replace(" hist=", " extra=1 hist="), dict(param=2), "line1_fields=", 1),
        (rs2.replace("maps=2", "maps=x"), dict(param=2), "line1_bad_maps=x", 1),
    ]
    for n, (text, kw, want, rc) in enumerate(cases):
        line, got_rc = check(text, **kw)
        assert want in line and got_rc == rc, "case %d: %r rc=%d, want %r rc=%d" % (n, line, got_rc, want, rc)
    print("sysmem_pte_check self-test: %d cases ok, %d fields match %s"
          % (len(cases), len(FIELDS), os.path.relpath(source)))
    return 0


def _leaf(arg):
    base, _, n = arg.partition(":")
    return int(base, 16), (int(n) if n else None)


def main(argv):
    args = argv[1:]
    if args[:1] == ["--self-test"]:
        return self_test(args[2] if args[1:2] == ["--source"] and len(args) > 2 else None)
    kw = {"leaves": []}
    param, paths = None, []
    try:
        while args:
            a = args.pop(0)
            if a == "--param":
                param = int(args.pop(0))
            elif a == "--gsp-debug":
                kw["gsp_debug"] = True
            elif a == "--loads":
                kw["loads"] = int(args.pop(0))
            elif a == "--min-chunks":
                kw["min_chunks"] = int(args.pop(0))
            elif a == "--wb95":
                kw["wb95"] = True
            elif a == "--control":
                with open(args.pop(0), "r", encoding="utf-8", errors="replace") as f:
                    kw["control"] = f.read()
            elif a == "--leaf":
                kw["leaves"].append(_leaf(args.pop(0)))
            else:
                paths.append(a)
    except (IndexError, ValueError):
        param = None
    if param not in (0, 1, 2) or not paths:
        sys.stderr.write(__doc__)
        return 64
    worst = 0
    for p in paths:
        with open(p, "r", encoding="utf-8", errors="replace") as f:
            line, rc = check(f.read(), param, **kw)
        print("%s %s" % (line, p))
        worst = max(worst, rc)
    return worst


if __name__ == "__main__":
    sys.exit(main(sys.argv))
