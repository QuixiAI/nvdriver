# GSP bootloader FMC: extract and load the real image

Status: design note only. Branch opened as a placeholder so the work is not
duplicated; no functional change is in this commit.

Related: issue #3 (item 3, bootloader half), PR #22 (radix3/fwimage/signature
payloads, which owns `bootloader_dma` plumbing but not the image itself).

## Problem

`GspBootConfig.bootloader_dma` is currently the command-queue address and
`bootloader_size` is a hard-coded `0x1_0000` (`src/nvidia/kernel/gsp_bringup.rs:1324-1336`),
so the firmware is pointed at ring memory with a size that has nothing to do
with any real image.

`src/nvidia/src/gpu/gsp_image.rs` parses the outer container and exposes only
`.fwimage`, `.fwversion` and the `.fwsignature_*` sections (`gsp_image.rs:277-304`).
There is no bootloader section extractor and no `GspBootConfig` field carrying a
bootloader source.

## Scope of this PR

1. Add bootloader extraction to `gsp_image.rs`: locate the bootloader image
   inside the 580.178.04 container and expose it with its exact length.
2. Carry it in `GspBootConfig` (address plus real size) instead of the hard-coded
   `0x1_0000`.
3. Copy it into its own DMA region in `gsp_bringup.rs`, ordered so the copy is
   visible to the device before the firmware arguments that reference it.
4. Extend the offline oracle to compare the bootloader bytes and size.

## Not in scope

- Radix3 page tables, `.fwimage`/signature/crash-report regions (PR #22).
- FWSEC-FRTS, SEC2 booter, LIBOS init (issue #3 items 2, 4, 5).
- Any hardware run.

## Precondition

The container's bootloader section name, offset and header layout, and the
`_nv041234rm` field that consumes it, must be read out of 580.178.04
(`nvidia-uvm.ko` / `nv-kernel.o_binary` / the `gsp_*.bin` containers) with REA
before implementation. That binary is not in this tree today, so this branch
stays a placeholder until the decompile is available.
