# nvdriver — P100 / Pascal CUDA bring-up fork

This is a working fork of [QuixiAI/nvdriver](https://github.com/QuixiAI/nvdriver)
(the clean-room `#![no_std]` Rust kernel driver for NVIDIA GPUs). This fork
carries the bring-up of **CUDA on the Tesla P100 (GP100, sm_60, Pascal)**.
Upstream master supports Volta (GV100) fully and claims Pascal, but as of base
commit `f6790d5` no Pascal card could pass `cuInit`. This fork changes that.
**As of 2026-12-03 CUDA kernel launch is verified on GP100 and a full
production LLM inference workload runs on this driver.** Field report:
[`docs/GP100-FIELD-REPORT.md`](docs/GP100-FIELD-REPORT.md).

- Branch: `p100-upbring` (work branch: `gp100-cuda`)
- Base: upstream `master` at `f6790d5` (2026-12-01)
- License: same as upstream (see `LICENSE`, `NOTICE.txt`)
- Test hardware: Tesla P100 PCIe 16 GB (10de:15f8), single card, headless

## Results (measured, same box, same userspace)

| Step | Stock 580 | Upstream master | This fork |
|---|---|---|---|
| `nvidia-smi` | ok | ok | **ok** |
| `cuInit` | 0 | **100 (no device)** | **0** |
| `cuDeviceGet` | 0 | fails | **0** |
| Channel alloc + GPFIFO schedule (`0xa06c0101`) | ok | **timeout (0xfe)** | **ok (no refusals)** |
| UVM ioctl stream (strace diff vs stock) | — | diverges early | **matches stock through `UVM_REGISTER_CHANNEL`** |
| `cuCtxCreate_v2` / primary ctx | 0 | never reached | **0** |
| CUDA kernel launch + compute | ok | no | **ok** (single & multi-thread verified; `[48,49,50,51]` from a 4-thread kernel = real SM execution) |
| ink2-shaped CUDA feature probe (`tools/dev/inkprobe.cu`: 10 GiB allocs, pinned + `cudaHostRegister`, streams/recycled events, async H2D/D2H/D2D, funcAttr/occupancy, 100M-cycle spin) | ok | no | **PASS** |
| **Production LLM engine (ink2, 15.2 GiB VRAM, ctx 131072)** | ok | no | **serving** — 58.1 tok/s decode vs stock 67 (**87%**); 30-min soak **70/70 requests, zero kernel faults**, FECS holds golden idle `0x409100=0x60` throughout |

### GR bring-up: the two facts that unlocked dispatch

1. **Clear the falcon boot-complete IRQ** (`falcon 0x004 = 0xffffffff`) after
   polling boot-complete and before the MB0 wait, exactly like nouveau's
   `gm200_flcn_fw_boot`. Without it the fuc vectors into an uninitialized
   handler and dies silently ("boot-silence wall").
2. **Ordering is sacred**: bring the falcons up on a GR that only the vBIOS
   has touched. *Any* PFIFO submit (even a drain) before falcon boot parks
   `0x2640 bit31` and poisons the GR for that cold boot. The module boots
   FECS/GPCCS first inside `activate_legacy()` (`ensure_fecs_booted` →
   `boot_minimal`), with a dirty gate that skips when GR is already busy or
   the falcons are already alive.

`boot_minimal()` writes **no GR engine registers** — on an initialized GP100
the floorsweep/tilemap/MMIO writes stall context init; only the falcon
protocol + `0x409614` release are needed. After it, FECS idle state is
byte-identical to stock 580 (`0x409100=0x60`, `MAIN CTX 0x0b0f00`).

## Requirements (tested matrix)

| Item | Version |
|---|---|
| GPU | Tesla P100 PCIe 16 GB (GP100GL). GK1xx/GM1xx untested; code paths gated on the same legacy flag |
| Kernel | Linux 7.0.0-44-generic (x86_64) |
| Compiler | gcc 15.2, Rust 1.100 (rustup), `make modules` ~80 s |
| Userspace | NVIDIA proprietary userspace **580.178.04** (CUDA, NVML, GSP-RM firmware). Do NOT load stock `nvidia.ko` at the same time |
| Companion modules | stock `nvidia-uvm.ko` loads unmodified through the repo's MODVERSIONS bridge modules |
| Box type | headless is fine; display classes are absent from the GP100 class DB on purpose |

## Build and test loop

```bash
# build (from a clone of this repo)
source ~/.cargo/env
make modules                      # -> kernel-open/nvidia_rs.ko

# load (all stock nvidia* modules MUST be unloaded first)
sudo systemctl stop <gpu services>
sudo rmmod nvidia_drm nvidia_modeset nvidia_uvm nvidia   # ignore "not loaded"
echo 0000:XX:XX.0 | sudo tee /sys/bus/pci/drivers/nvidia/unbind
echo 0000:XX:XX.0 | sudo tee /sys/bus/pci/drivers/nvidia_rs/unbind   # clean state
sudo insmod kernel-open/nvidia_rs.ko pci_target='*' runtime_engines=1
sudo tools/bind_dev_nodes.sh --bind     # creates /dev/nvidia* if missing

# verify
sudo dmesg | tail                       # bringup notes, refusals
python3 -c 'import ctypes;print(ctypes.CDLL("libcuda.so.1").cuInit(0))'

# revert to stock  (order matters: unbind FIRST, or module refcount sticks)
echo 0000:XX:XX.0 | sudo tee /sys/bus/pci/drivers/nvidia_rs/unbind
sudo rmmod nvidia_rs
sudo modprobe nvidia nvidia_uvm nvidia_modeset
```

Persistent boot into the fork (dev boxes only — a hang at probe means you need
console access to recover): write modprobe config that disables the stock
module and loads `nvidia_rs` with `pci_target='*' runtime_engines=1`, add the
modules-load list and udev rules from `install.sh`, then
`sudo update-initramfs -u && reboot`. Rebuild the initramfs for stock before
reverting.

## What this fork changed (per commit, oldest first)

1. `4750916` + `63bf86b` — `class_stage()` fallback for pre-GSP archs. The
   classlist control (`0x800292`) refused everything (`0x56`) when the display
   fuse was never read, which is always on Pascal. Fix: assume all-display
   fuse for arch `0x110..=0x13f`. First wall broken: `cuInit` moved past the
   classlist.
2. `5b72db4` — GP100 class database. Upstream ships ONE GV100 table. Added a
   97-class GP100 table captured from a live stock driver (`class_db_gp100`),
   selected by `GpuFacts::arch()`.
3. `3a47540` — lazy pre-GSP state seed: copy-engine state, floorsweep (`gr_fs`)
   masks, UUID persistence, and the UVM chip-era properties for Pascal
   (system-wide atomics are off on GP100).
4. `caec0c6` — engine-owned USERD pool. Channels that declare no userd_memory
   get a BAR1-visible VRAM doorbell block from the engine pool; `d01`
   (GET_ADDR_SPACE_TYPE) now answers channels.
5. `29ce5b0` — the PFIFO runlist wall. Three root causes, all verified against
   live stock hardware state:
   - `submit_runlist` polled `0x2284+8*rl` for the PENDING bit. On GP100 that
     address is the RL1 SUBMIT ECHO register: the driver waited for its own
     write to clear. The real status bank is `0x2350+8*rl`.
   - Pascal TSG runlist headers OR-ed a bogus bit 12. Stock headers
     (`0x0600e002`) show `id | 1<<13 | scale<<14 | timeout<<18 | length<<26`.
   - UVM (sysmem-USERD) channels were written with Volta RAMFC apertures.
     GP100 needs `0x1c = gp_hi|2`, `0x24 = 0x000a0002`, and no subcontext
     words (all captured from live stock channels).
   Plus: `va_space_mm` environment corrected. Stock libcuda never issues
   `UVM_MM_INITIALIZE`; with the wrong feature answer it retried it 1454+ times.
6. `dba93ea` — GR bring-up stage (`gr_gp100.rs`), MSI IRQ top/half handler,
   PMU pgob probe, RAMIN GR strip on submit.
7. `c22f626` — the two facts above: boot-complete **IRQ clear**,
   gm200-protocol falcon disable/enable (reset-req + chip-id + scrub waits),
   GR boot hook on the adopted runlist path, and the **boot42 garbage gate**:
   GP100 reads `0xa8` as `0xbad00200`, which decoded as a bogus arch and
   silently routed GP100 into the GV100 fallback path.
8. `c10adf2` — `boot_minimal()` (the minimal proven recipe, no engine-register
   writes), dirty gate (`0x2640 bit31` parked → skip, never boot into busy
   GR), and the untouched cold-boot sequence used for verification.
9. `6de9252` — `tools/dev/`: `inkprobe.cu` (ink2-shaped feature gate),
   `rs-up.sh` + systemd unit (cold boot into RS with automatic stock
   fallback on warm boots), untouched gauntlet, userspace falcon pre-boot,
   CUDA kernel test.
10. `87e4ae0` — GR-first takeover: `boot_minimal` runs at
    `activate_legacy()` entry, before any PFIFO churn, so `insmod` alone is
    self-sufficient on a cold GPU.

## Method (how to continue on other chips)

Do not trust docs for register layouts. Capture the live stock driver's state
on the same GPU and diff against the fork:

1. Golden RM transcript (ioctl capture interposer) — class list, params, order.
2. `strace -f -e trace=ioctl` — the exact UVM ioctl stream, stock vs fork.
3. Live hardware dumps through BAR0 PRAMIN — runlist buffer (RAMRL), channel
   save area (RAMFC), doorbell status (CCSR). The fork carries debug dump
   helpers for this (marked, machine-specific; strip before upstreaming).
4. Compare field by field. Every Pascal wall this session fell the same way.

## Production use

`tools/dev/rs-up.sh` (+ its systemd unit) automates the cold-boot order:
stop persistenced → unbind stock (holding D0 so BAR0 stays live) → falcon
boot on pristine GR → MB0 gate → `insmod nvidia_rs` → bind `/dev/nvidia*`.
If the GR is not pristine (warm reboot) it **falls back to the stock driver
automatically**, so the workload always comes up on some driver. The ink2
unit then starts normally on whichever driver won.

## Remaining work

1. **Decode perf gap**: 58.1 vs 67 tok/s (≈87%); burst rates match, so the
   gap looks like per-submit ioctl/doorbell cost in the decode loop. Profile
   launch-path latency; consider batching.
2. **Warm-boot support**: falcon boot currently needs a vBIOS-pristine GR.
   Investigate a GR soft-reset path that returns it to pre-submit state, or
   a documented cold-boot-only contract.
3. **Second-client VRAM headroom**: with ink2 holding 15.2/16.1 GiB, another
   CUDA client OOMs and libcuda can wedge in its OOM path (looks like a hang;
   queue depth itself is fine — 2048 back-to-back launches clean).
4. Strip debug scaffolding before the upstream PR (see field report).
5. GK1xx/GM1xx testing (same legacy code paths, untested).

## Evidence artifacts (on the test box, `/home/quack/cap/`)

- `DEVLOG-nvdriver.md` — full session log: every patch, probe, dead end.
- `gp100-cuda.diff` — full diff `f6790d5..29ce5b0` (25 files, +1820/-1164).
- `UPSTREAM-pr-gp100-cuda.md` — field report structured for upstream issue
  #141 (P100 users hitting the original `cuInit` wall).
- `gp100-basic.jsonl`, `gp100-params.jsonl`, `gp-mmap.jsonl` — golden stock
  transcripts; `/tmp/strace.log`, `/tmp/strace-rs.log` — UVM stream captures.

## Safety notes learned the hard way

- Never read BAR0 offsets `0x9A02F0..0x9A0318` from userspace mmap: it latches
  the GPU PRI bus and wedges the card until reboot. Driver-internal reads of
  other registers are fine and sparse.
- Unbind the PCI device before `rmmod nvidia_rs`, or the refcount sticks and
  only a reboot clears it.
- If NVML/nvidia-smi hangs in D-state after a swap, reboot heals every known
  wedge state (~90 s).
- **One falcon boot attempt per cold boot.** After a failed attempt (or any
  PFIFO submit), GR is dirty for that boot and MB0 will never set again —
  power cycle, not `reboot` (a warm reboot does not clear it).
- A modprobe guard that blacklists the **stock** `nvidia*` modules is a
  boot-brick: reboot into "no driver at all" probes the cold GPU with no
  driver and latches PRI. Blacklist only `nvidia_rs`.
- Keep the GPU in D0 across driver swaps:
  `echo on > /sys/bus/pci/devices/.../power/control` **before** unbinding,
  or BAR0 disappears mid-sequence.
- `sudo reboot` does **not** clear a latched GPU (PRI `bad0da00`); only a
  physical power cycle does. Never use FLR on this card (kills PF until
  power cycle).
