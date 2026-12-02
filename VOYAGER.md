# Voyager fork — V100-PCIE-32GB policy and qualification

Host: Voyager. 2× Tesla V100-PCIE-32GB (`10de:1db6`), SM70, kernel
`7.2.9-2-cachyos-server`, NVIDIA userspace `580.178.04`, CUDA 12.9.

This fork exists for one reason: R580 is the last NVIDIA branch for Volta, and
NVIDIA's own open kernel modules start at Turing. When R580 stops building,
`nvidia_rs.ko` is the only open kernel path for these cards. We pin it to this
host's committed hardware policy instead of tracking upstream defaults.

## Lineage

| | |
|---|---|
| Upstream base | `db720ba` (2026-12-02 07:25 UTC, includes the `3899321` safe HBM default and the clean-unload fixes) |
| Branch | `voyager/safe` |
| Tag | `voyager/phase0` |
| Commit | `80c1d07` (policy `807ff51`, docs `0d0c753`, deny `4f3e295`, stock-clock `0192d28`, stock-turbo `80c1d07`) |
| Built module | `kernel-open/nvidia_rs.ko`, sha256 `f3ffc33f76a5e55b492ff6fba81ea35f1a9f97cda286d0dc62d0e041d0677179` |

## Policy patch (commit `807ff51`)

| Area | Upstream | Voyager |
|---|---|---|
| `v100_hbm_ndiv` | default 0, sysfs `0644` (runtime re-clock possible) | pinned `0`, sysfs `0444` |
| `v100_hbm_ndiv_map` | `0644`, per-BDF override | `0444`, empty |
| `v100_p0_gpc_ndiv` | default 190 (1425 MHz), `0644` | pinned `184` (1380 MHz stock boost), `0444`; the programmed point stays capped at `172` (1290) unless `voyager_stock_turbo=1`; `187` (1402.5) is the 1.5% guard ceiling only |
| `voyager_stock_turbo` | does not exist | read-only, default `0`; `1` lifts the 172 cap for the stock 184 point only, through the calibrated P0 VID-duty table (no PMU VOLT). `185..204` stays capped |
| `v100_p0_gpc_ndiv_map` | `0644`, per-BDF override | `0444`, empty |
| Power range (`PMGR_*`, `V100_*`, `PowerPolicyState::gv100_default`, hwmon `power1_cap`) | SXM2 150–300 W | PCIe 100–250 W |
| `voyager_deny_bdf` | does not exist | read-only, default `0000:02:00.0`; GPU0 is never bound because this build does not consume the InfoROM PBL |

The NVML parity test was updated to the PCIe range. `cargo test -p nv-rs-core
--lib`: 966 passed, 124 ignored. `cargo fmt` and `clippy -D warnings` pass.
`tools/check_kernel_module.py`: 18/18, stack 1000 B.

Latest full gate (2026-12-02, `tools/validate_all.sh`): 985 passed, 0 failed;
module gate 18/18, stack 1000 B; QEMU guest + IOMMU passes.

`make modules` needs the bare-metal target: host `rust` 1.100.0 ships only
`x86_64-unknown-linux-gnu`. Run it with
`PATH=/home/master/.rustup-nvdriver/toolchains/1.100.0-x86_64-unknown-linux-gnu/bin:$PATH`,
and keep `busybox` installed for the QEMU initramfs step.

## Explicitly not done

- No module loaded, no GPU bound, no `install.sh` run. This is a built artifact
  and a commit, nothing else.
- The InfoROM PBL/RRL retired-page gate is **not** implemented yet. `voyager_deny_bdf`
  therefore refuses GPU0 (`02:00.0`) outright; that card stays on the stock driver.
  GPU1 is the only eligible card in this build.
- `voyager_stock_turbo=1` (184/1380) is built and gated offline but **not yet run
  on hardware**. The default load still programs 172/1290; the 176/180/184
  staircase and the thermal/power gate are the next GPU window.
- The fan path is untouched. Upstream wires `FanCoolerState` only into NVML
  state, not into GV100 first-open; Phase 1 verifies the VBIOS curve and real
  temperatures before any fan patch is considered.

## Phase 1 test (GPU1 only, mixed bind)

1. Stop dsx (`target/release/dsx-server`) and netdata; keep stock `nvidia` on
   GPU0.
2. Firmware pack:
   `install -D -m644 target/firmware /lib/firmware/nvidia-rs/580.178.04/gv100.fw`
3. Unbind `0000:03:00.0` from stock, then:
   `insmod kernel-open/nvidia_rs.ko runtime_engines=1 pci_target=0000:03:00.0 hardware_inventory=1`
   (the built defaults are already `v100_hbm_ndiv=0`, `v100_p0_gpc_ndiv=184`).
4. First open through the namespace launcher:
   `python3 tools/rmapi_namespace_launcher.py --gpu-node 0=/dev/nvidia-rs-rmapi-gpu0 --bdf 0=0000:03:00.0 -- nvidia-smi`
5. Run, inside the launcher: torch 2.10 GEMM/SDPA, a llama.cpp GGUF, a dsx
   short prompt, and **pinned H2D/D2H** (`tools/perf_bench.py`).
6. Verify: `hwmon mem_clock_mhz == 877`, real temps/fan, `nvidia-smi -q -d ECC`
   clean on GPU1, no Xid, `rmmod` succeeds.

Hard gates: CUDA output matches stock; pinned H2D/D2H not materially below
stock; zero new ECC; zero Xid; clean unload. A PCIe-copy regression blocks a
switch for dsx regardless of CUDA parity.

## Rollback

Stay on the stock driver by default. The stock 580.178.04 DKMS modules are in
place, `/v/backup-pre-nvdriver-20261202-1051.tar.zst` restores the full driver
stack, and the GRUB `linux-cachyos-lts` entry is the fallback. Never run
upstream `install.sh` on this host: it writes `install nvidia /bin/false` and
autoloads `nvidia_rs` at boot.
