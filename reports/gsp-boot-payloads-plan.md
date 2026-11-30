# GSP boot payloads: radix3 page tables, `.fwimage`, signature, crash report

Status: design note only. Branch opened as a placeholder so the work is not duplicated;
no functional change is in this commit.

Related: issue #3 (item 3), PR #21 (queue DMA ordering, independent), PR #13 (620 ABI gate, independent).

## Problem

`GspBootConfig` carries four distinct guest-physical sysmem addresses into the
firmware arguments, but the kernel bring-up host passes two existing buffers for
all four of them:

```text
src/nvidia/kernel/gsp_bringup.rs:1324-1328
    radix3_elf_dma:  cmdq_dma.mapping.address,
    bootloader_dma:  cmdq_dma.mapping.address,
    signature_dma:   msgq_dma.mapping.address,
    crash_report_dma: msgq_dma.mapping.address,
```

The firmware therefore reads its own command and status rings while expecting a
radix3 ELF, a bootloader image, an image signature, and a crash-report region.

`.fwimage` and `.fwsignature_<chip>` are parsed from the container
(`src/nvidia/src/gpu/gsp_image.rs:277-304`) but only their lengths are used, for
the WPR metadata (`src/nvidia/src/gpu/gsp_transport.rs:551-580`). No payload is
copied anywhere.

`GspRadix3Layout::compute` (`src/nvidia/src/gpu/gsp_boot.rs:425-458`) derives the
lvl0/lvl1/lvl2 page counts and `pt_bytes`, but no PTE builder exists and nothing
writes those page tables to sysmem; `pt_bytes` is unused outside tests.

## Scope of this PR

1. Allocate four separate DMA regions instead of aliasing the queues:
   - `.fwimage` payload at `radix3_elf_dma`, mapped read-only to the device;
   - radix3 page tables at the address the firmware expects;
   - the per-chip `.fwsignature_<chip>` (or `.fwsignature_cc_<chip>`) at
     `signature_dma`;
   - a zeroed crash-report region with its own size at `crash_report_dma`.
2. Build the radix3 page tables from `GspRadix3Layout` and fill them with the
   `.fwimage` mapping, replacing the geometry-only path.
3. Extend the offline oracle (`tools/mock_gv100_diff.py`, `_nv041234rm`) to
   compare PTE contents and signature bytes, not just geometry and allocation
   calls, so the result is checkable without hardware.
4. Keep `bootloader_dma`/`bootloader_size` untouched here; the bootloader image
   is PR B.

## Not in scope

- FWSEC-FRTS, SEC2 booter, LIBOS init arguments (issue #3 items 2, 4, 5).
- 620 ABI plumbing (PR #13).
- Any hardware run. Validation is offline: unit tests plus the Unicorn oracle.

## Open question before implementation

The exact radix3 layout the firmware walks (entry width, level sizes, the address
the root is expected at) must be confirmed against 580.178.04 rather than derived
from the geometry arithmetic alone. This tree does not currently contain
`nv-kernel.o_binary` or a Ghidra project for it, so that REA step is a
precondition for merging, not for this placeholder.
