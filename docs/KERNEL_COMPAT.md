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
| `pci_resize_resource(..., exclude_bars)` | declaration in `pci.h` (6.19, backported to 6.18 stable), else **6.19** / `UTS_UBUNTU_RELEASE_ABI` | `pci_adapter.c` ×2 (via `NV_RS_PCI_RESIZE_EXCLUDE_BARS` from `kernel-open/Kbuild`) |
| `drm_driver.date` (field removed) | **6.14** | `nvidia-drm/nvidia_rs_drm.c` |

- Host-fixture builds (`NV_RS_*_HOST_FIXTURE`) do not pull `<linux/version.h>`. `tests/irq-mock/irq_mock.h` and `tests/rom-fw-mock/rom_fw_mock.h` define `LINUX_VERSION_CODE 0` and `KERNEL_VERSION(a,b,c)` so the guards preprocess cleanly on the host-fixture side.

## ENDBR / IBT (`CONFIG_X86_KERNEL_IBT=y` + `CONFIG_OBJTOOL_WERROR=y`)

- Stock `nv-kernel.o_binary` emits `endbr64` (`f3 0f 1e fa`) at indirect-call/vtable entries and omits it on direct-only internal functions.
- `utils.mk` auto-detects `CONFIG_X86_KERNEL_IBT=y` in `$(KERNEL_OUTPUT)/.config` (overridable via `NV_RS_KERNEL_IBT=1` / `NV_RS_KERNEL_IBT=0`). When enabled on `x86_64`, `RUST_KERNEL_FLAGS` adds `-Z cf-protection=branch -C jump-tables=no` (`-C jump-tables=no` avoids per-function `.rodata.<sym>` switch tables that objtool rejects with `--werror`).
- Because `-Z cf-protection=branch` is an unstable `rustc` flag, `utils.mk` automatically exports `RUSTC_BOOTSTRAP=1` whenever `NV_RS_KERNEL_IBT=1`. This allows both the pinned stable toolchain in `rust-toolchain.toml` (`1.100.0`) and distro-packaged stable `rustc` (Arch, Gentoo, Fedora, etc.) to emit `ENDBR64` prologues without requiring a nightly toolchain.
- `tools/check_kernel_module.py` enforces `endbr64_at_data_relocation_targets` on `x86_64` whenever `CONFIG_X86_KERNEL_IBT=y`, `NV_RS_KERNEL_IBT=1`, or the built object emits `endbr64` entries. Both symbol and section-symbol relocations are resolved against disassembled function-entry addresses so valid function-entry targets pass and mid-function or non-`endbr64` targets fail. ARM64 objects are exempt from the x86 `endbr64` rule.
- The pass condition is stricter than objtool's rule, not the same rule. `validate_ibt_data_reloc` (verified at the v6.12 tag) accepts a data relocation to any instruction it has marked `noendbr`, accepts an `ENDBR` instruction without asking whether it is a function entry, and accepts a target it cannot locate as an instruction at all. The checker additionally requires a recorded instruction boundary, the first instruction of a function, addend 0, and `endbr64` whatever objtool would have marked it, so a checker failure reads as 'this data pointer is not an entry pad at offset 0' — objtool can exit 0 on an object the check refuses.
- Module-only checks (GOT relocations, runtime symbols, module name, PCI aliases) belong to default validation, and default validation requires `nvidia_rs.ko`: `--object-only` is the only mode that skips them, so fixtures are still assertable without a build while a default run with no module fails instead of reporting green with those checks skipped.
- Identity is taken from the ELF tables, not from printed names: the section header table, the symbol table and the relocation entries give the target section, the symbol's value and the addend, so a printed string of exactly 256 characters that is also another entity's truncation decides nothing — a relocation to the entity whose name is longer is judged against that entity, not against the shorter one that shares the printed prefix. objdump is still the source of instruction boundaries, so its disassembly has to be attributed to a section, and a header whose printed form belongs to two sections cannot be attributed: the prefix is recorded as ambiguous and every target in it is refused instead of judged against whichever entity was disassembled last. Which names arrive truncated is implementation-dependent (readelf 2.47 here truncates names from the section string table, objdump prints them in full, llvm-readelf 23 truncates neither), so `test_gate_cases.py` takes the shared-prefix case's expectation from the printing objdump actually showed and records it; no name on the current object shares a prefix, so the resolved branch is the one that runs.
- The export set is built from the symbol table and counts only defined entries: `st_shndx == SHN_UNDEF` means the name is referenced, not exported, so an object that references all nine protocol names without defining any fails `protocol_exports_present` rather than passing (the `nm --defined-only` check it replaced rejected this case, and `--object-only` has no module undefined-symbol check to catch it). Undefined symbols stay in the symbol table for relocation analysis, so `test_gate_cases.py` asserts both sides with `undefined-exports.s` and `defined-exports.s`.
- Code symbols that share an address are recorded through the symbol table, because objdump prints only one symbol per address. A data relocation naming an alias of a symbol objdump already displayed had nothing to match against and was dropped without being recorded, so the ENDBR rule passed over an empty set. `test_gate_cases.py` asserts both alias targets are recorded: the one at the entry is an entry pad, the one inside a multi-byte instruction is recorded as a target that is not one. The entry flag is the symbol's own address (addend 0), not objdump's block header, so an alias is an entry when the symbol it names is one.
