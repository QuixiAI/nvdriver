# REA: decompiling the closed driver on a 22 GB workstation

The REA/Ghidra path could not decompile either closed `nv-kernel.o_binary` on this
workstation: every attempt ended in `java.lang.OutOfMemoryError: Java heap space`. The cause
was not the machine.

## Cause

`$GHIDRA_INSTALL_DIR/support/analyzeHeadless` sets

```
MAXMEM_DEFAULT=2G            # line 11
GHIDRA_MAXMEM=${GHIDRA_MAXMEM:=${MAXMEM_DEFAULT}}
GHIDRA_HEADLESS_MAXMEM=${GHIDRA_HEADLESS_MAXMEM:=${GHIDRA_MAXMEM}}   # lines 16-17
```

and the REA MCP server was configured (`~/.agents/mcp.json`) with only `GHIDRA_INSTALL_DIR`
and `JAVA_HOME`, so every Ghidra launch got 2 GB for a 112,677,456-byte object.

## Fix

`GHIDRA_HEADLESS_MAXMEM=6G` is enough to import and decompile both objects on this box
(22 GB RAM; 7 GB is comfortable, more only when the machine is otherwise idle). Everything —
project, temp, scripts — stays on the local filesystem; `TMPDIR` is redirected so nothing
lands in `/tmp`.

```sh
export GHIDRA_HEADLESS_MAXMEM=6G
export TMPDIR="$HOME/nvdriver-analysis/ghidra/tmp"
mkdir -p "$TMPDIR"
export GHIDRA_HEADLESS_JAVA_OPTIONS="-XX:ActiveProcessorCount=4 -XX:-UsePerfData -Djava.io.tmpdir=$TMPDIR"

analyzeHeadless "$HOME/nvdriver-analysis/ghidra/projects" rm580 -import \
  ~/nvdriver-analysis/580.178.04/extracted/kernel/nvidia/nv-kernel.o_binary -noanalysis
analyzeHeadless "$HOME/nvdriver-analysis/ghidra/projects" rm620 -import \
  ~/nvdriver-analysis/620.73.04/extracted/kernel/nvidia/nv-kernel.o_binary -noanalysis
```

The imports are `-noanalysis`: function bodies come from the ELF symbol table, which is
enough for offsets and immediates but not for types, cross-references or struct recovery.
A full analysis run (`-process <program>` instead of `-import`) is still the prerequisite for
any struct-layout conclusion.

## Usage

```sh
tools/rea_decompile.sh _nv041392rm                        # 580.178.04 (default project)
REA_PROJECT_NAME=rm620 tools/rea_decompile.sh _nv041392rm # 620.73.04
```

Measured on this host: 2.6-3.2 s per invocation, including reopening the project.

`tools/rea_verify_citations.py` lists every `_nv<N>rm` citation a source makes, and with
`--decompile` writes each pseudocode body to `target/rea/<symbol>.c`.

## Citations are release-scoped

The obfuscated `_nv<N>rm` numbering is **per build**, not stable across releases. The same
name is a different function in 580.178.04 and 620.73.04:

```
// 580.178.04 @ 06887400
long _nv041361rm(long param_1, long param_2)      // kgspGetWprEndMargin: MB override,
                                                  // gspFwWprEnd - nonWprHeapOffset, size sum
// 620.73.04 @ 05e48680
undefined4 _nv041361rm(undefined8, undefined8, uint)   // 8-entry table lookup
```

Consequences:

- A citation in this tree is a statement about 580.178.04 only (7,861 of them exist across
  `src/` and `reports/`). None transfers to the 620 object.
- Cross-release work has to identify functions structurally (callers, assertion/string IDs,
  struct offsets) or from the open-source 620 code, which is what
  the WPR2 comparison in issue #37 does.

## Audit of `gsp_boot.rs` / `gsp_transport.rs` (2026-11-30, re-checked 2026-12-01)

Every distinct citation in those two files was decompiled from the cached 580 project and
compared with the claim in the comment.

Re-checked on 2026-12-01 with `tools/rea_verify_citations.py --decompile`: 23 distinct
citations, 23 decompiled, exit 0. The first run failed 23 of 23 with `wrapper printed no
decompilation header`, which is a bug in the tool, not in the project: Ghidra's headless runner
puts every script `println` through its logger, so a marker arrives as
`INFO  DecompileByName.java> ==== _nv041361rm @ 06887400 (GhidraScript)` and a bare
`startswith("==== ")` never matches. `normalise()` now strips that decoration before
`classify()` reads a line.

The first pass also counted 22 symbols and missed `_nv013893rm`; it is listed below with the
rest.

Consistent (signature plus a distinguishing constant), 12 symbols:

| symbol | evidence |
|---|---|
| `_nv041392rm` | 128K/64K/1M alignment masks on `puVar1[0x10..0x15]`, folded into 64-bit constants (`& 0xfffffffffffe0000`, `& 0xffffffffffff0000`, `& 0xfffffffffff00000`) with `puVar1[0x15] = wprEnd - _nv041361rm(...)` — WPR2 top-down layout |
| `_nv041391rm` | same prologue, GH100 `0x20000` VGA workspace |
| `_nv041390rm` | zeroes `+0xc0` (`vga_workspace_size`) |
| `_nv041361rm` | `wprEndMarginOverride & 0x7fff_ffff << 20`, prior-populate and size-sum paths |
| `_nv041234rm` | `>> 9`, `+ 0xfff`, `nPages == 1` assert — radix3 |
| `_nv013979rm` | `>> 0xd` test (HWCFG2 bit 13) |
| `_nv041450rm` | `0x1001` comparison (GSP_INIT_DONE) |
| `_nv042398rm`, `_nv042399rm` | `0x14` argument cap, ring get/put |
| `_nv016049rm`, `_nv016050rm` | `<< 8 \| byte` big-endian accumulation |
| `_nv013893rm` | chunk cap `[gsp+0x6c0] - 0x20`, `0x20` header, `+8 = len + 0x20`, `+0xc = 0x47` per packet — RPC continuation fragmentation |

Inconclusive without analysis (decompiler warnings or no discriminating constants at symbol
level), 11 symbols: `_nv041332rm`, `_nv041222rm`, `_nv041223rm`, `_nv041407rm`,
`_nv041396rm`, `_nv041397rm`, `_nv041253rm`, `_nv041420rm`, `_nv041260rm`, `_nv041429rm`,
`_nv034199rm`.

The `send_rpc_fragmented` claim holds for `_nv013893rm`, but the same symbol is also cited on
`recv_rpc_reassembled` (`gsp_transport.rs:402`). The send loop is unambiguous; the receive
side is not visible in this body, which ends by reading `[gsp+0x6a8]+0x10` and returning a
`0xffff` cap. Treat that second citation as unverified until the receive path is identified on
its own.

Wrong and corrected: `gsp_boot.rs` attributed `calculate_wpr_carveout_size` to
`_nv041361rm` as `kgspGetCarveoutSize`. REA of 580.178.04 `_nv041361rm`
(`0x6887550`-`0x688756e`) shows the symbol is `kgspGetWprEndMargin`, and
`calculate_wpr_carveout_size` is an earlier implementation of that same function — the
attribution held, the name did not. `gsp_boot.rs` is not part of this PR's diff; the naming
fix belongs with #41, and nothing here changes behaviour.

## Caveats

- The projects are `-noanalysis`; do not read type or cross-reference conclusions out of
  them.
- A full analysis run can leave the project locked if it is killed; import into a separate
  project (`rm580a`) when experimenting rather than over the working copy.
- 6 GB heap assumes the machine is not already swapping heavily; check `free -g` first.
