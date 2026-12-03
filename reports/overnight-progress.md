# Overnight REA progress (2026-12-03/04)

Autopilot: continuation every 45 min (`aut_23dc31edf001loXU6Rrd7RC6gS`),
wrap-up at 05:30 UTC (`aut_23dc31eec001K8MzX7MJKy2m2F`), both expire
06:00 UTC. Session switched to the `yolo` agent; the switch applies from
the next model call (external directory access is available then).

## 21:20 UTC

Done today:

- #136 reply scanned (Cool3reeze 20:11Z): SET is stock (#259), commands
  17-38, copy-out reference span.
- Posted correction `7391823144` with the `+0x460` reloc evidence and
  three asks.
- SET payload corrected (no +0x20 duplicate); func-5 sanity builder.
- `volt_set_late` / `volt_sanity` params: groups in INIT, SET after
  SEC2/FECS (default off).
- Perf classes corrected to `0x1c,0x1b,0x19,0x1a`; class map for 105
  groups; THERM/CLK surfaces documented; INIT node callbacks resolved.
- Gate: 1331 tests / 0 failed, module
  `993f72071be187e160f4023897424a9b7a2b251e7b705ca2c1625ba98b2e790e`.
- Backup `/v/backups/voyager-stack-20261203-2109` (1.6 G, mirrored).

## Next

1. Verify the backup (`sha256sum -c`) once external access is live.
2. Continue THERM/CLK and INIT-node REA; one fact per commit.
3. Keep the gate green; refresh the backup at 05:30.
4. Morning #136 update.

## 21:25 UTC — backup verified

- `/v/backups/voyager-stack-20261203-2109`: **26 files, 1,668,320,394
  bytes, 0 SHA256 mismatches** on the full tree.
- `manifest/repos.txt`: `nvdriver-voyager|voyager/safe|452295d4|0`.
- Bundle heads present: `master`, `pr-395`, `pr-405`,
  `upstream/pmu-fixes` (and the rest of the refs).
- External `/v` access works under the redteam agent.

## 21:55 UTC — THERM/CLK RPC builders

- Added `pmu_therm_clk`: unit `0x14` funcs 6/0xa/4/0xb/2/5 and unit
  `0x0d` func 0xa, with byte-exact tests. The CLK domain bytes 5/6 match
  the trace's two #35/#36 commands.
- Gate: **1334 tests / 0 failed**, module
  `7b55cb60b9e7d918003ff009c72424f0129d3bf6424d4135025033b31f988b05`.
- Still missing: THERM func 3 (#23), CLK func 0x0b (#258).

## 22:05 UTC — builder sweep

- THERM funcs 6/0xa/4/0xb/2/5 and CLK func 0xa are confirmed builders.
- THERM func 3 (#23) and CLK func 0xb (#258) are not constant-header
  RPCs: no `0x1403`/`0x0d0b` builder exists in the object. They are
  likely built by a generic helper with unit/func arguments. Ask
  Cool3reeze for their non-zero fields.
- Class map secondaries annotated as inferred.

## Next

1. Locate THERM func 3 / CLK func 0x0b via a generic helper (or trace).
2. Annotate the remaining copy-out class-map entries as inferred.
3. Keep the gate green; refresh the backup at 05:30.
4. Morning #136 update.

## Blockers

- None.
