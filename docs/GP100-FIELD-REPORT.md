# GP100 (Tesla P100) CUDA on nvidia_rs — field report + PR-ready branch

**Status (2026-12-03): CUDA kernel launch VERIFIED on GP100GL with nvidia_rs,
and the production LLM inference workload (ink2, 15.2 GiB, ctx 131072) runs
stably on the open driver at ~87% of stock decode speed.** Fork:
https://github.com/Quacktic/nvdriver branch `p100-upbring` (tip `87e4ae0`).
Targets issue **#141** ("4x P100, same wall"; related #81, #84 — same
Maxwell/Pascal engine-runlist register bug + missing Pascal GR bring-up).

## What works now (same box, same userspace 580.178.04, GSP-RM untouched)

| step | nvidia_rs master | + p100-upbring |
|---|---|---|
| `cuInit` / `cuDeviceGet` / props | 100 (classlist) | **0** |
| `cuCtxCreate` / primary ctx | hang | **0** |
| `cuMemAlloc` + memsets + memcpys | – | **verified** |
| **kernel launch + compute** (`[48,49,50,51]` from 4-thread add kernel) | – | **PASS** (single & multi-thread, repeat sessions OK) |
| ink2-shaped feature probe (`tools/dev/inkprobe.cu`: pinned+HostRegister, streams/recycled-events, async H2D/D2H/D2D, funcAttr, occupancy, 100M-cycle spin) | – | **INKPROBE: PASS** |
| **ink2 LLM engine** (IQ3_XS pack, 15.20 GiB VRAM, 131072 ctx) | – | **serving on :8090**, 58.1 tok/s decode (stock ≈ 67), 0 kernel faults; 30-min soak all-200 |

## The two GR bring-up facts that unlocked dispatch

1. **The falcon boot-complete IRQ must be cleared** (`falcon 0x004 = 0xffffffff`)
   after polling boot-complete (`0x100 bit4`), before the MB0 wait. Without it
   the fuc vectors into an uninitialized handler and dies silently — this is
   the `0x998` "boot-silence wall" nobody had accounted for; nouveau's
   `gm200_flcn_fw_boot` does the clear (irqclr after start), and the RS port
   now matches it (`gr_gp100.rs::falcon_fw_boot`).
2. **Ordering is sacred.** GR bring-up must happen on a GR that only the vBIOS
   has touched: **any PFIFO submit (even a drain) before the falcons boot
   permanently poisons the GR for that cold boot** (bit31 parked, MB0 never
   sets). The module therefore boots FECS/GPCCS first in takeover
   (`activate_legacy` -> `ensure_fecs_booted` -> `boot_minimal`) before any
   CCSR churn, and has a dirty gate (skips when `0x2640 bit31` is parked, and
   when MB0 is already 1). Cold-boot ordering automation: `tools/dev/rs-up.sh`
   systemd unit (unbind stock, keep D0, falcon boot, insmod, device-node bind,
   automatic stock fallback on warm boots).

`boot_minimal()` deliberately writes **no GR engine registers** (no
floorsweep/tilemap/MMIO): on an already-initialized GP100 those writes stall
the context init; only the falcon protocol + `0x409614` release are needed.
After success FECS sits at its golden idle `0x409100 = 0x60`, `MAIN CTX SIZE =
0x0b0f00` — byte-identical to stock 580 idle.

## Root causes found & fixed (verified against live 580 captures on the same GPU)

1. **Wrong engine-runlist status register on Maxwell/Pascal.**
   `submit_runlist` polled `0x2284+8*rl`, which on GP100 is RL1's **submit
   echo** (base bank is `0x2270+16*rl`); its bit20 is the runlist field, so
   every RL1 (UVM) submit false-timed-out forever. Real status bank:
   `0x2350+8*rl`. (`rmapi_engine.rs`)
2. **TSG runlist header bogus bit 12** (stock headers: `id|1<<13|scale<<14|
   timeout<<18|length<<26`); removed, PFIFO parse OK.
3. **UVM (sysmem-USERD) channels got Volta RAMFC/apertures**; GP100 word
   table captured from live stock UVM channels and applied for Pascal
   (`0x24 = 0x000a0002` SYSMEM etc.).
4. **UVM `va_space_mm` env wrong for 580** → `UVM_MM_INITIALIZE` loop
   (stock libcuda never issues it; feature answers corrected).
5. **boot42 garbage gate**: GP100 reads `0xa8` as `0xbad00200`; decoded arch
   0x1d routed GP100 into the GV100 fallback and silently skipped all GP100
   bring-up. boot42 now accepted only when its arch field is Maxwell/Pascal.
6. Classlist fuse fix, GP100 class DB, CE/gr_fs/UUID seeds, engine-owned BAR1
   USERD pool, d01 channel answers, channel re-alloc replace (earlier tasks).

## Performance note

ink2 decode on RS: 100 tok / 1.71 s = **58.1 tok/s** vs stock 67 (≈87%);
burst (14 tok) matches stock (~67). Short-request round-trip ≈ +10 ms —
consistent with per-submit ioctl path cost, not bandwidth. CUDA-graph-free
workload; deep queues (2048 back-to-back launches) clean given VRAM headroom.

## Debug scaffolding — strip before upstreaming

- `rmapi_node.c`: rlprobe dumps, machine-specific ioremap (drop).
- `rmapi_engine.rs`: dbg_page snapshots, rl_trace, census mirror (drop); keep
  `ensure_fecs_booted` + dirty gate + strip helpers.
- `va_space.rs`: keep corrected env constants, drop forced-OK probe.
- `tools/dev/*` — keep a cleaned subset (inkprobe.cu as a test, rs-up.sh as a
  reference unit).

## Evidence files (on delltower, can be packaged)

- `/home/quack/cap/DEVLOG-nvdriver.md` — full session log.
- `/home/quack/dev/ink2-on-rs.log`, `/tmp/soak.log` — production workload runs.
- Golden stock RM/UVM transcripts + RAMRL/CCSR/RAMFC ground truth (DEVLOG).
- `~/dev/wall-dump.py` — register snapshot tool used throughout.
