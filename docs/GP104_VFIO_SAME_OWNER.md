# P104 VFIO DEVINIT under the runtime PCI owner

Reviewed against 527502fc91a28606dcd608909cb48b0b041510e7. This
design targets one cold VFIO session on the measured P104-100. The
existing diagnostic image and its one-attempt owner remain separate.

## Preferred integration point

In [pci_driver.c](../kernel-open/nvidia/pci_driver.c), run the opt-in
stage from nv_rs_probe after nv_rs_pci_open and before
nv_rs_gpu_owner_create. At this point the probe owns the ordinary
nvidia_rs BAR0 mapping with memory decode enabled. The initial DMA mask
is 32-bit and no Rust DMA owner or GPU registry key exists yet.
nv_rs_gpu_owner_create calls KernelGpu::prepare, acquires its DMA
lease and publishes the generation-tagged registry key. The probe
then exposes misc first-open and registers the GPU in RM inventory.
The legacy runtime entry in [adapter_start.rs](../src/nvidia/kernel/adapter_start.rs)
enables Bus Master before locking BAR0 and before sizing VRAM.

Use the existing allowlisted DEVINIT transport and
run_p104_cold_devinit (board-specific parser, PIO and phased
readbacks). Borrow the normal lease's BAR0 through the caller's
existing ownership. Do not request BAR0 a second time. Keep a single
process-context sequencer. An implementation which takes the PCI
access mutex across the sequence must avoid recursive acquisition
through the public nv_rs_pci_read32/write32 functions.

The new opt-in must be mutually exclusive with the existing
diagnostic module-init branch. Restrict it to the measured x86
hypervisor guest, BDF 0000:03:00.0, PF 10de:1b87, subsystem
10de:1237, BOOT0 0x134000a1 and the full live PROM SHA256 already
checked in gp104_cold.c. Before consumption, require D0, a usable
PCI channel, memory decode, BME clear, guest-visible Transactions
Pending clear, cold POST/CSTATUS and the existing PMU baseline.
Keep the same PCI lease and mapping across the completed POST,
GPU owner creation and admission. Revalidate POST bit 1, stable
CSTATUS 0x208 and the completed mailbox before publishing the
owner. Recheck POST/CSTATUS under the GPU operation guard before
Bus Master or the first VRAM/ACR operation. Skip ReBAR resizing in
the experimental path if it cannot be shown to preserve this exact
cold PCI layout. Preserve normal PCI and GPU paths outside the opt-in.

## Failure disposition and runtime admission

The existing fail_lease path marks the lease removed and drops
its reference. The final reference releases the mapping and
disables the PCI function. That path is suitable for a refusal
before consumption. It cannot represent a partial PMU write.
The current diagnostic consumes an attempt before mutation and
takes a permanent module reference. A same-owner integration
needs equivalent retention on an unconfirmed attempt, including
an error after POST and before publication. Its probe/remove
contract must represent a bound PCI lease with no GPU registry
key, RM node or DMA admission. A probe which simply returns an
error releases driver-core ownership. Hot removal and host
recovery remain external boundaries.

The current GP104 scratch preflight deliberately ends first-open
with -EOPNOTSUPP even after recording successful reservation. A
subsequent integration must reuse its clean-owner, stable WPR,
capacity and all-issuer exclusion checks in the continuation,
and keep the exact GpuLease through ACR and retire. Snapshot WPR
before the firmware changes it; after launch, compare the actual
protected interval with the owned span. Gp104ScratchIo has no
production detach callback for this path. Scratch::restore needs
that proof and a verified readback before releasing the span.

The generic legacy ACR helper returns a mailbox if its HALTED loop
expires and the caller ignores load errors. The following legacy
FECS probe can substitute a default golden image size. Those
paths cannot serve as success gates for this experiment. The
archived GP104-specific source in pascal-upstream-db720ba has
probe_gp104_sec2_bind and probe_gp104_sec2_hs. Its physical
sec2-wpr-capture-03 shows signed status zero, SEC2 HALTED and
stable WPR1 [0x1fcd00000, 0x1fcde0000), followed by -EBUSY.
The instance/table cleanup passed. The protected payload was
retained. A separate verified GP104 unload/detach and a genuine
FECS result are required before runtime admission. The observed
stock POST transition proves the capacity prerequisite on this
guest. It establishes no signed DEVINIT result for nvidia_rs or
GP104 FECS readiness.

## Driver handoff alternative

The existing gp104_vfio_target branch returns from module init
before normal PCI/RM/UVM registration. It suppresses manual bind
attributes; a consumed run pins the module. Its remove callback
removes the attribute, unmaps BAR0, releases the region, disables
the function and drops the PM reference. A later normal probe
does fresh PCI initialization and can attempt ReBAR resizing.
Neither that driver transition nor a new VFIO session has a
recorded before/after POST fingerprint for this card. An in-place
change of phase inside the normal owner avoids those transitions.
Do not infer cross-owner POST preservation from clean release or
from successful stock initialization after a different reset.

## Next bounded integration test

A fault-injected probe fixture can verify the PCI ownership
contract without touching hardware. Cover wrong device/PROM,
initial BME or Transactions Pending, failure before the first
write, partial write, missing mailbox, unstable POST/CSTATUS,
failure after POST before publication, and repeated entry.
Require zero GPU publication and no DMA for each failed case.
With mocked success, require the same lease for the post-readback
and ordinary owner creation. Keep ACR/FECS publication gated
until the checked GP104 firmware path and retirement are wired.

## Executable lifecycle fixture

gp104_probe_owner.c implements the above lease transitions and is
compile-checked in the kernel module. Only the host fixture supplies
callbacks. No PCI probe or first-open entry selects this lifecycle yet.

The fixture obtains a real nv_rs_pci_open lease over the repository's
fake PCI device and transfers that lease into the lifecycle. A clean
refusal releases it. The write-possible phase is recorded before
calling the transport. Every execution error, invalid POST sample
and failed publication or activation retains that lease in
quarantine. A failure during or after publication withdraws the
endpoints after setting the quarantine phase. A foreign lease
cannot publish or activate this owner.

Publication takes a second DEVINIT sample and installs closed
endpoints. Activation additionally requires WPR match, ACR HALTED,
scratch ownership and FECS readiness from the observer, with a
fresh POST/CSTATUS check immediately before activation. The mailbox
is required through publication; later firmware may reuse it.
No dirty-release API is supplied until verified retirement is
available. A future Linux probe binding must retain the owner
storage and PCI lease through that outcome.

    sh tools/test_pci_bridge.sh

This covers the mocked transition, same-lease checks, loss of PCI
access during callbacks, partial publication and failed activation.
The standalone inspect/run-once path remains the hardware diagnostic.
