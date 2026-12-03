//! Blackwell GB202 FSP Chain-of-Trust (COT v2), GSP-FMC boot parameters,
//! LIBOS 3 log/WPR metadata helpers, pre-boot BIF/FBHUB/FB sizing, and
//! RISC-V halt / PLM / engine-reset teardown.
//!
//! All struct layouts, register offsets, bitmasks, and bindata blobs derive
//! strictly from MIT-licensed 580.178.04 `open-gpu-kernel-modules` headers and
//! sources and are verified bit-for-bit against the offline C ABI oracle in
//! `tests/bw_fsp_abi_oracle/`.

#![forbid(unsafe_code)]

pub use crate::gpu::fsp_cot_gb202::{
    GspFmcGfwProdGb202, GspRmBootGb202, RiscvUcodeDescV5, GSP_FMC_GFW_PROD_GB202,
    GSP_FMC_GFW_PROD_GB202_HASH_FNV1A, GSP_FMC_GFW_PROD_GB202_IMG_FNV1A,
    GSP_FMC_GFW_PROD_GB202_PKEY_FNV1A, GSP_FMC_GFW_PROD_GB202_SIG_FNV1A,
    GSP_RM_BOOT_GB202_DESC_FNV1A, GSP_RM_BOOT_GB202_PROD, GSP_RM_BOOT_GB202_PROD_FNV1A,
};
use crate::gpu::gsp_boot::{
    fw_heap_size_gb202, init_wpr_meta_gb202, init_wpr_meta_gb202_into, Gb202WprInputs, GspFwWprMeta,
    LibosMemoryRegionInitArgument, LibosMemoryRegionKind, LibosMemoryRegionLoc,
    GSP_ARGUMENTS_580_REGION_BYTES, GSP_FRTS_SIZE_GB202, GSP_PMU_RESERVED_SIZE_GB202,
};
use crate::gpu::gsp_sequencer::SequencerHost;
use crate::gpu::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// GB202 / Hopper+ FSP, BIF, FBHUB, THERM, and GSP register constants
/// (MIT `published/hopper/gh100/` + `published/blackwell/gb100|gb10b|gb202/`).
pub mod reg {
    /// FSP EMEM channel 0 control (`NV_PFSP_EMEMC(0)`).
    pub const NV_PFSP_EMEMC_0: u32 = 0x008f_2ac0;
    /// FSP EMEM channel 0 data port (`NV_PFSP_EMEMD(0)`).
    pub const NV_PFSP_EMEMD_0: u32 = 0x008f_2ac4;
    /// `NV_PFSP_EMEMC_OFFS` bit shift (`7:2`).
    pub const NV_PFSP_EMEMC_OFFS_SHIFT: u32 = 2;
    pub const NV_PFSP_EMEMC_OFFS_MASK: u32 = 0x3f;
    /// `NV_PFSP_EMEMC_BLK` bit shift (`15:8`).
    pub const NV_PFSP_EMEMC_BLK_SHIFT: u32 = 8;
    pub const NV_PFSP_EMEMC_BLK_MASK: u32 = 0xff;
    /// `NV_PFSP_EMEMC_AINCW_TRUE` (bit 24).
    pub const NV_PFSP_EMEMC_AINCW: u32 = 1 << 24;
    /// `NV_PFSP_EMEMC_AINCR_TRUE` (bit 25).
    pub const NV_PFSP_EMEMC_AINCR: u32 = 1 << 25;

    /// FSP command queue channel 0 head/tail (`NV_PFSP_QUEUE_HEAD/TAIL(0)`).
    pub const NV_PFSP_QUEUE_HEAD_0: u32 = 0x008f_2c00;
    pub const NV_PFSP_QUEUE_TAIL_0: u32 = 0x008f_2c04;
    /// FSP message queue channel 0 head/tail (`NV_PFSP_MSGQ_HEAD/TAIL(0)`).
    pub const NV_PFSP_MSGQ_HEAD_0: u32 = 0x008f_2c80;
    pub const NV_PFSP_MSGQ_TAIL_0: u32 = 0x008f_2c84;

    /// FSP debug scratch group 2 (`NV_PFSP_FALCON_COMMON_SCRATCH_GROUP_2(i)`).
    pub const NV_PFSP_COMMON_SCRATCH_GROUP_2_0: u32 = 0x008f_0320;
    /// FSP microcode version scratch (`NV_PFSP_FALCON_COMMON_SCRATCH_GROUP_3(1)`).
    pub const NV_GFW_FSP_UCODE_VERSION: u32 = 0x008f_0334;

    /// GB202 FSP secure boot completion scratch (`NV_THERM_I2CS_SCRATCH`).
    pub const NV_THERM_I2CS_SCRATCH_GB202: u32 = 0x00ad_00bc;
    /// `NV_THERM_I2CS_SCRATCH_FSP_BOOT_COMPLETE_STATUS_SUCCESS`.
    pub const FSP_BOOT_COMPLETE_SUCCESS: u32 = 0x0000_00ff;

    /// PCI config offset `NV_EP_PCFG_GPU_VSEC_DEBUG_SEC_2` (`kbifPollBarFirewallDisengage_GB202`).
    pub const NV_EP_PCFG_GPU_VSEC_DEBUG_SEC_2: u32 = 0x0000_02b8;
    /// Bit 24: `NV_EP_PCFG_GPU_VSEC_DEBUG_SEC_2_BAR_FIREWALL_ENGAGE` (0 = disengaged).
    pub const BAR_FIREWALL_ENGAGE_BIT: u32 = 1 << 24;

    /// `NV_USABLE_FB_SIZE_IN_MB` (`NV_PGC6_AON_SECURE_SCRATCH_GROUP_42`).
    pub const NV_USABLE_FB_SIZE_IN_MB: u32 = 0x0011_83a4;

    /// `NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO` (bits `[31:0]`, 256 B aligned).
    pub const NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO: u32 = 0x008a_1d58;
    /// `NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI` (bits `[51:32]`, mask `0x000f_ffff`).
    pub const NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI: u32 = 0x008a_1d5c;
    pub const FBHUB0_FLUSH_SYSMEM_ADDR_LO_MASK: u32 = 0xffff_ff00;
    pub const FBHUB0_FLUSH_SYSMEM_ADDR_HI_MASK: u32 = 0x000f_ffff;

    /// `DEVICE_BASE(NV_EP_PCFGM)` on GH100/GB202 (`GspSystemInfo.pciConfigMirrorBase`).
    pub const NV_EP_PCFGM_BASE: u32 = 0x0009_2000;
    /// `NV_EP_PCFGM` aperture size (`4 KiB`).
    pub const NV_EP_PCFGM_SIZE: u32 = 0x0000_1000;

    /// GSP Falcon PRI registers (`NV_PGSP` base `0x0011_0000`).
    pub const NV_PGSP_FALCON_MAILBOX0: u32 = 0x0011_0040;
    pub const NV_PGSP_FALCON_MAILBOX1: u32 = 0x0011_0044;
    pub const NV_PGSP_FALCON_OS: u32 = 0x0011_0080;
    /// `NV_PGC6_SCI_SEC_TIMER_TIME_0` / `_1` (GH100+/GB202 secure timer readback).
    pub const NV_PGC6_SCI_SEC_TIMER_TIME_0: u32 = 0x0011_8f54;
    pub const NV_PGC6_SCI_SEC_TIMER_TIME_1: u32 = 0x0011_8f58;
    /// `NV_PGC6_SCI_SYS_TIMER_OFFSET_0` / `_1` (GH100+/GB202 wall-clock offset trigger).
    pub const NV_PGC6_SCI_SYS_TIMER_OFFSET_0: u32 = 0x0011_8df4;
    pub const NV_PGC6_SCI_SYS_TIMER_OFFSET_1: u32 = 0x0011_8df8;
    /// `NV_PGC6_SCI_SYS_TIMER_OFFSET_0_UPDATE_TRIGGER`.
    pub const SCI_SYS_TIMER_OFFSET_UPDATE_TRIGGER: u32 = 1 << 0;
    pub const NV_PGSP_FALCON_HWCFG2: u32 = 0x0011_00f4;
    /// `NV_PFALCON_FALCON_HWCFG2_RISCV_BR_PRIV_LOCKDOWN` (bit 13: 0 = UNLOCK, 1 = LOCK).
    pub const HWCFG2_RISCV_BR_PRIV_LOCKDOWN_BIT: u32 = 1 << 13;
    /// PRIV target mask locked error prefix (`0xBADF_41xx`).
    pub const PRIV_ERR_TARGET_LOCKED: u32 = 0xbadf_4100;
    pub const PRIV_ERR_TARGET_LOCKED_MASK: u32 = 0xffff_ff00;

    /// `NV_PGSP_FALCON_ENGINE` (`0x0011_03C0`, Hopper/Blackwell GSP engine reset).
    pub const NV_PGSP_FALCON_ENGINE: u32 = 0x0011_03c0;
    pub const FALCON_ENGINE_RESET_BIT: u32 = 1 << 0;
    pub const FALCON_ENGINE_RESET_STATUS_MASK: u32 = 0x7 << 8;
    pub const FALCON_ENGINE_RESET_STATUS_ASSERTED: u32 = 0x0 << 8;
    pub const FALCON_ENGINE_RESET_STATUS_DEASSERTED: u32 = 0x2 << 8;

    /// `NV_PGSP_FALCON_RESET_PRIV_LEVEL_MASK` (`0x0011_03C4`).
    pub const NV_PGSP_FALCON_RESET_PRIV_LEVEL_MASK: u32 = 0x0011_03c4;
    pub const RESET_PLM_L0_READ_ENABLE: u32 = 1 << 0;
    pub const RESET_PLM_L0_WRITE_ENABLE: u32 = 1 << 4;

    /// `NV_PGSP_MAILBOX(0)` (`0x0011_0804`, 4 dwords).
    pub const NV_PGSP_MAILBOX_0: u32 = 0x0011_0804;

    /// `NV_FALCON2_GSP_BASE (0x0011_1000) + NV_PRISCV_RISCV_CPUCTL (0x388)`.
    pub const NV_PGSP_RISCV_CPUCTL: u32 = 0x0011_1388;
    /// `NV_PRISCV_RISCV_CPUCTL_HALTED` (bit 4).
    pub const RISCV_CPUCTL_HALTED_BIT: u32 = 1 << 4;
    /// `NV_PRISCV_RISCV_CPUCTL_ACTIVE_STAT` (bit 7).
    pub const RISCV_CPUCTL_ACTIVE_STAT_BIT: u32 = 1 << 7;

    /// `NV_PGSP_FALCON_MAILBOX0` value indicating GSP-RM suspended cleanly.
    pub const GSP_PROCESSOR_SUSPENDED_MAILBOX0: u32 = 0x8000_0000;

    /// `NV_PMC_BOOT_42` (`0x0000_0A00`, chip ID / SEC_FAULT `0xbadf0200` sentinel).
    pub const NV_PMC_BOOT_42: u32 = 0x0000_0a00;
    /// `NV_PFB_PRI_MMU_WPR2_ADDR_HI` (`0x001F_A828`, bits `[31:4]` non-zero when WPR2 is up).
    pub const NV_PFB_PRI_MMU_WPR2_ADDR_HI: u32 = 0x001f_a828;

    /// GSP Falcon sequencer core-op registers (`NV_PGSP` base `0x0011_0000`, FBIF `0x0011_0600`).
    pub const NV_PGSP_FALCON_RM: u32 = 0x0011_0084;
    pub const NV_PGSP_FALCON_CPUCTL: u32 = 0x0011_0100;
    pub const NV_PGSP_FALCON_DMACTL: u32 = 0x0011_010c;
    pub const NV_PGSP_FALCON_CPUCTL_ALIAS: u32 = 0x0011_0130;
    pub const NV_PGSP_FBIF_CTL: u32 = 0x0011_0624;
    pub const FALCON_CPUCTL_STARTCPU_BIT: u32 = 1 << 1;
    pub const FALCON_CPUCTL_HALTED_BIT: u32 = 1 << 4;
    pub const FALCON_CPUCTL_ALIAS_EN_BIT: u32 = 1 << 6;
    /// `NV_PFALCON_FALCON_HWCFG2_MEM_SCRUBBING` (bit 12: 0 = DONE).
    pub const FALCON_HWCFG2_MEM_SCRUBBING_BIT: u32 = 1 << 12;
    /// `NV_PFALCON_FBIF_CTL_ALLOW_PHYS_NO_CTX_ALLOW` (bit 7).
    pub const FBIF_CTL_ALLOW_PHYS_NO_CTX_ALLOW: u32 = 1 << 7;
}

/// Returns true when a BAR0 read returned an all-ones bus drop or a `0xBADxxxxx` PRI error.
#[inline]
pub const fn is_pri_or_bus_error(val: u32) -> bool {
    crate::gpu::ga100_platform::is_bus_or_pri_error(val)
}

/// Bitmask flags reported by [`check_gb202_idle_for_boot`] (`NOTE_GSP_PRECHECK_BUSY`).
pub const BUSY_BAD_BOOT42: u32 = 1 << 0;
pub const BUSY_WPR2_UP: u32 = 1 << 1;
pub const BUSY_RISCV_ACTIVE: u32 = 1 << 2;
pub const BUSY_LIVE_SESSION: u32 = 1 << 3;
pub const BUSY_FSP_QUEUE: u32 = 1 << 4;

/// Snapshot returned by [`check_gb202_idle_for_boot`] before any FSP traffic or BME enable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gb202IdleCheck {
    pub boot42: u32,
    pub wpr2_hi: u32,
    pub riscv_cpuctl: u32,
    pub therm_i2cs_scratch: u32,
    pub busy_mask: u32,
}

impl Gb202IdleCheck {
    pub const fn is_idle(&self) -> bool {
        self.busy_mask == 0
    }
}

/// FSP EMEM RM channel index (`FSP_EMEM_CHANNEL_RM`).
pub const FSP_EMEM_CHANNEL_RM: u32 = 0;
/// FSP EMEM channel 0 capacity in bytes (`FSP_EMEM_CHANNEL_RM_SIZE`).
pub const FSP_EMEM_CHANNEL_RM_SIZE: usize = 1024;
/// EMEM block width in 32-bit dwords (`DWORDS_PER_EMEM_BLOCK`).
pub const DWORDS_PER_EMEM_BLOCK: u32 = 64;

/// MCTP vendor-defined PCI message type (`MCTP_MSG_HEADER_TYPE_VENDOR_PCI`).
pub const MCTP_MSG_TYPE_VENDOR_PCI: u8 = 0x7e;
/// PCI Vendor ID for NVIDIA (`MCTP_MSG_HEADER_VENDOR_ID_NV`).
pub const MCTP_VENDOR_ID_NV: u16 = 0x10de;
/// Size of packed `MCTP_HEADER` (4 B transport hdr + 1 B msgType + 2 B vendorId).
pub const MCTP_HEADER_BYTES: usize = 7;

/// NVDM message types (`fsp_nvdm_format.h`).
pub const NVDM_TYPE_COT: u8 = 0x14;
pub const NVDM_TYPE_FSP_RESPONSE: u8 = 0x15;
pub const NVDM_TYPE_CAPS_QUERY: u8 = 0x16;
pub const NVDM_TYPE_INFOROM: u8 = 0x17;
pub const NVDM_TYPE_SMBPBI: u8 = 0x18;
pub const NVDM_TYPE_CLOCK_BOOST: u8 = 0x20;

/// Clock boost RPC submessage IDs (`fsp_clock_boost_rpc.h`).
pub const FSP_CLOCK_BOOST_DISABLE: u8 = 0x0;
pub const FSP_CLOCK_BOOST_ENABLE: u8 = 0x1;

/// FSP return codes (`kern_fsp_retval.h`).
pub const FSP_OK: u32 = 0x00;
pub const FSP_ERR_IFS_ERR_INVALID_STATE: u32 = 0x9e;
pub const FSP_ERR_IFR_FILE_NOT_FOUND: u32 = 0x9f;
pub const FSP_ERR_IFS_ERR_NOT_SUPPORTED: u32 = 0xa0;
pub const FSP_ERR_IFS_ERR_INVALID_DATA: u32 = 0xa1;
pub const FSP_ERR_PRC_ERROR_INVALID_KNOB_ID: u32 = 0x1e3;

/// Blackwell COT v2 parameters (`g_kern_fsp_nvoc.c`).
pub const FSP_COT_VERSION_V2: u16 = 2;
pub const FSP_COT_HASH_SIZE: usize = 48;
pub const FSP_COT_SIG_SIZE_GB202: usize = 96;
pub const FSP_COT_PKEY_SIZE_GB202: usize = 97;
pub const FSP_COT_MAX_KEY_OR_SIG_BYTES: usize = 384;

/// Exact packed `sizeof(NVDM_PAYLOAD_COT)` (`kern_fsp_cot_payload.h`).
pub const NVDM_PAYLOAD_COT_BYTES: usize = 860;
/// Single-packet wire size for `NVDM_TYPE_COT` (`8 B MCTP+NVDM + 860 B payload`).
pub const COT_V2_PACKET_BYTES: usize = 8 + NVDM_PAYLOAD_COT_BYTES;
/// Exact packed `sizeof(NVDM_PAYLOAD_COMMAND_RESPONSE)`.
pub const NVDM_PAYLOAD_CMD_RESPONSE_BYTES: usize = 12;
/// Exact `sizeof(GSP_FMC_BOOT_PARAMS)` (`gspifpub.h`, C-aligned).
pub const GSP_FMC_BOOT_PARAMS_BYTES: usize = 88;

/// `GSP_DMA_TARGET` enum values (`gspifpub.h`).
pub const GSP_DMA_TARGET_LOCAL_FB: u32 = 0;
pub const GSP_DMA_TARGET_COHERENT_SYSTEM: u32 = 1;
pub const GSP_DMA_TARGET_NONCOHERENT_SYSTEM: u32 = 2;

/// `memmgrGetFBEndReserveSizeEstimate_GB100` (`0x22_0000`).
pub const GB202_FB_END_RESERVE_ESTIMATE: u64 = 0x22_0000;
/// 2 MiB alignment required for `frtsVidmemOffset` when `kpmuReservedMemorySizeGet != 0`.
pub const GB202_FRTS_VIDMEM_ALIGN: u64 = 0x20_0000;

/// Computes `NVDM_PAYLOAD_COT.frtsVidmemOffset` on GB202 matching `kfspPrepareBootCommands_GH100`:
/// `align_up(0x22_0000 + pmu_reserved (0x192_0000), 0x20_0000) = 0x1C0_0000` (28 MiB).
pub const fn frts_vidmem_offset_gb202(wpr_end_margin: u64) -> u64 {
    let base = GB202_FB_END_RESERVE_ESTIMATE + (GSP_PMU_RESERVED_SIZE_GB202 as u64);
    let aligned_base = (base + (GB202_FRTS_VIDMEM_ALIGN - 1)) & !(GB202_FRTS_VIDMEM_ALIGN - 1);
    let aligned_margin =
        (wpr_end_margin + (GB202_FRTS_VIDMEM_ALIGN - 1)) & !(GB202_FRTS_VIDMEM_ALIGN - 1);
    aligned_base + aligned_margin
}

/// Default timeouts in microseconds matching MIT open-gpu-kernel-modules 580.178.04.
pub const BAR_FIREWALL_TIMEOUT_US: u32 = 500_000;
pub const FSP_SECURE_BOOT_TIMEOUT_US: u32 = 5_000_000;
pub const FSP_RPC_TIMEOUT_US: u32 = 4_000_000;
pub const GSP_TARGET_MASK_TIMEOUT_US: u32 = 4_000_000;
pub const GSP_LOCKDOWN_TIMEOUT_US: u32 = 4_000_000;
pub const GSP_TEARDOWN_TIMEOUT_US: u32 = 4_000_000;
pub const GSP_ENGINE_RESET_STEP_TIMEOUT_US: u32 = 1_000;

/// Errors returned by FSP EMEM / COT / GSP-FMC boot and teardown steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FspError {
    /// Register or config-space I/O error.
    Io(NvStatus),
    /// Invalid arguments or caller scratch buffer too small.
    InvalidData,
    /// Timeout waiting for hardware or FSP response.
    Timeout,
    /// EMEM auto-increment counter check failed after write or read.
    EmemOffsetMismatch { expected: u32, observed: u32 },
    /// Malformed MCTP / NVDM response header.
    BadMctpHeader,
    /// FSP returned a non-zero error code in `NVDM_PAYLOAD_COMMAND_RESPONSE`.
    FspCommandFailed {
        task_id: u32,
        command_nvdm_type: u32,
        error_code: u32,
    },
    /// GSP-FMC logged a non-zero fatal boot error in `NV_PGSP_FALCON_MAILBOX0`.
    GspFmcError(u32),
    /// RISC-V core was not active (`CPUCTL.ACTIVE_STAT == 0`) after lockdown release.
    RiscvNotActive,
}

impl FspError {
    /// Maps an `FspError` onto a standard `NvStatus` code.
    pub const fn to_nv_status(self) -> NvStatus {
        match self {
            Self::Io(s) => s,
            Self::InvalidData | Self::BadMctpHeader => NvStatus(0x25), // NV_ERR_INVALID_DATA
            Self::Timeout => NvStatus(0x65),                           // NV_ERR_TIMEOUT
            Self::EmemOffsetMismatch { .. } => NvStatus(0x40),         // NV_ERR_INVALID_STATE
            Self::FspCommandFailed { error_code, .. } => fsp_error_to_nv_status(error_code),
            Self::GspFmcError(_) | Self::RiscvNotActive => NvStatus(0x52), // NV_ERR_NOT_READY
        }
    }
}

/// Maps an FSP response error code to `NvStatus` (`kfspErrorCode2NvStatusMap_GH100`).
pub const fn fsp_error_to_nv_status(error_code: u32) -> NvStatus {
    match error_code {
        FSP_OK => NvStatus::OK,
        FSP_ERR_IFR_FILE_NOT_FOUND => NvStatus(0x57), // NV_ERR_OBJECT_NOT_FOUND
        FSP_ERR_IFS_ERR_INVALID_STATE | FSP_ERR_IFS_ERR_INVALID_DATA => NvStatus(0x25),
        FSP_ERR_PRC_ERROR_INVALID_KNOB_ID => NvStatus(0x1f), // NV_ERR_INVALID_ARGUMENT
        _ => NvStatus(0xffff),                               // NV_ERR_GENERIC
    }
}

#[inline]
fn wr_u16_le(buf: &mut [u8], off: usize, v: u16) {
    let b = v.to_le_bytes();
    buf[off] = core::hint::black_box(b[0]);
    buf[off + 1] = core::hint::black_box(b[1]);
}

#[inline]
fn wr_u32_le(buf: &mut [u8], off: usize, v: u32) {
    let b = v.to_le_bytes();
    buf[off] = core::hint::black_box(b[0]);
    buf[off + 1] = core::hint::black_box(b[1]);
    buf[off + 2] = core::hint::black_box(b[2]);
    buf[off + 3] = core::hint::black_box(b[3]);
}

#[inline]
fn wr_u64_le(buf: &mut [u8], off: usize, v: u64) {
    let b = v.to_le_bytes();
    let mut i = 0usize;
    while i < 8 {
        buf[off + i] = core::hint::black_box(b[i]);
        i += 1;
    }
}

#[inline]
fn rd_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([
        core::hint::black_box(buf[off]),
        core::hint::black_box(buf[off + 1]),
        core::hint::black_box(buf[off + 2]),
        core::hint::black_box(buf[off + 3]),
    ])
}

#[inline]
fn zero_bytes_novec(dst: &mut [u8]) {
    let mut i = 0usize;
    while i < dst.len() {
        dst[i] = core::hint::black_box(0u8);
        i += 1;
    }
}

#[inline]
fn copy_bytes_novec(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    let mut i = 0usize;
    while i < n {
        dst[i] = core::hint::black_box(src[i]);
        i += 1;
    }
}

/// Builds the 32-bit MCTP transport header (`kfspCreateMctpHeader_GH100`).
pub const fn create_mctp_header(som: bool, eom: bool, seid: u8, seq: u8) -> u32 {
    ((som as u32) << 31)
        | ((eom as u32) << 30)
        | (((seq as u32) & 0x3) << 28)
        | ((seid as u32) << 16)
}

/// Builds the 32-bit NVDM payload header (`kfspCreateNvdmHeader_GH100`).
pub const fn create_nvdm_header(nvdm_type: u8) -> u32 {
    (MCTP_MSG_TYPE_VENDOR_PCI as u32)
        | ((MCTP_VENDOR_ID_NV as u32) << 8)
        | ((nvdm_type as u32) << 24)
}

/// Maps `nvdm_type` to MCTP SEID (`kfspNvdmToSeid_GH100`).
pub const fn nvdm_to_seid(nvdm_type: u8) -> u8 {
    match nvdm_type {
        NVDM_TYPE_INFOROM => 1,
        _ => 0,
    }
}

/// Decoded `NVDM_PAYLOAD_COMMAND_RESPONSE` (`nvdm_payload_cmd_response.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FspCommandResponse {
    pub nvdm_type: u8,
    pub task_id: u32,
    pub command_nvdm_type: u32,
    pub error_code: u32,
}

/// Packet framing state decoded from MCTP SOM/EOM flags (`MCTP_PACKET_STATE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MctpPacketState {
    Start,
    Intermediate,
    End,
    SinglePacket,
}

/// Decodes MCTP SOM/EOM state and validates the NVDM payload header when SOM=1.
pub fn parse_mctp_packet_state(pkt: &[u8]) -> Result<(MctpPacketState, u8), FspError> {
    if pkt.len() < 4 {
        return Err(FspError::BadMctpHeader);
    }
    let mctp_hdr = rd_u32_le(pkt, 0);
    let som = (mctp_hdr >> 31) & 1;
    let eom = (mctp_hdr >> 30) & 1;
    let tag = ((mctp_hdr >> 24) & 0x7) as u8;
    let state = match (som, eom) {
        (1, 0) => MctpPacketState::Start,
        (0, 1) => MctpPacketState::End,
        (1, 1) => MctpPacketState::SinglePacket,
        _ => MctpPacketState::Intermediate,
    };
    if matches!(state, MctpPacketState::Start | MctpPacketState::SinglePacket) {
        if pkt.len() < MCTP_HEADER_BYTES + 1 {
            return Err(FspError::BadMctpHeader);
        }
        let payload_hdr = rd_u32_le(pkt, 4);
        let msg_type = (payload_hdr & 0x7f) as u8;
        let vendor_id = ((payload_hdr >> 8) & 0xffff) as u16;
        if msg_type != MCTP_MSG_TYPE_VENDOR_PCI || vendor_id != MCTP_VENDOR_ID_NV {
            return Err(FspError::BadMctpHeader);
        }
    }
    Ok((state, tag))
}

/// Validates and decodes a single-packet `NVDM_TYPE_FSP_RESPONSE` response buffer.
///
/// Mirrors `kfspReadMessage` + `kfspProcessNvdmMessage_GH100` + `kfspProcessCommandResponse_GH100`:
/// payload starts at byte offset 7 (`sizeof(MCTP_HEADER)`), where byte 7 is `nvdmType`
/// and bytes 8..20 hold packed `NVDM_PAYLOAD_COMMAND_RESPONSE`.
pub fn decode_fsp_response_packet(pkt: &[u8]) -> Result<FspCommandResponse, FspError> {
    let (state, _tag) = parse_mctp_packet_state(pkt)?;
    if state != MctpPacketState::SinglePacket {
        return Err(FspError::BadMctpHeader);
    }
    if pkt.len() < MCTP_HEADER_BYTES + 1 + NVDM_PAYLOAD_CMD_RESPONSE_BYTES {
        return Err(FspError::InvalidData);
    }
    let nvdm_type = core::hint::black_box(pkt[MCTP_HEADER_BYTES]);
    if nvdm_type != NVDM_TYPE_FSP_RESPONSE && nvdm_type != NVDM_TYPE_SMBPBI {
        return Err(FspError::BadMctpHeader);
    }
    let body = MCTP_HEADER_BYTES + 1;
    let rsp = FspCommandResponse {
        nvdm_type,
        task_id: rd_u32_le(pkt, body),
        command_nvdm_type: rd_u32_le(pkt, body + 4),
        error_code: rd_u32_le(pkt, body + 8),
    };
    if rsp.error_code != FSP_OK {
        return Err(FspError::FspCommandFailed {
            task_id: rsp.task_id,
            command_nvdm_type: rsp.command_nvdm_type,
            error_code: rsp.error_code,
        });
    }
    Ok(rsp)
}

/// Inputs for serializing packed 860-byte `NVDM_PAYLOAD_COT` (`kern_fsp_cot_payload.h`).
#[derive(Clone, Copy, Debug)]
pub struct NvdmPayloadCotInputs<'a> {
    pub version: u16,
    pub gsp_fmc_sysmem_offset: u64,
    pub frts_sysmem_offset: u64,
    pub frts_sysmem_size: u32,
    pub frts_vidmem_offset: u64,
    pub frts_vidmem_size: u32,
    pub hash384: &'a [u8],
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
    pub gsp_boot_args_sysmem_offset: u64,
}

impl<'a> NvdmPayloadCotInputs<'a> {
    /// Constructs canonical GB202 COT v2 inputs using MIT `GSP_FMC_GFW_PROD_GB202` metadata.
    pub const fn gb202_prod(
        gsp_fmc_sysmem_offset: u64,
        gsp_boot_args_sysmem_offset: u64,
        wpr_end_margin: u64,
    ) -> Self {
        Self {
            version: FSP_COT_VERSION_V2,
            gsp_fmc_sysmem_offset,
            frts_sysmem_offset: 0,
            frts_sysmem_size: 0,
            frts_vidmem_offset: frts_vidmem_offset_gb202(wpr_end_margin),
            frts_vidmem_size: GSP_FRTS_SIZE_GB202 as u32,
            hash384: GSP_FMC_GFW_PROD_GB202.hash384,
            public_key: GSP_FMC_GFW_PROD_GB202.public_key,
            signature: GSP_FMC_GFW_PROD_GB202.signature,
            gsp_boot_args_sysmem_offset,
        }
    }

    /// Serializes the exact packed 860-byte `NVDM_PAYLOAD_COT` into `out`.
    #[inline(never)]
    pub fn encode_payload(&self, out: &mut [u8]) -> Option<usize> {
        if out.len() < NVDM_PAYLOAD_COT_BYTES {
            return None;
        }
        if self.hash384.len() != FSP_COT_HASH_SIZE
            || self.public_key.is_empty()
            || self.public_key.len() > FSP_COT_MAX_KEY_OR_SIG_BYTES
            || self.signature.is_empty()
            || self.signature.len() > FSP_COT_MAX_KEY_OR_SIG_BYTES
        {
            return None;
        }
        if self.version == FSP_COT_VERSION_V2
            && (self.public_key.len() != FSP_COT_PKEY_SIZE_GB202
                || self.signature.len() != FSP_COT_SIG_SIZE_GB202)
        {
            return None;
        }
        zero_bytes_novec(&mut out[..NVDM_PAYLOAD_COT_BYTES]);
        wr_u16_le(out, 0, self.version);
        wr_u16_le(out, 2, NVDM_PAYLOAD_COT_BYTES as u16);
        wr_u64_le(out, 4, self.gsp_fmc_sysmem_offset);
        wr_u64_le(out, 12, self.frts_sysmem_offset);
        wr_u32_le(out, 20, self.frts_sysmem_size);
        wr_u64_le(out, 24, self.frts_vidmem_offset);
        wr_u32_le(out, 32, self.frts_vidmem_size);
        copy_bytes_novec(&mut out[36..36 + FSP_COT_HASH_SIZE], self.hash384);
        copy_bytes_novec(
            &mut out[84..84 + self.public_key.len()],
            self.public_key,
        );
        copy_bytes_novec(
            &mut out[468..468 + self.signature.len()],
            self.signature,
        );
        wr_u64_le(out, 852, self.gsp_boot_args_sysmem_offset);
        Some(NVDM_PAYLOAD_COT_BYTES)
    }

    /// Serializes the complete 868-byte single-packet MCTP+NVDM `NVDM_TYPE_COT` frame.
    #[inline(never)]
    pub fn encode_wire_packet(&self, out: &mut [u8]) -> Option<usize> {
        if out.len() < COT_V2_PACKET_BYTES {
            return None;
        }
        wr_u32_le(out, 0, create_mctp_header(true, true, nvdm_to_seid(NVDM_TYPE_COT), 0));
        wr_u32_le(out, 4, create_nvdm_header(NVDM_TYPE_COT));
        let n = self.encode_payload(&mut out[8..])?;
        Some(8 + n)
    }
}

/// 88-byte C-aligned `GSP_FMC_BOOT_PARAMS` (`gspifpub.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspFmcBootParams {
    pub regkeys: u32,
    pub boot_target: u32,
    pub gsp_rm_desc_size: u32,
    pub gsp_rm_desc_offset: u64,
    pub wpr_carveout_offset: u64,
    pub wpr_carveout_size: u32,
    pub is_gsp_rm_boot: bool,
    pub rm_target: u32,
    pub boot_args_offset: u64,
    pub spdm_target: u32,
    pub spdm_payload_offset: u64,
    pub spdm_payload_size: u32,
    pub flush_sysmem_addr_lo: u32,
    pub flush_sysmem_addr_hi: u32,
}

impl GspFmcBootParams {
    /// Normal bare-metal non-CC GSP-RM boot parameters (`kgspSetupGspFmcArgs_GH100`).
    pub const fn normal_boot(wpr_meta_dma: u64, libos_args_dma: u64) -> Self {
        Self {
            regkeys: 0,
            boot_target: GSP_DMA_TARGET_COHERENT_SYSTEM,
            gsp_rm_desc_size: 256,
            gsp_rm_desc_offset: wpr_meta_dma,
            wpr_carveout_offset: 0,
            wpr_carveout_size: 0,
            is_gsp_rm_boot: true,
            rm_target: GSP_DMA_TARGET_COHERENT_SYSTEM,
            boot_args_offset: libos_args_dma,
            spdm_target: 0,
            spdm_payload_offset: 0,
            spdm_payload_size: 0,
            flush_sysmem_addr_lo: 0,
            flush_sysmem_addr_hi: 0,
        }
    }

    /// Serializes the exact 88-byte C-aligned `GSP_FMC_BOOT_PARAMS` into `out`.
    #[inline(never)]
    pub fn encode_le_bytes(&self, out: &mut [u8]) -> Option<usize> {
        if out.len() < GSP_FMC_BOOT_PARAMS_BYTES {
            return None;
        }
        zero_bytes_novec(&mut out[..GSP_FMC_BOOT_PARAMS_BYTES]);
        wr_u32_le(out, 0, self.regkeys);
        // [4..8]: natural 8-byte alignment padding before GSP_ACR_BOOT_GSP_RM_PARAMS
        wr_u32_le(out, 8, self.boot_target);
        wr_u32_le(out, 12, self.gsp_rm_desc_size);
        wr_u64_le(out, 16, self.gsp_rm_desc_offset);
        wr_u64_le(out, 24, self.wpr_carveout_offset);
        wr_u32_le(out, 32, self.wpr_carveout_size);
        out[36] = core::hint::black_box(u8::from(self.is_gsp_rm_boot));
        // [37..40]: trailing padding of GSP_ACR_BOOT_GSP_RM_PARAMS
        wr_u32_le(out, 40, self.rm_target);
        // [44..48]: padding before bootArgsOffset (u64)
        wr_u64_le(out, 48, self.boot_args_offset);
        wr_u32_le(out, 56, self.spdm_target);
        // [60..64]: padding before payloadBufferOffset (u64)
        wr_u64_le(out, 64, self.spdm_payload_offset);
        wr_u32_le(out, 72, self.spdm_payload_size);
        // [76..80]: trailing padding of GSP_SPDM_PARAMS
        wr_u32_le(out, 80, self.flush_sysmem_addr_lo);
        wr_u32_le(out, 84, self.flush_sysmem_addr_hi);
        Some(GSP_FMC_BOOT_PARAMS_BYTES)
    }
}

/// LIBOS 3 log buffer specification (`_kgspInitLibosLoggingStructures`, release build).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Libos3LogSpec {
    pub name: [u8; 8],
    pub bytes: u64,
}

/// Number of LIBOS 3 log regions registered on bare-metal GB202 (`LOG_IDX_LIBOS3_SIZE`).
pub const LIBOS3_LOG_COUNT: usize = 7;
/// Serialized byte length of 7 LIBOS 3 log entries + `RMARGS` + 1 zero terminator (`9 * 32`).
pub const LIBOS3_INIT_ARGS_BYTES: usize = (LIBOS3_LOG_COUNT + 2) * 32;

/// Exact bare-metal LIBOS 3 log regions in `kernel_gsp.c` registration order.
pub const LIBOS3_LOG_SPECS: [Libos3LogSpec; LIBOS3_LOG_COUNT] = [
    Libos3LogSpec { name: *b"LOGINIT\0", bytes: 0x1_0000 },
    Libos3LogSpec { name: *b"LOGINTR\0", bytes: 0x1_0000 },
    Libos3LogSpec { name: *b"LOGRM\0\0\0", bytes: 0x1_0000 },
    Libos3LogSpec { name: *b"LOGMNOC\0", bytes: 0x1_0000 },
    Libos3LogSpec { name: *b"LOGDBG\0\0", bytes: 0x1_0000 },
    Libos3LogSpec { name: *b"LOGROOT\0", bytes: 0x0_1000 },
    Libos3LogSpec { name: *b"LOGKRNL\0", bytes: 0x1_0000 },
];

/// Encodes all 7 LIBOS 3 log `LibosMemoryRegionInitArgument` entries plus `RMARGS` and a
/// 32-byte zero terminator into `out` (`LIBOS3_INIT_ARGS_BYTES = 288` bytes).
#[inline(never)]
pub fn encode_libos3_init_args(
    log_pas: &[u64; LIBOS3_LOG_COUNT],
    rmargs_pa: u64,
    out: &mut [u8],
) -> Option<usize> {
    if out.len() < LIBOS3_INIT_ARGS_BYTES {
        return None;
    }
    zero_bytes_novec(&mut out[..LIBOS3_INIT_ARGS_BYTES]);
    let mut i = 0usize;
    while i < LIBOS3_LOG_COUNT {
        let entry = LibosMemoryRegionInitArgument::new(
            LIBOS3_LOG_SPECS[i].name,
            log_pas[i],
            LIBOS3_LOG_SPECS[i].bytes,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        );
        let base = i * 32;
        wr_u64_le(out, base, entry.id8);
        wr_u64_le(out, base + 8, entry.pa);
        wr_u64_le(out, base + 16, entry.size);
        out[base + 24] = core::hint::black_box(entry.kind);
        out[base + 25] = core::hint::black_box(entry.loc);
        i += 1;
    }
    let rmargs = LibosMemoryRegionInitArgument::new(
        *b"RMARGS\0\0",
        rmargs_pa,
        GSP_ARGUMENTS_580_REGION_BYTES,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    );
    let base = LIBOS3_LOG_COUNT * 32;
    wr_u64_le(out, base, rmargs.id8);
    wr_u64_le(out, base + 8, rmargs.pa);
    wr_u64_le(out, base + 16, rmargs.size);
    out[base + 24] = core::hint::black_box(rmargs.kind);
    out[base + 25] = core::hint::black_box(rmargs.loc);
    Some(LIBOS3_INIT_ARGS_BYTES)
}

/// Builds a GB202 `GspFwWprMeta` using the embedded MIT `GSP_RM_BOOT_GB202_PROD` descriptor.
pub fn build_wpr_meta_gb202_prod(
    fb_size: u64,
    radix3_elf_dma: u64,
    radix3_elf_bytes: u64,
    bootloader_dma: u64,
    signature_dma: u64,
    signature_bytes: u64,
    crash_report_dma: u64,
    crash_report_bytes: u32,
) -> GspFwWprMeta {
    let boot = &GSP_RM_BOOT_GB202_PROD;
    init_wpr_meta_gb202(&Gb202WprInputs {
        fb_size,
        sysmem_addr_of_radix3_elf: radix3_elf_dma,
        size_of_radix3_elf: radix3_elf_bytes,
        sysmem_addr_of_bootloader: bootloader_dma,
        size_of_bootloader: boot.image.len() as u64,
        bootloader_code_offset: u64::from(boot.desc.monitor_code_offset),
        bootloader_data_offset: u64::from(boot.desc.monitor_data_offset),
        bootloader_manifest_offset: u64::from(boot.desc.manifest_offset),
        sysmem_addr_of_signature: signature_dma,
        size_of_signature: signature_bytes,
        sysmem_addr_of_crash_report: crash_report_dma,
        size_of_crash_report: crash_report_bytes,
    })
}

/// Populates a GB202 production `GspFwWprMeta` in place (zero stack copy / zero `memset`/`memcpy`).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn write_wpr_meta_gb202_prod(
    out: &mut GspFwWprMeta,
    fb_size: u64,
    radix3_elf_dma: u64,
    radix3_elf_bytes: u64,
    bootloader_dma: u64,
    signature_dma: u64,
    signature_bytes: u64,
    crash_report_dma: u64,
    crash_report_bytes: u32,
) {
    let boot = &GSP_RM_BOOT_GB202_PROD;
    init_wpr_meta_gb202_into(
        out,
        &Gb202WprInputs {
            fb_size,
            sysmem_addr_of_radix3_elf: radix3_elf_dma,
            size_of_radix3_elf: radix3_elf_bytes,
            sysmem_addr_of_bootloader: bootloader_dma,
            size_of_bootloader: boot.image.len() as u64,
            bootloader_code_offset: u64::from(boot.desc.monitor_code_offset),
            bootloader_data_offset: u64::from(boot.desc.monitor_data_offset),
            bootloader_manifest_offset: u64::from(boot.desc.manifest_offset),
            sysmem_addr_of_signature: signature_dma,
            size_of_signature: signature_bytes,
            sysmem_addr_of_crash_report: crash_report_dma,
            size_of_crash_report: crash_report_bytes,
        },
    );
}

/// Re-export GB202 heap calculator for callers using `fsp_cot`.
pub const fn gsp_fw_heap_size_gb202(fb_size: u64) -> u64 {
    fw_heap_size_gb202(fb_size)
}

/// `kbifPollBarFirewallDisengage_GB202`: polls PCI config offset `0x2B8` bit 24 until 0.
#[inline(never)]
pub fn poll_bar_firewall_disengage_gb202<R, D>(
    mut read_cfg32: R,
    mut delay_us: D,
    timeout_us: u32,
) -> Result<(), FspError>
where
    R: FnMut(u32) -> Result<u32, NvStatus>,
    D: FnMut(u32),
{
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    loop {
        let val = read_cfg32(reg::NV_EP_PCFG_GPU_VSEC_DEBUG_SEC_2).map_err(FspError::Io)?;
        if val != 0xffff_ffff && (val & reg::BAR_FIREWALL_ENGAGE_BIT) == 0 {
            return Ok(());
        }
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }
}

/// `kfspWaitForSecureBoot_GB202`: polls `NV_THERM_I2CS_SCRATCH` (`0x00AD_00BC`) until `0xFF`.
#[inline(never)]
pub fn wait_for_secure_boot_gb202<H: SequencerHost>(
    host: &mut H,
    timeout_us: u32,
) -> Result<(), FspError> {
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    loop {
        let val = host
            .read32(reg::NV_THERM_I2CS_SCRATCH_GB202)
            .map_err(FspError::Io)?;
        if val == reg::FSP_BOOT_COMPLETE_SUCCESS {
            return Ok(());
        }
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }
}

/// Verifies GB202 is healthy and idle before any FSP EMEM traffic or bus master enable:
/// - `PMC_BOOT_42` (`0x0000_0A00`) is non-zero and not a bus/PRI error (`0xbadf0200` / `0xffffffff`)
/// - `NV_PFB_PRI_MMU_WPR2_ADDR_HI` (`0x001F_A828`) bits `[31:4] == 0` (`kgspIsWpr2Up_GH100`)
/// - `NV_PGSP_RISCV_CPUCTL` (`0x0011_1388`) has `ACTIVE_STAT == 0` (`kflcnIsRiscvActive_GA102`)
#[inline(never)]
pub fn check_gb202_idle_for_boot<H: RegisterIo>(host: &mut H) -> Result<Gb202IdleCheck, FspError> {
    let boot42 = host.read32(reg::NV_PMC_BOOT_42).map_err(FspError::Io)?;
    let wpr2_hi = host
        .read32(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI)
        .map_err(FspError::Io)?;
    let riscv_cpuctl = host
        .read32(reg::NV_PGSP_RISCV_CPUCTL)
        .map_err(FspError::Io)?;
    let therm_i2cs_scratch = host
        .read32(reg::NV_THERM_I2CS_SCRATCH_GB202)
        .map_err(FspError::Io)?;

    let mut busy_mask = 0u32;
    if boot42 == 0 || is_pri_or_bus_error(boot42) {
        busy_mask |= BUSY_BAD_BOOT42;
    }
    if is_pri_or_bus_error(wpr2_hi) || (wpr2_hi >> 4) != 0 {
        busy_mask |= BUSY_WPR2_UP;
    }
    // Before FSP COT v2, FSP holds the PRI target mask over NV_PGSP_* (reads 0xBADF_41xx,
    // `privErrTargetLocked` in kern_fsp_gh100.c:1103), proving GSP has not been released yet.
    let gsp_target_locked =
        (riscv_cpuctl & reg::PRIV_ERR_TARGET_LOCKED_MASK) == reg::PRIV_ERR_TARGET_LOCKED;
    if !gsp_target_locked
        && (is_pri_or_bus_error(riscv_cpuctl)
            || (riscv_cpuctl & reg::RISCV_CPUCTL_ACTIVE_STAT_BIT) != 0)
    {
        busy_mask |= BUSY_RISCV_ACTIVE;
    }
    Ok(Gb202IdleCheck {
        boot42,
        wpr2_hi,
        riscv_cpuctl,
        therm_i2cs_scratch,
        busy_mask,
    })
}

/// `kmemsysReadUsableFbSize_GA102` (dispatched for GB202): reads `0x0011_83A4 << 20`.
#[inline(never)]
pub fn read_usable_fb_size_gb202<H: RegisterIo>(host: &mut H) -> Result<u64, NvStatus> {
    let mb = host.read32(reg::NV_USABLE_FB_SIZE_IN_MB)?;
    if mb == 0 || mb == 0xffff_ffff {
        return Err(NvStatus(0x40)); // NV_ERR_INVALID_STATE
    }
    Ok(u64::from(mb) << 20)
}

/// `kmemsysProgramSysmemFlushBuffer_GB10B` (dispatched for GB202):
/// writes raw unshifted 52-bit PA (`HI` `[51:32]` masked to `0x000f_ffff` first, then `LO` `[31:0]`).
#[inline(never)]
pub fn program_sysmem_flush_buffer_gb202<H: RegisterIo>(
    host: &mut H,
    flush_pa: u64,
) -> Result<(), NvStatus> {
    if flush_pa == 0 || (flush_pa & !u64::from(reg::FBHUB0_FLUSH_SYSMEM_ADDR_LO_MASK) & 0xff) != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let hi = (flush_pa >> 32) as u32;
    if (hi & !reg::FBHUB0_FLUSH_SYSMEM_ADDR_HI_MASK) != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let lo = flush_pa as u32;
    host.write32(
        reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI,
        hi & reg::FBHUB0_FLUSH_SYSMEM_ADDR_HI_MASK,
    )?;
    host.write32(reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO, lo)?;
    Ok(())
}

/// `tmrSetCurrentTime_GH100` (`timer_gh100.c`): reads `NV_PGC6_SCI_SEC_TIMER_TIME_0/1`
/// via hi-lo-hi loop, computes `sysTimerOffsetNs = os_time_ns - sec_timer_ns`, programs
/// `NV_PGC6_SCI_SYS_TIMER_OFFSET_1` then `_0 | UPDATE_TRIGGER`, and returns the offset
/// for `GspSystemInfo.sysTimerOffsetNs` (`+0x350`).
#[inline(never)]
pub fn set_current_time_gh100<H: RegisterIo>(
    host: &mut H,
    os_time_ns: u64,
) -> Result<u64, NvStatus> {
    let mut hi2 = host.read32(reg::NV_PGC6_SCI_SEC_TIMER_TIME_1)?;
    let mut lo = 0u32;
    let mut stable = false;
    let mut iter = 0u32;
    while iter < 16 {
        let hi = hi2;
        lo = host.read32(reg::NV_PGC6_SCI_SEC_TIMER_TIME_0)?;
        hi2 = host.read32(reg::NV_PGC6_SCI_SEC_TIMER_TIME_1)?;
        if hi == hi2 {
            stable = true;
            break;
        }
        iter += 1;
    }
    if !stable {
        return Err(NvStatus(0x40));
    }
    let sec_timer_ns = u64::from(lo) | (u64::from(hi2) << 32);
    if sec_timer_ns >= os_time_ns {
        return Err(NvStatus(0x40));
    }
    let offset_ns = os_time_ns - sec_timer_ns;
    host.write32(reg::NV_PGC6_SCI_SYS_TIMER_OFFSET_1, (offset_ns >> 32) as u32)?;
    host.write32(
        reg::NV_PGC6_SCI_SYS_TIMER_OFFSET_0,
        (offset_ns as u32) | reg::SCI_SYS_TIMER_OFFSET_UPDATE_TRIGGER,
    )?;
    Ok(offset_ns)
}

/// `kmemsysAssertSysmemFlushBufferValid_GB10B`: confirms HI/LO are not both zero.
#[inline(never)]
pub fn assert_sysmem_flush_buffer_valid_gb202<H: RegisterIo>(
    host: &mut H,
) -> Result<(), NvStatus> {
    let lo = host.read32(reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO)?;
    let hi = host.read32(reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI)?;
    if lo == 0 && hi == 0 {
        return Err(NvStatus(0x40));
    }
    Ok(())
}

fn ememc_offset_dwords(ememc: u32) -> u32 {
    let offs = (ememc >> reg::NV_PFSP_EMEMC_OFFS_SHIFT) & reg::NV_PFSP_EMEMC_OFFS_MASK;
    let blk = (ememc >> reg::NV_PFSP_EMEMC_BLK_SHIFT) & reg::NV_PFSP_EMEMC_BLK_MASK;
    offs + blk * DWORDS_PER_EMEM_BLOCK
}

fn config_ememc_ch0<H: RegisterIo>(
    host: &mut H,
    offset_dwords: u32,
    aincw: bool,
    aincr: bool,
) -> Result<(), FspError> {
    let blk = (offset_dwords / DWORDS_PER_EMEM_BLOCK) & reg::NV_PFSP_EMEMC_BLK_MASK;
    let offs = (offset_dwords % DWORDS_PER_EMEM_BLOCK) & reg::NV_PFSP_EMEMC_OFFS_MASK;
    let mut reg32 = (offs << reg::NV_PFSP_EMEMC_OFFS_SHIFT) | (blk << reg::NV_PFSP_EMEMC_BLK_SHIFT);
    if aincw {
        reg32 |= reg::NV_PFSP_EMEMC_AINCW;
    }
    if aincr {
        reg32 |= reg::NV_PFSP_EMEMC_AINCR;
    }
    host.write32(reg::NV_PFSP_EMEMC_0, reg32).map_err(FspError::Io)
}

/// `kfspCanSendPacket_GH100`: both command and message queues must be empty.
/// Rejects bus-drop (`0xFFFF_FFFF`) and PRI-error (`0xBADF_xxxx`) reads as `InvalidData`.
pub fn fsp_can_send_packet<H: RegisterIo>(host: &mut H) -> Result<bool, FspError> {
    let cmd_head = host.read32(reg::NV_PFSP_QUEUE_HEAD_0).map_err(FspError::Io)?;
    let cmd_tail = host.read32(reg::NV_PFSP_QUEUE_TAIL_0).map_err(FspError::Io)?;
    let msg_head = host.read32(reg::NV_PFSP_MSGQ_HEAD_0).map_err(FspError::Io)?;
    let msg_tail = host.read32(reg::NV_PFSP_MSGQ_TAIL_0).map_err(FspError::Io)?;
    if is_pri_or_bus_error(cmd_head)
        || is_pri_or_bus_error(cmd_tail)
        || is_pri_or_bus_error(msg_head)
        || is_pri_or_bus_error(msg_tail)
    {
        return Err(FspError::InvalidData);
    }
    Ok(cmd_head == cmd_tail && msg_head == msg_tail)
}

/// Raw readback of the four FSP EMEM channel-0 queue pointer registers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FspQueueSnapshot {
    pub cmd_head: u32,
    pub cmd_tail: u32,
    pub msg_head: u32,
    pub msg_tail: u32,
}

impl FspQueueSnapshot {
    pub const fn has_pri_or_bus_error(&self) -> bool {
        is_pri_or_bus_error(self.cmd_head)
            || is_pri_or_bus_error(self.cmd_tail)
            || is_pri_or_bus_error(self.msg_head)
            || is_pri_or_bus_error(self.msg_tail)
    }

    pub const fn is_idle(&self) -> bool {
        !self.has_pri_or_bus_error()
            && self.cmd_head == self.cmd_tail
            && self.msg_head == self.msg_tail
    }
}

/// Read-only snapshot of the four FSP EMEM channel-0 queue registers (`kfspCanSendPacket_GH100`).
#[inline(never)]
pub fn read_fsp_queue_snapshot<H: RegisterIo>(host: &mut H) -> Result<FspQueueSnapshot, FspError> {
    Ok(FspQueueSnapshot {
        cmd_head: host.read32(reg::NV_PFSP_QUEUE_HEAD_0).map_err(FspError::Io)?,
        cmd_tail: host.read32(reg::NV_PFSP_QUEUE_TAIL_0).map_err(FspError::Io)?,
        msg_head: host.read32(reg::NV_PFSP_MSGQ_HEAD_0).map_err(FspError::Io)?,
        msg_tail: host.read32(reg::NV_PFSP_MSGQ_TAIL_0).map_err(FspError::Io)?,
    })
}

/// Read-only pre-`CAPS_QUERY` FSP EMEM queue idle check (single sample).
#[inline(never)]
pub fn check_fsp_queues_idle_gb202<H: RegisterIo>(host: &mut H) -> Result<bool, FspError> {
    fsp_can_send_packet(host)
}

/// Finding #7: Read-only pre-`CAPS_QUERY` FSP EMEM queue idle poll matching stock
/// `kfspPollForCanSend_IMPL` (`kern_fsp.c:333-353`). Polls the four queue registers
/// without performing any writes for up to `timeout_us`. Fails immediately on PRI/bus
/// error or I/O failure, and returns `Err((FspError::Timeout, last_snap))` with the raw
/// register values if either queue never drains.
#[inline(never)]
pub fn poll_fsp_queues_idle_gb202<H: SequencerHost>(
    host: &mut H,
    timeout_us: u32,
) -> Result<FspQueueSnapshot, (FspError, FspQueueSnapshot)> {
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    loop {
        let snap = read_fsp_queue_snapshot(host).map_err(|e| (e, FspQueueSnapshot::default()))?;
        if snap.has_pri_or_bus_error() {
            return Err((FspError::InvalidData, snap));
        }
        if snap.is_idle() {
            return Ok(snap);
        }
        if elapsed >= timeout_us {
            return Err((FspError::Timeout, snap));
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }
}

/// `kfspIsResponseAvailable_GH100`: `MSGQ_HEAD(0) != MSGQ_TAIL(0)`.
pub fn fsp_is_response_available<H: RegisterIo>(host: &mut H) -> Result<bool, FspError> {
    let msg_head = host.read32(reg::NV_PFSP_MSGQ_HEAD_0).map_err(FspError::Io)?;
    let msg_tail = host.read32(reg::NV_PFSP_MSGQ_TAIL_0).map_err(FspError::Io)?;
    Ok(msg_head != msg_tail)
}

/// `kfspSendPacket_GH100`: waits for queue idle, streams dwords to `EMEMD(0)`, checks
/// auto-increment counter, then writes `QUEUE_TAIL(0)` BEFORE `QUEUE_HEAD(0) = 0`.
#[inline(never)]
pub fn fsp_send_packet<H: SequencerHost>(
    host: &mut H,
    packet: &[u8],
    timeout_us: u32,
) -> Result<(), FspError> {
    if packet.is_empty() || packet.len() > FSP_EMEM_CHANNEL_RM_SIZE {
        return Err(FspError::InvalidData);
    }
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    while !fsp_can_send_packet(host)? {
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }

    config_ememc_ch0(host, 0, true, false)?;
    let start_off = ememc_offset_dwords(host.read32(reg::NV_PFSP_EMEMC_0).map_err(FspError::Io)?);

    let full_dwords = packet.len() / 4;
    let mut i = 0usize;
    while i < full_dwords {
        let word = rd_u32_le(packet, i * 4);
        host.write32(reg::NV_PFSP_EMEMD_0, word).map_err(FspError::Io)?;
        i += 1;
    }
    let rem = packet.len() % 4;
    let mut words_written = full_dwords as u32;
    if rem != 0 {
        let mut tail_bytes = [0u8; 4];
        let mut k = 0usize;
        while k < rem {
            tail_bytes[k] = core::hint::black_box(packet[full_dwords * 4 + k]);
            k += 1;
        }
        let word = u32::from_le_bytes(tail_bytes);
        host.write32(reg::NV_PFSP_EMEMD_0, word).map_err(FspError::Io)?;
        words_written += 1;
    }

    let end_off = ememc_offset_dwords(host.read32(reg::NV_PFSP_EMEMC_0).map_err(FspError::Io)?);
    let delta = end_off.wrapping_sub(start_off);
    if delta != words_written {
        return Err(FspError::EmemOffsetMismatch {
            expected: words_written,
            observed: delta,
        });
    }

    let padded_bytes = words_written * 4;
    // Write QUEUE_TAIL first, then QUEUE_HEAD=0 to raise the FSP interrupt.
    host.write32(reg::NV_PFSP_QUEUE_TAIL_0, padded_bytes - 4)
        .map_err(FspError::Io)?;
    host.write32(reg::NV_PFSP_QUEUE_HEAD_0, 0)
        .map_err(FspError::Io)?;
    Ok(())
}

/// `kfspReadPacket_GH100`: reads one packet from `EMEMD(0)`, validates auto-increment,
/// and acknowledges by setting `MSGQ_TAIL(0) = MSGQ_HEAD(0)`.
#[inline(never)]
pub fn fsp_read_packet<H: RegisterIo>(host: &mut H, out: &mut [u8]) -> Result<usize, FspError> {
    let msg_head = host.read32(reg::NV_PFSP_MSGQ_HEAD_0).map_err(FspError::Io)?;
    let msg_tail = host.read32(reg::NV_PFSP_MSGQ_TAIL_0).map_err(FspError::Io)?;
    if msg_tail < msg_head {
        return Err(FspError::InvalidData);
    }
    let packet_size = (msg_tail - msg_head).checked_add(4).ok_or(FspError::InvalidData)? as usize;
    if packet_size < 4 || packet_size > out.len() || packet_size > FSP_EMEM_CHANNEL_RM_SIZE {
        return Err(FspError::InvalidData);
    }

    config_ememc_ch0(host, 0, false, true)?;
    let dwords = packet_size / 4;
    let mut i = 0usize;
    while i < dwords {
        let word = host.read32(reg::NV_PFSP_EMEMD_0).map_err(FspError::Io)?;
        wr_u32_le(out, i * 4, word);
        i += 1;
    }

    let end_off = ememc_offset_dwords(host.read32(reg::NV_PFSP_EMEMC_0).map_err(FspError::Io)?);
    // Acknowledge receipt by setting TAIL = HEAD (writes TAIL then HEAD per _kfspUpdateMsgQueueHeadTail_GH100).
    host.write32(reg::NV_PFSP_MSGQ_TAIL_0, msg_head)
        .map_err(FspError::Io)?;
    host.write32(reg::NV_PFSP_MSGQ_HEAD_0, msg_head)
        .map_err(FspError::Io)?;

    if end_off != dwords as u32 {
        return Err(FspError::EmemOffsetMismatch {
            expected: dwords as u32,
            observed: end_off,
        });
    }
    Ok(dwords * 4)
}

/// Sends an NVDM message over FSP EMEM ch 0 (single or multi-packet) and waits for and
/// validates the FSP command response (`kfspSendAndReadMessage`).
///
/// `pkt_scratch` must be at least `FSP_EMEM_CHANNEL_RM_SIZE` (1024) bytes (heap-backed in kernel).
#[inline(never)]
pub fn fsp_send_and_read_message<H: SequencerHost>(
    host: &mut H,
    nvdm_type: u8,
    payload: &[u8],
    pkt_scratch: &mut [u8],
    timeout_us: u32,
) -> Result<FspCommandResponse, FspError> {
    if pkt_scratch.len() < FSP_EMEM_CHANNEL_RM_SIZE {
        return Err(FspError::InvalidData);
    }
    let pkt = &mut pkt_scratch[..FSP_EMEM_CHANNEL_RM_SIZE];
    let seid = nvdm_to_seid(nvdm_type);
    let first_cap = FSP_EMEM_CHANNEL_RM_SIZE - 8;
    let single = payload.len() <= first_cap;
    let first_len = payload.len().min(first_cap);

    zero_bytes_novec(pkt);
    wr_u32_le(pkt, 0, create_mctp_header(true, single, seid, 0));
    wr_u32_le(pkt, 4, create_nvdm_header(nvdm_type));
    copy_bytes_novec(&mut pkt[8..8 + first_len], &payload[..first_len]);
    fsp_send_packet(host, &pkt[..8 + first_len], timeout_us)?;

    if !single {
        let mut sent = first_len;
        let mut seq = 0u8;
        let cont_cap = FSP_EMEM_CHANNEL_RM_SIZE - 4;
        while sent < payload.len() {
            let rem = payload.len() - sent;
            let last = rem <= cont_cap;
            let chunk = rem.min(cont_cap);
            seq = (seq + 1) & 0x3;
            zero_bytes_novec(&mut pkt[..4 + chunk]);
            wr_u32_le(pkt, 0, create_mctp_header(false, last, seid, seq));
            copy_bytes_novec(&mut pkt[4..4 + chunk], &payload[sent..sent + chunk]);
            fsp_send_packet(host, &pkt[..4 + chunk], timeout_us)?;
            sent += chunk;
        }
    }

    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    while !fsp_is_response_available(host)? {
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }

    let read_len = fsp_read_packet(host, pkt)?;
    decode_fsp_response_packet(&pkt[..read_len])
}

/// Encodes and transmits `NVDM_TYPE_COT` (v2) over FSP EMEM ch 0 and verifies the FSP response.
#[inline(never)]
pub fn fsp_send_cot_v2<H: SequencerHost>(
    host: &mut H,
    cot: &NvdmPayloadCotInputs<'_>,
    payload_scratch: &mut [u8],
    pkt_scratch: &mut [u8],
    timeout_us: u32,
) -> Result<FspCommandResponse, FspError> {
    let n = cot
        .encode_payload(payload_scratch)
        .ok_or(FspError::InvalidData)?;
    fsp_send_and_read_message(
        host,
        NVDM_TYPE_COT,
        &payload_scratch[..n],
        pkt_scratch,
        timeout_us,
    )
}

/// Read-only FSP capability query (`NVDM_TYPE_CAPS_QUERY` for `NVDM_TYPE_CLOCK_BOOST`).
/// Sends no COT v2, enables no clock boost, requires no bus mastering, and touches no WPR2.
#[inline(never)]
pub fn fsp_query_caps_gb202<H: SequencerHost>(
    host: &mut H,
    pkt_scratch: &mut [u8],
    timeout_us: u32,
) -> Result<FspCommandResponse, FspError> {
    let payload = [NVDM_TYPE_CLOCK_BOOST];
    fsp_send_and_read_message(host, NVDM_TYPE_CAPS_QUERY, &payload, pkt_scratch, timeout_us)
}

/// `kfspCheckForClockBoostCapability_GB100`: queries FSP for `NVDM_TYPE_CLOCK_BOOST` support.
#[inline(never)]
pub fn fsp_check_clock_boost_capability<H: SequencerHost>(
    host: &mut H,
    pkt_scratch: &mut [u8],
    timeout_us: u32,
) -> bool {
    fsp_query_caps_gb202(host, pkt_scratch, timeout_us).is_ok()
}

/// `kfspSendClockBoostRpc_GB100`: enables or disables FSP boot clock boost.
#[inline(never)]
pub fn fsp_send_clock_boost<H: SequencerHost>(
    host: &mut H,
    enable: bool,
    pkt_scratch: &mut [u8],
    timeout_us: u32,
) -> Result<FspCommandResponse, FspError> {
    let payload = [if enable {
        FSP_CLOCK_BOOST_ENABLE
    } else {
        FSP_CLOCK_BOOST_DISABLE
    }];
    fsp_send_and_read_message(
        host,
        NVDM_TYPE_CLOCK_BOOST,
        &payload,
        pkt_scratch,
        timeout_us,
    )
}

/// `kfspWaitForGspTargetMaskReleased_GH100`: polls `NV_PGSP_FALCON_HWCFG2` until non-zero
/// and `(val & 0xFFFF_FF00) != 0xBADF_4100`.
#[inline(never)]
pub fn wait_for_gsp_target_mask_released<H: SequencerHost>(
    host: &mut H,
    timeout_us: u32,
) -> Result<u32, FspError> {
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    loop {
        let val = host
            .read32(reg::NV_PGSP_FALCON_HWCFG2)
            .map_err(FspError::Io)?;
        if val == u32::MAX || (val & 0xffff_ff00) == 0xbadf_0200 {
            return Err(FspError::InvalidData);
        }
        if val != 0 && (val & reg::PRIV_ERR_TARGET_LOCKED_MASK) != reg::PRIV_ERR_TARGET_LOCKED {
            return Ok(val);
        }
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }
}

/// `_kgspLockdownReleasedOrFmcError` + error check (`kernel_gsp_gh100.c:492-541, 926-956`).
#[inline(never)]
pub fn wait_for_lockdown_released_or_fmc_error<H: SequencerHost>(
    host: &mut H,
    fmc_boot_params_pa: u64,
    timeout_us: u32,
) -> Result<(), FspError> {
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    let pa_lo = fmc_boot_params_pa as u32;
    let pa_hi = (fmc_boot_params_pa >> 32) as u32;
    loop {
        let mailbox0 = host
            .read32(reg::NV_PGSP_FALCON_MAILBOX0)
            .map_err(FspError::Io)?;
        if mailbox0 == u32::MAX || (mailbox0 & 0xffff_ff00) == 0xbadf_0200 {
            return Err(FspError::InvalidData);
        }
        let mut stale_boot_args = false;
        if mailbox0 != 0 {
            let mailbox1 = host
                .read32(reg::NV_PGSP_FALCON_MAILBOX1)
                .map_err(FspError::Io)?;
            if mailbox0 == pa_lo && mailbox1 == pa_hi {
                stale_boot_args = true;
            }
        }
        if !stale_boot_args {
            let hwcfg2 = host
                .read32(reg::NV_PGSP_FALCON_HWCFG2)
                .map_err(FspError::Io)?;
            if hwcfg2 == u32::MAX || (hwcfg2 & 0xffff_ff00) == 0xbadf_0200 {
                return Err(FspError::InvalidData);
            }
            let unlocked = !is_pri_or_bus_error(hwcfg2)
                && (hwcfg2 & reg::HWCFG2_RISCV_BR_PRIV_LOCKDOWN_BIT) == 0;
            let fmc_err = !is_pri_or_bus_error(mailbox0) && mailbox0 != 0;
            if unlocked || fmc_err {
                let final_mb0 = host
                    .read32(reg::NV_PGSP_FALCON_MAILBOX0)
                    .map_err(FspError::Io)?;
                if is_pri_or_bus_error(final_mb0) {
                    return Err(FspError::InvalidData);
                }
                if final_mb0 != 0 {
                    return Err(FspError::GspFmcError(final_mb0));
                }
                return Ok(());
            }
        }
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }
}

/// Completes post-lockdown GSP handoff (`kernel_gsp_gh100.c:962-975`): writes
/// `NV_PGSP_FALCON_OS = app_version` and confirms `kflcnIsRiscvActive` (`CPUCTL.ACTIVE_STAT == 1`).
#[inline(never)]
pub fn finish_gsp_fmc_handoff<H: RegisterIo>(
    host: &mut H,
    app_version: u32,
) -> Result<(), FspError> {
    host.write32(reg::NV_PGSP_FALCON_OS, app_version)
        .map_err(FspError::Io)?;
    let cpuctl = host
        .read32(reg::NV_PGSP_RISCV_CPUCTL)
        .map_err(FspError::Io)?;
    if is_pri_or_bus_error(cpuctl) || (cpuctl & reg::RISCV_CPUCTL_ACTIVE_STAT_BIT) == 0 {
        return Err(FspError::RiscvNotActive);
    }
    Ok(())
}

/// `kgspWaitForProcessorSuspend_TU102`: polls `NV_PGSP_FALCON_MAILBOX0 == 0x8000_0000`.
#[inline(never)]
pub fn wait_for_gsp_processor_suspend<H: SequencerHost>(
    host: &mut H,
    timeout_us: u32,
) -> Result<(), FspError> {
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    loop {
        let mb0 = host
            .read32(reg::NV_PGSP_FALCON_MAILBOX0)
            .map_err(FspError::Io)?;
        if mb0 == u32::MAX || (mb0 & 0xffff_ff00) == 0xbadf_0200 {
            return Err(FspError::InvalidData);
        }
        if mb0 == reg::GSP_PROCESSOR_SUSPENDED_MAILBOX0 {
            return Ok(());
        }
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }
}

/// `kflcnWaitForHaltRiscv_GA102`: polls `NV_PRISCV_RISCV_CPUCTL.HALTED == 1`.
/// Rejects `0xFFFF_FFFF` and `0xBADFxxxx` PRI errors so a bus/target-mask error never
/// masquerades as a halted RISC-V core.
#[inline(never)]
pub fn wait_for_riscv_halt<H: SequencerHost>(
    host: &mut H,
    timeout_us: u32,
) -> Result<(), FspError> {
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    loop {
        let cpuctl = host
            .read32(reg::NV_PGSP_RISCV_CPUCTL)
            .map_err(FspError::Io)?;
        if cpuctl == u32::MAX || (cpuctl & 0xffff_ff00) == 0xbadf_0200 {
            return Err(FspError::InvalidData);
        }
        if !is_pri_or_bus_error(cpuctl) && (cpuctl & reg::RISCV_CPUCTL_HALTED_BIT) != 0 {
            return Ok(());
        }
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }
}

/// `_kgspWaitForResetAccess` (`kernel_gsp_gb100.c`): polls `NV_PGSP_FALCON_RESET_PRIV_LEVEL_MASK`
/// (`0x0011_03C4`) until L0 read (bit 0) and L0 write (bit 4) are both enabled.
/// Used ONLY by sequencer `CORE_RESET` when GSP firmware explicitly requests a core reset.
#[inline(never)]
pub fn wait_for_reset_plm_gb202<H: SequencerHost>(
    host: &mut H,
    timeout_us: u32,
) -> Result<(), FspError> {
    let want = reg::RESET_PLM_L0_READ_ENABLE | reg::RESET_PLM_L0_WRITE_ENABLE;
    let step_us = 1_000u32;
    let mut elapsed = 0u32;
    loop {
        let plm = host
            .read32(reg::NV_PGSP_FALCON_RESET_PRIV_LEVEL_MASK)
            .map_err(FspError::Io)?;
        if plm == u32::MAX || (plm & 0xffff_ff00) == 0xbadf_0200 {
            return Err(FspError::InvalidData);
        }
        if !is_pri_or_bus_error(plm) && (plm & want) == want {
            return Ok(());
        }
        if elapsed >= timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(step_us);
        elapsed = elapsed.saturating_add(step_us);
    }
}

/// `kgspResetHw_GH100`: asserts `NV_PGSP_FALCON_ENGINE.RESET`, polls `RESET_STATUS == ASSERTED`
/// (`0`), deasserts `RESET`, and polls `RESET_STATUS == DEASSERTED` (`2`).
/// Refuses to write back any `0xBADFxxxx` or `0xFFFF_FFFF` read value.
/// NEVER called on GB202 boot failures or normal teardown; used only for sequencer `CORE_RESET`.
#[inline(never)]
pub fn reset_gsp_hw_gh100<H: SequencerHost>(
    host: &mut H,
    step_timeout_us: u32,
) -> Result<(), FspError> {
    let cur = host
        .read32(reg::NV_PGSP_FALCON_ENGINE)
        .map_err(FspError::Io)?;
    if is_pri_or_bus_error(cur) {
        return Err(FspError::InvalidData);
    }
    host.write32(reg::NV_PGSP_FALCON_ENGINE, cur | reg::FALCON_ENGINE_RESET_BIT)
        .map_err(FspError::Io)?;

    let mut elapsed = 0u32;
    loop {
        let st = host
            .read32(reg::NV_PGSP_FALCON_ENGINE)
            .map_err(FspError::Io)?;
        if is_pri_or_bus_error(st) {
            return Err(FspError::InvalidData);
        }
        if (st & reg::FALCON_ENGINE_RESET_STATUS_MASK) == reg::FALCON_ENGINE_RESET_STATUS_ASSERTED {
            break;
        }
        if elapsed >= step_timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(10);
        elapsed = elapsed.saturating_add(10);
    }

    let cur2 = host
        .read32(reg::NV_PGSP_FALCON_ENGINE)
        .map_err(FspError::Io)?;
    if is_pri_or_bus_error(cur2) {
        return Err(FspError::InvalidData);
    }
    host.write32(
        reg::NV_PGSP_FALCON_ENGINE,
        cur2 & !reg::FALCON_ENGINE_RESET_BIT,
    )
    .map_err(FspError::Io)?;

    let mut elapsed2 = 0u32;
    loop {
        let st = host
            .read32(reg::NV_PGSP_FALCON_ENGINE)
            .map_err(FspError::Io)?;
        if is_pri_or_bus_error(st) {
            return Err(FspError::InvalidData);
        }
        if (st & reg::FALCON_ENGINE_RESET_STATUS_MASK)
            == reg::FALCON_ENGINE_RESET_STATUS_DEASSERTED
        {
            return Ok(());
        }
        if elapsed2 >= step_timeout_us {
            return Err(FspError::Timeout);
        }
        host.delay_us(10);
        elapsed2 = elapsed2.saturating_add(10);
    }
}

/// Summary of each stage in GB202 GSP teardown (`kgspUnloadRm` + `kgspTeardown_GH100`).
/// Stock `kgspTeardown_GH100` waits for processor suspend (`MAILBOX0 == 0x8000_0000`) and
/// `RISCV_CPUCTL.HALTED == 1`, and NEVER touches `NV_PGSP_FALCON_ENGINE` (`0x0011_03C0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gb202TeardownReport {
    pub suspend: Result<(), FspError>,
    pub riscv_halt: Result<(), FspError>,
}

impl Gb202TeardownReport {
    /// Returns true ONLY when `UNLOADING_GUEST_DRIVER` was sent and both suspend and
    /// RISC-V halt were confirmed (H1: never free DMA while GSP may still be alive).
    pub const fn is_dma_safe(&self, wait_for_suspend: bool) -> bool {
        wait_for_suspend && self.suspend.is_ok() && self.riscv_halt.is_ok()
    }
}

/// Runs GB202 GSP teardown after `UNLOADING_GUEST_DRIVER` matching stock `kgspTeardown_GH100`:
/// wait for processor suspend (`MAILBOX0 == 0x8000_0000`), then wait for `RISCV_CPUCTL.HALTED`.
/// NEVER writes `NV_PGSP_FALCON_ENGINE.RESET` (`0x0011_03C0`) or polls `RESET_PRIV_LEVEL_MASK`.
#[inline(never)]
pub fn teardown_gsp_gb202<H: SequencerHost>(
    host: &mut H,
    wait_for_suspend: bool,
    timeout_us: u32,
) -> Gb202TeardownReport {
    let suspend = if wait_for_suspend {
        wait_for_gsp_processor_suspend(host, timeout_us)
    } else {
        Ok(())
    };
    let riscv_halt = wait_for_riscv_halt(host, timeout_us);
    Gb202TeardownReport {
        suspend,
        riscv_halt,
    }
}

/// Executes firmware-requested GSP CPU sequencer core commands on GB202 matching stock 580
/// `kgspExecuteSequencerBuffer_IMPL` (`kernel_gsp.c:5403-5426`):
/// - `CORE_RESET` (5): fails closed with `NV_ERR_NOT_SUPPORTED` and zero MMIO writes
///   (Problem #5: stock's GB202 `kflcnReset_TU102 -> kflcnSwitchToFalcon` asserts
///   `NV_ASSERT_PRECOMP(0)`, so a sequencer reset during FSP secure boot must never
///   touch `NV_PGSP_FALCON_ENGINE`).
/// - `CORE_START` (6): `kflcnStartCpu_TU102` (`FALCON_CPUCTL[_ALIAS].STARTCPU = 1`).
/// - `CORE_WAIT_FOR_HALT` (7): `kflcnWaitForHalt_TU102` (`FALCON_CPUCTL.HALTED == 1`).
#[inline(never)]
pub fn sequencer_core_op_gb202<H: SequencerHost>(
    host: &mut H,
    chip_id0: u32,
    timeout_us: u32,
    op: u32,
) -> Result<(), NvStatus> {
    use crate::gpu::gsp_sequencer::opcode;
    let _ = chip_id0;
    match op {
        opcode::CORE_RESET => Err(NvStatus::NOT_SUPPORTED),
        opcode::CORE_START => {
            let cpuctl = host.read32(reg::NV_PGSP_FALCON_CPUCTL)?;
            if is_pri_or_bus_error(cpuctl) {
                return Err(NvStatus(0x25));
            }
            if (cpuctl & reg::FALCON_CPUCTL_ALIAS_EN_BIT) != 0 {
                host.write32(reg::NV_PGSP_FALCON_CPUCTL_ALIAS, reg::FALCON_CPUCTL_STARTCPU_BIT)
            } else {
                host.write32(reg::NV_PGSP_FALCON_CPUCTL, reg::FALCON_CPUCTL_STARTCPU_BIT)
            }
        }
        opcode::CORE_WAIT_FOR_HALT => {
            let step_us = 1_000u32;
            let mut elapsed = 0u32;
            loop {
                let cpuctl = host.read32(reg::NV_PGSP_FALCON_CPUCTL)?;
                if cpuctl == u32::MAX || (cpuctl & 0xffff_ff00) == 0xbadf_0200 {
                    return Err(NvStatus(0x25));
                }
                if !is_pri_or_bus_error(cpuctl) && (cpuctl & reg::FALCON_CPUCTL_HALTED_BIT) != 0 {
                    return Ok(());
                }
                if elapsed >= timeout_us {
                    return Err(NvStatus(0x65));
                }
                host.delay_us(step_us);
                elapsed = elapsed.saturating_add(step_us);
            }
        }
        opcode::CORE_RESUME => Err(NvStatus::NOT_SUPPORTED),
        _ => Err(NvStatus::INVALID_ARGUMENT),
    }
}

/// Debug snapshot read on FSP/FMC boot failure (`kfspDumpDebugState_GB100` subset).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FspDebugSnapshot {
    pub fsp_ucode_version: u32,
    pub fsp_scratch2: [u32; 4],
    pub gsp_mailbox0: u32,
    pub gsp_mailbox1: u32,
    pub pgsp_mailbox: [u32; 4],
    pub therm_i2cs_scratch: u32,
}

/// Reads FSP and GSP debug registers for failure diagnostics.
#[inline(never)]
pub fn read_fsp_debug_snapshot<H: RegisterIo>(host: &mut H) -> FspDebugSnapshot {
    let mut snap = FspDebugSnapshot::default();
    snap.fsp_ucode_version = host.read32(reg::NV_GFW_FSP_UCODE_VERSION).unwrap_or(0);
    let mut i = 0usize;
    while i < 4 {
        snap.fsp_scratch2[i] = host
            .read32(reg::NV_PFSP_COMMON_SCRATCH_GROUP_2_0 + (i as u32) * 4)
            .unwrap_or(0);
        snap.pgsp_mailbox[i] = host
            .read32(reg::NV_PGSP_MAILBOX_0 + (i as u32) * 4)
            .unwrap_or(0);
        i += 1;
    }
    snap.gsp_mailbox0 = host.read32(reg::NV_PGSP_FALCON_MAILBOX0).unwrap_or(0);
    snap.gsp_mailbox1 = host.read32(reg::NV_PGSP_FALCON_MAILBOX1).unwrap_or(0);
    snap.therm_i2cs_scratch = host.read32(reg::NV_THERM_I2CS_SCRATCH_GB202).unwrap_or(0);
    snap
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use alloc::vec;
    use alloc::vec::Vec;
    use super::*;
    use crate::gpu::gsp_boot::{
        encode_gsp_system_info_580, write_libos_log_header_pages, GspSystemInfo580Inputs,
    };

    #[allow(dead_code)]
    mod oracle {
        include!("../../../../tests/bw_fsp_abi_oracle/golden_layout.rs");
    }

    const GOLDEN_COT_V2_PKT: &[u8] =
        include_bytes!("../../../../tests/bw_fsp_abi_oracle/cot_v2_packet.bin");
    const GOLDEN_FSP_RSP_OK: &[u8] =
        include_bytes!("../../../../tests/bw_fsp_abi_oracle/fsp_response_ok.bin");
    const GOLDEN_FMC_BOOT_PARAMS: &[u8] =
        include_bytes!("../../../../tests/bw_fsp_abi_oracle/gsp_fmc_boot_params.bin");
    const GOLDEN_WPR_META_GB202: &[u8] =
        include_bytes!("../../../../tests/bw_fsp_abi_oracle/wpr_meta_gb202.bin");
    const GOLDEN_LIBOS3_INIT_ARGS: &[u8] =
        include_bytes!("../../../../tests/bw_fsp_abi_oracle/libos3_init_args.bin");
    const GOLDEN_CAPS_QUERY_PKT: &[u8] =
        include_bytes!("../../../../tests/bw_fsp_abi_oracle/caps_query_clock_boost_packet.bin");
    const GOLDEN_CLOCK_BOOST_PKT: &[u8] =
        include_bytes!("../../../../tests/bw_fsp_abi_oracle/clock_boost_enable_packet.bin");

    fn fnv1a_64(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    #[test]
    fn bindata_integrity_matches_generated_checksums() {
        assert_eq!(GSP_RM_BOOT_GB202_PROD.image.len(), 217_088);
        assert_eq!(GSP_RM_BOOT_GB202_PROD.desc_bytes.len(), 84);
        assert_eq!(fnv1a_64(GSP_RM_BOOT_GB202_PROD.image), GSP_RM_BOOT_GB202_PROD_FNV1A);
        assert_eq!(fnv1a_64(GSP_RM_BOOT_GB202_PROD.desc_bytes), GSP_RM_BOOT_GB202_DESC_FNV1A);
        assert_eq!(GSP_RM_BOOT_GB202_PROD.desc.version, 5);
        assert_eq!(GSP_RM_BOOT_GB202_PROD.desc.manifest_offset, 0x0);
        assert_eq!(GSP_RM_BOOT_GB202_PROD.desc.monitor_data_offset, 0xa00);
        assert_eq!(GSP_RM_BOOT_GB202_PROD.desc.monitor_code_offset, 0xf200);

        assert_eq!(GSP_FMC_GFW_PROD_GB202.image.len(), 215_624);
        assert_eq!(GSP_FMC_GFW_PROD_GB202.hash384.len(), 48);
        assert_eq!(GSP_FMC_GFW_PROD_GB202.signature.len(), 96);
        assert_eq!(GSP_FMC_GFW_PROD_GB202.public_key.len(), 97);
        assert_eq!(fnv1a_64(GSP_FMC_GFW_PROD_GB202.image), GSP_FMC_GFW_PROD_GB202_IMG_FNV1A);
        assert_eq!(fnv1a_64(GSP_FMC_GFW_PROD_GB202.hash384), GSP_FMC_GFW_PROD_GB202_HASH_FNV1A);
        assert_eq!(fnv1a_64(GSP_FMC_GFW_PROD_GB202.signature), GSP_FMC_GFW_PROD_GB202_SIG_FNV1A);
        assert_eq!(fnv1a_64(GSP_FMC_GFW_PROD_GB202.public_key), GSP_FMC_GFW_PROD_GB202_PKEY_FNV1A);
    }

    #[test]
    fn abi_oracle_constants_and_registers_match_r580() {
        assert_eq!(MCTP_HEADER_BYTES, oracle::SIZEOF_MCTP_HEADER);
        assert_eq!(NVDM_PAYLOAD_COT_BYTES, oracle::SIZEOF_NVDM_PAYLOAD_COT);
        assert_eq!(NVDM_PAYLOAD_CMD_RESPONSE_BYTES, oracle::SIZEOF_NVDM_CMD_RESPONSE);
        assert_eq!(GSP_FMC_BOOT_PARAMS_BYTES, oracle::SIZEOF_GSP_FMC_BOOT_PARAMS);
        assert_eq!(core::mem::size_of::<GspFwWprMeta>(), oracle::SIZEOF_GSP_FW_WPR_META);
        assert_eq!(GSP_RM_BOOT_GB202_PROD.desc_bytes.len(), oracle::SIZEOF_RM_RISCV_UCODE_DESC);
        assert_eq!(
            core::mem::size_of::<LibosMemoryRegionInitArgument>(),
            oracle::SIZEOF_LIBOS_INIT_ARG
        );

        assert_eq!(GSP_PMU_RESERVED_SIZE_GB202, oracle::GB202_PMU_RESERVED_BYTES);
        assert_eq!(frts_vidmem_offset_gb202(0), oracle::GB202_FRTS_VIDMEM_OFFSET);
        assert_eq!(GSP_FRTS_SIZE_GB202 as u32, oracle::GB202_FRTS_SIZE);
        assert_eq!(gsp_fw_heap_size_gb202(97_887u64 << 20), oracle::GB202_HEAP_SIZE_96G);

        assert_eq!(reg::NV_PFSP_EMEMC_0, oracle::REG_PFSP_EMEMC0);
        assert_eq!(reg::NV_PFSP_EMEMD_0, oracle::REG_PFSP_EMEMD0);
        assert_eq!(reg::NV_PFSP_QUEUE_HEAD_0, oracle::REG_PFSP_QUEUE_HEAD0);
        assert_eq!(reg::NV_PFSP_QUEUE_TAIL_0, oracle::REG_PFSP_QUEUE_TAIL0);
        assert_eq!(reg::NV_PFSP_MSGQ_HEAD_0, oracle::REG_PFSP_MSGQ_HEAD0);
        assert_eq!(reg::NV_PFSP_MSGQ_TAIL_0, oracle::REG_PFSP_MSGQ_TAIL0);
        assert_eq!(reg::NV_THERM_I2CS_SCRATCH_GB202, oracle::REG_THERM_I2CS_SCRATCH);
        assert_eq!(reg::NV_EP_PCFG_GPU_VSEC_DEBUG_SEC_2, oracle::REG_CFG_VSEC_DEBUG_SEC_2);
        assert_eq!(reg::NV_USABLE_FB_SIZE_IN_MB, oracle::REG_USABLE_FB_SIZE_IN_MB);
        assert_eq!(reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO, oracle::REG_FBHUB0_PCIE_FLUSH_LO);
        assert_eq!(reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI, oracle::REG_FBHUB0_PCIE_FLUSH_HI);
        assert_eq!(reg::NV_EP_PCFGM_BASE, oracle::REG_EP_PCFGM_BASE);
        assert_eq!(reg::NV_EP_PCFGM_SIZE, oracle::REG_EP_PCFGM_SIZE);
        assert_eq!(reg::NV_PGSP_FALCON_ENGINE, oracle::REG_PGSP_FALCON_ENGINE);
        assert_eq!(reg::NV_PGSP_FALCON_RESET_PRIV_LEVEL_MASK, oracle::REG_PGSP_FALCON_RESET_PLM);
        assert_eq!(reg::NV_PGSP_FALCON_HWCFG2, oracle::REG_PGSP_FALCON_HWCFG2);
        assert_eq!(reg::NV_PGSP_RISCV_CPUCTL, oracle::REG_PGSP_RISCV_CPUCTL);
        assert_eq!(reg::NV_PGC6_SCI_SEC_TIMER_TIME_0, oracle::REG_PGC6_SCI_SEC_TIMER_TIME_0);
        assert_eq!(reg::NV_PGC6_SCI_SEC_TIMER_TIME_1, oracle::REG_PGC6_SCI_SEC_TIMER_TIME_1);
        assert_eq!(reg::NV_PGC6_SCI_SYS_TIMER_OFFSET_0, oracle::REG_PGC6_SCI_SYS_TIMER_OFFSET_0);
        assert_eq!(reg::NV_PGC6_SCI_SYS_TIMER_OFFSET_1, oracle::REG_PGC6_SCI_SYS_TIMER_OFFSET_1);
    }

    #[test]
    fn abi_oracle_byte_for_byte_cot_v2_packet() {
        let cot = NvdmPayloadCotInputs::gb202_prod(
            0x000a_1234_5678_9000,
            0x000b_9876_5432_1000,
            0,
        );
        let mut buf = [0xa5u8; 1024];
        let n = cot.encode_wire_packet(&mut buf).unwrap();
        assert_eq!(n, GOLDEN_COT_V2_PKT.len());
        assert_eq!(&buf[..n], GOLDEN_COT_V2_PKT);
    }

    #[test]
    fn abi_oracle_byte_for_byte_fsp_response_decode() {
        let rsp = decode_fsp_response_packet(GOLDEN_FSP_RSP_OK).unwrap();
        assert_eq!(rsp.nvdm_type, NVDM_TYPE_FSP_RESPONSE);
        assert_eq!(rsp.task_id, 2);
        assert_eq!(rsp.command_nvdm_type, u32::from(NVDM_TYPE_COT));
        assert_eq!(rsp.error_code, FSP_OK);
    }

    #[test]
    fn abi_oracle_byte_for_byte_gsp_fmc_boot_params() {
        let params = GspFmcBootParams::normal_boot(
            0x000c_1122_3344_5000,
            0x000d_5566_7788_9000,
        );
        let mut buf = [0x5au8; 128];
        let n = params.encode_le_bytes(&mut buf).unwrap();
        assert_eq!(n, GOLDEN_FMC_BOOT_PARAMS.len());
        assert_eq!(&buf[..n], GOLDEN_FMC_BOOT_PARAMS);
    }

    #[test]
    fn abi_oracle_byte_for_byte_wpr_meta_gb202() {
        let wpr = build_wpr_meta_gb202_prod(
            97_887u64 << 20,
            0x000e_1020_3040_5000,
            0x0478_3000,
            0x000f_0a0b_0c0d_0000,
            0x0009_fedc_ba98_7000,
            0x1000,
            0,
            0,
        );
        let mut buf = [0xccu8; 256];
        let n = wpr.write_le_bytes(&mut buf).unwrap();
        assert_eq!(n, GOLDEN_WPR_META_GB202.len());
        assert_eq!(&buf[..n], GOLDEN_WPR_META_GB202);
    }

    #[test]
    fn abi_oracle_in_place_write_wpr_meta_gb202_prod() {
        // Poison every field first to prove write_wpr_meta_gb202_prod fully initializes
        // the struct in place with byte-for-byte parity to GOLDEN_WPR_META_GB202.
        let mut wpr = GspFwWprMeta {
            magic: u64::MAX,
            revision: u64::MAX,
            sysmem_addr_of_radix3_elf: u64::MAX,
            size_of_radix3_elf: u64::MAX,
            sysmem_addr_of_bootloader: u64::MAX,
            size_of_bootloader: u64::MAX,
            bootloader_code_offset: u64::MAX,
            bootloader_data_offset: u64::MAX,
            bootloader_manifest_offset: u64::MAX,
            sysmem_addr_of_signature: u64::MAX,
            size_of_signature: u64::MAX,
            gsp_fw_rsvd_start: u64::MAX,
            non_wpr_heap_offset: u64::MAX,
            non_wpr_heap_size: u64::MAX,
            gsp_fw_wpr_start: u64::MAX,
            gsp_fw_heap_offset: u64::MAX,
            gsp_fw_heap_size: u64::MAX,
            gsp_fw_offset: u64::MAX,
            boot_bin_offset: u64::MAX,
            frts_offset: u64::MAX,
            frts_size: u64::MAX,
            gsp_fw_wpr_end: u64::MAX,
            fb_size: u64::MAX,
            vga_workspace_offset: u64::MAX,
            vga_workspace_size: u64::MAX,
            boot_count: u64::MAX,
            partition_rpc_padding: [u32::MAX; 4],
            sysmem_addr_of_crash_report: u64::MAX,
            size_of_crash_report: u32::MAX,
            ls_ucode_version: u32::MAX,
            gsp_fw_heap_vf_partition_count: u8::MAX,
            flags: u8::MAX,
            padding: [u8::MAX; 2],
            pmu_reserved_size: u32::MAX,
            verified: u64::MAX,
        };
        write_wpr_meta_gb202_prod(
            &mut wpr,
            97_887u64 << 20,
            0x000e_1020_3040_5000,
            0x0478_3000,
            0x000f_0a0b_0c0d_0000,
            0x0009_fedc_ba98_7000,
            0x1000,
            0,
            0,
        );
        let mut buf = [0xaau8; 256];
        let n = wpr.write_le_bytes(&mut buf).unwrap();
        assert_eq!(n, GOLDEN_WPR_META_GB202.len());
        assert_eq!(&buf[..n], GOLDEN_WPR_META_GB202);
    }

    #[test]
    fn abi_oracle_byte_for_byte_libos3_init_args() {
        let log_pas = [
            0x0001_0000_0001_0000,
            0x0001_0000_0002_0000,
            0x0001_0000_0003_0000,
            0x0001_0000_0004_0000,
            0x0001_0000_0005_0000,
            0x0001_0000_0006_0000,
            0x0001_0000_0007_0000,
        ];
        let mut buf = [0xeeu8; 512];
        let n = encode_libos3_init_args(&log_pas, 0x0001_0000_0008_0000, &mut buf).unwrap();
        assert_eq!(n, GOLDEN_LIBOS3_INIT_ARGS.len());
        assert_eq!(&buf[..n], GOLDEN_LIBOS3_INIT_ARGS);

        let mut hdr = [0u8; 256];
        let root_n = write_libos_log_header_pages(&mut hdr, log_pas[5], 0x1000).unwrap();
        assert_eq!(root_n, 16);
        assert_eq!(u64::from_le_bytes(hdr[0..8].try_into().unwrap()), 0);
        assert_eq!(u64::from_le_bytes(hdr[8..16].try_into().unwrap()), log_pas[5]);
        let init_n = write_libos_log_header_pages(&mut hdr, log_pas[0], 0x1_0000).unwrap();
        assert_eq!(init_n, 8 + 16 * 8);
        assert_eq!(
            u64::from_le_bytes(hdr[8 + 15 * 8..8 + 16 * 8].try_into().unwrap()),
            log_pas[0] + 15 * 0x1000
        );
    }

    #[test]
    fn abi_oracle_sysinfo_gb202_fields() {
        let inp = GspSystemInfo580Inputs {
            pci_config_mirror_base: reg::NV_EP_PCFGM_BASE,
            pci_config_mirror_size: reg::NV_EP_PCFGM_SIZE,
            clock_boost_supported: true,
            sys_timer_offset_ns: 0x1122_3344_5566_7788,
            ..GspSystemInfo580Inputs::default()
        };
        let mut out = [0u8; oracle::SIZEOF_GSP_SYSTEM_INFO];
        let n = encode_gsp_system_info_580(&inp, &mut out).unwrap();
        assert_eq!(n, oracle::SIZEOF_GSP_SYSTEM_INFO);
        assert_eq!(
            rd_u32_le(&out, oracle::OFF_SYSINFO_PCI_MIRROR_BASE),
            reg::NV_EP_PCFGM_BASE
        );
        assert_eq!(
            rd_u32_le(&out, oracle::OFF_SYSINFO_PCI_MIRROR_SIZE),
            reg::NV_EP_PCFGM_SIZE
        );
        assert_eq!(out[oracle::OFF_SYSINFO_CLOCK_BOOST], 1);
        assert_eq!(
            u64::from_le_bytes(
                out[oracle::OFF_SYSINFO_SYS_TIMER_OFFSET_NS
                    ..oracle::OFF_SYSINFO_SYS_TIMER_OFFSET_NS + 8]
                    .try_into()
                    .unwrap()
            ),
            0x1122_3344_5566_7788
        );
    }

    /// Mock GB202 BAR0 + FSP EMEM channel 0 device proving exact register & dword sequences.
    struct MockGb202Host {
        emem_tx: [u32; 256],
        emem_rx: [u32; 256],
        ememc: u32,
        queue_head: u32,
        queue_tail: u32,
        msgq_head: u32,
        msgq_tail: u32,
        last_tx_bytes: usize,
        tx_packets: Vec<Vec<u8>>,
        rx_queue: Vec<Vec<u8>>,
        write_log: Vec<(u32, u32)>,
        delay_log: Vec<u32>,
        boot42: u32,
        wpr2_hi: u32,
        therm_polls: u32,
        therm_ready_at: u32,
        usable_fb_mb: u32,
        flush_lo: u32,
        flush_hi: u32,
        hwcfg2_polls: u32,
        target_mask_ready_at: u32,
        lockdown_ready_at: u32,
        hwcfg2_mem_scrubbing: bool,
        gsp_mailbox0: u32,
        gsp_mailbox1: u32,
        gsp_falcon_os: u32,
        falcon_rm: u32,
        falcon_cpuctl: u32,
        falcon_dmactl: u32,
        fbif_ctl: u32,
        riscv_cpuctl: u32,
        reset_plm: u32,
        plm_polls: u32,
        plm_ready_at: u32,
        falcon_engine: u32,
    }

    impl MockGb202Host {
        fn new() -> Self {
            Self {
                emem_tx: [0; 256],
                emem_rx: [0; 256],
                ememc: 0,
                queue_head: 0,
                queue_tail: 0,
                msgq_head: 0,
                msgq_tail: 0,
                last_tx_bytes: 0,
                tx_packets: Vec::new(),
                rx_queue: Vec::new(),
                write_log: Vec::new(),
                delay_log: Vec::new(),
                boot42: 0x1b20_00a1,
                wpr2_hi: 0,
                therm_polls: 0,
                therm_ready_at: 2,
                usable_fb_mb: 97_887,
                flush_lo: 0,
                flush_hi: 0,
                hwcfg2_polls: 0,
                target_mask_ready_at: 2,
                lockdown_ready_at: 4,
                hwcfg2_mem_scrubbing: false,
                gsp_mailbox0: 0,
                gsp_mailbox1: 0,
                gsp_falcon_os: 0xffff_ffff,
                falcon_rm: 0,
                falcon_cpuctl: reg::FALCON_CPUCTL_HALTED_BIT,
                falcon_dmactl: 1,
                fbif_ctl: 0,
                riscv_cpuctl: reg::RISCV_CPUCTL_HALTED_BIT,
                reset_plm: 0,
                plm_polls: 0,
                plm_ready_at: 2,
                falcon_engine: reg::FALCON_ENGINE_RESET_STATUS_DEASSERTED,
            }
        }

        fn push_rx_packet(&mut self, pkt: &[u8]) {
            self.rx_queue.push(pkt.to_vec());
        }

        fn ememc_idx(&self) -> usize {
            ememc_offset_dwords(self.ememc) as usize
        }

        fn advance_ememc(&mut self) {
            let next = ememc_offset_dwords(self.ememc) + 1;
            let flags = self.ememc & (reg::NV_PFSP_EMEMC_AINCW | reg::NV_PFSP_EMEMC_AINCR);
            let blk = (next / DWORDS_PER_EMEM_BLOCK) & reg::NV_PFSP_EMEMC_BLK_MASK;
            let offs = (next % DWORDS_PER_EMEM_BLOCK) & reg::NV_PFSP_EMEMC_OFFS_MASK;
            self.ememc = flags
                | (offs << reg::NV_PFSP_EMEMC_OFFS_SHIFT)
                | (blk << reg::NV_PFSP_EMEMC_BLK_SHIFT);
        }
    }

    impl RegisterIo for MockGb202Host {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            Ok(match offset {
                reg::NV_PMC_BOOT_42 => self.boot42,
                reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI => self.wpr2_hi,
                reg::NV_THERM_I2CS_SCRATCH_GB202 => {
                    self.therm_polls += 1;
                    if self.therm_polls >= self.therm_ready_at {
                        reg::FSP_BOOT_COMPLETE_SUCCESS
                    } else {
                        0
                    }
                }
                reg::NV_USABLE_FB_SIZE_IN_MB => self.usable_fb_mb,
                reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO => self.flush_lo,
                reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI => self.flush_hi,
                reg::NV_PFSP_EMEMC_0 => self.ememc,
                reg::NV_PFSP_EMEMD_0 => {
                    let idx = self.ememc_idx();
                    let val = self.emem_rx[idx];
                    if (self.ememc & reg::NV_PFSP_EMEMC_AINCR) != 0 {
                        self.advance_ememc();
                    }
                    val
                }
                reg::NV_PFSP_QUEUE_HEAD_0 => self.queue_head,
                reg::NV_PFSP_QUEUE_TAIL_0 => self.queue_tail,
                reg::NV_PFSP_MSGQ_HEAD_0 => self.msgq_head,
                reg::NV_PFSP_MSGQ_TAIL_0 => self.msgq_tail,
                reg::NV_PGSP_FALCON_HWCFG2 => {
                    self.hwcfg2_polls += 1;
                    let scrub = if self.hwcfg2_mem_scrubbing {
                        reg::FALCON_HWCFG2_MEM_SCRUBBING_BIT
                    } else {
                        0
                    };
                    if self.hwcfg2_polls < self.target_mask_ready_at {
                        reg::PRIV_ERR_TARGET_LOCKED | 0x42
                    } else if self.hwcfg2_polls < self.lockdown_ready_at {
                        0x0000_0001 | reg::HWCFG2_RISCV_BR_PRIV_LOCKDOWN_BIT | scrub
                    } else {
                        0x0000_0001 | scrub
                    }
                }
                reg::NV_PGSP_FALCON_MAILBOX0 => self.gsp_mailbox0,
                reg::NV_PGSP_FALCON_MAILBOX1 => self.gsp_mailbox1,
                reg::NV_PGSP_FALCON_OS => self.gsp_falcon_os,
                reg::NV_PGSP_FALCON_RM => self.falcon_rm,
                reg::NV_PGSP_FALCON_CPUCTL => self.falcon_cpuctl,
                reg::NV_PGSP_FALCON_DMACTL => self.falcon_dmactl,
                reg::NV_PGSP_FBIF_CTL => self.fbif_ctl,
                reg::NV_PGSP_RISCV_CPUCTL => self.riscv_cpuctl,
                reg::NV_PGSP_FALCON_RESET_PRIV_LEVEL_MASK => {
                    self.plm_polls += 1;
                    if self.plm_polls >= self.plm_ready_at {
                        reg::RESET_PLM_L0_READ_ENABLE | reg::RESET_PLM_L0_WRITE_ENABLE
                    } else {
                        self.reset_plm
                    }
                }
                reg::NV_PGSP_FALCON_ENGINE => self.falcon_engine,
                _ => 0,
            })
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.write_log.push((offset, value));
            match offset {
                reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO => self.flush_lo = value,
                reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI => self.flush_hi = value,
                reg::NV_PFSP_EMEMC_0 => self.ememc = value,
                reg::NV_PFSP_EMEMD_0 => {
                    let idx = self.ememc_idx();
                    self.emem_tx[idx] = value;
                    if (self.ememc & reg::NV_PFSP_EMEMC_AINCW) != 0 {
                        self.advance_ememc();
                    }
                }
                reg::NV_PFSP_QUEUE_TAIL_0 => self.queue_tail = value,
                reg::NV_PFSP_QUEUE_HEAD_0 => {
                    self.queue_head = value;
                    let nbytes = (self.queue_tail - self.queue_head + 4) as usize;
                    self.last_tx_bytes = nbytes;
                    let mut raw = Vec::with_capacity(nbytes);
                    for i in 0..(nbytes / 4) {
                        raw.extend_from_slice(&self.emem_tx[i].to_le_bytes());
                    }
                    self.tx_packets.push(raw);
                    self.queue_head = self.queue_tail;
                    let eom = (self.emem_tx[0] & (1u32 << 30)) != 0;
                    if eom && !self.rx_queue.is_empty() {
                        let rsp = self.rx_queue.remove(0);
                        let dwords = (rsp.len() + 3) / 4;
                        for i in 0..dwords {
                            let mut word = [0u8; 4];
                            for k in 0..4 {
                                if i * 4 + k < rsp.len() {
                                    word[k] = rsp[i * 4 + k];
                                }
                            }
                            self.emem_rx[i] = u32::from_le_bytes(word);
                        }
                        self.msgq_head = 0;
                        self.msgq_tail = (dwords * 4 - 4) as u32;
                    }
                }
                reg::NV_PFSP_MSGQ_TAIL_0 => self.msgq_tail = value,
                reg::NV_PFSP_MSGQ_HEAD_0 => self.msgq_head = value,
                reg::NV_PGSP_FALCON_OS => self.gsp_falcon_os = value,
                reg::NV_PGSP_FALCON_RM => self.falcon_rm = value,
                reg::NV_PGSP_FALCON_CPUCTL => {
                    if (value & reg::FALCON_CPUCTL_STARTCPU_BIT) != 0 {
                        self.falcon_cpuctl &= !reg::FALCON_CPUCTL_HALTED_BIT;
                    }
                }
                reg::NV_PGSP_FALCON_CPUCTL_ALIAS => {
                    if (value & reg::FALCON_CPUCTL_STARTCPU_BIT) != 0 {
                        self.falcon_cpuctl &= !reg::FALCON_CPUCTL_HALTED_BIT;
                    }
                }
                reg::NV_PGSP_FALCON_DMACTL => self.falcon_dmactl = value,
                reg::NV_PGSP_FBIF_CTL => self.fbif_ctl = value,
                reg::NV_PGSP_FALCON_ENGINE => {
                    if (value & reg::FALCON_ENGINE_RESET_BIT) != 0 {
                        self.falcon_engine = reg::FALCON_ENGINE_RESET_STATUS_ASSERTED | 1;
                    } else {
                        self.falcon_engine = reg::FALCON_ENGINE_RESET_STATUS_DEASSERTED;
                    }
                }
                _ => {}
            }
            Ok(())
        }
    }

    impl SequencerHost for MockGb202Host {
        fn delay_us(&mut self, us: u32) {
            self.delay_log.push(us);
        }
        fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
            Ok(())
        }
        fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
            Ok(())
        }
    }

    #[test]
    fn mock_gb202_full_boot_transcript_matches_oracle_wire_bytes() {
        let mut host = MockGb202Host::new();
        host.push_rx_packet(GOLDEN_FSP_RSP_OK);
        host.push_rx_packet(GOLDEN_FSP_RSP_OK);
        host.push_rx_packet(GOLDEN_FSP_RSP_OK);

        let mut cfg_polls = 0u32;
        poll_bar_firewall_disengage_gb202(
            |off| {
                assert_eq!(off, reg::NV_EP_PCFG_GPU_VSEC_DEBUG_SEC_2);
                cfg_polls += 1;
                Ok(if cfg_polls < 2 { reg::BAR_FIREWALL_ENGAGE_BIT } else { 0 })
            },
            |us| assert!(us >= 1_000),
            BAR_FIREWALL_TIMEOUT_US,
        )
        .unwrap();
        assert_eq!(cfg_polls, 2);

        wait_for_secure_boot_gb202(&mut host, FSP_SECURE_BOOT_TIMEOUT_US).unwrap();
        let idle = check_gb202_idle_for_boot(&mut host).unwrap();
        assert!(idle.is_idle());

        let fb = read_usable_fb_size_gb202(&mut host).unwrap();
        assert_eq!(fb, 97_887u64 << 20);
        let flush_pa = 0x000a_5678_9abc_d000u64;
        host.write_log.clear();
        program_sysmem_flush_buffer_gb202(&mut host, flush_pa).unwrap();
        assert_eq!(
            host.write_log,
            vec![
                (reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_HI, 0x000a_5678),
                (reg::NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO, 0x9abc_d000),
            ]
        );
        assert_sysmem_flush_buffer_valid_gb202(&mut host).unwrap();

        let mut pkt_scratch = [0u8; FSP_EMEM_CHANNEL_RM_SIZE];
        let mut payload_scratch = [0u8; NVDM_PAYLOAD_COT_BYTES];
        assert!(fsp_check_clock_boost_capability(
            &mut host,
            &mut pkt_scratch,
            FSP_RPC_TIMEOUT_US
        ));
        assert_eq!(
            &host.tx_packets[0][..GOLDEN_CAPS_QUERY_PKT.len()],
            GOLDEN_CAPS_QUERY_PKT
        );
        fsp_send_clock_boost(&mut host, true, &mut pkt_scratch, FSP_RPC_TIMEOUT_US).unwrap();
        assert_eq!(
            &host.tx_packets[1][..GOLDEN_CLOCK_BOOST_PKT.len()],
            GOLDEN_CLOCK_BOOST_PKT
        );

        let fmc_pa = 0x000a_1234_5678_9000u64;
        let boot_params_pa = 0x000b_9876_5432_1000u64;
        let cot = NvdmPayloadCotInputs::gb202_prod(fmc_pa, boot_params_pa, 0);
        host.write_log.clear();
        let rsp = fsp_send_cot_v2(
            &mut host,
            &cot,
            &mut payload_scratch,
            &mut pkt_scratch,
            FSP_RPC_TIMEOUT_US,
        )
        .unwrap();
        assert_eq!(rsp.error_code, FSP_OK);
        assert_eq!(host.tx_packets[2].as_slice(), GOLDEN_COT_V2_PKT);

        let tail_pos = host
            .write_log
            .iter()
            .position(|&(r, v)| {
                r == reg::NV_PFSP_QUEUE_TAIL_0 && v == (COT_V2_PACKET_BYTES as u32 - 4)
            })
            .unwrap();
        assert_eq!(host.write_log[tail_pos + 1], (reg::NV_PFSP_QUEUE_HEAD_0, 0));

        host.riscv_cpuctl = reg::RISCV_CPUCTL_ACTIVE_STAT_BIT;
        wait_for_gsp_target_mask_released(&mut host, GSP_TARGET_MASK_TIMEOUT_US).unwrap();
        wait_for_lockdown_released_or_fmc_error(&mut host, boot_params_pa, GSP_LOCKDOWN_TIMEOUT_US)
            .unwrap();
        finish_gsp_fmc_handoff(&mut host, GSP_RM_BOOT_GB202_PROD.desc.app_version).unwrap();
        assert_eq!(host.gsp_falcon_os, 0);
        // M1: every multi-second wait delay step must be >= 1000 us (sleeping).
        assert!(!host.delay_log.is_empty());
        assert!(host.delay_log.iter().all(|&us| us >= 1_000));

        // B2 + H1: clean teardown waits for suspend + RISC-V halt and NEVER touches 0x1103c0.
        host.gsp_mailbox0 = reg::GSP_PROCESSOR_SUSPENDED_MAILBOX0;
        host.riscv_cpuctl = reg::RISCV_CPUCTL_HALTED_BIT;
        host.write_log.clear();
        let td = teardown_gsp_gb202(&mut host, true, GSP_TEARDOWN_TIMEOUT_US);
        assert_eq!(td.suspend, Ok(()));
        assert_eq!(td.riscv_halt, Ok(()));
        assert!(td.is_dma_safe(true));
        assert!(!td.is_dma_safe(false));
        assert!(host.write_log.is_empty());

        // B2 + H1: halt timeout NEVER writes NV_PGSP_FALCON_ENGINE and marks DMA unsafe.
        host.riscv_cpuctl = reg::RISCV_CPUCTL_ACTIVE_STAT_BIT;
        host.write_log.clear();
        let td_to = teardown_gsp_gb202(&mut host, true, 1_000);
        assert_eq!(td_to.riscv_halt, Err(FspError::Timeout));
        assert!(!td_to.is_dma_safe(true));
        assert!(host.write_log.is_empty());

        // H1 PRI/bus error guard: 0xffffffff or 0xbadf4110 (bit 4 set) never counts as halted.
        host.riscv_cpuctl = 0xbadf_4110;
        let td_pri = teardown_gsp_gb202(&mut host, true, 1_000);
        assert_eq!(td_pri.riscv_halt, Err(FspError::Timeout));
        assert!(!td_pri.is_dma_safe(true));
        host.riscv_cpuctl = u32::MAX;
        let td_ff = teardown_gsp_gb202(&mut host, true, 1_000);
        assert_eq!(td_ff.riscv_halt, Err(FspError::InvalidData));
        assert!(!td_ff.is_dma_safe(true));
        assert!(host.write_log.is_empty());
    }

    #[test]
    fn b1_idle_precheck_rejects_wpr2_up_riscv_active_and_bad_boot42() {
        let mut host = MockGb202Host::new();
        assert!(check_gb202_idle_for_boot(&mut host).unwrap().is_idle());

        // WPR2_HI active (bits [31:4] non-zero).
        host.wpr2_hi = 0x0bff_ee00;
        let c = check_gb202_idle_for_boot(&mut host).unwrap();
        assert!(!c.is_idle());
        assert_eq!(c.busy_mask, BUSY_WPR2_UP);

        // WPR2_HI low 4 bits ignored (DRF_VAL 31:4 == 0).
        host.wpr2_hi = 0x0000_000f;
        assert!(check_gb202_idle_for_boot(&mut host).unwrap().is_idle());

        // WPR2_HI PRI error rejected.
        host.wpr2_hi = 0xbadf_4100;
        assert_eq!(
            check_gb202_idle_for_boot(&mut host).unwrap().busy_mask,
            BUSY_WPR2_UP
        );
        host.wpr2_hi = 0;

        // RISC-V active rejected.
        host.riscv_cpuctl = reg::RISCV_CPUCTL_ACTIVE_STAT_BIT;
        assert_eq!(
            check_gb202_idle_for_boot(&mut host).unwrap().busy_mask,
            BUSY_RISCV_ACTIVE
        );
        // Pre-COT FSP target lock on NV_PGSP_* (0xBADF_41xx) proves GSP is idle.
        host.riscv_cpuctl = 0xbadf_4100;
        assert_eq!(check_gb202_idle_for_boot(&mut host).unwrap().busy_mask, 0);
        // Non-target-lock PRI / bus errors on RISC-V CPUCTL are rejected.
        for bad in [0xbadf_0200u32, u32::MAX] {
            host.riscv_cpuctl = bad;
            assert_eq!(
                check_gb202_idle_for_boot(&mut host).unwrap().busy_mask,
                BUSY_RISCV_ACTIVE
            );
        }
        host.riscv_cpuctl = reg::RISCV_CPUCTL_HALTED_BIT;

        // SEC_FAULT / bus-drop PMC_BOOT_42 rejected.
        for bad in [0u32, 0xbadf_0200, u32::MAX] {
            host.boot42 = bad;
            assert_eq!(
                check_gb202_idle_for_boot(&mut host).unwrap().busy_mask,
                BUSY_BAD_BOOT42
            );
        }
        assert!(host.write_log.is_empty());
    }

    #[test]
    fn fsp_probe_only_caps_query_writes_no_cot_or_reset() {
        let mut host = MockGb202Host::new();
        host.push_rx_packet(GOLDEN_FSP_RSP_OK);
        let idle = check_gb202_idle_for_boot(&mut host).unwrap();
        assert!(idle.is_idle());
        let mut pkt = [0u8; FSP_EMEM_CHANNEL_RM_SIZE];
        let rsp = fsp_query_caps_gb202(&mut host, &mut pkt, FSP_RPC_TIMEOUT_US).unwrap();
        assert_eq!(rsp.error_code, FSP_OK);
        assert_eq!(host.tx_packets.len(), 1);
        assert_eq!(
            &host.tx_packets[0][..GOLDEN_CAPS_QUERY_PKT.len()],
            GOLDEN_CAPS_QUERY_PKT
        );
        assert!(host
            .write_log
            .iter()
            .all(|&(r, _)| r != reg::NV_PGSP_FALCON_ENGINE));
    }

    #[test]
    fn pre_caps_fsp_queue_idle_check_rejects_busy_and_pri_error() {
        let mut host = MockGb202Host::new();
        assert_eq!(check_fsp_queues_idle_gb202(&mut host), Ok(true));
        assert!(host.write_log.is_empty());

        // Pending command queue (head != tail) fails busy.
        host.queue_head = 0;
        host.queue_tail = 4;
        assert_eq!(check_fsp_queues_idle_gb202(&mut host), Ok(false));
        host.queue_tail = 0;

        // Pending response queue (msgq_head != msgq_tail) fails busy.
        host.msgq_head = 0;
        host.msgq_tail = 8;
        assert_eq!(check_fsp_queues_idle_gb202(&mut host), Ok(false));
        host.msgq_tail = 0;

        // PRI/bus error on queue registers returns InvalidData.
        host.queue_head = 0xbadf_0200;
        assert_eq!(
            check_fsp_queues_idle_gb202(&mut host),
            Err(FspError::InvalidData)
        );
        host.queue_head = u32::MAX;
        assert_eq!(
            check_fsp_queues_idle_gb202(&mut host),
            Err(FspError::InvalidData)
        );
        assert!(host.write_log.is_empty());
    }

    #[test]
    fn poll_fsp_queues_idle_handles_transient_busy_timeout_and_pri_error() {
        // Immediate idle succeeds with zero delays and zero writes.
        let mut host = MockGb202Host::new();
        let snap = poll_fsp_queues_idle_gb202(&mut host, 5_000).unwrap();
        assert!(snap.is_idle());
        assert!(host.delay_log.is_empty());
        assert!(host.write_log.is_empty());

        // Stuck queue polls up to timeout and returns Timeout + raw queue values, zero writes.
        host.queue_head = 0x10;
        host.queue_tail = 0x20;
        host.msgq_head = 0x04;
        host.msgq_tail = 0x08;
        let (err, bad) = poll_fsp_queues_idle_gb202(&mut host, 3_000).unwrap_err();
        assert_eq!(err, FspError::Timeout);
        assert_eq!(
            bad,
            FspQueueSnapshot {
                cmd_head: 0x10,
                cmd_tail: 0x20,
                msg_head: 0x04,
                msg_tail: 0x08,
            }
        );
        assert_eq!(host.delay_log.len(), 3);
        assert!(host.write_log.is_empty());

        // PRI error aborts on first sample with zero delays and returns raw register value.
        host.delay_log.clear();
        host.queue_head = 0xbadf_0200;
        let (err, bad) = poll_fsp_queues_idle_gb202(&mut host, 5_000).unwrap_err();
        assert_eq!(err, FspError::InvalidData);
        assert_eq!(bad.cmd_head, 0xbadf_0200);
        assert!(host.delay_log.is_empty());
        assert!(host.write_log.is_empty());

        // Transient busy that clears after 2 polls succeeds without error or writes.
        struct TransientQueueHost {
            reads_left: u32,
            writes: usize,
            delays: usize,
        }
        impl RegisterIo for TransientQueueHost {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                match offset {
                    reg::NV_PFSP_QUEUE_HEAD_0 => Ok(0),
                    reg::NV_PFSP_QUEUE_TAIL_0 => Ok(if self.reads_left > 0 { 4 } else { 0 }),
                    reg::NV_PFSP_MSGQ_HEAD_0 | reg::NV_PFSP_MSGQ_TAIL_0 => Ok(0),
                    _ => Ok(0),
                }
            }
            fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), NvStatus> {
                self.writes += 1;
                Ok(())
            }
        }
        impl SequencerHost for TransientQueueHost {
            fn delay_us(&mut self, _us: u32) {
                self.delays += 1;
                self.reads_left = self.reads_left.saturating_sub(1);
            }
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        let mut th = TransientQueueHost {
            reads_left: 2,
            writes: 0,
            delays: 0,
        };
        let snap = poll_fsp_queues_idle_gb202(&mut th, 10_000).unwrap();
        assert!(snap.is_idle());
        assert_eq!(th.delays, 2);
        assert_eq!(th.writes, 0);
    }

    #[test]
    fn m4_sequencer_core_ops_gb202_match_r580_and_guard_plm_and_pri() {
        use crate::gpu::gsp_sequencer::opcode;

        // Problem #5: CORE_RESET fails closed with NOT_SUPPORTED and zero MMIO reads/writes,
        // even when PLM is open and FALCON_ENGINE is healthy.
        let mut host = MockGb202Host::new();
        host.plm_ready_at = 0;
        host.reset_plm = reg::RESET_PLM_L0_READ_ENABLE | reg::RESET_PLM_L0_WRITE_ENABLE;
        host.falcon_engine = reg::FALCON_ENGINE_RESET_STATUS_DEASSERTED;
        host.target_mask_ready_at = 0;
        host.lockdown_ready_at = 0;
        host.write_log.clear();
        host.delay_log.clear();
        let plm_before = host.plm_polls;
        let hwcfg2_before = host.hwcfg2_polls;
        assert_eq!(
            sequencer_core_op_gb202(&mut host, 0x1b20_00a1, 5_000, opcode::CORE_RESET),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert!(host.write_log.is_empty());
        assert!(host.delay_log.is_empty());
        assert_eq!(host.plm_polls, plm_before);
        assert_eq!(host.hwcfg2_polls, hwcfg2_before);

        // CORE_START (normal and alias) + CORE_WAIT_FOR_HALT.
        host.write_log.clear();
        host.falcon_cpuctl = reg::FALCON_CPUCTL_HALTED_BIT;
        sequencer_core_op_gb202(&mut host, 0x1b20_00a1, 5_000, opcode::CORE_START).unwrap();
        assert_eq!(
            host.write_log,
            vec![(reg::NV_PGSP_FALCON_CPUCTL, reg::FALCON_CPUCTL_STARTCPU_BIT)]
        );
        assert_eq!(
            sequencer_core_op_gb202(&mut host, 0x1b20_00a1, 1_000, opcode::CORE_WAIT_FOR_HALT),
            Err(NvStatus(0x65))
        );
        host.falcon_cpuctl = reg::FALCON_CPUCTL_HALTED_BIT | reg::FALCON_CPUCTL_ALIAS_EN_BIT;
        sequencer_core_op_gb202(&mut host, 0x1b20_00a1, 5_000, opcode::CORE_WAIT_FOR_HALT).unwrap();
        host.write_log.clear();
        sequencer_core_op_gb202(&mut host, 0x1b20_00a1, 5_000, opcode::CORE_START).unwrap();
        assert_eq!(
            host.write_log,
            vec![(
                reg::NV_PGSP_FALCON_CPUCTL_ALIAS,
                reg::FALCON_CPUCTL_STARTCPU_BIT
            )]
        );
        assert_eq!(
            sequencer_core_op_gb202(&mut host, 0x1b20_00a1, 5_000, opcode::CORE_RESUME),
            Err(NvStatus::NOT_SUPPORTED)
        );
    }

    #[test]
    fn lockdown_poll_ignores_stale_boot_args_pa_and_reports_fmc_error() {
        let mut host = MockGb202Host::new();
        host.target_mask_ready_at = 1;
        host.lockdown_ready_at = 1;
        let boot_params_pa = 0x000b_9876_5432_1000u64;
        host.gsp_mailbox0 = 0x42;
        host.gsp_mailbox1 = 0;
        let err =
            wait_for_lockdown_released_or_fmc_error(&mut host, boot_params_pa, 1_000).unwrap_err();
        assert_eq!(err, FspError::GspFmcError(0x42));
    }

    #[test]
    fn fsp_error_response_is_rejected() {
        let mut host = MockGb202Host::new();
        let mut bad_rsp = GOLDEN_FSP_RSP_OK.to_vec();
        bad_rsp[16..20].copy_from_slice(&FSP_ERR_IFS_ERR_INVALID_DATA.to_le_bytes());
        host.push_rx_packet(&bad_rsp);
        let mut pkt_scratch = [0u8; FSP_EMEM_CHANNEL_RM_SIZE];
        let err = fsp_send_clock_boost(&mut host, true, &mut pkt_scratch, 1_000).unwrap_err();
        assert_eq!(
            err,
            FspError::FspCommandFailed {
                task_id: 2,
                command_nvdm_type: u32::from(NVDM_TYPE_COT),
                error_code: FSP_ERR_IFS_ERR_INVALID_DATA,
            }
        );
        assert_eq!(err.to_nv_status(), NvStatus(0x25));
    }

    #[test]
    fn multi_packet_fsp_send_frames_som_eom_and_seq() {
        let mut host = MockGb202Host::new();
        host.push_rx_packet(GOLDEN_FSP_RSP_OK);
        let payload = vec![0xabu8; 1500];
        let mut pkt_scratch = [0u8; FSP_EMEM_CHANNEL_RM_SIZE];
        fsp_send_and_read_message(&mut host, NVDM_TYPE_INFOROM, &payload, &mut pkt_scratch, 1_000)
            .unwrap();
        assert_eq!(host.tx_packets.len(), 2);
        // Packet 0: SOM=1, EOM=0, SEID=1 (INFOROM), SEQ=0, full 1024 B (8 B hdr + 1016 B payload)
        assert_eq!(host.tx_packets[0].len(), 1024);
        assert_eq!(
            rd_u32_le(&host.tx_packets[0], 0),
            create_mctp_header(true, false, 1, 0)
        );
        assert_eq!(
            rd_u32_le(&host.tx_packets[0], 4),
            create_nvdm_header(NVDM_TYPE_INFOROM)
        );
        // Packet 1: SOM=0, EOM=1, SEID=1, SEQ=1, 4 B MCTP hdr + 484 B remaining payload = 488 B
        assert_eq!(host.tx_packets[1].len(), 488);
        assert_eq!(
            rd_u32_le(&host.tx_packets[1], 0),
            create_mctp_header(false, true, 1, 1)
        );
    }

    #[test]
    fn set_current_time_gh100_writes_hi_then_lo_trigger_and_returns_offset() {
        struct TimerHost {
            sec_lo: u32,
            sec_hi: u32,
            writes: Vec<(u32, u32)>,
        }
        impl RegisterIo for TimerHost {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                match offset {
                    reg::NV_PGC6_SCI_SEC_TIMER_TIME_0 => Ok(self.sec_lo),
                    reg::NV_PGC6_SCI_SEC_TIMER_TIME_1 => Ok(self.sec_hi),
                    _ => Ok(0),
                }
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.writes.push((offset, value));
                Ok(())
            }
        }
        let sec_ns = 0x0000_0010_0000_0200u64;
        let os_ns = 0x0000_0180_0000_0500u64;
        let expected_off = os_ns - sec_ns;
        let mut h = TimerHost {
            sec_lo: sec_ns as u32,
            sec_hi: (sec_ns >> 32) as u32,
            writes: Vec::new(),
        };
        let off = set_current_time_gh100(&mut h, os_ns).unwrap();
        assert_eq!(off, expected_off);
        assert_eq!(
            h.writes,
            vec![
                (reg::NV_PGC6_SCI_SYS_TIMER_OFFSET_1, (expected_off >> 32) as u32),
                (
                    reg::NV_PGC6_SCI_SYS_TIMER_OFFSET_0,
                    (expected_off as u32) | reg::SCI_SYS_TIMER_OFFSET_UPDATE_TRIGGER,
                ),
            ]
        );
    }

    #[test]
    fn pri_error_predicate_covers_full_0xbad_range() {
        assert!(is_pri_or_bus_error(u32::MAX));
        assert!(is_pri_or_bus_error(0xbad0_0100));
        assert!(is_pri_or_bus_error(0xbadf_0200));
        assert!(!is_pri_or_bus_error(0x1b2a_1000));
    }
}
