#!/usr/bin/env python3
"""Teardown verdict of a GA100 test run from its kernel journal.

Checks whether GSP-RM stopped cleanly during module unload without retiring the device.
A host-level FLR before driver rebind can mask an unverified stop; this tool parses the
kernel journal bringup notes, DMA context close checks, and rmapi warn codes to verify
each unload sequence.

usage: teardown_check.py [--abi 580|615] [--bdf 0000:02:00.0] JOURNAL...
       teardown_check.py --self-test

JOURNAL is `journalctl -k` text, or a harness log holding it. Lines read:
  "<bdf>: bringup note <code> <value>" (gpu_owner.c), "a DMA context was dropped open"
  (dma_adapter.c) and "rmapi warn code=<n>" (rmapi_node.c).
Per unload (each NOTE_GSP_UNLOAD 47530005):
  - exactly one NOTE_GSP_SUSPEND 47530017, of value 0: under 615 it comes before 47530005
    (the GSP_SUSPEND wait), under 580 after it (the quiesce's own wait);
  - NOTE_GSP_QUIESCE 47530012 and NOTE_GSP_QUIESCE_SEC2 47530053, when present, are 0;
  - no NOTE_GSP_BOOT_DEAD 47530050 until the next unload;
  - NOTE_GSP_SUSPEND_DRAIN 4753001c (615: the suspend wait's drain stopped on an error and a
    MAILBOX0 poll decided) is reported, not failed.
Anywhere in the journal: no "a DMA context was dropped open" and no "rmapi warn code=<n>"
(code=8 GSP_STOP_UNVERIFIED_PINS_KEPT retires; any other warn code including 15/16/17 fails).
Output, one line per journal:
  TEARDOWN_VERIFIED unloads=<n> abi=<abi> [SUSPEND_DRAIN_FALLBACK=<v>...]
  TEARDOWN_RETIRED unloads=<n> abi=<abi> reasons=<...>     (exit 1)
  TEARDOWN_UNVERIFIED unloads=<n> abi=<abi> reasons=<...>  (exit 1: a rule broken, no retire)
  TEARDOWN_NO_UNLOAD                                       (exit 2: no 47530005 in the journal)
Under 580 a non-zero 47530017 alone does not retire (quiesce_tu102 ignores the wait result),
so it is TEARDOWN_UNVERIFIED unless a retire line is present too.
"""
import re
import sys

NOTE_UNLOAD = 0x47530005
NOTE_QUIESCE = 0x47530012
NOTE_SUSPEND = 0x47530017
NOTE_SUSPEND_DRAIN = 0x4753001C
NOTE_BOOT_DEAD = 0x47530050
NOTE_QUIESCE_SEC2 = 0x47530053

NOTE_RE = re.compile(r"(?P<bdf>[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]): bringup note "
                     r"(?P<code>[0-9a-f]{8}) (?P<value>[0-9a-f]{8})")
WARN_ANY_RE = re.compile(r"rmapi warn code=(\d+)\b")
DROPPED_RE = re.compile(r"a DMA context was dropped open")
ABI_RE = re.compile(r"gsp_abi=(580|615|620)\b")


def check(text, abi=None, bdf=None):
    """Returns (verdict, exit code) for one journal's text."""
    if abi is None:
        found = ABI_RE.findall(text)
        abi = found[-1] if found else None
    notes = []
    for m in NOTE_RE.finditer(text):
        if bdf and m.group("bdf") != bdf:
            continue
        notes.append((int(m.group("code"), 16), int(m.group("value"), 16)))
    unloads = [i for i, n in enumerate(notes) if n[0] == NOTE_UNLOAD]
    retired, broken, info = [], [], []
    if DROPPED_RE.search(text):
        retired.append("dma_context_dropped_open")
    seen_warns = set()
    for wm in WARN_ANY_RE.finditer(text):
        code = int(wm.group(1))
        if code in seen_warns:
            continue
        seen_warns.add(code)
        if code == 8:
            retired.append("warn_code_8_pins_kept")
        else:
            broken.append("warn_code_%d" % code)
    if not unloads:
        return "TEARDOWN_NO_UNLOAD notes=%d" % len(notes), 2
    if abi is None:
        # 615 notes the suspend wait before the unload note, 580 after it.
        first = unloads[0]
        abi = "615" if any(c == NOTE_SUSPEND for c, _ in notes[:first]) else "580"
        abi += "(inferred)"
    is_615 = abi.startswith("615")
    for k, i in enumerate(unloads):
        lo = unloads[k - 1] + 1 if k else 0
        hi = unloads[k + 1] if k + 1 < len(unloads) else len(notes)
        before, after = notes[lo:i], notes[i + 1:hi]
        tag = "unload%d" % (k + 1)
        if notes[i][1] != 0:
            broken.append("%s_unload=%08x" % (tag, notes[i][1]))
        suspend = [v for c, v in (before if is_615 else after) if c == NOTE_SUSPEND]
        if len(suspend) != 1:
            broken.append("%s_suspend_notes=%d" % (tag, len(suspend)))
        for v in suspend:
            if v != 0:
                broken.append("%s_suspend=%08x" % (tag, v))
        for c, v in after:
            if c in (NOTE_QUIESCE, NOTE_QUIESCE_SEC2) and v != 0:
                broken.append("%s_%08x=%08x" % (tag, c, v))
            if c == NOTE_BOOT_DEAD:
                retired.append("%s_boot_dead=%08x" % (tag, v))
        for c, v in before + after:
            if c == NOTE_SUSPEND_DRAIN:
                info.append("SUSPEND_DRAIN_FALLBACK=%08x" % v)
    head = "unloads=%d abi=%s" % (len(unloads), abi)
    if retired:
        return "TEARDOWN_RETIRED %s reasons=%s" % (head, ",".join(retired + broken)), 1
    if broken:
        return "TEARDOWN_UNVERIFIED %s reasons=%s" % (head, ",".join(broken)), 1
    return " ".join(["TEARDOWN_VERIFIED", head] + info), 0


def _journal(*pairs, extra=""):
    bdf = "0000:02:00.0"
    lines = ["[ %d.000000] nvidia_rs %s: bringup note %08x %08x" % (100 + i, bdf, c, v)
             for i, (c, v) in enumerate(pairs)]
    return "\n".join(lines) + "\n" + extra


def self_test():
    ok_615 = _journal((NOTE_SUSPEND, 0), (NOTE_UNLOAD, 0), (NOTE_QUIESCE, 0), (0x47530011, 0))
    ok_580 = _journal((NOTE_UNLOAD, 0), (NOTE_SUSPEND, 0), (NOTE_QUIESCE, 0), (NOTE_QUIESCE_SEC2, 0))
    cases = [
        (ok_615, "615", "TEARDOWN_VERIFIED", 0),
        (ok_580, "580", "TEARDOWN_VERIFIED", 0),
        (ok_615, None, "TEARDOWN_VERIFIED unloads=1 abi=615(inferred)", 0),
        (ok_580 + "RS_PARAMS gsp_abi=580\n", None, "TEARDOWN_VERIFIED unloads=1 abi=580", 0),
        # 615 suspend wait timed out: the strict rule retires the GA100 and keeps the DMA set.
        (_journal((NOTE_SUSPEND, 0x80000065), (NOTE_UNLOAD, 0), (NOTE_QUIESCE, 0),
                  (NOTE_BOOT_DEAD, 0xffffffed),
                  extra="nvidia_rs: a DMA context was dropped open with 9 allocations\n"),
         "615", "TEARDOWN_RETIRED", 1),
        # The drain stopped on a frame error, the MAILBOX0 poll then saw the suspend.
        (_journal((NOTE_SUSPEND_DRAIN, 0x80000025), (NOTE_SUSPEND, 0), (NOTE_UNLOAD, 0),
                  (NOTE_QUIESCE, 0)), "615", "SUSPEND_DRAIN_FALLBACK=80000025", 0),
        # 580: a failed suspend wait does not retire, but is not a verified teardown either.
        (_journal((NOTE_UNLOAD, 0), (NOTE_SUSPEND, 0x80000065), (NOTE_QUIESCE, 0)),
         "580", "TEARDOWN_UNVERIFIED", 1),
        # Wrong order for the ABI: the suspend note sits on the other side of the unload.
        (ok_580, "615", "TEARDOWN_UNVERIFIED", 1),
        (_journal((NOTE_SUSPEND, 0), (NOTE_UNLOAD, 0x80000040), (NOTE_QUIESCE, 0)),
         "615", "TEARDOWN_UNVERIFIED", 1),
        (ok_615 + "nvidia_rs: rmapi warn code=8 a=0x201 b=0x2 c=0x0\n", "615", "TEARDOWN_RETIRED", 1),
        (ok_615 + "nvidia_rs: rmapi warn code=15 a=0x201 b=0x101 c=0x200000\n", "615", "warn_code_15", 1),
        (ok_615 + "nvidia_rs: rmapi warn code=16 a=0x1 b=0x0 c=0x0\n", "615", "warn_code_16", 1),
        (ok_615 + "nvidia_rs: rmapi warn code=17 a=0x101 b=0x1000000000 c=0x8000000\n", "615", "warn_code_17", 1),
        (_journal((NOTE_SUSPEND, 0), (NOTE_UNLOAD, 0), (NOTE_QUIESCE, 0x80000040)),
         "615", "TEARDOWN_UNVERIFIED", 1),
        ("no notes here\n", "615", "TEARDOWN_NO_UNLOAD", 2),
        # Two loads in one journal: each unload has its own suspend note.
        (ok_615 + ok_615, "615", "TEARDOWN_VERIFIED unloads=2", 0),
        (ok_580 + _journal((NOTE_UNLOAD, 0)), "580", "unload2_suspend_notes=0", 1),
    ]
    for n, (text, abi, want, rc) in enumerate(cases):
        line, got_rc = check(text, abi)
        assert want in line and got_rc == rc, "case %d: %r rc=%d, want %r rc=%d" % (n, line, got_rc, want, rc)
    # Another GPU's notes are ignored with --bdf.
    other = ok_615.replace("0000:02:00.0", "0000:01:00.0")
    line, rc = check(other, "615", "0000:02:00.0")
    assert rc == 2, line
    print("teardown_check self-test: %d cases ok" % (len(cases) + 1))
    return 0


def main(argv):
    if argv[1:] == ["--self-test"]:
        return self_test()
    abi = bdf = None
    paths = []
    args = argv[1:]
    while args:
        a = args.pop(0)
        if a == "--abi" and args:
            abi = args.pop(0)
        elif a == "--bdf" and args:
            bdf = args.pop(0)
        else:
            paths.append(a)
    if not paths:
        sys.stderr.write(__doc__)
        return 64
    worst = 0
    for p in paths:
        with open(p, "r", encoding="utf-8", errors="replace") as f:
            line, rc = check(f.read(), abi, bdf)
        print("%s %s" % (line, p))
        worst = max(worst, rc)
    return worst


if __name__ == "__main__":
    sys.exit(main(sys.argv))
