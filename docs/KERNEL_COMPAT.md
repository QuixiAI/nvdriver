# Kernel-version compat guards

Conditional compile guards and version-independent stock-parity patterns in the `kernel-open` C shims for Linux 5.15 through 7.3+.

## Stock-parity version-independent patterns

Where stock NVIDIA `580.178.04` avoids `#if LINUX_VERSION_CODE` guards altogether, we mirror stock directly:

- **`.llseek` omitted (`NULL`)** across `diagnostic.c`, `gpu_owner.c`, `uvm_node.c`, and `rmapi_node.c` (×2): matches stock `nvidia_fops` (`nv.c:227`) and `uvm_fops` (`uvm.c:1076`). Returns `-ESPIPE` on every kernel version (5.15–7.3+) without referencing the removed `no_llseek` macro (gone in v6.12).
- **`container_of()` for `struct timer_list`** in `nano_timer_adapter.c`: matches stock `common/inc/nv-timer.h:39` and works on every kernel version without `from_timer` / `timer_container_of` (v6.16) guards.
- **`#if defined(MAX_PAGE_ORDER)`** in `rom_fw_adapter.c`: matches stock `common/inc/nv-linux.h:335` (`order > MAX_PAGE_ORDER` on ≥6.8, `order >= MAX_ORDER` on older kernels and distro backports).

## Version guards

| Symbol | Boundary | Site |
|---|---|---|
| `vma->vm_flags` const (`vm_flags_set`/`vm_flags_clear`) | **6.3** (or `RHEL_RELEASE_CODE`) | `rmapi_node.c` ×4, `uvm_node.c` ×1 |
| `PCI_IRQ_LEGACY` → `PCI_IRQ_INTX` | `#ifndef PCI_IRQ_INTX` (6.10 & RHEL 9.8) | `irq_adapter.c` ×2 (via `NV_RS_PCI_IRQ_INTX`) |
| `MODULE_IMPORT_NS` (`DMA_BUF` / `"DMA_BUF"`) | **5.16** / `RHEL_RELEASE_CODE` (ident), **6.13** (string) | `dmabuf_p2p.c` |
| `hrtimer_init` → `hrtimer_setup` | **6.15** | `nano_timer_adapter.c` |

- Host-fixture builds (`NV_RS_*_HOST_FIXTURE`) do not pull `<linux/version.h>`. `tests/irq-mock/irq_mock.h` and `tests/rom-fw-mock/rom_fw_mock.h` define `LINUX_VERSION_CODE 0` and `KERNEL_VERSION(a,b,c)` so the guards preprocess cleanly on the host-fixture side.

## ENDBR / IBT (`CONFIG_X86_KERNEL_IBT=y` + `CONFIG_OBJTOOL_WERROR=y`)

- Stock `nv-kernel.o_binary` emits `endbr64` (`f3 0f 1e fa`) at indirect-call/vtable entries and omits it on direct-only internal functions.
- `utils.mk` auto-detects `CONFIG_X86_KERNEL_IBT=y` in `$(KERNEL_OUTPUT)/.config` (overridable via `NV_RS_KERNEL_IBT=1` / `NV_RS_KERNEL_IBT=0`). When enabled on `x86_64`, `RUST_KERNEL_FLAGS` adds `-Z cf-protection=branch -C jump-tables=no` (`-C jump-tables=no` avoids per-function `.rodata.<sym>` switch tables that objtool rejects with `--werror`).
- Because `-Z cf-protection=branch` is an unstable flag, IBT kernel builds should use a pinned nightly toolchain (e.g. `RUSTUP_TOOLCHAIN=nightly-2026-11-29 make modules`), while non-IBT kernels build on the default stable toolchain in `rust-toolchain.toml` (`1.100.0`).
- `tools/check_kernel_module.py` enforces `endbr64_at_data_relocation_targets` on `x86_64` whenever `CONFIG_X86_KERNEL_IBT=y`, `NV_RS_KERNEL_IBT=1`, or the built object emits `endbr64` entries. Both symbol and section-symbol relocations are resolved against disassembled function-entry addresses so valid function-entry targets pass and mid-function or non-`endbr64` targets fail. ARM64 objects are exempt from the x86 `endbr64` rule.


## Stock driver ABI selection

The bridges export symbols whose `CONFIG_MODVERSIONS` CRCs are computed from
DWARF (`CONFIG_GENDWARFKSYMS`) on current kernels, so the exported CRC depends on
the exact prototype **and** on the complete definition of every type reachable
from it. That makes the bridges release-specific:

- `Makefile` reads the installed release (`/sbin/modinfo -F version nvidia`),
  keeps only the major in `STOCK_ABI` (default `580`), and passes it down.
- `STOCK_ABI=620` adds `-DNV_RS_STOCK_ABI_620=1` to the bridge `ccflags-y` and
  `--cfg nv_rs_stock_abi_620` to the Rust build; `580` is the default path.
- `tools/check_uvm_symbol_conformance.py` and
  `tools/check_modeset_symbol_conformance.py` compare every exported symbol and
  CRC against the installed stock modules and know the expected symbol count per
  ABI (76 for 580.178.04, 79 for 620.73.04).

### 620.73.04 specifics

- UVM ABI deltas live in `kernel-open/uvm_bridge/nv_uvm_abi.h` behind
  `NV_RS_STOCK_ABI_620` (PMA statistics, `fabricmem`, channel work-submission
  fields, `bar1PcieAtomics`, zero-FB/FLA platform flags, BMSAI, access-bits
  buffers and the UVM event register/deregister entry points).
- Parameter **names** participate in the CRC too: the stock 620 prototype is
  `nvUvmInterfaceGetExternalAllocPhysAddrs(..., gpuExternalPhysAddrInfo)` where
  580 used `gpuExternalPhysAddrsInfo`, so the bridge names it per ABI.
- `nvUvmInterfaceRegisterGpu` takes `UvmGpuPlatformInfo`, which holds a
  `struct pci_dev *`. The stock module's CRC covers the full IRQ type graph that
  DSM/PCI code pulls in, while a bridge that only passes the pointer around has
  those types as bare declarations. `uvm_bridge.c` therefore references
  `sizeof()` of the same IRQ structs (the "DWARF anchor") so GCC emits the same
  definitions; that is what makes the exported CRC match bit-for-bit.
- GSP-RM firmware: the driver loads `nvidia/620.73.04/gsp_{tu10x,ga10x}.bin`
  (the same paths the stock 620.73.04 `nvidia.ko` uses). 620 patch releases
  share the GSP wire protocol, so `src/nvidia/src/gpu/gsp_image.rs` keeps
  `620.73.04` and `620.70.06` as candidate containers and the bring-up path
  falls back to the next candidate when one is not installed. `.fwversion`
  validation accepts either release. Signature sections are looked up by
  preference because 620 added `gb10y`/`gb20y` and the Rubin `gr10x` sections
  that 580 called `gb10x`/`gb20x`. The `*y` variants have no CC signature,
  so a confidential-compute request for them returns no candidates.

## Validation

`tools/validate_all.sh` is the gate before any hardware run. On a workstation
that also drives a display, the `live` step (which `insmod`s `nvidia_rs.ko`) is
the only step that cannot run unattended; everything else, including the QEMU
guest adapter tests (`guest`, `guest_iommu`), runs offline.
