# RFC: rebootless graphics driver upgrades across Linux environments

Status: **offline protocol reference only**. No live swap, hardware access,
package changes, or certified platform adapter is provided by this patch.

## Goal and scope

Replace one active nvdriver generation with another without rebooting the OS,
including a single physical display GPU, preserving the desktop session,
application processes and unsaved state. A brief physical-display interruption
may be acceptable. A second GPU, a VM, X11, KDE, systemd or a specific distro
must not be a prerequisite for the architecture. Linux is the target OS; other
operating systems need their own driver port and protocol implementation.
Support is capability-based, not a GPU or distro whitelist. Preserve existing
installer behavior and performance; never enable an unqualified upgrade path.

## Environment adapter boundary

The following are proposed adapter families, not tested support claims.

| Axis | Examples | Required evidence before activation |
| --- | --- | --- |
| Distribution/package model | pacman (Arch/CachyOS), apt (Debian/Ubuntu), dnf (Fedora/RHEL), zypper (SUSE), NixOS generations, rpm-ostree/bootc deployments, other/manual | Complete package transaction, dependencies, old/new artifact manifests; respect native package locks, immutable generation semantics and rollback |
| Running kernel | distro, LTS, custom; DKMS/prebuilt modules | Exact running release, ABI/vermagic, dependency closure and compatible firmware; do not activate a module built for another kernel |
| Session/display | KWin, Mutter, wlroots, other Wayland compositors, Xorg, headless | Enumerate all sessions, seats, clients, DRM leases, DMA-BUF references, modes and GPU context recovery capabilities |
| Service management | systemd, OpenRC, runit, other | Service/seat dependencies, no hidden global service stop, independent recovery channel |
| Security | Secure Boot, lockdown, module signing, enforced policy | Verify signatures and policy; never disable protections to make an upgrade work |
| Hardware/topology | single GPU, multi-GPU, multiple displays, hybrid, supported GPU architectures | Actual display ownership, device dependencies, resource references and device-specific supported transition |
| Userspace | GL/EGL, Vulkan, CUDA, video, Xwayland, containers, direct DRM | Version-compatible generation and independently verified client recovery; unknown clients block |

Use actual host capabilities and verified adapter evidence. Do not select an
adapter solely from distro name or assume package installation implies runtime
activation. Immutable/atomic deployments may require a reboot by design; no
unsupported live mutation of a deployment. Unknown/inaccessible state blocks
activation, not ordinary installation. Kernel upgrades are a separate problem.

## Proposed architecture and milestones

1. **Stage:** retain old and new signed artifacts, matching libraries and
   firmware. Verify hashes, kernel ABI, security policy, recovery capacity
   and exclusive transaction ownership before touching the running driver.
2. **Quiesce:** negotiate with the compositor and *every* GPU client. Drain
   fences and preserve recoverable state, process identities and session
   connections. Stop new submissions. A software compositor or VKMS alone
   cannot preserve GPU objects or drive the same physical monitor.
3. **Detach/activate:** future qualified adapter releases every relevant
   reference before replacing the module. Never force unload, reset PCI,
   kill clients, stop the display manager or silently reboot. Unknown
   references or unsupported state preservation mean defer. Consider a
   stable front-end / versioned backend architecture as a research direction,
   not an implemented capability.
4. **Restore:** reconstruct or rebind graphics resources and display state,
   validate driver identity and actual rendering/compute, check original
   client processes and unsaved-state fixtures. Commit only after validation.
5. **Recovery:** durable intent journal before each externally visible
   action, independent observation after interruption, no blind replay.
   Restore the old generation and session if feasible; report
   RECOVERY_REQUIRED when rollback cannot be proved. The reference model is
   in-memory only; it does not implement a journal or an executor.

## Qualification

The offline model exercises transition ordering and conservative gates.
Synthetic adapter tests demonstrate policy portability, not distro or
hardware compatibility. Next build concrete read-only discovery adapters,
mock privileged actions and inject interruption/failure at every boundary.
Then qualify using disposable QEMU environments for control-plane behavior,
and dedicated recoverable physical GPUs for actual display and client
continuity. Test matrix includes each package/session/security combination
claimed as supported, multi-seat, lock contention, kernel mismatch,
rollback, CPU fallback, OpenGL/Vulkan/CUDA client recovery, frame continuity,
latency and performance regression. Unsupported cases must return a precise
blocker without mutating the system. Never test a destructive transition on
the active production GPU or bypass AGENTS.md hardware rules.

## Public design references

- Linux DRM userspace API (hot unplug and reset):
  https://docs.kernel.org/gpu/drm-uapi.html
- VKMS software-only display:
  https://docs.kernel.org/gpu/vkms.html
- NVIDIA GPU Operator upgrade orchestration (headless reference, not a
  desktop solution):
  https://docs.nvidia.com/datacenter/cloud-native/gpu-operator/latest/gpu-driver-upgrades.html

No proprietary driver logic, private ABI assumptions or performance claims.
The contribution does not change existing driver execution or installer code.
