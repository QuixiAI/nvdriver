#!/usr/bin/env python3
"""audit-reachability.py — find `pub fn`s with no production caller.

The [R] pass of the bad-pattern audit, adapted to the nvdriver workspace. It
catches a defect class the grep-based audit structurally cannot: code that
compiles, passes its own unit tests, is documented as live, and is reached by
no production path.

Method: collect every `pub fn` in the Cargo workspace src trees and in the
kernel staticlib crate (`src/nvidia/kernel/`, built by rustc rather than
Cargo), then count references outside (a) its own definition, (b) `use` /
`pub use` re-exports, and (c) `#[cfg(test)]` regions. Zero remaining references
means nothing but tests can reach it.

Informational, not a hard gate: a workspace legitimately carries public API for
its kernel-side callers and future consumers, so a nonzero count is expected.
The value is the *diff* — a symbol appearing here that a doc or README calls
shipped is the bug. Run it when marking something complete.

Usage: scripts/audit-reachability.py [--list]
"""
import re
import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from audit_bad_patterns import lex_rust_lines, test_mask as _shared_test_mask  # noqa: E402

# `pub fn`, `pub(crate) fn`, `pub unsafe fn`, `pub async fn`, `pub const fn`,
# `pub extern "C" fn`.
DEF_RE = re.compile(
    r'^\s*pub(?:\(crate\))?\s+(?:const\s+)?(?:unsafe\s+)?(?:async\s+)?'
    r'(?:extern\s+"[^"]*"\s+)?fn\s+([a-z_][a-z0-9_]*)\s*[(<]'
)
IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def test_mask(lines, structural=None):
    """True for lines inside a `#[cfg(test)]` item, tracked by structural tokens."""
    return _shared_test_mask(lines, structural)


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    # `src/**/src/**/*.rs` covers the Cargo workspace members. The kernel crate
    # (`src/nvidia/kernel/`) is not a Cargo member — it is a rustc staticlib
    # built by `src/nvidia/kernel/run-host-fixtures.sh` — so its path has only
    # one `src` component and the glob above silently skipped all 86 files.
    # Scanning it is not optional: its `extern "C"` exports are the callers for
    # a large part of `src/nvidia/src/`, so omitting it inflates the count in
    # the GPU modules as well as hiding the kernel crate's own dead code.
    candidates = set(root.glob("src/**/src/**/*.rs"))
    candidates |= set(root.glob("src/nvidia/kernel/**/*.rs"))
    files = sorted(
        p
        for p in candidates
        # Test-only modules live inside src/ here (unlike peregrine's
        # crates/*/tests), so they must be excluded explicitly: the parent's
        # #[cfg(test)] attribute is not visible when the file is read alone.
        if not p.name.endswith(("_tests.rs", "_test.rs", "_vectors.rs"))
        and p.name != "tests.rs"
    )

    defs: dict[str, list[tuple[Path, int]]] = {}
    refs: Counter[str] = Counter()
    for f in files:
        lines = f.read_text(errors="replace").splitlines()
        uncommented, structural = lex_rust_lines(lines)
        mask = test_mask(lines, structural)
        for i, uline in enumerate(uncommented):
            stripped = uline.strip()
            if not stripped or stripped.startswith("#!"):
                continue
            if mask[i]:
                continue
            m = DEF_RE.match(uline)
            if m:
                name = m.group(1)
                defs.setdefault(name, []).append((f, i + 1))
                # Drop the declaration itself before counting references, so a
                # symbol cannot vouch for its own reachability.
                rest = uline[: m.start(1)] + uline[m.end(1) :]
                refs.update(IDENT_RE.findall(rest))
            elif not stripped.startswith(("use ", "pub use")):
                refs.update(IDENT_RE.findall(uline))

    suspect = []
    for name, sites in sorted(defs.items()):
        if refs[name] == 0:
            dfile, dline = sites[0]
            suspect.append((name, dfile.relative_to(root), dline))

    print(f"[R] pub fns with no production caller (INFO): {len(suspect)}")
    # Bare-name matching: a method sharing a name with any called function
    # scores as reached. Treat common names (`new`, `load`, `get`, `push`,
    # `len`, `clear`, `reset`) as unchecked, not clean.
    print("      note: bare-name matching — common method names are unchecked, not clean")
    if "--list" in sys.argv:
        for name, f, ln in suspect:
            print(f"      {f}:{ln}: {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
