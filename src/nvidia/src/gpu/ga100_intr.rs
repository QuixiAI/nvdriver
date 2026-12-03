//! Turing/Ampere/Ada (8-leaf, 256-vector) and Hopper/Blackwell (16-leaf, 512-vector)
//! CPU interrupt tree, 580.178.04 interrupt vector table codec, MSI re-arm / top-level
//! retrigger, GSP async event decoders, and 0xB83008 MMU fault-buffer register helpers.
//!
//! Standalone `#![cfg_attr(not(test), no_std)]` module designed for kernel-stack
//! safety (compact structs, no heap allocation, no GOT memcpy/memset calls from
//! large by-value array moves).
//!
//! All struct sizes, field offsets, command IDs, and MMIO offsets are verified
//! against MIT-licensed NVIDIA Open GPU Kernel Modules 580.178.04 headers:
//! - `ctrl2080internal.h`: `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` (0x20800a5c)
//! - `ctrl2080mc.h`: `NV2080_INTR_CATEGORY`, `NV2080_INTR_CATEGORY_SUBTREE_MAP`
//! - `engine_idx.h`: `MC_ENGINE_IDX_*` (including `MC_ENGINE_IDX_DISP_LOW = 177`)
//! - `dev_ctrl_defines.h`, `ampere/ga100/dev_vm.h`, `ampere/ga100/dev_vm_addendum.h`
//! - `hopper/gh100/dev_vm.h`, `hopper/gh100/dev_vm_addendum.h`, `hopper/gh100/dev_xtl_ep_pri.h`
//! - `hopper/gh100/dev_xtl_ep_pcfg_gpu.h`, `blackwell/gb100/dev_vm.h`, `intr_gh100.c`, `intr_gb202.c`
//! - `turing/tu102/dev_vm.h`, `turing/tu102/dev_fb.h`, `turing/tu102/dev_gsp.h`, `intr_tu102.c`
//! - `maxwell/gm107/dev_nv_xve.h`, `ampere/ga100/dev_nv_xve.h`, `ampere/ga100/dev_falcon_v4.h`
//! - `g_rpc-structures.h`: `rpc_post_event_v17_00`, `rpc_rc_triggered_v17_02`

use crate::gpu::chip_arch::ArchFamily;
use core::mem::size_of;

// ============================================================================
// 1. 580.178.04 RM_CONTROL 0x2080_0a5c Constants & Engine Indices
// ============================================================================

/// `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` (`ctrl2080internal.h:1460`).
/// Issued after `GSP_INIT_DONE` + `GET_GSP_STATIC_INFO` using
/// `(h_internal_client, h_internal_subdevice)` via `GSP_RM_CONTROL` (`0x4c`).
pub const NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE: u32 = 0x2080_0a5c;

/// `NV2080_CTRL_INTERNAL_INTR_MAX_TABLE_SIZE` (`ctrl2080internal.h:1462`).
pub const INTR_KERNEL_TABLE_MAX_ENTRIES: usize = 128;

/// `sizeof(NV2080_CTRL_INTERNAL_INTR_GET_KERNEL_TABLE_ENTRY)` (GCC-verified = 16 B).
/// Layout: `engineIdx` (+0x00, u16), 2 B pad, `pmcIntrMask` (+0x04, u32),
/// `vectorStall` (+0x08, u32), `vectorNonStall` (+0x0c, u32).
pub const INTR_KERNEL_TABLE_ENTRY_BYTES: usize = 16;

/// `offsetof(NV2080_CTRL_INTERNAL_INTR_GET_KERNEL_TABLE_PARAMS, tableLen)`.
pub const INTR_KERNEL_TABLE_LEN_OFFSET: usize = 0x0000;

/// `offsetof(NV2080_CTRL_INTERNAL_INTR_GET_KERNEL_TABLE_PARAMS, table)`.
pub const INTR_KERNEL_TABLE_ENTRIES_OFFSET: usize = 0x0004;

/// `offsetof(NV2080_CTRL_INTERNAL_INTR_GET_KERNEL_TABLE_PARAMS, subtreeMap)`.
/// Note 4 bytes of alignment padding at `0x0804..0x0808` due to
/// `NV_DECLARE_ALIGNED(..., 8)`.
pub const INTR_KERNEL_TABLE_SUBTREE_MAP_OFFSET: usize = 0x0808;

/// `NV2080_INTR_CATEGORY_ENUM_COUNT` (`ctrl2080mc.h:337`).
pub const INTR_CATEGORY_COUNT: usize = 7;

/// `sizeof(NV2080_CTRL_INTERNAL_INTR_GET_KERNEL_TABLE_PARAMS)` (GCC-verified = 2112 B).
pub const INTR_KERNEL_TABLE_PARAMS_BYTES: usize = 0x0840;

/// `NV_INTR_VECTOR_INVALID` (`dev_ctrl_defines.h:83`).
pub const NV_INTR_VECTOR_INVALID: u32 = u32::MAX;

/// `NV2080_INTR_CATEGORY_*` indices into `subtree_map[7]` (`ctrl2080mc.h:329-338`).
pub mod intr_category {
    pub const DEFAULT: usize = 0;
    pub const ESCHED_DRIVEN_ENGINE: usize = 1;
    pub const ESCHED_DRIVEN_ENGINE_NOTIFICATION: usize = 2;
    pub const RUNLIST: usize = 3;
    pub const RUNLIST_NOTIFICATION: usize = 4;
    pub const UVM_OWNED: usize = 5;
    pub const UVM_SHARED: usize = 6;
}

/// `MC_ENGINE_IDX_*` values from 580.178.04 `engine_idx.h`.
pub mod mc_engine_idx {
    pub const NULL: u16 = 0;
    pub const TMR: u16 = 1;
    pub const DISP: u16 = 2;
    pub const FB: u16 = 3;
    pub const FIFO: u16 = 4;
    pub const BUS: u16 = 7;
    pub const BIF: u16 = 11;
    pub const PMU: u16 = 14;
    pub const CE0: u16 = 15;
    pub const CE1: u16 = 16;
    pub const CE2: u16 = 17;
    pub const CE3: u16 = 18;
    pub const CE4: u16 = 19;
    pub const CE19: u16 = 34;
    pub const fn ce(n: u16) -> u16 {
        CE0 + n
    }
    pub const fn gr(n: u16) -> u16 {
        GR0 + n
    }
    pub const GSP: u16 = 50;
    pub const NVJPG: u16 = 51;
    pub const REPLAYABLE_FAULT: u16 = 59;
    pub const ACCESS_CNTR: u16 = 60;
    pub const NON_REPLAYABLE_FAULT: u16 = 61;
    pub const REPLAYABLE_FAULT_ERROR: u16 = 62;
    pub const NON_REPLAYABLE_FAULT_ERROR: u16 = 63;
    pub const INFO_FAULT: u16 = 64;
    pub const NVDEC0: u16 = 65;
    pub const NVDEC7: u16 = 72;
    pub const CPU_DOORBELL: u16 = 73;
    pub const PRIV_DOORBELL: u16 = 74;
    pub const OFA0: u16 = 81;
    pub const GR0: u16 = 84;
    pub const GR7: u16 = 91;
    pub const ESCHED_BASE: u16 = 92;
    pub const ESCHED_COUNT: u16 = 64;
    pub const DISP_GSP: u16 = 165;
    pub const REPLAYABLE_FAULT_CPU: u16 = 166;
    pub const NON_REPLAYABLE_FAULT_CPU: u16 = 167;
    pub const GSPLITE0: u16 = 171;
    pub const GSPLITE1: u16 = 172;
    pub const GSPLITE2: u16 = 173;
    pub const GSPLITE3: u16 = 174;
    pub const DISP_LOW: u16 = 177;
    pub const MAX: u16 = 179;
}

/// Unsolicited GSP-RM async event RPC function codes (`rpc_global_enums.h:255-257`).
pub mod gsp_event_func {
    pub const POST_EVENT: u32 = 0x1003;
    pub const RC_TRIGGERED: u32 = 0x1004;
    pub const MMU_FAULT_QUEUED: u32 = 0x1005;
}

/// `sizeof(rpc_post_event_v17_00)` fixed header (GCC-verified = 32 B; `eventData[]` at +0x1d).
pub const RPC_POST_EVENT_MIN_BYTES: usize = 0x1d;
pub const RPC_POST_EVENT_STRUCT_BYTES: usize = 0x20;

/// `sizeof(rpc_rc_triggered_v17_02)` fixed header (GCC-verified = 48 B; `rcJournalBuffer[]` at +0x30).
pub const RPC_RC_TRIGGERED_STRUCT_BYTES: usize = 0x30;

// ============================================================================
// 2. GA100 Hardware MMIO Register Constants (BAR0 Physical Offsets)
// ============================================================================

/// Physical BAR0 base of `NV_VIRTUAL_FUNCTION_PRIV` on PF GA100 (`tu102/dev_vm.h:28`).
pub const NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET: u32 = 0x00B8_0000;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF(i)` = `0x00B8_1000 + i * 4` (`i in 0..8`).
pub const GA100_CPU_INTR_LEAF_BASE: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x1000;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF_EN_SET(i)` = `0x00B8_1200 + i * 4` (`i in 0..8`).
pub const GA100_CPU_INTR_LEAF_EN_SET_BASE: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x1200;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF_EN_CLEAR(i)` = `0x00B8_1400 + i * 4` (`i in 0..8`).
pub const GA100_CPU_INTR_LEAF_EN_CLEAR_BASE: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x1400;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_TOP(i)` = `0x00B8_1600 + i * 4` (`i = 0` on GA100).
pub const GA100_CPU_INTR_TOP_BASE: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x1600;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_TOP_EN_SET(i)` = `0x00B8_1608 + i * 4` (`i = 0` on GA100).
pub const GA100_CPU_INTR_TOP_EN_SET_BASE: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x1608;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_TOP_EN_CLEAR(i)` = `0x00B8_1610 + i * 4` (`i = 0` on GA100).
pub const GA100_CPU_INTR_TOP_EN_CLEAR_BASE: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x1610;

/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF_TRIGGER` = `0x00B8_1640` (bits 11:0 = vector).
pub const GA100_CPU_INTR_LEAF_TRIGGER: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x1640;

/// Turing/Ampere/Ada CPU interrupt tree geometry (`ampere/ga100/dev_vm.h`, `intrGetLeafSize_TU102`).
pub const GA100_CPU_INTR_TOP_COUNT: usize = 1;
pub const GA100_CPU_INTR_LEAF_COUNT: usize = 8;
pub const GA100_CPU_INTR_SUBTREE_COUNT: usize = GA100_CPU_INTR_LEAF_COUNT / 2;
pub const GA100_CPU_INTR_MAX_VECTORS: u32 = (GA100_CPU_INTR_LEAF_COUNT as u32) * 32;
pub const GA100_CPU_INTR_VALID_SUBTREE_MASK: u32 = (1u32 << GA100_CPU_INTR_SUBTREE_COUNT) - 1;

/// Hopper/Blackwell CPU interrupt tree geometry (`hopper/gh100/dev_vm.h:44-46`,
/// `blackwell/gb100/dev_vm.h:102-112`, `intrGetLeafSize_GH100`).
pub const GH100_CPU_INTR_TOP_COUNT: usize = 1;
pub const GH100_CPU_INTR_LEAF_COUNT: usize = 16;
pub const GH100_CPU_INTR_SUBTREE_COUNT: usize = GH100_CPU_INTR_LEAF_COUNT / 2;
pub const GH100_CPU_INTR_MAX_VECTORS: u32 = (GH100_CPU_INTR_LEAF_COUNT as u32) * 32;
pub const GH100_CPU_INTR_VALID_SUBTREE_MASK: u32 = (1u32 << GH100_CPU_INTR_SUBTREE_COUNT) - 1;

/// Maximum CPU interrupt tree capacity across all supported GSP architectures (16 leaves / 512 vectors).
pub const MAX_CPU_INTR_LEAF_COUNT: usize = GH100_CPU_INTR_LEAF_COUNT;
pub const MAX_CPU_INTR_SUBTREE_COUNT: usize = GH100_CPU_INTR_SUBTREE_COUNT;
pub const MAX_CPU_INTR_VECTORS: u32 = GH100_CPU_INTR_MAX_VECTORS;
pub const MAX_CPU_INTR_VALID_SUBTREE_MASK: u32 = GH100_CPU_INTR_VALID_SUBTREE_MASK;

/// GA100 subtree assignments (`ampere/ga100/dev_vm_addendum.h`).
pub const GA100_SUBTREE_NOTIFICATION: u32 = 0; // leaves 0..1 (vectors 0..63)
pub const GA100_SUBTREE_UVM_OWNED: u32 = 1; // leaves 2..3 (vectors 64..127)
pub const GA100_SUBTREE_UVM_SHARED: u32 = 2; // leaves 4..5 (vectors 128..191)
pub const GA100_SUBTREE_STALL: u32 = 3; // leaves 6..7 (vectors 192..255)

/// Hopper/Blackwell subtree assignments (`hopper/gh100/dev_vm_addendum.h:33-46`, `intr_gh100.c:39-85`).
pub const GH100_SUBTREE_ENGINE_NOTIFICATION: u32 = 0; // leaves 0..1 (vectors 0..63)
pub const GH100_SUBTREE_UVM_OWNED: u32 = 1; // leaves 2..3 (vectors 64..127)
pub const GH100_SUBTREE_UVM_SHARED: u32 = 2; // leaves 4..5 (vectors 128..191)
pub const GH100_SUBTREE_ESCHED_STALL: u32 = 3; // leaves 6..7 (vectors 192..255)
pub const GH100_SUBTREE_SWRL_LOCKED: u32 = 4; // leaves 8..9 (vectors 256..319)
pub const GH100_SUBTREE_RUNLIST_NOTIFICATION: u32 = 5; // leaves 10..11 (vectors 320..383)

/// Default hardware MMU fault notification vectors (`turing/tu102/dev_fb.h:31-32`).
pub const GA100_DEFAULT_REPLAYABLE_FAULT_VECTOR: u32 = 64;
pub const GA100_DEFAULT_NONREPLAYABLE_FAULT_VECTOR: u32 = 132;

/// `NV_PMC_BOOT_0`: chip id, never all-ones on a GPU that is still on the bus.
pub const NV_PMC_BOOT_0: u32 = 0x0000_0000;

/// PCI config-space mirror in BAR0 on Turing/Ampere/Ada (`ampere/ga100/dev_nv_xve.h:26`).
/// Does NOT exist on Hopper/Blackwell.
pub const NV_PCFG_BASE: u32 = 0x0008_8000;

/// `NV_PCFG + NV_XVE_MSI_CTRL` (`0x0008_8068`, bit 16 = MSI enabled in HW, Turing/Ampere/Ada only).
pub const GA100_XVE_MSI_CTRL_REG: u32 = NV_PCFG_BASE + 0x0068;
pub const GA100_XVE_MSI_CTRL_ENABLE_BIT: u32 = 1u32 << 16;

/// `NV_PCFG + NV_XVE_CYA_2` (`0x0008_8704`): MSI EOI / re-arm register (`kbifRearmMSI_GM107`).
/// Writing 0 to this BAR0 offset re-arms MSI edge delivery on TU10x/GA100/GA10x/AD10x.
pub const GA100_MSI_REARM_REG: u32 = NV_PCFG_BASE + 0x0704;

/// Hopper/Blackwell PCIe config-space BAR0 mirror (`hopper/gh100/dev_xtl_ep_pri.h:26`).
pub const GH100_EP_PCFGM_BASE: u32 = 0x0009_2000;

/// `NV_EP_PCFG_GPU_MSI_64_HEADER` (`0x48`, bit 16 = `_MSI_ENABLE`) on Hopper/Blackwell
/// (`hopper/gh100/dev_xtl_ep_pcfg_gpu.h:51-52`, `kernel_bif_gh100.c:65-88`).
pub const GH100_PCFG_MSI_64_HEADER_OFFSET: u32 = 0x0000_0048;
pub const GH100_PCFG_MSI_64_HEADER_ENABLE_BIT: u32 = 1u32 << 16;
pub const GH100_EP_PCFGM_MSI_64_HEADER_REG: u32 =
    GH100_EP_PCFGM_BASE + GH100_PCFG_MSI_64_HEADER_OFFSET;

/// `NV_EP_PCFG_GPU_MSIX_CAP_HEADER` (`0xb0`, bit 31 = `_ENABLE`) on Hopper/Blackwell
/// (`hopper/gh100/dev_xtl_ep_pcfg_gpu.h:76-78`).
pub const GH100_PCFG_MSIX_CAP_HEADER_OFFSET: u32 = 0x0000_00b0;
pub const GH100_PCFG_MSIX_CAP_HEADER_ENABLE_BIT: u32 = 1u32 << 31;

/// MSI re-arm mechanism matching `PDB_PROP_KBIF_USE_CONFIG_SPACE_TO_REARM_MSI`
/// (`g_kernel_bif_nvoc.c:261-271`, `kernel_bif.c:516-529`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsiRearmMode {
    /// Turing, Ampere, Ada: write 0 to `NV_PCFG + NV_XVE_CYA_2` (`0x0008_8704`).
    ConfigSpace0x88704,
    /// Hopper, Blackwell, Rubin (and MSI-X on Turing+): `intrRetriggerTopLevel_TU102`
    /// (`CPU_INTR_TOP_EN_CLEAR(0)` `0x00B8_1610` then `CPU_INTR_TOP_EN_SET(0)` `0x00B8_1608`).
    TopLevelRetrigger,
}

/// Architecture-selected CPU interrupt tree geometry and MSI re-arm profile
/// (`g_intr_nvoc.c:777-803`, `g_kernel_bif_nvoc.c:261-271`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntrTreeProfile {
    pub leaf_count: usize,
    pub subtree_count: usize,
    pub max_vectors: u32,
    pub valid_subtree_mask: u32,
    pub msi_rearm: MsiRearmMode,
}

impl IntrTreeProfile {
    /// Turing, Ampere, and Ada (8 leaves, 4 subtrees, 256 vectors, `0x0008_8704` MSI re-arm).
    pub const GA100: Self = Self {
        leaf_count: GA100_CPU_INTR_LEAF_COUNT,
        subtree_count: GA100_CPU_INTR_SUBTREE_COUNT,
        max_vectors: GA100_CPU_INTR_MAX_VECTORS,
        valid_subtree_mask: GA100_CPU_INTR_VALID_SUBTREE_MASK,
        msi_rearm: MsiRearmMode::ConfigSpace0x88704,
    };

    /// Hopper, Blackwell, and Rubin (16 leaves, 8 subtrees, 512 vectors, top-level MSI retrigger).
    pub const GH100: Self = Self {
        leaf_count: GH100_CPU_INTR_LEAF_COUNT,
        subtree_count: GH100_CPU_INTR_SUBTREE_COUNT,
        max_vectors: GH100_CPU_INTR_MAX_VECTORS,
        valid_subtree_mask: GH100_CPU_INTR_VALID_SUBTREE_MASK,
        msi_rearm: MsiRearmMode::TopLevelRetrigger,
    };

    /// Selects the exact interrupt tree profile for `family`.
    /// Note: Ada (`boot42_arch = 0x19`) still uses the 8-leaf tree and `NV_XVE` MSI re-arm
    /// (`g_intr_nvoc.c:782`, `g_kernel_bif_nvoc.c:262-271`).
    #[inline]
    pub const fn for_arch(family: ArchFamily) -> Self {
        match family {
            ArchFamily::Hopper
            | ArchFamily::Blackwell1
            | ArchFamily::Blackwell2
            | ArchFamily::Rubin => Self::GH100,
            ArchFamily::Maxwell1
            | ArchFamily::Maxwell2
            | ArchFamily::Pascal
            | ArchFamily::Volta
            | ArchFamily::Turing
            | ArchFamily::Ampere
            | ArchFamily::Ada => Self::GA100,
        }
    }

    #[inline]
    pub const fn uses_config_space_msi_rearm(self) -> bool {
        matches!(self.msi_rearm, MsiRearmMode::ConfigSpace0x88704)
    }

    #[inline]
    pub const fn validate_vector(self, vector: u32) -> Result<(), IntrError> {
        if vector >= self.max_vectors {
            Err(IntrError::VectorOutOfRange(vector))
        } else {
            Ok(())
        }
    }

    #[inline]
    pub const fn validate_leaf(self, leaf: u32) -> Result<(), IntrError> {
        if (leaf as usize) >= self.leaf_count {
            Err(IntrError::LeafOutOfRange(leaf))
        } else {
            Ok(())
        }
    }
}

/// GSP Falcon IRQ registers on GA100 (`DRF_BASE(NV_PGSP) = 0x0011_0000`, `dev_falcon_v4.h`).
pub const GA100_PGSP_BASE: u32 = 0x0011_0000;
pub const GA100_PGSP_FALCON_IRQSCLR: u32 = GA100_PGSP_BASE + 0x0004;
pub const GA100_PGSP_FALCON_IRQSTAT: u32 = GA100_PGSP_BASE + 0x0008;
pub const GA100_PGSP_FALCON_INTR_RETRIGGER_0: u32 = GA100_PGSP_BASE + 0x03e8;
pub const GA100_FALCON_IRQ_HALT_BIT: u32 = 1u32 << 4;
pub const GA100_FALCON_IRQ_SWGEN0_BIT: u32 = 1u32 << 6;
pub const GA100_FALCON_INTR_RETRIGGER_TRUE: u32 = 1u32;

/// GA100 MMU fault-buffer BAR0 register map (`0x00B8_3000 + index * 0x20`, `tu102/dev_vm.h`).
/// Replaces GV100's `0x0010_0e2c` / `0x0010_0a2c` PRI offsets.
pub const GA100_FAULT_BUFFER_STRIDE: u32 = 0x20;
pub const GA100_NONREPLAYABLE_FAULT_LO: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x3000;
pub const GA100_NONREPLAYABLE_FAULT_HI: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x3004;
pub const GA100_NONREPLAYABLE_FAULT_GET: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x3008;
pub const GA100_NONREPLAYABLE_FAULT_PUT: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x300c;
pub const GA100_NONREPLAYABLE_FAULT_SIZE: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x3010;

pub const GA100_REPLAYABLE_FAULT_LO: u32 = GA100_NONREPLAYABLE_FAULT_LO + GA100_FAULT_BUFFER_STRIDE;
pub const GA100_REPLAYABLE_FAULT_HI: u32 = GA100_NONREPLAYABLE_FAULT_HI + GA100_FAULT_BUFFER_STRIDE;
pub const GA100_REPLAYABLE_FAULT_GET: u32 =
    GA100_NONREPLAYABLE_FAULT_GET + GA100_FAULT_BUFFER_STRIDE;
pub const GA100_REPLAYABLE_FAULT_PUT: u32 =
    GA100_NONREPLAYABLE_FAULT_PUT + GA100_FAULT_BUFFER_STRIDE;
pub const GA100_REPLAYABLE_FAULT_SIZE: u32 =
    GA100_NONREPLAYABLE_FAULT_SIZE + GA100_FAULT_BUFFER_STRIDE;

pub const GA100_MMU_PAGE_FAULT_CTRL: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x3070;
pub const GA100_MMU_FAULT_STATUS: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x3094;
pub const GA100_MMU_INVALIDATE_PDB: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x30a0;
pub const GA100_MMU_INVALIDATE: u32 = NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x30b0;

/// Fault buffer GET / PUT / SIZE field masks (`tu102/dev_vm.h:76-112`).
pub const FAULT_BUFFER_PTR_MASK: u32 = 0x000f_ffff; // bits 19:0
pub const FAULT_BUFFER_GETPTR_CORRUPTED_BIT: u32 = 1u32 << 30;
pub const FAULT_BUFFER_OVERFLOW_BIT: u32 = 1u32 << 31;
pub const FAULT_BUFFER_SIZE_VAL_MASK: u32 = 0x000f_ffff;
pub const FAULT_BUFFER_SIZE_OVERFLOW_INTR_BIT: u32 = 1u32 << 29;
pub const FAULT_BUFFER_SIZE_SET_DEFAULT_BIT: u32 = 1u32 << 30;
pub const FAULT_BUFFER_SIZE_ENABLE_BIT: u32 = 1u32 << 31;

// ============================================================================
// 3. Error & RegisterIo Trait
// ============================================================================

/// Compact error enum for interrupt table decode and MMIO operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntrError {
    /// Caller buffer is smaller than the required wire struct size.
    BufferTooSmall,
    /// `tableLen` exceeds `INTR_KERNEL_TABLE_MAX_ENTRIES` (128).
    InvalidTableLen(u32),
    /// Vector index is `NV_INTR_VECTOR_INVALID` or outside the active tree vector range.
    VectorOutOfRange(u32),
    /// Leaf register index exceeds the active tree leaf count (8 on GA100, 16 on GH100/GB202).
    LeafOutOfRange(u32),
    /// Top register index is >= 1.
    TopOutOfRange(u32),
    /// Subtree index exceeds the active tree subtree count (4 on GA100, 8 on GH100/GB202).
    SubtreeOutOfRange(u32),
    /// Underlying BAR0 MMIO read or write failed with a raw errno/NvStatus code.
    IoFailed(i32),
}

/// Hardware BAR0 register access abstraction.
///
/// Maps directly onto `nv_rs_core::gpu::registers::RegisterIo` (for process/BH
/// context) or `nv_rs_pci_read32_irq` / `nv_rs_pci_write32_irq` (for hardirq
/// top-half context without taking sleeping mutexes).
pub trait RegisterIo {
    fn read32(&mut self, offset: u32) -> Result<u32, IntrError>;
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), IntrError>;
}

// ============================================================================
// 4. Compact Decoded Interrupt Table (<= 256 B) & 0x2080_0a5c Codec
// ============================================================================

/// Maximum per-engine non-stall notification vectors stored inline in
/// [`Ga100IntrVectorTable`] while keeping the entire summary struct <= 256 B.
pub const MAX_NOTIFICATION_VECTORS: usize = 24;

/// One engine -> non-stall notification vector mapping extracted from `0x2080_0a5c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotificationVector {
    pub engine_idx: u16,
    pub vector: u16,
}

impl NotificationVector {
    pub const EMPTY: Self = Self {
        engine_idx: 0,
        vector: u16::MAX,
    };
}

/// Compact interrupt vector summary decoded from
/// `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` (`0x2080_0a5c`), supporting both
/// 8-leaf GA100 (256 vectors) and 16-leaf Hopper/Blackwell (512 vectors).
///
/// Decoded in place into heap-allocated session storage (`GspWorkspace`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ga100IntrVectorTable {
    /// Stall vector for `MC_ENGINE_IDX_GSP` (50) signaling `statQueue` / Falcon `SWGEN0`.
    pub gsp_msgq_vector: u32,
    /// Primary host/engine non-stall notification vector (GR0/CE/FIFO first match).
    pub nonstall_vector: u32,
    /// Stall vector for `MC_ENGINE_IDX_REPLAYABLE_FAULT` (59, or `_CPU` 166 fallback).
    pub replayable_fault_vector: u32,
    /// Stall vector for `MC_ENGINE_IDX_NON_REPLAYABLE_FAULT` (61, or `_CPU` 167 fallback).
    pub nonreplayable_fault_vector: u32,
    /// Stall vector for `MC_ENGINE_IDX_ACCESS_CNTR` (60).
    pub access_cntr_vector: u32,
    /// Stall vector for `MC_ENGINE_IDX_DISP_LOW` (177, GB202 low-latency display line).
    pub disp_low_vector: u32,
    /// Number of valid records reported by GSP-RM in `tableLen` (`0..=128`).
    pub table_len: u16,
    /// Number of populated slots in `notification_vectors` (`0..=24`).
    pub notification_count: u8,
    /// True if more than `MAX_NOTIFICATION_VECTORS` non-stall entries were present.
    pub notification_truncated: bool,
    /// Subtree bitmasks for each `NV2080_INTR_CATEGORY` (`0..7`).
    pub subtree_map: [u64; INTR_CATEGORY_COUNT],
    /// Precomputed leaf enable bitmasks (`0..16`) for all valid stall vectors (`0..512`).
    pub stall_leaf_masks: [u32; MAX_CPU_INTR_LEAF_COUNT],
    /// Precomputed leaf enable bitmasks (`0..16`) for all valid non-stall vectors (`0..512`).
    pub nonstall_leaf_masks: [u32; MAX_CPU_INTR_LEAF_COUNT],
    /// Engine-to-vector table for non-stall notification servicing.
    pub notification_vectors: [NotificationVector; MAX_NOTIFICATION_VECTORS],
}

impl Ga100IntrVectorTable {
    pub const fn empty() -> Self {
        Self {
            gsp_msgq_vector: NV_INTR_VECTOR_INVALID,
            nonstall_vector: NV_INTR_VECTOR_INVALID,
            replayable_fault_vector: NV_INTR_VECTOR_INVALID,
            nonreplayable_fault_vector: NV_INTR_VECTOR_INVALID,
            access_cntr_vector: NV_INTR_VECTOR_INVALID,
            disp_low_vector: NV_INTR_VECTOR_INVALID,
            table_len: 0,
            notification_count: 0,
            notification_truncated: false,
            subtree_map: [0; INTR_CATEGORY_COUNT],
            stall_leaf_masks: [0; MAX_CPU_INTR_LEAF_COUNT],
            nonstall_leaf_masks: [0; MAX_CPU_INTR_LEAF_COUNT],
            notification_vectors: [NotificationVector::EMPTY; MAX_NOTIFICATION_VECTORS],
        }
    }

    /// Resets `self` in place without constructing a stack temporary.
    pub fn reset_in_place(&mut self) {
        self.gsp_msgq_vector = NV_INTR_VECTOR_INVALID;
        self.nonstall_vector = NV_INTR_VECTOR_INVALID;
        self.replayable_fault_vector = NV_INTR_VECTOR_INVALID;
        self.nonreplayable_fault_vector = NV_INTR_VECTOR_INVALID;
        self.access_cntr_vector = NV_INTR_VECTOR_INVALID;
        self.disp_low_vector = NV_INTR_VECTOR_INVALID;
        self.table_len = 0;
        self.notification_count = 0;
        self.notification_truncated = false;
        let mut i = 0;
        while i < INTR_CATEGORY_COUNT {
            self.subtree_map[i] = core::hint::black_box(0);
            i += 1;
        }
        let mut l = 0;
        while l < MAX_CPU_INTR_LEAF_COUNT {
            self.stall_leaf_masks[l] = core::hint::black_box(0);
            self.nonstall_leaf_masks[l] = core::hint::black_box(0);
            l += 1;
        }
        let mut n = 0;
        while n < MAX_NOTIFICATION_VECTORS {
            self.notification_vectors[n].engine_idx = core::hint::black_box(0);
            self.notification_vectors[n].vector = core::hint::black_box(u16::MAX);
            n += 1;
        }
    }

    /// Returns the active slice of decoded non-stall notification entries.
    pub fn notification_slice(&self) -> &[NotificationVector] {
        let len = (self.notification_count as usize).min(MAX_NOTIFICATION_VECTORS);
        &self.notification_vectors[..len]
    }

    /// Subtree bitmask covering all non-stall notification subtrees (categories 2 and 4).
    pub const fn nonstall_subtree_mask(&self) -> u64 {
        self.subtree_map[intr_category::ESCHED_DRIVEN_ENGINE_NOTIFICATION]
            | self.subtree_map[intr_category::RUNLIST_NOTIFICATION]
    }

    /// Subtree bitmask covering UVM-owned and UVM-shared fault subtrees (categories 5 and 6).
    pub const fn uvm_subtree_mask(&self) -> u64 {
        self.subtree_map[intr_category::UVM_OWNED] | self.subtree_map[intr_category::UVM_SHARED]
    }

    /// Subtree bitmask covering stall RM subtrees (default + esched + runlist).
    pub const fn stall_subtree_mask(&self) -> u64 {
        self.subtree_map[intr_category::DEFAULT]
            | self.subtree_map[intr_category::ESCHED_DRIVEN_ENGINE]
            | self.subtree_map[intr_category::RUNLIST]
    }

    /// Looks up the first `MC_ENGINE_IDX_*` matching a pending non-stall vector.
    pub fn engine_for_notification_vector(&self, vector: u32) -> Option<u16> {
        if vector > u16::MAX as u32 {
            return None;
        }
        let v16 = vector as u16;
        let slice = self.notification_slice();
        let mut i = 0;
        while i < slice.len() {
            if slice[i].vector == v16 {
                return Some(slice[i].engine_idx);
            }
            i += 1;
        }
        None
    }

    /// Returns `true` if `gsp_msgq_vector` was decoded and fits in the 512-vector tree.
    pub const fn has_valid_gsp_vector(&self) -> bool {
        self.gsp_msgq_vector < MAX_CPU_INTR_VECTORS
    }

    /// Returns `true` if `gsp_msgq_vector` was decoded and fits within `profile`'s vector range.
    pub const fn has_valid_gsp_vector_for(&self, profile: IntrTreeProfile) -> bool {
        self.gsp_msgq_vector < profile.max_vectors
    }

    /// Computes the dynamic top-level subtree bitmask (`bits 0..7`) covering the GSP stall
    /// vector plus every active non-stall notification leaf (including Hopper/Blackwell
    /// runlist notifications on subtree 5) within `profile`.
    pub const fn armed_subtree_mask(&self, profile: IntrTreeProfile) -> u32 {
        let mut subtrees = 0u32;
        if self.gsp_msgq_vector < profile.max_vectors {
            subtrees |= 1u32 << top_bit(self.gsp_msgq_vector);
        }
        let mut l = 0usize;
        while l < profile.leaf_count {
            let mut mask = self.nonstall_leaf_masks[l];
            if self.gsp_msgq_vector < profile.max_vectors
                && leaf_index(self.gsp_msgq_vector) as usize == l
            {
                mask &= !(1u32 << leaf_bit(self.gsp_msgq_vector));
            }
            if mask != 0 {
                subtrees |= 1u32 << (l / 2);
            }
            l += 1;
        }
        subtrees & profile.valid_subtree_mask
    }
}

#[inline]
fn rd_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn rd_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn rd_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

/// Zero-initializes a caller-supplied 2112-byte (`0x840`) buffer for
/// `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` (`0x2080_0a5c`).
///
/// All fields of `NV2080_CTRL_INTERNAL_INTR_GET_KERNEL_TABLE_PARAMS` are `[OUT]`.
/// Uses a byte loop rather than a large stack literal to stay ABI-gate clean.
#[inline(never)]
pub fn encode_get_kernel_table_request(buf: &mut [u8]) -> Result<usize, IntrError> {
    if buf.len() < INTR_KERNEL_TABLE_PARAMS_BYTES {
        return Err(IntrError::BufferTooSmall);
    }
    let mut i = 0;
    while i < INTR_KERNEL_TABLE_PARAMS_BYTES {
        buf[i] = core::hint::black_box(0);
        i += 1;
    }
    Ok(INTR_KERNEL_TABLE_PARAMS_BYTES)
}

/// Decodes a `0x2080_0a5c` reply buffer directly into `out` without allocating
/// a second summary struct on the stack.
#[inline(never)]
pub fn decode_get_kernel_table_reply_into(
    buf: &[u8],
    out: &mut Ga100IntrVectorTable,
) -> Result<(), IntrError> {
    if buf.len() < INTR_KERNEL_TABLE_PARAMS_BYTES {
        return Err(IntrError::BufferTooSmall);
    }
    let table_len = rd_u32_le(buf, INTR_KERNEL_TABLE_LEN_OFFSET);
    if table_len as usize > INTR_KERNEL_TABLE_MAX_ENTRIES {
        return Err(IntrError::InvalidTableLen(table_len));
    }

    out.reset_in_place();
    out.table_len = table_len as u16;

    let mut cat = 0;
    while cat < INTR_CATEGORY_COUNT {
        let off = INTR_KERNEL_TABLE_SUBTREE_MAP_OFFSET + cat * 8;
        out.subtree_map[cat] = rd_u64_le(buf, off);
        cat += 1;
    }

    let mut idx = 0usize;
    while idx < table_len as usize {
        let off = INTR_KERNEL_TABLE_ENTRIES_OFFSET + idx * INTR_KERNEL_TABLE_ENTRY_BYTES;
        let engine_idx = rd_u16_le(buf, off);
        let vector_stall = rd_u32_le(buf, off + 0x08);
        let vector_nonstall = rd_u32_le(buf, off + 0x0c);

        if vector_stall < MAX_CPU_INTR_VECTORS {
            let leaf = leaf_index(vector_stall) as usize;
            out.stall_leaf_masks[leaf] |= 1u32 << leaf_bit(vector_stall);

            match engine_idx {
                mc_engine_idx::GSP => {
                    out.gsp_msgq_vector = vector_stall;
                }
                mc_engine_idx::REPLAYABLE_FAULT => {
                    out.replayable_fault_vector = vector_stall;
                }
                mc_engine_idx::REPLAYABLE_FAULT_CPU => {
                    if out.replayable_fault_vector == NV_INTR_VECTOR_INVALID {
                        out.replayable_fault_vector = vector_stall;
                    }
                }
                mc_engine_idx::NON_REPLAYABLE_FAULT => {
                    out.nonreplayable_fault_vector = vector_stall;
                }
                mc_engine_idx::NON_REPLAYABLE_FAULT_CPU => {
                    if out.nonreplayable_fault_vector == NV_INTR_VECTOR_INVALID {
                        out.nonreplayable_fault_vector = vector_stall;
                    }
                }
                mc_engine_idx::ACCESS_CNTR => {
                    out.access_cntr_vector = vector_stall;
                }
                mc_engine_idx::DISP_LOW => {
                    out.disp_low_vector = vector_stall;
                }
                _ => {}
            }
        }

        if vector_nonstall < MAX_CPU_INTR_VECTORS {
            let leaf = leaf_index(vector_nonstall) as usize;
            out.nonstall_leaf_masks[leaf] |= 1u32 << leaf_bit(vector_nonstall);

            if out.nonstall_vector == NV_INTR_VECTOR_INVALID || engine_idx == mc_engine_idx::GR0 {
                out.nonstall_vector = vector_nonstall;
            }

            let count = out.notification_count as usize;
            if count < MAX_NOTIFICATION_VECTORS {
                out.notification_vectors[count] = NotificationVector {
                    engine_idx,
                    vector: vector_nonstall as u16,
                };
                out.notification_count = (count + 1) as u8;
            } else {
                out.notification_truncated = true;
            }
        }

        idx += 1;
    }

    Ok(())
}

/// Convenience decoder returning [`Ga100IntrVectorTable`] by value.
/// Kernel code under strict stack budgets should prefer
/// [`decode_get_kernel_table_reply_into`] into heap/session storage.
#[inline]
pub fn decode_get_kernel_table_reply(buf: &[u8]) -> Result<Ga100IntrVectorTable, IntrError> {
    let mut table = Ga100IntrVectorTable::empty();
    decode_get_kernel_table_reply_into(buf, &mut table)?;
    Ok(table)
}

// ============================================================================
// 5. Unsolicited GSP-RM Async Event Decoders (0x1003, 0x1004)
// ============================================================================

/// Decoded fixed header of `NV_VGPU_MSG_EVENT_POST_EVENT` (`0x1003`,
/// `rpc_post_event_v17_00`, GCC-verified 32 B struct, `eventData[]` at `+0x1d`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PostEventHeader {
    pub h_client: u32,
    pub h_event: u32,
    pub notify_index: u32,
    pub data: u32,
    pub info16: u16,
    pub b_notify_list: bool,
    pub status: u32,
    pub event_data_size: u32,
}

impl PostEventHeader {
    pub fn decode(payload: &[u8]) -> Result<Self, IntrError> {
        if payload.len() < RPC_POST_EVENT_MIN_BYTES {
            return Err(IntrError::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32_le(payload, 0x00),
            h_event: rd_u32_le(payload, 0x04),
            notify_index: rd_u32_le(payload, 0x08),
            data: rd_u32_le(payload, 0x0c),
            info16: rd_u16_le(payload, 0x10),
            status: rd_u32_le(payload, 0x14),
            event_data_size: rd_u32_le(payload, 0x18),
            b_notify_list: payload[0x1c] != 0,
        })
    }

    /// Returns the inline `eventData` slice if fully present in `payload`.
    pub fn event_data<'a>(&self, payload: &'a [u8]) -> Option<&'a [u8]> {
        let end = RPC_POST_EVENT_MIN_BYTES.checked_add(self.event_data_size as usize)?;
        payload.get(RPC_POST_EVENT_MIN_BYTES..end)
    }
}

/// Decoded fixed header of `NV_VGPU_MSG_EVENT_RC_TRIGGERED` (`0x1004`,
/// `rpc_rc_triggered_v17_02`, GCC-verified 48 B struct).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RcTriggeredHeader {
    pub nv2080_engine_type: u32,
    pub chid: u32,
    pub gfid: u32,
    pub except_level: u32,
    pub except_type: u32,
    pub scope: u32,
    pub partition_attribution_id: u16,
    pub b_callback_needed: bool,
    pub mmu_fault_addr: u64,
    pub mmu_fault_type: u32,
    pub rc_journal_buffer_size: u32,
}

impl RcTriggeredHeader {
    pub fn decode(payload: &[u8]) -> Result<Self, IntrError> {
        if payload.len() < RPC_RC_TRIGGERED_STRUCT_BYTES {
            return Err(IntrError::BufferTooSmall);
        }
        let fault_lo = rd_u32_le(payload, 0x1c);
        let fault_hi = rd_u32_le(payload, 0x20);
        Ok(Self {
            nv2080_engine_type: rd_u32_le(payload, 0x00),
            chid: rd_u32_le(payload, 0x04),
            gfid: rd_u32_le(payload, 0x08),
            except_level: rd_u32_le(payload, 0x0c),
            except_type: rd_u32_le(payload, 0x10),
            scope: rd_u32_le(payload, 0x14),
            partition_attribution_id: rd_u16_le(payload, 0x18),
            mmu_fault_addr: (u64::from(fault_hi) << 32) | u64::from(fault_lo),
            mmu_fault_type: rd_u32_le(payload, 0x24),
            b_callback_needed: payload[0x28] != 0,
            rc_journal_buffer_size: rd_u32_le(payload, 0x2c),
        })
    }
}

/// Records of one run that [`DiagRunLimiter`] lets through in full.
pub const DIAG_RUN_FULL: u32 = 8;

/// Bounds a per-record diagnostic during an event storm: GSP-RM sends thousands of
/// RC_TRIGGERED records for one trapped channel, which would otherwise push everything logged
/// before them out of the kernel log. Records come in runs of one key (`gpu_id << 32 | chid`
/// for RC records). The first [`DIAG_RUN_FULL`] records of a run are logged in full, then only
/// the running count at each power of two, and the final count of a longer run when the next
/// key starts. Lock-free (two relaxed atomics); racing callers can only skew the counts.
pub struct DiagRunLimiter {
    key: core::sync::atomic::AtomicU64,
    run: core::sync::atomic::AtomicU32,
}

/// What [`DiagRunLimiter::note`] decided for one record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagRunNote {
    /// Position of the record in its run (1-based).
    pub run: u32,
    /// Log the record in full.
    pub full: bool,
    /// Log a count line instead (`run` is a power of two above [`DIAG_RUN_FULL`]).
    pub count: bool,
    /// The previous run, `(key, final count)`, ended here and its final count has not been
    /// logged yet.
    pub ended: Option<(u64, u32)>,
}

impl DiagRunLimiter {
    pub const fn new() -> Self {
        Self {
            key: core::sync::atomic::AtomicU64::new(u64::MAX),
            run: core::sync::atomic::AtomicU32::new(0),
        }
    }

    /// Counts one record with `key` (any value but `u64::MAX`).
    pub fn note(&self, key: u64) -> DiagRunNote {
        use core::sync::atomic::Ordering::Relaxed;
        let prev = self.key.swap(key, Relaxed);
        let (run, ended) = if prev == key {
            (self.run.fetch_add(1, Relaxed).saturating_add(1), None)
        } else {
            let last = self.run.swap(1, Relaxed);
            let unlogged = last > DIAG_RUN_FULL && !last.is_power_of_two();
            (1, if prev != u64::MAX && unlogged { Some((prev, last)) } else { None })
        };
        DiagRunNote {
            run,
            full: run <= DIAG_RUN_FULL,
            count: run > DIAG_RUN_FULL && run.is_power_of_two(),
            ended,
        }
    }
}

impl Default for DiagRunLimiter {
    fn default() -> Self {
        Self::new()
    }
}

/// [`DiagRunLimiter`] over up to `N` runs at once, for a diagnostic whose keys interleave: an
/// RC storm wakes each RC_ERROR listener once per record, and GSP-RM's posts to the events of a
/// trapped context come between the records. A key keeps its run while it holds one of the `N`
/// slots. A key without a slot takes an empty one, else the one noted least recently, whose run
/// ends there (that key starts a new run when it comes back). So while at most `N` keys are in
/// play, each is logged in full for its first [`DIAG_RUN_FULL`] records and then at each power
/// of two, however they interleave. Lock-free (relaxed atomics); racing callers can only skew
/// the counts or leave one key in two slots.
pub struct DiagRunTable<const N: usize> {
    keys: [core::sync::atomic::AtomicU64; N],
    runs: [core::sync::atomic::AtomicU32; N],
    /// `clock` at each slot's latest record.
    used: [core::sync::atomic::AtomicU32; N],
    clock: core::sync::atomic::AtomicU32,
}

impl<const N: usize> DiagRunTable<N> {
    pub const fn new() -> Self {
        const { assert!(N > 0) };
        Self {
            keys: [const { core::sync::atomic::AtomicU64::new(u64::MAX) }; N],
            runs: [const { core::sync::atomic::AtomicU32::new(0) }; N],
            used: [const { core::sync::atomic::AtomicU32::new(0) }; N],
            clock: core::sync::atomic::AtomicU32::new(0),
        }
    }

    /// Counts one record with `key` (any value but `u64::MAX`), as [`DiagRunLimiter::note`];
    /// `ended` is the run whose slot `key` took.
    pub fn note(&self, key: u64) -> DiagRunNote {
        use core::sync::atomic::Ordering::Relaxed;
        let now = self.clock.fetch_add(1, Relaxed).wrapping_add(1);
        let (mut victim, mut victim_age) = (0usize, 0u32);
        let mut i = 0usize;
        while i < N {
            let held = self.keys[i].load(Relaxed);
            if held == key {
                self.used[i].store(now, Relaxed);
                let run = self.runs[i].fetch_add(1, Relaxed).saturating_add(1);
                return DiagRunNote {
                    run,
                    full: run <= DIAG_RUN_FULL,
                    count: run > DIAG_RUN_FULL && run.is_power_of_two(),
                    ended: None,
                };
            }
            let age = if held == u64::MAX {
                u32::MAX
            } else {
                now.wrapping_sub(self.used[i].load(Relaxed))
            };
            if age > victim_age {
                (victim, victim_age) = (i, age);
            }
            i += 1;
        }
        let prev = self.keys[victim].swap(key, Relaxed);
        let last = self.runs[victim].swap(1, Relaxed);
        self.used[victim].store(now, Relaxed);
        let unlogged = last > DIAG_RUN_FULL && !last.is_power_of_two();
        DiagRunNote {
            run: 1,
            full: true,
            count: false,
            ended: if prev != u64::MAX && prev != key && unlogged {
                Some((prev, last))
            } else {
                None
            },
        }
    }

    /// Forgets every run.
    pub fn clear(&self) {
        use core::sync::atomic::Ordering::Relaxed;
        let mut i = 0usize;
        while i < N {
            self.keys[i].store(u64::MAX, Relaxed);
            self.runs[i].store(0, Relaxed);
            self.used[i].store(0, Relaxed);
            i += 1;
        }
    }
}

impl<const N: usize> Default for DiagRunTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// 6. GA100 0x00B8_1000 CPU Interrupt Tree Register Model
// ============================================================================

/// Leaf register index for a GPU interrupt vector (`NV_CTRL_INTR_GPU_VECTOR_TO_LEAF_REG`).
#[inline]
pub const fn leaf_index(vector: u32) -> u32 {
    vector / 32
}

/// Bit position within a 32-bit `CPU_INTR_LEAF` register (`NV_CTRL_INTR_GPU_VECTOR_TO_LEAF_BIT`).
#[inline]
pub const fn leaf_bit(vector: u32) -> u32 {
    vector % 32
}

/// Subtree index for a GPU interrupt vector (`NV_CTRL_INTR_GPU_VECTOR_TO_SUBTREE`).
/// Each subtree spans 2 leaf registers (64 vectors).
#[inline]
pub const fn subtree_index(vector: u32) -> u32 {
    leaf_index(vector) / 2
}

/// Top-level register index (`NV_CTRL_INTR_SUBTREE_TO_TOP_IDX(subtree_index(vector))`).
/// Always `0` for all valid GA100 vectors (`0..256`).
#[inline]
pub const fn top_index(vector: u32) -> u32 {
    subtree_index(vector) / 32
}

/// Bit position within `CPU_INTR_TOP(top_index(vector))`.
#[inline]
pub const fn top_bit(vector: u32) -> u32 {
    subtree_index(vector) % 32
}

/// First leaf register index belonging to `subtree` (`NV_CTRL_INTR_SUBTREE_TO_LEAF_IDX_START`).
#[inline]
pub const fn subtree_leaf_start(subtree: u32) -> u32 {
    subtree * 2
}

/// Second leaf register index belonging to `subtree` (`NV_CTRL_INTR_SUBTREE_TO_LEAF_IDX_END`).
#[inline]
pub const fn subtree_leaf_end(subtree: u32) -> u32 {
    subtree * 2 + 1
}

/// BAR0 offset of `CPU_INTR_LEAF(leaf)` (`0x00B8_1000 + leaf * 4`, `leaf in 0..16`).
#[inline]
pub const fn leaf_reg(leaf: u32) -> Result<u32, IntrError> {
    if (leaf as usize) >= MAX_CPU_INTR_LEAF_COUNT {
        return Err(IntrError::LeafOutOfRange(leaf));
    }
    Ok(GA100_CPU_INTR_LEAF_BASE + leaf * 4)
}

/// Profile-checked BAR0 offset of `CPU_INTR_LEAF(leaf)`.
#[inline]
pub const fn leaf_reg_for_profile(profile: IntrTreeProfile, leaf: u32) -> Result<u32, IntrError> {
    if (leaf as usize) >= profile.leaf_count {
        return Err(IntrError::LeafOutOfRange(leaf));
    }
    Ok(GA100_CPU_INTR_LEAF_BASE + leaf * 4)
}

/// BAR0 offset of `CPU_INTR_LEAF_EN_SET(leaf)` (`0x00B8_1200 + leaf * 4`, `leaf in 0..16`).
#[inline]
pub const fn leaf_en_set_reg(leaf: u32) -> Result<u32, IntrError> {
    if (leaf as usize) >= MAX_CPU_INTR_LEAF_COUNT {
        return Err(IntrError::LeafOutOfRange(leaf));
    }
    Ok(GA100_CPU_INTR_LEAF_EN_SET_BASE + leaf * 4)
}

/// Profile-checked BAR0 offset of `CPU_INTR_LEAF_EN_SET(leaf)`.
#[inline]
pub const fn leaf_en_set_reg_for_profile(
    profile: IntrTreeProfile,
    leaf: u32,
) -> Result<u32, IntrError> {
    if (leaf as usize) >= profile.leaf_count {
        return Err(IntrError::LeafOutOfRange(leaf));
    }
    Ok(GA100_CPU_INTR_LEAF_EN_SET_BASE + leaf * 4)
}

/// BAR0 offset of `CPU_INTR_LEAF_EN_CLEAR(leaf)` (`0x00B8_1400 + leaf * 4`, `leaf in 0..16`).
#[inline]
pub const fn leaf_en_clear_reg(leaf: u32) -> Result<u32, IntrError> {
    if (leaf as usize) >= MAX_CPU_INTR_LEAF_COUNT {
        return Err(IntrError::LeafOutOfRange(leaf));
    }
    Ok(GA100_CPU_INTR_LEAF_EN_CLEAR_BASE + leaf * 4)
}

/// Profile-checked BAR0 offset of `CPU_INTR_LEAF_EN_CLEAR(leaf)`.
#[inline]
pub const fn leaf_en_clear_reg_for_profile(
    profile: IntrTreeProfile,
    leaf: u32,
) -> Result<u32, IntrError> {
    if (leaf as usize) >= profile.leaf_count {
        return Err(IntrError::LeafOutOfRange(leaf));
    }
    Ok(GA100_CPU_INTR_LEAF_EN_CLEAR_BASE + leaf * 4)
}

/// BAR0 offset of `CPU_INTR_TOP(top)` (`0x00B8_1600 + top * 4`).
#[inline]
pub const fn top_reg(top: u32) -> Result<u32, IntrError> {
    if (top as usize) >= GA100_CPU_INTR_TOP_COUNT {
        return Err(IntrError::TopOutOfRange(top));
    }
    Ok(GA100_CPU_INTR_TOP_BASE + top * 4)
}

/// BAR0 offset of `CPU_INTR_TOP_EN_SET(top)` (`0x00B8_1608 + top * 4`).
#[inline]
pub const fn top_en_set_reg(top: u32) -> Result<u32, IntrError> {
    if (top as usize) >= GA100_CPU_INTR_TOP_COUNT {
        return Err(IntrError::TopOutOfRange(top));
    }
    Ok(GA100_CPU_INTR_TOP_EN_SET_BASE + top * 4)
}

/// BAR0 offset of `CPU_INTR_TOP_EN_CLEAR(top)` (`0x00B8_1610 + top * 4`).
#[inline]
pub const fn top_en_clear_reg(top: u32) -> Result<u32, IntrError> {
    if (top as usize) >= GA100_CPU_INTR_TOP_COUNT {
        return Err(IntrError::TopOutOfRange(top));
    }
    Ok(GA100_CPU_INTR_TOP_EN_CLEAR_BASE + top * 4)
}

/// Snapshot of enabled pending CPU interrupts across `TOP(0)` and `LEAF(0..16)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingLeaves {
    /// Raw `CPU_INTR_TOP(0)` value masked to the active subtrees (`bits 3:0` GA100, `bits 7:0` GH100/GB202).
    pub top: u32,
    /// Enabled pending vector bitmasks (`LEAF(i) & LEAF_EN_SET(i)`) for `i in 0..16`.
    pub leaves: [u32; MAX_CPU_INTR_LEAF_COUNT],
}

impl PendingLeaves {
    pub const EMPTY: Self = Self {
        top: 0,
        leaves: [0; MAX_CPU_INTR_LEAF_COUNT],
    };

    /// Returns `true` if no enabled leaf interrupt bit is pending.
    pub const fn is_empty(&self) -> bool {
        let mut acc = 0u32;
        let mut i = 0usize;
        while i < MAX_CPU_INTR_LEAF_COUNT {
            acc |= self.leaves[i];
            i += 1;
        }
        acc == 0
    }

    /// Tests whether a specific GPU interrupt vector (`0..512`) is pending in this snapshot.
    pub const fn is_vector_pending(&self, vector: u32) -> bool {
        if vector >= MAX_CPU_INTR_VECTORS {
            return false;
        }
        let leaf = leaf_index(vector) as usize;
        (self.leaves[leaf] & (1u32 << leaf_bit(vector))) != 0
    }

    /// Returns the bitmask of pending vectors inside `leaf` (`0..16`), or 0 if out of range.
    pub const fn leaf_mask(&self, leaf: usize) -> u32 {
        if leaf < MAX_CPU_INTR_LEAF_COUNT {
            self.leaves[leaf]
        } else {
            0
        }
    }
}

/// Enables a single GPU interrupt vector in `CPU_INTR_LEAF_EN_SET` and `CPU_INTR_TOP_EN_SET`,
/// checking bounds against `profile`.
pub fn enable_vector_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    vector: u32,
) -> Result<(), IntrError> {
    profile.validate_vector(vector)?;
    let leaf = leaf_index(vector);
    let bit = leaf_bit(vector);
    let top = top_index(vector);
    let tbit = top_bit(vector);
    io.write32(leaf_en_set_reg_for_profile(profile, leaf)?, 1u32 << bit)?;
    io.write32(top_en_set_reg(top)?, 1u32 << tbit)?;
    Ok(())
}

/// Enables a single GPU interrupt vector (`0..512`) in both `CPU_INTR_LEAF_EN_SET` and
/// `CPU_INTR_TOP_EN_SET`.
pub fn enable_vector<I: RegisterIo>(io: &mut I, vector: u32) -> Result<(), IntrError> {
    enable_vector_for_profile(io, IntrTreeProfile::GH100, vector)
}

/// Disables a single GPU interrupt vector at leaf level (`CPU_INTR_LEAF_EN_CLEAR`),
/// checking bounds against `profile`.
pub fn disable_vector_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    vector: u32,
) -> Result<(), IntrError> {
    profile.validate_vector(vector)?;
    let leaf = leaf_index(vector);
    let bit = leaf_bit(vector);
    io.write32(leaf_en_clear_reg_for_profile(profile, leaf)?, 1u32 << bit)?;
    Ok(())
}

/// Disables a single GPU interrupt vector (`0..512`) at leaf level (`CPU_INTR_LEAF_EN_CLEAR`),
/// preserving sibling vectors in the same 64-vector top subtree.
pub fn disable_vector<I: RegisterIo>(io: &mut I, vector: u32) -> Result<(), IntrError> {
    disable_vector_for_profile(io, IntrTreeProfile::GH100, vector)
}

/// Enables a bitmask of top-level subtrees (`profile.valid_subtree_mask`) via `TOP_EN_SET(0)`.
pub fn enable_top_subtrees_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    subtree_mask: u32,
) -> Result<(), IntrError> {
    let masked = subtree_mask & profile.valid_subtree_mask;
    if masked != 0 {
        io.write32(top_en_set_reg(0)?, masked)?;
    }
    Ok(())
}

/// Enables a bitmask of top-level subtrees (`bits 7:0`) via `TOP_EN_SET(0)`.
pub fn enable_top_subtrees<I: RegisterIo>(io: &mut I, subtree_mask: u32) -> Result<(), IntrError> {
    enable_top_subtrees_for_profile(io, IntrTreeProfile::GH100, subtree_mask)
}

/// Disables a bitmask of top-level subtrees (`profile.valid_subtree_mask`) via `TOP_EN_CLEAR(0)`.
pub fn disable_top_subtrees_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    subtree_mask: u32,
) -> Result<(), IntrError> {
    let masked = subtree_mask & profile.valid_subtree_mask;
    if masked != 0 {
        io.write32(top_en_clear_reg(0)?, masked)?;
    }
    Ok(())
}

/// Disables a bitmask of top-level subtrees (`bits 7:0`) via `TOP_EN_CLEAR(0)`.
pub fn disable_top_subtrees<I: RegisterIo>(io: &mut I, subtree_mask: u32) -> Result<(), IntrError> {
    disable_top_subtrees_for_profile(io, IntrTreeProfile::GH100, subtree_mask)
}

/// Masks every top-level subtree and every implemented leaf register for `profile`
/// (8 leaves on Turing/Ampere/Ada, 16 leaves on Hopper/Blackwell; matches `intrStateUnload_TU102`).
pub fn mask_all_interrupts_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
) -> Result<(), IntrError> {
    io.write32(top_en_clear_reg(0)?, u32::MAX)?;
    let mut leaf = 0u32;
    while (leaf as usize) < profile.leaf_count {
        io.write32(leaf_en_clear_reg_for_profile(profile, leaf)?, u32::MAX)?;
        leaf += 1;
    }
    Ok(())
}

/// Masks every top-level subtree and GA100's 8 leaf registers (`IntrTreeProfile::GA100`).
pub fn mask_all_interrupts<I: RegisterIo>(io: &mut I) -> Result<(), IntrError> {
    mask_all_interrupts_for_profile(io, IntrTreeProfile::GA100)
}

/// Reads `CPU_INTR_TOP(0)` and, for each active subtree in `profile` (`0..4` GA100, `0..8` GH100/GB202),
/// reads its pair of `CPU_INTR_LEAF(i)` masked by `CPU_INTR_LEAF_EN_SET(i)`.
///
/// Safe for hardirq top-half when `io` uses `nv_rs_pci_read32_irq`.
pub fn read_pending_leaves_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
) -> Result<PendingLeaves, IntrError> {
    let raw_top = io.read32(top_reg(0)?)?;
    let active_top = raw_top & profile.valid_subtree_mask;
    let mut out = PendingLeaves::EMPTY;
    out.top = active_top;
    if active_top == 0 {
        return Ok(out);
    }
    let mut subtree = 0u32;
    while (subtree as usize) < profile.subtree_count {
        if (active_top & (1u32 << subtree)) != 0 {
            let first = subtree_leaf_start(subtree);
            let second = subtree_leaf_end(subtree);
            let p0 = io.read32(leaf_reg_for_profile(profile, first)?)?
                & io.read32(leaf_en_set_reg_for_profile(profile, first)?)?;
            let p1 = io.read32(leaf_reg_for_profile(profile, second)?)?
                & io.read32(leaf_en_set_reg_for_profile(profile, second)?)?;
            out.leaves[first as usize] = p0;
            out.leaves[second as usize] = p1;
        }
        subtree += 1;
    }
    Ok(out)
}

/// Reads `CPU_INTR_TOP(0)` and all active subtrees across up to 16 leaves (`0..512` vectors).
pub fn read_pending_leaves<I: RegisterIo>(io: &mut I) -> Result<PendingLeaves, IntrError> {
    read_pending_leaves_for_profile(io, IntrTreeProfile::GH100)
}

/// Outcome of one hardirq top-half pass over the CPU interrupt tree (up to 16 leaves).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopHalfPass {
    /// Non-stall notification bits acknowledged across leaves `0..16` (e.g. leaves 0..1 on GA100,
    /// plus runlist notification leaves 10..11 on Hopper/Blackwell).
    pub nonstall: [u32; MAX_CPU_INTR_LEAF_COUNT],
    /// Every other pending bit, now masked at `LEAF_EN` for the threaded handler.
    pub deferred: [u32; MAX_CPU_INTR_LEAF_COUNT],
}

impl TopHalfPass {
    pub const EMPTY: Self = Self {
        nonstall: [0; MAX_CPU_INTR_LEAF_COUNT],
        deferred: [0; MAX_CPU_INTR_LEAF_COUNT],
    };

    pub fn reset(&mut self) {
        let mut l = 0;
        while l < MAX_CPU_INTR_LEAF_COUNT {
            self.nonstall[l] = core::hint::black_box(0);
            self.deferred[l] = core::hint::black_box(0);
            l += 1;
        }
    }

    pub const fn any_nonstall(&self) -> bool {
        let mut acc = 0u32;
        let mut l = 0usize;
        while l < MAX_CPU_INTR_LEAF_COUNT {
            acc |= self.nonstall[l];
            l += 1;
        }
        acc != 0
    }

    pub const fn any_deferred(&self) -> bool {
        let mut acc = 0u32;
        let mut l = 0usize;
        while l < MAX_CPU_INTR_LEAF_COUNT {
            acc |= self.deferred[l];
            l += 1;
        }
        acc != 0
    }

    pub const fn any_pending(&self) -> bool {
        self.any_nonstall() || self.any_deferred()
    }
}

/// Whether the GPU still answers MMIO: stock checks this before servicing or re-arming
/// (`kgspService_TU102` `API_GPU_ATTACHED_SANITY_CHECK`, `kbifRearmMSI_GM107`
/// `gpuSanityCheckRegisterAccess(pGpu, 0, ...)`). A GPU that fell off the bus reads all-ones,
/// which would make every leaf look pending. `false` if `NV_PMC_BOOT_0` reads `0xffffffff` or
/// cannot be read.
pub fn gpu_responds<I: RegisterIo>(io: &mut I) -> bool {
    matches!(io.read32(NV_PMC_BOOT_0), Ok(v) if v != u32::MAX)
}

/// Profile-aware hardirq top half, modelled on stock `osIsr` (`unix_intr.c`): non-stall
/// notifications in any active leaf (including Hopper/Blackwell runlist notification subtree 5
/// leaves 10..11) are acknowledged locklessly right here, and all remaining pending vectors are
/// masked at `LEAF_EN_CLEAR` for the threaded handler.
pub fn service_top_half_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    nonstall_masks: &[u32; MAX_CPU_INTR_LEAF_COUNT],
    out: &mut TopHalfPass,
) -> Result<(), IntrError> {
    out.reset();
    let pending = read_pending_leaves_for_profile(io, profile)?;
    if pending.is_empty() {
        return Ok(());
    }
    let mut leaf = 0usize;
    while leaf < profile.leaf_count {
        let bits = pending.leaves[leaf];
        if bits != 0 {
            let ns = bits & nonstall_masks[leaf];
            if ns != 0 {
                ack_leaf(io, leaf as u32, ns)?;
                out.nonstall[leaf] = ns;
            }
            let deferred = bits & !ns;
            if deferred != 0 {
                io.write32(leaf_en_clear_reg_for_profile(profile, leaf as u32)?, deferred)?;
                out.deferred[leaf] = deferred;
            }
        }
        leaf += 1;
    }
    Ok(())
}

/// Reads and acknowledges (W1C) pending non-stall interrupt bits for `profile` without
/// touching any deferred/GSP interrupt vectors or `LEAF_EN` enable registers. Safe to invoke
/// from process-context `NV2080_CTRL_CMD_MC_SERVICE_INTERRUPTS` (`0x2080_1702`) alongside an
/// armed hardirq handler.
pub fn service_nonstall_leaves_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    nonstall_masks: &[u32; MAX_CPU_INTR_LEAF_COUNT],
) -> Result<[u32; MAX_CPU_INTR_LEAF_COUNT], IntrError> {
    let mut acked = [0u32; MAX_CPU_INTR_LEAF_COUNT];
    let mut leaf = 0usize;
    while leaf < profile.leaf_count {
        let mask = nonstall_masks[leaf];
        if mask != 0 {
            let reg = leaf_reg_for_profile(profile, leaf as u32)?;
            let raw = io.read32(reg)?;
            if raw == u32::MAX {
                return Err(IntrError::IoFailed(-5));
            }
            let ns = raw & mask;
            if ns != 0 {
                ack_leaf(io, leaf as u32, ns)?;
                acked[leaf] = ns;
            }
        }
        leaf += 1;
    }
    Ok(acked)
}

/// GA100 compatibility wrapper for [`service_top_half_for_profile`] with leaves 0..1 non-stall masks.
pub fn service_top_half<I: RegisterIo>(
    io: &mut I,
    nonstall_masks: [u32; 2],
    out: &mut TopHalfPass,
) -> Result<(), IntrError> {
    let mut full = [0u32; MAX_CPU_INTR_LEAF_COUNT];
    full[0] = nonstall_masks[0];
    full[1] = nonstall_masks[1];
    service_top_half_for_profile(io, IntrTreeProfile::GA100, &full, out)
}

/// Re-enables (`LEAF_EN_SET`) vectors the top half deferred and the bottom half has serviced,
/// bounded by `profile.leaf_count`.
pub fn reenable_leaf_bits_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    bits: &[u32; MAX_CPU_INTR_LEAF_COUNT],
) -> Result<(), IntrError> {
    let mut leaf = 0usize;
    while leaf < profile.leaf_count {
        if bits[leaf] != 0 {
            io.write32(leaf_en_set_reg_for_profile(profile, leaf as u32)?, bits[leaf])?;
        }
        leaf += 1;
    }
    Ok(())
}

/// Re-enables (`LEAF_EN_SET`) deferred vectors across up to 16 leaves.
pub fn reenable_leaf_bits<I: RegisterIo>(
    io: &mut I,
    bits: &[u32; MAX_CPU_INTR_LEAF_COUNT],
) -> Result<(), IntrError> {
    reenable_leaf_bits_for_profile(io, IntrTreeProfile::GH100, bits)
}

/// Acknowledges (write-1-to-clear) latched interrupt bits in `CPU_INTR_LEAF(leaf)`.
pub fn ack_leaf<I: RegisterIo>(io: &mut I, leaf: u32, mask: u32) -> Result<(), IntrError> {
    let reg = leaf_reg(leaf)?;
    if mask != 0 {
        io.write32(reg, mask)?;
    }
    Ok(())
}

/// Acknowledges a single GPU interrupt vector (`0..512`) in `CPU_INTR_LEAF` (`intrClearLeafVector_TU102`).
pub fn ack_vector<I: RegisterIo>(io: &mut I, vector: u32) -> Result<(), IntrError> {
    if vector >= MAX_CPU_INTR_VECTORS {
        return Err(IntrError::VectorOutOfRange(vector));
    }
    ack_leaf(io, leaf_index(vector), 1u32 << leaf_bit(vector))
}

/// Re-arms Turing/Ampere/Ada MSI delivery by writing 0 to `0x0008_8704` (`NV_PCFG + NV_XVE_CYA_2`),
/// matching `kbifRearmMSI_GM107` (active HAL when `USE_CONFIG_SPACE_TO_REARM_MSI == NV_TRUE`).
pub fn rearm_msi_0x88704<I: RegisterIo>(io: &mut I) -> Result<(), IntrError> {
    io.write32(GA100_MSI_REARM_REG, 0)
}

/// Checks whether MSI is enabled in hardware on Turing/Ampere/Ada (`NV_PCFG + NV_XVE_MSI_CTRL` bit 16).
pub fn is_msi_enabled_in_hw<I: RegisterIo>(io: &mut I) -> Result<bool, IntrError> {
    let val = io.read32(GA100_XVE_MSI_CTRL_REG)?;
    Ok((val & GA100_XVE_MSI_CTRL_ENABLE_BIT) != 0)
}

/// Tests `NV_EP_PCFG_GPU_MSI_64_HEADER_MSI_ENABLE` (bit 16 of PCI config offset `0x48`)
/// for Hopper/Blackwell (`kernel_bif_gh100.c:65-88`).
#[inline]
pub const fn is_msi_enabled_in_pcfg_header(msi_64_header: u32) -> bool {
    (msi_64_header & GH100_PCFG_MSI_64_HEADER_ENABLE_BIT) != 0
}

/// Architecture-safe MSI-enabled check: prefers Linux `pdev->msi_enabled` when available,
/// otherwise reads `NV_XVE_MSI_CTRL` (`0x0008_8068`) on Turing/Ampere/Ada or
/// `NV_EP_PCFGM + NV_EP_PCFG_GPU_MSI_64_HEADER` (`0x0009_2048`) on Hopper/Blackwell.
/// Never touches legacy `0x0008_8xxx` on Hopper/Blackwell.
pub fn is_msi_enabled_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    pdev_msi_enabled: Option<bool>,
) -> Result<bool, IntrError> {
    if let Some(enabled) = pdev_msi_enabled {
        return Ok(enabled);
    }
    match profile.msi_rearm {
        MsiRearmMode::ConfigSpace0x88704 => is_msi_enabled_in_hw(io),
        MsiRearmMode::TopLevelRetrigger => {
            let val = io.read32(GH100_EP_PCFGM_MSI_64_HEADER_REG)?;
            Ok(is_msi_enabled_in_pcfg_header(val))
        }
    }
}

/// Retriggers top-level MSI / MSI-X delivery for `subtree_mask` (`intrRetriggerTopLevel_TU102`):
/// writes `CPU_INTR_TOP_EN_CLEAR(0)` (`0x00B8_1610`) then `CPU_INTR_TOP_EN_SET(0)` (`0x00B8_1608`)
/// so any pending armed subtree transitions `0 -> 1` and emits a fresh edge MSI.
pub fn retrigger_top_level_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    subtree_mask: u32,
) -> Result<(), IntrError> {
    let masked = subtree_mask & profile.valid_subtree_mask;
    if masked != 0 {
        io.write32(top_en_clear_reg(0)?, masked)?;
        io.write32(top_en_set_reg(0)?, masked)?;
    }
    Ok(())
}

/// Retriggers top-level MSI-X / Hopper-Blackwell MSI delivery across subtrees `0..7`
/// (`intrRetriggerTopLevel_TU102`: write `TOP_EN_CLEAR(0)` then `TOP_EN_SET(0)`).
pub fn retrigger_msix_top_subtrees<I: RegisterIo>(
    io: &mut I,
    subtree_mask: u32,
) -> Result<(), IntrError> {
    retrigger_top_level_for_profile(io, IntrTreeProfile::GH100, subtree_mask)
}

/// Re-arms edge MSI delivery for `profile` (`kbifCheckAndRearmMSI_IMPL`, `kernel_bif.c:516-529`):
/// - Turing/Ampere/Ada: writes 0 to `0x0008_8704` (`NV_XVE_CYA_2`).
/// - Hopper/Blackwell: calls `intrRetriggerTopLevel` (`0x00B8_1610` clear then `0x00B8_1608` set)
///   for `armed_subtree_mask` without touching legacy `NV_XVE` (`0x0008_8xxx`).
pub fn rearm_msi_for_profile<I: RegisterIo>(
    io: &mut I,
    profile: IntrTreeProfile,
    armed_subtree_mask: u32,
) -> Result<(), IntrError> {
    match profile.msi_rearm {
        MsiRearmMode::ConfigSpace0x88704 => rearm_msi_0x88704(io),
        MsiRearmMode::TopLevelRetrigger => {
            retrigger_top_level_for_profile(io, profile, armed_subtree_mask)
        }
    }
}

/// Reads `NV_PGSP_FALCON_IRQSTAT` (`0x0011_0008`) and, if `SWGEN0` (bit 6) is set,
/// clears `SWGEN0` in `NV_PGSP_FALCON_IRQSCLR` (`0x0011_0004`) BEFORE the caller
/// drains `statQueue` (matching `kgspService_TU102` edge-clear ordering).
///
/// Returns the raw `IRQSTAT` snapshot so callers can also detect `HALT` (bit 4).
pub fn ack_gsp_falcon_swgen0<I: RegisterIo>(io: &mut I) -> Result<u32, IntrError> {
    let irqstat = io.read32(GA100_PGSP_FALCON_IRQSTAT)?;
    if (irqstat & GA100_FALCON_IRQ_SWGEN0_BIT) != 0 {
        io.write32(GA100_PGSP_FALCON_IRQSCLR, GA100_FALCON_IRQ_SWGEN0_BIT)?;
    }
    Ok(irqstat)
}

/// Acknowledges one GSP-vector interrupt in stock order, independent of any RPC session:
/// clear the latched CPU leaf (`intrClearLeafVector_TU102`), then in `NV_PGSP_FALCON_IRQSCLR`
/// clear `HALT` and `SWGEN0` if set (`kgspService_TU102`, before draining). Returns the
/// `IRQSTAT` snapshot taken before clearing.
pub fn ack_gsp_interrupt<I: RegisterIo>(io: &mut I, gsp_vector: u32) -> Result<u32, IntrError> {
    ack_vector(io, gsp_vector)?;
    let irqstat = io.read32(GA100_PGSP_FALCON_IRQSTAT)?;
    let clear = irqstat & (GA100_FALCON_IRQ_HALT_BIT | GA100_FALCON_IRQ_SWGEN0_BIT);
    if clear != 0 {
        io.write32(GA100_PGSP_FALCON_IRQSCLR, clear)?;
    }
    Ok(irqstat)
}

/// One storm-guard step for an interrupt vector: returns the new count of consecutive passes
/// without progress and whether the vector must now be masked (`threshold` reached).
#[inline]
pub const fn storm_guard_step(idle_passes: u32, progress: bool, threshold: u32) -> (u32, bool) {
    if progress {
        return (0, false);
    }
    let n = idle_passes.saturating_add(1);
    (n, n >= threshold)
}

/// Retriggers GSP Falcon level/edge interrupt forwarding after draining `statQueue`
/// (`kflcnIntrRetrigger_GA100`: writes 1 to `0x0011_03e8`).
pub fn retrigger_gsp_falcon_intr<I: RegisterIo>(io: &mut I) -> Result<(), IntrError> {
    io.write32(
        GA100_PGSP_FALCON_INTR_RETRIGGER_0,
        GA100_FALCON_INTR_RETRIGGER_TRUE,
    )
}

// ============================================================================
// 7. GA100 0x00B8_3008 MMU Fault-Buffer Register Helpers
// ============================================================================

/// Selector for GA100's two virtual-function MMU fault buffers (`tu102/dev_vm.h:69-70`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum FaultBufferKind {
    /// Non-replayable fault buffer (`index = 0`, base `0x00B8_3000`, GET `0x00B8_3008`).
    NonReplayable = 0,
    /// Replayable fault buffer (`index = 1`, base `0x00B8_3020`, GET `0x00B8_3028`).
    Replayable = 1,
}

impl FaultBufferKind {
    #[inline]
    pub const fn lo_reg(self) -> u32 {
        GA100_NONREPLAYABLE_FAULT_LO + (self as u32) * GA100_FAULT_BUFFER_STRIDE
    }

    #[inline]
    pub const fn hi_reg(self) -> u32 {
        GA100_NONREPLAYABLE_FAULT_HI + (self as u32) * GA100_FAULT_BUFFER_STRIDE
    }

    #[inline]
    pub const fn get_reg(self) -> u32 {
        GA100_NONREPLAYABLE_FAULT_GET + (self as u32) * GA100_FAULT_BUFFER_STRIDE
    }

    #[inline]
    pub const fn put_reg(self) -> u32 {
        GA100_NONREPLAYABLE_FAULT_PUT + (self as u32) * GA100_FAULT_BUFFER_STRIDE
    }

    #[inline]
    pub const fn size_reg(self) -> u32 {
        GA100_NONREPLAYABLE_FAULT_SIZE + (self as u32) * GA100_FAULT_BUFFER_STRIDE
    }
}

/// Decoded GA100 MMU fault buffer GET or PUT register value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultPointerReg {
    pub ptr: u32,
    pub getptr_corrupted: bool,
    pub overflow: bool,
}

impl FaultPointerReg {
    #[inline]
    pub const fn from_raw(raw: u32) -> Self {
        Self {
            ptr: raw & FAULT_BUFFER_PTR_MASK,
            getptr_corrupted: (raw & FAULT_BUFFER_GETPTR_CORRUPTED_BIT) != 0,
            overflow: (raw & FAULT_BUFFER_OVERFLOW_BIT) != 0,
        }
    }
}

/// Reads the 20-bit `GET` index from `0x00B8_3008` (non-replayable) or `0x00B8_3028`
/// (replayable), matching `kgmmuReadFaultBufferGetPtr_TU102`.
pub fn read_get<I: RegisterIo>(io: &mut I, kind: FaultBufferKind) -> Result<u32, IntrError> {
    let raw = io.read32(kind.get_reg())?;
    Ok(raw & FAULT_BUFFER_PTR_MASK)
}

/// Reads `GET` together with sticky `OVERFLOW` (bit 31) and `GETPTR_CORRUPTED` (bit 30).
pub fn read_get_raw<I: RegisterIo>(
    io: &mut I,
    kind: FaultBufferKind,
) -> Result<FaultPointerReg, IntrError> {
    let raw = io.read32(kind.get_reg())?;
    Ok(FaultPointerReg::from_raw(raw))
}

/// Reads the 20-bit `PUT` index from `0x00B8_300c` (non-replayable) or `0x00B8_302c`
/// (replayable), matching `kgmmuReadFaultBufferPutPtr_TU102`.
pub fn read_put<I: RegisterIo>(io: &mut I, kind: FaultBufferKind) -> Result<u32, IntrError> {
    let raw = io.read32(kind.put_reg())?;
    Ok(raw & FAULT_BUFFER_PTR_MASK)
}

/// Reads `PUT` together with `OVERFLOW` (bit 31) and `GETPTR_CORRUPTED` (bit 30).
pub fn read_put_raw<I: RegisterIo>(
    io: &mut I,
    kind: FaultBufferKind,
) -> Result<FaultPointerReg, IntrError> {
    let raw = io.read32(kind.put_reg())?;
    Ok(FaultPointerReg::from_raw(raw))
}

/// Writes the updated `GET` pointer using exact `kgmmuWriteFaultBufferGetPtr_TU102`
/// semantics:
/// - `Replayable` (`0x00B8_3028`): two writes. First writes `ptr` alone so HW sees
///   free space before clearing overflow; second writes
///   `ptr | OVERFLOW_CLEAR | GETPTR_CORRUPTED_CLEAR` to avoid re-latching overflow on
///   a same-cycle arriving fault.
/// - `NonReplayable` (`0x00B8_3008`): single write with `OVERFLOW` and
///   `GETPTR_CORRUPTED` masked to 0 so W1C status flags are preserved.
pub fn write_get<I: RegisterIo>(
    io: &mut I,
    kind: FaultBufferKind,
    get_index: u32,
) -> Result<(), IntrError> {
    let ptr = get_index & FAULT_BUFFER_PTR_MASK;
    let reg = kind.get_reg();
    match kind {
        FaultBufferKind::Replayable => {
            io.write32(reg, ptr)?;
            let clear = ptr | FAULT_BUFFER_OVERFLOW_BIT | FAULT_BUFFER_GETPTR_CORRUPTED_BIT;
            io.write32(reg, clear)?;
        }
        FaultBufferKind::NonReplayable => {
            io.write32(reg, ptr)?;
        }
    }
    Ok(())
}

/// Reads `MMU_FAULT_BUFFER_SIZE` (`0x00B8_3010` / `0x00B8_3030`).
pub fn read_fault_buffer_size<I: RegisterIo>(
    io: &mut I,
    kind: FaultBufferKind,
) -> Result<u32, IntrError> {
    io.read32(kind.size_reg())
}

/// Checks if a non-replayable MMU fault interrupt is pending in `CPU_INTR_LEAF`
/// (`kgmmuIsNonReplayableFaultPending_TU102`; default GA100 vector is `132`).
pub fn is_nonreplayable_fault_pending<I: RegisterIo>(
    io: &mut I,
    vector: u32,
) -> Result<bool, IntrError> {
    if vector >= MAX_CPU_INTR_VECTORS {
        return Err(IntrError::VectorOutOfRange(vector));
    }
    let pending = io.read32(leaf_reg(leaf_index(vector))?)?;
    Ok((pending & (1u32 << leaf_bit(vector))) != 0)
}

/// Clears the latched non-replayable MMU fault interrupt bit in `CPU_INTR_LEAF`
/// (`kgmmuClearNonReplayableFaultIntr_TU102`).
pub fn clear_nonreplayable_fault_intr<I: RegisterIo>(
    io: &mut I,
    vector: u32,
) -> Result<(), IntrError> {
    ack_vector(io, vector)
}

/// Maps an `MC_ENGINE_IDX_*` engine identifier to its `NV2080_NOTIFIERS_*` subdevice
/// notification index (`cl2080_notification.h`), matching `eventGetEngineTypeFromSubNotifyIndex`.
#[inline]
pub const fn notifier_index_for_mc_engine(engine_idx: u16) -> Option<u32> {
    if engine_idx == mc_engine_idx::GR0 {
        return Some(12); // NV2080_NOTIFIERS_GR0
    }
    if engine_idx > mc_engine_idx::GR0 && engine_idx <= mc_engine_idx::GR7 {
        return Some(146 + (engine_idx - (mc_engine_idx::GR0 + 1)) as u32); // NV2080_NOTIFIERS_GR1..7
    }
    if engine_idx >= mc_engine_idx::CE0 && engine_idx <= mc_engine_idx::CE0 + 9 {
        return Some(23 + (engine_idx - mc_engine_idx::CE0) as u32); // NV2080_NOTIFIERS_CE0..9
    }
    if engine_idx >= mc_engine_idx::CE0 + 10 && engine_idx <= mc_engine_idx::CE19 {
        return Some(166 + (engine_idx - (mc_engine_idx::CE0 + 10)) as u32); // NV2080_NOTIFIERS_CE10..19
    }
    if engine_idx >= mc_engine_idx::NVDEC0 && engine_idx <= mc_engine_idx::NVDEC7 {
        return Some(14 + (engine_idx - mc_engine_idx::NVDEC0) as u32); // NV2080_NOTIFIERS_NVDEC0..7
    }
    if engine_idx == mc_engine_idx::FIFO
        || (engine_idx >= mc_engine_idx::ESCHED_BASE
            && engine_idx < mc_engine_idx::ESCHED_BASE + mc_engine_idx::ESCHED_COUNT)
    {
        return Some(35); // NV2080_NOTIFIERS_FIFO_EVENT_MTHD
    }
    None
}

// ============================================================================
// 8. Compile-Time Kernel Stack Gate Assertions (All Structs <= 256 B)
// ============================================================================

const _: () = {
    assert!(size_of::<Ga100IntrVectorTable>() <= 320);
    assert!(size_of::<NotificationVector>() <= 256);
    assert!(size_of::<PendingLeaves>() <= 128);
    assert!(size_of::<TopHalfPass>() <= 128);
    assert!(size_of::<IntrTreeProfile>() <= 32);
    assert!(size_of::<PostEventHeader>() <= 256);
    assert!(size_of::<RcTriggeredHeader>() <= 256);
    assert!(size_of::<FaultPointerReg>() <= 256);
    assert!(size_of::<IntrError>() <= 256);
};

// ============================================================================
// 9. Unit Tests (Pure Mock Register Bank + Wire Codec Verification)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Pure in-memory mock BAR0 register bank recording every read/write operation.
    struct MockGa100Regs {
        profile: IntrTreeProfile,
        leaf_status: [u32; MAX_CPU_INTR_LEAF_COUNT],
        leaf_en: [u32; MAX_CPU_INTR_LEAF_COUNT],
        top_en: u32,
        msi_ctrl: u32,
        ep_pcfgm_msi_header: u32,
        msi_rearm_writes: u32,
        xve_access_count: u32,
        gsp_irqstat: u32,
        gsp_retriggers: u32,
        fb_get: [u32; 2],
        fb_put: [u32; 2],
        fb_size: [u32; 2],
        boot0: u32,
        /// Ordered log of `(offset, value)` writes for sequence verification.
        writes: [(u32, u32); 128],
        write_count: usize,
    }

    impl MockGa100Regs {
        fn new() -> Self {
            Self::for_profile(IntrTreeProfile::GA100)
        }

        fn new_gb202() -> Self {
            let mut regs = Self::for_profile(IntrTreeProfile::GH100);
            regs.boot0 = 0x1b20_00a1;
            regs
        }

        fn for_profile(profile: IntrTreeProfile) -> Self {
            Self {
                profile,
                leaf_status: [0; MAX_CPU_INTR_LEAF_COUNT],
                leaf_en: [0; MAX_CPU_INTR_LEAF_COUNT],
                top_en: 0,
                msi_ctrl: GA100_XVE_MSI_CTRL_ENABLE_BIT,
                ep_pcfgm_msi_header: GH100_PCFG_MSI_64_HEADER_ENABLE_BIT,
                msi_rearm_writes: 0,
                xve_access_count: 0,
                gsp_irqstat: 0,
                gsp_retriggers: 0,
                fb_get: [0; 2],
                fb_put: [0; 2],
                fb_size: [0; 2],
                boot0: 0x1700_00a1,
                writes: [(0, 0); 128],
                write_count: 0,
            }
        }

        fn record_write(&mut self, offset: u32, value: u32) {
            if self.write_count < self.writes.len() {
                self.writes[self.write_count] = (offset, value);
                self.write_count += 1;
            }
        }

        fn computed_top(&self) -> u32 {
            let mut top = 0u32;
            for subtree in 0..self.profile.subtree_count {
                let l0 = self.leaf_status[subtree * 2] & self.leaf_en[subtree * 2];
                let l1 = self.leaf_status[subtree * 2 + 1] & self.leaf_en[subtree * 2 + 1];
                if (l0 | l1) != 0 && (self.top_en & (1u32 << subtree)) != 0 {
                    top |= 1u32 << subtree;
                }
            }
            top
        }

        fn raise_vector(&mut self, vector: u32) {
            let leaf = leaf_index(vector) as usize;
            self.leaf_status[leaf] |= 1u32 << leaf_bit(vector);
        }
    }

    impl RegisterIo for MockGa100Regs {
        fn read32(&mut self, offset: u32) -> Result<u32, IntrError> {
            if (NV_PCFG_BASE..NV_PCFG_BASE + 0x1000).contains(&offset) {
                self.xve_access_count += 1;
                if !self.profile.uses_config_space_msi_rearm() {
                    return Err(IntrError::IoFailed(-5));
                }
            }
            if offset >= GA100_CPU_INTR_LEAF_BASE
                && offset < GA100_CPU_INTR_LEAF_BASE + (self.profile.leaf_count as u32) * 4
                && (offset & 3) == 0
            {
                let idx = ((offset - GA100_CPU_INTR_LEAF_BASE) / 4) as usize;
                return Ok(self.leaf_status[idx]);
            }
            if offset >= GA100_CPU_INTR_LEAF_EN_SET_BASE
                && offset
                    < GA100_CPU_INTR_LEAF_EN_SET_BASE + (self.profile.leaf_count as u32) * 4
                && (offset & 3) == 0
            {
                let idx = ((offset - GA100_CPU_INTR_LEAF_EN_SET_BASE) / 4) as usize;
                return Ok(self.leaf_en[idx]);
            }
            match offset {
                NV_PMC_BOOT_0 => Ok(self.boot0),
                GA100_CPU_INTR_TOP_BASE => Ok(self.computed_top()),
                GA100_CPU_INTR_TOP_EN_SET_BASE => Ok(self.top_en),
                GA100_XVE_MSI_CTRL_REG => Ok(self.msi_ctrl),
                GH100_EP_PCFGM_MSI_64_HEADER_REG => Ok(self.ep_pcfgm_msi_header),
                GA100_PGSP_FALCON_IRQSTAT => Ok(self.gsp_irqstat),
                GA100_NONREPLAYABLE_FAULT_GET => Ok(self.fb_get[0]),
                GA100_NONREPLAYABLE_FAULT_PUT => Ok(self.fb_put[0]),
                GA100_NONREPLAYABLE_FAULT_SIZE => Ok(self.fb_size[0]),
                GA100_REPLAYABLE_FAULT_GET => Ok(self.fb_get[1]),
                GA100_REPLAYABLE_FAULT_PUT => Ok(self.fb_put[1]),
                GA100_REPLAYABLE_FAULT_SIZE => Ok(self.fb_size[1]),
                _ => Err(IntrError::IoFailed(-22)),
            }
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), IntrError> {
            self.record_write(offset, value);
            if (NV_PCFG_BASE..NV_PCFG_BASE + 0x1000).contains(&offset) {
                self.xve_access_count += 1;
                if !self.profile.uses_config_space_msi_rearm() {
                    return Err(IntrError::IoFailed(-5));
                }
            }
            if offset >= GA100_CPU_INTR_LEAF_BASE
                && offset < GA100_CPU_INTR_LEAF_BASE + (self.profile.leaf_count as u32) * 4
                && (offset & 3) == 0
            {
                let idx = ((offset - GA100_CPU_INTR_LEAF_BASE) / 4) as usize;
                // Write-1-to-clear.
                self.leaf_status[idx] &= !value;
                return Ok(());
            }
            if offset >= GA100_CPU_INTR_LEAF_EN_SET_BASE
                && offset
                    < GA100_CPU_INTR_LEAF_EN_SET_BASE + (self.profile.leaf_count as u32) * 4
                && (offset & 3) == 0
            {
                let idx = ((offset - GA100_CPU_INTR_LEAF_EN_SET_BASE) / 4) as usize;
                self.leaf_en[idx] |= value;
                return Ok(());
            }
            if offset >= GA100_CPU_INTR_LEAF_EN_CLEAR_BASE
                && offset
                    < GA100_CPU_INTR_LEAF_EN_CLEAR_BASE + (self.profile.leaf_count as u32) * 4
                && (offset & 3) == 0
            {
                let idx = ((offset - GA100_CPU_INTR_LEAF_EN_CLEAR_BASE) / 4) as usize;
                self.leaf_en[idx] &= !value;
                return Ok(());
            }
            match offset {
                GA100_CPU_INTR_TOP_EN_SET_BASE => {
                    self.top_en |= value & self.profile.valid_subtree_mask;
                    Ok(())
                }
                GA100_CPU_INTR_TOP_EN_CLEAR_BASE => {
                    self.top_en &= !value;
                    Ok(())
                }
                GA100_MSI_REARM_REG => {
                    self.msi_rearm_writes += 1;
                    Ok(())
                }
                GA100_PGSP_FALCON_IRQSCLR => {
                    self.gsp_irqstat &= !value;
                    Ok(())
                }
                GA100_PGSP_FALCON_INTR_RETRIGGER_0 => {
                    self.gsp_retriggers += 1;
                    Ok(())
                }
                GA100_NONREPLAYABLE_FAULT_GET => {
                    // Bits 31:30 are W1C, bits 19:0 are RW PTR.
                    let cleared = self.fb_get[0] & !(value & 0xc000_0000);
                    self.fb_get[0] = (cleared & 0xc000_0000) | (value & FAULT_BUFFER_PTR_MASK);
                    Ok(())
                }
                GA100_REPLAYABLE_FAULT_GET => {
                    let cleared = self.fb_get[1] & !(value & 0xc000_0000);
                    self.fb_get[1] = (cleared & 0xc000_0000) | (value & FAULT_BUFFER_PTR_MASK);
                    Ok(())
                }
                _ => Err(IntrError::IoFailed(-22)),
            }
        }
    }

    fn write_entry(
        buf: &mut [u8],
        slot: usize,
        engine_idx: u16,
        pmc_mask: u32,
        vector_stall: u32,
        vector_nonstall: u32,
    ) {
        let off = INTR_KERNEL_TABLE_ENTRIES_OFFSET + slot * INTR_KERNEL_TABLE_ENTRY_BYTES;
        buf[off..off + 2].copy_from_slice(&engine_idx.to_le_bytes());
        buf[off + 2..off + 4].copy_from_slice(&0u16.to_le_bytes());
        buf[off + 4..off + 8].copy_from_slice(&pmc_mask.to_le_bytes());
        buf[off + 8..off + 12].copy_from_slice(&vector_stall.to_le_bytes());
        buf[off + 12..off + 16].copy_from_slice(&vector_nonstall.to_le_bytes());
    }

    #[test]
    fn structs_respect_kernel_stack_budget() {
        assert!(size_of::<Ga100IntrVectorTable>() <= 320);
        assert!(size_of::<PendingLeaves>() <= 128);
        assert!(size_of::<TopHalfPass>() <= 128);
        assert!(size_of::<PostEventHeader>() <= 32);
        assert!(size_of::<RcTriggeredHeader>() <= 48);
    }

    #[test]
    fn encode_and_decode_0x2080_0a5c_ga100_table() {
        let mut buf = [0xAAu8; INTR_KERNEL_TABLE_PARAMS_BYTES];
        assert_eq!(
            encode_get_kernel_table_request(&mut buf[..INTR_KERNEL_TABLE_PARAMS_BYTES - 1]),
            Err(IntrError::BufferTooSmall)
        );
        assert_eq!(
            encode_get_kernel_table_request(&mut buf),
            Ok(INTR_KERNEL_TABLE_PARAMS_BYTES)
        );
        assert!(buf.iter().all(|&b| b == 0));

        // Populate a realistic GA100 580.178.04 interrupt table.
        buf[0..4].copy_from_slice(&7u32.to_le_bytes());
        write_entry(
            &mut buf,
            0,
            mc_engine_idx::GSP,
            0,
            234, // leaf 7 bit 10, subtree 3
            NV_INTR_VECTOR_INVALID,
        );
        write_entry(
            &mut buf,
            1,
            mc_engine_idx::REPLAYABLE_FAULT,
            0,
            GA100_DEFAULT_REPLAYABLE_FAULT_VECTOR, // 64: leaf 2 bit 0, subtree 1
            NV_INTR_VECTOR_INVALID,
        );
        write_entry(
            &mut buf,
            2,
            mc_engine_idx::ACCESS_CNTR,
            0,
            65, // leaf 2 bit 1, subtree 1
            NV_INTR_VECTOR_INVALID,
        );
        write_entry(
            &mut buf,
            3,
            mc_engine_idx::NON_REPLAYABLE_FAULT,
            0,
            GA100_DEFAULT_NONREPLAYABLE_FAULT_VECTOR, // 132: leaf 4 bit 4, subtree 2
            NV_INTR_VECTOR_INVALID,
        );
        write_entry(
            &mut buf,
            4,
            mc_engine_idx::GR0,
            0,
            192, // leaf 6 bit 0, subtree 3
            0,   // leaf 0 bit 0, subtree 0
        );
        write_entry(
            &mut buf,
            5,
            mc_engine_idx::CE0,
            0,
            194, // leaf 6 bit 2, subtree 3
            2,   // leaf 0 bit 2, subtree 0
        );
        write_entry(
            &mut buf,
            6,
            mc_engine_idx::CE1,
            0,
            195, // leaf 6 bit 3, subtree 3
            3,   // leaf 0 bit 3, subtree 0
        );

        // Subtree maps at GCC-verified offset 0x0808 (after 4-byte alignment pad at 0x0804).
        let subtrees: [u64; INTR_CATEGORY_COUNT] = [
            1u64 << 3, // DEFAULT -> subtree 3
            1u64 << 3, // ESCHED_DRIVEN_ENGINE -> subtree 3
            1u64 << 0, // ESCHED_DRIVEN_ENGINE_NOTIFICATION -> subtree 0
            1u64 << 3, // RUNLIST -> subtree 3
            1u64 << 0, // RUNLIST_NOTIFICATION -> subtree 0
            1u64 << 1, // UVM_OWNED -> subtree 1
            1u64 << 2, // UVM_SHARED -> subtree 2
        ];
        for (i, &mask) in subtrees.iter().enumerate() {
            let off = INTR_KERNEL_TABLE_SUBTREE_MAP_OFFSET + i * 8;
            buf[off..off + 8].copy_from_slice(&mask.to_le_bytes());
        }

        let decoded = decode_get_kernel_table_reply(&buf).unwrap();
        assert_eq!(decoded.table_len, 7);
        assert_eq!(decoded.gsp_msgq_vector, 234);
        assert!(decoded.has_valid_gsp_vector());
        assert_eq!(decoded.replayable_fault_vector, 64);
        assert_eq!(decoded.access_cntr_vector, 65);
        assert_eq!(decoded.nonreplayable_fault_vector, 132);
        assert_eq!(decoded.nonstall_vector, 0);
        assert_eq!(decoded.notification_count, 3);
        assert!(!decoded.notification_truncated);
        assert_eq!(
            decoded.notification_slice(),
            &[
                NotificationVector {
                    engine_idx: mc_engine_idx::GR0,
                    vector: 0,
                },
                NotificationVector {
                    engine_idx: mc_engine_idx::CE0,
                    vector: 2,
                },
                NotificationVector {
                    engine_idx: mc_engine_idx::CE1,
                    vector: 3,
                },
            ]
        );
        assert_eq!(decoded.engine_for_notification_vector(2), Some(mc_engine_idx::CE0));
        assert_eq!(decoded.engine_for_notification_vector(9), None);
        assert_eq!(decoded.subtree_map, subtrees);
        assert_eq!(decoded.nonstall_subtree_mask(), 1u64 << 0);
        assert_eq!(decoded.uvm_subtree_mask(), (1u64 << 1) | (1u64 << 2));
        assert_eq!(decoded.stall_subtree_mask(), 1u64 << 3);

        // Verify precomputed leaf masks.
        assert_eq!(decoded.nonstall_leaf_masks[0], (1 << 0) | (1 << 2) | (1 << 3));
        assert_eq!(decoded.stall_leaf_masks[2], (1 << 0) | (1 << 1));
        assert_eq!(decoded.stall_leaf_masks[4], 1 << 4);
        assert_eq!(decoded.stall_leaf_masks[6], (1 << 0) | (1 << 2) | (1 << 3));
        assert_eq!(decoded.stall_leaf_masks[7], 1 << 10);
    }

    #[test]
    fn decode_0x2080_0a5c_rejects_bad_lengths_and_supports_cpu_fault_fallback() {
        let mut buf = [0u8; INTR_KERNEL_TABLE_PARAMS_BYTES];
        buf[0..4].copy_from_slice(&129u32.to_le_bytes());
        assert_eq!(
            decode_get_kernel_table_reply(&buf),
            Err(IntrError::InvalidTableLen(129))
        );
        assert_eq!(
            decode_get_kernel_table_reply(&buf[..100]),
            Err(IntrError::BufferTooSmall)
        );

        // Fallback to REPLAYABLE_FAULT_CPU (166) and NON_REPLAYABLE_FAULT_CPU (167).
        buf[0..4].copy_from_slice(&2u32.to_le_bytes());
        write_entry(
            &mut buf,
            0,
            mc_engine_idx::REPLAYABLE_FAULT_CPU,
            0,
            70,
            NV_INTR_VECTOR_INVALID,
        );
        write_entry(
            &mut buf,
            1,
            mc_engine_idx::NON_REPLAYABLE_FAULT_CPU,
            0,
            135,
            NV_INTR_VECTOR_INVALID,
        );
        let decoded = decode_get_kernel_table_reply(&buf).unwrap();
        assert_eq!(decoded.replayable_fault_vector, 70);
        assert_eq!(decoded.nonreplayable_fault_vector, 135);
    }

    #[test]
    fn decode_post_event_and_rc_triggered_headers() {
        let mut pe = [0u8; 37];
        pe[0x00..0x04].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
        pe[0x04..0x08].copy_from_slice(&0xbeef_0010u32.to_le_bytes());
        pe[0x08..0x0c].copy_from_slice(&0x0000_0005u32.to_le_bytes());
        pe[0x0c..0x10].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        pe[0x10..0x12].copy_from_slice(&0x0042u16.to_le_bytes());
        pe[0x14..0x18].copy_from_slice(&0u32.to_le_bytes());
        pe[0x18..0x1c].copy_from_slice(&8u32.to_le_bytes());
        pe[0x1c] = 1;
        pe[0x1d..0x25].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);

        let hdr = PostEventHeader::decode(&pe).unwrap();
        assert_eq!(hdr.h_client, 0xc1d0_0001);
        assert_eq!(hdr.h_event, 0xbeef_0010);
        assert_eq!(hdr.notify_index, 5);
        assert_eq!(hdr.data, 0x1234_5678);
        assert_eq!(hdr.info16, 0x0042);
        assert_eq!(hdr.status, 0);
        assert_eq!(hdr.event_data_size, 8);
        assert!(hdr.b_notify_list);
        assert_eq!(hdr.event_data(&pe), Some(&[1, 2, 3, 4, 5, 6, 7, 8][..]));

        let mut rc = [0u8; RPC_RC_TRIGGERED_STRUCT_BYTES];
        rc[0x00..0x04].copy_from_slice(&1u32.to_le_bytes()); // GR0
        rc[0x04..0x08].copy_from_slice(&7u32.to_le_bytes()); // chid
        rc[0x08..0x0c].copy_from_slice(&2u32.to_le_bytes()); // gfid
        rc[0x0c..0x10].copy_from_slice(&4u32.to_le_bytes()); // except_level
        rc[0x10..0x14].copy_from_slice(&31u32.to_le_bytes()); // Xid 31
        rc[0x14..0x18].copy_from_slice(&6u32.to_le_bytes()); // scope
        rc[0x18..0x1a].copy_from_slice(&3u16.to_le_bytes());
        rc[0x1c..0x20].copy_from_slice(&0xdead_b000u32.to_le_bytes());
        rc[0x20..0x24].copy_from_slice(&0x0000_7f01u32.to_le_bytes());
        rc[0x24..0x28].copy_from_slice(&5u32.to_le_bytes());
        rc[0x28] = 1;
        rc[0x2c..0x30].copy_from_slice(&64u32.to_le_bytes());
        let rch = RcTriggeredHeader::decode(&rc).unwrap();
        assert_eq!(rch.nv2080_engine_type, 1);
        assert_eq!(rch.chid, 7);
        assert_eq!(rch.gfid, 2);
        assert_eq!(rch.except_level, 4);
        assert_eq!(rch.except_type, 31);
        assert_eq!(rch.scope, 6);
        assert_eq!(rch.partition_attribution_id, 3);
        assert_eq!(rch.mmu_fault_addr, 0x0000_7f01_dead_b000);
        assert_eq!(rch.mmu_fault_type, 5);
        assert!(rch.b_callback_needed);
        assert_eq!(rch.rc_journal_buffer_size, 64);
    }

    #[test]
    fn cpu_intr_tree_bit_math_and_register_offsets() {
        // Subtree 0: vectors 0..63 -> leaves 0..1, top 0 bit 0
        assert_eq!((top_index(0), top_bit(0), leaf_index(0), leaf_bit(0)), (0, 0, 0, 0));
        assert_eq!((top_index(31), top_bit(31), leaf_index(31), leaf_bit(31)), (0, 0, 0, 31));
        assert_eq!((top_index(32), top_bit(32), leaf_index(32), leaf_bit(32)), (0, 0, 1, 0));
        // Subtree 1 (UVM owned): vector 64 -> leaf 2 bit 0, top 0 bit 1
        assert_eq!((top_index(64), top_bit(64), leaf_index(64), leaf_bit(64)), (0, 1, 2, 0));
        // Subtree 2 (UVM shared): vector 132 -> leaf 4 bit 4, top 0 bit 2
        assert_eq!((top_index(132), top_bit(132), leaf_index(132), leaf_bit(132)), (0, 2, 4, 4));
        // Subtree 3 (Stall / GSP): vector 234 -> leaf 7 bit 10, top 0 bit 3
        assert_eq!((top_index(234), top_bit(234), leaf_index(234), leaf_bit(234)), (0, 3, 7, 10));
        assert_eq!((top_index(255), top_bit(255), leaf_index(255), leaf_bit(255)), (0, 3, 7, 31));

        // Subtrees 4..7 on Hopper/Blackwell: vectors 256..511 -> leaves 8..15, top 0 bits 4..7.
        assert_eq!((top_index(256), top_bit(256), leaf_index(256), leaf_bit(256)), (0, 4, 8, 0));
        assert_eq!((top_index(320), top_bit(320), leaf_index(320), leaf_bit(320)), (0, 5, 10, 0));
        assert_eq!((top_index(383), top_bit(383), leaf_index(383), leaf_bit(383)), (0, 5, 11, 31));
        assert_eq!((top_index(511), top_bit(511), leaf_index(511), leaf_bit(511)), (0, 7, 15, 31));

        // Exact GA100 + Hopper/Blackwell BAR0 offsets.
        assert_eq!(leaf_reg(0), Ok(0x00b8_1000));
        assert_eq!(leaf_reg(7), Ok(0x00b8_101c));
        assert_eq!(leaf_reg(8), Ok(0x00b8_1020));
        assert_eq!(leaf_reg(15), Ok(0x00b8_103c));
        assert_eq!(leaf_reg(16), Err(IntrError::LeafOutOfRange(16)));
        assert_eq!(
            leaf_reg_for_profile(IntrTreeProfile::GA100, 8),
            Err(IntrError::LeafOutOfRange(8))
        );
        assert_eq!(leaf_en_set_reg(4), Ok(0x00b8_1210));
        assert_eq!(leaf_en_set_reg(15), Ok(0x00b8_123c));
        assert_eq!(leaf_en_clear_reg(7), Ok(0x00b8_141c));
        assert_eq!(leaf_en_clear_reg(15), Ok(0x00b8_143c));
        assert_eq!(top_reg(0), Ok(0x00b8_1600));
        assert_eq!(top_reg(1), Err(IntrError::TopOutOfRange(1)));
        assert_eq!(top_en_set_reg(0), Ok(0x00b8_1608));
        assert_eq!(top_en_clear_reg(0), Ok(0x00b8_1610));
    }

    #[test]
    fn enable_disable_pending_ack_and_msi_rearm_sequence() {
        let mut regs = MockGa100Regs::new();
        assert_eq!(is_msi_enabled_in_hw(&mut regs), Ok(true));

        // Out-of-range vectors rejected without writing hardware.
        assert_eq!(
            enable_vector_for_profile(&mut regs, IntrTreeProfile::GA100, 256),
            Err(IntrError::VectorOutOfRange(256))
        );
        assert_eq!(
            enable_vector(&mut regs, 512),
            Err(IntrError::VectorOutOfRange(512))
        );
        assert_eq!(regs.write_count, 0);

        // Enable GSP msgq vector (234 = leaf 7 bit 10, subtree 3) and GR0 nonstall (0 = leaf 0 bit 0, subtree 0).
        enable_vector(&mut regs, 234).unwrap();
        enable_vector(&mut regs, 0).unwrap();
        assert_eq!(regs.writes[0], (0x00b8_121c, 1u32 << 10)); // LEAF_EN_SET(7)
        assert_eq!(regs.writes[1], (0x00b8_1608, 1u32 << 3));  // TOP_EN_SET(0) subtree 3
        assert_eq!(regs.writes[2], (0x00b8_1200, 1u32 << 0));  // LEAF_EN_SET(0)
        assert_eq!(regs.writes[3], (0x00b8_1608, 1u32 << 0));  // TOP_EN_SET(0) subtree 0

        // Raise enabled vectors 234 & 0 plus a disabled sibling vector 1 in leaf 0.
        regs.raise_vector(234);
        regs.raise_vector(0);
        regs.raise_vector(1); // masked off!
        regs.gsp_irqstat = GA100_FALCON_IRQ_SWGEN0_BIT;

        let pending = read_pending_leaves(&mut regs).unwrap();
        assert!(!pending.is_empty());
        assert_eq!(pending.top, (1 << 0) | (1 << 3));
        assert!(pending.is_vector_pending(0));
        assert!(!pending.is_vector_pending(1)); // filtered out by LEAF_EN_SET
        assert!(pending.is_vector_pending(234));
        assert_eq!(pending.leaf_mask(0), 1u32 << 0);
        assert_eq!(pending.leaf_mask(7), 1u32 << 10);

        // Simulate top-half + bottom-half service:
        // 1. Ack non-stall vector 0 in CPU_INTR_LEAF(0).
        ack_leaf(&mut regs, 0, pending.leaf_mask(0)).unwrap();
        // 2. Clear GSP Falcon SWGEN0 BEFORE draining statQueue, then retrigger.
        let stat = ack_gsp_falcon_swgen0(&mut regs).unwrap();
        assert_eq!(stat, GA100_FALCON_IRQ_SWGEN0_BIT);
        assert_eq!(regs.gsp_irqstat, 0);
        ack_vector(&mut regs, 234).unwrap();
        retrigger_gsp_falcon_intr(&mut regs).unwrap();
        assert_eq!(regs.gsp_retriggers, 1);
        // 3. Re-arm MSI via 0x0008_8704.
        rearm_msi_0x88704(&mut regs).unwrap();
        assert_eq!(regs.msi_rearm_writes, 1);
        assert_eq!(regs.writes[regs.write_count - 1], (GA100_MSI_REARM_REG, 0));

        // After acking enabled vectors, pending snapshot is empty.
        let after = read_pending_leaves(&mut regs).unwrap();
        assert!(after.is_empty());

        // Disable vector 0 only; top subtree 0 bit stays intact while leaf 0 bit 0 clears.
        disable_vector(&mut regs, 0).unwrap();
        assert_eq!(regs.leaf_en[0], 0);
        assert_ne!(regs.top_en & (1 << 0), 0);

        // MSI-X retrigger writes TOP_EN_CLEAR(0) then TOP_EN_SET(0).
        let w_before = regs.write_count;
        retrigger_msix_top_subtrees(&mut regs, (1 << 0) | (1 << 1)).unwrap();
        assert_eq!(regs.writes[w_before], (0x00b8_1610, 0x3));
        assert_eq!(regs.writes[w_before + 1], (0x00b8_1608, 0x3));

        // mask_all clears TOP_EN and all 8 leaves.
        mask_all_interrupts(&mut regs).unwrap();
        assert_eq!(regs.top_en, 0);
        assert!(regs.leaf_en.iter().all(|&e| e == 0));
    }

    #[test]
    fn fault_buffer_0xb83008_offsets_and_two_write_replayable_get() {
        assert_eq!(FaultBufferKind::NonReplayable.lo_reg(), 0x00b8_3000);
        assert_eq!(FaultBufferKind::NonReplayable.hi_reg(), 0x00b8_3004);
        assert_eq!(FaultBufferKind::NonReplayable.get_reg(), 0x00b8_3008);
        assert_eq!(FaultBufferKind::NonReplayable.put_reg(), 0x00b8_300c);
        assert_eq!(FaultBufferKind::NonReplayable.size_reg(), 0x00b8_3010);

        assert_eq!(FaultBufferKind::Replayable.lo_reg(), 0x00b8_3020);
        assert_eq!(FaultBufferKind::Replayable.hi_reg(), 0x00b8_3024);
        assert_eq!(FaultBufferKind::Replayable.get_reg(), 0x00b8_3028);
        assert_eq!(FaultBufferKind::Replayable.put_reg(), 0x00b8_302c);
        assert_eq!(FaultBufferKind::Replayable.size_reg(), 0x00b8_3030);

        let mut regs = MockGa100Regs::new();
        // Seed non-replayable with overflow bit set + ptr=0x123, put=0x125.
        regs.fb_get[0] = FAULT_BUFFER_OVERFLOW_BIT | 0x0000_0123;
        regs.fb_put[0] = FAULT_BUFFER_OVERFLOW_BIT | 0x0000_0125;
        regs.fb_size[0] = FAULT_BUFFER_SIZE_ENABLE_BIT | 0x100;

        assert_eq!(read_get(&mut regs, FaultBufferKind::NonReplayable), Ok(0x123));
        assert_eq!(read_put(&mut regs, FaultBufferKind::NonReplayable), Ok(0x125));
        assert_eq!(
            read_get_raw(&mut regs, FaultBufferKind::NonReplayable),
            Ok(FaultPointerReg {
                ptr: 0x123,
                getptr_corrupted: false,
                overflow: true,
            })
        );
        assert_eq!(
            read_fault_buffer_size(&mut regs, FaultBufferKind::NonReplayable),
            Ok(FAULT_BUFFER_SIZE_ENABLE_BIT | 0x100)
        );

        // Non-replayable write_get: single write masking off W1C bits so overflow is NOT cleared.
        write_get(&mut regs, FaultBufferKind::NonReplayable, 0xffff_f125).unwrap();
        assert_eq!(regs.write_count, 1);
        assert_eq!(regs.writes[0], (0x00b8_3008, 0x000f_f125));
        assert_eq!(regs.fb_get[0] & FAULT_BUFFER_OVERFLOW_BIT, FAULT_BUFFER_OVERFLOW_BIT);

        // Replayable write_get: two-write sequence (advance GET first, then clear overflow + corrupted).
        regs.fb_get[1] = FAULT_BUFFER_OVERFLOW_BIT | FAULT_BUFFER_GETPTR_CORRUPTED_BIT | 0x0000_0004;
        regs.fb_put[1] = 0x0000_0009;
        let w_start = regs.write_count;
        write_get(&mut regs, FaultBufferKind::Replayable, 0x0000_0009).unwrap();
        assert_eq!(regs.write_count, w_start + 2);
        assert_eq!(regs.writes[w_start], (0x00b8_3028, 0x0000_0009));
        assert_eq!(
            regs.writes[w_start + 1],
            (
                0x00b8_3028,
                0x0000_0009 | FAULT_BUFFER_OVERFLOW_BIT | FAULT_BUFFER_GETPTR_CORRUPTED_BIT
            )
        );
        assert_eq!(
            read_get_raw(&mut regs, FaultBufferKind::Replayable),
            Ok(FaultPointerReg {
                ptr: 0x0000_0009,
                getptr_corrupted: false,
                overflow: false,
            })
        );

        // Non-replayable fault interrupt pending/clear on default GA100 vector 132 (leaf 4 bit 4).
        regs.raise_vector(GA100_DEFAULT_NONREPLAYABLE_FAULT_VECTOR);
        assert_eq!(
            is_nonreplayable_fault_pending(&mut regs, GA100_DEFAULT_NONREPLAYABLE_FAULT_VECTOR),
            Ok(true)
        );
        clear_nonreplayable_fault_intr(&mut regs, GA100_DEFAULT_NONREPLAYABLE_FAULT_VECTOR).unwrap();
        assert_eq!(
            is_nonreplayable_fault_pending(&mut regs, GA100_DEFAULT_NONREPLAYABLE_FAULT_VECTOR),
            Ok(false)
        );
    }

    #[test]
    fn decode_into_resets_stale_state_and_tracks_notification_truncation() {
        let mut buf = [0u8; INTR_KERNEL_TABLE_PARAMS_BYTES];
        buf[0..4].copy_from_slice(&30u32.to_le_bytes());
        for i in 0..30usize {
            write_entry(
                &mut buf,
                i,
                mc_engine_idx::ce(i as u16 % 10),
                0,
                NV_INTR_VECTOR_INVALID,
                i as u32,
            );
        }
        let mut table = Ga100IntrVectorTable::empty();
        table.gsp_msgq_vector = 234; // stale value that must be cleared
        decode_get_kernel_table_reply_into(&buf, &mut table).unwrap();
        assert_eq!(table.gsp_msgq_vector, NV_INTR_VECTOR_INVALID);
        assert_eq!(table.table_len, 30);
        assert_eq!(table.notification_count as usize, MAX_NOTIFICATION_VECTORS);
        assert!(table.notification_truncated);
        assert_eq!(table.nonstall_leaf_masks[0], (1u32 << 30) - 1);
    }

    #[test]
    fn maps_mc_engine_idx_to_nv2080_notifier_index() {
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::GR0), Some(12));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::gr(1)), Some(146));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::GR7), Some(152));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::CE0), Some(23));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::ce(9)), Some(32));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::ce(10)), Some(166));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::CE19), Some(175));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::NVDEC0), Some(14));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::FIFO), Some(35));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::ESCHED_BASE), Some(35));
        assert_eq!(notifier_index_for_mc_engine(mc_engine_idx::GSP), None);
    }

    #[test]
    fn top_half_acks_nonstall_and_masks_only_the_deferred_vectors() {
        let mut regs = MockGa100Regs::new();
        // GSP vector 234 (leaf 7, subtree 3), non-stall vectors 0 and 2 (leaf 0, subtree 0),
        // plus a vector 64 (leaf 2) that someone else enabled.
        for v in [234u32, 0, 2, 64] {
            enable_vector(&mut regs, v).unwrap();
        }
        let top_en_before = regs.top_en;
        regs.fb_get = [0x11, 0x22];
        regs.raise_vector(234);
        regs.raise_vector(0);
        regs.raise_vector(64);
        let mut pass = TopHalfPass::EMPTY;
        let w0 = regs.write_count;
        service_top_half(&mut regs, [(1 << 0) | (1 << 2), 0], &mut pass).unwrap();
        assert!(pass.any_pending() && pass.any_deferred());
        assert_eq!(pass.nonstall[0], 1 << 0);
        assert_eq!(pass.nonstall[1], 0);
        assert_eq!(pass.deferred[7], 1 << 10);
        assert_eq!(pass.deferred[2], 1 << 0);
        assert_eq!(pass.deferred[0], 0);
        // Non-stall bit acknowledged; deferred bits still latched but masked at LEAF_EN only.
        assert_eq!(regs.leaf_status[0] & 1, 0);
        assert_ne!(regs.leaf_status[7] & (1 << 10), 0);
        assert_ne!(regs.leaf_status[2] & 1, 0);
        assert_eq!(regs.leaf_en[7] & (1 << 10), 0);
        assert_eq!(regs.leaf_en[2] & 1, 0);
        assert_eq!(regs.leaf_en[0], (1 << 0) | (1 << 2));
        assert_eq!(regs.top_en, top_en_before);
        for &(off, _) in &regs.writes[w0..regs.write_count] {
            assert!(off != GA100_CPU_INTR_TOP_EN_CLEAR_BASE && off != GA100_CPU_INTR_TOP_EN_SET_BASE);
            assert!(off < GA100_NONREPLAYABLE_FAULT_LO || off > GA100_REPLAYABLE_FAULT_SIZE);
        }
        assert_eq!(regs.fb_get, [0x11, 0x22]);

        // While the GSP vector waits for the bottom half, non-stall interrupts keep flowing.
        regs.raise_vector(2);
        service_top_half(&mut regs, [(1 << 0) | (1 << 2), 0], &mut pass).unwrap();
        assert_eq!(pass.nonstall[0], 1 << 2);
        assert_eq!(pass.nonstall[1], 0);
        assert!(!pass.any_deferred());
        assert_eq!(regs.leaf_status[0], 0);

        // Nothing pending: an empty pass with no writes.
        let w1 = regs.write_count;
        service_top_half(&mut regs, [(1 << 0) | (1 << 2), 0], &mut pass).unwrap();
        assert!(!pass.any_pending());
        assert_eq!(regs.write_count, w1);

        // The bottom half re-enables only what it owns (the GSP vector).
        let mut owned = [0u32; MAX_CPU_INTR_LEAF_COUNT];
        owned[7] = 1 << 10;
        reenable_leaf_bits(&mut regs, &owned).unwrap();
        assert_ne!(regs.leaf_en[7] & (1 << 10), 0);
        assert_eq!(regs.leaf_en[2] & 1, 0);
    }

    #[test]
    fn gsp_interrupt_ack_is_session_independent_and_storm_guard_trips_once() {
        let mut regs = MockGa100Regs::new();
        enable_vector(&mut regs, 234).unwrap();
        regs.raise_vector(234);
        regs.gsp_irqstat = GA100_FALCON_IRQ_SWGEN0_BIT | GA100_FALCON_IRQ_HALT_BIT | (1 << 1);
        let stat = ack_gsp_interrupt(&mut regs, 234).unwrap();
        assert_eq!(stat & GA100_FALCON_IRQ_SWGEN0_BIT, GA100_FALCON_IRQ_SWGEN0_BIT);
        // Leaf acknowledged first, then HALT and SWGEN0 cleared; other falcon bits untouched.
        assert_eq!(regs.leaf_status[7] & (1 << 10), 0);
        assert_eq!(regs.gsp_irqstat, 1 << 1);
        assert_eq!(regs.writes[2], (0x00b8_101c, 1 << 10));
        assert_eq!(
            regs.writes[3],
            (
                GA100_PGSP_FALCON_IRQSCLR,
                GA100_FALCON_IRQ_SWGEN0_BIT | GA100_FALCON_IRQ_HALT_BIT
            )
        );
        // Nothing pending in IRQSTAT: only the leaf write.
        regs.gsp_irqstat = 0;
        let w = regs.write_count;
        assert_eq!(ack_gsp_interrupt(&mut regs, 234), Ok(0));
        assert_eq!(regs.write_count, w + 1);
        assert_eq!(ack_gsp_interrupt(&mut regs, 512), Err(IntrError::VectorOutOfRange(512)));

        // Storm guard: progress resets, the threshold-th idle pass trips.
        assert_eq!(storm_guard_step(5, true, 3), (0, false));
        let mut idle = 0;
        let mut tripped = 0;
        for _ in 0..3 {
            let (n, mask) = storm_guard_step(idle, false, 3);
            idle = n;
            tripped += mask as u32;
        }
        assert_eq!((idle, tripped), (3, 1));
        assert_eq!(storm_guard_step(u32::MAX, false, 3), (u32::MAX, true));
    }

    #[test]
    fn gpu_presence_check_rejects_all_ones() {
        let mut regs = MockGa100Regs::new();
        assert!(gpu_responds(&mut regs));
        regs.boot0 = 0xffff_ffff;
        assert!(!gpu_responds(&mut regs));
        assert_eq!(regs.write_count, 0);
        struct Dead;
        impl RegisterIo for Dead {
            fn read32(&mut self, _offset: u32) -> Result<u32, IntrError> {
                Err(IntrError::IoFailed(-19))
            }
            fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), IntrError> {
                panic!("no writes to a lost GPU");
            }
        }
        assert!(!gpu_responds(&mut Dead));
    }

    #[test]
    fn diag_run_limiter_keeps_an_rc_storm_to_a_few_lines() {
        let lim = DiagRunLimiter::new();
        let key = (0x0200u64 << 32) | 1;
        // One trap's storm on the hardware: about 4680 RC_TRIGGERED records for one ChID.
        let (mut full, mut counts, mut nc) = (0u32, [0u32; 16], 0usize);
        for i in 1..=4680u32 {
            let n = lim.note(key);
            assert_eq!(n.run, i);
            assert!(n.ended.is_none());
            assert!(!(n.full && n.count));
            full += u32::from(n.full);
            if n.count {
                counts[nc] = n.run;
                nc += 1;
            }
        }
        assert_eq!(full, DIAG_RUN_FULL);
        assert_eq!(counts[..nc], [16, 32, 64, 128, 256, 512, 1024, 2048, 4096]);
        // The next key ends the run and hands back its final count.
        let other = (0x0200u64 << 32) | 2;
        let n = lim.note(other);
        assert_eq!(
            n,
            DiagRunNote { run: 1, full: true, count: false, ended: Some((key, 4680)) }
        );
        // A run whose every record was logged, or whose last count was, ends silently.
        for _ in 0..7 {
            lim.note(other);
        }
        assert_eq!(lim.note(key).ended, None);
        for _ in 1..16 {
            lim.note(key);
        }
        assert_eq!(lim.note(other).ended, None);
        // Alternating keys log every record in full.
        for _ in 0..20 {
            assert!(lim.note(key).full);
            assert!(lim.note(other).full);
        }
    }

    #[test]
    fn diag_run_table_keeps_interleaved_runs_apart() {
        let table = DiagRunTable::<4>::new();
        let (a, b) = ((0x0200u64 << 32) | 43, (0x0300u64 << 32) | 43);
        // Two listeners woken once per record of a 1000-record storm, alternately: each keeps
        // its own run, logged in full 8 times and then at 16, 32, ..., 512.
        let mut logged = [0u32; 2];
        for i in 1..=1000u32 {
            for (k, key) in [a, b].into_iter().enumerate() {
                let n = table.note(key);
                assert_eq!((n.run, n.ended), (i, None));
                assert!(!(n.full && n.count));
                logged[k] += u32::from(n.full || n.count);
            }
        }
        assert_eq!(logged, [DIAG_RUN_FULL + 6; 2]);

        // A key noted between every new key keeps its slot while the others come and go.
        table.clear();
        for k in 0..100u64 {
            assert_eq!(table.note(a).run, k as u32 + 1);
            assert_eq!(table.note(k).run, 1);
        }
        assert_eq!(table.note(a).run, 101);

        // More keys than slots: the least recently noted run gives up its slot, and its final
        // count comes back when it was not logged.
        let table = DiagRunTable::<2>::new();
        for _ in 0..10 {
            table.note(a);
        }
        assert_eq!(table.note(b).ended, None);
        let n = table.note(7);
        assert_eq!((n.run, n.full, n.ended), (1, true, Some((a, 10))));
        // b's run was logged in full, so it ends silently; a starts over.
        assert_eq!(table.note(a), DiagRunNote { run: 1, full: true, count: false, ended: None });
        assert_eq!(table.note(7).run, 2);
        table.clear();
        assert_eq!(table.note(7).run, 1);
    }

    #[test]
    fn intr_tree_profile_matches_stock_hal_table() {
        // Turing, Ampere, and Ada all keep 8 leaves + NV_XVE 0x88704 MSI re-arm.
        for fam in [ArchFamily::Turing, ArchFamily::Ampere, ArchFamily::Ada] {
            let prof = IntrTreeProfile::for_arch(fam);
            assert_eq!(prof, IntrTreeProfile::GA100);
            assert_eq!(prof.leaf_count, 8);
            assert_eq!(prof.max_vectors, 256);
            assert_eq!(prof.valid_subtree_mask, 0x0f);
            assert_eq!(prof.msi_rearm, MsiRearmMode::ConfigSpace0x88704);
        }
        // Hopper, Blackwell1, Blackwell2, and Rubin use 16 leaves + top-level retrigger.
        for fam in [
            ArchFamily::Hopper,
            ArchFamily::Blackwell1,
            ArchFamily::Blackwell2,
            ArchFamily::Rubin,
        ] {
            let prof = IntrTreeProfile::for_arch(fam);
            assert_eq!(prof, IntrTreeProfile::GH100);
            assert_eq!(prof.leaf_count, 16);
            assert_eq!(prof.max_vectors, 512);
            assert_eq!(prof.valid_subtree_mask, 0xff);
            assert_eq!(prof.msi_rearm, MsiRearmMode::TopLevelRetrigger);
        }
    }

    #[test]
    fn decode_0x2080_0a5c_blackwell_16_leaf_512_vector_and_dynamic_subtrees() {
        let mut buf = [0u8; INTR_KERNEL_TABLE_PARAMS_BYTES];
        encode_get_kernel_table_request(&mut buf).unwrap();

        buf[0..4].copy_from_slice(&6u32.to_le_bytes());
        // GSP stall vector in leaf 8 (vector 268, subtree 4) -> above GA100 256 cap.
        write_entry(&mut buf, 0, mc_engine_idx::GSP, 0, 268, NV_INTR_VECTOR_INVALID);
        // Replayable fault in leaf 2 (vector 64, subtree 1).
        write_entry(&mut buf, 1, mc_engine_idx::REPLAYABLE_FAULT, 0, 64, NV_INTR_VECTOR_INVALID);
        // GR0 engine stall (leaf 6, vec 192) + engine nonstall (leaf 0, vec 2, subtree 0).
        write_entry(&mut buf, 2, mc_engine_idx::GR0, 0, 192, 2);
        // ESCHED runlist stall (leaf 8, vec 257, subtree 4) + runlist nonstall (leaf 10, vec 325, subtree 5).
        write_entry(&mut buf, 3, mc_engine_idx::ESCHED_BASE, 0, 257, 325);
        // High-leaf nonstall notification in leaf 15 (vector 511, subtree 7).
        write_entry(&mut buf, 4, mc_engine_idx::CE0, 0, 510, 511);
        // GB202 low-latency display line (`MC_ENGINE_IDX_DISP_LOW = 177`).
        write_entry(&mut buf, 5, mc_engine_idx::DISP_LOW, 0, 290, NV_INTR_VECTOR_INVALID);

        let subtrees: [u64; INTR_CATEGORY_COUNT] = [
            1u64 << GH100_SUBTREE_ESCHED_STALL,        // DEFAULT
            1u64 << GH100_SUBTREE_ESCHED_STALL,        // ESCHED_DRIVEN_ENGINE -> subtree 3
            1u64 << GH100_SUBTREE_ENGINE_NOTIFICATION, // ESCHED_DRIVEN_ENGINE_NOTIFICATION -> subtree 0
            1u64 << GH100_SUBTREE_SWRL_LOCKED,         // RUNLIST -> subtree 4
            1u64 << GH100_SUBTREE_RUNLIST_NOTIFICATION,// RUNLIST_NOTIFICATION -> subtree 5
            1u64 << GH100_SUBTREE_UVM_OWNED,           // UVM_OWNED -> subtree 1
            1u64 << GH100_SUBTREE_UVM_SHARED,          // UVM_SHARED -> subtree 2
        ];
        for (i, &mask) in subtrees.iter().enumerate() {
            let off = INTR_KERNEL_TABLE_SUBTREE_MAP_OFFSET + i * 8;
            buf[off..off + 8].copy_from_slice(&mask.to_le_bytes());
        }

        let decoded = decode_get_kernel_table_reply(&buf).unwrap();
        assert_eq!(decoded.table_len, 6);
        assert_eq!(decoded.gsp_msgq_vector, 268);
        assert!(decoded.has_valid_gsp_vector());
        assert!(decoded.has_valid_gsp_vector_for(IntrTreeProfile::GH100));
        assert!(!decoded.has_valid_gsp_vector_for(IntrTreeProfile::GA100));
        assert_eq!(decoded.disp_low_vector, 290);
        assert_eq!(decoded.stall_leaf_masks[8], (1 << 12) | (1 << 1));
        assert_eq!(decoded.stall_leaf_masks[9], 1 << 2);
        assert_eq!(decoded.stall_leaf_masks[15], 1 << 30);
        assert_eq!(decoded.nonstall_leaf_masks[0], 1 << 2);
        assert_eq!(decoded.nonstall_leaf_masks[10], 1 << 5);
        assert_eq!(decoded.nonstall_leaf_masks[15], 1 << 31);
        assert_eq!(decoded.engine_for_notification_vector(325), Some(mc_engine_idx::ESCHED_BASE));
        assert_eq!(decoded.engine_for_notification_vector(511), Some(mc_engine_idx::CE0));
        assert_eq!(
            decoded.nonstall_subtree_mask(),
            (1u64 << GH100_SUBTREE_ENGINE_NOTIFICATION)
                | (1u64 << GH100_SUBTREE_RUNLIST_NOTIFICATION)
        );
        // Armed subtrees dynamically cover subtree 0 (leaf 0), subtree 4 (GSP leaf 8),
        // subtree 5 (runlist nonstall leaf 10), and subtree 7 (leaf 15).
        assert_eq!(
            decoded.armed_subtree_mask(IntrTreeProfile::GH100),
            (1 << 0) | (1 << 4) | (1 << 5) | (1 << 7)
        );
    }

    #[test]
    fn gb202_16_leaf_top_half_and_top_level_msi_retrigger_never_touch_xve() {
        let profile = IntrTreeProfile::for_arch(ArchFamily::Blackwell2);
        let mut regs = MockGa100Regs::new_gb202();

        // MSI enable check uses pdev->msi_enabled when provided, or NV_EP_PCFGM + 0x48 fallback.
        assert!(is_msi_enabled_in_pcfg_header(GH100_PCFG_MSI_64_HEADER_ENABLE_BIT));
        assert!(!is_msi_enabled_in_pcfg_header(0x0000_0005));
        assert_eq!(is_msi_enabled_for_profile(&mut regs, profile, Some(true)), Ok(true));
        assert_eq!(is_msi_enabled_for_profile(&mut regs, profile, Some(false)), Ok(false));
        assert_eq!(is_msi_enabled_for_profile(&mut regs, profile, None), Ok(true));
        regs.ep_pcfgm_msi_header = 0;
        assert_eq!(is_msi_enabled_for_profile(&mut regs, profile, None), Ok(false));
        assert_eq!(regs.xve_access_count, 0);

        // Mask all 16 leaves cleanly on Blackwell.
        mask_all_interrupts_for_profile(&mut regs, profile).unwrap();
        assert_eq!(regs.writes[0], (0x00b8_1610, u32::MAX));
        assert_eq!(regs.writes[1], (0x00b8_1400, u32::MAX));
        assert_eq!(regs.writes[16], (0x00b8_143c, u32::MAX));

        // Enable GSP vector 268 (leaf 8, subtree 4) and runlist nonstall vector 325 (leaf 10, subtree 5).
        enable_vector_for_profile(&mut regs, profile, 268).unwrap();
        enable_vector_for_profile(&mut regs, profile, 325).unwrap();
        assert_eq!(regs.leaf_en[8], 1 << 12);
        assert_eq!(regs.leaf_en[10], 1 << 5);
        assert_eq!(regs.top_en, (1 << 4) | (1 << 5));

        let mut ns_masks = [0u32; MAX_CPU_INTR_LEAF_COUNT];
        ns_masks[10] = 1 << 5;
        regs.raise_vector(268);
        regs.raise_vector(325);

        let mut pass = TopHalfPass::EMPTY;
        service_top_half_for_profile(&mut regs, profile, &ns_masks, &mut pass).unwrap();
        assert!(pass.any_pending() && pass.any_nonstall() && pass.any_deferred());
        assert_eq!(pass.nonstall[10], 1 << 5);
        assert_eq!(pass.deferred[8], 1 << 12);
        assert_eq!(regs.leaf_status[10], 0); // nonstall acked in top half
        assert_eq!(regs.leaf_en[8], 0);      // deferred GSP vector masked at leaf

        // Re-arm MSI on GB202 MUST issue TOP_EN_CLEAR(0) 0xB81610 THEN TOP_EN_SET(0) 0xB81608,
        // and MUST NEVER touch NV_XVE (0x88xxx).
        let armed = (1u32 << 4) | (1u32 << 5);
        let w_before = regs.write_count;
        rearm_msi_for_profile(&mut regs, profile, armed).unwrap();
        assert_eq!(regs.write_count, w_before + 2);
        assert_eq!(regs.writes[w_before], (0x00b8_1610, armed));
        assert_eq!(regs.writes[w_before + 1], (0x00b8_1608, armed));
        assert_eq!(regs.top_en, armed);
        assert_eq!(regs.msi_rearm_writes, 0);
        assert_eq!(regs.xve_access_count, 0);

        // Re-enable deferred leaf 8 bit in bottom half.
        let mut owned = [0u32; MAX_CPU_INTR_LEAF_COUNT];
        owned[8] = 1 << 12;
        reenable_leaf_bits_for_profile(&mut regs, profile, &owned).unwrap();
        assert_eq!(regs.leaf_en[8], 1 << 12);

        // Verify zero 0x88xxx accesses across the entire Blackwell run.
        for &(off, _) in &regs.writes[..regs.write_count] {
            assert!(
                !(NV_PCFG_BASE..NV_PCFG_BASE + 0x1000).contains(&off),
                "unexpected NV_XVE write at {off:#x} on GB202"
            );
        }
    }

    #[test]
    fn ga100_profile_preserves_8_leaf_bounds_and_0x88704_msi_rearm() {
        let profile = IntrTreeProfile::for_arch(ArchFamily::Ampere);
        let mut regs = MockGa100Regs::new();
        mask_all_interrupts_for_profile(&mut regs, profile).unwrap();
        // Exactly 1 TOP_EN_CLEAR + 8 LEAF_EN_CLEAR writes (never touches leaves 8..15).
        assert_eq!(regs.write_count, 9);
        assert_eq!(regs.writes[8], (0x00b8_141c, u32::MAX));

        let w_before = regs.write_count;
        rearm_msi_for_profile(&mut regs, profile, 0x09).unwrap();
        assert_eq!(regs.write_count, w_before + 1);
        assert_eq!(regs.writes[w_before], (GA100_MSI_REARM_REG, 0));
        assert_eq!(regs.msi_rearm_writes, 1);
    }

    #[test]
    fn service_nonstall_leaves_acks_only_nonstall_without_touching_leaf_en() {
        let profile = IntrTreeProfile::for_arch(ArchFamily::Blackwell2);
        let mut regs = MockGa100Regs::new_gb202();
        // Leaf 0 has nonstall bit 2 + deferred bit 5; leaf 8 has GSP vector bit 12;
        // leaf 10 has runlist nonstall bit 3 + deferred bit 7.
        regs.leaf_status[0] = (1 << 2) | (1 << 5);
        regs.leaf_status[8] = 1 << 12;
        regs.leaf_status[10] = (1 << 3) | (1 << 7);
        regs.leaf_en[0] = (1 << 2) | (1 << 5);
        regs.leaf_en[8] = 1 << 12;
        regs.leaf_en[10] = (1 << 3) | (1 << 7);

        let mut ns_masks = [0u32; MAX_CPU_INTR_LEAF_COUNT];
        ns_masks[0] = 1 << 2;
        ns_masks[10] = 1 << 3;

        let acked = service_nonstall_leaves_for_profile(&mut regs, profile, &ns_masks).unwrap();
        assert_eq!(acked[0], 1 << 2);
        assert_eq!(acked[8], 0);
        assert_eq!(acked[10], 1 << 3);
        // Only the nonstall bits were cleared; deferred and GSP bits remain latched and enabled.
        assert_eq!(regs.leaf_status[0], 1 << 5);
        assert_eq!(regs.leaf_status[8], 1 << 12);
        assert_eq!(regs.leaf_status[10], 1 << 7);
        assert_eq!(regs.leaf_en[0], (1 << 2) | (1 << 5));
        assert_eq!(regs.leaf_en[8], 1 << 12);
        assert_eq!(regs.leaf_en[10], (1 << 3) | (1 << 7));
        // Exactly two W1C writes (leaf 0 and leaf 10), zero LEAF_EN writes.
        assert_eq!(regs.write_count, 2);
        assert_eq!(regs.writes[0], (leaf_reg_for_profile(profile, 0).unwrap(), 1 << 2));
        assert_eq!(regs.writes[1], (leaf_reg_for_profile(profile, 10).unwrap(), 1 << 3));
    }
}

