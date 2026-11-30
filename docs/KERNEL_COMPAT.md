# Kernel-version compat guards

Conditional compile guards in the `kernel-open` C shims for symbols newer kernels removed.
Branch: `no_llseek_conditional`. All claims below verified against the upstream kernel git + the headers at the tags.

## `llseek` guard

5 `file_operations` sites: `diagnostic.c`, `gpu_owner.c`, `uvm_node.c`, `rmapi_node.c` (x2).
Guard: `#if LINUX_VERSION_CODE < KERNEL_VERSION(6, 12, 0)` → `no_llseek`. On the ≥6.12 side: `noop_llseek` at `diagnostic.c` and `rmapi_node.c` (x2), `NULL` at `uvm_node.c` and `gpu_owner.c` — see the seek-mode law below. Each file gets `<linux/version.h>`.

- Pre-v6.0: `no_llseek` was a function returning `-ESPIPE`.
- `868941b14441` (v6.0, merged 2022-08-03): `no_llseek` became `#define no_llseek NULL` — the initializer still compiled through v6.11; NULL `.llseek` leaves `FMODE_LSEEK` unset, so `lseek()` still got `-ESPIPE`.
- `cb787f4ac0c2` (v6.12, 2024-09-27): the `#define` was taken out tree-wide — the name is dead on ≥6.12, which broke the module build on the 7.3.6 box.
- `noop_llseek` survived and is exported (in-tree DRM/accel use it), but it **returns `f_pos`** — a successful no-op seek, not `-ESPIPE`. It may only be used where seek mode is already disabled.

## Seek-mode law (which guard side actually changes behavior)

`fs/open.c` (verified at the v6.12 tag and the running 7.3.6 kernel): `FMODE_LSEEK` be set for every file at open, then cleared if `.llseek` be NULL; `nonseekable_open()` clears it regardless of handler. `vfs_llseek` returns `-ESPIPE` when `FMODE_LSEEK` be clear and only dereferences `f_op->llseek` when it be set, so a NULL handler is safe. On v5.15 `FMODE_LSEEK` be set unconditionally, but `vfs_llseek` falls back to `no_llseek` for a NULL handler — `-ESPIPE` there too. So `no_llseek` (NULL from v6.0) and `NULL` are behaviorally identical; `noop_llseek` differs **only** on nodes whose open path leaves `FMODE_LSEEK` set:

- Nodes calling `nonseekable_open()` in their open callback — `diagnostic.c:78`, `rmapi_node.c:740`, `rmapi_node.c:800` — stay `-ESPIPE` on ≥6.12 whatever handler they name.
- Nodes leaving seek mode enabled — `uvm_node.c` and `gpu_owner.c` (`open_gpu` clears no seek mode) — must take `NULL` on ≥6.12, else `lseek()` succeeds and parity with stock is broken.

## Stock behavior (ground truth, `580.178.04`)

Stock's `file_operations` carry **no `llseek` field at all** → NULL → `-ESPIPE` on every kernel version, on every `/dev/nvidia*` node:
`kernel-open/nvidia/nv.c:236` `nvidia_fops`, `kernel-open/nvidia-uvm/uvm.c:1076` `uvm_fops`, `kernel-open/nvidia-modeset/nvidia-modeset-linux.c:2019` `nvkms_fops`; tags `470.256.02`/`535.104.05`/`550.144.03` show zero `llseek` references in `nv.c`. Stock `nvidia_open` calls no `nonseekable_open()` — our three `nonseekable_open()` nodes reach the same `-ESPIPE` by a different mechanism.

Gotcha: `U no_llseek` in `reports/kernel-module-codegen-validation.json` be **our own** module's undefined-symbol list, NOT stock evidence — it proves nothing about what stock used.

The other kernel-version breakages found on the same 7.3.6 build (`vm_flags` read-only, `MAX_ORDER`, `from_timer`/`hrtimer_init`, `PCI_IRQ_LEGACY`, `DMA_BUF` static assert) are NOT guarded yet — untouched work, see the build.
