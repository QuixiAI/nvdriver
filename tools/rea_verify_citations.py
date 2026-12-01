#!/usr/bin/env python3
"""List (and optionally decompile) every `_nv<N>rm` citation in given sources.

The closed driver's symbol names are per-build: the same `_nv041392rm` is a different
function in 580.178.04 and 620.73.04, so a citation is only meaningful for the release it
was taken from. This tool collects the citations a file makes, so they can be re-checked
against the 580 decompilation (`tools/rea_decompile.sh`).

Usage:
  python3 tools/rea_verify_citations.py src/nvidia/src/gpu/gsp_boot.rs [more files...]
  python3 tools/rea_verify_citations.py --decompile src/nvidia/src/gpu/gsp_boot.rs

--decompile writes the pseudocode of each cited symbol to target/rea/<symbol>.c
(the bodies stay in the build tree, not in the source tree). A symbol the cached
project does not contain, or a wrapper run that fails, is reported as a failure and
makes the tool exit nonzero; an existing body is never replaced by an empty retry.
"""

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

CITATION = re.compile(r"_nv\d{6}rm")


def citations(path: Path) -> dict[str, list[int]]:
    found: dict[str, list[int]] = {}
    for number, line in enumerate(path.read_text().splitlines(), start=1):
        for symbol in CITATION.findall(line):
            found.setdefault(symbol, []).append(number)
    return found


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", nargs="+", type=Path)
    parser.add_argument(
        "--decompile",
        action="store_true",
        help="run tools/rea_decompile.sh for every cited symbol",
    )
    parser.add_argument(
        "--project",
        default="rm580",
        help="cached Ghidra project (default rm580)",
    )
    args = parser.parse_args()

    repo = Path(__file__).resolve().parent.parent
    wrapper = repo / "tools" / "rea_decompile.sh"
    all_symbols: dict[str, list[str]] = {}

    for source in args.sources:
        if not source.is_file():
            print(f"missing: {source}", file=sys.stderr)
            return 2
        found = citations(source)
        for symbol, lines in sorted(found.items()):
            where = ", ".join(str(n) for n in lines)
            print(f"{source}:{where} {symbol}")
            all_symbols.setdefault(symbol, []).append(str(source))

    print(f"\n{len(all_symbols)} distinct citations in {len(args.sources)} file(s)")

    if not args.decompile:
        return 0

    out_dir = repo / "target" / "rea"
    out_dir.mkdir(parents=True, exist_ok=True)
    # Inherit the caller's environment (PATH, GHIDRA_*, heap limits) and only pin the project.
    env = {**os.environ, "REA_PROJECT_NAME": args.project}
    failures: list[str] = []
    for symbol in sorted(all_symbols):
        result = subprocess.run(
            [str(wrapper), symbol],
            capture_output=True,
            text=True,
            check=False,
            env=env,
        )
        body = result.stdout
        out = out_dir / f"{symbol}.c"
        ok = (
            result.returncode == 0
            and f"==== {symbol} @" in body
            and "FAILED" not in body
            and "not found" not in body
        )
        if ok:
            out.write_text(body)
            print(f"ok {symbol} -> target/rea/{symbol}.c")
            continue
        failures.append(symbol)
        reason = (
            f"no function {symbol} in project {args.project}"
            if "not found" in body
            else (result.stderr.strip().splitlines() or ["wrapper produced no output"])[-1]
        )
        kept = "existing body kept" if out.exists() else "not written"
        print(f"fail {symbol} ({reason}; {kept})", file=sys.stderr)

    if failures:
        print(f"{len(failures)} of {len(all_symbols)} failed: {', '.join(failures)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
