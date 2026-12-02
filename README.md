# nvdriver — P100 / Pascal CUDA bring-up fork

This is a working fork of [QuixiAI/nvdriver](https://github.com/QuixiAI/nvdriver)
(the clean-room `#![no_std]` Rust kernel driver for NVIDIA GPUs). This fork
carries the bring-up of **CUDA on the Tesla P100 (GP100, sm_60, Pascal)**.
Upstream master supports Volta (GV100) fully and claims Pascal, but as of base
commit `f6790d5` no Pascal card could pass `cuInit`. This fork changes that.
See "Results so far" below.

- Branch: `p100-upbring` (work branch: `gp100-cuda`)
- Base: upstream `master` at `f6790d5` (2026-12-01)
- License: same as upstream (see `LICENSE`, `NOTICE.txt`)
- Test hardware: Tesla P100 PCIe 16 GB (10de:15f8), single card, headless

## Results so far (measured, same box, same userspace)

| Step | Stock 580 | Upstream master | This fork |
|---|---|---|---|
| `nvidia-smi` | ok | ok | **ok** |
| `cuInit` | 0 | **100 (no device)** | **0** |
| `cuDeviceGet` | 0 | fails | **0** |
| Channel alloc + GPFIFO schedule (`0xa06c0101`) | ok | **timeout (0xfe)** | **ok (no refusals)** |
| UVM ioctl stream (strace diff vs stock) | — | diverges early | **matches stock through `UVM_REGISTER_CHANNEL`** |
| `cuCtxCreate_v2` | 0 | never reached | **HANGS (open wall)** |
| CUDA kernel launch | ok | no | no |

The remaining wall is narrow and documented. `cuCtxCreate_v2` spins in a
userspace poll loop inside `libcuda.so` after all RM/UVM objects build without
refusal. See "Remaining work" for the ranked next probes.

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

## Method (how to continue on other chips)

Do not trust docs for register layouts. Capture the live stock driver's state
on the same GPU and diff against the fork:

1. Golden RM transcript (ioctl capture interposer) — class list, params, order.
2. `strace -f -e trace=ioctl` — the exact UVM ioctl stream, stock vs fork.
3. Live hardware dumps through BAR0 PRAMIN — runlist buffer (RAMRL), channel
   save area (RAMFC), doorbell status (CCSR). The fork carries debug dump
   helpers for this (marked, machine-specific; strip before upstreaming).
4. Compare field by field. Every Pascal wall this session fell the same way.

## Remaining work (exact resume point)

1. `cuCtxCreate_v2` busy-spins in `libcuda.so` (thread state `R`, no syscalls)
   after schedule succeeds. The probe in flight: gdb-attach + register dump
   during the spin, to identify the polled address (channel USERD
   `GP_GET`/`GP_PUT` vs a memory semaphore) — then check whether the first
   doorbell reaches PFIFO.
2. Control `0x2080a613` is polled ~1/s and refused `0x56`; identify the caller
   and what stock answers.
3. Strip debug scaffolding before any upstream PR: `rmapi_node.c` rlprobe
   blocks (hard-coded BAR0 base), `rmapi_engine.rs` dbg_page snapshots,
   `va_space.rs` MM_INITIALIZE force-OK (keep the corrected env constant).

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
