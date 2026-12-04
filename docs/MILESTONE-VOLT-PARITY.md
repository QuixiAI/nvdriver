# Milestone M1 — Uncap: PMU-driven V/F parity on the PCIe V100

Status: active (started 2026-12-04)
Tracking issue: [#543](https://github.com/nvdriver/nvdriver/issues/543)
Branch: `voyager/safe`

## Objective

Make the open driver reach stock P0 through the stock PMU sequence: the nine
INIT groups, the Therm/Clock client loop and the late VOLT SET ordering, so the
card runs **1380 MHz at the stock rail** instead of the 1290 MHz fallback.

The group bytes are already done (nine groups byte-identical to stock, class
`0x25` captured). What remains is the client loop that posts Therm/Clock, and
the SET ordering that the PMU accepts.

## Definition of done

All gates are binary.

| # | Gate | Evidence |
|---|---|---|
| 1 | INIT client loop posts Perf 1-4, Pmgr 6-9, VOLT 17-19, **Therm 22-29**, **CLK 30-37**, Perf 38 through `_nv053004rm` + the client vtable `+0x68`; no direct-function shortcuts | dmesg stage log, `CMDSTEP` status 0, `CPUCTL 0x60` |
| 2 | THERM `0x22`/`0x23`/`0x24` emitted from a **stock capture**, not inference; class-`0x25` request/callback decoded | capture sha256 + `emit_therm*` unit tests |
| 3 | Late VOLT accepted: func-5 sanity, then func-2 SET `650000 -> 737500 -> 718750` uV, each beside CLK `0x0b`, at the traced `#245-#259` points | no halt, no AER, `CPUCTL 0x60` |
| 4 | Applied 1380 MHz under load; `ClientVoltRailsGetStatus` rail `775000` idle / `781250` loaded (+-6250 uV) | `nvidia-smi` + NVAPI sample |
| 5 | Same-host stock A/B (1,875-token q4_0 prompt, 3 interleaved reps, 100 ms sampling): prefill within 1-2%, decode within 1%, output byte-identical | CSV + report |
| 6 | Gate 31 PASS, no Xid, no taint, ECC unchanged | `validate_all.sh`, `sm70-guard.sh` |

## Workstreams

### A — INIT client loop (offline)

- [ ] Decode the class-`0x25` request: `_nv059142rm` node flow, `[obj+0x7770]`/`[obj+0x7778]`, callbacks `_nv016254rm`/`_nv016255rm`, surface `0x3c8c0`/`0x220` + copy `0x41d20`/`0x410`.
- [ ] Emit the class-`0x25` post/request alongside `emit_class25`; unit test.
- [ ] Therm `0x22` (`0x394b0`/`0x3dd30`), `0x23` (`0x3c4b0`/`0x43850`), `0x24` (`0x3cae0`/`0x42130`): constructor + emitter once captured (workstream B).
- [ ] CLK classes 1-6 group posts (`0x0d` unit); class-5 surface `0x20220`.
- [ ] Register all groups with the client so `_nv053004rm` dispatches them; keep direct unit commands only as fallback.

### B — Sibling capture (owner window)

- [ ] `bar2_poll2` at super-surface base `0x8000`, fresh-INIT zero transition.
- [ ] Capture THERM `0x22`/`0x23`/`0x24` primaries + copies and the five CLK classes.
- [ ] Diff capture vs RE surfaces before any emitter bytes are trusted.

### C — Silicon proof (owner windows, route down)

- [ ] Cold boot; groups + LOAD + GET; `volt_groups=1 volt_auto=0`, copy-out off.
- [ ] Late SET (`volt_set_late=1`, `volt_sanity=1`), rail read, then `volt_auto=1` and
  `v100_p0_gpc_ndiv=184` (the driver picks the card's own curve point; CMDSTEP
  `0x60`/`0x61` name the entry and microvolts, `0x62` means no pick).
- [ ] Load test and rail sample; cold power off on any halt, park on `414300ff dead0007`, no warm rebind.

### D — Publish

- [ ] #367-style stock A/B on the same host.
- [ ] `reports/volt-parity-*.md`; PR #534 body update (optionally mark ready for review).
- [ ] Results in #353, #367 and this issue.

## Sequencing

A -> gate -> B -> gate -> C -> gate -> D. B is pointless before A (bytes with no
emitter); C is unsafe before B (a wrong Therm group halts the PMU).

## Abort rules

- PMU halt: park, cold power off, no rebind, no warm reset. Two halts on the
  same build: stop and re-RE that group.
- AER after SET: cold cycle, re-check ordering against the trace; do not retry
  the same ordering twice.
- Any ECC SBE/DBE delta: stop and restore the stock route.
- Never exceed stock: 1380 PCIe / 1530 SXM2, 250 W cap, ECC on, no HBM change.
  A single target above stock cancels the milestone.

## Out of scope

- SXM2 1530 validation (no SXM2 card on the test host; M2, community-assisted).
- The 16-slot copy-out shape (closed: faults at `0x1bad0`; not needed for V/F).
- Any tuning above stock, HBM changes, VBIOS edits.

## References

- Issue #353 — VOLT halt mechanism and window results.
- Issue #367 — operator-visible cost of the 1290 cap.
- Issue #526 / PR #405 — PWR_DEVICE group and slot count.
- PR #534 — the branch (draft).
- `analysis/closed-driver-580/therm-clock-init.md`,
  `analysis/closed-driver-580/objvolt-init-port.md`.

## What "free" means

Volta is free when the open driver reaches the same V/F points as stock with
no closed-driver dependency: the nine groups, the Therm/Clock client loop,
the VOLT node (command 47), the five-command change, and the class-5 curve
lookup. The hardware's own power and thermal limits then govern.

This is parity, not overclocking. Above-stock voltage/clock, HBM changes and
VBIOS edits remain separate owner decisions; they are not a side effect of
this milestone.
