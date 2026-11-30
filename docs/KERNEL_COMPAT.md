# Kernel-version compat guards

Conditional compile guards in the `kernel-open` C shims for symbols newer kernels removed.
Branch: `no_llseek_conditional`. All claims below verified against the upstream kernel git + the headers at the tags.

## `llseek` guard

5 `file_operations` sites: `diagnostic.c`, `gpu_owner.c`, `uvm_node.c`, `rmapi_node.c` (x2).
Guard: `#if LINUX_VERSION_CODE < KERNEL_VERSION(6, 12, 0)` → `no_llseek`; else → `noop_llseek`, except `uvm_node.c` which takes `NULL` on the ≥6.12 side to preserve stock UVM (stock `uvm.c` has no `llseek` callback, verified against `580.178.04`). Each file gets `<linux/version.h>`.

- Pre-v6.0: `no_llseek` was a function returning `-ESPIPE`.
- `868941b14441` (v6.0, merged 2022-08-03): `no_llseek` became `#define no_llseek NULL` — the initializer still compiled through v6.11; NULL `.llseek` leaves `FMODE_LSEEK` unset, so `lseek()` still got `-ESPIPE`.
- `cb787f4ac0c2` (v6.12, 2024-09-27): the `#define` was taken out tree-wide — the name is dead on ≥6.12, which broke the module build on the 7.3.6 box.
- `noop_llseek` survived and is exported (in-tree DRM/accel use it) — hence the ≥6.12 side where a handler be wanted.

Seek-mode truth on ≥6.12 (`fs/open.c`, verified at the v6.12 tag and the running 7.3.6 kernel): `FMODE_LSEEK` be set for every file at open, then cleared if `.llseek` be NULL; `nonseekable_open()` clears it regardless of handler. So the behavior difference (`lseek()` succeeds, returning `f_pos` instead of `-ESPIPE`) applies **only to nodes whose open path leaves seek mode enabled**:

- Nodes whose open callback calls `nonseekable_open()` — the diagnostic node (`diagnostic.c`) and both RMAPI nodes (`rmapi_node.c`) — keep returning `-ESPIPE` on ≥6.12. No behavior change.
- The UVM node keeps `-ESPIPE` via the `NULL` callback (kernel clears `FMODE_LSEEK` for NULL `llseek`), matching stock.
- The GPU open node (`gpu_owner.c`, `open_gpu` clears no seek mode) be the one node where `lseek()` succeeds on ≥6.12.

The other kernel-version breakages found on the same 7.3.6 build (`vm_flags` read-only, `MAX_ORDER`, `from_timer`/`hrtimer_init`, `PCI_IRQ_LEGACY`, `DMA_BUF` static assert) are NOT guarded yet — untouched work, see the build.
