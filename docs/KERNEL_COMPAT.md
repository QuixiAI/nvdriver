# Kernel-version compat guards

Conditional compile guards in the `kernel-open` C shims for symbols newer kernels removed.
Branch: `no_llseek_conditional`. All claims below verified against the upstream kernel git + the headers at the tags.

## `llseek` guard

5 `file_operations` sites: `diagnostic.c`, `gpu_owner.c`, `uvm_node.c`, `rmapi_node.c` (x2).
Guard: `#if LINUX_VERSION_CODE < KERNEL_VERSION(6, 12, 0)` → `no_llseek`; else → `noop_llseek`. Each file gets `<linux/version.h>`.

- Pre-v6.0: `no_llseek` was a function returning `-ESPIPE`.
- `868941b14441` (v6.0, merged 2022-08-03): `no_llseek` became `#define no_llseek NULL` — the initializer still compiled through v6.11; NULL `.llseek` leaves `FMODE_LSEEK` unset, so `lseek()` still got `-ESPIPE`.
- `cb787f4ac0c2` (v6.12, 2024-09-27): the `#define` was taken out tree-wide — the name is dead on ≥6.12, which broke the module build on the 7.3.6 box.
- `noop_llseek` survived and is exported (in-tree DRM/accel use it) — hence the ≥6.12 side.

Gotcha: `noop_llseek` returns `f_pos` — on ≥6.12 `lseek()` succeeds as a no-op instead of failing with `-ESPIPE` like the old side. Callers that treat a failed lseek as "device node" signal see different behavior on new kernels.

The other kernel-version breakages found on the same 7.3.6 build (`vm_flags` read-only, `MAX_ORDER`, `from_timer`/`hrtimer_init`, `PCI_IRQ_LEGACY`, `DMA_BUF` static assert) are NOT guarded yet — untouched work, see the build.
