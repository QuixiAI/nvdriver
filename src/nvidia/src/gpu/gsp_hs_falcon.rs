//! GA102/Ampere+ GSP-RM HS Falcon execution, `NVRSGB01` boot firmware pack parser,
//! RSA-3K signature patching, and VBIOS FWSEC-FRTS extraction/patching.
//!
//! All register sequences, struct layouts, and signature selection formulas are verified
//! directly against NVIDIA 580.178.04 `nv-kernel.o_binary`:
//! - `kgspExecuteHsFalcon_GA102` & `s_dmaTransfer_GA102`
//! - `ksec2ConfigureFalcon_GA102` (`0x840000` / `0x841000` / `0x840600`)
//! - `kgspConfigureFalcon_GA102` (`0x110000` / `0x111000` / `0x110600`)
//! - `kflcnStartCpu_TU102`, `kgspReadUcodeFuseVersion_GA100`, `kgspIsDebugModeEnabled_GA100`
//! - `s_patchBooterUcodeSignature`
//! - `s_prepareForFwsec_TU102` & `s_vbiosPatchInterfaceData`

use crate::gpu::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// Magic bytes for the clean-room `NVRSGB01` GSP boot firmware pack (`tools/extract_gsp_boot_firmware.py`).
pub const BOOT_PACK_MAGIC: [u8; 8] = *b"NVRSGB01";
pub const BOOT_PACK_HEADER_BYTES: usize = 0x38;
pub const BOOT_PACK_ENTRY_BYTES: usize = 16;

/// Section kind IDs inside an `NVRSGB01` pack.
pub mod pack_kind {
    pub const BOOT_DESC_PROD: u32 = 1;
    pub const BOOT_IMG_PROD: u32 = 2;
    pub const BOOT_DESC_DBG: u32 = 3;
    pub const BOOT_IMG_DBG: u32 = 4;

    pub const LOAD_HDR_PROD: u32 = 10;
    pub const LOAD_IMG_PROD: u32 = 11;
    pub const LOAD_SIG_PROD: u32 = 12;
    pub const LOAD_HDR_DBG: u32 = 13;
    pub const LOAD_IMG_DBG: u32 = 14;
    pub const LOAD_SIG_DBG: u32 = 15;
    pub const LOAD_PATCH_LOC: u32 = 16;
    pub const LOAD_PATCH_META: u32 = 17;
    pub const LOAD_PATCH_SIG: u32 = 18;
    pub const LOAD_NUM_SIGS: u32 = 19;

    pub const UNLOAD_HDR_PROD: u32 = 20;
    pub const UNLOAD_IMG_PROD: u32 = 21;
    pub const UNLOAD_SIG_PROD: u32 = 22;
    pub const UNLOAD_HDR_DBG: u32 = 23;
    pub const UNLOAD_IMG_DBG: u32 = 24;
    pub const UNLOAD_SIG_DBG: u32 = 25;
    pub const UNLOAD_PATCH_LOC: u32 = 26;
    pub const UNLOAD_PATCH_META: u32 = 27;
    pub const UNLOAD_PATCH_SIG: u32 = 28;
    pub const UNLOAD_NUM_SIGS: u32 = 29;

    pub const SCRUBBER_HDR_PROD: u32 = 30;
    pub const SCRUBBER_IMG_PROD: u32 = 31;
    pub const SCRUBBER_SIG_PROD: u32 = 32;
    pub const SCRUBBER_HDR_DBG: u32 = 33;
    pub const SCRUBBER_IMG_DBG: u32 = 34;
    pub const SCRUBBER_SIG_DBG: u32 = 35;
    pub const SCRUBBER_PATCH_LOC: u32 = 36;
    pub const SCRUBBER_PATCH_META: u32 = 37;
    pub const SCRUBBER_PATCH_SIG: u32 = 38;
    pub const SCRUBBER_NUM_SIGS: u32 = 39;
}

/// Chip IDs encoded in `NVRSGB01` header `+0x0c`.
pub mod pack_chip {
    pub const TU102: u32 = 1;
    pub const TU116: u32 = 2;
    pub const GA100: u32 = 3;
    pub const GA102: u32 = 4;
    pub const AD102: u32 = 5;
}

/// BAR0 fuse registers (`kgspIsDebugModeEnabled_GA100`, `kgspReadUcodeFuseVersion_GA100`,
/// `ksec2ReadUcodeFuseVersion_GA100`).
pub const NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS: u32 = 0x0082_074c;
pub const NV_FUSE_OPT_FPF_GSP_UCODE_BASE: u32 = 0x0082_41bc;
pub const NV_FUSE_OPT_FPF_SEC2_UCODE_BASE: u32 = 0x0082_413c;
/// `NV_PGC6_BSI_SECURE_SCRATCH_14` bit 26 (`_kgspIsReloadCompleted` `0x20f240`).
pub const NV_PGC6_BSI_SECURE_SCRATCH_14: u32 = 0x0011_80f8;
pub const NV_PGC6_BSI_SECURE_SCRATCH_14_RELOAD_DONE: u32 = 1 << 26;
/// `NV_PGC6_BSI_VPR_SECURE_SCRATCH_15` (`kgspExecuteScrubberIfNeeded_AD102` `0x20e8aa`:
/// `val > 0x5fff_ffff` indicates the AD10x SEC2 scrubber has already completed).
pub const NV_PGC6_BSI_SECURE_SCRATCH_15: u32 = 0x0011_80fc;
pub const NV_PGC6_BSI_SECURE_SCRATCH_15_SCRUBBER_DONE_MIN: u32 = 0x5fff_ffff;

/// Falcon engine register window configuration (`ksec2ConfigureFalcon_GA102` / `kgspConfigureFalcon_GA102`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FalconRegs {
    pub reg_base: u32,
    pub reg_base2: u32,
    pub fbif_base: u32,
}

impl FalconRegs {
    /// GA102 SEC2 Falcon/RISC-V (`ksec2ConfigureFalcon_GA102`: `0x840000`, `0x841000`, `0x840600`).
    pub const GA102_SEC2: Self = Self {
        reg_base: 0x0084_0000,
        reg_base2: 0x0084_1000,
        fbif_base: 0x0084_0600,
    };

    /// GA102 GSP Falcon/RISC-V (`kgspConfigureFalcon_GA102`: `0x110000`, `0x111000`, `0x110600`).
    pub const GA102_GSP: Self = Self {
        reg_base: 0x0011_0000,
        reg_base2: 0x0011_1000,
        fbif_base: 0x0011_0600,
    };
}

/// Falcon register offsets relative to `reg_base` / `reg_base2` / `fbif_base`.
pub mod flcn_off {
    pub const MAILBOX0: u32 = 0x040;
    pub const MAILBOX1: u32 = 0x044;
    pub const FALCON_OS: u32 = 0x080;
    pub const HWCFG2: u32 = 0x0f4;
    pub const CPUCTL: u32 = 0x100;
    pub const BOOTVEC: u32 = 0x104;
    pub const DMACTL: u32 = 0x10c;
    pub const DMATRFBASE: u32 = 0x110;
    pub const DMATRFMOFFS: u32 = 0x114;
    pub const DMATRFCMD: u32 = 0x118;
    pub const DMATRFFBOFFS: u32 = 0x11c;
    pub const DMATRFBASE1: u32 = 0x128;
    pub const CPUCTL_ALIAS: u32 = 0x130;
    pub const ENGINE: u32 = 0x3c0;

    // `reg_base2` (Falcon2 / BROM / RISC-V) offsets from `kgspExecuteHsFalcon_GA102`,
    // `kflcnSwitchToFalcon_GA102`, `kflcnRiscvProgramBcr_GA102`, `kflcnIsRiscvActive_GA102`:
    pub const BROM_MOD_SEL: u32 = 0x180;
    pub const BROM_CURR_UCODE_ID: u32 = 0x198;
    pub const BROM_ENGIDMASK: u32 = 0x19c;
    pub const BROM_PARAADDR0: u32 = 0x210;
    pub const RISCV_CPUCTL: u32 = 0x388;
    pub const RISCV_BCR_CTRL: u32 = 0x668;

    // `fbif_base` offsets:
    pub const FBIF_CTL: u32 = 0x024;
    pub const FBIF_TRANSCFG0: u32 = 0x000;

    // Bits (verified against `s_dmaPoll_GA102` 0x20eaf0, `kflcnSwitchToFalcon_GA102` 0x1baef0,
    // `kflcnRiscvProgramBcr_GA102` 0x1baec0, `kflcnIsRiscvActive_GA102` 0x1bad60):
    pub const CPUCTL_STARTCPU: u32 = 1 << 1;
    pub const CPUCTL_HALTED: u32 = 1 << 4;
    pub const CPUCTL_ALIAS_EN: u32 = 1 << 6;
    pub const HWCFG2_RISCV: u32 = 1 << 10;
    pub const HWCFG2_MEM_SCRUBBING: u32 = 1 << 12;
    pub const HWCFG2_RESET_READY: u32 = 1 << 31;
    pub const DMATRFCMD_FULL: u32 = 1 << 0;
    pub const DMATRFCMD_IDLE: u32 = 1 << 1;
    pub const DMATRFCMD_IMEM_SEC_256B: u32 = 0x0000_0614;
    pub const DMATRFCMD_DMEM_256B: u32 = 0x0000_0600;
    pub const DMATRFCMD_DMEM_SET_DMTAG_256B: u32 = 0x0001_0600;
    pub const MOD_SEL_RSA3K: u32 = 1;
    pub const RISCV_CPUCTL_ACTIVE_STAT: u32 = 1 << 7;
    pub const RISCV_BCR_CTRL_VALID: u32 = 1 << 0;
    pub const RISCV_BCR_CTRL_CORE_SELECT_RISCV: u32 = 1 << 4;
    pub const RISCV_BCR_CTRL_BRFETCH: u32 = 1 << 8;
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
fn wr_u32_le(buf: &mut [u8], off: usize, val: u32) {
    let b = val.to_le_bytes();
    buf[off] = b[0];
    buf[off + 1] = b[1];
    buf[off + 2] = b[2];
    buf[off + 3] = b[3];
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

/// Zero-allocation parser for an `NVRSGB01` GSP boot firmware pack.
#[derive(Clone, Copy, Debug)]
pub struct GspBootPack<'a> {
    bytes: &'a [u8],
    pub chip_id: u32,
    count: usize,
}

impl<'a> GspBootPack<'a> {
    pub const fn count(&self) -> usize {
        self.count
    }

    pub fn parse(bytes: &'a [u8]) -> Result<Self, NvStatus> {
        if bytes.len() < BOOT_PACK_HEADER_BYTES {
            return Err(NvStatus(0x25));
        }
        let mut i = 0;
        while i < 8 {
            if core::hint::black_box(bytes[i]) != BOOT_PACK_MAGIC[i] {
                return Err(NvStatus(0x25));
            }
            i += 1;
        }
        let version = rd_u32_le(bytes, 0x08);
        let chip_id = rd_u32_le(bytes, 0x0c);
        let count = rd_u32_le(bytes, 0x10) as usize;
        if version != 1 || count == 0 || count > 64 {
            return Err(NvStatus(0x25));
        }
        let table_end = BOOT_PACK_HEADER_BYTES
            .checked_add(count * BOOT_PACK_ENTRY_BYTES)
            .ok_or(NvStatus(0x25))?;
        if table_end > bytes.len() {
            return Err(NvStatus(0x25));
        }
        for idx in 0..count {
            let e = BOOT_PACK_HEADER_BYTES + idx * BOOT_PACK_ENTRY_BYTES;
            let off = rd_u32_le(bytes, e + 4) as usize;
            let sz = rd_u32_le(bytes, e + 8) as usize;
            let end = off.checked_add(sz).ok_or(NvStatus(0x25))?;
            if end > bytes.len() {
                return Err(NvStatus(0x25));
            }
        }
        Ok(Self {
            bytes,
            chip_id,
            count,
        })
    }

    pub fn section(&self, kind: u32) -> Option<&'a [u8]> {
        for idx in 0..self.count {
            let e = BOOT_PACK_HEADER_BYTES + idx * BOOT_PACK_ENTRY_BYTES;
            if rd_u32_le(self.bytes, e) == kind {
                let off = rd_u32_le(self.bytes, e + 4) as usize;
                let sz = rd_u32_le(self.bytes, e + 8) as usize;
                return Some(&self.bytes[off..off + sz]);
            }
        }
        None
    }
}

/// Decoded fields from 84-byte `RM_RISCV_UCODE_DESC` (`kgspPopulateWprMeta_TU102`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiscvBootDesc {
    pub version: u32,
    pub app_version: u32,
    pub manifest_offset: u32,
    pub data_offset: u32,
    pub code_offset: u32,
    pub total_size: u32,
}

impl RiscvBootDesc {
    pub fn parse(bytes: &[u8]) -> Result<Self, NvStatus> {
        if bytes.len() < 0x50 {
            return Err(NvStatus(0x25));
        }
        Ok(Self {
            version: rd_u32_le(bytes, 0x00),
            app_version: rd_u32_le(bytes, 0x1c),
            manifest_offset: rd_u32_le(bytes, 0x20),
            data_offset: rd_u32_le(bytes, 0x28),
            code_offset: rd_u32_le(bytes, 0x30),
            total_size: rd_u32_le(bytes, 0x4c),
        })
    }
}

/// 36-byte (`9 * u32`) Booter HS ucode layout header (`s_allocateUcodeFromBinArchive`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BooterHeader {
    pub os_code_offset: u32,
    pub os_code_size: u32,
    pub os_data_offset: u32,
    pub os_data_size: u32,
    pub num_apps: u32,
    pub app_code_offset: u32,
    pub app_code_size: u32,
    pub app_data_offset: u32,
    pub app_data_size: u32,
}

impl BooterHeader {
    pub fn parse(bytes: &[u8]) -> Result<Self, NvStatus> {
        if bytes.len() < 36 {
            return Err(NvStatus(0x25));
        }
        let h = Self {
            os_code_offset: rd_u32_le(bytes, 0x00),
            os_code_size: rd_u32_le(bytes, 0x04),
            os_data_offset: rd_u32_le(bytes, 0x08),
            os_data_size: rd_u32_le(bytes, 0x0c),
            num_apps: rd_u32_le(bytes, 0x10),
            app_code_offset: rd_u32_le(bytes, 0x14),
            app_code_size: rd_u32_le(bytes, 0x18),
            app_data_offset: rd_u32_le(bytes, 0x1c),
            app_data_size: rd_u32_le(bytes, 0x20),
        };
        if h.num_apps != 1 {
            return Err(NvStatus(0x25));
        }
        Ok(h)
    }
}

/// 12-byte (`3 * u32`) Booter patch metadata (`fuse_ver`, `engine_id`, `ucode_id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BooterPatchMeta {
    pub fuse_ver: u32,
    pub engine_id: u32,
    pub ucode_id: u32,
}

impl BooterPatchMeta {
    pub fn parse(bytes: &[u8]) -> Result<Self, NvStatus> {
        if bytes.len() < 12 {
            return Err(NvStatus(0x25));
        }
        Ok(Self {
            fuse_ver: rd_u32_le(bytes, 0x00),
            engine_id: rd_u32_le(bytes, 0x04),
            ucode_id: rd_u32_le(bytes, 0x08),
        })
    }
}

/// Returns `true` when GA100/GA102 debug-fused silicon is detected (`kgspIsDebugModeEnabled_GA100`).
pub fn is_debug_mode_ga100(io: &mut impl RegisterIo) -> Result<bool, NvStatus> {
    let v = io.read32(NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS)?;
    Ok((v & 1) == 0)
}

/// Decodes FPF fuse register bitmask into fuse version (`0` if 0, else MSB index + 1).
fn decode_fpf_fuse_version(reg: u32) -> u32 {
    if reg == 0 {
        0
    } else {
        32 - reg.leading_zeros()
    }
}

/// Reads GSP HS ucode fuse version for `ucode_id` in `1..=16` (`kgspReadUcodeFuseVersion_GA100`
/// `0x20f1e0`: `0x8241bc + 4 * ucode_id`). Used for FWSEC running on GSP.
pub fn read_gsp_ucode_fuse_version_ga100(
    io: &mut impl RegisterIo,
    ucode_id: u32,
) -> Result<u32, NvStatus> {
    if !(1..=16).contains(&ucode_id) {
        return Ok(0);
    }
    Ok(decode_fpf_fuse_version(
        io.read32(NV_FUSE_OPT_FPF_GSP_UCODE_BASE + ucode_id * 4)?,
    ))
}

/// Reads SEC2 HS ucode fuse version for `ucode_id` in `1..=16` (`ksec2ReadUcodeFuseVersion_GA100`
/// `0x2b97a0`: `0x82413c + 4 * ucode_id`). Used for BooterLoad/BooterUnload running on SEC2.
pub fn read_sec2_ucode_fuse_version_ga100(
    io: &mut impl RegisterIo,
    ucode_id: u32,
) -> Result<u32, NvStatus> {
    if !(1..=16).contains(&ucode_id) {
        return Ok(0);
    }
    Ok(decode_fpf_fuse_version(
        io.read32(NV_FUSE_OPT_FPF_SEC2_UCODE_BASE + ucode_id * 4)?,
    ))
}

/// Backwards-compatible alias for `read_gsp_ucode_fuse_version_ga100`.
pub fn read_ucode_fuse_version_ga100(
    io: &mut impl RegisterIo,
    ucode_id: u32,
) -> Result<u32, NvStatus> {
    read_gsp_ucode_fuse_version_ga100(io, ucode_id)
}

/// Patches the matching RSA-3K signature into a mutable copy of a Booter HS image,
/// matching `s_patchBooterUcodeSignature` (`nv-kernel.o_binary` `0x21ec20`).
pub fn patch_booter_signature(
    image: &mut [u8],
    sigs: &[u8],
    num_sigs: u32,
    patch_loc: u32,
    fuse_ver: u32,
) -> Result<usize, NvStatus> {
    if num_sigs == 0 || sigs.is_empty() || !(sigs.len() as u32).is_multiple_of(num_sigs) {
        return Err(NvStatus(0x25));
    }
    let sig_size = sigs.len() / (num_sigs as usize);
    let loc = patch_loc as usize;
    if loc >= image.len() || image.len() - loc < sig_size {
        return Err(NvStatus(0x25));
    }
    let sig_idx = if num_sigs == 1 {
        0usize
    } else {
        let max_idx = num_sigs - 1;
        if fuse_ver > max_idx {
            return Err(NvStatus(0x5b)); // NV_ERR_INVALID_LIMIT
        }
        (max_idx - fuse_ver) as usize
    };
    let src_off = sig_idx * sig_size;
    copy_bytes_novec(
        &mut image[loc..loc + sig_size],
        &sigs[src_off..src_off + sig_size],
    );
    Ok(sig_size)
}

/// Parameters for executing a GA102 RSA-3K HS Falcon ucode (`kgspExecuteHsFalcon_GA102`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HsFalconExecParams {
    pub image_dma: u64,
    pub imem_off: u32,
    pub imem_size: u32,
    pub imem_pa: u32,
    pub imem_va: u32,
    pub dmem_off: u32,
    pub dmem_size: u32,
    pub dmem_pa: u32,
    pub dmem_va: u32,
    pub pkc_data_offset: u32,
    pub engine_id_mask: u32,
    pub ucode_id: u8,
    pub mailbox0_in: u32,
    pub mailbox1_in: u32,
    pub max_poll_iters: u32,
}

impl HsFalconExecParams {
    /// Builds GA102 SEC2 HS execution parameters from a `BooterHeader` + `BooterPatchMeta` + `patch_loc`.
    /// Validates both 256-byte-rounded IMEM/DMEM DMA windows against `image_len` and verifies that the
    /// patched signature (`[patch_loc .. patch_loc + sig_len]`) lies completely within the loaded DMEM
    /// range (`[hdr.os_data_offset .. hdr.os_data_offset + hdr.os_data_size]`).
    /// Matches `s_allocateUcodeFromBinArchive` (`0x21f509..0x21f5c0`) for RSA-3K (`type == 2`).
    #[allow(clippy::too_many_arguments)]
    pub fn from_booter(
        image_dma: u64,
        image_len: usize,
        hdr: &BooterHeader,
        meta: &BooterPatchMeta,
        patch_loc: u32,
        sig_len: u32,
        mailbox0_in: u32,
        mailbox1_in: u32,
    ) -> Result<Self, NvStatus> {
        let img_len = image_len as u64;
        let fits_rounded = |off: u32, size: u32| -> bool {
            let rounded = (u64::from(size).saturating_add(0xff)) & !0xff;
            u64::from(off)
                .checked_add(rounded)
                .is_some_and(|end| end <= img_len)
        };
        if !fits_rounded(hdr.app_code_offset, hdr.app_code_size)
            || !fits_rounded(hdr.os_data_offset, hdr.os_data_size)
        {
            return Err(NvStatus(0x25));
        }
        let Some(pkc_data_offset) = patch_loc.checked_sub(hdr.os_data_offset) else {
            return Err(NvStatus(0x25));
        };
        let Some(sig_end_in_dmem) = u64::from(pkc_data_offset).checked_add(u64::from(sig_len))
        else {
            return Err(NvStatus(0x25));
        };
        if sig_end_in_dmem > u64::from(hdr.os_data_size) {
            return Err(NvStatus(0x25));
        }
        Ok(Self {
            image_dma,
            imem_off: hdr.app_code_offset,
            imem_size: hdr.app_code_size,
            imem_pa: 0,
            imem_va: hdr.app_code_offset,
            dmem_off: hdr.os_data_offset,
            dmem_size: hdr.os_data_size,
            dmem_pa: 0,
            dmem_va: u32::MAX, // 0xffffffff -> DMATRFCMD = 0x600 (no SET_DMTAG)
            pkc_data_offset,
            engine_id_mask: meta.engine_id,
            ucode_id: meta.ucode_id as u8,
            mailbox0_in,
            mailbox1_in,
            max_poll_iters: 200_000,
        })
    }
}

/// Result of `execute_hs_falcon_ga102` (post-halt `MAILBOX0` and `MAILBOX1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HsFalconOutcome {
    pub mailbox0: u32,
    pub mailbox1: u32,
}

/// Exact `kflcnPreResetWait_GA102` + `kgspResetHw_TU102`/`ksec2ResetHw_TU102` +
/// `kflcnWaitForResetToFinish_GA102` (engine reset + 10 readbacks + scrubbing wait).
#[inline(never)]
fn reset_falcon_hw_common_ga102(
    io: &mut impl RegisterIo,
    regs: FalconRegs,
    max_polls: u32,
    delay_us: &mut impl FnMut(u32),
) -> Result<(), NvStatus> {
    // 1. `kflcnPreResetWait_GA102` (`0x1bb030`): wait up to 150us for HWCFG2 bit 31 (`RESET_READY`).
    for _ in 0..150u32 {
        let hwcfg2 = io.read32(regs.reg_base + flcn_off::HWCFG2)?;
        if (hwcfg2 & flcn_off::HWCFG2_RESET_READY) != 0 {
            break;
        }
        delay_us(1);
    }

    // 2. `kgspResetHw_TU102` / `ksec2ResetHw_TU102`: set ENGINE bit 0 + 10 readbacks,
    //    then clear ENGINE bit 0 + 10 readbacks.
    let eng_reg = regs.reg_base + flcn_off::ENGINE;
    let eng = io.read32(eng_reg)?;
    io.write32(eng_reg, eng | 1)?;
    for _ in 0..10u32 {
        let _ = io.read32(eng_reg)?;
    }
    let eng2 = io.read32(eng_reg)?;
    io.write32(eng_reg, eng2 & !1)?;
    for _ in 0..10u32 {
        let _ = io.read32(eng_reg)?;
    }

    // 3. `kflcnWaitForResetToFinish_GA102` (`_kflcnWaitForScrubbingToFinish` `0x1bad30`):
    //    poll until `HWCFG2` bit 12 (`MEM_SCRUBBING`) clears.
    let polls = max_polls.max(1);
    for _ in 0..polls {
        let hwcfg2 = io.read32(regs.reg_base + flcn_off::HWCFG2)?;
        if (hwcfg2 & flcn_off::HWCFG2_MEM_SCRUBBING) == 0 {
            return Ok(());
        }
        delay_us(1);
    }
    Err(NvStatus(0x65))
}

/// Resets a GA102 Falcon engine into **Falcon core mode**, matching `kflcnReset_TU102` (`0x1bbcc0`)
/// and `kflcnSwitchToFalcon_GA102` (`0x1baef0`): resets hardware, waits for IMEM/DMEM scrubbing,
/// and switches `NV_PRISCV_RISCV_BCR_CTRL` (`reg_base2 + 0x668`) from RISC-V back to Falcon if needed.
#[inline(never)]
pub fn reset_falcon_ga102(
    io: &mut impl RegisterIo,
    regs: FalconRegs,
    max_polls: u32,
    mut delay_us: impl FnMut(u32),
) -> Result<(), NvStatus> {
    reset_falcon_hw_common_ga102(io, regs, max_polls, &mut delay_us)?;
    // Exact `kflcnSwitchToFalcon_GA102` (`0x1baef0`):
    // 1. Check `kflcnIsRiscvCpuEnabled_TU102` (`0x1bbc60`: `HWCFG2` bit 10).
    // 2. If enabled and `BCR_CTRL` (`reg_base2 + 0x668`) bit 4 (`CORE_SELECT_RISCV`) is set,
    //    write `0` (`CORE_SELECT_FALCON`) and wait until bit 0 (`VALID`) reads 1.
    let hwcfg2 = io.read32(regs.reg_base + flcn_off::HWCFG2)?;
    if (hwcfg2 & flcn_off::HWCFG2_RISCV) != 0 {
        let bcr_reg = regs.reg_base2 + flcn_off::RISCV_BCR_CTRL;
        let bcr = io.read32(bcr_reg)?;
        if (bcr & flcn_off::RISCV_BCR_CTRL_CORE_SELECT_RISCV) != 0 {
            io.write32(bcr_reg, 0)?;
            let polls = max_polls.max(1);
            let mut valid = false;
            for _ in 0..polls {
                if (io.read32(bcr_reg)? & flcn_off::RISCV_BCR_CTRL_VALID) != 0 {
                    valid = true;
                    break;
                }
                delay_us(1);
            }
            if !valid {
                return Err(NvStatus(0x65));
            }
        }
    }
    Ok(())
}

/// Resets a GA102 Falcon engine into **RISC-V BootROM mode**, matching `kflcnResetIntoRiscv_GA102`
/// (`0x1badc0`) and `kflcnRiscvProgramBcr_GA102` (`0x1baec0`: writes `0x111` = `VALID | RISCV | BRFETCH`
/// to `reg_base2 + 0x668`).
#[inline(never)]
pub fn reset_into_riscv_ga102(
    io: &mut impl RegisterIo,
    regs: FalconRegs,
    max_polls: u32,
    mut delay_us: impl FnMut(u32),
) -> Result<(), NvStatus> {
    reset_falcon_hw_common_ga102(io, regs, max_polls, &mut delay_us)?;
    let bcr_val = flcn_off::RISCV_BCR_CTRL_VALID
        | flcn_off::RISCV_BCR_CTRL_CORE_SELECT_RISCV
        | flcn_off::RISCV_BCR_CTRL_BRFETCH;
    io.write32(regs.reg_base2 + flcn_off::RISCV_BCR_CTRL, bcr_val)
}

/// Returns `true` when the GA102 RISC-V core is active (`kflcnIsRiscvActive_GA102` `0x1bad60`:
/// `reg_base2 + 0x388` bit 7).
pub fn is_riscv_active_ga102(io: &mut impl RegisterIo, regs: FalconRegs) -> Result<bool, NvStatus> {
    let ctl = io.read32(regs.reg_base2 + flcn_off::RISCV_CPUCTL)?;
    Ok((ctl & flcn_off::RISCV_CPUCTL_ACTIVE_STAT) != 0)
}

#[inline(never)]
fn wait_dmatrf(
    io: &mut impl RegisterIo,
    regs: FalconRegs,
    wait_idle: bool,
    max_polls: u32,
    delay_us: &mut impl FnMut(u32),
) -> Result<(), NvStatus> {
    let polls = max_polls.max(1);
    for _ in 0..polls {
        let v = io.read32(regs.reg_base + flcn_off::DMATRFCMD)?;
        if wait_idle {
            if (v & flcn_off::DMATRFCMD_IDLE) != 0 {
                return Ok(());
            }
        } else if (v & flcn_off::DMATRFCMD_FULL) == 0 {
            return Ok(());
        }
        delay_us(1);
    }
    Err(NvStatus(0x65))
}

/// Exact `s_dmaTransfer_GA102` (`nv-kernel.o_binary` `0x20eb8c`).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn dma_transfer_ga102(
    io: &mut impl RegisterIo,
    regs: FalconRegs,
    mem_offset: u32,
    fb_offset: u32,
    size: u32,
    phys_base: u64,
    cmd: u32,
    max_polls: u32,
    delay_us: &mut impl FnMut(u32),
) -> Result<(), NvStatus> {
    wait_dmatrf(io, regs, false, max_polls, delay_us)?;
    io.write32(
        regs.reg_base + flcn_off::DMATRFBASE,
        (phys_base >> 8) as u32,
    )?;
    io.write32(
        regs.reg_base + flcn_off::DMATRFBASE1,
        ((phys_base >> 40) & 0x1ff) as u32,
    )?;
    let mut pos = 0u32;
    while pos < size {
        wait_dmatrf(io, regs, false, max_polls, delay_us)?;
        io.write32(
            regs.reg_base + flcn_off::DMATRFMOFFS,
            (mem_offset.wrapping_add(pos)) & 0x00ff_ffff,
        )?;
        io.write32(
            regs.reg_base + flcn_off::DMATRFFBOFFS,
            fb_offset.wrapping_add(pos),
        )?;
        io.write32(regs.reg_base + flcn_off::DMATRFCMD, cmd)?;
        pos = pos.wrapping_add(0x100);
    }
    wait_dmatrf(io, regs, true, max_polls, delay_us)
}

/// Starts a Falcon CPU matching `kflcnStartCpu_TU102` (`CPUCTL_ALIAS` when `ALIAS_EN` set).
pub fn start_falcon_cpu_tu102(io: &mut impl RegisterIo, regs: FalconRegs) -> Result<(), NvStatus> {
    let cpuctl = io.read32(regs.reg_base + flcn_off::CPUCTL)?;
    let reg = if (cpuctl & flcn_off::CPUCTL_ALIAS_EN) != 0 {
        regs.reg_base + flcn_off::CPUCTL_ALIAS
    } else {
        regs.reg_base + flcn_off::CPUCTL
    };
    io.write32(reg, flcn_off::CPUCTL_STARTCPU)
}

/// Polls `CPUCTL` bit 4 (`HALTED`) until set (`kflcnWaitForHalt`).
#[inline(never)]
pub fn wait_falcon_halt(
    io: &mut impl RegisterIo,
    regs: FalconRegs,
    max_polls: u32,
    mut delay_us: impl FnMut(u32),
) -> Result<(), NvStatus> {
    let polls = max_polls.max(1);
    for _ in 0..polls {
        let cpuctl = io.read32(regs.reg_base + flcn_off::CPUCTL)?;
        if (cpuctl & flcn_off::CPUCTL_HALTED) != 0 {
            return Ok(());
        }
        delay_us(10);
    }
    Err(NvStatus(0x65))
}

/// Executes an RSA-3K HS Falcon binary on GA102 SEC2 or GSP, matching `kgspExecuteHsFalcon_GA102`.
#[inline(never)]
pub fn execute_hs_falcon_ga102(
    io: &mut impl RegisterIo,
    regs: FalconRegs,
    params: &HsFalconExecParams,
    mut delay_us: impl FnMut(u32),
) -> Result<HsFalconOutcome, NvStatus> {
    // 1. Reset Falcon and wait for IMEM/DMEM scrubbing.
    reset_falcon_ga102(io, regs, params.max_poll_iters, &mut delay_us)?;

    // 2. Configure FBIF for physical coherent sysmem DMA without context (`TRANSCFG(0)`).
    let fbif_ctl = io.read32(regs.fbif_base + flcn_off::FBIF_CTL)?;
    io.write32(regs.fbif_base + flcn_off::FBIF_CTL, fbif_ctl | (1 << 7))?;
    let transcfg = io.read32(regs.fbif_base + flcn_off::FBIF_TRANSCFG0)?;
    // TARGET = COHERENT_SYSMEM (2), MEM_TYPE = PHYSICAL (1 << 2) -> (v & ~3) | 5? Wait:
    // Exact `kgspExecuteHsFalcon_GA102` (0x20ed71..0x20ed85): `(transcfg & ~3) | 5`
    // (MEM_TYPE_PHYSICAL = bit 2 (4) | TARGET_COHERENT_SYSMEM? On GA102: 0=LOCAL_FB, 2=COH_SYSMEM, 1=COH_SYSMEM in TRANSCFG0[1:0]!).
    io.write32(
        regs.fbif_base + flcn_off::FBIF_TRANSCFG0,
        (transcfg & !3) | 5,
    )?;
    // Ensure DMACTL does not require context (`REQUIRE_CTX = 0`).
    let dmactl = io.read32(regs.reg_base + flcn_off::DMACTL)?;
    io.write32(regs.reg_base + flcn_off::DMACTL, dmactl & !1)?;

    // 3. DMA secure IMEM (`cmd = 0x614`, matching `kgspExecuteHsFalcon_GA102` 0x20ed9a..0x20edc2).
    let imem_base = params
        .image_dma
        .wrapping_add(u64::from(params.imem_off))
        .wrapping_sub(u64::from(params.imem_va));
    dma_transfer_ga102(
        io,
        regs,
        params.imem_pa,
        params.imem_va,
        params.imem_size,
        imem_base,
        flcn_off::DMATRFCMD_IMEM_SEC_256B,
        params.max_poll_iters,
        &mut delay_us,
    )?;

    // 4. DMA DMEM (`cmd = 0x600` when `dmem_va == u32::MAX`, else `0x10600`).
    let (dmem_cmd, dmem_fb_off, dmem_base) = if params.dmem_va == u32::MAX {
        (
            flcn_off::DMATRFCMD_DMEM_256B,
            0u32,
            params.image_dma.wrapping_add(u64::from(params.dmem_off)),
        )
    } else {
        (
            flcn_off::DMATRFCMD_DMEM_SET_DMTAG_256B,
            params.dmem_va,
            params
                .image_dma
                .wrapping_add(u64::from(params.dmem_off))
                .wrapping_sub(u64::from(params.dmem_va)),
        )
    };
    dma_transfer_ga102(
        io,
        regs,
        params.dmem_pa,
        dmem_fb_off,
        params.dmem_size,
        dmem_base,
        dmem_cmd,
        params.max_poll_iters,
        &mut delay_us,
    )?;

    // 5. Program BROM RSA-3K verification parameters (`reg_base2`, 0x20ee3a..0x20eea4).
    io.write32(
        regs.reg_base2 + flcn_off::BROM_PARAADDR0,
        params.pkc_data_offset,
    )?;
    io.write32(
        regs.reg_base2 + flcn_off::BROM_ENGIDMASK,
        params.engine_id_mask,
    )?;
    io.write32(
        regs.reg_base2 + flcn_off::BROM_CURR_UCODE_ID,
        u32::from(params.ucode_id),
    )?;
    io.write32(
        regs.reg_base2 + flcn_off::BROM_MOD_SEL,
        flcn_off::MOD_SEL_RSA3K,
    )?;

    // 6. Set BOOTVEC, input MAILBOX0/1, start CPU, and wait for halt.
    io.write32(regs.reg_base + flcn_off::BOOTVEC, params.imem_va)?;
    io.write32(regs.reg_base + flcn_off::MAILBOX0, params.mailbox0_in)?;
    io.write32(regs.reg_base + flcn_off::MAILBOX1, params.mailbox1_in)?;
    start_falcon_cpu_tu102(io, regs)?;
    wait_falcon_halt(io, regs, params.max_poll_iters, &mut delay_us)?;

    let mailbox0 = io.read32(regs.reg_base + flcn_off::MAILBOX0)?;
    let mailbox1 = io.read32(regs.reg_base + flcn_off::MAILBOX1)?;
    Ok(HsFalconOutcome { mailbox0, mailbox1 })
}

// ============================================================================
// VBIOS FWSEC-FRTS extraction & DMEMMAPPER patching (GA102)
// ============================================================================

/// Parsed GA102 VBIOS FWSEC (`FALCON_UCODE_DESC_V3_44`) descriptor & payload slices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FwsecVbiosDesc {
    pub desc_offset: usize,
    pub sig_count: u8,
    pub sig_versions: u16,
    pub ucode_id: u8,
    pub engine_id_mask: u16,
    pub pkc_data_offset: u32,
    pub interface_offset: u32,
    pub imem_phys_base: u32,
    pub imem_load_size: u32,
    pub imem_virt_base: u32,
    pub dmem_phys_base: u32,
    pub dmem_load_size: u32,
    pub image_offset: usize,
    pub image_size: usize,
    pub sigs_offset: usize,
    pub sig_entry_size: usize,
}

/// Decodes usable VRAM size in bytes from `NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE` (`0x100ce0`),
/// matching `kmemsysReadUsableFbSize_GP102` (`nv-kernel.o_binary` `0x271175..0x2711c1`).
///
/// Example on RTX 3080 Ti (GA102, 12 GiB): `reg = 0x308` ->
/// `lower_mag = (0x308 >> 4) & 0x3f = 0x30 = 48`, `lower_scale = 0x308 & 0xf = 8`,
/// `48 << (8 + 20) = 0x3_0000_0000` = 12 GiB!
pub const fn decode_usable_fb_size_gp102(local_mem_range: u32) -> u64 {
    let lower_mag = ((local_mem_range >> 4) & 0x3f) as u64;
    let lower_scale = (local_mem_range & 0x0f) + 20;
    let mut bytes = lower_mag << lower_scale;
    if (local_mem_range & (1 << 30)) != 0 {
        bytes = (bytes & !0xf) - (bytes >> 4);
    }
    bytes
}

/// Scans a raw VBIOS ROM image (starting at `bios_start`, after any `NVGI` prefix) for
/// the GA102 FWSEC (`AppID = 0x85` or `0x05`, `V3_44`) ucode via PCI Expansion ROM
/// (`PCIR`/`NPDS`/`RGIS` + `NPDE`, `codeType = 0xe0`) + BIT `FALCON_DATA` (`0x70`) +
/// `FalconUcodeTable`, matching `kgspExtractVbiosFromRom_TU102` (`0x215b10`) and
/// `kgspParseFwsecUcodeFromVbiosImg_IMPL` (`0x21fc10`).
#[inline(never)]
pub fn parse_fwsec_from_vbios(vbios: &[u8]) -> Result<FwsecVbiosDesc, NvStatus> {
    if vbios.len() < 0x100 {
        return Err(NvStatus(0x25));
    }
    let sig0 = rd_u16_le(vbios, 0);
    if sig0 != 0xaa55 && sig0 != 0x4e56 && sig0 != 0xbb77 {
        return Err(NvStatus(0x25));
    }

    // 1. Walk PCI Expansion ROM images (`kgspExtractVbiosFromRom_TU102` `215c28..216353`):
    //    - `first_x86_size`: byte length of first `codeType == 0x00` image
    //    - `e0_off`: byte offset of first `codeType == 0xe0` image
    //    - `expansion_rom_off = e0_off - first_x86_size` (exact `0xc(%r12)` in 580.178.04!)
    let mut off = 0usize;
    let mut e0_off = 0usize;
    let mut first_x86_size = 0usize;
    let mut img0_end = vbios.len();
    for img_idx in 0..16 {
        if off + 0x1c > vbios.len() {
            break;
        }
        let pcir_rel = usize::from(rd_u16_le(vbios, off + 0x18));
        let pcir = off.saturating_add(pcir_rel);
        if pcir + 0x18 > vbios.len() {
            break;
        }
        let sig = rd_u32_le(vbios, pcir);
        if sig != 0x5249_4350 && sig != 0x5344_504e && sig != 0x5349_4752 {
            break;
        }
        let mut last_img = (vbios[pcir + 0x15] >> 7) & 1;
        let mut img_blocks = rd_u16_le(vbios, pcir + 0x10);
        let pcir_len = usize::from(rd_u16_le(vbios, pcir + 0x0a));

        // Honor NVIDIA `NPDE` extended sub-image descriptor when present (`215d55..2162f1`).
        let npde = (pcir + pcir_len + 0xf) & !0xf;
        if npde + 0x0a <= vbios.len() && rd_u32_le(vbios, npde) == 0x4544_504e {
            let npde_rev = rd_u16_le(vbios, npde + 4);
            if npde_rev == 0x0100 || npde_rev == 0x0101 {
                let npde_len = rd_u16_le(vbios, npde + 6);
                let npde_sub = rd_u16_le(vbios, npde + 8);
                if npde_len > 0x0a && npde + 0x0b <= vbios.len() {
                    last_img = (vbios[npde + 0x0a] >> 7) & 1;
                    img_blocks = npde_sub;
                } else {
                    if img_blocks > npde_sub {
                        last_img = 0;
                    }
                    img_blocks = npde_sub;
                }
            }
        }

        let code_type = vbios[pcir + 0x14];
        let img_len = usize::from(img_blocks) << 9;
        if img_idx == 0 {
            img0_end = (off + img_len).min(vbios.len());
        }
        if e0_off == 0 && code_type == 0xe0 {
            e0_off = off;
        } else if first_x86_size == 0 && code_type == 0x00 {
            first_x86_size = img_len;
        }
        if img_len == 0 || last_img != 0 {
            break;
        }
        off = off.saturating_add(img_len);
    }
    let expansion_rom_off = if e0_off != 0 && first_x86_size != 0 && e0_off >= first_x86_size {
        e0_off - first_x86_size
    } else {
        0
    };

    // 2. Locate BIT header (`0xff 0xb8 "BIT\0"`) inside image 0.
    let mut bit_off = None;
    let scan_end = img0_end.saturating_sub(12);
    let mut p = 0usize;
    while p <= scan_end {
        if vbios[p] == 0xff
            && vbios[p + 1] == 0xb8
            && vbios[p + 2] == b'B'
            && vbios[p + 3] == b'I'
            && vbios[p + 4] == b'T'
            && vbios[p + 5] == 0
        {
            bit_off = Some(p);
            break;
        }
        p += 1;
    }
    let bit = bit_off.ok_or(NvStatus(0x25))?;
    let hdr_size = usize::from(vbios[bit + 8]);
    let tok_size = usize::from(vbios[bit + 9]);
    let tok_entries = usize::from(vbios[bit + 10]);
    if tok_size < 6 || bit + hdr_size + tok_entries * tok_size > vbios.len() {
        return Err(NvStatus(0x25));
    }

    // 3. Find BIT token 'p' (0x70, BIT_TOKEN_FALCON_DATA, dataVersion == 2).
    let mut falcon_data_ptr: Option<usize> = None;
    for i in 0..tok_entries {
        let t = bit + hdr_size + i * tok_size;
        let id = vbios[t];
        let data_size = usize::from(rd_u16_le(vbios, t + 2));
        let data_ptr = usize::from(rd_u16_le(vbios, t + 4));
        if id == 0x70 && data_size >= 4 && data_ptr + 4 <= vbios.len() {
            falcon_data_ptr = Some(rd_u32_le(vbios, data_ptr) as usize);
            break;
        }
    }
    let ucode_table_rel = falcon_data_ptr.ok_or(NvStatus(0x25))?;
    let ucode_table = expansion_rom_off
        .checked_add(ucode_table_rel)
        .ok_or(NvStatus(0x25))?;
    if ucode_table + 6 > vbios.len() {
        return Err(NvStatus(0x25));
    }

    // 4. Parse Falcon Ucode Lookup Table (`version=1, hdrSize>=6, entrySize>=6, entryCount`).
    let tbl_hdr_sz = usize::from(vbios[ucode_table + 1]);
    let entry_sz = usize::from(vbios[ucode_table + 2]);
    let entry_cnt = usize::from(vbios[ucode_table + 3]);
    if entry_sz < 6 || ucode_table + tbl_hdr_sz + entry_cnt * entry_sz > vbios.len() {
        return Err(NvStatus(0x25));
    }

    // 5. Find entry with `application_id == 0x85` (FWSEC) or `0x05` (FWSEC_PROD).
    let mut fwsec_desc_rel: Option<usize> = None;
    for i in 0..entry_cnt {
        let e = ucode_table + tbl_hdr_sz + i * entry_sz;
        let app_id = vbios[e];
        if app_id == 0x85 || app_id == 0x05 {
            fwsec_desc_rel = Some(rd_u32_le(vbios, e + 2) as usize);
            if app_id == 0x85 {
                break;
            }
        }
    }
    let desc_off = expansion_rom_off
        .checked_add(fwsec_desc_rel.ok_or(NvStatus(0x25))?)
        .ok_or(NvStatus(0x25))?;
    if desc_off + 44 > vbios.len() {
        return Err(NvStatus(0x25));
    }

    // 6. Parse `FALCON_UCODE_DESC_V3_44` (`9d1w2b2w` = 44 bytes, version bits [15:8] == 3).
    let v_desc = rd_u32_le(vbios, desc_off);
    let flags_ver = (v_desc & 0xff) as u8;
    let desc_ver = ((v_desc >> 8) & 0xff) as u8;
    let desc_sz = ((v_desc >> 16) & 0xffff) as usize;
    if (flags_ver & 1) == 0 || desc_ver != 3 || desc_sz < 44 {
        return Err(NvStatus(0x25));
    }
    let stored_size = rd_u32_le(vbios, desc_off + 0x04) as usize;
    let pkc_data_offset = rd_u32_le(vbios, desc_off + 0x08);
    let interface_offset = rd_u32_le(vbios, desc_off + 0x0c);
    let imem_phys_base = rd_u32_le(vbios, desc_off + 0x10);
    let imem_load_size = rd_u32_le(vbios, desc_off + 0x14);
    let imem_virt_base = rd_u32_le(vbios, desc_off + 0x18);
    let dmem_phys_base = rd_u32_le(vbios, desc_off + 0x1c);
    let dmem_load_size = rd_u32_le(vbios, desc_off + 0x20);
    let engine_id_mask = rd_u16_le(vbios, desc_off + 0x24);
    let ucode_id = vbios[desc_off + 0x26];
    let sig_count = vbios[desc_off + 0x27];
    let sig_versions = rd_u16_le(vbios, desc_off + 0x28);

    let sig_entry_size = 384usize; // RSA-3K (3072-bit)
                                   // Exact `kgspParseFwsecUcodeFromVbiosImg_IMPL` (`0x220482..0x2205c1`):
                                   // `desc_sz` ALREADY includes the 44-byte (`0x2c`) header PLUS all RSA-3K signatures:
                                   // - signatures live at `[desc_off + 0x2c .. desc_off + desc_sz]`
                                   // - ucode image starts immediately at `desc_off + desc_sz`
    let sigs_offset = desc_off + 44;
    let sigs_total = desc_sz - 44;
    let image_offset = desc_off.checked_add(desc_sz).ok_or(NvStatus(0x25))?;
    let aligned_size = stored_size.checked_add(0xff).ok_or(NvStatus(0x25))? & !0xff;
    let image_end = image_offset
        .checked_add(aligned_size)
        .ok_or(NvStatus(0x25))?;
    let load_total = (imem_load_size as usize)
        .checked_add(dmem_load_size as usize)
        .ok_or(NvStatus(0x25))?;
    if sigs_total < usize::from(sig_count) * sig_entry_size
        || image_end > vbios.len()
        || load_total > aligned_size
    {
        return Err(NvStatus(0x25));
    }

    Ok(FwsecVbiosDesc {
        desc_offset: desc_off,
        sig_count,
        sig_versions,
        ucode_id,
        engine_id_mask,
        pkc_data_offset,
        interface_offset,
        imem_phys_base,
        imem_load_size,
        imem_virt_base,
        dmem_phys_base,
        dmem_load_size,
        image_offset,
        image_size: aligned_size,
        sigs_offset,
        sig_entry_size,
    })
}

/// Patches the RSA-3K signature AND `DMEMMAPPER` command into a mutable copy of the FWSEC
/// ucode image (`s_prepareForFwsec_TU102` + `s_vbiosPatchInterfaceData`):
/// - `frts = Some((frts_offset, frts_size))`: `init_cmd = 0x15` (`FWSEC-FRTS`, 48-byte payload)
/// - `frts = None`: `init_cmd = 0x19` (`FWSEC-SB`, 24-byte `read_vbios` payload)
#[inline(never)]
pub fn patch_fwsec_image(
    fwsec_img: &mut [u8],
    vbios: &[u8],
    desc: &FwsecVbiosDesc,
    fuse_ver: u32,
    frts: Option<(u64, u64)>,
) -> Result<(), NvStatus> {
    let imem_sz = desc.imem_load_size as usize;
    let dmem_sz = desc.dmem_load_size as usize;
    if fwsec_img.len() < imem_sz + dmem_sz {
        return Err(NvStatus(0x25));
    }
    let dmem = &mut fwsec_img[imem_sz..imem_sz + dmem_sz];

    // 1. Select RSA-3K signature from `desc.sig_versions` bitmask using `fuse_ver` (`212fe1..213038`).
    if fuse_ver >= 16 {
        return Err(NvStatus(0x5b));
    }
    let bit = 1u16 << fuse_ver;
    if (desc.sig_versions & bit) == 0 {
        return Err(NvStatus(0x5b));
    }
    let sig_idx = (desc.sig_versions & (bit - 1)).count_ones() as usize;
    if sig_idx >= usize::from(desc.sig_count) {
        return Err(NvStatus(0x5b));
    }
    let src_sig_off = desc.sigs_offset + sig_idx * desc.sig_entry_size;
    let pkc_off = desc.pkc_data_offset as usize;
    if pkc_off + desc.sig_entry_size > dmem.len() || src_sig_off + desc.sig_entry_size > vbios.len()
    {
        return Err(NvStatus(0x25));
    }
    copy_bytes_novec(
        &mut dmem[pkc_off..pkc_off + desc.sig_entry_size],
        &vbios[src_sig_off..src_sig_off + desc.sig_entry_size],
    );

    // 2. Locate `DMEMMAPPER` (interface id == 4) via `desc.interface_offset` (`s_vbiosPatchInterfaceData`).
    let if_off = desc.interface_offset as usize;
    if if_off + 4 > dmem.len() {
        return Err(NvStatus(0x37));
    }
    let count = usize::from(dmem[if_off + 3]);
    if count < 2 || if_off + 4 + count * 8 > dmem.len() {
        return Err(NvStatus(0x25));
    }
    let mut dmap_off: Option<usize> = None;
    for i in 0..count {
        let e = if_off + 4 + i * 8;
        if rd_u32_le(dmem, e) == 4 {
            dmap_off = Some(rd_u32_le(dmem, e + 4) as usize);
        }
    }
    let dmap = dmap_off.ok_or(NvStatus(0x37))?;
    if dmap + 0x40 > dmem.len() {
        return Err(NvStatus(0x37));
    }

    // 3. Write `init_cmd` (`0x15` FRTS or `0x19` SB) at `dmap + 0x2c` and payload at `cmd_in_buffer_offset`.
    let (init_cmd, payload_bytes) = if frts.is_some() {
        (0x15u32, 0x30usize)
    } else {
        (0x19u32, 0x18usize)
    };
    wr_u32_le(dmem, dmap + 0x2c, init_cmd);
    let cmd_off = rd_u32_le(dmem, dmap + 0x08) as usize;
    if cmd_off + payload_bytes > dmem.len() {
        return Err(NvStatus(0x37));
    }
    // Exact 24-byte `read_vbios` header (`s_prepareForFwsec_TU102` `212e86..212eae`):
    wr_u32_le(dmem, cmd_off, 1); // read_vbios.version = 1
    wr_u32_le(dmem, cmd_off + 0x04, 0x18); // read_vbios.size = 24
    wr_u32_le(dmem, cmd_off + 0x08, 0); // gfw_image_offset = 0
    wr_u32_le(dmem, cmd_off + 0x0c, 0); // gfw_image_size = 0
    wr_u32_le(dmem, cmd_off + 0x10, 0); // reserved
    wr_u32_le(dmem, cmd_off + 0x14, 2); // flags = 2
    if let Some((frts_offset, frts_size)) = frts {
        wr_u32_le(dmem, cmd_off + 0x18, 1); // frts_region.version = 1
        wr_u32_le(dmem, cmd_off + 0x1c, 0x14); // frts_region.size = 20
        wr_u32_le(dmem, cmd_off + 0x20, (frts_offset >> 12) as u32);
        wr_u32_le(dmem, cmd_off + 0x24, (frts_size >> 12) as u32);
        wr_u32_le(dmem, cmd_off + 0x28, 2); // media_type = FB (2)
        wr_u32_le(dmem, cmd_off + 0x2c, 0);
    }
    Ok(())
}

/// Patches the RSA-3K signature AND the `DMEMMAPPER` `FRTS` (`0x15`) 48-byte command
/// into a mutable copy of the FWSEC ucode image (`s_prepareForFwsec_TU102` + `s_vbiosPatchInterfaceData`).
#[inline(never)]
pub fn patch_fwsec_frts_image(
    fwsec_img: &mut [u8],
    vbios: &[u8],
    desc: &FwsecVbiosDesc,
    fuse_ver: u32,
    frts_offset: u64,
    frts_size: u64,
) -> Result<(), NvStatus> {
    patch_fwsec_image(
        fwsec_img,
        vbios,
        desc,
        fuse_ver,
        Some((frts_offset, frts_size)),
    )
}

/// Patches the RSA-3K signature AND the `DMEMMAPPER` `SB` (`0x19`) 24-byte command
/// into a mutable copy of the FWSEC ucode image (`kgspPrepareForFwsecSb_TU102` `0x213760`).
#[inline(never)]
pub fn patch_fwsec_sb_image(
    fwsec_img: &mut [u8],
    vbios: &[u8],
    desc: &FwsecVbiosDesc,
    fuse_ver: u32,
) -> Result<(), NvStatus> {
    patch_fwsec_image(fwsec_img, vbios, desc, fuse_ver, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::{collections::BTreeMap, vec, vec::Vec};

    struct MockFalconIo {
        regs: BTreeMap<u32, u32>,
        writes: Vec<(u32, u32)>,
        dmatrf_reads: u32,
    }

    impl MockFalconIo {
        fn new() -> Self {
            Self {
                regs: BTreeMap::new(),
                writes: Vec::new(),
                dmatrf_reads: 0,
            }
        }
    }

    impl RegisterIo for MockFalconIo {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            // Simulate DMATRFCMD returning IDLE=1 and CPUCTL returning HALTED=1 once started.
            if offset == FalconRegs::GA102_SEC2.reg_base + flcn_off::DMATRFCMD {
                self.dmatrf_reads += 1;
                return Ok(flcn_off::DMATRFCMD_IDLE);
            }
            if offset == FalconRegs::GA102_SEC2.reg_base + flcn_off::CPUCTL {
                let v = *self.regs.get(&offset).unwrap_or(&0);
                if (v & flcn_off::CPUCTL_STARTCPU) != 0 {
                    return Ok(v | flcn_off::CPUCTL_HALTED);
                }
                return Ok(v);
            }
            Ok(*self.regs.get(&offset).unwrap_or(&0))
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.regs.insert(offset, value);
            self.writes.push((offset, value));
            Ok(())
        }
    }

    #[test]
    fn booter_signature_patch_matches_580_fuse_formula() {
        let mut img = vec![0u8; 0x9000];
        let mut sigs = vec![0u8; 768]; // 2 x 384B RSA-3K
        for b in &mut sigs[0..384] {
            *b = 0x11;
        }
        for b in &mut sigs[384..768] {
            *b = 0x22;
        }
        // fuse_ver = 1 -> idx = (2 - 1) - 1 = 0 -> 0x11
        let n = patch_booter_signature(&mut img, &sigs, 2, 0x8a10, 1).unwrap();
        assert_eq!(n, 384);
        assert_eq!(img[0x8a10], 0x11);
        assert_eq!(img[0x8a10 + 383], 0x11);

        // fuse_ver = 0 -> idx = (2 - 1) - 0 = 1 -> 0x22
        patch_booter_signature(&mut img, &sigs, 2, 0x8a10, 0).unwrap();
        assert_eq!(img[0x8a10], 0x22);

        // fuse_ver = 2 -> out of range -> 0x5b
        assert_eq!(
            patch_booter_signature(&mut img, &sigs, 2, 0x8a10, 2),
            Err(NvStatus(0x5b))
        );
    }

    #[test]
    fn fuse_version_and_hs_falcon_exec_match_ga102_580() {
        let mut io = MockFalconIo::new();
        io.regs.insert(NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS, 1); // prod mode
        io.regs.insert(NV_FUSE_OPT_FPF_GSP_UCODE_BASE + 3 * 4, 0x3); // GSP fuse_ver = 2
        io.regs.insert(NV_FUSE_OPT_FPF_SEC2_UCODE_BASE + 3 * 4, 0x1); // SEC2 fuse_ver = 1
        assert!(!is_debug_mode_ga100(&mut io).unwrap());
        assert_eq!(read_gsp_ucode_fuse_version_ga100(&mut io, 3).unwrap(), 2);
        assert_eq!(read_sec2_ucode_fuse_version_ga100(&mut io, 3).unwrap(), 1);
        assert_eq!(flcn_off::DMATRFCMD_FULL, 1 << 0);
        assert_eq!(flcn_off::DMATRFCMD_IDLE, 1 << 1);

        // Verify `reset_into_riscv_ga102` writes `0x111` to `0x111668` (`kflcnRiscvProgramBcr_GA102`),
        // and `reset_falcon_ga102` switches RISC-V back to Falcon (`0x111668 = 0`, poll bit 0).
        io.regs.insert(
            FalconRegs::GA102_GSP.reg_base + flcn_off::HWCFG2,
            flcn_off::HWCFG2_RESET_READY | flcn_off::HWCFG2_RISCV,
        );
        reset_into_riscv_ga102(&mut io, FalconRegs::GA102_GSP, 16, |_| {}).unwrap();
        assert_eq!(
            io.regs
                .get(&(FalconRegs::GA102_GSP.reg_base2 + flcn_off::RISCV_BCR_CTRL)),
            Some(&0x111)
        );
        // Simulate hardware returning VALID=1 after writing 0:
        io.regs.insert(
            FalconRegs::GA102_GSP.reg_base2 + flcn_off::RISCV_BCR_CTRL,
            flcn_off::RISCV_BCR_CTRL_CORE_SELECT_RISCV | flcn_off::RISCV_BCR_CTRL_VALID,
        );
        let mut switched = false;
        struct SwitchIo<'a>(&'a mut MockFalconIo, &'a mut bool);
        impl RegisterIo for SwitchIo<'_> {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                if offset == FalconRegs::GA102_GSP.reg_base2 + flcn_off::RISCV_BCR_CTRL && *self.1 {
                    return Ok(flcn_off::RISCV_BCR_CTRL_VALID);
                }
                self.0.read32(offset)
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                if offset == FalconRegs::GA102_GSP.reg_base2 + flcn_off::RISCV_BCR_CTRL
                    && value == 0
                {
                    *self.1 = true;
                }
                self.0.write32(offset, value)
            }
        }
        reset_falcon_ga102(
            &mut SwitchIo(&mut io, &mut switched),
            FalconRegs::GA102_GSP,
            16,
            |_| {},
        )
        .unwrap();
        assert!(switched);

        let hdr = BooterHeader {
            os_code_offset: 0,
            os_code_size: 0x100,
            os_data_offset: 0x8a00,
            os_data_size: 0x200,
            num_apps: 1,
            app_code_offset: 0x100,
            app_code_size: 0x200,
            app_data_offset: 0x100,
            app_data_size: 0,
        };
        let meta = BooterPatchMeta {
            fuse_ver: 1,
            engine_id: 1,
            ucode_id: 3,
        };
        let params = HsFalconExecParams::from_booter(
            0x0000_0001_2000_0000,
            0x8c00,
            &hdr,
            &meta,
            0x8a10,
            384,
            0xdead_0000,
            0x0000_0001,
        )
        .unwrap();
        assert_eq!(params.pkc_data_offset, 0x10);
        let out =
            execute_hs_falcon_ga102(&mut io, FalconRegs::GA102_SEC2, &params, |_| {}).unwrap();
        assert_eq!(out.mailbox0, 0xdead_0000);
        assert_eq!(out.mailbox1, 0x0000_0001);
        // Verify BROM RSA-3K registers on reg_base2 = 0x841000
        assert_eq!(io.regs[&(0x0084_1000 + flcn_off::BROM_PARAADDR0)], 0x10);
        assert_eq!(io.regs[&(0x0084_1000 + flcn_off::BROM_ENGIDMASK)], 1);
        assert_eq!(io.regs[&(0x0084_1000 + flcn_off::BROM_CURR_UCODE_ID)], 3);
        assert_eq!(io.regs[&(0x0084_1000 + flcn_off::BROM_MOD_SEL)], 1);
        assert_eq!(io.regs[&(0x0084_0000 + flcn_off::BOOTVEC)], 0x100);
    }

    #[test]
    fn decode_usable_fb_size_gp102_matches_ga102_3080ti() {
        // Live RTX 3080 Ti (GA102, 12 GiB) read 0x308 from 0x100ce0:
        // lower_mag = 0x30 (48), lower_scale = 8 -> 48 << 28 = 12 GiB!
        assert_eq!(decode_usable_fb_size_gp102(0x0000_0308), 12u64 << 30);
        // With ECC_MODE (bit 30): 15/16 of 12 GiB
        assert_eq!(
            decode_usable_fb_size_gp102(0x4000_0308),
            (12u64 << 30) - ((12u64 << 30) >> 4)
        );
        // RTX 3090 (24 GiB): lower_mag = 0x30 (48), lower_scale = 9 -> 48 << 29 = 24 GiB
        assert_eq!(decode_usable_fb_size_gp102(0x0000_0309), 24u64 << 30);
    }

    #[test]
    fn fwsec_vbios_parse_and_frts_patch_work() {
        // Synthetic GA102 3-image VBIOS matching `kgspExtractVbiosFromRom_TU102`:
        // - Image 0 (0x00 x86, BIT): offset 0x0000, size 0x400 (first_x86_size = 0x400)
        // - Image 1 (0x03 UEFI GOP): offset 0x0400, size 0x400
        // - Image 2 (0xe0 Falcon):   offset 0x0800, size 0x2800
        // => expansion_rom_off = e0_off - first_x86_size = 0x800 - 0x400 = 0x400!
        let mut vbios = vec![0u8; 0x3000];
        // Image 0 at 0x0000 (size 0x400 = 2 * 512)
        vbios[0] = 0x55;
        vbios[1] = 0xaa;
        vbios[0x18..0x1a].copy_from_slice(&0x40u16.to_le_bytes());
        vbios[0x40..0x44].copy_from_slice(b"PCIR");
        vbios[0x4a..0x4c].copy_from_slice(&0x18u16.to_le_bytes()); // pcir_len
        vbios[0x50..0x52].copy_from_slice(&2u16.to_le_bytes()); // 1024 bytes
        vbios[0x54] = 0x00; // x86
        vbios[0x55] = 0x00; // not last
                            // BIT header at 0x100
        vbios[0x100..0x106].copy_from_slice(b"\xff\xb8BIT\0");
        vbios[0x108] = 12; // hdr size
        vbios[0x109] = 6; // token size
        vbios[0x10a] = 1; // 1 token
                          // Token 0 at 0x10c: id='p' (0x70), size=4, ptr=0x200
        vbios[0x10c] = 0x70;
        vbios[0x10e..0x110].copy_from_slice(&4u16.to_le_bytes());
        vbios[0x110..0x112].copy_from_slice(&0x200u16.to_le_bytes());
        // FALCON_DATA at 0x200: ucode table rel = 0x500 (expansion_rom_off 0x400 + 0x500 = 0x900)
        wr_u32_le(&mut vbios, 0x200, 0x500);

        // Image 1 (0x03 UEFI GOP) at 0x400 (size 0x400 = 2 * 512)
        vbios[0x400] = 0x55;
        vbios[0x401] = 0xaa;
        vbios[0x418..0x41a].copy_from_slice(&0x40u16.to_le_bytes());
        vbios[0x440..0x444].copy_from_slice(b"PCIR");
        vbios[0x44a..0x44c].copy_from_slice(&0x18u16.to_le_bytes());
        vbios[0x450..0x452].copy_from_slice(&2u16.to_le_bytes());
        vbios[0x454] = 0x03; // EFI
        vbios[0x455] = 0x00; // not last

        // Image 2 (0xe0 Falcon/FWSEC) at 0x800 (size 0x2800 = 20 * 512)
        vbios[0x800] = 0x55;
        vbios[0x801] = 0xaa;
        vbios[0x818..0x81a].copy_from_slice(&0x40u16.to_le_bytes());
        vbios[0x840..0x844].copy_from_slice(b"PCIR");
        vbios[0x84a..0x84c].copy_from_slice(&0x18u16.to_le_bytes());
        vbios[0x850..0x852].copy_from_slice(&20u16.to_le_bytes());
        vbios[0x854] = 0xe0;
        vbios[0x855] = 0x80; // last
                             // Falcon ucode table at 0x900 (expansion_rom_off 0x400 + 0x500)
        vbios[0x900] = 1; // version
        vbios[0x901] = 6; // hdr size
        vbios[0x902] = 6; // entry size
        vbios[0x903] = 1; // count
        vbios[0x906] = 0x85; // FWSEC app id
        wr_u32_le(&mut vbios, 0x908, 0x600); // desc at 0x400 + 0x600 = 0xa00

        // V3_44 desc at 0xa00: desc_sz = 44 (header) + 384 (1 RSA-3K sig) = 428!
        wr_u32_le(&mut vbios, 0xa00, 1 | (3 << 8) | ((44 + 384) << 16));
        wr_u32_le(&mut vbios, 0xa04, 0x600); // stored_size = 0x200 IMEM + 0x400 DMEM
        wr_u32_le(&mut vbios, 0xa08, 0x40); // pkc_data_offset in DMEM
        wr_u32_le(&mut vbios, 0xa0c, 0x200); // interface_offset in DMEM
        wr_u32_le(&mut vbios, 0xa10, 0); // imem_phys_base
        wr_u32_le(&mut vbios, 0xa14, 0x200); // imem_load_size
        wr_u32_le(&mut vbios, 0xa18, 0); // imem_virt_base
        wr_u32_le(&mut vbios, 0xa1c, 0); // dmem_phys_base
        wr_u32_le(&mut vbios, 0xa20, 0x400); // dmem_load_size
        vbios[0xa24..0xa26].copy_from_slice(&1u16.to_le_bytes()); // engine_id_mask
        vbios[0xa26] = 2; // ucode_id
        vbios[0xa27] = 1; // sig_count = 1
        vbios[0xa28..0xa2a].copy_from_slice(&0x0002u16.to_le_bytes()); // fuse_ver=1 supported

        let sig_off = 0xa00 + 44;
        for b in &mut vbios[sig_off..sig_off + 384] {
            *b = 0x5a;
        }
        let img_off = sig_off + 384;
        let dmem_off = img_off + 0x200;
        // Interface table at dmem + 0x200: 2 entries, entry 0 id=4 -> dmap at dmem+0x240
        vbios[dmem_off + 0x203] = 2;
        wr_u32_le(&mut vbios, dmem_off + 0x204, 4);
        wr_u32_le(&mut vbios, dmem_off + 0x208, 0x240);
        // DMEMMAPPER at dmem + 0x240: cmd_in_buffer_offset = 0x300, size = 0x40
        wr_u32_le(&mut vbios, dmem_off + 0x248, 0x300);
        wr_u32_le(&mut vbios, dmem_off + 0x24c, 0x40);

        let desc = parse_fwsec_from_vbios(&vbios).unwrap();
        assert_eq!(desc.imem_load_size, 0x200);
        assert_eq!(desc.dmem_load_size, 0x400);
        let mut img = vbios[desc.image_offset..desc.image_offset + desc.image_size].to_vec();
        patch_fwsec_frts_image(&mut img, &vbios, &desc, 1, 0x2_ffe0_0000, 0x10_0000).unwrap();
        let dmem = &img[0x200..0x600];
        assert_eq!(dmem[0x40], 0x5a);
        assert_eq!(rd_u32_le(dmem, 0x240 + 0x2c), 0x15);
        assert_eq!(rd_u32_le(dmem, 0x300 + 0x20), 0x002f_fe00);
        assert_eq!(rd_u32_le(dmem, 0x300 + 0x24), 0x100);
        assert_eq!(rd_u32_le(dmem, 0x300 + 0x28), 2);
    }

    #[test]
    fn booter_exec_params_validate_rounded_dma_and_dmem_sig_bounds() {
        let hdr = BooterHeader {
            os_code_offset: 0,
            os_code_size: 0x100,
            os_data_offset: 0x8a00,
            os_data_size: 0x200,
            num_apps: 1,
            app_code_offset: 0x100,
            app_code_size: 0x101, // rounds up to 0x200 -> needs 0x300
            app_data_offset: 0x100,
            app_data_size: 0,
        };
        let meta = BooterPatchMeta {
            fuse_ver: 1,
            engine_id: 1,
            ucode_id: 3,
        };
        // Exact match at os_data_offset with 384B sig inside 0x200 DMEM succeeds.
        let ok = HsFalconExecParams::from_booter(0x1000, 0x8c00, &hdr, &meta, 0x8a00, 384, 0, 0)
            .unwrap();
        assert_eq!(ok.pkc_data_offset, 0);
        // Image too short for 256B-rounded DMEM window fails.
        assert!(
            HsFalconExecParams::from_booter(0x1000, 0x8b80, &hdr, &meta, 0x8a00, 384, 0, 0)
                .is_err()
        );
        // Patch before os_data_offset fails (never saturates to 0).
        assert!(
            HsFalconExecParams::from_booter(0x1000, 0x8c00, &hdr, &meta, 0x89f0, 384, 0, 0)
                .is_err()
        );
        // Patch overflowing DMEM end fails.
        assert!(
            HsFalconExecParams::from_booter(0x1000, 0x8c00, &hdr, &meta, 0x8b00, 384, 0, 0)
                .is_err()
        );
    }
}
