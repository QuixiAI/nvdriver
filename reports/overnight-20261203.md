# Overnight REA report — 2026-12-03/04

Branch `voyager/safe`, start `888acdfc`, no hardware touched.

## GitHub

Cool3reeze replied at 20:11Z (issue #136, comment `7390853459`):

- `VOLT_SET_VOLTAGE` **is** sent by stock: unit `0x0e` func `0x02`, three
  times, first at **#259**, `+0x10=1`, `+0x14=1`, `+0x1c=737500` uV;
  preceded by #257 (func 5) and #258 (unit `0x0d` func `0x0b`).
- Commands 17-38: VOLT groups/LOAD/GET; THERM (unit `0x14`) funcs 6/3,
  classes `0x25,0x22,0x23,0x24`, funcs `0x0a`/4; CLK (unit `0x0d`)
  classes 1-6, funcs `0x0a` x2; PERF func 2.
- Copy-out reference span: nine non-zero bytes, count 8, `01 ff ff` +
  count 7 at `0xc10`; only one type-2 device, none for our four.

We posted a correction (`7391823144`) with the section-relative reloc
evidence and three asks: #259-261 `+0x1c` values, #257/#258 fields, and
the unit `0x0e/0x0d/0x14` commands between #39 and #259.

## Corrections

- **SET is reachable**, not dead code. `_nv050320rm` stores
  `_nv014814rm` at `obj+0x460` via `R_X86_64_32S .text+0x8ac780`
  (file offset `0x8ac84f`); the chain runs `_nv050311rm` case 9 ->
  `_nv060974rm`. The old scan only counted symbol-named relocations.
- The **0xC0 caller struct**: `rpc+0x10` client, `rpc+0x14` input[0],
  `rpc+0x18..0xd8` verbatim struct; the uV is its second dword at
  `+0x1c`. The old builder wrote a second copy at `+0x20`; removed.
- The **func-5 sanity** builder is the SET sibling: same frame, length
  `0xd8`, func 5. Added `init_volt_sanity_rpc`.
- **Node callbacks are real**: the `mov $0,%rsi` is an unrelocated
  immediate; a section-relative `.text` addend supplies the callback.
  All 54 `_nv052999rm` sites mapped in `init-node-map.txt`. The VOLT
  node (`_nv060690rm`) uses `_nv016598rm`, which has a groups+LOAD
  branch and a sub-object init branch (`_nv060701rm`).

## Code

- `pmu_volt`: SET struct corrected; func-5 sanity builder; byte-exact
  tests (`53534a1f`).
- `pmu_bringup`: new `volt_set_late` and `volt_sanity` params (default
  0). Late mode keeps groups/LOAD/GET in `init_done` and runs the
  stepped SET after SEC2/FECS, matching stock's #259 timing (`f876134a`).
- `pmu_init_groups`: Perf classes corrected to the recorded stream
  `0x1c,0x1b,0x19,0x1a`, cross-checked against
  `gv100_pmu_tables::GROUPS` (`bcf9226f`).
- `pmu_therm_clk`: THERM unit `0x14` funcs 6/0xa/4/0xb/2/5 and CLK unit
  `0x0d` func 0xa, with byte-exact tests. The two CLK domain bytes 5/6
  match the trace's #35/#36 (`8d67bf40`).
- `gv100_pmu_tables`: class map for all 105 registrations
  (`04afcb2f`, `group-class-map.txt`); unit `0x14` = THERM classes
  `0x22..0x25`, unit `0x0d` = CLK classes 1-6.

## Gate

`tools/validate_all.sh --offline` with the project toolchain: all PASS,
**1334 tests, 0 failed**, 3 expected SKIPs. Module
`7b55cb60b9e7d918003ff009c72424f0129d3bf6424d4135025033b31f988b05`.

Backup `/v/backups/voyager-stack-20261203-2109` verified: 26 files,
1,668,320,394 bytes, 0 SHA256 mismatches.

## Next

1. `window16.sh`: late SET with sanity off, the one variable against
   window15. Stop on the first AER.
2. `window17.sh` (same + `volt_sanity=1`) only if 16 is clean.
3. If 16 AERs, the THERM/CLK prefix is implicated; wait for
   Cool3reeze's #39-258 fields and build the THERM group entries.
4. Copy-out stays off until a four-device stock span exists.
