//! Multi-architecture GPU chip identity and HAL profile table for NVIDIA 580.178.04.
//!
//! Bit-exact decoding of `PMC_BOOT_0` (`0x0`) and `PMC_BOOT_42` (`0xa00`) follows
//! `_nv030823rm` (`nv-kernel.o_binary` 580.178.04). Class IDs follow `_nv041172rm`
//! (`gr_golden::method_class_kind`), and GSP-RM firmware defaults follow `_nv031458rm`
//! (`hardware::firmware_capability`).
use crate::gpu::registers::RegisterIo;
use crate::hardware;

/// Decoded `PMC_BOOT_0` + `PMC_BOOT_42` fields matching `_nv030823rm` (`GPU+0xd00..0xd34`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootId {
    /// `GPU+0xd00` / `GPU+0xd28`: `(boot42 >> 20) & 0x3f0` (e.g. `0x140` for GV100).
    pub architecture: u32,
    /// `GPU+0xd04` / `GPU+0xd24`: `(boot42 >> 20) & 0xf` (e.g. `0x0` for GV100).
    pub implementation: u32,
    /// `GPU+0xd0c`: `(boot42 >> 20) & 0x3ff`.
    pub chip_id: u32,
    /// `GPU+0xd2c`: `(boot42 >> 16) & 0xf` (major revision).
    pub major_rev: u32,
    /// `GPU+0xd30`: `(boot42 >> 12) & 0xf` (minor revision).
    pub minor_rev: u32,
    /// `GPU+0xd34`: `(boot42 >> 8) & 0xf` (minor extended revision).
    pub minor_ext_rev: u32,
    /// `GPU+0xd14`: legacy `PMC_BOOT_0` architecture (`((boot0 >> 3 & 0x20) | (boot0 >> 24 & 0x1f)) << 4`).
    pub boot0_arch: u32,
    /// `GPU+0xd10`: legacy `PMC_BOOT_0` implementation (`(boot0 >> 20) & 0xf`).
    pub boot0_impl: u32,
    /// `GPU+0xd18`: legacy `PMC_BOOT_0` major revision (`(boot0 >> 4) & 0xf`).
    pub boot0_major: u32,
    /// `GPU+0xd1c`: legacy `PMC_BOOT_0` minor revision (`boot0 & 0xf`).
    pub boot0_minor: u32,
}

impl BootId {
    /// Exact `_nv030823rm` decode of `(PMC_BOOT_0, PMC_BOOT_42)`.
    pub const fn decode(boot0: u32, boot42: u32) -> Self {
        let arch_impl_42 = boot42 >> 20;
        Self {
            architecture: arch_impl_42 & 0x3f0,
            implementation: arch_impl_42 & 0xf,
            chip_id: arch_impl_42 & 0x3ff,
            major_rev: (boot42 >> 16) & 0xf,
            minor_rev: (boot42 >> 12) & 0xf,
            minor_ext_rev: (boot42 >> 8) & 0xf,
            boot0_arch: (((boot0 >> 3) & 0x20) | ((boot0 >> 24) & 0x1f)) << 4,
            boot0_impl: (boot0 >> 20) & 0xf,
            boot0_major: (boot0 >> 4) & 0xf,
            boot0_minor: boot0 & 0xf,
        }
    }

    /// Alias of [`Self::decode`] matching `(PMC_BOOT_0, PMC_BOOT_42)` register inputs.
    pub const fn from_pmc_boot(pmc_boot_0: u32, pmc_boot_42: u32) -> Self {
        Self::decode(pmc_boot_0, pmc_boot_42)
    }

    /// 6-bit `PMC_BOOT_42` architecture number (`(boot42 >> 24) & 0x3f`, e.g. `0x14` for Volta).
    pub const fn boot42_arch(&self) -> u32 {
        self.architecture >> 4
    }

    /// Resolves the [`ArchFamily`] directly from this decoded `BootId`.
    pub const fn arch_family(&self) -> Option<ArchFamily> {
        ArchFamily::from_boot42_arch(self.boot42_arch())
    }

    /// Resolves the static [`ChipProfile`] for this decoded `BootId`.
    pub fn profile(&self) -> Option<ChipProfile> {
        profile_for(self.boot42_arch(), self.implementation)
    }
}

/// GPU architecture families supported by `nvdriver` (Maxwell–Blackwell + 620.70.06 Rubin).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchFamily {
    Maxwell1,
    Maxwell2,
    Pascal,
    Volta,
    Turing,
    Ampere,
    Hopper,
    Ada,
    Blackwell1,
    Blackwell2,
    /// Rubin (`GR100`, `NV_PMC_BOOT_42_ARCHITECTURE_GR100 = 0x1c`, 620.70.06).
    Rubin,
}

impl ArchFamily {
    /// Maps the 6-bit `PMC_BOOT_42` architecture field (`0x11..=0x1c`) to its family.
    pub const fn from_boot42_arch(arch: u32) -> Option<Self> {
        match arch {
            0x11 => Some(Self::Maxwell1),
            0x12 => Some(Self::Maxwell2),
            0x13 => Some(Self::Pascal),
            0x14 => Some(Self::Volta),
            0x16 => Some(Self::Turing),
            0x17 => Some(Self::Ampere),
            0x18 => Some(Self::Hopper),
            0x19 => Some(Self::Ada),
            0x1a => Some(Self::Blackwell1),
            0x1b => Some(Self::Blackwell2),
            0x1c => Some(Self::Rubin),
            _ => None,
        }
    }

    /// GMMU page-table format version for this architecture family.
    pub const fn mmu_format(self) -> MmuFormat {
        match self {
            Self::Maxwell1 | Self::Maxwell2 => MmuFormat::Ver1,
            Self::Pascal | Self::Volta | Self::Turing | Self::Ampere | Self::Ada => MmuFormat::Ver2,
            Self::Hopper | Self::Blackwell1 | Self::Blackwell2 | Self::Rubin => MmuFormat::Ver3,
        }
    }

    /// Returns `true` for pre-GSP architectures (Maxwell, Pascal, Volta).
    pub const fn is_pre_gsp(self) -> bool {
        matches!(
            self,
            Self::Maxwell1 | Self::Maxwell2 | Self::Pascal | Self::Volta
        )
    }

    /// Returns `true` for GSP-RM architectures (Turing, Ampere, Ada, Hopper, Blackwell).
    pub const fn uses_gsp_rm(self) -> bool {
        !self.is_pre_gsp()
    }

    /// Returns `true` when hardware uses per-runlist channel RAM (`bUsePerRunlistChram`,
    /// stock 580 `g_kernel_fifo_nvoc.c:226-231`: GB10x, GB20x, Rubin).
    pub const fn uses_per_runlist_chram(self) -> bool {
        matches!(self, Self::Blackwell1 | Self::Blackwell2 | Self::Rubin)
    }

    /// Returns `true` when `workSubmitToken` sets bit 30
    /// (`NV_VIRTUAL_FUNCTION_DOORBELL_RUNLIST_DOORBELL_ENABLE`, stock 580
    /// `kernel_fifo_gb202.c:50-85`, `published/blackwell/gb202/dev_vm.h:27-32`).
    pub const fn uses_gb202_doorbell_bit30(self) -> bool {
        matches!(self, Self::Blackwell2 | Self::Rubin)
    }

    /// Returns `true` when BAR1 uses split `BAR1_BLOCK_LOW_ADDR`/`HIGH_ADDR` (`0x00B8_0F60`/`64`)
    /// and PRAMIN uses `NV_XAL_EP_BAR0_WINDOW` (`0x0010_FD40`) rather than legacy `NV_XVE` /
    /// `0x00B8_0F40` / `0x1700` (stock 580 `g_kern_bus_nvoc.c:1527-1535, 1934-1942`:
    /// Hopper, Blackwell1, Blackwell2, Rubin; Ada `0x19` stays on legacy TU102/GM107).
    pub const fn uses_split_bar1_and_xal_pramin(self) -> bool {
        matches!(
            self,
            Self::Hopper | Self::Blackwell1 | Self::Blackwell2 | Self::Rubin
        )
    }

    /// Returns `true` only for a family whose direct peer path in this driver has been
    /// reviewed: Volta. The PCIe P2P mailbox (`0x139040..0x139300`), the NVLink HSHUB peer
    /// setup and the `Aperture::Peer` PTEs with raw FB offsets were derived from the GV100
    /// RM and run on V100s. No other family may reach them: on GB202 the mailbox does not
    /// exist and BAR1 P2P takes system-aperture PTEs at the peer's BAR1 address
    /// and only admitted direct peer paths are enabled across GSP-RM families (Turing to Rubin)
    /// or the pre-Volta legacy engines.
    pub const fn has_reviewed_p2p_path(self) -> bool {
        matches!(self, Self::Volta)
    }
}

/// GPU MMU page-table format version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmuFormat {
    /// Maxwell (2-level PDE/PTE).
    Ver1,
    /// Pascal / Volta / Turing / Ampere / Ada (5-level 49-bit VA).
    Ver2,
    /// Hopper / Blackwell (5-level 57-bit VA, 512 MiB pages).
    Ver3,
}

/// Static HAL profile for a discrete GPU chip in NVIDIA 580.178.04.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipProfile {
    pub family: ArchFamily,
    pub boot42_arch: u8,
    pub boot42_impl: u8,
    pub mmu_format: MmuFormat,
    /// Primary Compute class ID (verified against `_nv041172rm`).
    pub compute_class: u16,
    /// Primary 3D class ID (verified against `_nv041172rm`).
    pub three_d_class: u16,
    /// Primary GPFIFO channel class ID (verified against `_nv000100rm`).
    pub channel_class: u16,
    /// Primary DMA Copy Engine class ID (verified against `_nv039713rm`).
    pub copy_engine_class: u16,
    /// Primary Usermode doorbell class ID (verified against `_nv046795rm` / `.rodata` class tables).
    pub usermode_class: Option<u16>,
    /// Shipped 580.178.04 GSP-RM ELF firmware filename (`gsp_tu10x.bin` or `gsp_ga10x.bin`), when supported.
    pub gsp_firmware: Option<&'static str>,
    /// GSP-RM capability from `_nv031458rm` (`hardware::firmware_capability`).
    pub gsp_supported: bool,
    pub gsp_default: bool,
}

/// Exact `_nv000100rm` GPFIFO channel class recognition for NVIDIA 580.178.04.
pub const fn is_gpfifo_class(class_id: u16) -> bool {
    matches!(
        class_id,
        0x906f
            | 0xa06f
            | 0xa16f
            | 0xb06f
            | 0xc06f
            | 0xc36f
            | 0xc46f
            | 0xc56f
            | 0xc86f
            | 0xc96f
            | 0xca6f
    )
}

/// Exact `_nv039713rm` DMA Copy Engine class recognition for NVIDIA 580.178.04.
pub const fn is_copy_engine_class(class_id: u16) -> bool {
    matches!(
        class_id,
        0xb0b5 | 0xc0b5 | 0xc1b5 | 0xc3b5 | 0xc5b5 | 0xc6b5 | 0xc7b5 | 0xc8b5 | 0xc9b5 | 0xcab5
    )
}

/// Usermode doorbell register-window class recognition (Volta through Blackwell `0xC761`,
/// verified in stock 580 `g_gpu_class_list.c:2867` and `clc761.h:27`).
pub const fn is_usermode_class(class_id: u16) -> bool {
    matches!(class_id, 0xc361 | 0xc461 | 0xc561 | 0xc661 | 0xc761)
}

/// Compute class recognition across Maxwell through Rubin (includes `0xCEC0` `BLACKWELL_COMPUTE_B`).
pub const fn is_compute_class(class_id: u16) -> bool {
    matches!(
        class_id,
        0xb0c0
            | 0xb1c0
            | 0xc0c0
            | 0xc1c0
            | 0xc3c0
            | 0xc4c0
            | 0xc5c0
            | 0xc6c0
            | 0xc7c0
            | 0xc9c0
            | 0xcbc0
            | 0xcdc0
            | 0xcec0
            | 0xcfc0
    )
}

/// GR 3D and Compute classes requiring GSP golden-context init and per-TSG GR context promotion
/// (`0x2080_012b`), covering Turing through Blackwell/Rubin (`0xCEC0`/`0xCE97` on GB202).
pub const fn is_gsp_gr_ctx_class(class_id: u32) -> bool {
    matches!(
        class_id,
        0xc597
            | 0xc5c0
            | 0xc697
            | 0xc6c0
            | 0xc797
            | 0xc7c0
            | 0xc997
            | 0xc9c0
            | 0xcb97
            | 0xcbc0
            | 0xcd97
            | 0xcdc0
            | 0xce97
            | 0xcec0
            | 0xcf97
            | 0xcfc0
    )
}

/// Commit B Low #4 + L8: Exact stock 580 GR engine classes (3D, Compute, `FERMI_TWOD_A`
/// `0x902D`, `KEPLER_INLINE_TO_MEMORY_B` `0xA140`, and `BLACKWELL_INLINE_TO_MEMORY_A` `0xCD40`)
/// that must be gated by golden-context readiness so a latched `golden_failed` state blocks
/// every GR class closed. Excludes non-GR classes such as `AMPERE_SMC_MONITOR_SESSION`
/// (`0xC640`) and non-existent class IDs.
pub const fn is_gsp_gr_engine_class(class_id: u32) -> bool {
    is_gsp_gr_ctx_class(class_id) || matches!(class_id, 0x902d | 0xa140 | 0xcd40)
}

/// Resolves `(arch_6bit, impl_4bit)` preferring `PMC_BOOT_42` when valid (`!= 0 && != u32::MAX`)
/// and falling back to `PMC_BOOT_0` for legacy callers/tests.
#[inline]
pub const fn decode_arch_impl_from_boot(boot0: u32, boot42: u32) -> (u32, u32) {
    if boot42 != 0 && boot42 != u32::MAX {
        ((boot42 >> 24) & 0x3f, (boot42 >> 20) & 0xf)
    } else {
        (((boot0 >> 3) & 0x20) | ((boot0 >> 24) & 0x1f), (boot0 >> 20) & 0xf)
    }
}

/// Resolves `(channel_class, three_d_class, compute_class)` for GSP golden-context bootstrap
/// from `(PMC_BOOT_0, PMC_BOOT_42)` (preferring `PMC_BOOT_42` when valid so `PMC_BOOT_0 == 0`
/// on Blackwell GB202 resolves cleanly; falling back to GA100 when unknown).
pub fn golden_ctx_classes_for_boot(boot0: u32, boot42: u32) -> (u32, u32, u32) {
    let (arch, impl_id) = decode_arch_impl_from_boot(boot0, boot42);
    if let Some(prof) = profile_for(arch, impl_id) {
        (
            u32::from(prof.channel_class),
            u32::from(prof.three_d_class),
            u32::from(prof.compute_class),
        )
    } else {
        (0xc56f, 0xc697, 0xc6c0)
    }
}

/// Resolves `(channel_class, three_d_class, compute_class)` for GSP golden-context bootstrap
/// from `PMC_BOOT_0` (falling back to GA100 `(0xc56f, 0xc697, 0xc6c0)` when unknown).
pub fn golden_ctx_classes_for_boot0(boot0: u32) -> (u32, u32, u32) {
    golden_ctx_classes_for_boot(boot0, 0)
}

/// Legacy Turing/Ampere/Ada single-register BAR1 block (`kern_bus_tu102.c:276`).
pub const NV_VF_PRIV_BAR1_BLOCK: u32 = 0x00b8_0f40;
/// Legacy Turing/Ampere/Ada BAR1/BAR2 bind status register.
pub const NV_VF_PRIV_BIND_STATUS: u32 = 0x00b8_0f50;
/// Hopper/Blackwell split BAR1 block low address and status
/// (`published/hopper/gh100/dev_vm.h:68-84`, `kern_bus_gh100.c:2784-2856`).
pub const NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR: u32 = 0x00b8_0f60;
/// Hopper/Blackwell split BAR1 block high address (`published/hopper/gh100/dev_vm.h:85-87`).
/// Writing HIGH after LOW triggers the hardware BAR1 bind.
pub const NV_VF_PRIV_FUNC_BAR1_BLOCK_HIGH_ADDR: u32 = 0x00b8_0f64;
/// Read-only status bits `0:0` (`_BAR1_PENDING`) and `1:1` (`_BAR1_OUTSTANDING`) in `LOW_ADDR`.
pub const BAR1_BLOCK_LOW_BUSY_MASK: u32 = 0x3;
/// `LOW_ADDR` bit 9: `_MODE_PHYSICAL` (`0`) vs `_MODE_VIRTUAL` (`1`).
pub const BAR1_BLOCK_LOW_MODE_PHYSICAL: u32 = 0 << 9;
pub const BAR1_BLOCK_LOW_MODE_VIRTUAL: u32 = 1 << 9;
/// `LOW_ADDR` bits 11:10: `_TARGET_VID_MEM` (`0`), `_SYS_MEM_COHERENT` (`2`), `_NONCOHERENT` (`3`).
pub const BAR1_BLOCK_LOW_TARGET_VID_MEM: u32 = 0 << 10;
pub const BAR1_BLOCK_LOW_TARGET_SYS_MEM_COHERENT: u32 = 2 << 10;
pub const BAR1_BLOCK_LOW_TARGET_SYS_MEM_NONCOHERENT: u32 = 3 << 10;

/// Legacy GM107..AD10x PRAMIN BAR0 window register (`BASE` bits 23:0, `TARGET` bits 25:24).
pub const NV_PBUS_BAR0_WINDOW: u32 = 0x0000_1700;
/// Hopper/Blackwell PRAMIN BAR0 window register (vidmem-only, no `TARGET` field;
/// `published/blackwell/gb202/pri_nv_xal_ep.h:27`, `published/blackwell/gb100/pri_nv_xal_ep.h:40-43`).
pub const NV_XAL_EP_BAR0_WINDOW: u32 = 0x0010_fd40;
/// BAR0 PRAMIN aperture base (`published/blackwell/gb202/dev_ram.h:27`).
pub const NV_PRAMIN_BASE: u32 = 0x0070_0000;

/// Legacy UFLUSH registers (`published/maxwell/gm200/dev_flush.h:26-32`).
pub const NV_UFLUSH_FB_FLUSH: u32 = 0x0007_0000;
pub const NV_UFLUSH_L2_SYSMEM_INVALIDATE: u32 = 0x0007_0004;
pub const NV_UFLUSH_L2_FLUSH_DIRTY: u32 = 0x0007_0010;
/// Virtual-function BAR0 full-physical aperture offset (`dev_vm.h`).
pub const NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET: u32 = 0x00b8_0000;
/// Turing/Ampere/Ada L2 sysmem invalidate register (`published/turing/tu102/dev_vm.h:28-29`,
/// `kern_mem_sys_tu102.c:46-56`).
pub const NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE: u32 =
    NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x0000_0f00;
/// Hopper/Blackwell token-based L2 sysmem invalidate registers
/// (`published/blackwell/gb100/dev_vm.h:39-50`, `kern_mem_sys_gh100.c:70-165,265-292`).
pub const NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE: u32 =
    NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x0000_0f10;
pub const NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE_COMPLETED: u32 =
    NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x0000_0f14;
/// Hopper/Blackwell token-based `NV_XAL_EP_UFLUSH_*` registers (`kern_bus_gh100.c:2937-2958`,
/// `published/hopper/gh100/pri_nv_xal_ep.h:28-40`, `dev_nv_xal_addendum.h:29`).
pub const NV_XAL_EP_UFLUSH_FB_FLUSH: u32 = 0x0010_f800;
pub const NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED: u32 = 0x0010_f804;
pub const NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY: u32 = 0x0010_f810;
pub const NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY_COMPLETED: u32 = 0x0010_f814;
pub const NV_XAL_EP_MEMOP_MAX_OUTSTANDING: u32 = 140;

/// Encodes Hopper/Blackwell physical-mode `(BAR1_BLOCK_LOW_ADDR, BAR1_BLOCK_HIGH_ADDR)`
/// (`MODE_PHYSICAL = 0`, `TARGET_VID_MEM = 0`, `PTR = 0`).
#[inline]
pub const fn encode_hopper_bar1_block_physical() -> (u32, u32) {
    (
        BAR1_BLOCK_LOW_MODE_PHYSICAL | BAR1_BLOCK_LOW_TARGET_VID_MEM,
        0,
    )
}

/// Encodes Hopper/Blackwell virtual-mode `(BAR1_BLOCK_LOW_ADDR, BAR1_BLOCK_HIGH_ADDR)` from a
/// 4 KiB-aligned instance block physical address and 2-bit `target` (`0` vidmem, `2` sys coh, `3` noncoh),
/// matching `kern_bus_gh100.c:2804-2825`.
#[inline]
pub const fn encode_hopper_bar1_block_virtual(inst_block_pa: u64, target: u32) -> (u32, u32) {
    let low = ((inst_block_pa as u32) & 0xffff_f000)
        | ((target & 0x3) << 10)
        | BAR1_BLOCK_LOW_MODE_VIRTUAL;
    let high = (inst_block_pa >> 32) as u32;
    (low, high)
}

/// Resolves `(bar0_window_reg, bar0_window_value)` for a 64 KiB-aligned PRAMIN VIDMEM window.
/// Uses `NV_XAL_EP_BAR0_WINDOW` (`0x0010_FD40`, vidmem-only, no `TARGET`) on Hopper (22-bit base)
/// and Blackwell (23-bit base), and `NV_PBUS_BAR0_WINDOW` (`0x0000_1700`, 24-bit base) on Ampere/Ada.
pub const fn encode_pramin_bar0_window(
    family: Option<ArchFamily>,
    vid_offset: u64,
) -> Option<(u32, u32)> {
    let base = vid_offset >> 16;
    match family {
        Some(ArchFamily::Hopper) => {
            if base <= 0x003f_ffff {
                Some((NV_XAL_EP_BAR0_WINDOW, base as u32))
            } else {
                None
            }
        }
        Some(ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin) => {
            if base <= 0x007f_ffff {
                Some((NV_XAL_EP_BAR0_WINDOW, base as u32))
            } else {
                None
            }
        }
        _ => {
            if base <= 0x00ff_ffff {
                Some((NV_PBUS_BAR0_WINDOW, base as u32))
            } else {
                None
            }
        }
    }
}

/// Reads the current BAR1 block register(s) (`0x00B8_0F60`/`64` on Hopper/Blackwell,
/// `0x00B8_0F40` on Turing/Ampere/Ada). Returns `None` if any required register read fails
/// or returns `0xffff_ffff`; a valid zero physical-mode mapping returns `Some((0, 0))`.
pub fn bar1_block_read<H: RegisterIo>(host: &mut H, split_reg: bool) -> Option<(u32, u32)> {
    if split_reg {
        let lo = host.read32(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR).ok()?;
        let hi = host.read32(NV_VF_PRIV_FUNC_BAR1_BLOCK_HIGH_ADDR).ok()?;
        if lo == 0xffff_ffff || hi == 0xffff_ffff {
            return None;
        }
        Some((lo, hi))
    } else {
        let lo = host.read32(NV_VF_PRIV_BAR1_BLOCK).ok()?;
        if lo == 0xffff_ffff {
            return None;
        }
        Some((lo, 0))
    }
}

/// Writes BAR1 block register(s) in strict hardware order and polls for bind completion.
/// On Hopper/Blackwell (`split_reg = true`), writes `LOW_ADDR` (`0x00B8_0F60`) FIRST,
/// `HIGH_ADDR` (`0x00B8_0F64`) SECOND to trigger the bind, and polls `LOW_ADDR` bits `0..1`
/// (`BAR1_PENDING == 0 && BAR1_OUTSTANDING == 0`).
pub fn bar1_block_write_and_poll<H: RegisterIo>(
    host: &mut H,
    split_reg: bool,
    low: u32,
    high: u32,
    max_polls: u32,
) -> bool {
    if split_reg {
        if host
            .write32(
                NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR,
                low & !BAR1_BLOCK_LOW_BUSY_MASK,
            )
            .is_err()
        {
            return false;
        }
        if host
            .write32(NV_VF_PRIV_FUNC_BAR1_BLOCK_HIGH_ADDR, high)
            .is_err()
        {
            return false;
        }
        let mut sp = 0u32;
        while sp < max_polls {
            let Ok(val) = host.read32(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR) else {
                return false;
            };
            if (val & BAR1_BLOCK_LOW_BUSY_MASK) == 0 {
                return true;
            }
            sp += 1;
        }
        false
    } else {
        if host.write32(NV_VF_PRIV_BAR1_BLOCK, low).is_err() {
            return false;
        }
        let mut sp = 0u32;
        while sp < max_polls {
            let Ok(val) = host.read32(NV_VF_PRIV_BIND_STATUS) else {
                return false;
            };
            if (val & 0x3) == 0 {
                return true;
            }
            sp += 1;
        }
        false
    }
}

/// Switches BAR1 to 1:1 physical VIDMEM mode and verifies hardware readback.
/// Returns `(accepted, low_after, high_after)`.
pub fn bar1_block_bind_physical<H: RegisterIo>(host: &mut H, split_reg: bool) -> (bool, u32, u32) {
    if split_reg {
        let (phys_lo, phys_hi) = encode_hopper_bar1_block_physical();
        let settled = bar1_block_write_and_poll(host, true, phys_lo, phys_hi, 10_000);
        let lo_after = host
            .read32(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR)
            .unwrap_or(0xffff_ffff);
        let hi_after = host
            .read32(NV_VF_PRIV_FUNC_BAR1_BLOCK_HIGH_ADDR)
            .unwrap_or(0xffff_ffff);
        let ok = settled && lo_after == 0 && hi_after == 0;
        (ok, lo_after, hi_after)
    } else {
        let settled = bar1_block_write_and_poll(host, false, 0, 0, 10_000);
        let after = host.read32(NV_VF_PRIV_BAR1_BLOCK).unwrap_or(0xffff_ffff);
        (settled && after == 0, after, 0)
    }
}

/// Restores saved BAR1 block register(s) in strict order and waits for bind completion.
/// Snapshot validity is carried by `saved` so a valid zero physical-mode mapping is restored;
/// `None` is a no-op.
pub fn bar1_block_restore<H: RegisterIo>(
    host: &mut H,
    split_reg: bool,
    saved: Option<(u32, u32)>,
) {
    let Some((saved_low, saved_high)) = saved else {
        return;
    };
    if split_reg {
        if saved_low == 0xffff_ffff || saved_high == 0xffff_ffff {
            return;
        }
        let clean_low = saved_low & !BAR1_BLOCK_LOW_BUSY_MASK;
        let _ = bar1_block_write_and_poll(host, true, clean_low, saved_high, 10_000);
    } else {
        if saved_low == 0xffff_ffff {
            return;
        }
        let _ = bar1_block_write_and_poll(host, false, saved_low, 0, 10_000);
    }
}

/// Writes an aligned 64-bit value to VIDMEM through the architecture PRAMIN BAR0 window
/// (`0x0010_FD40` on Hopper/Blackwell, `0x0000_1700` on Ampere/Ada), verifies window
/// programming and payload readback, and requires verified restoration of the original window.
pub fn pramin_write_u64_verified<H: RegisterIo>(
    host: &mut H,
    family: Option<ArchFamily>,
    vid_offset: u64,
    val: u64,
) -> bool {
    if vid_offset == 0 || (vid_offset & 7) != 0 {
        return false;
    }
    let Some((win_reg, win_val)) = encode_pramin_bar0_window(family, vid_offset) else {
        return false;
    };
    let win_mask = match family {
        Some(ArchFamily::Hopper) => 0x003f_ffffu32,
        Some(ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin) => 0x007f_ffffu32,
        _ => 0x03ff_ffffu32,
    };
    let in_win = (vid_offset & 0xffff) as u32;
    if in_win > 0xfff8 {
        return false;
    }
    let pramin_off = NV_PRAMIN_BASE + in_win;
    let orig_win = host.read32(win_reg).ok();
    let window_ok = orig_win.is_some()
        && host.write32(win_reg, win_val).is_ok()
        && matches!(host.read32(win_reg), Ok(v) if (v & win_mask) == win_val);
    let write_ok = window_ok
        && host.write32(pramin_off, val as u32).is_ok()
        && host.write32(pramin_off + 4, (val >> 32) as u32).is_ok();
    let readback_ok = if write_ok {
        match (host.read32(pramin_off), host.read32(pramin_off + 4)) {
            (Ok(lo), Ok(hi)) => ((u64::from(hi) << 32) | u64::from(lo)) == val,
            _ => false,
        }
    } else {
        false
    };
    let restore_ok = if let Some(orig) = orig_win {
        host.write32(win_reg, orig).is_ok()
            && matches!(host.read32(win_reg), Ok(v) if (v & win_mask) == (orig & win_mask))
    } else {
        false
    };
    readback_ok && restore_ok
}

/// Default per-memop wall-clock timeout (50 ms) for L2 sysmem evict and sysmembar polls.
pub const L2_SYSMEM_EVICT_TIMEOUT_NS: u64 = 50_000_000;

/// Outcome of a hardware sysmembar or L2 cache flush/invalidate poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvictStatus {
    /// Operation completed cleanly.
    Ok,
    /// Skipped because the `l2_sysmem_evict` module parameter is disabled.
    Disabled,
    /// Iteration cap or wall-clock timeout expired before the hardware reported idle. On an
    /// `NV_XAL_EP` `_COMPLETED` register `last_val` can be `0xbad*`: a `BUSY` token that
    /// `NV_PMC_BOOT_42` confirmed, or a persistent PRI fault that decodes to a pending token
    /// ([`xal_ep_uflush_one_timed`]).
    Timeout { reg: u32, last_val: u32 },
    /// Register access failed or returned all-ones or `0xbad0_0000..=0xbadf_ffff` (bus or PRI
    /// fault, [`is_bad_bar0_val`]). On an `NV_XAL_EP` `_COMPLETED` register a `0xbad*` value
    /// near the start token that `NV_PMC_BOOT_42` confirms is a `BUSY` token instead.
    HardwareFault { reg: u32, last_val: u32 },
}

impl EvictStatus {
    #[inline]
    pub const fn is_failure(self) -> bool {
        matches!(self, Self::Timeout { .. } | Self::HardwareFault { .. })
    }

    #[inline]
    pub const fn code(self) -> u32 {
        match self {
            Self::Ok => 0,
            Self::Disabled => 1,
            Self::Timeout { .. } => 2,
            Self::HardwareFault { .. } => 3,
        }
    }
}

/// Returns `true` for bus-lost (`0xffff_ffff`) or PRI error (`0xbad0_0000..=0xbadf_ffff`,
/// matching stock `API_GPU_IN_RESET_SANITY_CHECK` / `g_gpu_nvoc.h:5839-5840`) BAR0 readbacks.
#[inline]
pub const fn is_bad_bar0_val(val: u32) -> bool {
    val == u32::MAX || (val & 0xfff0_0000) == 0xbad0_0000
}

/// `NV_PMC_BOOT_42` (`0x0000_0a00`): static chip ID, reread to tell a legal `0xbad*` value of a
/// full-range register from a PRI fault.
const NV_PMC_BOOT_42: u32 = 0x0000_0a00;

/// Verdict on a successful BAR0 read of a register whose legal values cover the whole 32-bit
/// space (a free-running timer, a token or sequence counter, a ring pointer, a semaphore
/// payload), where [`is_bad_bar0_val`] alone would call a legal value a fault. Same rule as the
/// GB202 doorbell `TIME_0` check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepReadVerdict {
    /// Not a fault signature: use the value, with no extra BAR0 read.
    Live,
    /// `0xffff_ffff` (bus lost): refuse at once, with no extra BAR0 read.
    Dead,
    /// `0xbad0_0000..=0xbadf_ffff`: a legal value or a PRI fault. Use it only once
    /// [`boot42_still_matches`] confirms the chip still answers with its probed ID.
    VerifyBoot42,
}

/// Classifies a successful BAR0 read `val` of a full-range register.
#[inline]
pub const fn classify_sweep_read(val: u32) -> SweepReadVerdict {
    if val == u32::MAX {
        SweepReadVerdict::Dead
    } else if is_bad_bar0_val(val) {
        SweepReadVerdict::VerifyBoot42
    } else {
        SweepReadVerdict::Live
    }
}

/// `true` only when a reread `NV_PMC_BOOT_42` value `boot42` is good and equals the session's
/// probed `expected_boot42` (`0`: never probed, confirms nothing).
#[inline]
pub const fn boot42_confirms_live(boot42: u32, expected_boot42: u32) -> bool {
    expected_boot42 != 0 && !is_bad_bar0_val(boot42) && boot42 == expected_boot42
}

/// Confirms a [`SweepReadVerdict::VerifyBoot42`] value by rereading `NV_PMC_BOOT_42` through
/// `host`. A failed read confirms nothing; with `expected_boot42 == 0` nothing is read.
pub fn boot42_still_matches<H: RegisterIo>(host: &mut H, expected_boot42: u32) -> bool {
    expected_boot42 != 0
        && host
            .read32(NV_PMC_BOOT_42)
            .is_ok_and(|boot42| boot42_confirms_live(boot42, expected_boot42))
}

/// Extreme runaway safety ceiling when wall-clock polling is active (`timeout_ns != 0`).
/// At typical PCIe MMIO read latency (~0.5-1 us), 4M reads exceed 2 seconds so the 50 ms
/// wall-clock deadline is always authoritative on live hardware while stuck mock clocks still
/// terminate cleanly.
const UFLUSH_TIMED_SAFETY_MAX_POLLS: u32 = 4_000_000;
/// Iteration ceiling when no wall-clock timeout is supplied (`timeout_ns == 0`).
const UFLUSH_UNTIMED_MAX_POLLS: u32 = 10_000;

/// `TOKEN` (bits 30:0) of the `NV_XAL_EP` memop trigger and `_COMPLETED` registers. A
/// `_COMPLETED` register adds `STATUS` (bit 31, `BUSY` = 1), so a `BUSY` readback can be any
/// value in `0x8000_0000..=0xffff_ffff`, `0xbad*` and all-ones included (`pri_nv_xal_ep.h`).
const XAL_EP_TOKEN_MASK: u32 = 0x7fff_ffff;
/// How far a legal `_COMPLETED` token can run past the start token while that memop is polled:
/// memops triggered after it (GSP-RM's own sysmembars) that completed meanwhile. 65,536 is
/// over 1.3 million memops per second for the whole 50 ms deadline.
const XAL_EP_TOKEN_AHEAD_MAX: u32 = 0x1_0000;

/// Whether `_COMPLETED` readback `done` of the memop started at `start_tok` may be used.
/// All-ones is refused as bus loss. A `0xbad*` value is a legal `BUSY` token only if that token
/// is near the start token (at most `NV_XAL_EP_MEMOP_MAX_OUTSTANDING` behind it, or
/// `XAL_EP_TOKEN_AHEAD_MAX` past it) and `NV_PMC_BOOT_42` still reads `expected_boot42`. Any
/// other `0xbad*` value is a PRI fault, with no extra read.
///
/// Two known edge cases are accepted by design:
/// - All-ones is also the legal `BUSY` value with token `0x7fff_ffff`, as when the memop that
///   starts at token 0 after a counter wrap is still `BUSY` at a poll. It is refused all the
///   same, as the doorbell `TIME_0` rule refuses it, so that memop fails: about once per
///   2^31 memops on one counter at most. The fault outlives the token: on
///   `flush_gpu_l2_sysmem` it latches `l2_evict_degraded`, so every later evict of the
///   session is skipped and its pages are quarantined until the next session install.
/// - `NV_PMC_BOOT_42` is a PMC register: a match shows that the chip answers, not that
///   `NV_XAL_EP` does. A localized PRI fault on `_COMPLETED` whose value decodes to a token 1
///   to `XAL_EP_TOKEN_AHEAD_MAX` past the start token is read as complete; one that decodes
///   to a pending token only runs the memop to its deadline (`Timeout`).
fn xal_ep_completed_is_live<H: RegisterIo>(
    host: &mut H,
    start_tok: u32,
    done: u32,
    expected_boot42: u32,
) -> bool {
    match classify_sweep_read(done) {
        SweepReadVerdict::Live => true,
        SweepReadVerdict::Dead => false,
        SweepReadVerdict::VerifyBoot42 => {
            let ahead = (done & XAL_EP_TOKEN_MASK).wrapping_sub(start_tok) & XAL_EP_TOKEN_MASK;
            (ahead <= XAL_EP_TOKEN_AHEAD_MAX
                || ahead > XAL_EP_TOKEN_MASK - NV_XAL_EP_MEMOP_MAX_OUTSTANDING)
                && boot42_still_matches(host, expected_boot42)
        }
    }
}

/// One Hopper/Blackwell `NV_XAL_EP` memory operation as `kmemsysDoCacheOp_GH100` and
/// `kbusSendSysmembarSingle_GH100` run it: reading `trigger_reg` starts it and returns its
/// token, then `completed_reg` is polled until its `STATUS` is idle or its token is no longer
/// within `NV_XAL_EP_MEMOP_MAX_OUTSTANDING` below the start token, for at most `timeout_ns`
/// (`0`: a poll count ceiling only). A failed access, a bad trigger readback
/// ([`is_bad_bar0_val`]) or a `_COMPLETED` readback that `xal_ep_completed_is_live` rejects is
/// a `HardwareFault`. `expected_boot42` is the session's probed `NV_PMC_BOOT_42` (`0` when
/// unknown: every `0xbad*` `_COMPLETED` readback is then a fault).
pub fn xal_ep_uflush_one_timed<H: RegisterIo, F: FnMut() -> u64>(
    host: &mut H,
    expected_boot42: u32,
    trigger_reg: u32,
    completed_reg: u32,
    timeout_ns: u64,
    now_ns: &mut F,
) -> EvictStatus {
    const STATUS_BUSY_BIT: u32 = 1 << 31;
    let start_ns = now_ns();
    let Ok(start_raw) = host.read32(trigger_reg) else {
        return EvictStatus::HardwareFault {
            reg: trigger_reg,
            last_val: u32::MAX,
        };
    };
    if is_bad_bar0_val(start_raw) {
        return EvictStatus::HardwareFault {
            reg: trigger_reg,
            last_val: start_raw,
        };
    }
    let start_tok = start_raw & XAL_EP_TOKEN_MASK;
    let is_complete = |done: u32| -> bool {
        (done & STATUS_BUSY_BIT) == 0
            || (start_tok.wrapping_sub(done & XAL_EP_TOKEN_MASK) & XAL_EP_TOKEN_MASK)
                > NV_XAL_EP_MEMOP_MAX_OUTSTANDING
    };
    let max_polls = if timeout_ns != 0 {
        UFLUSH_TIMED_SAFETY_MAX_POLLS
    } else {
        UFLUSH_UNTIMED_MAX_POLLS
    };
    let mut sp = 0u32;
    while sp < max_polls {
        let Ok(done) = host.read32(completed_reg) else {
            return EvictStatus::HardwareFault {
                reg: completed_reg,
                last_val: u32::MAX,
            };
        };
        if !xal_ep_completed_is_live(host, start_tok, done, expected_boot42) {
            return EvictStatus::HardwareFault {
                reg: completed_reg,
                last_val: done,
            };
        }
        if is_complete(done) {
            return EvictStatus::Ok;
        }
        if timeout_ns != 0 && now_ns().saturating_sub(start_ns) >= timeout_ns {
            break;
        }
        sp += 1;
    }
    // Final post-expiry re-read on BOTH deadline and iteration-ceiling exits (L2).
    let Ok(final_done) = host.read32(completed_reg) else {
        return EvictStatus::HardwareFault {
            reg: completed_reg,
            last_val: u32::MAX,
        };
    };
    if !xal_ep_completed_is_live(host, start_tok, final_done, expected_boot42) {
        return EvictStatus::HardwareFault {
            reg: completed_reg,
            last_val: final_done,
        };
    }
    if is_complete(final_done) {
        return EvictStatus::Ok;
    }
    EvictStatus::Timeout {
        reg: completed_reg,
        last_val: final_done,
    }
}

fn legacy_uflush_one_timed<H: RegisterIo, F: FnMut() -> u64>(
    host: &mut H,
    reg: u32,
    timeout_ns: u64,
    now_ns: &mut F,
) -> EvictStatus {
    let start_ns = now_ns();
    if host.write32(reg, 1).is_err() {
        return EvictStatus::HardwareFault {
            reg,
            last_val: u32::MAX,
        };
    }
    let max_polls = if timeout_ns != 0 {
        UFLUSH_TIMED_SAFETY_MAX_POLLS
    } else {
        UFLUSH_UNTIMED_MAX_POLLS
    };
    let mut sp = 0u32;
    while sp < max_polls {
        let Ok(val) = host.read32(reg) else {
            return EvictStatus::HardwareFault {
                reg,
                last_val: u32::MAX,
            };
        };
        if is_bad_bar0_val(val) {
            return EvictStatus::HardwareFault { reg, last_val: val };
        }
        if (val & 3) == 0 {
            return EvictStatus::Ok;
        }
        if timeout_ns != 0 && now_ns().saturating_sub(start_ns) >= timeout_ns {
            break;
        }
        sp += 1;
    }
    // Final post-expiry re-read on BOTH deadline and iteration-ceiling exits (L2).
    let Ok(final_val) = host.read32(reg) else {
        return EvictStatus::HardwareFault {
            reg,
            last_val: u32::MAX,
        };
    };
    if is_bad_bar0_val(final_val) {
        return EvictStatus::HardwareFault {
            reg,
            last_val: final_val,
        };
    }
    if (final_val & 3) == 0 {
        return EvictStatus::Ok;
    }
    EvictStatus::Timeout {
        reg,
        last_val: final_val,
    }
}

/// Flushes L2 dirty lines and FB writes after PRAMIN writes (`NV_XAL_EP_UFLUSH_*` token protocol
/// on Hopper/Blackwell; `NV_UFLUSH_*` `0x0007_0010`/`0x0007_0000` on Ampere/Ada).
/// Stops at and returns the first failed stage.
/// `expected_boot42`: the probed `NV_PMC_BOOT_42` ([`xal_ep_uflush_one_timed`]).
pub fn uflush_l2_and_fb<H: RegisterIo>(
    host: &mut H,
    expected_boot42: u32,
    split_reg: bool,
) -> EvictStatus {
    let mut no_clock = || 0u64;
    if split_reg {
        let st = xal_ep_uflush_one_timed(
            host,
            expected_boot42,
            NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY,
            NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY_COMPLETED,
            0,
            &mut no_clock,
        );
        if st != EvictStatus::Ok {
            return st;
        }
        xal_ep_uflush_one_timed(
            host,
            expected_boot42,
            NV_XAL_EP_UFLUSH_FB_FLUSH,
            NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED,
            0,
            &mut no_clock,
        )
    } else {
        let st = legacy_uflush_one_timed(host, NV_UFLUSH_L2_FLUSH_DIRTY, 0, &mut no_clock);
        if st != EvictStatus::Ok {
            return st;
        }
        legacy_uflush_one_timed(host, NV_UFLUSH_FB_FLUSH, 0, &mut no_clock)
    }
}

/// Flushes L2 dirty lines and invalidates clean L2 sysmem lines before cached system memory is
/// returned to the OS (`kmemsysCacheOp_GH100` in `kern_mem_sys_gh100.c:257-292`,
/// `kbusSendSysmembarSingle_GH100` in `kern_bus_gh100.c:2937-2958`,
/// `kmemsysCacheOp_GM200` in `kern_mem_sys_gm200.c:74-115`, and `kern_mem_sys_tu102.c:46-56`).
///
/// On Hopper/Blackwell, issues `NV_XAL_EP_UFLUSH_FB_FLUSH` (`0x10f800/04`) sysmembar first.
/// On Turing/Ampere/Ada, callers send `NV2080_CTRL_CMD_INTERNAL_BUS_FLUSH_WITH_SYSMEMBAR`
/// (`0x2080_0a70`) to GSP-RM before calling this function. On pre-Turing GPUs, issues
/// `NV_UFLUSH_FB_FLUSH` before the L2 ops. `expected_boot42` (the probed `NV_PMC_BOOT_42`)
/// is used on Hopper/Blackwell only ([`xal_ep_uflush_one_timed`]).
pub fn uflush_l2_sysmem_evict_timed<H: RegisterIo, F: FnMut() -> u64>(
    host: &mut H,
    expected_boot42: u32,
    is_hopper_plus: bool,
    is_turing_plus: bool,
    timeout_ns: u64,
    now_ns: &mut F,
) -> EvictStatus {
    if is_hopper_plus {
        let st = xal_ep_uflush_one_timed(
            host,
            expected_boot42,
            NV_XAL_EP_UFLUSH_FB_FLUSH,
            NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED,
            timeout_ns,
            now_ns,
        );
        if st != EvictStatus::Ok {
            return st;
        }
        let st = xal_ep_uflush_one_timed(
            host,
            expected_boot42,
            NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY,
            NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY_COMPLETED,
            timeout_ns,
            now_ns,
        );
        if st != EvictStatus::Ok {
            return st;
        }
        xal_ep_uflush_one_timed(
            host,
            expected_boot42,
            NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE,
            NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE_COMPLETED,
            timeout_ns,
            now_ns,
        )
    } else if is_turing_plus {
        let st = legacy_uflush_one_timed(host, NV_UFLUSH_L2_FLUSH_DIRTY, timeout_ns, now_ns);
        if st != EvictStatus::Ok {
            return st;
        }
        legacy_uflush_one_timed(
            host,
            NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE,
            timeout_ns,
            now_ns,
        )
    } else {
        let st = legacy_uflush_one_timed(host, NV_UFLUSH_FB_FLUSH, timeout_ns, now_ns);
        if st != EvictStatus::Ok {
            return st;
        }
        let st = legacy_uflush_one_timed(host, NV_UFLUSH_L2_FLUSH_DIRTY, timeout_ns, now_ns);
        if st != EvictStatus::Ok {
            return st;
        }
        legacy_uflush_one_timed(host, NV_UFLUSH_L2_SYSMEM_INVALIDATE, timeout_ns, now_ns)
    }
}

/// Convenience wrapper for [`uflush_l2_sysmem_evict_timed`] without wall-clock timeout.
pub fn uflush_l2_sysmem_evict<H: RegisterIo>(
    host: &mut H,
    expected_boot42: u32,
    is_hopper_plus: bool,
    is_turing_plus: bool,
) -> EvictStatus {
    let mut no_clock = || 0u64;
    uflush_l2_sysmem_evict_timed(
        host,
        expected_boot42,
        is_hopper_plus,
        is_turing_plus,
        0,
        &mut no_clock,
    )
}

/// Resolves the static HAL profile for any discrete `(boot42_arch, boot42_impl)` pair
/// supported by NVIDIA 580.178.04.
pub fn profile_for(boot42_arch: u32, boot42_impl: u32) -> Option<ChipProfile> {
    let family = ArchFamily::from_boot42_arch(boot42_arch)?;
    let (compute_class, three_d_class, channel_class, copy_engine_class) =
        match (family, boot42_impl) {
            (ArchFamily::Maxwell1, _) => (0xb0c0, 0xb097, 0xb06f, 0xb0b5),
            (ArchFamily::Maxwell2, _) => (0xb1c0, 0xb197, 0xb06f, 0xb0b5),
            (ArchFamily::Pascal, 0) => (0xc0c0, 0xc097, 0xc06f, 0xc0b5),
            (ArchFamily::Pascal, _) => (0xc1c0, 0xc197, 0xc06f, 0xc1b5),
            (ArchFamily::Volta, _) => (0xc3c0, 0xc397, 0xc36f, 0xc3b5),
            (ArchFamily::Turing, _) => (0xc5c0, 0xc597, 0xc46f, 0xc5b5),
            (ArchFamily::Ampere, 0) => (0xc6c0, 0xc697, 0xc56f, 0xc6b5),
            (ArchFamily::Ampere, _) => (0xc7c0, 0xc797, 0xc56f, 0xc6b5),
            (ArchFamily::Ada, _) => (0xc9c0, 0xc997, 0xc56f, 0xc7b5),
            (ArchFamily::Hopper, _) => (0xcbc0, 0xcb97, 0xc86f, 0xc8b5),
            (ArchFamily::Blackwell1, _) => (0xcdc0, 0xcd97, 0xc96f, 0xc9b5),
            (ArchFamily::Blackwell2, _) => (0xcec0, 0xce97, 0xca6f, 0xcab5),
            (ArchFamily::Rubin, _) => (0xcfc0, 0xcf97, 0xcb6f, 0xcbb5),
        };
    let usermode_class = match family {
        ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal => None,
        ArchFamily::Volta => Some(0xc361),
        ArchFamily::Turing => Some(0xc461),
        ArchFamily::Ampere | ArchFamily::Ada => Some(0xc561),
        ArchFamily::Hopper | ArchFamily::Blackwell1 => Some(0xc661),
        ArchFamily::Blackwell2 | ArchFamily::Rubin => Some(0xc761),
    };
    let boot42 = ((boot42_arch & 0x3f) << 24) | ((boot42_impl & 0xf) << 20);
    let cap = hardware::firmware_capability(boot42, false, false);
    let gsp_firmware = if !cap.supported {
        None
    } else if family == ArchFamily::Turing || (family == ArchFamily::Ampere && boot42_impl == 0) {
        Some("gsp_tu10x.bin")
    } else {
        Some("gsp_ga10x.bin")
    };
    Some(ChipProfile {
        family,
        boot42_arch: boot42_arch as u8,
        boot42_impl: boot42_impl as u8,
        mmu_format: family.mmu_format(),
        compute_class,
        three_d_class,
        channel_class,
        copy_engine_class,
        usermode_class,
        gsp_firmware,
        gsp_supported: cap.supported,
        gsp_default: cap.default_enabled,
    })
}

/// Shared Tegra SoC identifiers supported in NVIDIA 580.178.04 (`hardware::soc_key`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TegraSocId {
    /// Tegra194 (Xavier, GV11B Volta iGPU, `soc_key = 0x194`).
    T194,
    /// Tegra234 (Orin, GA10B Ampere iGPU, `soc_key = 0x234`, alias `0x23a -> 0x234`).
    T234,
    /// Tegra264 (Thor, GB20B Blackwell2 iGPU, `soc_key = 0x264`).
    T264,
}

impl TegraSocId {
    /// Canonical `soc_key` value (`(hidrev_chip_id << 4) | minor_nib`) from `hardware::soc_key`.
    pub const fn soc_key(self) -> u32 {
        match self {
            Self::T194 => 0x194,
            Self::T234 => 0x234,
            Self::T264 => 0x264,
        }
    }

    /// Resolves a `TegraSocId` from a raw `PMC_BOOT_0` / HIDREV register using `hardware::soc_key`.
    pub fn from_boot0(boot0: u32) -> Option<Self> {
        Self::from_soc_key(hardware::soc_key(boot0))
    }

    /// Resolves a `TegraSocId` from an already-decoded `soc_key`.
    pub const fn from_soc_key(key: u32) -> Option<Self> {
        match key {
            0x194 => Some(Self::T194),
            0x234 => Some(Self::T234),
            0x264 => Some(Self::T264),
            _ => None,
        }
    }
}

/// Shared Tegra SoC architecture/boot-ID/MMU/display/GSP descriptor in NVIDIA 580.178.04.
///
/// Reflects `_nv031458rm` (`hardware::firmware_capability` with `soc_display`),
/// `hardware::soc_key` (`0x23a -> 0x234` Orin remap), `abi/mmu/blackwell_mmu.c`
/// integrated sysmem-only MMU mode, and `rm_init_tegra_dynamic_power_management`
/// railgating support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TegraSocProfile {
    pub soc_id: TegraSocId,
    pub name: &'static str,
    pub soc_key: u32,
    pub hidrev_chip_id: u8,
    pub gpu_family: ArchFamily,
    pub boot42_arch: u8,
    pub boot42_impl: u8,
    pub mmu_format: MmuFormat,
    /// Integrated Tegra iGPUs have no dedicated vidmem and use sysmem apertures only.
    pub integrated_sysmem_only: bool,
    /// SoC display engine (nvdisplay / DCE) present alongside the iGPU.
    pub has_soc_display: bool,
    /// Tegra PCI/platform iGPU railgating support (`rm_init_tegra_dynamic_power_management`).
    pub supports_railgating: bool,
    pub compute_class: u16,
    pub three_d_class: u16,
    pub channel_class: u16,
    pub copy_engine_class: u16,
    pub usermode_class: u16,
    /// GSP-RM capability from `_nv031458rm(boot42, soc_display=true, vgpu_host=false)`.
    pub gsp_supported: bool,
    /// GSP-RM default enablement from `_nv031458rm` (always `false` when `soc_display=true`
    /// and explicitly disabled for GB20B `arch=0x1b, impl=0xb`).
    pub gsp_default: bool,
}

/// Static table of shared Tegra SoC descriptors (`T194` Xavier, `T234` Orin, `T264` Thor).
pub const TEGRA_SOC_PROFILES: [TegraSocProfile; 3] = [
    TegraSocProfile {
        soc_id: TegraSocId::T194,
        name: "Tegra194 (Xavier / GV11B)",
        soc_key: 0x194,
        hidrev_chip_id: 0x19,
        gpu_family: ArchFamily::Volta,
        boot42_arch: 0x14,
        boot42_impl: 0xb,
        mmu_format: MmuFormat::Ver2,
        integrated_sysmem_only: true,
        has_soc_display: true,
        supports_railgating: true,
        compute_class: 0xc3c0,
        three_d_class: 0xc397,
        channel_class: 0xc36f,
        copy_engine_class: 0xc3b5,
        usermode_class: 0xc361,
        gsp_supported: true,
        gsp_default: false,
    },
    TegraSocProfile {
        soc_id: TegraSocId::T234,
        name: "Tegra234 (Orin / GA10B)",
        soc_key: 0x234,
        hidrev_chip_id: 0x23,
        gpu_family: ArchFamily::Ampere,
        boot42_arch: 0x17,
        boot42_impl: 0xb,
        mmu_format: MmuFormat::Ver2,
        integrated_sysmem_only: true,
        has_soc_display: true,
        supports_railgating: true,
        compute_class: 0xc7c0,
        three_d_class: 0xc797,
        channel_class: 0xc56f,
        copy_engine_class: 0xc6b5,
        usermode_class: 0xc661,
        gsp_supported: true,
        gsp_default: false,
    },
    TegraSocProfile {
        soc_id: TegraSocId::T264,
        name: "Tegra264 (Thor / GB20B)",
        soc_key: 0x264,
        hidrev_chip_id: 0x26,
        gpu_family: ArchFamily::Blackwell2,
        boot42_arch: 0x1b,
        boot42_impl: 0xb,
        mmu_format: MmuFormat::Ver3,
        integrated_sysmem_only: true,
        has_soc_display: true,
        supports_railgating: true,
        compute_class: 0xcec0,
        three_d_class: 0xce97,
        channel_class: 0xca6f,
        copy_engine_class: 0xcab5,
        usermode_class: 0xc761,
        gsp_supported: true,
        gsp_default: false,
    },
];

/// Looks up the shared Tegra SoC descriptor for a [`TegraSocId`].
pub const fn tegra_soc_profile(soc_id: TegraSocId) -> &'static TegraSocProfile {
    match soc_id {
        TegraSocId::T194 => &TEGRA_SOC_PROFILES[0],
        TegraSocId::T234 => &TEGRA_SOC_PROFILES[1],
        TegraSocId::T264 => &TEGRA_SOC_PROFILES[2],
    }
}

/// Resolves a shared Tegra SoC descriptor directly from a raw `PMC_BOOT_0` / HIDREV register.
pub fn tegra_soc_profile_for_boot0(boot0: u32) -> Option<&'static TegraSocProfile> {
    TegraSocId::from_boot0(boot0).map(tegra_soc_profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::gr_golden::method_class_kind;

    #[test]
    fn gv100_boot_decode_matches_nv030823rm() {
        let id = BootId::decode(0x1400_00a1, 0x1401_0000);
        assert_eq!(id.architecture, 0x140);
        assert_eq!(id.implementation, 0x0);
        assert_eq!(id.chip_id, 0x140);
        assert_eq!(id.major_rev, 0x1);
        assert_eq!(id.boot0_arch, 0x140);
        assert_eq!(id.boot0_major, 0xa);
        assert_eq!(id.boot0_minor, 0x1);
        assert_eq!(id.boot42_arch(), 0x14);
    }

    /// Only Volta has a `PMC_BOOT_42` can name, only Volta has a
    /// reviewed direct peer path; GA100 (Ampere) and GB202 (Blackwell2) do not.
    #[test]
    fn only_volta_has_a_reviewed_p2p_path() {
        let mut reviewed = 0;
        for arch in 0..0x40u32 {
            if let Some(family) = ArchFamily::from_boot42_arch(arch) {
                assert_eq!(family.has_reviewed_p2p_path(), arch == 0x14, "arch {arch:#x}");
                reviewed += usize::from(family.has_reviewed_p2p_path());
            }
        }
        assert_eq!(reviewed, 1);
        assert!(!ArchFamily::Ampere.has_reviewed_p2p_path());
        assert!(!ArchFamily::Blackwell2.has_reviewed_p2p_path());
    }

    #[test]
    fn every_discrete_580_chip_tuple_has_verified_profile_and_classes() {
        let mut discrete_count = 0usize;
        for chip in &hardware::CHIPS {
            if chip.architecture == 0 || chip.soc != 0 {
                continue;
            }
            discrete_count += 1;
            let prof = profile_for(chip.architecture, chip.implementation)
                .expect("every 580.178.04 discrete chip must have a profile");
            assert_eq!(u32::from(prof.boot42_arch), chip.architecture);
            assert_eq!(u32::from(prof.boot42_impl), chip.implementation);
            // Cross-check against `_nv041172rm` (3 = Compute, 0 = 3D),
            // `_nv000100rm` (GPFIFO channel), and `_nv039713rm` (DMA Copy Engine).
            assert_eq!(method_class_kind(prof.compute_class), 3);
            assert_eq!(method_class_kind(prof.three_d_class), 0);
            assert!(is_gpfifo_class(prof.channel_class));
            assert!(is_copy_engine_class(prof.copy_engine_class));
            // Cross-check GSP capability against `_nv031458rm`.
            let boot42 = (chip.architecture << 24) | (chip.implementation << 20);
            let cap = hardware::firmware_capability(boot42, false, false);
            assert_eq!(prof.gsp_supported, cap.supported);
            assert_eq!(prof.gsp_default, cap.default_enabled);
            assert_eq!(prof.gsp_firmware.is_some(), cap.supported);
        }
        assert_eq!(discrete_count, 43);
        assert_eq!(profile_for(0x14, 0x0).unwrap().usermode_class, Some(0xc361));
        assert_eq!(
            profile_for(0x16, 0x2).unwrap().gsp_firmware,
            Some("gsp_tu10x.bin")
        );
        assert_eq!(
            profile_for(0x17, 0x0).unwrap().gsp_firmware,
            Some("gsp_tu10x.bin")
        );
        assert_eq!(
            profile_for(0x17, 0x2).unwrap().gsp_firmware,
            Some("gsp_ga10x.bin")
        );
        assert_eq!(
            profile_for(0x18, 0x0).unwrap().gsp_firmware,
            Some("gsp_ga10x.bin")
        );
    }

    #[test]
    fn blackwell_gb20b_disables_gsp_default_per_nv031458rm() {
        let gb202 = profile_for(0x1b, 0x2).unwrap();
        assert!(gb202.gsp_supported && gb202.gsp_default);
        assert_eq!(gb202.mmu_format, MmuFormat::Ver3);

        let gb20b = profile_for(0x1b, 0xb).unwrap();
        assert!(gb20b.gsp_supported && !gb20b.gsp_default);
    }

    #[test]
    fn tegra_soc_descriptors_match_580_classes_and_gsp_policy() {
        for prof in &TEGRA_SOC_PROFILES {
            assert_eq!(method_class_kind(prof.compute_class), 3);
            assert_eq!(method_class_kind(prof.three_d_class), 0);
            assert!(is_gpfifo_class(prof.channel_class));
            assert!(is_copy_engine_class(prof.copy_engine_class));
            assert!(prof.integrated_sysmem_only);
            assert!(prof.has_soc_display);
            assert!(prof.supports_railgating);
            let boot42 = (u32::from(prof.boot42_arch) << 24) | (u32::from(prof.boot42_impl) << 20);
            let cap = hardware::firmware_capability(boot42, prof.has_soc_display, false);
            assert_eq!(prof.gsp_supported, cap.supported);
            assert_eq!(prof.gsp_default, cap.default_enabled);
        }
        // T194 (Xavier)
        let t194 = tegra_soc_profile_for_boot0(0x0000_1940).unwrap();
        assert_eq!(t194.soc_id, TegraSocId::T194);
        assert_eq!(t194.mmu_format, MmuFormat::Ver2);
        // T234 (Orin) direct and 0x23a -> 0x234 alias from hardware::soc_key
        let t234 = tegra_soc_profile_for_boot0(0x0000_2340).unwrap();
        assert_eq!(t234.soc_id, TegraSocId::T234);
        let t234_alias = tegra_soc_profile_for_boot0(0x0000_23a0).unwrap();
        assert_eq!(t234_alias.soc_id, TegraSocId::T234);
        // T264 (Thor)
        let t264 = tegra_soc_profile_for_boot0(0x0000_2640).unwrap();
        assert_eq!(t264.soc_id, TegraSocId::T264);
        assert_eq!(t264.mmu_format, MmuFormat::Ver3);
        assert!(!t264.gsp_default);
        assert!(tegra_soc_profile_for_boot0(0x0000_0000).is_none());
    }

    #[test]
    fn gb202_classes_and_arch_predicates_match_r580() {
        let gb202 = profile_for(0x1b, 0x2).unwrap();
        assert_eq!(gb202.family, ArchFamily::Blackwell2);
        assert_eq!(gb202.channel_class, 0xca6f);
        assert_eq!(gb202.compute_class, 0xcec0);
        assert_eq!(gb202.three_d_class, 0xce97);
        assert_eq!(gb202.copy_engine_class, 0xcab5);
        assert_eq!(gb202.usermode_class, Some(0xc761));
        assert!(is_gpfifo_class(0xca6f));
        assert!(is_copy_engine_class(0xcab5));
        assert!(is_compute_class(0xcec0));
        assert!(is_usermode_class(0xc761));
        assert!(is_gsp_gr_ctx_class(0xcec0));
        assert!(is_gsp_gr_ctx_class(0xce97));
        assert!(is_gsp_gr_ctx_class(0xcdc0));
        assert!(is_gsp_gr_ctx_class(0xcd97));
        assert!(is_gsp_gr_ctx_class(0xcbc0));
        assert!(is_gsp_gr_ctx_class(0xcb97));
        assert!(is_gsp_gr_ctx_class(0xc9c0));
        assert!(is_gsp_gr_ctx_class(0xc997));

        assert_eq!(
            golden_ctx_classes_for_boot0(0x1b20_00a1),
            (0xca6f, 0xce97, 0xcec0)
        );
        assert_eq!(
            golden_ctx_classes_for_boot0(0x1700_00a1),
            (0xc56f, 0xc697, 0xc6c0)
        );
        assert_eq!(
            golden_ctx_classes_for_boot0(0x1a00_00a1),
            (0xc96f, 0xcd97, 0xcdc0)
        );

        assert!(ArchFamily::Blackwell2.uses_per_runlist_chram());
        assert!(ArchFamily::Blackwell1.uses_per_runlist_chram());
        assert!(!ArchFamily::Hopper.uses_per_runlist_chram());
        assert!(!ArchFamily::Ampere.uses_per_runlist_chram());
        assert!(!ArchFamily::Ada.uses_per_runlist_chram());

        assert!(ArchFamily::Blackwell2.uses_gb202_doorbell_bit30());
        assert!(!ArchFamily::Blackwell1.uses_gb202_doorbell_bit30());
        assert!(!ArchFamily::Ampere.uses_gb202_doorbell_bit30());

        assert!(ArchFamily::Hopper.uses_split_bar1_and_xal_pramin());
        assert!(ArchFamily::Blackwell1.uses_split_bar1_and_xal_pramin());
        assert!(ArchFamily::Blackwell2.uses_split_bar1_and_xal_pramin());
        assert!(!ArchFamily::Ada.uses_split_bar1_and_xal_pramin());
        assert!(!ArchFamily::Ampere.uses_split_bar1_and_xal_pramin());
    }

    #[test]
    fn hopper_blackwell_split_bar1_write_order_poll_and_pramin_10fd40() {
        use nv_rs_abi::NvStatus;

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Op {
            Rd(u32),
            Wr(u32, u32),
        }

        struct MockBar0 {
            ops: [Op; 32],
            op_len: usize,
            low_reg: u32,
            high_reg: u32,
            busy_polls_left: u32,
            win_reg_val: u32,
            pramin_lo: u32,
            pramin_hi: u32,
            saw_legacy_xve_or_bar1: bool,
        }

        impl MockBar0 {
            fn push(&mut self, op: Op) {
                if self.op_len < self.ops.len() {
                    self.ops[self.op_len] = op;
                    self.op_len += 1;
                }
            }
            fn clear_ops(&mut self) {
                self.op_len = 0;
            }
        }

        impl RegisterIo for MockBar0 {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                self.push(Op::Rd(offset));
                if offset == 0x0008_8bc0
                    || offset == NV_VF_PRIV_BAR1_BLOCK
                    || offset == NV_VF_PRIV_BIND_STATUS
                    || offset == NV_PBUS_BAR0_WINDOW
                {
                    self.saw_legacy_xve_or_bar1 = true;
                }
                match offset {
                    NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR => {
                        if self.busy_polls_left > 0 {
                            self.busy_polls_left -= 1;
                            // First poll reports PENDING|OUTSTANDING (bits 0..1 = 0x3).
                            Ok(self.low_reg | BAR1_BLOCK_LOW_BUSY_MASK)
                        } else {
                            Ok(self.low_reg)
                        }
                    }
                    NV_VF_PRIV_FUNC_BAR1_BLOCK_HIGH_ADDR => Ok(self.high_reg),
                    NV_XAL_EP_BAR0_WINDOW => Ok(self.win_reg_val),
                    x if x == NV_PRAMIN_BASE + 0x120 => Ok(self.pramin_lo),
                    x if x == NV_PRAMIN_BASE + 0x124 => Ok(self.pramin_hi),
                    _ => Ok(0),
                }
            }

            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.push(Op::Wr(offset, value));
                if offset == 0x0008_8bc0
                    || offset == NV_VF_PRIV_BAR1_BLOCK
                    || offset == NV_VF_PRIV_BIND_STATUS
                    || offset == NV_PBUS_BAR0_WINDOW
                {
                    self.saw_legacy_xve_or_bar1 = true;
                }
                match offset {
                    NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR => self.low_reg = value,
                    NV_VF_PRIV_FUNC_BAR1_BLOCK_HIGH_ADDR => {
                        self.high_reg = value;
                        // Trigger bind busy for 2 polls on HIGH write.
                        self.busy_polls_left = 2;
                    }
                    NV_XAL_EP_BAR0_WINDOW => self.win_reg_val = value,
                    x if x == NV_PRAMIN_BASE + 0x120 => self.pramin_lo = value,
                    x if x == NV_PRAMIN_BASE + 0x124 => self.pramin_hi = value,
                    _ => {}
                }
                Ok(())
            }
        }

        // Virtual BAR1 encoding check against kern_bus_gh100.c:2804-2825 (52-bit PA).
        let (vlo, vhi) = encode_hopper_bar1_block_virtual(0x0000_0017_f012_3000, 0);
        assert_eq!(vlo, 0xf012_3200); // PTR[31:12] | TARGET_VID_MEM(0<<10) | MODE_VIRTUAL(1<<9)
        assert_eq!(vhi, 0x0000_0017); // PA[63:32]
        assert_eq!(encode_hopper_bar1_block_physical(), (0, 0));

        // 1. Save virtual block, bind physical (strict LOW then HIGH, poll bits 0..1), then restore.
        let mut mock = MockBar0 {
            ops: [Op::Rd(0); 32],
            op_len: 0,
            low_reg: vlo | 0x1, // include transient PENDING bit in saved read
            high_reg: vhi,
            busy_polls_left: 0,
            win_reg_val: 0x0001_0000,
            pramin_lo: 0,
            pramin_hi: 0,
            saw_legacy_xve_or_bar1: false,
        };
        let saved = bar1_block_read(&mut mock, true);
        assert_eq!(saved, Some((vlo | 0x1, vhi)));

        mock.clear_ops();
        let (accepted, lo_after, hi_after) = bar1_block_bind_physical(&mut mock, true);
        assert!(accepted);
        assert_eq!((lo_after, hi_after), (0, 0));
        // Strict write order: LOW_ADDR (0xB80F60) FIRST, HIGH_ADDR (0xB80F64) SECOND!
        assert_eq!(mock.ops[0], Op::Wr(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR, 0));
        assert_eq!(mock.ops[1], Op::Wr(NV_VF_PRIV_FUNC_BAR1_BLOCK_HIGH_ADDR, 0));
        // Next ops poll LOW_ADDR until busy bits 0..1 clear (2 busy + 1 idle = 3 polls).
        assert_eq!(mock.ops[2], Op::Rd(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR));
        assert_eq!(mock.ops[3], Op::Rd(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR));
        assert_eq!(mock.ops[4], Op::Rd(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR));

        // Restore must strip RO busy bits and write LOW then HIGH, then poll LOW_ADDR.
        mock.clear_ops();
        bar1_block_restore(&mut mock, true, saved);
        assert_eq!(mock.ops[0], Op::Wr(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR, vlo));
        assert_eq!(mock.ops[1], Op::Wr(NV_VF_PRIV_FUNC_BAR1_BLOCK_HIGH_ADDR, vhi));
        assert_eq!(mock.ops[2], Op::Rd(NV_VF_PRIV_FUNC_BAR1_BLOCK_LOW_ADDR));
        assert_eq!((mock.low_reg, mock.high_reg), (vlo, vhi));

        // 2. PRAMIN window on GB202 uses NV_XAL_EP_BAR0_WINDOW (0x0010_FD40), vidmem-only.
        assert_eq!(
            encode_pramin_bar0_window(Some(ArchFamily::Blackwell2), 0x17_f000_0120),
            Some((NV_XAL_EP_BAR0_WINDOW, 0x0017_f000))
        );
        // 23-bit base covers 96 GiB+ (up to 512 GiB) on GB202; GH100 is 22-bit (256 GiB).
        assert!(encode_pramin_bar0_window(Some(ArchFamily::Blackwell2), 0x7f_ffffu64 << 16).is_some());
        assert!(encode_pramin_bar0_window(Some(ArchFamily::Hopper), 0x40_0000u64 << 16).is_none());
        assert_eq!(
            encode_pramin_bar0_window(Some(ArchFamily::Ampere), 0x13_0000_0120),
            Some((NV_PBUS_BAR0_WINDOW, 0x0013_0000))
        );
        assert_eq!(
            encode_pramin_bar0_window(Some(ArchFamily::Ada), 0x05_0000_0120),
            Some((NV_PBUS_BAR0_WINDOW, 0x0005_0000))
        );

        let ok = pramin_write_u64_verified(
            &mut mock,
            Some(ArchFamily::Blackwell2),
            0x17_f000_0120,
            0xdead_beef_cafe_babe,
        );
        assert!(ok);
        assert_eq!(mock.pramin_lo, 0xcafe_babe);
        assert_eq!(mock.pramin_hi, 0xdead_beef);
        assert_eq!(mock.win_reg_val, 0x0001_0000); // original window restored
        assert!(!mock.saw_legacy_xve_or_bar1);
    }

    #[test]
    fn uflush_l2_sysmem_evict_matches_stock_registers_for_gb202_ga100_gv100() {
        const GB202_BOOT42: u32 = 0x1b2a_1000;
        // GA100 A1 probe value (boot42=0x170a1000).
        const GA100_BOOT42: u32 = 0x170a_1000;
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum IoOp {
            None,
            Rd(u32),
            Wr(u32, u32),
        }
        struct TraceIo {
            ops: [IoOp; 16],
            op_len: usize,
            rd_script: [u32; 16],
            rd_len: usize,
            rd_idx: usize,
        }
        impl TraceIo {
            fn with_reads(reads: &[u32]) -> Self {
                let mut rd_script = [0u32; 16];
                let mut i = 0usize;
                while i < reads.len() {
                    rd_script[i] = reads[i];
                    i += 1;
                }
                Self {
                    ops: [IoOp::None; 16],
                    op_len: 0,
                    rd_script,
                    rd_len: reads.len(),
                    rd_idx: 0,
                }
            }
            fn ops(&self) -> &[IoOp] {
                &self.ops[..self.op_len]
            }
        }
        impl RegisterIo for TraceIo {
            fn read32(&mut self, offset: u32) -> Result<u32, nv_rs_abi::NvStatus> {
                self.ops[self.op_len] = IoOp::Rd(offset);
                self.op_len += 1;
                let v = if self.rd_idx < self.rd_len {
                    let x = self.rd_script[self.rd_idx];
                    self.rd_idx += 1;
                    x
                } else {
                    0
                };
                Ok(v)
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), nv_rs_abi::NvStatus> {
                self.ops[self.op_len] = IoOp::Wr(offset, value);
                self.op_len += 1;
                Ok(())
            }
        }

        // GB202 (Hopper+): FB_FLUSH sysmembar -> L2_FLUSH_DIRTY -> PRIV_FUNC_L2_SYSMEM_INVALIDATE.
        let mut gb = TraceIo::with_reads(&[
            0x05,        // trigger FB_FLUSH -> token 0x05
            0x0000_0005, // completed: idle
            0x10,        // trigger L2_FLUSH_DIRTY -> token 0x10
            0x8000_000f, // completed: busy, token 0x0f (outstanding = 1)
            0x0000_0010, // completed: idle
            0x25,        // trigger L2_SYSMEM_INVALIDATE -> token 0x25
            0x8000_0024, // completed: busy, token 0x24
            0x8000_0026, // completed: busy, token 0x26 passed 0x25 (wrap > 140)
        ]);
        assert_eq!(
            uflush_l2_sysmem_evict(&mut gb, GB202_BOOT42, true, true),
            EvictStatus::Ok
        );
        assert_eq!(
            gb.ops(),
            &[
                IoOp::Rd(NV_XAL_EP_UFLUSH_FB_FLUSH),
                IoOp::Rd(NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED),
                IoOp::Rd(NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY),
                IoOp::Rd(NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY_COMPLETED),
                IoOp::Rd(NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY_COMPLETED),
                IoOp::Rd(NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE),
                IoOp::Rd(NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE_COMPLETED),
                IoOp::Rd(NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE_COMPLETED),
            ]
        );

        // 0xbadf PRI fault on trigger immediately aborts with HardwareFault without touching later ops.
        let mut badf = TraceIo::with_reads(&[0xbadf_0200]);
        assert_eq!(
            uflush_l2_sysmem_evict(&mut badf, GB202_BOOT42, true, true),
            EvictStatus::HardwareFault {
                reg: NV_XAL_EP_UFLUSH_FB_FLUSH,
                last_val: 0xbadf_0200,
            }
        );
        assert_eq!(badf.ops(), &[IoOp::Rd(NV_XAL_EP_UFLUSH_FB_FLUSH)]);

        // 0xffffffff bus drop during poll immediately aborts with HardwareFault.
        let mut ff = TraceIo::with_reads(&[0x05, u32::MAX]);
        assert_eq!(
            uflush_l2_sysmem_evict(&mut ff, GB202_BOOT42, true, true),
            EvictStatus::HardwareFault {
                reg: NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED,
                last_val: u32::MAX,
            }
        );

        // Monotonic wall-clock timeout returns EvictStatus::Timeout without looping 10k times.
        let mut to = TraceIo::with_reads(&[0x05, 0x8000_0004, 0x8000_0004]);
        let mut clk = 0u64;
        assert_eq!(
            uflush_l2_sysmem_evict_timed(&mut to, 0, true, true, 50_000_000, &mut || {
                let now = clk;
                clk += 60_000_000;
                now
            }),
            EvictStatus::Timeout {
                reg: NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED,
                last_val: 0x8000_0004,
            }
        );
        assert_eq!(to.ops().len(), 3);
        assert_eq!(NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE, 0x00b8_0f10);
        assert_eq!(NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE_COMPLETED, 0x00b8_0f14);

        // GA100 (Turing/Ampere/Ada): write 1 + poll & 3 == 0 on 0x70010 then 0xb80f00. It
        // passes its probed BOOT_42, as production does, and never reads 0xa00.
        let mut ga = TraceIo::with_reads(&[0x3, 0x0, 0x1, 0x2, 0x0]);
        assert_eq!(
            uflush_l2_sysmem_evict(&mut ga, GA100_BOOT42, false, true),
            EvictStatus::Ok
        );
        assert_eq!(
            ga.ops(),
            &[
                IoOp::Wr(NV_UFLUSH_L2_FLUSH_DIRTY, 1),
                IoOp::Rd(NV_UFLUSH_L2_FLUSH_DIRTY),
                IoOp::Rd(NV_UFLUSH_L2_FLUSH_DIRTY),
                IoOp::Wr(NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE, 1),
                IoOp::Rd(NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE),
                IoOp::Rd(NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE),
                IoOp::Rd(NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE),
            ]
        );
        assert_eq!(NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE, 0x00b8_0f00);

        // GA100 setup_580_static_bar1 (uflush_l2_and_fb, legacy branch) passes the BOOT_42 it
        // read: the NV_UFLUSH writes and polls, with no 0xa00 read.
        let mut ga_bar1 = TraceIo::with_reads(&[0x1, 0x0, 0x0]);
        assert_eq!(uflush_l2_and_fb(&mut ga_bar1, GA100_BOOT42, false), EvictStatus::Ok);
        assert_eq!(
            ga_bar1.ops(),
            &[
                IoOp::Wr(NV_UFLUSH_L2_FLUSH_DIRTY, 1),
                IoOp::Rd(NV_UFLUSH_L2_FLUSH_DIRTY),
                IoOp::Rd(NV_UFLUSH_L2_FLUSH_DIRTY),
                IoOp::Wr(NV_UFLUSH_FB_FLUSH, 1),
                IoOp::Rd(NV_UFLUSH_FB_FLUSH),
            ]
        );

        // GV100 (pre-Turing): FB_FLUSH -> L2_FLUSH_DIRTY -> L2_SYSMEM_INVALIDATE.
        let mut gv = TraceIo::with_reads(&[0x0, 0x1, 0x0, 0x2, 0x0]);
        assert_eq!(uflush_l2_sysmem_evict(&mut gv, 0, false, false), EvictStatus::Ok);
        assert_eq!(
            gv.ops(),
            &[
                IoOp::Wr(NV_UFLUSH_FB_FLUSH, 1),
                IoOp::Rd(NV_UFLUSH_FB_FLUSH),
                IoOp::Wr(NV_UFLUSH_L2_FLUSH_DIRTY, 1),
                IoOp::Rd(NV_UFLUSH_L2_FLUSH_DIRTY),
                IoOp::Rd(NV_UFLUSH_L2_FLUSH_DIRTY),
                IoOp::Wr(NV_UFLUSH_L2_SYSMEM_INVALIDATE, 1),
                IoOp::Rd(NV_UFLUSH_L2_SYSMEM_INVALIDATE),
                IoOp::Rd(NV_UFLUSH_L2_SYSMEM_INVALIDATE),
            ]
        );
        assert_eq!(NV_UFLUSH_L2_SYSMEM_INVALIDATE, 0x0007_0004);

        // L1: 0xBAD0_0100 (stock PRI error with (v & 0xfff0_0000) == 0xbad0_0000) must NEVER
        // masquerade as complete on Hopper+ or idle on GA100.
        assert!(is_bad_bar0_val(0xbad0_0100));
        assert!(is_bad_bar0_val(0xbadf_0200));
        assert!(is_bad_bar0_val(u32::MAX));
        assert!(!is_bad_bar0_val(0x8000_0100));
        let mut pri_hopper = TraceIo::with_reads(&[0x05, 0xbad0_0100]);
        assert_eq!(
            uflush_l2_sysmem_evict(&mut pri_hopper, GB202_BOOT42, true, true),
            EvictStatus::HardwareFault {
                reg: NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED,
                last_val: 0xbad0_0100,
            }
        );
        assert_eq!(
            pri_hopper.ops(),
            &[
                IoOp::Rd(NV_XAL_EP_UFLUSH_FB_FLUSH),
                IoOp::Rd(NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED)
            ]
        );
        let mut pri_ga100 = TraceIo::with_reads(&[0xbad0_0100]);
        assert_eq!(
            uflush_l2_sysmem_evict(&mut pri_ga100, GA100_BOOT42, false, true),
            EvictStatus::HardwareFault {
                reg: NV_UFLUSH_L2_FLUSH_DIRTY,
                last_val: 0xbad0_0100,
            }
        );
        assert_eq!(
            pri_ga100.ops(),
            &[
                IoOp::Wr(NV_UFLUSH_L2_FLUSH_DIRTY, 1),
                IoOp::Rd(NV_UFLUSH_L2_FLUSH_DIRTY),
            ]
        );

        // L2: Final post-expiry re-read succeeds when hardware completes just as deadline expires.
        let mut recheck = TraceIo::with_reads(&[
            0x05, 0x8000_0004, 0x0000_0005, // FB_FLUSH: busy -> expired -> final re-read idle -> Ok
            0x10, 0x0000_0010, // L2_FLUSH_DIRTY: immediate idle
            0x20, 0x0000_0020, // L2_SYSMEM_INVALIDATE: immediate idle
        ]);
        let mut clk2 = 0u64;
        assert_eq!(
            uflush_l2_sysmem_evict_timed(&mut recheck, 0, true, true, 50_000_000, &mut || {
                let now = clk2;
                clk2 += 60_000_000;
                now
            }),
            EvictStatus::Ok
        );

        // L2: Wall-clock bound is authoritative past 10k reads while elapsed < timeout_ns.
        struct CountingIo {
            fb_polls: u32,
        }
        impl RegisterIo for CountingIo {
            fn read32(&mut self, offset: u32) -> Result<u32, nv_rs_abi::NvStatus> {
                match offset {
                    NV_XAL_EP_UFLUSH_FB_FLUSH => Ok(0x05),
                    NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED => {
                        self.fb_polls += 1;
                        if self.fb_polls <= 10_050 {
                            Ok(0x8000_0004)
                        } else {
                            Ok(0x0000_0005)
                        }
                    }
                    NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY => Ok(0x10),
                    NV_XAL_EP_UFLUSH_L2_FLUSH_DIRTY_COMPLETED => Ok(0x0000_0010),
                    NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE => Ok(0x20),
                    NV_VIRTUAL_FUNCTION_PRIV_FUNC_L2_SYSMEM_INVALIDATE_COMPLETED => Ok(0x0000_0020),
                    _ => Ok(0),
                }
            }
            fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), nv_rs_abi::NvStatus> {
                Ok(())
            }
        }
        let mut auth = CountingIo { fb_polls: 0 };
        let mut clk3 = 0u64;
        assert_eq!(
            uflush_l2_sysmem_evict_timed(&mut auth, 0, true, true, 50_000_000, &mut || {
                let now = clk3;
                clk3 += 1_000; // 1 us per poll -> ~10 ms total (< 50 ms)
                now
            }),
            EvictStatus::Ok
        );
        assert_eq!(auth.fb_polls, 10_051);
    }

    /// The full-range rule of the GB202 doorbell `TIME_0` check: all-ones is dead, `0xbad*`
    /// needs `NV_PMC_BOOT_42`, which confirms only an exact match of a non-zero probed ID.
    #[test]
    fn sweep_read_verdicts_and_boot42_confirmation() {
        use SweepReadVerdict::{Dead, Live, VerifyBoot42};
        const GB202_BOOT42: u32 = 0x1b2a_1000;
        for v in [0u32, 0x8000_0000, 0xbacf_ffff, 0xbae0_0000, 0xffff_fffe] {
            assert_eq!(classify_sweep_read(v), Live, "{v:#x}");
        }
        assert_eq!(classify_sweep_read(u32::MAX), Dead);
        for v in [0xbad0_0000u32, 0xbad0_0100, 0xbadf_1100, 0xbadf_ffff] {
            assert_eq!(classify_sweep_read(v), VerifyBoot42, "{v:#x}");
        }
        assert!(boot42_confirms_live(GB202_BOOT42, GB202_BOOT42));
        assert!(!boot42_confirms_live(GB202_BOOT42, 0));
        for b in [u32::MAX, 0xbadf_5678, 0xbad0_0100, 0, 0x1b3a_1000] {
            assert!(!boot42_confirms_live(b, GB202_BOOT42), "b={b:#010x}");
        }
        // Each guard holds on its own: no probed ID confirms nothing, not even a reread of 0,
        // and a bad reread never confirms, even one equal to the probed value.
        assert!(!boot42_confirms_live(0, 0));
        for b in [0xbadf_5678u32, 0xbad0_0000, u32::MAX] {
            assert!(!boot42_confirms_live(b, b), "b={b:#010x}");
        }
    }

    /// A `BUSY` `NV_XAL_EP` `_COMPLETED` readback is `0x8000_0000 | token`, so tokens
    /// `0x3ad0_0000..=0x3adf_ffff` read as `0xbad*` and token `0x7fff_ffff` as all-ones. A
    /// `0xbad*` readback near the start token is used once `NV_PMC_BOOT_42` still reads the
    /// probed ID, in the poll and in the post-deadline reread; a changed, unreadable or unknown
    /// `NV_PMC_BOOT_42` is a fault; all-ones, or a `0xbad*` value far from the start token, is a
    /// fault with no extra read; ordinary readbacks never read `NV_PMC_BOOT_42`.
    #[test]
    fn xal_ep_bad_band_token_is_confirmed_by_boot42() {
        use nv_rs_abi::NvStatus;
        const GB202_BOOT42: u32 = 0x1b2a_1000;
        const TRIG: u32 = NV_XAL_EP_UFLUSH_FB_FLUSH;
        const DONE: u32 = NV_XAL_EP_UFLUSH_FB_FLUSH_COMPLETED;
        const B42: u32 = NV_PMC_BOOT_42;

        /// `TRIG` reads `start`; `DONE` reads `done` in order, then repeats the last one;
        /// `NV_PMC_BOOT_42` reads `boot42` (`None`: the read fails). Records each read offset.
        struct XalIo {
            start: u32,
            done: [u32; 2],
            n_done: usize,
            next: usize,
            boot42: Option<u32>,
            reads: [u32; 8],
            n_reads: usize,
        }
        impl XalIo {
            fn new(start: u32, done: &[u32], boot42: Option<u32>) -> Self {
                let mut d = [0u32; 2];
                d[..done.len()].copy_from_slice(done);
                Self {
                    start,
                    done: d,
                    n_done: done.len(),
                    next: 0,
                    boot42,
                    reads: [0; 8],
                    n_reads: 0,
                }
            }
            fn reads(&self) -> &[u32] {
                &self.reads[..self.n_reads]
            }
        }
        impl RegisterIo for XalIo {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                self.reads[self.n_reads] = offset;
                self.n_reads += 1;
                match offset {
                    TRIG => Ok(self.start),
                    DONE => {
                        let v = self.done[self.next];
                        self.next = (self.next + 1).min(self.n_done - 1);
                        Ok(v)
                    }
                    B42 => self.boot42.ok_or(NvStatus(0x40)),
                    _ => Ok(0),
                }
            }
            fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        // Untimed (poll-count ceiling), as uflush_l2_and_fb runs it.
        let run = |start: u32, done: &[u32], boot42: Option<u32>, expected: u32| {
            let mut io = XalIo::new(start, done, boot42);
            let st = xal_ep_uflush_one_timed(&mut io, expected, TRIG, DONE, 0, &mut || 0u64);
            (st, io)
        };
        let fault = |last_val: u32| EvictStatus::HardwareFault {
            reg: DONE,
            last_val,
        };
        let ok = Some(GB202_BOOT42);

        // Ordinary readbacks never read NV_PMC_BOOT_42, even beside the band: BUSY pending then
        // idle; BUSY just below the band, then idle 0x3ad0_0000 (bit 31 clear); BUSY just above
        // the band on the start token, then one token past it.
        for (start, done) in [
            (0x05, [0x8000_0004, 0x0000_0005]),
            (0x3acf_ffff, [0xbacf_fffe, 0x3ad0_0000]),
            (0x3ae0_0000, [0xbae0_0000, 0xbae0_0001]),
        ] {
            let (st, io) = run(start, &done, ok, GB202_BOOT42);
            assert_eq!(st, EvictStatus::Ok, "start={start:#x}");
            assert_eq!(io.reads(), [TRIG, DONE, DONE], "start={start:#x}");
        }

        // In the band, near the start token, NV_PMC_BOOT_42 matches: the memop goes on.
        // 0xbad0_000f is BUSY one token behind the start (pending), 0xbad0_0011 one past it
        // (done); 0xbadf_1100, the PRI error of the unload test, is a legal pending token here.
        let (st, io) = run(0x3ad0_0010, &[0xbad0_000f, 0xbad0_0011], ok, GB202_BOOT42);
        assert_eq!(st, EvictStatus::Ok);
        assert_eq!(io.reads(), [TRIG, DONE, B42, DONE, B42]);
        let (st, io) = run(0x3adf_1100, &[0xbadf_1100, 0x3adf_1100], ok, GB202_BOOT42);
        assert_eq!(st, EvictStatus::Ok);
        assert_eq!(io.reads(), [TRIG, DONE, B42, DONE]);

        // NV_PMC_BOOT_42 reads a PRI error, all-ones, 0 (reset) or another chip: fault.
        for boot42 in [0xbadf_5678u32, u32::MAX, 0, 0x1b3a_1000] {
            let (st, io) = run(0x3ad0_0010, &[0xbad0_000f], Some(boot42), GB202_BOOT42);
            assert_eq!(st, fault(0xbad0_000f), "boot42={boot42:#010x}");
            assert_eq!(io.reads(), [TRIG, DONE, B42], "boot42={boot42:#010x}");
        }
        // No probed ID: nothing to confirm with, so no read.
        let (st, io) = run(0x3ad0_0010, &[0xbad0_000f], ok, 0);
        assert_eq!(st, fault(0xbad0_000f));
        assert_eq!(io.reads(), [TRIG, DONE]);
        // The NV_PMC_BOOT_42 read itself fails: fault.
        let (st, io) = run(0x3ad0_0010, &[0xbad0_000f], None, GB202_BOOT42);
        assert_eq!(st, fault(0xbad0_000f));
        assert_eq!(io.reads(), [TRIG, DONE, B42]);

        // All-ones is bus loss at once, with no extra read, even 15 tokens below the wrap where
        // BUSY plus token 0x7fff_ffff reads the same.
        for start in [0x05, 0x7fff_fff0] {
            let (st, io) = run(start, &[u32::MAX], ok, GB202_BOOT42);
            assert_eq!(st, fault(u32::MAX), "start={start:#x}");
            assert_eq!(io.reads(), [TRIG, DONE], "start={start:#x}");
        }

        // The window: 140 tokens behind the start (pending) and 0x1_0000 past it (done) are
        // confirmed; 141 behind, 0x1_0001 past, or a PRI error far from the start token are
        // faults with no extra read, as before.
        for (done, reads) in [
            (0xbad0_0074u32, &[TRIG, DONE, B42, DONE][..]),
            (0xbad1_0100, &[TRIG, DONE, B42][..]),
        ] {
            let (st, io) = run(0x3ad0_0100, &[done, 0x3ad0_0100], ok, GB202_BOOT42);
            assert_eq!(st, EvictStatus::Ok, "done={done:#010x}");
            assert_eq!(io.reads(), reads, "done={done:#010x}");
        }
        for (start, done) in [
            (0x3ad0_0100, 0xbad0_0073u32),
            (0x3ad0_0100, 0xbad1_0101),
            (0x05, 0xbadf_1100),
        ] {
            let (st, io) = run(start, &[done], ok, GB202_BOOT42);
            assert_eq!(st, fault(done), "{start:#x} {done:#x}");
            assert_eq!(io.reads(), [TRIG, DONE], "{start:#x} {done:#x}");
        }

        // The post-deadline reread takes the same rule (BR-2): a BUSY poll just below the band,
        // the deadline, then a reread whose token entered the band 0x10 past the start.
        for (boot42, want) in [
            (GB202_BOOT42, EvictStatus::Ok),
            (0x1b3a_1000, fault(0xbad0_0000)),
        ] {
            let mut io = XalIo::new(0x3acf_fff0, &[0xbacf_ffef, 0xbad0_0000], Some(boot42));
            let mut clk = 0u64;
            let st =
                xal_ep_uflush_one_timed(&mut io, GB202_BOOT42, TRIG, DONE, 50_000_000, &mut || {
                    let now = clk;
                    clk += 60_000_000;
                    now
                });
            assert_eq!(st, want, "boot42={boot42:#010x}");
            assert_eq!(io.reads(), [TRIG, DONE, DONE, B42], "boot42={boot42:#010x}");
        }
    }
}
