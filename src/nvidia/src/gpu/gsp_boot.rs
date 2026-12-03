//! GSP-RM WPR2 metadata (`GspFwWprMeta`) and LIBOS memory region boot arguments
//! (`LibosMemoryRegionInitArgument`) for Turing (TU10x), Ampere (GA10x), Ada (AD10x),
//! Hopper (GH100), and Blackwell (GB10x/GB20x).
//!
//! Layout and top-down WPR2 address math are verified directly against
//! `nv-kernel.o_binary` (580.178.04):
//! - `_nv041392rm` (`kgspInitWprMeta_TU102`: Turing / Ampere / Ada)
//! - `_nv041391rm` (`kgspInitWprMeta_GH100`: Hopper / Blackwell)

pub const GSP_FW_WPR_META_MAGIC: u64 = 0xdc3a_ae21_371a_60b3;
pub const GSP_FW_WPR_META_REVISION: u64 = 1;
pub const GSP_FW_WPR_META_VERIFIED: u64 = 0xa0a0_a0a0_a0a0_a0a0;

pub const GSP_FW_WPR_META_FLAG_BOOST_CLOCKS: u8 = 1 << 0;
pub const GSP_FW_WPR_META_FLAG_SRIOV_ENABLED: u8 = 1 << 2;
/// 620.70.06 `GSP_FW_FLAGS_MULTI_GPU_NVLE_ENABLED` (`gsp_fw_wpr_meta.h:219`).
pub const GSP_FW_WPR_META_FLAG_MULTI_GPU_NVLE: u8 = 1 << 3;

/// Default VGA workspace reservation (1 MiB) when display is absent or unmapped (`_nv041392rm`).
pub const DEFAULT_VGA_WORKSPACE_SIZE: u64 = 0x10_0000;
/// Hopper/Blackwell VGA workspace reservation (128 KiB, `_nv041391rm` `puVar1[0x18] = 0x20000`).
pub const GH100_VGA_WORKSPACE_SIZE: u64 = 0x2_0000;
/// Fixed 1 MiB WPR2 metadata / alignment guard below `gsp_fw_heap_offset` (`_nv041392rm`).
pub const WPR2_META_GUARD_SIZE: u64 = 0x10_0000;

/// 256-byte `GspFwWprMeta` handoff structure shared between CPU-RM, Booter/FSP, and GSP-RM.
///
/// Field offsets match `puVar1[0..32]` in `_nv041392rm` and `_nv041391rm`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspFwWprMeta {
    pub magic: u64,                         // +0x00
    pub revision: u64,                      // +0x08
    pub sysmem_addr_of_radix3_elf: u64,     // +0x10
    pub size_of_radix3_elf: u64,            // +0x18
    pub sysmem_addr_of_bootloader: u64,     // +0x20
    pub size_of_bootloader: u64,            // +0x28
    pub bootloader_code_offset: u64,        // +0x30
    pub bootloader_data_offset: u64,        // +0x38
    pub bootloader_manifest_offset: u64,    // +0x40
    pub sysmem_addr_of_signature: u64,      // +0x48
    pub size_of_signature: u64,             // +0x50
    pub gsp_fw_rsvd_start: u64,             // +0x58
    pub non_wpr_heap_offset: u64,           // +0x60
    pub non_wpr_heap_size: u64,             // +0x68
    pub gsp_fw_wpr_start: u64,              // +0x70
    pub gsp_fw_heap_offset: u64,            // +0x78
    pub gsp_fw_heap_size: u64,              // +0x80
    pub gsp_fw_offset: u64,                 // +0x88
    pub boot_bin_offset: u64,               // +0x90
    pub frts_offset: u64,                   // +0x98
    pub frts_size: u64,                     // +0xa0
    pub gsp_fw_wpr_end: u64,                // +0xa8
    pub fb_size: u64,                       // +0xb0
    pub vga_workspace_offset: u64,          // +0xb8
    pub vga_workspace_size: u64,            // +0xc0
    pub boot_count: u64,                    // +0xc8
    pub partition_rpc_padding: [u32; 4],    // +0xd0
    pub sysmem_addr_of_crash_report: u64,   // +0xe0
    pub size_of_crash_report: u32,          // +0xe8
    pub ls_ucode_version: u32,              // +0xec
    pub gsp_fw_heap_vf_partition_count: u8, // +0xf0
    pub flags: u8,                          // +0xf1
    pub padding: [u8; 2],                   // +0xf2
    pub pmu_reserved_size: u32,             // +0xf4
    pub verified: u64,                      // +0xf8
}

const _: () = assert!(core::mem::size_of::<GspFwWprMeta>() == 256);

impl GspFwWprMeta {
    pub const fn zeroed() -> Self {
        Self {
            magic: 0,
            revision: 0,
            sysmem_addr_of_radix3_elf: 0,
            size_of_radix3_elf: 0,
            sysmem_addr_of_bootloader: 0,
            size_of_bootloader: 0,
            bootloader_code_offset: 0,
            bootloader_data_offset: 0,
            bootloader_manifest_offset: 0,
            sysmem_addr_of_signature: 0,
            size_of_signature: 0,
            gsp_fw_rsvd_start: 0,
            non_wpr_heap_offset: 0,
            non_wpr_heap_size: 0,
            gsp_fw_wpr_start: 0,
            gsp_fw_heap_offset: 0,
            gsp_fw_heap_size: 0,
            gsp_fw_offset: 0,
            boot_bin_offset: 0,
            frts_offset: 0,
            frts_size: 0,
            gsp_fw_wpr_end: 0,
            fb_size: 0,
            vga_workspace_offset: 0,
            vga_workspace_size: 0,
            boot_count: 0,
            partition_rpc_padding: [0; 4],
            sysmem_addr_of_crash_report: 0,
            size_of_crash_report: 0,
            ls_ucode_version: 0,
            gsp_fw_heap_vf_partition_count: 0,
            flags: 0,
            padding: [0; 2],
            pmu_reserved_size: 0,
            verified: 0,
        }
    }

    pub const fn is_verified(&self) -> bool {
        self.magic == GSP_FW_WPR_META_MAGIC
            && self.revision == GSP_FW_WPR_META_REVISION
            && self.verified == GSP_FW_WPR_META_VERIFIED
    }

    /// Reads 620.70.06 `pagingConfig` (`+0xf2..+0xf4`, `NV_REG_STR_RM_GSP_PAGING_CONFIG`).
    pub const fn paging_config(&self) -> u16 {
        u16::from_le_bytes(self.padding)
    }

    /// Sets 620.70.06 `pagingConfig` (`+0xf2..+0xf4`, `NV_REG_STR_RM_GSP_PAGING_CONFIG`).
    pub fn set_paging_config(&mut self, cfg: u16) {
        self.padding = cfg.to_le_bytes();
    }

    /// Serializes this 256-byte `GspFwWprMeta` in little-endian wire layout into `out`.
    pub fn write_le_bytes(&self, out: &mut [u8]) -> Option<usize> {
        if out.len() < 256 {
            return None;
        }
        let put64 = |buf: &mut [u8], off: usize, v: u64| {
            buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
        };
        let put32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        put64(out, 0x00, self.magic);
        put64(out, 0x08, self.revision);
        put64(out, 0x10, self.sysmem_addr_of_radix3_elf);
        put64(out, 0x18, self.size_of_radix3_elf);
        put64(out, 0x20, self.sysmem_addr_of_bootloader);
        put64(out, 0x28, self.size_of_bootloader);
        put64(out, 0x30, self.bootloader_code_offset);
        put64(out, 0x38, self.bootloader_data_offset);
        put64(out, 0x40, self.bootloader_manifest_offset);
        put64(out, 0x48, self.sysmem_addr_of_signature);
        put64(out, 0x50, self.size_of_signature);
        put64(out, 0x58, self.gsp_fw_rsvd_start);
        put64(out, 0x60, self.non_wpr_heap_offset);
        put64(out, 0x68, self.non_wpr_heap_size);
        put64(out, 0x70, self.gsp_fw_wpr_start);
        put64(out, 0x78, self.gsp_fw_heap_offset);
        put64(out, 0x80, self.gsp_fw_heap_size);
        put64(out, 0x88, self.gsp_fw_offset);
        put64(out, 0x90, self.boot_bin_offset);
        put64(out, 0x98, self.frts_offset);
        put64(out, 0xa0, self.frts_size);
        put64(out, 0xa8, self.gsp_fw_wpr_end);
        put64(out, 0xb0, self.fb_size);
        put64(out, 0xb8, self.vga_workspace_offset);
        put64(out, 0xc0, self.vga_workspace_size);
        put64(out, 0xc8, self.boot_count);
        put32(out, 0xd0, self.partition_rpc_padding[0]);
        put32(out, 0xd4, self.partition_rpc_padding[1]);
        put32(out, 0xd8, self.partition_rpc_padding[2]);
        put32(out, 0xdc, self.partition_rpc_padding[3]);
        put64(out, 0xe0, self.sysmem_addr_of_crash_report);
        put32(out, 0xe8, self.size_of_crash_report);
        put32(out, 0xec, self.ls_ucode_version);
        out[0xf0] = self.gsp_fw_heap_vf_partition_count;
        out[0xf1] = self.flags;
        out[0xf2] = self.padding[0];
        out[0xf3] = self.padding[1];
        put32(out, 0xf4, self.pmu_reserved_size);
        put64(out, 0xf8, self.verified);
        Some(256)
    }
}

/// Inputs for computing Turing/Ampere/Ada WPR2 metadata (`_nv041392rm`).
#[derive(Clone, Copy, Debug)]
pub struct Tu102WprInputs {
    pub fb_size: u64,
    /// Optional VBIOS-reported VGA workspace base (if `None`, defaults to `fb_size - 1 MiB`).
    pub vga_workspace_offset: Option<u64>,
    /// Optional FB region cap below VGA workspace (from `MemoryManager + 0x328`).
    pub fb_cap_offset: Option<u64>,
    /// Reserved size above `gsp_fw_wpr_end` (`_nv041361rm`).
    pub top_reserved_size: u64,
    pub frts_size: u64,
    pub sysmem_addr_of_radix3_elf: u64,
    pub size_of_radix3_elf: u64,
    pub sysmem_addr_of_bootloader: u64,
    pub size_of_bootloader: u64,
    pub bootloader_code_offset: u64,
    pub bootloader_data_offset: u64,
    pub bootloader_manifest_offset: u64,
    pub sysmem_addr_of_signature: u64,
    pub size_of_signature: u64,
    pub non_wpr_heap_size: u64,
    pub gsp_fw_heap_size: u64,
    pub sysmem_addr_of_crash_report: u64,
    pub size_of_crash_report: u32,
    pub vgpu_host: bool,
    pub boost_clocks: bool,
}

/// Exact Turing/Ampere/Ada top-down WPR2 layout calculation matching `_nv041392rm`.
pub fn init_wpr_meta_tu102(inp: &Tu102WprInputs) -> Option<GspFwWprMeta> {
    let mut m = GspFwWprMeta::zeroed();
    m.fb_size = inp.fb_size;

    let (vga_off, vga_sz) = match inp.vga_workspace_offset {
        Some(off) if off >= inp.fb_size.saturating_sub(DEFAULT_VGA_WORKSPACE_SIZE) => {
            (off, inp.fb_size.saturating_sub(off))
        }
        Some(_) => (
            inp.fb_size.checked_sub(GH100_VGA_WORKSPACE_SIZE)?,
            GH100_VGA_WORKSPACE_SIZE,
        ),
        None => (
            inp.fb_size.checked_sub(DEFAULT_VGA_WORKSPACE_SIZE)?,
            DEFAULT_VGA_WORKSPACE_SIZE,
        ),
    };
    m.vga_workspace_offset = vga_off;
    m.vga_workspace_size = vga_sz;

    let mut top = vga_off;
    if let Some(cap) = inp.fb_cap_offset {
        if cap < top {
            top = cap;
        }
    }

    // `_nv041392rm` exact downward alignment sequence:
    //   gspFwWprEnd    = (top - top_reserved_size) & !0x1_ffff       (128 KiB)
    //   frtsOffset     = gspFwWprEnd - frtsSize
    //   bootBinOffset  = (frtsOffset - sizeOfBootloader) & !0xfff    (4 KiB)
    //   gspFwOffset    = (bootBinOffset - sizeOfRadix3Elf) & !0xffff (64 KiB)
    //   nonWprHeapSize = (nonWprHeapSize + 0xf_ffff) & !0xf_ffff     (1 MiB up)
    //   gspFwHeapOffset= (gspFwOffset - gspFwHeapSize) & !0xf_ffff   (1 MiB)
    //   gspFwHeapSize  = (gspFwOffset - gspFwHeapOffset) & !0xf_ffff (1 MiB)
    //   gspFwWprStart  = gspFwHeapOffset - 0x10_0000
    //   nonWprHeapOff  = gspFwWprStart - nonWprHeapSize
    //   gspFwRsvdStart = nonWprHeapOff
    m.gsp_fw_wpr_end = top.checked_sub(inp.top_reserved_size)? & !0x1_ffff;
    m.frts_size = inp.frts_size;
    m.frts_offset = m.gsp_fw_wpr_end.checked_sub(inp.frts_size)?;

    m.size_of_bootloader = inp.size_of_bootloader;
    m.boot_bin_offset = m.frts_offset.checked_sub(inp.size_of_bootloader)? & !0xfff;

    m.size_of_radix3_elf = inp.size_of_radix3_elf;
    m.gsp_fw_offset = m.boot_bin_offset.checked_sub(inp.size_of_radix3_elf)? & !0xffff;

    let non_wpr_sz = inp.non_wpr_heap_size.checked_add(0xf_ffff)? & !0xf_ffff;
    m.non_wpr_heap_size = non_wpr_sz;

    m.gsp_fw_heap_offset = m.gsp_fw_offset.checked_sub(inp.gsp_fw_heap_size)? & !0xf_ffff;
    m.gsp_fw_heap_size = m.gsp_fw_offset.checked_sub(m.gsp_fw_heap_offset)? & !0xf_ffff;

    m.gsp_fw_wpr_start = m.gsp_fw_heap_offset.checked_sub(WPR2_META_GUARD_SIZE)?;
    m.non_wpr_heap_offset = m.gsp_fw_wpr_start.checked_sub(non_wpr_sz)?;
    m.gsp_fw_rsvd_start = m.non_wpr_heap_offset;

    m.sysmem_addr_of_radix3_elf = inp.sysmem_addr_of_radix3_elf;
    m.sysmem_addr_of_bootloader = inp.sysmem_addr_of_bootloader;
    m.bootloader_code_offset = inp.bootloader_code_offset;
    m.bootloader_data_offset = inp.bootloader_data_offset;
    m.bootloader_manifest_offset = inp.bootloader_manifest_offset;
    m.sysmem_addr_of_signature = inp.sysmem_addr_of_signature;
    m.size_of_signature = inp.size_of_signature;
    m.sysmem_addr_of_crash_report = inp.sysmem_addr_of_crash_report;
    m.size_of_crash_report = inp.size_of_crash_report;
    m.gsp_fw_heap_vf_partition_count = if inp.vgpu_host { 0x20 } else { 0 };
    if inp.boost_clocks {
        m.flags |= GSP_FW_WPR_META_FLAG_BOOST_CLOCKS;
    }

    m.revision = GSP_FW_WPR_META_REVISION;
    m.magic = GSP_FW_WPR_META_MAGIC;
    Some(m)
}

/// `GSP_FW_HEAP_PARAM_BASE_RM_SIZE_TU10X` (`gsp_fw_heap.h`): `fwHeapParamBaseSize`, Turing..Ada.
pub const GSP_FW_HEAP_PARAM_BASE_RM_SIZE_TU10X: u32 = 8 << 20;
/// `GSP_FW_HEAP_SIZE_OVERRIDE_LIBOS2_MIN_MB` / `_MAX_MB` (`kgspGetMin/MaxWprHeapSizeMB`, TU10x/GA100).
pub const GSP_FW_HEAP_SIZE_LIBOS2_MIN_MB: u32 = 64;
pub const GSP_FW_HEAP_SIZE_LIBOS2_MAX_MB: u32 = 256;
/// `kgspGetNonWprHeapSize` for Turing..Ada (HAL `_ed6b8b`).
pub const GSP_NON_WPR_HEAP_SIZE_TU10X: u64 = 0x10_0000;

/// `kgspGetFwHeapSize(pGpu, pKernelGsp, ...)` on bare-metal GA100 with no registry override:
/// `_kgspCalculateFwHeapSize` with the libos2 OS carve-out (0), the 8 MiB Turing..Ada base,
/// 96 KiB per GiB of FB rounded up to 1 MiB, and the 96 MiB client allocation, clamped to
/// the 64 MiB minimum. GA100 pre-scrubs all of FB (`kgspGetPrescrubbedTopFbSize` is
/// `NV_U64_MAX`), so no scrubbed-region cap applies.
/// Minimum WPR heap size (160 MiB) on GA100 with >= 4 GiB FB so GSP-RM has headroom to
/// allocate physical GR context buffers when `RMSetClientRMAllocatedCtxBuffer = 0`.
pub const GSP_FW_HEAP_SIZE_GA100_CTX_MIN: u64 = 160 << 20;

pub const fn fw_heap_size_ga100_stock(fb_size: u64) -> u64 {
    calculate_wpr_heap_size(
        fb_size,
        0,
        GSP_FW_HEAP_SIZE_LIBOS2_MIN_MB,
        GSP_FW_HEAP_SIZE_LIBOS2_MAX_MB,
        u32::MAX,
        GSP_FW_HEAP_PARAM_BASE_RM_SIZE_TU10X,
        0,
    )
}

pub const fn fw_heap_size_ga100(fb_size: u64) -> u64 {
    let base = fw_heap_size_ga100_stock(fb_size);
    if fb_size >= (4u64 << 30) && base < GSP_FW_HEAP_SIZE_GA100_CTX_MIN {
        GSP_FW_HEAP_SIZE_GA100_CTX_MIN
    } else {
        base
    }
}

/// What `kgspPopulateWprMeta_TU102` needs from the GPU and the host on GA100.
#[derive(Clone, Copy, Debug)]
pub struct Ga100WprInputs {
    /// `kmemsysGetUsableFbSize` (valid once GFW boot has completed).
    pub fb_size: u64,
    /// Lower bound of the VBIOS MMU-locked region when `memmgrReadMmuLock_GA100` says it is
    /// valid.
    pub mmu_lock_lo: Option<u64>,
    pub sysmem_addr_of_radix3_elf: u64,
    /// `.fwimage` size.
    pub size_of_radix3_elf: u64,
    pub sysmem_addr_of_bootloader: u64,
    /// `gspRmBootUcodeSize` (unaligned image size).
    pub size_of_bootloader: u64,
    /// `RM_RISCV_UCODE_DESC.monitorCodeOffset` / `monitorDataOffset` / `manifestOffset`.
    pub bootloader_code_offset: u64,
    pub bootloader_data_offset: u64,
    pub bootloader_manifest_offset: u64,
    pub sysmem_addr_of_signature: u64,
    /// `memdescGetSize(pSignatureMemdesc)`: the signature section size rounded up to 256.
    pub size_of_signature: u64,
}

/// `kgspPopulateWprMeta_TU102` (580.178.04 `kernel_gsp_tu102.c`) as GA100 runs it on bare
/// metal for a first boot attempt:
/// - displayless, so the VGA workspace is the top `DRF_SIZE(NV_PRAMIN)` = 1 MiB of FB;
/// - `kgspGetWprEndMargin` is 0 (no recovery margin on the first attempt);
/// - `kgspGetFrtsSize` is 0 (HAL `_4a4dee`: GA100 has no FRTS region);
/// - no CrashCat queue in sysmem (`kgspConfigureFalcon_TU102` sets no `allocQueueSize`);
/// - `bBootGspRmWithBoostClocks` is set, so `GSP_FW_FLAGS_CLOCK_BOOST`;
/// - no vGPU, so `gspFwHeapVfPartitionCount` is 0.
pub fn init_wpr_meta_ga100(inp: &Ga100WprInputs) -> Option<GspFwWprMeta> {
    init_wpr_meta_tu102(&Tu102WprInputs {
        fb_size: inp.fb_size,
        vga_workspace_offset: None,
        fb_cap_offset: inp.mmu_lock_lo,
        top_reserved_size: 0,
        frts_size: 0,
        sysmem_addr_of_radix3_elf: inp.sysmem_addr_of_radix3_elf,
        size_of_radix3_elf: inp.size_of_radix3_elf,
        sysmem_addr_of_bootloader: inp.sysmem_addr_of_bootloader,
        size_of_bootloader: inp.size_of_bootloader,
        bootloader_code_offset: inp.bootloader_code_offset,
        bootloader_data_offset: inp.bootloader_data_offset,
        bootloader_manifest_offset: inp.bootloader_manifest_offset,
        sysmem_addr_of_signature: inp.sysmem_addr_of_signature,
        size_of_signature: inp.size_of_signature,
        non_wpr_heap_size: GSP_NON_WPR_HEAP_SIZE_TU10X,
        gsp_fw_heap_size: fw_heap_size_ga100(inp.fb_size),
        sysmem_addr_of_crash_report: 0,
        size_of_crash_report: 0,
        vgpu_host: false,
        boost_clocks: true,
    })
}

/// Inputs for Hopper/Blackwell FSP-booted WPR2 metadata (`_nv041391rm`).
#[derive(Clone, Copy, Debug)]
pub struct Gh100WprInputs {
    pub pmu_reserved_size: u32,
    pub sysmem_addr_of_radix3_elf: u64,
    pub size_of_radix3_elf: u64,
    pub sysmem_addr_of_bootloader: u64,
    pub size_of_bootloader: u64,
    pub bootloader_code_offset: u64,
    pub bootloader_data_offset: u64,
    pub bootloader_manifest_offset: u64,
    pub sysmem_addr_of_signature: u64,
    pub size_of_signature: u64,
    pub non_wpr_heap_size: u64,
    pub gsp_fw_heap_size: u64,
    pub frts_size: u64,
    pub vf_partition_count: u8,
    pub sysmem_addr_of_crash_report: u64,
    pub size_of_crash_report: u32,
    pub sriov_enabled: bool,
}

/// Exact Hopper/Blackwell WPR2 metadata initializer matching `_nv041391rm`.
/// Zeroes every field of `m` in place without allowing LLVM to synthesize a `memset` GOT call.
#[inline(never)]
pub fn clear_wpr_meta_in_place(m: &mut GspFwWprMeta) {
    let z64 = core::hint::black_box(0u64);
    let z32 = core::hint::black_box(0u32);
    let z8 = core::hint::black_box(0u8);
    m.magic = z64;
    m.revision = z64;
    m.sysmem_addr_of_radix3_elf = z64;
    m.size_of_radix3_elf = z64;
    m.sysmem_addr_of_bootloader = z64;
    m.size_of_bootloader = z64;
    m.bootloader_code_offset = z64;
    m.bootloader_data_offset = z64;
    m.bootloader_manifest_offset = z64;
    m.sysmem_addr_of_signature = z64;
    m.size_of_signature = z64;
    m.gsp_fw_rsvd_start = z64;
    m.non_wpr_heap_offset = z64;
    m.non_wpr_heap_size = z64;
    m.gsp_fw_wpr_start = z64;
    m.gsp_fw_heap_offset = z64;
    m.gsp_fw_heap_size = z64;
    m.gsp_fw_offset = z64;
    m.boot_bin_offset = z64;
    m.frts_offset = z64;
    m.frts_size = z64;
    m.gsp_fw_wpr_end = z64;
    m.fb_size = z64;
    m.vga_workspace_offset = z64;
    m.vga_workspace_size = z64;
    m.boot_count = z64;
    m.partition_rpc_padding[0] = z32;
    m.partition_rpc_padding[1] = z32;
    m.partition_rpc_padding[2] = z32;
    m.partition_rpc_padding[3] = z32;
    m.sysmem_addr_of_crash_report = z64;
    m.size_of_crash_report = z32;
    m.ls_ucode_version = z32;
    m.gsp_fw_heap_vf_partition_count = z8;
    m.flags = z8;
    m.padding[0] = z8;
    m.padding[1] = z8;
    m.pmu_reserved_size = z32;
    m.verified = z64;
}

/// In-place `init_wpr_meta_gh100` avoiding large by-value return copies / `memset` GOT calls.
#[inline(never)]
pub fn init_wpr_meta_gh100_into(m: &mut GspFwWprMeta, inp: &Gh100WprInputs) {
    clear_wpr_meta_in_place(m);
    m.vga_workspace_size = GH100_VGA_WORKSPACE_SIZE;
    m.pmu_reserved_size = inp.pmu_reserved_size;
    m.size_of_bootloader = inp.size_of_bootloader;
    m.sysmem_addr_of_bootloader = inp.sysmem_addr_of_bootloader;
    m.size_of_radix3_elf = inp.size_of_radix3_elf;
    m.sysmem_addr_of_radix3_elf = inp.sysmem_addr_of_radix3_elf;
    m.bootloader_code_offset = inp.bootloader_code_offset;
    m.bootloader_data_offset = inp.bootloader_data_offset;
    m.bootloader_manifest_offset = inp.bootloader_manifest_offset;
    m.sysmem_addr_of_signature = inp.sysmem_addr_of_signature;
    m.size_of_signature = inp.size_of_signature;
    m.non_wpr_heap_size = inp.non_wpr_heap_size;
    m.gsp_fw_heap_size = inp.gsp_fw_heap_size;
    m.frts_size = inp.frts_size;
    m.gsp_fw_heap_vf_partition_count = inp.vf_partition_count;
    m.sysmem_addr_of_crash_report = inp.sysmem_addr_of_crash_report;
    m.size_of_crash_report = inp.size_of_crash_report;
    m.revision = GSP_FW_WPR_META_REVISION;
    m.magic = GSP_FW_WPR_META_MAGIC;
    if inp.sriov_enabled {
        m.flags |= GSP_FW_WPR_META_FLAG_SRIOV_ENABLED;
    }
}

pub fn init_wpr_meta_gh100(inp: &Gh100WprInputs) -> GspFwWprMeta {
    let mut m = GspFwWprMeta::zeroed();
    m.vga_workspace_size = GH100_VGA_WORKSPACE_SIZE;
    m.pmu_reserved_size = inp.pmu_reserved_size;
    m.size_of_bootloader = inp.size_of_bootloader;
    m.sysmem_addr_of_bootloader = inp.sysmem_addr_of_bootloader;
    m.size_of_radix3_elf = inp.size_of_radix3_elf;
    m.sysmem_addr_of_radix3_elf = inp.sysmem_addr_of_radix3_elf;
    m.bootloader_code_offset = inp.bootloader_code_offset;
    m.bootloader_data_offset = inp.bootloader_data_offset;
    m.bootloader_manifest_offset = inp.bootloader_manifest_offset;
    m.sysmem_addr_of_signature = inp.sysmem_addr_of_signature;
    m.size_of_signature = inp.size_of_signature;
    m.non_wpr_heap_size = inp.non_wpr_heap_size;
    m.gsp_fw_heap_size = inp.gsp_fw_heap_size;
    m.frts_size = inp.frts_size;
    m.gsp_fw_heap_vf_partition_count = inp.vf_partition_count;
    m.sysmem_addr_of_crash_report = inp.sysmem_addr_of_crash_report;
    m.size_of_crash_report = inp.size_of_crash_report;
    m.revision = GSP_FW_WPR_META_REVISION;
    m.magic = GSP_FW_WPR_META_MAGIC;
    if inp.sriov_enabled {
        m.flags |= GSP_FW_WPR_META_FLAG_SRIOV_ENABLED;
    }
    m
}

/// Exact Blackwell SoC (`GB10B` / `GB20B`) WPR2 metadata initializer matching `_nv041390rm`.
///
/// Calls `init_wpr_meta_gh100` (`_nv041391rm`) and then zeroes `vga_workspace_size` (`+0xc0`),
/// `pmu_reserved_size` (`+0xf4`), and `non_wpr_heap_size` (`+0x68`).
pub fn init_wpr_meta_gb10b(inp: &Gh100WprInputs) -> GspFwWprMeta {
    let mut m = init_wpr_meta_gh100(inp);
    m.vga_workspace_size = 0;
    m.pmu_reserved_size = 0;
    m.non_wpr_heap_size = 0;
    m
}

/// `kgspGetNonWprHeapSize_ad951d` on GB202 (2,293,760 B = 0x23_0000).
pub const GSP_NON_WPR_HEAP_SIZE_GB202: u64 = 0x23_0000;
/// `kgspGetFrtsSize_GH100` on GB202 (1 MiB).
pub const GSP_FRTS_SIZE_GB202: u64 = 0x10_0000;
/// `kpmuGetReservedMemorySize` on GB202 (`kpmuGetIsSelfInit == NV_TRUE`:
/// `ALIGN_UP(0x90_0000 + 0x100_0000 + 0x1000, 128 KiB) = 0x192_0000`).
pub const GSP_PMU_RESERVED_SIZE_GB202: u32 = 0x192_0000;
/// `GSP_FW_HEAP_PARAM_OS_SIZE_LIBOS3_BAREMETAL` (22 MiB).
pub const GSP_FW_HEAP_OS_CARVEOUT_LIBOS3: u32 = 22 << 20;
/// `GSP_FW_HEAP_PARAM_BASE_RM_SIZE_GH100` (14 MiB).
pub const GSP_FW_HEAP_BASE_GH100: u32 = 14 << 20;
/// `GSP_FW_HEAP_SIZE_OVERRIDE_LIBOS3_BAREMETAL_MIN_MB` / `_MAX_MB`.
pub const GSP_FW_HEAP_SIZE_LIBOS3_MIN_MB: u32 = 88;
pub const GSP_FW_HEAP_SIZE_LIBOS3_MAX_MB: u32 = 280;
/// `kbifGetPciConfigSpacePriMirror_GH100` (`NV_EP_PCFGM` base and size).
pub const GSP_PCI_CONFIG_MIRROR_BASE_GH100: u32 = 0x0009_2000;
pub const GSP_PCI_CONFIG_MIRROR_SIZE_GH100: u32 = 0x0000_1000;

/// Exact bare-metal GB202 LIBOS 3 `kgspCalculateWprHeapSize`:
/// 22 MiB OS carveout + 14 MiB GH100+ base + 96 MiB client alloc +
/// `align_up(96 KiB * ceil_gb, 1 MiB)`, clamped to `[88 MiB, 280 MiB]`.
pub const fn fw_heap_size_gb202(fb_size: u64) -> u64 {
    calculate_wpr_heap_size(
        fb_size,
        0,
        GSP_FW_HEAP_SIZE_LIBOS3_MIN_MB,
        GSP_FW_HEAP_SIZE_LIBOS3_MAX_MB,
        GSP_FW_HEAP_SIZE_LIBOS3_MAX_MB,
        GSP_FW_HEAP_OS_CARVEOUT_LIBOS3 + GSP_FW_HEAP_BASE_GH100,
        0,
    )
}

/// Inputs for bare-metal GB202 FSP-booted `GspFwWprMeta` (`kgspPopulateWprMeta_GH100`).
#[derive(Clone, Copy, Debug)]
pub struct Gb202WprInputs {
    pub fb_size: u64,
    pub sysmem_addr_of_radix3_elf: u64,
    pub size_of_radix3_elf: u64,
    pub sysmem_addr_of_bootloader: u64,
    pub size_of_bootloader: u64,
    pub bootloader_code_offset: u64,
    pub bootloader_data_offset: u64,
    pub bootloader_manifest_offset: u64,
    pub sysmem_addr_of_signature: u64,
    pub size_of_signature: u64,
    pub sysmem_addr_of_crash_report: u64,
    pub size_of_crash_report: u32,
}

/// Populates bare-metal GB202 sizes-only `GspFwWprMeta` (`flags = 0`, no boost flag).
/// In-place `init_wpr_meta_gb202` avoiding large stack copies / `memset` GOT calls.
#[inline(never)]
pub fn init_wpr_meta_gb202_into(m: &mut GspFwWprMeta, inp: &Gb202WprInputs) {
    init_wpr_meta_gh100_into(
        m,
        &Gh100WprInputs {
            pmu_reserved_size: GSP_PMU_RESERVED_SIZE_GB202,
            sysmem_addr_of_radix3_elf: inp.sysmem_addr_of_radix3_elf,
            size_of_radix3_elf: inp.size_of_radix3_elf,
            sysmem_addr_of_bootloader: inp.sysmem_addr_of_bootloader,
            size_of_bootloader: inp.size_of_bootloader,
            bootloader_code_offset: inp.bootloader_code_offset,
            bootloader_data_offset: inp.bootloader_data_offset,
            bootloader_manifest_offset: inp.bootloader_manifest_offset,
            sysmem_addr_of_signature: inp.sysmem_addr_of_signature,
            size_of_signature: inp.size_of_signature,
            non_wpr_heap_size: GSP_NON_WPR_HEAP_SIZE_GB202,
            gsp_fw_heap_size: fw_heap_size_gb202(inp.fb_size),
            frts_size: GSP_FRTS_SIZE_GB202,
            vf_partition_count: 0,
            sysmem_addr_of_crash_report: inp.sysmem_addr_of_crash_report,
            size_of_crash_report: inp.size_of_crash_report,
            sriov_enabled: false,
        },
    );
}

pub fn init_wpr_meta_gb202(inp: &Gb202WprInputs) -> GspFwWprMeta {
    init_wpr_meta_gh100(&Gh100WprInputs {
        pmu_reserved_size: GSP_PMU_RESERVED_SIZE_GB202,
        sysmem_addr_of_radix3_elf: inp.sysmem_addr_of_radix3_elf,
        size_of_radix3_elf: inp.size_of_radix3_elf,
        sysmem_addr_of_bootloader: inp.sysmem_addr_of_bootloader,
        size_of_bootloader: inp.size_of_bootloader,
        bootloader_code_offset: inp.bootloader_code_offset,
        bootloader_data_offset: inp.bootloader_data_offset,
        bootloader_manifest_offset: inp.bootloader_manifest_offset,
        sysmem_addr_of_signature: inp.sysmem_addr_of_signature,
        size_of_signature: inp.size_of_signature,
        non_wpr_heap_size: GSP_NON_WPR_HEAP_SIZE_GB202,
        gsp_fw_heap_size: fw_heap_size_gb202(inp.fb_size),
        frts_size: GSP_FRTS_SIZE_GB202,
        vf_partition_count: 0,
        sysmem_addr_of_crash_report: inp.sysmem_addr_of_crash_report,
        size_of_crash_report: inp.size_of_crash_report,
        sriov_enabled: false,
    })
}

/// Exact GSP-RM WPR heap size calculation matching `_nv041332rm` (`kgspCalculateWprHeapSize`).
///
/// When `override_mb != 0`, clamps `override_mb` into `[min_mb, min(max_mb, cap_mb)]` and returns
/// bytes (`<< 20`). Otherwise computes:
/// `fb_scale = (((fb_size + 0x3fff_ffff) >> 30) * 0x18000 + 0xf_ffff) & !0xf_ffff`,
/// adds `0x600_0000 + extra_bytes + vgpu_extra_bytes`, and clamps to `[min_mb << 20, cap_mb << 20]`.
pub const fn calculate_wpr_heap_size(
    fb_size: u64,
    override_mb: u32,
    min_mb: u32,
    max_mb: u32,
    cap_mb: u32,
    extra_bytes: u32,
    vgpu_extra_bytes: u32,
) -> u64 {
    if override_mb != 0 {
        let upper = if (max_mb as u64) < (cap_mb as u64) {
            max_mb
        } else {
            cap_mb
        };
        let clamped = if override_mb > upper {
            upper
        } else if override_mb < min_mb {
            min_mb
        } else {
            override_mb
        };
        return (clamped as u64) << 20;
    }
    let gb_ceil = (fb_size.wrapping_add(0x3fff_ffff) >> 30) as u32;
    let fb_scale = (gb_ceil.wrapping_mul(0x1_8000).wrapping_add(0xf_ffff)) & 0xfff0_0000;
    let raw = (fb_scale
        .wrapping_add(0x0600_0000)
        .wrapping_add(extra_bytes)
        .wrapping_add(vgpu_extra_bytes)) as u64;
    let min_bytes = (min_mb as u64) << 20;
    let mut size = if raw <= min_bytes { min_bytes } else { raw };
    let cap_bytes = (cap_mb as u64) * 0x10_0000;
    if cap_bytes <= size {
        size = cap_bytes;
    }
    size
}

/// Exact GSP-RM WPR2 carveout size calculation matching `_nv041361rm` (`kgspGetCarveoutSize`).
///
/// Returns `(carveout_bytes, carveout_flag_set)` where `carveout_flag_set` corresponds to bit 1
/// (`0x02`) of `GspFwWprMeta.flags` (`+0xf1`).
pub const fn calculate_wpr_carveout_size(
    cfg_word: u32,
    multiplier: u32,
    wpr_component_sum: u64,
) -> (u64, bool) {
    let override_mb = (cfg_word & 0x7fff_ffff) as u64;
    let forced = (cfg_word as i32) < 0;
    if override_mb != 0 {
        if !forced && multiplier == 0 {
            return (0, false);
        }
        return (override_mb << 20, true);
    }
    if multiplier == 0 && !forced {
        return (0, false);
    }
    let total = if multiplier != 0 {
        wpr_component_sum.wrapping_mul(multiplier as u64)
    } else {
        wpr_component_sum
    };
    (total, true)
}

/// 3-level Radix3 page-table geometry matching `_nv041234rm` (`kgspCreateRadix3` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspRadix3Layout {
    pub num_pages: u64,
    pub lvl0_pages: u64,
    pub lvl1_pages: u64,
    pub lvl2_pages: u64,
    pub pt_bytes: u64,
}

impl GspRadix3Layout {
    /// Computes the exact 3-level Radix3 page-table counts and byte size from `_nv041234rm`.
    /// Returns `None` if `size_bytes == 0` or `lvl0_pages != 1` (`NV_ERR_INVALID_LIMIT = 0x5b`).
    pub const fn compute(size_bytes: u64) -> Option<Self> {
        if size_bytes == 0 {
            return None;
        }
        let num_pages = match size_bytes.checked_add(0xfff) {
            Some(n) => n >> 12,
            None => return None,
        };
        let last = num_pages - 1;
        let lvl0_pages = (last >> 27) + 1;
        if lvl0_pages != 1 {
            return None;
        }
        let lvl1_pages = (last >> 18) + 1;
        let lvl2_pages = (last >> 9) + 1;
        let pt_bytes = (lvl0_pages + lvl1_pages + lvl2_pages) * 0x1000;
        Some(Self {
            num_pages,
            lvl0_pages,
            lvl1_pages,
            lvl2_pages,
            pt_bytes,
        })
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibosMemoryRegionKind {
    None = 0,
    Contiguous = 1,
    Radix3 = 2,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibosMemoryRegionLoc {
    None = 0,
    Sysmem = 1,
    Fb = 2,
}

/// 32-byte `LibosMemoryRegionInitArgument` passed to GSP LIBOS at boot.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosMemoryRegionInitArgument {
    pub id8: u64,
    pub pa: u64,
    pub size: u64,
    pub kind: u8,
    pub loc: u8,
    pub reserved: [u8; 6],
}

const _: () = assert!(core::mem::size_of::<LibosMemoryRegionInitArgument>() == 32);

/// Encodes a NUL-terminated ASCII tag (up to 8 bytes) into `LibosMemoryRegionInitArgument::id8`
/// matching `_nv016049rm` / `_nv016050rm` (shifts in non-NUL bytes big-endian and stops at NUL).
pub const fn encode_libos_id8(tag: &[u8]) -> u64 {
    let mut id8 = 0u64;
    let mut i = 0usize;
    let limit = if tag.len() < 8 { tag.len() } else { 8 };
    while i < limit {
        let b = tag[i];
        if b == 0 {
            break;
        }
        id8 = (id8 << 8) | (b as u64);
        i += 1;
    }
    id8
}

impl LibosMemoryRegionInitArgument {
    pub const fn new(
        tag: [u8; 8],
        pa: u64,
        size: u64,
        kind: LibosMemoryRegionKind,
        loc: LibosMemoryRegionLoc,
    ) -> Self {
        Self {
            id8: encode_libos_id8(&tag),
            pa,
            size,
            kind: kind as u8,
            loc: loc as u8,
            reserved: [0; 6],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tu102_wpr_layout_matches_nv041392rm_alignments() {
        let fb = 16u64 * 1024 * 1024 * 1024; // 16 GiB
        let inp = Tu102WprInputs {
            fb_size: fb,
            vga_workspace_offset: None,
            fb_cap_offset: None,
            top_reserved_size: 0,
            frts_size: 0x10_0000,
            sysmem_addr_of_radix3_elf: 0x1_0000_0000,
            size_of_radix3_elf: 0x260_1234,
            sysmem_addr_of_bootloader: 0x2_0000_0000,
            size_of_bootloader: 0x1_8800,
            bootloader_code_offset: 0x100,
            bootloader_data_offset: 0x8000,
            bootloader_manifest_offset: 0x1_8000,
            sysmem_addr_of_signature: 0x3_0000_0000,
            size_of_signature: 0x1000,
            non_wpr_heap_size: 0x10_0001, // rounds up to 0x20_0000
            gsp_fw_heap_size: 0x800_0000, // 128 MiB
            sysmem_addr_of_crash_report: 0x4_0000_0000,
            size_of_crash_report: 0x4000,
            vgpu_host: false,
            boost_clocks: true,
        };
        let m = init_wpr_meta_tu102(&inp).expect("layout");
        assert_eq!(m.magic, GSP_FW_WPR_META_MAGIC);
        assert_eq!(m.revision, 1);
        assert_eq!(m.vga_workspace_offset, fb - 0x10_0000);
        assert_eq!(m.vga_workspace_size, 0x10_0000);
        assert_eq!(m.gsp_fw_wpr_end & 0x1_ffff, 0);
        assert_eq!(m.boot_bin_offset & 0xfff, 0);
        assert_eq!(m.gsp_fw_offset & 0xffff, 0);
        assert_eq!(m.gsp_fw_heap_offset & 0xf_ffff, 0);
        assert_eq!(m.non_wpr_heap_size, 0x20_0000);
        assert_eq!(m.gsp_fw_wpr_start, m.gsp_fw_heap_offset - 0x10_0000);
        assert_eq!(m.gsp_fw_rsvd_start, m.gsp_fw_wpr_start - 0x20_0000);
        assert_eq!(m.flags, GSP_FW_WPR_META_FLAG_BOOST_CLOCKS);
        assert!(!m.is_verified());
    }

    fn ga100_inputs(fb_size: u64, fwimage: u64) -> Ga100WprInputs {
        Ga100WprInputs {
            fb_size,
            mmu_lock_lo: None,
            sysmem_addr_of_radix3_elf: 0x1_0000_0000,
            size_of_radix3_elf: fwimage,
            sysmem_addr_of_bootloader: 0x2_0000_0000,
            size_of_bootloader: 0x1000,
            bootloader_code_offset: 0,
            bootloader_data_offset: 0,
            bootloader_manifest_offset: 0,
            sysmem_addr_of_signature: 0x3_0000_0000,
            size_of_signature: 0x1000,
        }
    }

    /// Golden values read from two CMP 170HX (GA100) cards running the stock 615.71.09 open
    /// driver (`NV_PFB_PRI_MMU_WPR2_ADDR_LO/HI`, BAR0 0x1fa824/0x1fa828), whose
    /// `kgspPopulateWprMeta_TU102` is the function this ports. Its `gsp_tu10x.bin` `.fwimage`
    /// is 0x15d2dc8 bytes and its GA100 boot binary 4096 bytes. The registers hold the address
    /// in bits 31:4 with 4 KiB granularity; `ADDR_HI` is the base of the last 128 KiB block.
    #[test]
    fn ga100_wpr_layout_matches_the_stock_driver_on_live_cards() {
        let decode = |reg: u32| u64::from(reg >> 4) << 12;
        // (LMR-decoded FB size, live WPR2_ADDR_LO, live WPR2_ADDR_HI)
        let cards = [
            (48u64 << 30, 0x0bf7_b000u32, 0x0bff_ee00u32), // 0000:02:00.0, LMR 0x30a
            (40u64 << 30, 0x09f7_c000u32, 0x09ff_ee00u32), // 0000:01:00.0, LMR 0x28a
        ];
        for (fb_size, wpr2_lo, wpr2_hi) in cards {
            let m = init_wpr_meta_ga100(&ga100_inputs(fb_size, 0x15d_2dc8)).expect("layout");
            // With RMSetClientRMAllocatedCtxBuffer=0, WPR heap uses a 160 MiB floor, shifting
            // WPR2_ADDR_LO down by the exact delta over the stock formula while keeping WPR2_HI identical.
            let extra_heap = fw_heap_size_ga100(fb_size) - fw_heap_size_ga100_stock(fb_size);
            assert_eq!(m.gsp_fw_wpr_start + extra_heap, decode(wpr2_lo), "fb {fb_size:#x}");
            assert_eq!(m.gsp_fw_wpr_end - 0x2_0000, decode(wpr2_hi), "fb {fb_size:#x}");
        }
    }

    #[test]
    fn ga100_wpr_meta_fields_follow_kgsp_populate_wpr_meta_tu102() {
        // 580.178.04 `.fwimage` (0x1d0eea0 bytes) on the 12 GiB the card reports out of FLR.
        let fb = 12u64 << 30;
        let m = init_wpr_meta_ga100(&ga100_inputs(fb, 0x1d0_eea0)).expect("layout");
        assert_eq!(m.fb_size, fb);
        assert_eq!((m.vga_workspace_offset, m.vga_workspace_size), (fb - 0x10_0000, 0x10_0000));
        assert_eq!(m.gsp_fw_wpr_end, fb - 0x10_0000);
        // No FRTS on GA100.
        assert_eq!((m.frts_size, m.frts_offset), (0, m.gsp_fw_wpr_end));
        assert_eq!(m.size_of_bootloader, 0x1000);
        assert_eq!(m.boot_bin_offset, m.gsp_fw_wpr_end - 0x1000);
        assert_eq!(m.gsp_fw_offset, (m.boot_bin_offset - 0x1d0_eea0) & !0xffff);
        // >= 160 MiB floor on >= 4 GiB FB for GSP-RM GR ctx buffers (RMSetClientRMAllocatedCtxBuffer=0).
        assert_eq!(fw_heap_size_ga100(fb), 160 << 20);
        assert_eq!(m.gsp_fw_heap_offset, (m.gsp_fw_offset - (160 << 20)) & !0xf_ffff);
        assert_eq!(m.gsp_fw_heap_size, (m.gsp_fw_offset - m.gsp_fw_heap_offset) & !0xf_ffff);
        assert!(m.gsp_fw_heap_size >= 160 << 20);
        assert_eq!(m.gsp_fw_wpr_start, m.gsp_fw_heap_offset - 0x10_0000);
        assert_eq!(m.non_wpr_heap_size, 0x10_0000);
        assert_eq!(m.non_wpr_heap_offset, m.gsp_fw_wpr_start - 0x10_0000);
        assert_eq!(m.gsp_fw_rsvd_start, m.non_wpr_heap_offset);
        assert_eq!(m.gsp_fw_wpr_start & 0x1_ffff, 0);
        assert_eq!((m.sysmem_addr_of_crash_report, m.size_of_crash_report), (0, 0));
        assert_eq!(m.gsp_fw_heap_vf_partition_count, 0);
        assert_eq!(m.flags, GSP_FW_WPR_META_FLAG_BOOST_CLOCKS);
        assert_eq!((m.boot_count, m.verified), (0, 0));
        assert_eq!((m.magic, m.revision), (GSP_FW_WPR_META_MAGIC, 1));
        assert_eq!(m.pmu_reserved_size, 0);

        // A valid MMU lock below the VGA workspace lowers the WPR2 top; one above does not.
        let mut inp = ga100_inputs(fb, 0x1d0_eea0);
        inp.mmu_lock_lo = Some(fb - 0x40_0000);
        assert_eq!(init_wpr_meta_ga100(&inp).unwrap().gsp_fw_wpr_end, fb - 0x40_0000);
        inp.mmu_lock_lo = Some(fb);
        assert_eq!(init_wpr_meta_ga100(&inp).unwrap().gsp_fw_wpr_end, fb - 0x10_0000);

        // Heap sizes for the FB sizes these cards can report (160 MiB floor <= 256 MiB LIBOS2 max).
        assert_eq!(fw_heap_size_ga100(40 << 30), 160 << 20);
        assert_eq!(fw_heap_size_ga100(48 << 30), 160 << 20);
        assert_eq!(fw_heap_size_ga100(80 << 30), 160 << 20);
    }

    #[test]
    fn gh100_wpr_meta_matches_nv041391rm() {
        let m = init_wpr_meta_gh100(&Gh100WprInputs {
            pmu_reserved_size: 0x40_0000,
            sysmem_addr_of_radix3_elf: 0x1_2345_0000,
            size_of_radix3_elf: 0x300_0000,
            sysmem_addr_of_bootloader: 0x1_5000_0000,
            size_of_bootloader: 0x2_0000,
            bootloader_code_offset: 0,
            bootloader_data_offset: 0x1_0000,
            bootloader_manifest_offset: 0x1_f000,
            sysmem_addr_of_signature: 0x1_6000_0000,
            size_of_signature: 0x1000,
            non_wpr_heap_size: 0x10_0000,
            gsp_fw_heap_size: 0x800_0000,
            frts_size: 0x10_0000,
            vf_partition_count: 8,
            sysmem_addr_of_crash_report: 0x1_7000_0000,
            size_of_crash_report: 0x8000,
            sriov_enabled: true,
        });
        assert_eq!(m.magic, GSP_FW_WPR_META_MAGIC);
        assert_eq!(m.revision, 1);
        assert_eq!(m.vga_workspace_size, 0x2_0000);
        assert_eq!(m.pmu_reserved_size, 0x40_0000);
        assert_eq!(m.gsp_fw_heap_vf_partition_count, 8);
        assert_eq!(m.flags, GSP_FW_WPR_META_FLAG_SRIOV_ENABLED);
    }

    #[test]
    fn gb10b_wpr_meta_and_radix3_layout_match_580() {
        let inp = Gh100WprInputs {
            pmu_reserved_size: 0x40_0000,
            sysmem_addr_of_radix3_elf: 0x1_2345_0000,
            size_of_radix3_elf: 0x300_0000,
            sysmem_addr_of_bootloader: 0x1_5000_0000,
            size_of_bootloader: 0x2_0000,
            bootloader_code_offset: 0,
            bootloader_data_offset: 0x1_0000,
            bootloader_manifest_offset: 0x1_f000,
            sysmem_addr_of_signature: 0x1_6000_0000,
            size_of_signature: 0x1000,
            non_wpr_heap_size: 0x10_0000,
            gsp_fw_heap_size: 0x800_0000,
            frts_size: 0x10_0000,
            vf_partition_count: 8,
            sysmem_addr_of_crash_report: 0x1_7000_0000,
            size_of_crash_report: 0x8000,
            sriov_enabled: true,
        };
        let m = init_wpr_meta_gb10b(&inp);
        assert_eq!(m.magic, GSP_FW_WPR_META_MAGIC);
        assert_eq!(m.vga_workspace_size, 0);
        assert_eq!(m.pmu_reserved_size, 0);
        assert_eq!(m.non_wpr_heap_size, 0);
        assert_eq!(m.gsp_fw_heap_size, 0x800_0000);

        // 48 MiB ELF -> 12288 pages -> lvl0=1, lvl1=1, lvl2=24 -> 26 * 4 KiB
        let r3 = GspRadix3Layout::compute(0x300_0000).unwrap();
        assert_eq!(r3.num_pages, 12288);
        assert_eq!(r3.lvl0_pages, 1);
        assert_eq!(r3.lvl1_pages, 1);
        assert_eq!(r3.lvl2_pages, 24);
        assert_eq!(r3.pt_bytes, 26 * 0x1000);
        assert!(GspRadix3Layout::compute(0).is_none());
    }

    #[test]
    fn libos_init_arg_encodes_tag_and_fields() {
        let arg = LibosMemoryRegionInitArgument::new(
            *b"LOGINIT\0",
            0x8000_0000,
            0x1_0000,
            LibosMemoryRegionKind::Radix3,
            LibosMemoryRegionLoc::Sysmem,
        );
        // `_nv016049rm` / `_nv016050rm` stops at NUL: 7 bytes shifted, NOT 8.
        assert_eq!(arg.id8, 0x004c_4f47_494e_4954);
        assert_eq!(encode_libos_id8(b"LOGRM\0\0\0"), 0x0000_004c_4f47_524d);
        assert_eq!(arg.kind, 2);
        assert_eq!(arg.loc, 1);
    }

    #[test]
    fn gsp_firmware_chip_family_matches_580_header() {
        assert_eq!(GspFirmwareChipFamily::Tu10x as u32, 1);
        assert_eq!(
            GspFirmwareChipFamily::Ga100.gsp_firmware_name(),
            "gsp_tu10x"
        );
        assert_eq!(
            GspFirmwareChipFamily::Ga10x.gsp_firmware_name(),
            "gsp_ga10x"
        );
        assert_eq!(GspFirmwareChipFamily::Gh100.as_str(), "gh100");
        assert_eq!(GspFirmwareChipFamily::Gb20y as u32, 12);
        assert_eq!(
            GspFirmwareChipFamily::Gb20y.gsp_firmware_name(),
            "gsp_ga10x"
        );
        assert_eq!(GspFirmwareChipFamily::Null.gsp_firmware_name(), "");
    }

    #[test]
    fn gsp_wpr_heap_and_carveout_match_nv041332_and_nv041361() {
        // 16 GiB FB -> 16 * 0x18000 = 0x180000 -> aligned 0x200000 + 0x6000000 = 0x6200000
        assert_eq!(
            calculate_wpr_heap_size(16 << 30, 0, 64, 512, u32::MAX, 0, 0),
            0x0620_0000
        );
        // 80 GiB FB (H100) -> 80 * 0x18000 = 0x780000 -> aligned 0x800000 + 0x6000000 = 0x6800000
        assert_eq!(
            calculate_wpr_heap_size(80 << 30, 0, 64, 512, u32::MAX, 0, 0),
            0x0680_0000
        );
        // Override clamped to [min_mb, max_mb]
        assert_eq!(
            calculate_wpr_heap_size(80 << 30, 32, 64, 512, u32::MAX, 0, 0),
            64 << 20
        );
        assert_eq!(
            calculate_wpr_heap_size(80 << 30, 1024, 64, 512, u32::MAX, 0, 0),
            512 << 20
        );
        // Carveout disabled vs forced vs explicit override
        assert_eq!(calculate_wpr_carveout_size(0, 0, 0x0b00_0000), (0, false));
        assert_eq!(
            calculate_wpr_carveout_size(0x8000_0000, 0, 0x0b00_0000),
            (0x0b00_0000, true)
        );
        assert_eq!(
            calculate_wpr_carveout_size(0, 2, 0x0b00_0000),
            (0x1600_0000, true)
        );
        assert_eq!(
            calculate_wpr_carveout_size(0x8000_0040, 0, 0),
            (0x0400_0000, true)
        );
    }

    #[test]
    fn riscv_bootstrap_sequences_match_tu102_and_gh100_blackwell() {
        extern crate std;
        use std::collections::BTreeMap;
        use std::vec::Vec;
        struct MockIo {
            regs: BTreeMap<u32, u32>,
            writes: Vec<(u32, u32)>,
        }
        impl crate::gpu::registers::RegisterIo for MockIo {
            fn read32(&mut self, offset: u32) -> Result<u32, nv_rs_abi::NvStatus> {
                Ok(self.regs.get(&offset).copied().unwrap_or(0))
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), nv_rs_abi::NvStatus> {
                self.regs.insert(offset, value);
                self.writes.push((offset, value));
                Ok(())
            }
        }

        // GH100/GB100/GB202 BCR sequence (`_nv041222rm`)
        let mut io = MockIo {
            regs: BTreeMap::new(),
            writes: Vec::new(),
        };
        let args = GspRiscvBootstrapArgs {
            class: GspBootstrapClass::Gh100Blackwell,
            wpr_meta_dma: 0x0000_0001_2345_6000,
            libos_args_dma: 0,
            bootloader_dma: 0x0000_0002_0000_0000,
            bootloader_code_offset: 0x1000,
            bootloader_data_offset: 0x2000,
            bootloader_manifest_offset: 0x3000,
            os_version: 0x580,
            cc_scratch_val: 0xdead_beef,
        };
        bootstrap_riscv_os_early(&mut io, &args).unwrap();
        assert_eq!(io.regs[&riscv_reg::NV_PGSP_FALCON_MAILBOX0], 0x2345_6000);
        assert_eq!(io.regs[&riscv_reg::NV_PGSP_FALCON_MAILBOX1], 0x0000_0001);
        assert_eq!(io.regs[&riscv_reg::NV_PGSP_FALCON_SCRATCH], 0xdead_beef);
        assert_eq!(
            io.regs[&riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_FMCDATA_LO],
            0x0200_0020
        );
        assert_eq!(
            io.regs[&riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_FMCCODE_LO],
            0x0200_0010
        );
        assert_eq!(
            io.regs[&riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_PKCPARAM_LO],
            0x0200_0030
        );
        assert_eq!(
            io.regs[&riscv_reg::NV_PRISCV_RISCV_BCR_DMACFG],
            riscv_reg::BCR_DMACFG_VALUE
        );
        assert_eq!(
            io.regs[&riscv_reg::NV_PRISCV_RISCV_BCR_CTRL],
            riscv_reg::BCR_CTRL_RISCV_BRFETCH
        );
        assert_eq!(
            io.regs[&riscv_reg::NV_PRISCV_RISCV_CPUCTL],
            riscv_reg::RISCV_CPUCTL_STARTCPU
        );

        // Poll in progress -> false, then MAILBOX0=0 + HWCFG2[13]=0 -> true (`_nv013979rm`)
        assert_eq!(
            poll_gh100_bcr_boot_done(&mut io, args.wpr_meta_dma),
            Ok(false)
        );
        io.regs.insert(riscv_reg::NV_PGSP_FALCON_MAILBOX0, 0);
        io.regs.insert(riscv_reg::NV_PGSP_FALCON_HWCFG2, 0);
        assert_eq!(
            poll_gh100_bcr_boot_done(&mut io, args.wpr_meta_dma),
            Ok(true)
        );
    }

    #[test]
    fn libos_log_ring_decode_and_format_match_nv042398_and_nv042399() {
        // 8-qword ring (put + 7 data slots = 64 bytes).
        let mut buf = [0u8; 64];
        let wr_q = |b: &mut [u8], idx: usize, v: u64| {
            b[idx * 8..idx * 8 + 8].copy_from_slice(&v.to_le_bytes());
        };
        // Record 0: 1 arg (0x1234), meta_offset=0x100, task=3, entry_qwords=3, ts=1000
        wr_q(&mut buf, 1, 0x1234);
        wr_q(&mut buf, 2, (3u64 << 56) | (3u64 << 48) | 0x100);
        wr_q(&mut buf, 3, 1000);
        // Record 1: 0 args, meta_offset=0x200, task=5, entry_qwords=2, ts=2000
        wr_q(&mut buf, 4, (5u64 << 56) | (2u64 << 48) | 0x200);
        wr_q(&mut buf, 5, 2000);
        wr_q(&mut buf, 0, 5); // put = 5 qwords

        let mut cursor = LibosLogCursor::new();
        let mut recs = [LibosLogRecord {
            timestamp: 0,
            meta_offset: 0,
            task_id: 0,
            arg_count: 0,
            args: [0; LIBOS_LOG_MAX_ARGS],
        }; 4];
        let n = cursor.drain(&buf, &mut recs);
        assert_eq!(n, 2);
        assert_eq!(recs[0].timestamp, 1000);
        assert_eq!(recs[0].task_id, 3);
        assert_eq!(recs[0].meta_offset, 0x100);
        assert_eq!(recs[0].arg_count, 1);
        assert_eq!(recs[0].args[0], 0x1234);
        assert_eq!(recs[1].timestamp, 2000);
        assert_eq!(recs[1].task_id, 5);
        assert_eq!(cursor.last_put, 5);

        let mut line = [0u8; 64];
        let len = format_libos_record(
            b"rc=%d addr=%p hex=0x%X",
            &[(-5i64) as u64, 0x1000, 0xab],
            &mut line,
        );
        assert_eq!(&line[..len], b"rc=-5 addr=0x1000 hex=0xAB");
    }
}

/// Exact 580.178.04 `nv_firmware_chip_family_t` enum from `common/inc/nv-firmware.h`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspFirmwareChipFamily {
    Null = 0,
    Tu10x = 1,
    Tu11x = 2,
    Ga100 = 3,
    Ga10x = 4,
    Ad10x = 5,
    Gh100 = 6,
    Gb10x = 8,
    Gb20x = 9,
    Gb10y = 11,
    Gb20y = 12,
}

impl GspFirmwareChipFamily {
    /// Resolves the 580.178.04 `nv_firmware_chip_family_t` from a decoded [`super::chip_arch::BootId`].
    pub const fn from_boot_id(boot: &super::chip_arch::BootId) -> Self {
        use super::chip_arch::ArchFamily;
        let Some(family) = boot.arch_family() else {
            return Self::Null;
        };
        match (family, boot.implementation) {
            (ArchFamily::Turing, 7 | 8) => Self::Tu11x,
            (ArchFamily::Turing, _) => Self::Tu10x,
            (ArchFamily::Ampere, 0) => Self::Ga100,
            (ArchFamily::Ampere, _) => Self::Ga10x,
            (ArchFamily::Ada, _) => Self::Ad10x,
            (ArchFamily::Hopper, _) => Self::Gh100,
            (ArchFamily::Blackwell1, 0xb) => Self::Gb10y,
            (ArchFamily::Blackwell1, _) => Self::Gb10x,
            (ArchFamily::Blackwell2, 0xb) => Self::Gb20y,
            (ArchFamily::Blackwell2 | ArchFamily::Rubin, _) => Self::Gb20x,
            _ => Self::Null,
        }
    }

    /// Matches `nv_firmware_chip_family_to_string()` in 580.178.04 `nv-firmware.h`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Null => "",
            Self::Tu10x => "tu10x",
            Self::Tu11x => "tu11x",
            Self::Ga100 => "ga100",
            Self::Ga10x => "ga10x",
            Self::Ad10x => "ad10x",
            Self::Gh100 => "gh100",
            Self::Gb10x => "gb10x",
            Self::Gb20x => "gb20x",
            Self::Gb10y => "gb10y",
            Self::Gb20y => "gb20y",
        }
    }

    /// Matches `nv_firmware_for_chip_family(NV_FIRMWARE_TYPE_GSP, ...)` in 580.178.04 `nv-firmware.h`.
    pub const fn gsp_firmware_name(self) -> &'static str {
        match self {
            Self::Null => "",
            Self::Tu10x | Self::Tu11x | Self::Ga100 => "gsp_tu10x",
            Self::Ga10x
            | Self::Ad10x
            | Self::Gh100
            | Self::Gb10x
            | Self::Gb20x
            | Self::Gb10y
            | Self::Gb20y => "gsp_ga10x",
        }
    }
}

/// BAR0 registers used by `kgspBootstrapRiscvOSEarly` / `kgspBootstrap` across
/// Turing (`TU10x`), Ampere (`GA100`/`GA10x`), Ada (`AD10x`), Hopper (`GH100`),
/// and Blackwell (`GB10x`/`GB20x`), verified in `_nv041407rm`, `_nv041420rm`,
/// `_nv041253rm`, `_nv041223rm`, `_nv041222rm`, and `_nv013979rm` `[A]`.
pub mod riscv_reg {
    pub const NV_PGSP_FALCON_MAILBOX0: u32 = 0x0011_0040;
    pub const NV_PGSP_FALCON_MAILBOX1: u32 = 0x0011_0044;
    pub const NV_PGSP_FALCON_OS: u32 = 0x0011_0080;
    pub const NV_PGSP_FALCON_HWCFG2: u32 = 0x0011_00f4;
    pub const NV_PGSP_FALCON_ENGINE: u32 = 0x0011_03c0;
    pub const NV_PGSP_FALCON_SCRATCH: u32 = 0x0011_0804;

    /// GSP RISC-V Boot-from-ROM (BCR) & CPUCTL registers (`0x111000` base, `_nv041222rm` `[A]`).
    pub const NV_PRISCV_RISCV_CPUCTL: u32 = 0x0011_1388;
    pub const NV_PRISCV_RISCV_BCR_CTRL: u32 = 0x0011_1668;
    pub const NV_PRISCV_RISCV_BCR_DMACFG: u32 = 0x0011_166c;
    pub const NV_PRISCV_RISCV_BCR_DMAADDR_PKCPARAM_LO: u32 = 0x0011_1670;
    pub const NV_PRISCV_RISCV_BCR_DMAADDR_PKCPARAM_HI: u32 = 0x0011_1674;
    pub const NV_PRISCV_RISCV_BCR_DMAADDR_FMCDATA_LO: u32 = 0x0011_1678;
    pub const NV_PRISCV_RISCV_BCR_DMAADDR_FMCDATA_HI: u32 = 0x0011_167c;
    pub const NV_PRISCV_RISCV_BCR_DMAADDR_FMCCODE_LO: u32 = 0x0011_1680;
    pub const NV_PRISCV_RISCV_BCR_DMAADDR_FMCCODE_HI: u32 = 0x0011_1684;

    /// `NV_PRISCV_RISCV_BCR_DMACFG` value written by `_nv041222rm` (LOCK=1, TARGET=COH_SYS/FB).
    pub const BCR_DMACFG_VALUE: u32 = 0x8000_0001;
    /// `NV_PRISCV_RISCV_BCR_CTRL` value (VALID=1, CORE_SELECT=RISCV, BRFETCH=1).
    pub const BCR_CTRL_RISCV_BRFETCH: u32 = 0x0000_0111;
    /// `NV_PRISCV_RISCV_CPUCTL` start bit (`STARTCPU=1`).
    pub const RISCV_CPUCTL_STARTCPU: u32 = 0x0000_0001;
    /// `NV_PGSP_FALCON_HWCFG2` bit 13 (`RISCV_BR_PRIV_LOCKDOWN` / `MEM_SCRUBBING`, `_nv013979rm`).
    pub const FALCON_HWCFG2_MEM_SCRUBBING: u32 = 1 << 13;

    /// WPR2 & FRTS verification registers (`_nv041253rm` `[A]`).
    pub const NV_PBUS_VBIOS_SCRATCH_FRTS_ERR: u32 = 0x0000_1438;
    pub const NV_PBUS_VBIOS_SCRATCH_FRTS_STATUS: u32 = 0x0000_1454;
    pub const NV_PFB_PRI_MMU_WPR2_ADDR_LO: u32 = 0x001f_a824;
    pub const NV_PFB_PRI_MMU_WPR2_ADDR_HI: u32 = 0x001f_a828;
    pub const NV_PSEC_FALCON_OS_STATUS: u32 = 0x0011_80fc;
    pub const NV_PSEC_FALCON_WPR2_READY: u32 = 0x0011_8128;
    pub const NV_PSEC_FALCON_FRTS_STATUS: u32 = 0x0011_8234;
}

/// Architecture-specific GSP-RM RISC-V bootstrap path (`_nv041397rm`/`_nv041223rm` vs `_nv041396rm`/`_nv041222rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspBootstrapClass {
    /// Turing (`TU10x`/`TU11x`) and Ampere `GA100` (SEC2 Booter Load + FRTS + Falcon MAILBOX0/1).
    Tu10xGa100,
    /// Ampere `GA10x` and Ada `AD10x` (SEC2 HS Booter Load + FRTS/WPR2 + Falcon MAILBOX0/1).
    Ga10xAd10x,
    /// Hopper (`GH100`) and Blackwell (`GB10x`/`GB20x`) (FSP/BCR RISC-V Boot-from-ROM).
    Gh100Blackwell,
}

/// High-level GSP boot route selected for `(ArchFamily, GspFirmwareChipFamily, GspAbiVersion)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspBootRoute {
    Tu102Ga100Booter,
    Gb202FspCot,
    LegacyDirect,
}

/// Exact `NV_PMC_BOOT_42` implementation nibble for GB202 (`0x1b2*`).
pub const GB202_BOOT_IMPLEMENTATION: u32 = 0x2;

/// Selects the GSP boot route and enforces M2: Hopper/Blackwell/Rubin GPUs require FSP/SEC2
/// secure boot and are hard-refused (`Err(-95)` / `-EOPNOTSUPP`) on any non-FSP legacy path
/// or non-580 ABI. GA100 takes the SEC2 Booter route with the 580.178.04 or the 615.71.09 ABI;
/// Turing TU10x/TU11x are intentionally refused because only GA100 SEC2 booter ucode is embedded.
/// Blackwell2 FSP COT is gated to exact GB202 (`implementation == 0x2`) so other Blackwell2 parts
/// (GB203/GB205/GB206/GB207) are refused before firmware, DMA, or FSP steps run.
pub fn select_gsp_boot_route_for_chip(
    family: crate::gpu::chip_arch::ArchFamily,
    implementation: u32,
    fw_family: GspFirmwareChipFamily,
    abi: crate::gpu::gsp_rpc::GspAbiVersion,
) -> Result<GspBootRoute, i32> {
    use crate::gpu::chip_arch::ArchFamily;
    use crate::gpu::gsp_rpc::GspAbiVersion;
    let tu102 = matches!(
        GspBootstrapClass::from_fw_family(fw_family),
        Some(GspBootstrapClass::Tu10xGa100)
    );
    if tu102 {
        if fw_family == GspFirmwareChipFamily::Ga100
            && matches!(abi, GspAbiVersion::R580 | GspAbiVersion::R615)
        {
            return Ok(GspBootRoute::Tu102Ga100Booter);
        }
        return Err(-95);
    }
    let hopper_plus = matches!(
        family,
        ArchFamily::Hopper | ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin
    );
    if hopper_plus {
        if family == ArchFamily::Blackwell2
            && implementation == GB202_BOOT_IMPLEMENTATION
            && fw_family == GspFirmwareChipFamily::Gb20x
            && abi == GspAbiVersion::R580
        {
            return Ok(GspBootRoute::Gb202FspCot);
        }
        return Err(-95);
    }
    Ok(GspBootRoute::LegacyDirect)
}

/// Compatibility wrapper around [`select_gsp_boot_route_for_chip`] assuming GB202 (`0x2`) for
/// `Blackwell2` + `Gb20x`. Production boot callers must pass the probed `BootId::implementation`.
pub fn select_gsp_boot_route(
    family: crate::gpu::chip_arch::ArchFamily,
    fw_family: GspFirmwareChipFamily,
    abi: crate::gpu::gsp_rpc::GspAbiVersion,
) -> Result<GspBootRoute, i32> {
    select_gsp_boot_route_for_chip(family, GB202_BOOT_IMPLEMENTATION, fw_family, abi)
}

/// B1 bringup level gate:
/// - level 0 is always refused (-EOPNOTSUPP, software-only gate with no register writes).
/// - On Hopper/Blackwell/Rubin, only full bringup (level >= 9) or the read-only GB202
///   FSP probe (`fsp_probe_only=1`) is permitted; partial levels 1..=8 are refused
///   (-EOPNOTSUPP) so an owner-node open cannot boot-and-reset without module unload / FLR.
pub fn validate_gsp_bringup_level(
    hopper_plus: bool,
    gb202_fsp: bool,
    fsp_probe_only: bool,
    level: u32,
) -> Result<(), i32> {
    if level == 0 {
        return Err(-95);
    }
    if hopper_plus && level < 9 && !(gb202_fsp && fsp_probe_only) {
        return Err(-95);
    }
    Ok(())
}

impl GspBootstrapClass {
    pub const fn from_fw_family(family: GspFirmwareChipFamily) -> Option<Self> {
        match family {
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100 => Some(Self::Tu10xGa100),
            GspFirmwareChipFamily::Ga10x | GspFirmwareChipFamily::Ad10x => Some(Self::Ga10xAd10x),
            GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb10y
            | GspFirmwareChipFamily::Gb20y => Some(Self::Gh100Blackwell),
            GspFirmwareChipFamily::Null => None,
        }
    }
}

/// Inputs for `bootstrap_riscv_os_early` matching `_nv041223rm` (TU10x/GA10x/AD10x)
/// and `_nv041222rm` (GH100/GB10x/GB20x).
#[derive(Clone, Copy, Debug)]
pub struct GspRiscvBootstrapArgs {
    pub class: GspBootstrapClass,
    pub wpr_meta_dma: u64,
    pub libos_args_dma: u64,
    pub bootloader_dma: u64,
    pub bootloader_code_offset: u32,
    pub bootloader_data_offset: u32,
    pub bootloader_manifest_offset: u32,
    pub os_version: u32,
    pub cc_scratch_val: u32,
}

/// Resets GSP Falcon/RISC-V engine via `NV_PGSP_FALCON_ENGINE` (`0x1103c0` bit 0),
/// matching `_nv041420rm` (`kgspResetHw_TU102` `[A]`).
pub fn reset_gsp_falcon(
    io: &mut impl super::registers::RegisterIo,
) -> Result<(), nv_rs_abi::NvStatus> {
    let v = io.read32(riscv_reg::NV_PGSP_FALCON_ENGINE)?;
    io.write32(riscv_reg::NV_PGSP_FALCON_ENGINE, v | 1)?;
    for _ in 0..10 {
        let _ = io.read32(riscv_reg::NV_PGSP_FALCON_ENGINE)?;
    }
    let v2 = io.read32(riscv_reg::NV_PGSP_FALCON_ENGINE)?;
    io.write32(riscv_reg::NV_PGSP_FALCON_ENGINE, v2 & !1)?;
    for _ in 0..10 {
        let _ = io.read32(riscv_reg::NV_PGSP_FALCON_ENGINE)?;
    }
    Ok(())
}

/// Programs `NV_PGSP_FALCON_MAILBOX0/1` (`0x110040`/`0x110044`) with the 64-bit DMA address
/// of `LibosMemoryRegionInitArgument[]`, matching `_nv041407rm` (`[A]`).
pub fn program_libos_boot_args_addr(
    io: &mut impl super::registers::RegisterIo,
    libos_args_dma: u64,
) -> Result<(), nv_rs_abi::NvStatus> {
    io.write32(riscv_reg::NV_PGSP_FALCON_MAILBOX0, libos_args_dma as u32)?;
    io.write32(
        riscv_reg::NV_PGSP_FALCON_MAILBOX1,
        (libos_args_dma >> 32) as u32,
    )?;
    Ok(())
}

/// Verifies FRTS / WPR2 completion registers matching `_nv041253rm` (`kgspExecuteFwsec` `[A]`).
pub fn verify_frts_wpr2(
    io: &mut impl super::registers::RegisterIo,
    expected_frts_offset: u64,
    is_frts_cmd: bool,
) -> Result<(), nv_rs_abi::NvStatus> {
    if is_frts_cmd {
        let scratch = io.read32(riscv_reg::NV_PBUS_VBIOS_SCRATCH_FRTS_ERR)?;
        if (scratch >> 16) != 0 {
            return Err(nv_rs_abi::NvStatus(0xffff));
        }
        let wpr2_hi = io.read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI)?;
        if (wpr2_hi >> 4) == 0 {
            return Err(nv_rs_abi::NvStatus(0xffff));
        }
        let wpr2_lo = io.read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO)?;
        if (wpr2_lo >> 4) != (expected_frts_offset >> 12) as u32 {
            return Err(nv_rs_abi::NvStatus(0xffff));
        }
        Ok(())
    } else {
        let ready = io.read32(riscv_reg::NV_PSEC_FALCON_WPR2_READY)?;
        if (ready & 1) == 0 {
            return Err(nv_rs_abi::NvStatus(0xffff));
        }
        let st = io.read32(riscv_reg::NV_PSEC_FALCON_FRTS_STATUS)? as u8;
        if st != 0xff {
            return Err(nv_rs_abi::NvStatus(0xffff));
        }
        let vbios_st = io.read32(riscv_reg::NV_PBUS_VBIOS_SCRATCH_FRTS_STATUS)? as u16;
        if vbios_st != 0 {
            return Err(nv_rs_abi::NvStatus(0xffff));
        }
        Ok(())
    }
}

/// Checks Hopper/Blackwell RISC-V BCR boot completion matching `_nv013979rm` `[A]`.
///
/// Returns `Ok(true)` when `MAILBOX0 == 0` and `HWCFG2[13] == 0` (boot succeeded),
/// `Ok(false)` when `MAILBOX0/1` still hold `wpr_meta_dma` (in progress),
/// or `Err(NvStatus(0x55))` when `MAILBOX0` holds a non-zero error code.
pub fn poll_gh100_bcr_boot_done(
    io: &mut impl super::registers::RegisterIo,
    wpr_meta_dma: u64,
) -> Result<bool, nv_rs_abi::NvStatus> {
    let mb0 = io.read32(riscv_reg::NV_PGSP_FALCON_MAILBOX0)?;
    if mb0 == 0 {
        let hwcfg2 = io.read32(riscv_reg::NV_PGSP_FALCON_HWCFG2)?;
        return Ok((hwcfg2 & riscv_reg::FALCON_HWCFG2_MEM_SCRUBBING) == 0);
    }
    if mb0 == (wpr_meta_dma as u32) {
        let mb1 = io.read32(riscv_reg::NV_PGSP_FALCON_MAILBOX1)?;
        if mb1 == ((wpr_meta_dma >> 32) as u32) {
            return Ok(false);
        }
    }
    let _ = io.read32(riscv_reg::NV_PGSP_FALCON_HWCFG2)?;
    Err(nv_rs_abi::NvStatus(0x55))
}

/// Executes the architecture-exact RISC-V early bootstrap register sequence:
/// - `Tu10xGa100` / `Ga10xAd10x`: programs `NV_PGSP_FALCON_MAILBOX0/1` (`_nv041407rm`) and
///   `NV_PGSP_FALCON_OS` (`_nv041223rm`).
/// - `Gh100Blackwell`: programs `NV_PGSP_FALCON_MAILBOX0/1`, `NV_PGSP_FALCON_SCRATCH` (`0x110804`),
///   all 6 `NV_PRISCV_RISCV_BCR_DMAADDR_*` registers (`>> 8` / `>> 40`), `BCR_DMACFG` (`0x80000001`),
///   `BCR_CTRL` (`0x111`), and `RISCV_CPUCTL` (`1`), matching `_nv041222rm` `[A]`.
pub fn bootstrap_riscv_os_early(
    io: &mut impl super::registers::RegisterIo,
    args: &GspRiscvBootstrapArgs,
) -> Result<(), nv_rs_abi::NvStatus> {
    match args.class {
        GspBootstrapClass::Tu10xGa100 | GspBootstrapClass::Ga10xAd10x => {
            program_libos_boot_args_addr(io, args.libos_args_dma)?;
            io.write32(riscv_reg::NV_PGSP_FALCON_OS, args.os_version)?;
            Ok(())
        }
        GspBootstrapClass::Gh100Blackwell => {
            io.write32(riscv_reg::NV_PGSP_FALCON_MAILBOX0, args.wpr_meta_dma as u32)?;
            io.write32(
                riscv_reg::NV_PGSP_FALCON_MAILBOX1,
                (args.wpr_meta_dma >> 32) as u32,
            )?;
            io.write32(riscv_reg::NV_PGSP_FALCON_SCRATCH, args.cc_scratch_val)?;

            let fmc_data = args
                .bootloader_dma
                .wrapping_add(u64::from(args.bootloader_data_offset));
            io.write32(
                riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_FMCDATA_LO,
                (fmc_data >> 8) as u32,
            )?;
            io.write32(
                riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_FMCDATA_HI,
                (fmc_data >> 40) as u32,
            )?;

            let fmc_code = args
                .bootloader_dma
                .wrapping_add(u64::from(args.bootloader_code_offset));
            io.write32(
                riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_FMCCODE_LO,
                (fmc_code >> 8) as u32,
            )?;
            io.write32(
                riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_FMCCODE_HI,
                (fmc_code >> 40) as u32,
            )?;

            let pkc_param = args
                .bootloader_dma
                .wrapping_add(u64::from(args.bootloader_manifest_offset));
            io.write32(
                riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_PKCPARAM_LO,
                (pkc_param >> 8) as u32,
            )?;
            io.write32(
                riscv_reg::NV_PRISCV_RISCV_BCR_DMAADDR_PKCPARAM_HI,
                (pkc_param >> 40) as u32,
            )?;

            io.write32(
                riscv_reg::NV_PRISCV_RISCV_BCR_DMACFG,
                riscv_reg::BCR_DMACFG_VALUE,
            )?;
            io.write32(
                riscv_reg::NV_PRISCV_RISCV_BCR_CTRL,
                riscv_reg::BCR_CTRL_RISCV_BRFETCH,
            )?;
            io.write32(
                riscv_reg::NV_PRISCV_RISCV_CPUCTL,
                riscv_reg::RISCV_CPUCTL_STARTCPU,
            )?;
            Ok(())
        }
    }
}

/// Maximum argument count in one `LIBOS_LOG` record (`0x14` = 20 args, `_nv042398rm`/`_nv042399rm` `[A]`).
pub const LIBOS_LOG_MAX_ARGS: usize = 20;

/// One decoded `LIBOS_LOG` ring record matching `_nv042398rm` / `_nv042399rm` `[A]`.
///
/// Ring buffer layout:
/// - `+0x00`: `put: u64` (monotonic qword write counter)
/// - `+0x08..`: circular `data: [u64; capacity]` where `capacity = (buf_bytes >> 3) - 1`
/// - Each record ends at `(cursor - 1) % capacity` with `timestamp: u64`, preceded by
///   `meta_word: u64` (`[63:56] = task_id`, `[55:48] = entry_qwords` in `2..=22`,
///   `[47:0] = meta_offset`), preceded by `arg_count = entry_qwords - 2` `u64` arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosLogRecord {
    pub timestamp: u64,
    pub meta_offset: u64,
    pub task_id: u8,
    pub arg_count: u8,
    pub args: [u64; LIBOS_LOG_MAX_ARGS],
}

/// Zero-allocation reader over a `LIBOS_LOG` DMA ring buffer (`LOGINIT` / `LOGINTR` / `LOGRM` / `LOGKRNL`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosLogCursor {
    pub last_put: u64,
    pub lost_qwords: u64,
}

impl LibosLogCursor {
    pub const fn new() -> Self {
        Self {
            last_put: 0,
            lost_qwords: 0,
        }
    }

    fn rd_qword(buf: &[u8], qidx: usize) -> u64 {
        let off = qidx * 8;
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

    /// Reads the monotonic `put` qword pointer at `+0x00` of a `LIBOS_LOG` buffer.
    pub fn read_put(buf: &[u8]) -> Option<u64> {
        if buf.len() < 16 {
            return None;
        }
        Some(Self::rd_qword(buf, 0))
    }

    /// Drains new records between `self.last_put` and `put` (walking backwards from `put` exactly
    /// like `_nv042398rm`, then reversing into chronological order into `out`), updating `self.last_put`.
    pub fn drain(&mut self, buf: &[u8], out: &mut [LibosLogRecord]) -> usize {
        if buf.len() < 24 || out.is_empty() {
            return 0;
        }
        let capacity = ((buf.len() >> 3) - 1) as u64;
        let put = Self::rd_qword(buf, 0);
        if put <= self.last_put {
            return 0;
        }
        let mut floor = self.last_put;
        if floor + capacity < put {
            let new_floor = put - capacity;
            self.lost_qwords = self.lost_qwords.saturating_add(new_floor - floor);
            floor = new_floor;
        }
        let mut cursor = put;
        let mut count = 0usize;
        while cursor >= floor + 2 && count < out.len() {
            let ts = Self::rd_qword(buf, 1 + ((cursor - 1) % capacity) as usize);
            let meta = Self::rd_qword(buf, 1 + ((cursor - 2) % capacity) as usize);
            let entry_qwords = (meta >> 48) & 0xff;
            if !(2..=22).contains(&entry_qwords) || cursor < floor + entry_qwords {
                break;
            }
            let arg_count = (entry_qwords - 2) as usize;
            let base = cursor - entry_qwords;
            let mut args = [0u64; LIBOS_LOG_MAX_ARGS];
            for (i, slot) in args.iter_mut().take(arg_count).enumerate() {
                *slot = Self::rd_qword(buf, 1 + ((base + i as u64) % capacity) as usize);
            }
            out[count] = LibosLogRecord {
                timestamp: ts,
                meta_offset: meta & 0x0000_ffff_ffff_ffff,
                task_id: (meta >> 56) as u8,
                arg_count: arg_count as u8,
                args,
            };
            count += 1;
            cursor = base;
        }
        // Reverse into chronological order (oldest first).
        let mut lo = 0usize;
        let mut hi = count;
        while lo + 1 < hi {
            hi -= 1;
            out.swap(lo, hi);
            lo += 1;
        }
        self.last_put = put;
        count
    }
}

impl Default for LibosLogCursor {
    fn default() -> Self {
        Self::new()
    }
}

/// Formats a `LIBOS_LOG` `printf`-style format string (`%d`, `%i`, `%u`, `%x`, `%X`, `%p`, `%%`,
/// with optional `l`/`ll` length modifiers) with `args` into `out` (`no_std`, zero-alloc,
/// matching `_nv042399rm`). Returns the number of bytes written.
pub fn format_libos_record(fmt: &[u8], args: &[u64], out: &mut [u8]) -> usize {
    let mut w = 0usize;
    let mut i = 0usize;
    let mut arg_idx = 0usize;
    let push_byte = |buf: &mut [u8], pos: &mut usize, b: u8| {
        if *pos < buf.len() {
            buf[*pos] = b;
            *pos += 1;
        }
    };
    while i < fmt.len() && fmt[i] != 0 {
        if fmt[i] != b'%' {
            push_byte(out, &mut w, fmt[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= fmt.len() || fmt[i] == 0 {
            break;
        }
        if fmt[i] == b'%' {
            push_byte(out, &mut w, b'%');
            i += 1;
            continue;
        }
        // Skip flags, width, precision, and length modifiers (0-9, ., #, -, +, l, z).
        while i < fmt.len()
            && matches!(
                fmt[i],
                b'0'..=b'9' | b'.' | b'#' | b'-' | b'+' | b' ' | b'l' | b'z' | b'h'
            )
        {
            i += 1;
        }
        if i >= fmt.len() || fmt[i] == 0 {
            break;
        }
        let spec = fmt[i];
        i += 1;
        let val = if arg_idx < args.len() {
            let v = args[arg_idx];
            arg_idx += 1;
            v
        } else {
            0
        };
        let mut tmp = [0u8; 24];
        let mut n = 0usize;
        match spec {
            b'd' | b'i' => {
                let s = val as i64;
                let mut u = if s < 0 {
                    push_byte(out, &mut w, b'-');
                    s.wrapping_neg() as u64
                } else {
                    s as u64
                };
                if u == 0 {
                    tmp[0] = b'0';
                    n = 1;
                } else {
                    while u != 0 {
                        tmp[n] = b'0' + (u % 10) as u8;
                        u /= 10;
                        n += 1;
                    }
                }
                while n > 0 {
                    n -= 1;
                    push_byte(out, &mut w, tmp[n]);
                }
            }
            b'u' => {
                let mut u = val;
                if u == 0 {
                    tmp[0] = b'0';
                    n = 1;
                } else {
                    while u != 0 {
                        tmp[n] = b'0' + (u % 10) as u8;
                        u /= 10;
                        n += 1;
                    }
                }
                while n > 0 {
                    n -= 1;
                    push_byte(out, &mut w, tmp[n]);
                }
            }
            b'x' | b'X' | b'p' => {
                if spec == b'p' {
                    push_byte(out, &mut w, b'0');
                    push_byte(out, &mut w, b'x');
                }
                let upper = spec == b'X';
                let mut u = val;
                if u == 0 {
                    tmp[0] = b'0';
                    n = 1;
                } else {
                    while u != 0 {
                        let d = (u & 0xf) as u8;
                        tmp[n] = if d < 10 {
                            b'0' + d
                        } else if upper {
                            b'A' + (d - 10)
                        } else {
                            b'a' + (d - 10)
                        };
                        u >>= 4;
                        n += 1;
                    }
                }
                while n > 0 {
                    n -= 1;
                    push_byte(out, &mut w, tmp[n]);
                }
            }
            b'c' => push_byte(out, &mut w, val as u8),
            _ => {
                push_byte(out, &mut w, b'%');
                push_byte(out, &mut w, spec);
            }
        }
    }
    w
}

// ============================================================================
// 580.178.04 GSP-RM Live Hardware Boot ABI (verified against open-gpu-kernel-modules 580.178.04)
// ============================================================================

/// Exact 580.178.04 `GSP_ARGUMENTS_CACHED` size (`gsp_init_args.h`; C probe: `sizeof == 88`).
pub const GSP_ARGUMENTS_CACHED_580_BYTES: usize = 88;
/// Size of the stock `RMARGS` region: `kgspAllocBootArgs_TU102` allocates `pGspArgumentsDescriptor`
/// as `0x1000` bytes and `kgspSetupLibosInitArgs` passes `memdescGetSize()` of it, not
/// `sizeof(GSP_ARGUMENTS_CACHED)`.
pub const GSP_ARGUMENTS_580_REGION_BYTES: u64 = 0x1000;
/// Exact 580.178.04 `GspSystemInfo` size (`gsp_static_config.h`; C probe: `sizeof == 936`).
pub const GSP_SYSTEM_INFO_580_BYTES: usize = 936;
/// `OOR_ARCH_X86_64` value (`g_gpu_nvoc.h`).
pub const OOR_ARCH_X86_64: u8 = 0;
/// `OS_HYPERVISOR_UNKNOWN` (`nv-hypervisor.h`): what `hypervisorGetHypervisorType()` returns on bare
/// metal. `0` is `OS_HYPERVISOR_XEN`, so a zeroed field claims a Xen guest.
pub const OS_HYPERVISOR_UNKNOWN_580: u32 = 4;
/// `NV_ERR_NOT_SUPPORTED` (`nvstatuscodes.h`).
pub const NV_ERR_NOT_SUPPORTED_580: u32 = 0x56;
/// `TASK_SIZE` for a 64-bit task on x86-64 with 4-level paging; used for `maxUserVa` when the host
/// glue does not report `TASK_SIZE` (stock: `os_get_max_user_va()` returns `TASK_SIZE`).
pub const MAX_USER_VA_X86_64_4LEVEL: u64 = 0x0000_7fff_ffff_f000;

/// LIBOS2 (TU10x/GA100) task log buffer size: `logInitValues[]` in `_kgspInitLibosLoggingStructures`
/// (release build) gives `LOGINIT` and `LOGRM` 64 KiB each; `LOGINTR`, `LOGMNOC`, `LOGDBG` and
/// `LOGROOT` are LIBOS3-only and `kgspHasLibosKernelLogging()` is false on GA100.
pub const LIBOS2_LOG_BUFFER_BYTES: u64 = 0x1_0000;
/// Number of 4 KiB PTEs `_setupLogBufferBaremetal` writes after the put pointer.
pub const LIBOS2_LOG_PTE_COUNT: usize = (LIBOS2_LOG_BUFFER_BYTES as usize) / MSGQ_580_PAGE_BYTES;
/// Bytes of the in-buffer header stock writes: `u64 put` (0) + `LIBOS2_LOG_PTE_COUNT` page addresses.
pub const LIBOS2_LOG_HEADER_BYTES: usize = 8 + 8 * LIBOS2_LOG_PTE_COUNT;

/// Writes the header `_setupLogBufferBaremetal` places at the start of a contiguous log buffer:
/// `u64[0] = 0` (put pointer), `u64[1 + i] = buffer_pa + i * 4 KiB`. The matching LIBOS init-arg
/// `pa` is `u64[1]` (the first PTE), i.e. `buffer_pa`.
pub fn write_libos2_log_header(out: &mut [u8], buffer_pa: u64) -> Option<usize> {
    if out.len() < LIBOS2_LOG_HEADER_BYTES {
        return None;
    }
    wr_u64_le(out, 0, 0);
    let mut i = 0usize;
    while i < LIBOS2_LOG_PTE_COUNT {
        wr_u64_le(
            out,
            8 + i * 8,
            buffer_pa + (i as u64) * (MSGQ_580_PAGE_BYTES as u64),
        );
        i += 1;
    }
    Some(LIBOS2_LOG_HEADER_BYTES)
}

/// Writes a variable-size bare-metal LIBOS 2/3 log buffer header (`_setupLogBufferBaremetal`):
/// `u64[0] = 0` (put pointer), followed by `buffer_bytes / 4096` contiguous 4 KiB page PAs.
/// Supports both 64 KiB (`LOGINIT`/`LOGINTR`/`LOGRM`/`LOGMNOC`/`LOGDBG`/`LOGKRNL`) and
/// 4 KiB (`LOGROOT`) buffers.
pub fn write_libos_log_header_pages(
    out: &mut [u8],
    buffer_pa: u64,
    buffer_bytes: u64,
) -> Option<usize> {
    if buffer_bytes == 0 || (buffer_bytes as usize) % MSGQ_580_PAGE_BYTES != 0 {
        return None;
    }
    let pages = (buffer_bytes as usize) / MSGQ_580_PAGE_BYTES;
    let hdr_bytes = 8usize.checked_add(pages.checked_mul(8)?)?;
    if out.len() < hdr_bytes {
        return None;
    }
    wr_u64_le(out, 0, 0);
    let mut i = 0usize;
    while i < pages {
        wr_u64_le(
            out,
            8 + i * 8,
            buffer_pa + (i as u64) * (MSGQ_580_PAGE_BYTES as u64),
        );
        i += 1;
    }
    Some(hdr_bytes)
}

/// 580.178.04 shared message-queue layout constants (`message_queue_cpu.c` + `msgq_priv.h`;
/// values reproduced by the C probe that runs the reference `msgq.c`).
pub const MSGQ_580_PAGE_BYTES: usize = 4096;
pub const MSGQ_580_CMDQ_BYTES: usize = 0x4_0000; // 256 KiB (1 header page + 63 x 4 KiB slots)
pub const MSGQ_580_STATQ_BYTES: usize = 0x4_0000; // 256 KiB (1 header page + 63 x 4 KiB slots)
pub const MSGQ_580_PT_PAGES: usize = 1;
pub const MSGQ_580_PT_BYTES: usize = MSGQ_580_PT_PAGES * MSGQ_580_PAGE_BYTES;
pub const MSGQ_580_TOTAL_PAGES: u32 = 1 + 64 + 64; // 129 pages
pub const MSGQ_580_SHARED_BYTES: usize = (MSGQ_580_TOTAL_PAGES as usize) * MSGQ_580_PAGE_BYTES; // 0x81000
pub const MSGQ_580_CMDQ_OFFSET: usize = MSGQ_580_PT_BYTES; // 0x1000
pub const MSGQ_580_STATQ_OFFSET: usize = MSGQ_580_PT_BYTES + MSGQ_580_CMDQ_BYTES; // 0x41000
pub const MSGQ_580_ENTRY_COUNT: u32 = 63;
pub const MSGQ_580_FLAGS_SWAP_RX: u32 = 1;
pub const MSGQ_580_TX_RX_HDR_OFF: usize = 32; // ALIGN_UP(sizeof(msgqTxHeader)=32, 16)
pub const MSGQ_580_ENTRY_OFF: usize = 4096;
/// `MSGQ_VERSION` (`msgq_priv.h`).
pub const MSGQ_580_VERSION: u32 = 0;
/// `sizeof(msgqRxHeader)`.
pub const MSGQ_580_RX_HDR_BYTES: usize = 4;
/// `GSP_MSG_QUEUE_ELEMENT_HDR_SIZE` (`offsetof(GSP_MSG_QUEUE_ELEMENT, rpc)`, C probe: `0x30`).
pub const MSGQ_580_ELEM_HDR_BYTES: usize = 0x30;
/// `sizeof(rpc_message_header_v)` (C probe: `0x20`).
pub const MSGQ_580_RPC_HDR_BYTES: usize = 0x20;
/// `GSP_MSG_QUEUE_ELEMENT_SIZE_MAX` = 16 x `GSP_MSG_QUEUE_ELEMENT_SIZE_MIN`.
pub const MSGQ_580_ELEMENT_MAX_BYTES: usize = 16 * MSGQ_580_PAGE_BYTES;
pub const MSGQ_580_ELEMENT_MAX_PAGES: u32 = 16;
/// `GSP_MSG_QUEUE_RPC_SIZE_MAX` (`0x10000 - 0x30`), which `_kgspConstructRpcObject` installs as
/// `pRpc->maxRpcSize`: the per-record limit `_issueRpcLarge` splits at.
pub const MSGQ_580_RPC_MAX_BYTES: usize = MSGQ_580_ELEMENT_MAX_BYTES - MSGQ_580_ELEM_HDR_BYTES;

#[inline]
fn wr_u16_le(dst: &mut [u8], off: usize, v: u16) {
    let b = v.to_le_bytes();
    dst[off] = core::hint::black_box(b[0]);
    dst[off + 1] = core::hint::black_box(b[1]);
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
fn rd_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from(rd_u32_le(buf, off)) | (u64::from(rd_u32_le(buf, off + 4)) << 32)
}

#[inline]
fn zero_slice(dst: &mut [u8]) {
    let (chunks, rem) = dst.as_chunks_mut::<8>();
    for c in chunks {
        *c = core::hint::black_box(0u64).to_ne_bytes();
    }
    for b in rem {
        *b = core::hint::black_box(0);
    }
}

#[inline]
fn copy_slice(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    let (d_chunks, d_rem) = dst[..n].as_chunks_mut::<8>();
    let (s_chunks, s_rem) = src[..n].as_chunks::<8>();
    for (d, s) in d_chunks.iter_mut().zip(s_chunks.iter()) {
        *d = core::hint::black_box(u64::from_ne_bytes(*s)).to_ne_bytes();
    }
    for (d, s) in d_rem.iter_mut().zip(s_rem.iter()) {
        *d = core::hint::black_box(*s);
    }
}

/// 580.178.04 `GSP_ARGUMENTS_CACHED` encoder (`RMARGS` Libos init region payload).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspArgumentsCached580 {
    pub shared_mem_phys_addr: u64,
    pub page_table_entry_count: u32,
    pub cmd_queue_offset: u64,
    pub stat_queue_offset: u64,
    pub gpu_instance: u32,
    pub dmem_stack: bool,
}

impl GspArgumentsCached580 {
    /// Values `kgspPopulateGspRmInitArgs(pGpu, pKernelGsp, NULL)` writes on a normal (non-resume)
    /// boot with no registry overrides: queue geometry from `GspMsgQueuesInit`, `srInitArguments`
    /// all zero, `bDmemStack = TRUE` (`RmGspStackPlacement` absent -> `_DEFAULT` (0) -> TRUE),
    /// `gpuInstance = pGpu->gpuInstance`, `profilerArgs` and `sysmemHeapArgs` zero (no profiler
    /// buffer is ever allocated in 580.178.04; `PDB_PROP_GPU_ZERO_FB` is false on dGPU).
    pub const fn stock_normal_boot(shared_mem_phys_addr: u64, gpu_instance: u32) -> Self {
        Self {
            shared_mem_phys_addr,
            page_table_entry_count: MSGQ_580_TOTAL_PAGES,
            cmd_queue_offset: MSGQ_580_CMDQ_OFFSET as u64,
            stat_queue_offset: MSGQ_580_STATQ_OFFSET as u64,
            gpu_instance,
            dmem_stack: true,
        }
    }

    pub fn write_le_bytes(&self, out: &mut [u8]) -> Option<usize> {
        if out.len() < GSP_ARGUMENTS_CACHED_580_BYTES {
            return None;
        }
        zero_slice(&mut out[..GSP_ARGUMENTS_CACHED_580_BYTES]);
        wr_u64_le(out, 0x00, self.shared_mem_phys_addr);
        wr_u32_le(out, 0x08, self.page_table_entry_count);
        wr_u64_le(out, 0x10, self.cmd_queue_offset);
        wr_u64_le(out, 0x18, self.stat_queue_offset);
        // 0x20 srInitArguments.oldLevel, 0x24 .flags, 0x28 .bInPMTransition: 0 on normal boot.
        wr_u32_le(out, 0x2c, self.gpu_instance);
        out[0x30] = core::hint::black_box(u8::from(self.dmem_stack));
        // 0x38/0x40 profilerArgs.{pa,size}, 0x48/0x50 sysmemHeapArgs.{pa,size}: 0.
        Some(GSP_ARGUMENTS_CACHED_580_BYTES)
    }
}

/// Hardware PCI & system parameters packed into 580.178.04 `GspSystemInfo` (`0x3a8` bytes).
///
/// Every field `rpcGspSetSystemInfo_v17_00` derives from host/PCI state is an input; fields that are
/// constant for a bare-metal x86-64 Linux host without vGPU/CC are written by the encoder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GspSystemInfo580Inputs {
    /// `gpuPhysAddr` = `nv->regs->cpu_address` (PCI BAR0).
    pub bar0_phys: u64,
    /// `gpuPhysFbAddr` = `nv->fb->cpu_address` (PCI BAR1).
    pub bar1_phys: u64,
    /// `gpuPhysInstAddr` = `nv->bars[NV_GPU_BAR_INDEX_IMEM]` (third memory BAR = PCI BAR3).
    pub bar2_phys: u64,
    pub domain: u32,
    pub bus: u32,
    /// `PCI_SLOT(devfn)`; stock `nv_encode_pci_info` packs `pci_info.slot` (no function number).
    pub slot: u32,
    pub vendor: u16,
    pub device: u16,
    pub subvendor: u16,
    pub subdevice: u16,
    pub revision: u8,
    /// `PDB_PROP_GPU_PRIMARY_DEVICE` (primary VGA via `IORESOURCE_ROM_SHADOW`, or UEFI console).
    pub is_primary: bool,
    /// `PDB_PROP_KBIF_64BIT_BAR0_SUPPORTED` (GA100: `NV_XVE_DBG_CYA_0` bit 19).
    pub bar0_64bit: bool,
    /// `PDB_PROP_KBIF_FLR_SUPPORTED` (`NV_XVE_DEVICE_CAPABILITY` bit 28 = PCIe DEVCAP.FLR).
    pub flr_supported: bool,
    /// `pcieConfigReg.linkCap`: the GPU's own PCIe LNKCAP.
    pub link_cap: u32,
    pub pci_config_mirror_base: u32,
    pub pci_config_mirror_size: u32,
    /// `os_get_max_user_va()` = `TASK_SIZE`; 0 selects [`MAX_USER_VA_X86_64_4LEVEL`].
    pub max_user_va: u64,
    /// `gpuClData.upstreamPort.addr.valid` (an upstream bridge was found).
    pub upstream_address_valid: bool,
    /// `PDB_PROP_GPU_BEHIND_BRIDGE`: root port differs from the immediate upstream port.
    pub gpu_behind_bridge: bool,
    /// `PDB_PROP_GPU_UPSTREAM_PORT_L0S_UNSUPPORTED` (only evaluated when behind a bridge).
    pub upstream_l0s_unsupported: bool,
    /// `PDB_PROP_GPU_UPSTREAM_PORT_L1_UNSUPPORTED` (only evaluated when behind a bridge).
    pub upstream_l1_unsupported: bool,
    /// `sriovState.totalVFs` (`kbifCacheVFInfo_TU102`: config `0xBD8` bits 31:16).
    pub total_vfs: u32,
    /// `sriovState.firstVFOffset` (config `0xBE0` bits 15:0).
    pub first_vf_offset: u32,
    /// `sriovState.firstVFBarAddress[0..3]` (config `0xBF0`, `0xBF4/0xBF8`, `0xBFC/0xC00`).
    pub vf_bar0: u64,
    pub vf_bar1: u64,
    pub vf_bar2: u64,
    pub vf_bar1_64bit: bool,
    pub vf_bar2_64bit: bool,
    /// `notifyOpSharedSurfacePhysAddr`: one zeroed sysmem page (`_kgspAllocNotifyOpSharedSurface`,
    /// allocated on every GSP-RM boot). 0 only if there is none, which GSP-RM does not accept.
    pub notify_op_surface_pa: u64,
    /// `sysTimerOffsetNs` (`+0x350`): GH100+ host-to-PTIMER wall-clock offset (0 on GA100).
    pub sys_timer_offset_ns: u64,
    /// `bClockBoostSupported` (`+0x390`): true when FSP clock boost capability is present.
    pub clock_boost_supported: bool,
    /// `hypervisorType` (`+0x344`): `None` defaults to `OS_HYPERVISOR_UNKNOWN_580` (`4`).
    pub hypervisor_type: Option<u32>,
    /// `bIsPassthru` (`+0x34a`): true when running as PCI passthrough guest under a hypervisor.
    pub is_passthru: bool,
    /// Host bridge PCI vendor/device IDs (`0000:00:00.0`, `FHBBusInfo`).
    pub fhb_vendor: u16,
    pub fhb_device: u16,
    /// `PDB_PROP_CL_PCIE_FORCE_GEN2_ENABLE` (`CL_FLAGS` bit 19, from `RmForceEnableGen2=1`).
    pub cl_force_gen2_enable: bool,
}

/// Encodes `GspSystemInfo` exactly as `rpcGspSetSystemInfo_v17_00` fills it for a bare-metal x86-64
/// Linux host (no vGPU, no CC, no display, GA100). Offsets are from the C layout probe.
#[inline(never)]
pub fn encode_gsp_system_info_580(inp: &GspSystemInfo580Inputs, out: &mut [u8]) -> Option<usize> {
    if out.len() < GSP_SYSTEM_INFO_580_BYTES {
        return None;
    }
    zero_slice(&mut out[..GSP_SYSTEM_INFO_580_BYTES]);
    let dbdf = (u64::from(inp.domain) << 32)
        | (u64::from(inp.bus & 0xff) << 8)
        | u64::from(inp.slot & 0xff);
    let pci_dev_id = (u32::from(inp.device) << 16) | u32::from(inp.vendor);
    let pci_subdev_id = (u32::from(inp.subdevice) << 16) | u32::from(inp.subvendor);
    let max_user_va = if inp.max_user_va != 0 {
        inp.max_user_va
    } else {
        MAX_USER_VA_X86_64_4LEVEL
    };

    wr_u64_le(out, 0x000, inp.bar0_phys); // gpuPhysAddr
    wr_u64_le(out, 0x008, inp.bar1_phys); // gpuPhysFbAddr
    wr_u64_le(out, 0x010, inp.bar2_phys); // gpuPhysInstAddr
    // 0x018 gpuPhysIoAddr: Linux never sets gpuAttachArg->ioPhysAddr -> 0.
    wr_u64_le(out, 0x020, dbdf); // nvDomainBusDeviceFunc
    // 0x028 simAccessBufPhysAddr: simulation only -> 0.
    wr_u64_le(out, 0x030, inp.notify_op_surface_pa); // notifyOpSharedSurfacePhysAddr
    // 0x038 pcieAtomicsOpMask (GA100 kbifProbePcieReqAtomicCaps is a stub), 0x040 consoleMemSize: 0.
    wr_u64_le(out, 0x048, max_user_va); // maxUserVa
    wr_u32_le(out, 0x050, inp.pci_config_mirror_base);
    wr_u32_le(out, 0x054, inp.pci_config_mirror_size);
    wr_u32_le(out, 0x058, pci_dev_id); // PCIDeviceID
    wr_u32_le(out, 0x05c, pci_subdev_id); // PCISubDeviceID
    wr_u32_le(out, 0x060, u32::from(inp.revision)); // PCIRevisionID
    // 0x064 pcieAtomicsCplDeviceCapMask: 0 on GA100.
    out[0x068] = core::hint::black_box(OOR_ARCH_X86_64);
    // 0x070 clPdbProperties, 0x078 Chipset, 0x08a FHBBusInfo, 0x094 chipsetIDInfo:
    // forward RmForceEnableGen2=1 as PCIE_CONFIG_ACCESSIBLE | PCIE_FORCE_GEN2_ENABLE when set.
    if inp.cl_force_gen2_enable {
        wr_u64_le(out, 0x070, (1u64 << 0) | (1u64 << 19));
    }
    out[0x07c] = core::hint::black_box(u8::from(inp.gpu_behind_bridge));
    out[0x07d] = core::hint::black_box(u8::from(inp.flr_supported));
    out[0x07e] = core::hint::black_box(u8::from(inp.bar0_64bit));
    // 0x07f bMnocAvailable, 0x080 chipsetL1ssEnable: 0.
    out[0x084] = core::hint::black_box(u8::from(inp.upstream_l0s_unsupported));
    out[0x085] = core::hint::black_box(u8::from(inp.upstream_l1_unsupported));
    // 0x086 bUpstreamL1PorSupported (Lynnfield root ports only), 0x087, 0x088 bSystemHasMux: 0.
    out[0x089] = core::hint::black_box(u8::from(inp.upstream_address_valid));
    // 0x0a0 acpiMethodData as _acpiCacheMethodData leaves it on a GPU without _DOD/JT/NVOP methods:
    // bValid = TRUE, every method status a failure, DOD acpiIdListLen preset to sizeof(acpiIdList).
    out[0x0a0] = core::hint::black_box(1); // bValid
    wr_u32_le(out, 0x0a4, NV_ERR_NOT_SUPPORTED_580); // dodMethodData.status
    wr_u32_le(out, 0x0a8, 64); // dodMethodData.acpiIdListLen
    wr_u32_le(out, 0x0ec, NV_ERR_NOT_SUPPORTED_580); // jtMethodData.status
    wr_u32_le(out, 0x33c, NV_ERR_NOT_SUPPORTED_580); // capsMethodData.status
    wr_u32_le(
        out,
        0x344,
        inp.hypervisor_type.unwrap_or(OS_HYPERVISOR_UNKNOWN_580),
    ); // hypervisorType
    // 0x348 virtualConfigBits: 0.
    out[0x34a] = core::hint::black_box(u8::from(inp.is_passthru)); // bIsPassthru
    wr_u64_le(out, 0x350, inp.sys_timer_offset_ns); // sysTimerOffsetNs (GH100+)
    wr_u32_le(out, 0x358, inp.total_vfs); // gspVFInfo.totalVFs
    wr_u32_le(out, 0x35c, inp.first_vf_offset); // gspVFInfo.firstVFOffset
    wr_u64_le(out, 0x360, inp.vf_bar0); // gspVFInfo.FirstVFBar0Address
    wr_u64_le(out, 0x368, inp.vf_bar1); // gspVFInfo.FirstVFBar1Address
    wr_u64_le(out, 0x370, inp.vf_bar2); // gspVFInfo.FirstVFBar2Address
    // 0x378 b64bitBar0: kbifCacheVFInfo_TU102 never sets it.
    out[0x379] = core::hint::black_box(u8::from(inp.vf_bar1_64bit));
    out[0x37a] = core::hint::black_box(u8::from(inp.vf_bar2_64bit));
    out[0x380] = core::hint::black_box(u8::from(inp.is_primary));
    wr_u32_le(out, 0x384, inp.link_cap); // pcieConfigReg.linkCap
    out[0x390] = core::hint::black_box(u8::from(inp.clock_boost_supported)); // bClockBoostSupported
    wr_u64_le(out, 0x398, 4096); // hostPageSize
    Some(GSP_SYSTEM_INFO_580_BYTES)
}

/// Initializes the 580.178.04 shared coherent DMA message-queue area (`0x81000` bytes) exactly as
/// `GspMsgQueuesInit` + `msgqTxCreate(cmdq, 0x40000, 0x1000, 4, 12, MSGQ_FLAGS_SWAP_RX)` leave it.
/// `shared_base_dma` must be the bus address of a physically contiguous allocation (the PTE array
/// is written as `base + i * 4 KiB`).
pub fn init_shared_msgq_580(shared_buf: &mut [u8], shared_base_dma: u64) -> bool {
    if shared_buf.len() < MSGQ_580_SHARED_BYTES {
        return false;
    }
    zero_slice(&mut shared_buf[..MSGQ_580_SHARED_BYTES]);
    let mut p = 0u32;
    while p < MSGQ_580_TOTAL_PAGES {
        wr_u64_le(
            shared_buf,
            (p as usize) * 8,
            shared_base_dma + u64::from(p) * (MSGQ_580_PAGE_BYTES as u64),
        );
        p += 1;
    }
    let h = MSGQ_580_CMDQ_OFFSET;
    wr_u32_le(shared_buf, h + 0x00, MSGQ_580_VERSION);
    wr_u32_le(shared_buf, h + 0x04, MSGQ_580_CMDQ_BYTES as u32);
    wr_u32_le(shared_buf, h + 0x08, MSGQ_580_PAGE_BYTES as u32);
    wr_u32_le(shared_buf, h + 0x0c, MSGQ_580_ENTRY_COUNT);
    wr_u32_le(shared_buf, h + 0x10, 0);
    wr_u32_le(shared_buf, h + 0x14, MSGQ_580_FLAGS_SWAP_RX);
    wr_u32_le(shared_buf, h + 0x18, MSGQ_580_TX_RX_HDR_OFF as u32);
    wr_u32_le(shared_buf, h + 0x1c, MSGQ_580_ENTRY_OFF as u32);
    wr_u32_le(shared_buf, h + MSGQ_580_TX_RX_HDR_OFF, 0);
    true
}

/// GSP-owned status queue geometry accepted by `msgqRxLink`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatQueue580 {
    pub rx_hdr_off: usize,
    pub entry_off: usize,
    pub msg_count: u32,
    /// `rxSwapped`: both sides set `MSGQ_FLAGS_SWAP_RX` (our cmdq always does).
    pub swapped: bool,
}

/// Validates the GSP-written status-queue `msgqTxHeader` exactly like
/// `msgqRxLink(hQueue, pStatusQueue, 0x40000, GSP_MSG_QUEUE_ELEMENT_SIZE_MIN)`, returning the same
/// negative codes (`-6` .. `-10`). Stock `GspStatusQueueInit` retries this for up to 4 s after the
/// GSP core starts; `-7` (size 0) is the normal "GSP has not created its queue yet" result.
/// Two extra checks (`-10`) keep the derived offsets inside the buffer; stock trusts them.
pub fn msgq_580_statq_link(shared_buf: &[u8]) -> Result<StatQueue580, i32> {
    if shared_buf.len() < MSGQ_580_SHARED_BYTES {
        return Err(-5);
    }
    let s = MSGQ_580_STATQ_OFFSET;
    let version = rd_u32_le(shared_buf, s);
    let size = rd_u32_le(shared_buf, s + 0x04);
    let msg_size = rd_u32_le(shared_buf, s + 0x08);
    let msg_count = rd_u32_le(shared_buf, s + 0x0c);
    let flags = rd_u32_le(shared_buf, s + 0x14);
    let rx_hdr_off = rd_u32_le(shared_buf, s + 0x18);
    let entry_off = rd_u32_le(shared_buf, s + 0x1c);
    if (MSGQ_580_STATQ_BYTES as u64) < u64::from(entry_off) + (MSGQ_580_PAGE_BYTES as u64) {
        return Err(-6);
    }
    if size as usize != MSGQ_580_STATQ_BYTES {
        return Err(-7);
    }
    if msg_size as usize != MSGQ_580_PAGE_BYTES {
        return Err(-8);
    }
    if version != MSGQ_580_VERSION {
        return Err(-9);
    }
    if (rx_hdr_off as usize) < 32
        || (entry_off as usize) < MSGQ_580_TX_RX_HDR_OFF + MSGQ_580_RX_HDR_BYTES
        || msg_count != (size - entry_off) / msg_size
    {
        return Err(-10);
    }
    if rx_hdr_off % 4 != 0 || rx_hdr_off as usize + MSGQ_580_RX_HDR_BYTES > MSGQ_580_STATQ_BYTES {
        return Err(-10);
    }
    Ok(StatQueue580 {
        rx_hdr_off: rx_hdr_off as usize,
        entry_off: entry_off as usize,
        msg_count,
        swapped: (flags & MSGQ_580_FLAGS_SWAP_RX) != 0,
    })
}

/// Offset of the word holding GSP's read pointer into our command queue (`pReadIncoming`).
/// Before the status queue links, and when it is not swapped, that is our own cmdq `msgqRxHeader`;
/// after a swapped link it is the GSP status queue's `msgqRxHeader`.
fn msgq_580_cmdq_read_ptr_off(shared_buf: &[u8]) -> usize {
    match msgq_580_statq_link(shared_buf) {
        Ok(st) if st.swapped => MSGQ_580_STATQ_OFFSET + st.rx_hdr_off,
        _ => MSGQ_580_CMDQ_OFFSET + MSGQ_580_TX_RX_HDR_OFF,
    }
}

/// Offset of the word where we publish our status-queue read pointer (`pReadOutgoing`).
fn msgq_580_statq_read_ptr_off(st: &StatQueue580) -> usize {
    if st.swapped {
        MSGQ_580_CMDQ_OFFSET + MSGQ_580_TX_RX_HDR_OFF
    } else {
        MSGQ_580_STATQ_OFFSET + st.rx_hdr_off
    }
}

/// `msgqTxGetFreeSpace`: free command-queue slots (`readPtr + msgCount - writePtr - 1`, mod
/// `msgCount`), 0 when GSP's read pointer is out of range.
pub fn msgq_580_tx_free(shared_buf: &[u8]) -> u32 {
    if shared_buf.len() < MSGQ_580_SHARED_BYTES {
        return 0;
    }
    let read_ptr = rd_u32_le(shared_buf, msgq_580_cmdq_read_ptr_off(shared_buf));
    let write_ptr = rd_u32_le(shared_buf, MSGQ_580_CMDQ_OFFSET + 0x10);
    if read_ptr >= MSGQ_580_ENTRY_COUNT || write_ptr >= MSGQ_580_ENTRY_COUNT {
        return 0;
    }
    let mut free = read_ptr + MSGQ_580_ENTRY_COUNT - write_ptr - 1;
    if free >= MSGQ_580_ENTRY_COUNT {
        free -= MSGQ_580_ENTRY_COUNT;
    }
    free
}

#[inline]
fn msgq_580_cmdq_slot_off(write_ptr: u32, i: u32) -> usize {
    let slot = (write_ptr + i) % MSGQ_580_ENTRY_COUNT;
    MSGQ_580_CMDQ_OFFSET + MSGQ_580_ENTRY_OFF + (slot as usize) * MSGQ_580_PAGE_BYTES
}

/// Copies the part of the logical segment `[seg_start, seg_start + seg.len())` that falls inside
/// the page covering logical bytes `[page_lo, page_lo + 4096)`.
#[inline]
fn msgq_580_copy_segment(page: &mut [u8], page_lo: usize, seg_start: usize, seg: &[u8]) {
    let seg_end = seg_start + seg.len();
    let page_hi = page_lo + MSGQ_580_PAGE_BYTES;
    let lo = if seg_start > page_lo { seg_start } else { page_lo };
    let hi = if seg_end < page_hi { seg_end } else { page_hi };
    if lo >= hi {
        return;
    }
    copy_slice(
        &mut page[lo - page_lo..hi - page_lo],
        &seg[lo - seg_start..hi - seg_start],
    );
}

/// Builds one `GSP_MSG_QUEUE_ELEMENT` directly in the command-queue slots and submits it, matching
/// `GspMsgQueueSendCommand` + `msgqTxGetWriteBuffer`/`msgqTxSubmitBuffers`:
/// `msgLen = 0x30 + rpc.length`, `seqNum = seq_num`, `elemCount = ceil(msgLen / 4 KiB)`,
/// `checkSum` = 64-bit XOR fold over `msgLen` rounded up to 8 with zero padding, elements written
/// one 4 KiB slot at a time with wrap, store fence, then `writePtr` advanced.
///
/// `rpc_hdr` is the 32-byte `rpc_message_header_v`; its `length` must be `0x20 + payload.len()`.
/// Returns the new `writePtr`, or `None` for a bad length or when fewer than `elemCount` slots are
/// free (stock returns `NV_ERR_BUSY_RETRY` after a 1 s wait; callers retry).
/// Variant of [`msgq_580_tx_push_rpc`] that concatenates two payload slices (`head` then `tail`)
/// directly into the command-queue slots without requiring a contiguous staging buffer.
#[inline(never)]
pub fn msgq_580_tx_push_rpc_parts(
    shared_buf: &mut [u8],
    seq_num: u32,
    rpc_hdr: &[u8],
    head: &[u8],
    tail: &[u8],
) -> Option<u32> {
    if shared_buf.len() < MSGQ_580_SHARED_BYTES || rpc_hdr.len() != MSGQ_580_RPC_HDR_BYTES {
        return None;
    }
    let payload_len = head.len().checked_add(tail.len())?;
    let rpc_len = MSGQ_580_RPC_HDR_BYTES.checked_add(payload_len)?;
    if rd_u32_le(rpc_hdr, 8) as usize != rpc_len {
        return None;
    }
    let msg_len = MSGQ_580_ELEM_HDR_BYTES.checked_add(rpc_len)?;
    if msg_len > MSGQ_580_ELEMENT_MAX_BYTES {
        return None;
    }
    let elem_count = msg_len.div_ceil(MSGQ_580_PAGE_BYTES) as u32;
    if elem_count > msgq_580_tx_free(shared_buf) {
        return None;
    }
    let write_ptr = rd_u32_le(shared_buf, MSGQ_580_CMDQ_OFFSET + 0x10);
    let body_start = MSGQ_580_ELEM_HDR_BYTES + MSGQ_580_RPC_HDR_BYTES;
    let padded = (msg_len + 7) & !7;
    let mut i = 0u32;
    while i < elem_count {
        let off = msgq_580_cmdq_slot_off(write_ptr, i);
        let page = &mut shared_buf[off..off + MSGQ_580_PAGE_BYTES];
        let page_lo = (i as usize) * MSGQ_580_PAGE_BYTES;
        // Zero only the fixed header slots (authTag/aad/checkSum/reserved) and the 0..7 byte
        // checksum alignment pad past msg_len (matching stock message_queue_cpu.c:478-483),
        // rather than zeroing all 4096 bytes of every TX page on small RPCs.
        if i == 0 {
            zero_slice(&mut page[0x00..0x24]);
            wr_u32_le(page, 0x24, seq_num);
            wr_u32_le(page, 0x28, elem_count);
            wr_u32_le(page, 0x2c, 0);
        }
        msgq_580_copy_segment(page, page_lo, MSGQ_580_ELEM_HDR_BYTES, rpc_hdr);
        msgq_580_copy_segment(page, page_lo, body_start, head);
        msgq_580_copy_segment(page, page_lo, body_start + head.len(), tail);
        if i + 1 == elem_count && padded > msg_len {
            let pad_lo = msg_len - page_lo;
            let pad_hi = padded - page_lo;
            zero_slice(&mut page[pad_lo..pad_hi]);
        }
        i += 1;
    }
    // _checkSum32 over msgLen: XOR of every u64 word starting below msgLen (the pad is zero).
    let mut acc = 0u64;
    let mut lo = 0usize;
    let mut j = 0u32;
    while lo < padded {
        let off = msgq_580_cmdq_slot_off(write_ptr, j);
        let n = if padded - lo < MSGQ_580_PAGE_BYTES {
            padded - lo
        } else {
            MSGQ_580_PAGE_BYTES
        };
        let mut k = 0usize;
        while k < n {
            acc ^= rd_u64_le(shared_buf, off + k);
            k += 8;
        }
        lo += MSGQ_580_PAGE_BYTES;
        j += 1;
    }
    let csum = (acc as u32) ^ ((acc >> 32) as u32);
    let first = msgq_580_cmdq_slot_off(write_ptr, 0);
    wr_u32_le(shared_buf, first + 0x20, csum);
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    let new_write_ptr = (write_ptr + elem_count) % MSGQ_580_ENTRY_COUNT;
    wr_u32_le(shared_buf, MSGQ_580_CMDQ_OFFSET + 0x10, new_write_ptr);
    Some(new_write_ptr)
}

#[inline(never)]
pub fn msgq_580_tx_push_rpc(
    shared_buf: &mut [u8],
    seq_num: u32,
    rpc_hdr: &[u8],
    payload: &[u8],
) -> Option<u32> {
    msgq_580_tx_push_rpc_parts(shared_buf, seq_num, rpc_hdr, payload, &[])
}

/// Pushes a pre-framed `GSP_MSG_QUEUE_ELEMENT` (header, checksum and padding already applied by
/// the caller) into the command queue and advances `writePtr`. Prefer [`msgq_580_tx_push_rpc`],
/// which frames in place and has no staging-buffer size limit.
pub fn msgq_580_tx_push(shared_buf: &mut [u8], elem_bytes: &[u8]) -> Option<u32> {
    if shared_buf.len() < MSGQ_580_SHARED_BYTES
        || elem_bytes.is_empty()
        || elem_bytes.len() > MSGQ_580_ELEMENT_MAX_BYTES
    {
        return None;
    }
    let pages = elem_bytes.len().div_ceil(MSGQ_580_PAGE_BYTES) as u32;
    if pages > msgq_580_tx_free(shared_buf) {
        return None;
    }
    let write_ptr = rd_u32_le(shared_buf, MSGQ_580_CMDQ_OFFSET + 0x10);
    let mut rem = elem_bytes;
    let mut i = 0u32;
    while !rem.is_empty() {
        let off = msgq_580_cmdq_slot_off(write_ptr, i);
        let chunk = rem.len().min(MSGQ_580_PAGE_BYTES);
        copy_slice(&mut shared_buf[off..off + chunk], &rem[..chunk]);
        if chunk < MSGQ_580_PAGE_BYTES {
            zero_slice(&mut shared_buf[off + chunk..off + MSGQ_580_PAGE_BYTES]);
        }
        rem = &rem[chunk..];
        i += 1;
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    let new_write_ptr = (write_ptr + pages) % MSGQ_580_ENTRY_COUNT;
    wr_u32_le(shared_buf, MSGQ_580_CMDQ_OFFSET + 0x10, new_write_ptr);
    Some(new_write_ptr)
}

/// Pops one `GSP_MSG_QUEUE_ELEMENT` (all of its 4 KiB elements, unwrapped) from the GSP status
/// queue into `out`, following `GspMsgQueueReceiveStatus` + `msgqRx*`:
/// - `Ok(None)` while the status queue does not pass [`msgq_580_statq_link`] (stock keeps retrying
///   `msgqRxLink`), when GSP's `writePtr` is out of range (`msgqRxGetReadAvailable` returns 0), when
///   nothing is pending, or when fewer elements than `elemCount` are visible yet.
/// - `Err(())` for a corrupt element count (0 or > 16), an out-of-range read pointer, or `out`
///   shorter than `elemCount * 4 KiB`; nothing is consumed in that case.
/// - `Ok(Some(n))` after copying `n = elemCount * 4 KiB` bytes and publishing the new read pointer
///   (stock marks the elements consumed even when checksum/sequence validation later fails; the
///   caller validates with `unpack_message`).
#[inline(never)]
pub fn msgq_580_rx_pop(shared_buf: &mut [u8], out: &mut [u8]) -> Result<Option<usize>, ()> {
    if shared_buf.len() < MSGQ_580_SHARED_BYTES {
        return Err(());
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
    let st = match msgq_580_statq_link(shared_buf) {
        Ok(st) => st,
        Err(_) => return Ok(None),
    };
    let rp_off = msgq_580_statq_read_ptr_off(&st);
    let read_ptr = rd_u32_le(shared_buf, rp_off);
    if read_ptr >= st.msg_count {
        return Err(());
    }
    let write_ptr = rd_u32_le(shared_buf, MSGQ_580_STATQ_OFFSET + 0x10);
    if write_ptr >= st.msg_count {
        return Ok(None);
    }
    let mut avail = write_ptr + st.msg_count - read_ptr;
    if avail >= st.msg_count {
        avail -= st.msg_count;
    }
    if avail == 0 {
        return Ok(None);
    }
    // Order the observed writePtr before reading elem_count or payload slots from the ring.
    core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
    let entries_base = MSGQ_580_STATQ_OFFSET + st.entry_off;
    let first_off = entries_base + (read_ptr as usize) * MSGQ_580_PAGE_BYTES;
    let elem_count = rd_u32_le(shared_buf, first_off + 0x28);
    if elem_count == 0 || elem_count > MSGQ_580_ELEMENT_MAX_PAGES {
        return Err(());
    }
    if elem_count > avail {
        return Ok(None);
    }
    let total_bytes = (elem_count as usize) * MSGQ_580_PAGE_BYTES;
    if total_bytes > out.len() {
        return Err(());
    }
    let mut slot = read_ptr;
    let mut dst_off = 0usize;
    let mut i = 0u32;
    while i < elem_count {
        let src_off = entries_base + (slot as usize) * MSGQ_580_PAGE_BYTES;
        copy_slice(
            &mut out[dst_off..dst_off + MSGQ_580_PAGE_BYTES],
            &shared_buf[src_off..src_off + MSGQ_580_PAGE_BYTES],
        );
        dst_off += MSGQ_580_PAGE_BYTES;
        slot += 1;
        if slot >= st.msg_count {
            slot -= st.msg_count;
        }
        i += 1;
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    wr_u32_le(shared_buf, rp_off, slot);
    Ok(Some(total_bytes))
}

// -----------------------------------------------------------------------------
// 615.71.09 GSP boot arguments (`GSP_ARGUMENTS_CACHED`) and Message Queue v2.0
// -----------------------------------------------------------------------------

/// `sizeof(GSP_ARGUMENTS_CACHED)` in 615.71.09 (`gsp_init_args.h`).
pub const GSP_ARGUMENTS_CACHED_615_BYTES: usize = 184;
/// `sizeof(MESSAGE_QUEUE_INIT_ARGUMENTS)` in 615.71.09 (`gsp_init_args.h`).
pub const MESSAGE_QUEUE_INIT_ARGUMENTS_615_BYTES: usize = 64;
/// `sizeof(GSP_SR_INIT_ARGUMENTS)` in 615.71.09 (`gsp_init_args.h`).
pub const GSP_SR_INIT_ARGUMENTS_615_BYTES: usize = 16;

/// `GSP_ARGUMENTS_MAGIC_VALUE` (`gsp_init_args.h`): little-endian `"GSP "`.
pub const GSP_ARGUMENTS_MAGIC_615: u32 = 0x2050_5347;
/// `GSP_ARGUMENTS_FLAG_IN_PM_TRANSITION` (bit 0).
pub const GSP_ARGUMENTS_FLAG_IN_PM_TRANSITION: u64 = 0x01;
/// `GSP_ARGUMENTS_FLAG_STACK_IN_DMEM` (bit 1, set on normal GA100 boot without paging).
pub const GSP_ARGUMENTS_FLAG_STACK_IN_DMEM: u64 = 0x02;
/// `GSP_ARGUMENTS_FLAG_RECOVERY_MARGIN_PRESENT` (bit 2).
pub const GSP_ARGUMENTS_FLAG_RECOVERY_MARGIN_PRESENT: u64 = 0x04;
/// `GSP_ARGUMENTS_FLAG_SCAN_RECOVERY_MARGIN` (bit 3).
pub const GSP_ARGUMENTS_FLAG_SCAN_RECOVERY_MARGIN: u64 = 0x08;

/// `MSGQ_VERSION_MAJOR` / `MSGQ_VERSION_MINOR` (`msgq_priv.h`, 615.71.09).
pub const MSGQ_615_VERSION_MAJOR: u16 = 2;
pub const MSGQ_615_VERSION_MINOR: u16 = 0;
/// `sizeof(msgqTxHeader)` in 615.71.09 (`msgq_priv.h`).
pub const MSGQ_615_TX_HDR_BYTES: usize = 32;
pub const MSGQ_615_PAGE_BYTES: usize = 4096;
pub const MSGQ_615_CMDQ_BYTES: usize = 0x4_0000;
pub const MSGQ_615_STATQ_BYTES: usize = 0x4_0000;
pub const MSGQ_615_CMDQ_OFFSET: usize = 0x1000;
pub const MSGQ_615_STATQ_OFFSET: usize = 0x4_1000;
pub const MSGQ_615_SHARED_BYTES: usize = 0x8_1000;
pub const MSGQ_615_TOTAL_PAGES: u32 = (MSGQ_615_SHARED_BYTES / MSGQ_615_PAGE_BYTES) as u32;
pub const MSGQ_615_ENTRY_OFF: usize = 0x1000;
pub const MSGQ_615_ENTRY_COUNT: u32 = 63;
pub const MSGQ_615_ELEMENT_MAX_PAGES: u32 = 16;
pub const MSGQ_615_ELEMENT_MAX_BYTES: usize =
    (MSGQ_615_ELEMENT_MAX_PAGES as usize) * MSGQ_615_PAGE_BYTES;
/// `GSP_MSG_QUEUE_ELEMENT_SIZE_NO_ENCRYPTION` (`message_queue_priv.h`, 615.71.09).
pub const MSGQ_615_HDR_BYTES_NO_ENC: usize = 24;
/// `GSP_MSG_QUEUE_ELEMENT_SIZE_WITH_ENCRYPTION` (`message_queue_priv.h`, 615.71.09).
pub const MSGQ_615_HDR_BYTES_WITH_ENC: usize = 40;
/// `GSP_MSG_QUEUE_HEADER_ALIGN` (4 -> 16 B) and `GSP_MSG_QUEUE_ELEMENT_ALIGN` (12 -> 4 KiB).
pub const MSGQ_615_HEADER_ALIGN: u32 = 4;
pub const MSGQ_615_ELEMENT_ALIGN: u32 = 12;

/// GA100/TU102 BAR0 registers carrying MSGQ v2.0 monotonic 32-bit head/tail counters (`dev_gsp.h`).
pub const NV_PGSP_QUEUE_HEAD_0: u32 = 0x0011_0c00;
pub const NV_PGSP_QUEUE_TAIL_0: u32 = 0x0011_0c04;
pub const NV_PGSP_MSGQ_HEAD_0: u32 = 0x0011_0c80;
pub const NV_PGSP_MSGQ_TAIL_0: u32 = 0x0011_0c84;

/// MCTP / NVDM header constants in `GSP_MSG_QUEUE_ELEMENT` (`mctp_format.h`, `nvdm_format.h`).
pub const MCTP_MAGIC_615: u32 = 0x4d43_5450;
pub const MCTP_MAGIC_SEEN_615: u32 = 0x5345_454e;
pub const MCTP_HEADER_SINGLE_615: u32 = 0xc000_0001;
pub const NVDM_HEADER_BASE_615: u32 = 0x0010_de7e;

/// 615.71.09 `GSP_ARGUMENTS_CACHED` (`184` bytes = `0xb8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspArgumentsCached615 {
    pub flags: u64,
    pub mq_flags: u64,
    pub shared_mem_phys_addr: u64,
    pub cmd_queue_offset: u64,
    pub stat_queue_offset: u64,
    pub queue_element_hdr_size: u32,
    pub queue_element_size_min: u32,
    pub queue_element_size_max: u32,
    pub queue_header_align: u32,
    pub queue_element_align: u32,
    pub page_table_entry_count: u32,
    pub gpu_instance: u32,
    pub bindata_radix3_pa: u64,
    pub bindata_size: u64,
}

impl GspArgumentsCached615 {
    /// Values `kgspPopulateGspRmInitArgs` + `_getMsgQueueParams` write on a normal bare-metal
    /// GA100 non-CC boot in 615.71.09, passing `ucodes_tu10x.bin` via `bindataArgs`.
    pub const fn stock_normal_boot(
        shared_mem_phys_addr: u64,
        gpu_instance: u32,
        bindata_radix3_pa: u64,
        bindata_size: u64,
    ) -> Self {
        Self {
            flags: GSP_ARGUMENTS_FLAG_STACK_IN_DMEM,
            mq_flags: 0,
            shared_mem_phys_addr,
            cmd_queue_offset: MSGQ_615_CMDQ_OFFSET as u64,
            stat_queue_offset: MSGQ_615_STATQ_OFFSET as u64,
            queue_element_hdr_size: MSGQ_615_HDR_BYTES_NO_ENC as u32,
            queue_element_size_min: MSGQ_615_PAGE_BYTES as u32,
            queue_element_size_max: MSGQ_615_ELEMENT_MAX_BYTES as u32,
            queue_header_align: MSGQ_615_HEADER_ALIGN,
            queue_element_align: MSGQ_615_ELEMENT_ALIGN,
            page_table_entry_count: MSGQ_615_TOTAL_PAGES,
            gpu_instance,
            bindata_radix3_pa,
            bindata_size,
        }
    }

    /// Encodes the exact 184-byte little-endian `GSP_ARGUMENTS_CACHED` struct matching 615.71.09.
    pub fn write_le_bytes(&self, out: &mut [u8]) -> Option<usize> {
        if out.len() < GSP_ARGUMENTS_CACHED_615_BYTES {
            return None;
        }
        zero_slice(&mut out[..GSP_ARGUMENTS_CACHED_615_BYTES]);
        wr_u32_le(out, 0x00, GSP_ARGUMENTS_MAGIC_615);
        wr_u16_le(out, 0x04, GSP_ARGUMENTS_CACHED_615_BYTES as u16);
        // 0x06 reserved[2] = 0
        wr_u64_le(out, 0x08, self.flags);
        // 0x10..0x50 MESSAGE_QUEUE_INIT_ARGUMENTS (64 B)
        wr_u64_le(out, 0x10, self.mq_flags);
        wr_u64_le(out, 0x18, self.shared_mem_phys_addr);
        wr_u64_le(out, 0x20, self.cmd_queue_offset);
        wr_u64_le(out, 0x28, self.stat_queue_offset);
        wr_u32_le(out, 0x30, self.queue_element_hdr_size);
        wr_u32_le(out, 0x34, self.queue_element_size_min);
        wr_u32_le(out, 0x38, self.queue_element_size_max);
        wr_u32_le(out, 0x3c, self.queue_header_align);
        wr_u32_le(out, 0x40, self.queue_element_align);
        wr_u32_le(out, 0x44, self.page_table_entry_count);
        // 0x48..0x50 MESSAGE_QUEUE_INIT_ARGUMENTS.reserved[8] = 0
        // 0x50..0x60 GSP_SR_INIT_ARGUMENTS (16 B) = 0 on normal boot
        // 0x60..0x64 reserved2[4] = 0
        wr_u32_le(out, 0x64, self.gpu_instance);
        // 0x68..0x78 profilerArgs, 0x78..0x88 sysmemHeapArgs, 0x88..0x98 rmStateMonitorBufferArgs = 0
        wr_u64_le(out, 0x98, self.bindata_radix3_pa);
        wr_u64_le(out, 0xa0, self.bindata_size);
        // 0xa8..0xb8 vbiosOverrideArgs = 0
        Some(GSP_ARGUMENTS_CACHED_615_BYTES)
    }
}

/// Initializes the 615.71.09 shared coherent DMA message-queue buffer (`0x81000` bytes) with the
/// 129-entry page table and v2.0 command-queue `msgqTxHeader` at offset `0x1000`.
/// Caller must also write `0` to `NV_PGSP_QUEUE_HEAD_0` (`0x110c00`) after a store fence.
pub fn init_shared_msgq_615(shared_buf: &mut [u8], shared_base_dma: u64) -> bool {
    if shared_buf.len() < MSGQ_615_SHARED_BYTES {
        return false;
    }
    zero_slice(&mut shared_buf[..MSGQ_615_SHARED_BYTES]);
    let mut p = 0u32;
    while p < MSGQ_615_TOTAL_PAGES {
        wr_u64_le(
            shared_buf,
            (p as usize) * 8,
            shared_base_dma + u64::from(p) * (MSGQ_615_PAGE_BYTES as u64),
        );
        p += 1;
    }
    let h = MSGQ_615_CMDQ_OFFSET;
    wr_u16_le(shared_buf, h + 0x00, MSGQ_615_VERSION_MAJOR);
    wr_u16_le(shared_buf, h + 0x02, MSGQ_615_VERSION_MINOR);
    wr_u32_le(shared_buf, h + 0x04, MSGQ_615_CMDQ_BYTES as u32);
    wr_u32_le(shared_buf, h + 0x08, MSGQ_615_PAGE_BYTES as u32);
    wr_u32_le(shared_buf, h + 0x0c, MSGQ_615_ENTRY_COUNT);
    wr_u32_le(shared_buf, h + 0x10, MSGQ_615_ENTRY_OFF as u32);
    // 0x14..0x20 reserved[3] = 0
    true
}

/// Validated 615.71.09 GSP status queue geometry (`msgqRxLink`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatQueue615 {
    pub entry_off: usize,
    pub msg_count: u32,
    pub msg_size: usize,
}

/// Validates the GSP-written 615.71.09 status-queue `msgqTxHeader` at offset `0x41000`,
/// matching `msgq.c:msgqRxLink` error codes (`-5` .. `-10`).
pub fn msgq_615_statq_link(shared_buf: &[u8]) -> Result<StatQueue615, i32> {
    if shared_buf.len() < MSGQ_615_SHARED_BYTES {
        return Err(-5);
    }
    let s = MSGQ_615_STATQ_OFFSET;
    let ver_major = u16::from_le_bytes([shared_buf[s], shared_buf[s + 1]]);
    let size = rd_u32_le(shared_buf, s + 0x04);
    let msg_size = rd_u32_le(shared_buf, s + 0x08);
    let msg_count = rd_u32_le(shared_buf, s + 0x0c);
    let entry_off = rd_u32_le(shared_buf, s + 0x10);
    if (MSGQ_615_STATQ_BYTES as u64) < u64::from(entry_off) + (MSGQ_615_PAGE_BYTES as u64) {
        return Err(-6);
    }
    if size as usize != MSGQ_615_STATQ_BYTES {
        return Err(-7);
    }
    if msg_size as usize != MSGQ_615_PAGE_BYTES {
        return Err(-8);
    }
    if ver_major != MSGQ_615_VERSION_MAJOR {
        return Err(-9);
    }
    if (entry_off as usize) < MSGQ_615_TX_HDR_BYTES
        || msg_count == 0
        || msg_count != (size - entry_off) / msg_size
    {
        return Err(-10);
    }
    Ok(StatQueue615 {
        entry_off: entry_off as usize,
        msg_count,
        msg_size: msg_size as usize,
    })
}

/// Result of popping one MSGQ v2.0 element from the 615.71.09 status queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msgq615RxPop {
    /// Status queue not yet linked, empty, or full multi-slot element not yet visible.
    Empty,
    /// Stale `MCTP_MAGIC_SEEN` element skipped; caller must write `new_rx_tail` to `NV_PGSP_MSGQ_TAIL_0`.
    Stale { new_rx_tail: u32 },
    /// Valid MCTP+NVDM frame copied into `out[..bytes]`; payload starts at `out[24..24 + payload_len]`.
    /// Caller must write `new_rx_tail` to `NV_PGSP_MSGQ_TAIL_0`.
    Frame {
        bytes: usize,
        nvdm_type: u8,
        payload_len: usize,
        new_rx_tail: u32,
    },
}

/// Stateful host-side pointers for MSGQ v2.0 (`msgq.c`), using monotonic 32-bit counters stored
/// in BAR0 (`NV_PGSP_QUEUE_HEAD/TAIL(0)` and `NV_PGSP_MSGQ_HEAD/TAIL(0)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Msgq615State {
    pub tx_write_ptr: u32,
    pub tx_read_ptr: u32,
    pub tx_free: u32,
    pub rx_linked: bool,
    pub rx_entry_off: usize,
    pub rx_msg_count: u32,
    pub rx_write_ptr: u32,
    pub rx_read_ptr: u32,
    pub rx_avail: u32,
}

impl Default for Msgq615State {
    fn default() -> Self {
        Self::new()
    }
}

impl Msgq615State {
    pub const fn new() -> Self {
        Self {
            tx_write_ptr: 0,
            tx_read_ptr: 0,
            tx_free: MSGQ_615_ENTRY_COUNT,
            rx_linked: false,
            rx_entry_off: MSGQ_615_ENTRY_OFF,
            rx_msg_count: MSGQ_615_ENTRY_COUNT,
            rx_write_ptr: 0,
            rx_read_ptr: 0,
            rx_avail: 0,
        }
    }

    pub fn reset_in_place(&mut self) {
        self.tx_write_ptr = 0;
        self.tx_read_ptr = 0;
        self.tx_free = MSGQ_615_ENTRY_COUNT;
        self.rx_linked = false;
        self.rx_entry_off = MSGQ_615_ENTRY_OFF;
        self.rx_msg_count = MSGQ_615_ENTRY_COUNT;
        self.rx_write_ptr = 0;
        self.rx_read_ptr = 0;
        self.rx_avail = 0;
    }

    /// Marks the status queue linked with `st` (`msgqRxLink` resets `rxReadPtr = 0`).
    pub fn link_rx(&mut self, st: StatQueue615) {
        self.rx_linked = true;
        self.rx_entry_off = st.entry_off;
        self.rx_msg_count = st.msg_count;
        self.rx_write_ptr = 0;
        self.rx_read_ptr = 0;
        self.rx_avail = 0;
    }

    /// Updates TX free space from `NV_PGSP_QUEUE_TAIL_0`, preserving the `msgq.c:msgqTxGetFreeSpace`
    /// Turing/Ampere suspend/resume zero-reset guard.
    pub fn refresh_tx_free(&mut self, reg_tx_tail: u32) -> u32 {
        let mut new_rp = reg_tx_tail;
        if self.tx_write_ptr.wrapping_sub(new_rp) > MSGQ_615_ENTRY_COUNT {
            if new_rp == 0
                && self.tx_write_ptr.wrapping_sub(self.tx_read_ptr) == MSGQ_615_ENTRY_COUNT
            {
                new_rp = self.tx_write_ptr;
            } else {
                new_rp = self.tx_read_ptr;
            }
        }
        self.tx_read_ptr = new_rp;
        self.tx_free = MSGQ_615_ENTRY_COUNT - self.tx_write_ptr.wrapping_sub(self.tx_read_ptr);
        self.tx_free
    }

    /// Updates RX available slots from `NV_PGSP_MSGQ_HEAD_0`, preserving the
    /// `msgq.c:msgqRxGetReadAvailable` suspend/resume zero-reset guard.
    pub fn refresh_rx_avail(&mut self, reg_rx_head: u32) -> u32 {
        if !self.rx_linked {
            return 0;
        }
        let mut new_wp = reg_rx_head;
        if new_wp.wrapping_sub(self.rx_read_ptr) > self.rx_msg_count {
            if new_wp == 0 && self.rx_write_ptr.wrapping_sub(self.rx_read_ptr) == self.rx_msg_count
            {
                new_wp = self.rx_read_ptr;
            } else {
                new_wp = self.rx_write_ptr;
            }
        }
        self.rx_write_ptr = new_wp;
        self.rx_avail = self.rx_write_ptr.wrapping_sub(self.rx_read_ptr);
        self.rx_avail
    }

    /// Writes one unencrypted 615.71.09 MCTP+NVDM element (`hdr` + `head` + `tail`) directly into
    /// wrapped 4 KiB command-queue slots. Returns `Some(new_tx_head)` for the caller to write to
    /// `NV_PGSP_QUEUE_HEAD_0`, or `None` if the payload exceeds 65512 B or not enough slots are free.
    #[inline(never)]
    pub fn tx_push_nvdm_parts(
        &mut self,
        shared_buf: &mut [u8],
        reg_tx_tail: u32,
        nvdm_type: u8,
        hdr: &[u8],
        head: &[u8],
        tail: &[u8],
    ) -> Option<u32> {
        if shared_buf.len() < MSGQ_615_SHARED_BYTES {
            return None;
        }
        let payload_len = hdr.len().checked_add(head.len())?.checked_add(tail.len())?;
        let mctp_payload_size = MSGQ_615_HDR_BYTES_NO_ENC.checked_add(payload_len)?;
        if mctp_payload_size > MSGQ_615_ELEMENT_MAX_BYTES {
            return None;
        }
        let pages = mctp_payload_size.div_ceil(MSGQ_615_PAGE_BYTES) as u32;
        if pages > self.tx_free && pages > self.refresh_tx_free(reg_tx_tail) {
            return None;
        }
        let mut elem_hdr = [0u8; MSGQ_615_HDR_BYTES_NO_ENC];
        wr_u32_le(&mut elem_hdr, 0x00, MCTP_MAGIC_615);
        wr_u32_le(&mut elem_hdr, 0x04, mctp_payload_size as u32);
        wr_u32_le(&mut elem_hdr, 0x08, MCTP_HEADER_SINGLE_615);
        wr_u32_le(
            &mut elem_hdr,
            0x0c,
            NVDM_HEADER_BASE_615 | (u32::from(nvdm_type) << 24),
        );
        wr_u32_le(&mut elem_hdr, 0x10, payload_len as u32);
        wr_u32_le(&mut elem_hdr, 0x14, 0);

        let hdr_start = MSGQ_615_HDR_BYTES_NO_ENC;
        let head_start = hdr_start + hdr.len();
        let tail_start = head_start + head.len();

        let mut i = 0u32;
        while i < pages {
            let slot = self.tx_write_ptr.wrapping_add(i) % MSGQ_615_ENTRY_COUNT;
            let off = MSGQ_615_CMDQ_OFFSET + MSGQ_615_ENTRY_OFF + (slot as usize) * MSGQ_615_PAGE_BYTES;
            let page = &mut shared_buf[off..off + MSGQ_615_PAGE_BYTES];
            zero_slice(page);
            let page_lo = (i as usize) * MSGQ_615_PAGE_BYTES;
            msgq_580_copy_segment(page, page_lo, 0, &elem_hdr);
            msgq_580_copy_segment(page, page_lo, hdr_start, hdr);
            msgq_580_copy_segment(page, page_lo, head_start, head);
            msgq_580_copy_segment(page, page_lo, tail_start, tail);
            i += 1;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        self.tx_write_ptr = self.tx_write_ptr.wrapping_add(pages);
        self.tx_free -= pages;
        Some(self.tx_write_ptr)
    }

    /// Pops one MCTP+NVDM element from the 615.71.09 status queue into `out`, matching
    /// `message_queue_cpu.c:GspMsgQueueReceiveStatus` (non-CC).
    #[inline(never)]
    pub fn rx_pop_frame(
        &mut self,
        shared_buf: &mut [u8],
        reg_rx_head: u32,
        out: &mut [u8],
    ) -> Result<Msgq615RxPop, ()> {
        if shared_buf.len() < MSGQ_615_SHARED_BYTES {
            return Err(());
        }
        if !self.rx_linked {
            return Ok(Msgq615RxPop::Empty);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
        if self.rx_avail == 0 && self.refresh_rx_avail(reg_rx_head) == 0 {
            return Ok(Msgq615RxPop::Empty);
        }
        let entries_base = MSGQ_615_STATQ_OFFSET + self.rx_entry_off;
        let first_slot = self.rx_read_ptr % self.rx_msg_count;
        let first_off = entries_base + (first_slot as usize) * MSGQ_615_PAGE_BYTES;
        let magic = rd_u32_le(shared_buf, first_off);
        let mctp_payload_size = rd_u32_le(shared_buf, first_off + 0x04) as usize;
        if mctp_payload_size < MSGQ_615_HDR_BYTES_NO_ENC
            || mctp_payload_size > MSGQ_615_ELEMENT_MAX_BYTES
        {
            return Err(());
        }
        let pages = mctp_payload_size.div_ceil(MSGQ_615_PAGE_BYTES) as u32;
        if pages == 0 || pages > MSGQ_615_ELEMENT_MAX_PAGES {
            return Err(());
        }
        if pages > self.rx_avail && pages > self.refresh_rx_avail(reg_rx_head) {
            return Ok(Msgq615RxPop::Empty);
        }
        let mctp_hdr = rd_u32_le(shared_buf, first_off + 0x08);
        let nvdm_hdr = rd_u32_le(shared_buf, first_off + 0x0c);
        let payload_len = rd_u32_le(shared_buf, first_off + 0x10) as usize;
        if (mctp_hdr & 0xf) != 1 || ((nvdm_hdr >> 8) & 0xffff) != 0x10de {
            return Err(());
        }
        if magic == MCTP_MAGIC_SEEN_615 {
            self.rx_read_ptr = self.rx_read_ptr.wrapping_add(pages);
            self.rx_avail -= pages;
            return Ok(Msgq615RxPop::Stale {
                new_rx_tail: self.rx_read_ptr,
            });
        }
        if magic != MCTP_MAGIC_615 {
            return Err(());
        }
        if MSGQ_615_HDR_BYTES_NO_ENC + payload_len > mctp_payload_size {
            return Err(());
        }
        let total_bytes = (pages as usize) * MSGQ_615_PAGE_BYTES;
        if total_bytes > out.len() {
            return Err(());
        }
        let mut dst_off = 0usize;
        let mut i = 0u32;
        while i < pages {
            let slot = self.rx_read_ptr.wrapping_add(i) % self.rx_msg_count;
            let src_off = entries_base + (slot as usize) * MSGQ_615_PAGE_BYTES;
            copy_slice(
                &mut out[dst_off..dst_off + MSGQ_615_PAGE_BYTES],
                &shared_buf[src_off..src_off + MSGQ_615_PAGE_BYTES],
            );
            dst_off += MSGQ_615_PAGE_BYTES;
            i += 1;
        }
        // Mark the consumed first element "SEEN" in shared memory so stale re-reads are skipped.
        wr_u32_le(shared_buf, first_off, MCTP_MAGIC_SEEN_615);
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        self.rx_read_ptr = self.rx_read_ptr.wrapping_add(pages);
        self.rx_avail -= pages;
        let nvdm_type = (nvdm_hdr >> 24) as u8;
        Ok(Msgq615RxPop::Frame {
            bytes: total_bytes,
            nvdm_type,
            payload_len,
            new_rx_tail: self.rx_read_ptr,
        })
    }
}

#[cfg(test)]
mod abi_580_tests {
    use super::*;
    extern crate std;
    use std::vec;

    #[test]
    fn gsp_arguments_cached_580_layout() {
        let mut buf = [0xffu8; 128];
        let args = GspArgumentsCached580 {
            shared_mem_phys_addr: 0x1_2345_6000,
            page_table_entry_count: MSGQ_580_TOTAL_PAGES,
            cmd_queue_offset: MSGQ_580_CMDQ_OFFSET as u64,
            stat_queue_offset: MSGQ_580_STATQ_OFFSET as u64,
            gpu_instance: 0,
            dmem_stack: false,
        };
        assert_eq!(args.write_le_bytes(&mut buf), Some(88));
        assert_eq!(u64::from_le_bytes(buf[0x00..0x08].try_into().unwrap()), 0x1_2345_6000);
        assert_eq!(u32::from_le_bytes(buf[0x08..0x0c].try_into().unwrap()), 129);
        assert_eq!(u64::from_le_bytes(buf[0x10..0x18].try_into().unwrap()), 0x1000);
        assert_eq!(u64::from_le_bytes(buf[0x18..0x20].try_into().unwrap()), 0x41000);
    }

    #[test]
    fn gsp_system_info_580_offsets_match_gcc() {
        let mut buf = [0u8; GSP_SYSTEM_INFO_580_BYTES];
        let inp = GspSystemInfo580Inputs {
            bar0_phys: 0x8100_0000,
            bar1_phys: 0x70_0000_0000,
            bar2_phys: 0x68_0000_0000,
            domain: 0,
            bus: 2,
            slot: 0,
            vendor: 0x10de,
            device: 0x2082,
            subvendor: 0x10de,
            subdevice: 0x1541,
            revision: 0xa1,
            is_primary: false,
            bar0_64bit: false,
            flr_supported: true,
            link_cap: 0x0042_4d04,
            pci_config_mirror_base: 0x88000,
            pci_config_mirror_size: 0x1000,
            ..GspSystemInfo580Inputs::default()
        };
        assert_eq!(encode_gsp_system_info_580(&inp, &mut buf), Some(936));
        assert_eq!(u64::from_le_bytes(buf[0x000..0x008].try_into().unwrap()), 0x8100_0000);
        assert_eq!(u64::from_le_bytes(buf[0x008..0x010].try_into().unwrap()), 0x70_0000_0000);
        assert_eq!(u64::from_le_bytes(buf[0x020..0x028].try_into().unwrap()), 0x200);
        assert_eq!(u32::from_le_bytes(buf[0x050..0x054].try_into().unwrap()), 0x88000);
        assert_eq!(u32::from_le_bytes(buf[0x058..0x05c].try_into().unwrap()), 0x2082_10de);
        assert_eq!(u32::from_le_bytes(buf[0x05c..0x060].try_into().unwrap()), 0x1541_10de);
        assert_eq!(buf[0x07d], 1);
        assert_eq!(u32::from_le_bytes(buf[0x384..0x388].try_into().unwrap()), 0x0042_4d04);
        assert_eq!(u64::from_le_bytes(buf[0x398..0x3a0].try_into().unwrap()), 4096);
    }

    fn le32(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
    }

    fn le64(b: &[u8], o: usize) -> u64 {
        u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
    }

    /// Offsets verified against the 580.178.04 C layout of `GspSystemInfo`; values from
    /// rpcGspSetSystemInfo_v17_00 on bare-metal x86-64 Linux.
    #[test]
    fn gsp_system_info_580_stock_bare_metal_fields() {
        let mut buf = [0xa5u8; GSP_SYSTEM_INFO_580_BYTES];
        let inp = GspSystemInfo580Inputs {
            domain: 0x0001,
            bus: 0x41,
            slot: 0x00,
            upstream_address_valid: true,
            gpu_behind_bridge: true,
            upstream_l0s_unsupported: true,
            upstream_l1_unsupported: false,
            total_vfs: 20,
            first_vf_offset: 4,
            vf_bar0: 0xa000_0000,
            vf_bar1: 0x40_0000_0000,
            vf_bar2: 0x48_0000_0000,
            vf_bar1_64bit: true,
            vf_bar2_64bit: true,
            notify_op_surface_pa: 0x1_2bbb_5000,
            ..GspSystemInfo580Inputs::default()
        };
        assert_eq!(encode_gsp_system_info_580(&inp, &mut buf), Some(936));
        // notifyOpSharedSurfacePhysAddr at +0x30 (stock 580.178.04 run on a CMP 170HX: a page PA).
        assert_eq!(le64(&buf, 0x030), 0x1_2bbb_5000);
        // nvDomainBusDeviceFunc = gpuEncodeDomainBusDevice(domain, bus, slot): 63:32 | 15:8 | 7:0.
        assert_eq!(le64(&buf, 0x020), 0x0000_0001_0000_4100);
        // maxUserVa (0x48) falls back to x86-64 4-level TASK_SIZE; pciConfigMirrorBase is 0x50.
        assert_eq!(le64(&buf, 0x048), 0x0000_7fff_ffff_f000);
        assert_eq!(buf[0x068], OOR_ARCH_X86_64);
        assert_eq!(buf[0x07c], 1); // bGpuBehindBridge
        assert_eq!(buf[0x084], 1); // bUpstreamL0sUnsupported
        assert_eq!(buf[0x085], 0); // bUpstreamL1Unsupported
        assert_eq!(buf[0x089], 1); // upstreamAddressValid
        // acpiMethodData @0xa0: bValid, dod.status, dod.acpiIdListLen, jt.status (+0x4c), caps.status (+0x29c)
        assert_eq!(buf[0x0a0], 1);
        assert_eq!(le32(&buf, 0x0a4), 0x56);
        assert_eq!(le32(&buf, 0x0a8), 64);
        assert_eq!(le32(&buf, 0x0ec), 0x56);
        assert_eq!(le32(&buf, 0x33c), 0x56);
        // hypervisorType = OS_HYPERVISOR_UNKNOWN (4); 0 would be OS_HYPERVISOR_XEN.
        assert_eq!(le32(&buf, 0x344), 4);
        assert_eq!(le32(&buf, 0x348) & 0xffff, 0); // virtualConfigBits
        assert_eq!(buf[0x34a], 0); // bIsPassthru

        // M3: explicit VMware passthrough encodes hypervisorType=1 and bIsPassthru=1.
        let mut hv_inp = inp;
        hv_inp.hypervisor_type = Some(1);
        hv_inp.is_passthru = true;
        let mut hv_buf = [0u8; 936];
        assert_eq!(encode_gsp_system_info_580(&hv_inp, &mut hv_buf), Some(936));
        assert_eq!(le32(&hv_buf, 0x344), 1);
        assert_eq!(hv_buf[0x34a], 1);
        assert_eq!(le64(&buf, 0x350), 0); // sysTimerOffsetNs (GH100+ only)
        // gspVFInfo @0x358 (size 40): totalVFs, firstVFOffset, Bar0/1/2, b64bitBar0/1/2 @+0x20..0x22
        assert_eq!(le32(&buf, 0x358), 20);
        assert_eq!(le32(&buf, 0x35c), 4);
        assert_eq!(le64(&buf, 0x360), 0xa000_0000);
        assert_eq!(le64(&buf, 0x368), 0x40_0000_0000);
        assert_eq!(le64(&buf, 0x370), 0x48_0000_0000);
        assert_eq!(&buf[0x378..0x37b], &[0, 1, 1]);
        assert_eq!(le64(&buf, 0x398), 4096); // hostPageSize
        assert_eq!(&buf[0x3a0..0x3a8], &[0u8; 8]);
    }

    /// `GSP_ARGUMENTS_CACHED` offsets verified against 580.178.04 headers; values from
    /// kgspPopulateGspRmInitArgs(..., NULL) with no RmGspStackPlacement override.
    #[test]
    fn gsp_arguments_cached_580_stock_normal_boot() {
        let mut buf = [0xffu8; 0x1000];
        let args = GspArgumentsCached580::stock_normal_boot(0x1_2345_6000, 0);
        assert_eq!(args.write_le_bytes(&mut buf), Some(88));
        assert_eq!(le64(&buf, 0x00), 0x1_2345_6000);
        assert_eq!(le32(&buf, 0x08), 129);
        assert_eq!(le64(&buf, 0x10), 0x1000);
        assert_eq!(le64(&buf, 0x18), 0x41000);
        assert_eq!(&buf[0x20..0x2c], &[0u8; 12]); // srInitArguments
        assert_eq!(le32(&buf, 0x2c), 0); // gpuInstance
        assert_eq!(buf[0x30], 1); // bDmemStack
        assert_eq!(&buf[0x38..0x58], &[0u8; 32]); // profilerArgs, sysmemHeapArgs
        assert_eq!(GSP_ARGUMENTS_580_REGION_BYTES, 0x1000);
    }

    /// `_setupLogBufferBaremetal` layout (u64[0]=put, u64[1..16]=PTEs, 136 B).
    #[test]
    fn libos2_log_buffer_header_matches_stock() {
        let mut buf = [0xeeu8; 256];
        assert_eq!(write_libos2_log_header(&mut buf, 0x3_0000_0000), Some(136));
        assert_eq!(le64(&buf, 0), 0);
        assert_eq!(le64(&buf, 8), 0x3_0000_0000);
        assert_eq!(le64(&buf, 8 + 15 * 8), 0x3_0000_0000 + 15 * 4096);
        assert_eq!(buf[136], 0xee);
        assert_eq!(LIBOS2_LOG_BUFFER_BYTES, 0x10000);
    }

    /// cmdq header words matching reference `msgqTxCreate()`.
    #[test]
    fn shared_msgq_580_cmdq_header_matches_reference_msgq_c() {
        let mut shared = vec![0x5au8; MSGQ_580_SHARED_BYTES];
        assert!(init_shared_msgq_580(&mut shared, 0x2_0000_0000));
        let expect = [0u32, 0x40000, 0x1000, 0x3f, 0, 1, 0x20, 0x1000];
        for (i, w) in expect.iter().enumerate() {
            assert_eq!(le32(&shared, MSGQ_580_CMDQ_OFFSET + i * 4), *w);
        }
        assert_eq!(le64(&shared, 128 * 8), 0x2_0000_0000 + 128 * 4096);
        assert_eq!(le64(&shared, 129 * 8), 0); // only 129 PTEs
        assert_eq!(MSGQ_580_RPC_MAX_BYTES, 0xffd0);
    }

    fn rpc_hdr(function: u32, payload_len: usize, sequence: u32) -> [u8; 32] {
        let mut h = [0u8; 32];
        let words = [
            0x0300_0000u32,
            0x4350_5256,
            (0x20 + payload_len) as u32,
            function,
            0xffff_ffff,
            0xffff_ffff,
            sequence,
            0,
        ];
        for (i, w) in words.iter().enumerate() {
            h[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        h
    }

    fn write_gsp_statq_header(shared: &mut [u8]) {
        // Header matching reference GSP `msgqTxCreate(statq, SWAP_RX)`.
        let words = [0u32, 0x40000, 0x1000, 0x3f, 0, 1, 0x20, 0x1000];
        for (i, w) in words.iter().enumerate() {
            shared[MSGQ_580_STATQ_OFFSET + i * 4..MSGQ_580_STATQ_OFFSET + i * 4 + 4]
                .copy_from_slice(&w.to_le_bytes());
        }
    }

    /// `msgqRxLink` return codes and `SWAP_RX` pointer placement (
    /// "cpu RxLink(statq) before GSP init rc=-7", cpu pReadOutgoing=0x1020, pReadIncoming=0x41020).
    #[test]
    fn statq_link_and_swap_rx_pointer_locations_match_msgq_c() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        assert!(init_shared_msgq_580(&mut shared, 0));
        assert_eq!(msgq_580_statq_link(&shared), Err(-7));
        assert_eq!(msgq_580_tx_free(&shared), 62); // pre-link txFree = msgCount - 1
        write_gsp_statq_header(&mut shared);
        let st = msgq_580_statq_link(&shared).unwrap();
        assert_eq!(st, StatQueue580 { rx_hdr_off: 32, entry_off: 4096, msg_count: 63, swapped: true });
        assert_eq!(msgq_580_statq_read_ptr_off(&st), 0x1020);
        assert_eq!(msgq_580_cmdq_read_ptr_off(&shared), 0x41020);
        // msgCount inconsistent with entryOff -> -10; wrong msgSize -> -8; wrong version -> -9.
        shared[MSGQ_580_STATQ_OFFSET + 0x0c] = 0x3e;
        assert_eq!(msgq_580_statq_link(&shared), Err(-10));
        write_gsp_statq_header(&mut shared);
        shared[MSGQ_580_STATQ_OFFSET + 0x09] = 0x20;
        assert_eq!(msgq_580_statq_link(&shared), Err(-8));
        write_gsp_statq_header(&mut shared);
        shared[MSGQ_580_STATQ_OFFSET] = 1;
        assert_eq!(msgq_580_statq_link(&shared), Err(-9));
    }

    /// Element framing + checksum against reference `GspMsgQueueSendCommand`:
    /// SET_SYSTEM_INFO-shaped (payload i*7+3, 0x3a8 B) -> elemCount 1, checkSum 0x0c4c9dab, writePtr 1;
    /// 3-page (payload i*13+1, 0x2345 B, seq 1) -> elemCount 3, checkSum 0x288b7f4c, writePtr 4.
    #[test]
    fn tx_push_rpc_matches_reference_send_command() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        assert!(init_shared_msgq_580(&mut shared, 0x2_0000_0000));
        let p0: std::vec::Vec<u8> = (0..0x3a8u32).map(|i| (i * 7 + 3) as u8).collect();
        assert_eq!(msgq_580_tx_push_rpc(&mut shared, 0, &rpc_hdr(0x48, p0.len(), 0), &p0), Some(1));
        let e0 = MSGQ_580_CMDQ_OFFSET + MSGQ_580_ENTRY_OFF;
        assert_eq!(le32(&shared, e0 + 0x20), 0x0c4c_9dab);
        assert_eq!(le32(&shared, e0 + 0x24), 0);
        assert_eq!(le32(&shared, e0 + 0x28), 1);
        assert_eq!(le32(&shared, e0 + 0x30 + 8), 0x3c8); // rpc.length
        assert_eq!(shared[e0 + 0x50], 3);
        let p1: std::vec::Vec<u8> = (0..0x2345u32).map(|i| (i * 13 + 1) as u8).collect();
        assert_eq!(msgq_580_tx_push_rpc(&mut shared, 1, &rpc_hdr(0x49, p1.len(), 0), &p1), Some(4));
        let e1 = e0 + 4096;
        assert_eq!(le32(&shared, e1 + 0x20), 0x288b_7f4c);
        assert_eq!(le32(&shared, e1 + 0x28), 3);
        // Payload byte 0x2344 lives at logical 0x2394 = slot 3 + 0x394; the rest of that page is zero.
        assert_eq!(shared[e1 + 2 * 4096 + 0x394], p1[0x2344]);
        assert_eq!(shared[e1 + 2 * 4096 + 0x395], 0);
        // Dirty reused TX slot bytes past padded msgLen must not affect header, pad, or checksum.
        let mut dirty = vec![0u8; MSGQ_580_SHARED_BYTES];
        assert!(init_shared_msgq_580(&mut dirty, 0x2_0000_0000));
        for b in &mut dirty[e0..e0 + 4096] {
            *b = 0xff;
        }
        assert_eq!(msgq_580_tx_push_rpc(&mut dirty, 0, &rpc_hdr(0x48, p0.len(), 0), &p0), Some(1));
        assert_eq!(le32(&dirty, e0 + 0x20), 0x0c4c_9dab);
        assert_eq!(le32(&dirty, e0 + 0x2c), 0);
        assert!(dirty[e0..e0 + 0x20].iter().all(|&b| b == 0));
        // Bad rpc.length and > 16 pages are rejected.
        assert_eq!(msgq_580_tx_push_rpc(&mut shared, 2, &rpc_hdr(0x49, 7, 0), &p1[..8]), None);
        let big = vec![0u8; 0xffb1];
        assert_eq!(msgq_580_tx_push_rpc(&mut shared, 2, &rpc_hdr(0x49, big.len(), 0), &big), None);
        let max = vec![0u8; 0xffb0];
        assert_eq!(msgq_580_tx_push_rpc(&mut shared, 2, &rpc_hdr(0x49, max.len(), 0), &max), Some(20));
    }

    /// Free-space accounting (probe4: GSP consumed 4 -> statq+0x20 = 4, cpu txFree = 62;
    /// GSP read pointer 63 -> free 0).
    #[test]
    fn tx_free_space_tracks_gsp_read_pointer_after_link() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        assert!(init_shared_msgq_580(&mut shared, 0));
        let p: std::vec::Vec<u8> = vec![1u8; 0x2345];
        assert_eq!(msgq_580_tx_push_rpc(&mut shared, 0, &rpc_hdr(0x48, 8, 0), &p[..8]), Some(1));
        assert_eq!(msgq_580_tx_push_rpc(&mut shared, 1, &rpc_hdr(0x49, p.len(), 0), &p), Some(4));
        assert_eq!(msgq_580_tx_free(&shared), 58);
        write_gsp_statq_header(&mut shared);
        assert_eq!(msgq_580_tx_free(&shared), 58); // GSP has consumed nothing yet
        shared[MSGQ_580_STATQ_OFFSET + 0x20] = 4;
        assert_eq!(msgq_580_tx_free(&shared), 62);
        shared[MSGQ_580_STATQ_OFFSET + 0x20] = 63;
        assert_eq!(msgq_580_tx_free(&shared), 0);
        assert_eq!(msgq_580_tx_push_rpc(&mut shared, 2, &rpc_hdr(0x48, 8, 0), &p[..8]), None);
    }

    /// A 3-element GSP message at slots 61, 62, 0 (probe4: "cpu elem 0 at slot 61 / 1 at 62 / 2 at 0",
    /// read pointer after consume = 1, checkSum 0x40506349 for payload i^0x5a, 0x2100 B, seq 61,
    /// function 0x1001). The Rust unpack accepts the probe's checksum.
    #[test]
    fn rx_pop_unwraps_multi_element_message_like_msgq_c() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        assert!(init_shared_msgq_580(&mut shared, 0));
        write_gsp_statq_header(&mut shared);
        let payload: std::vec::Vec<u8> = (0..0x2100u32).map(|i| (i ^ 0x5a) as u8).collect();
        let mut elem = vec![0u8; 3 * 4096];
        elem[0x20..0x24].copy_from_slice(&0x4050_6349u32.to_le_bytes());
        elem[0x24..0x28].copy_from_slice(&61u32.to_le_bytes());
        elem[0x28..0x2c].copy_from_slice(&3u32.to_le_bytes());
        elem[0x30..0x50].copy_from_slice(&rpc_hdr(0x1001, payload.len(), 0));
        elem[0x50..0x50 + payload.len()].copy_from_slice(&payload);
        let entries = MSGQ_580_STATQ_OFFSET + 4096;
        for (k, slot) in [61usize, 62, 0].iter().enumerate() {
            shared[entries + slot * 4096..entries + slot * 4096 + 4096]
                .copy_from_slice(&elem[k * 4096..k * 4096 + 4096]);
        }
        shared[MSGQ_580_CMDQ_OFFSET + 0x20] = 61; // our status-queue read pointer
        shared[MSGQ_580_STATQ_OFFSET + 0x10] = 1; // GSP writePtr after the wrap
        let mut rx = vec![0u8; 4 * 4096];
        assert_eq!(msgq_580_rx_pop(&mut shared, &mut rx), Ok(Some(3 * 4096)));
        assert_eq!(&rx[..3 * 4096], &elem[..]);
        assert_eq!(le32(&shared, MSGQ_580_CMDQ_OFFSET + 0x20), 1);
        let (seq, hdr, body) = crate::gpu::gsp_rpc::unpack_message(&rx[..3 * 4096]).unwrap();
        assert_eq!((seq, hdr.function, body.len()), (61, 0x1001, 0x2100));
        assert_eq!(msgq_580_rx_pop(&mut shared, &mut rx), Ok(None));
        // Out-of-range GSP writePtr reads as "nothing available" (msgqRxGetReadAvailable).
        shared[MSGQ_580_STATQ_OFFSET + 0x10] = 63;
        assert_eq!(msgq_580_rx_pop(&mut shared, &mut rx), Ok(None));
        // Before GSP creates the status queue nothing is read.
        let mut fresh = vec![0u8; MSGQ_580_SHARED_BYTES];
        assert!(init_shared_msgq_580(&mut fresh, 0));
        assert_eq!(msgq_580_rx_pop(&mut fresh, &mut rx), Ok(None));
    }

    #[test]
    fn shared_msgq_580_tx_and_rx_swap_rx_roundtrip() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        assert!(init_shared_msgq_580(&mut shared, 0x2_0000_0000));
        assert_eq!(u64::from_le_bytes(shared[0..8].try_into().unwrap()), 0x2_0000_0000);
        assert_eq!(
            u64::from_le_bytes(shared[128 * 8..129 * 8].try_into().unwrap()),
            0x2_0000_0000 + 128 * 4096
        );
        let mut msg = vec![0u8; 5000];
        msg[0x28..0x2c].copy_from_slice(&2u32.to_le_bytes());
        msg[0x30] = 0xab;
        assert_eq!(msgq_580_tx_push(&mut shared, &msg), Some(2));
        assert_eq!(rd_u32_le(&shared, MSGQ_580_CMDQ_OFFSET + 0x10), 2);
        let sh = MSGQ_580_STATQ_OFFSET;
        wr_u32_le(&mut shared, sh + 0x04, MSGQ_580_STATQ_BYTES as u32);
        wr_u32_le(&mut shared, sh + 0x08, MSGQ_580_PAGE_BYTES as u32);
        wr_u32_le(&mut shared, sh + 0x0c, MSGQ_580_ENTRY_COUNT);
        wr_u32_le(&mut shared, sh + 0x14, MSGQ_580_FLAGS_SWAP_RX);
        wr_u32_le(&mut shared, sh + 0x18, 32);
        wr_u32_le(&mut shared, sh + 0x1c, 4096);
        let slot0 = sh + 4096;
        wr_u32_le(&mut shared, slot0 + 0x28, 1);
        shared[slot0 + 0x30] = 0xcd;
        wr_u32_le(&mut shared, sh + 0x10, 1);
        let mut rx = vec![0u8; 8192];
        assert_eq!(msgq_580_rx_pop(&mut shared, &mut rx), Ok(Some(4096)));
        assert_eq!(rx[0x30], 0xcd);
        assert_eq!(rd_u32_le(&shared, MSGQ_580_CMDQ_OFFSET + MSGQ_580_TX_RX_HDR_OFF), 1);
        assert_eq!(msgq_580_rx_pop(&mut shared, &mut rx), Ok(None));
    }

    #[test]
    fn m2_select_gsp_boot_route_hard_refuses_hopper_blackwell_on_non_fsp_paths() {
        use crate::gpu::chip_arch::ArchFamily;
        use crate::gpu::gsp_rpc::GspAbiVersion;
        assert_eq!(
            select_gsp_boot_route(
                ArchFamily::Blackwell2,
                GspFirmwareChipFamily::Gb20x,
                GspAbiVersion::R580
            ),
            Ok(GspBootRoute::Gb202FspCot)
        );
        assert_eq!(
            select_gsp_boot_route(
                ArchFamily::Blackwell2,
                GspFirmwareChipFamily::Gb20x,
                GspAbiVersion::R620
            ),
            Err(-95)
        );
        for (fam, fw) in [
            (ArchFamily::Hopper, GspFirmwareChipFamily::Gh100),
            (ArchFamily::Blackwell1, GspFirmwareChipFamily::Gb10x),
            (ArchFamily::Rubin, GspFirmwareChipFamily::Gb20x),
        ] {
            assert_eq!(select_gsp_boot_route(fam, fw, GspAbiVersion::R580), Err(-95));
            assert_eq!(select_gsp_boot_route(fam, fw, GspAbiVersion::R620), Err(-95));
        }
        assert_eq!(
            select_gsp_boot_route(
                ArchFamily::Ampere,
                GspFirmwareChipFamily::Ga100,
                GspAbiVersion::R580
            ),
            Ok(GspBootRoute::Tu102Ga100Booter)
        );
        assert_eq!(
            select_gsp_boot_route(
                ArchFamily::Ampere,
                GspFirmwareChipFamily::Ga100,
                GspAbiVersion::R620
            ),
            Err(-95)
        );
        assert_eq!(
            select_gsp_boot_route(
                ArchFamily::Ampere,
                GspFirmwareChipFamily::Ga100,
                GspAbiVersion::R615
            ),
            Ok(GspBootRoute::Tu102Ga100Booter)
        );
        assert_eq!(
            select_gsp_boot_route(
                ArchFamily::Blackwell2,
                GspFirmwareChipFamily::Gb20x,
                GspAbiVersion::R615
            ),
            Err(-95)
        );
        // Non-GB202 Blackwell2 parts (e.g. GB203 impl 0x3, GB205 impl 0x5) must be refused on R580.
        assert_eq!(
            select_gsp_boot_route_for_chip(
                ArchFamily::Blackwell2,
                GB202_BOOT_IMPLEMENTATION,
                GspFirmwareChipFamily::Gb20x,
                GspAbiVersion::R580
            ),
            Ok(GspBootRoute::Gb202FspCot)
        );
        for non_gb202 in [0x3u32, 0x5, 0x6, 0x7, 0xb] {
            assert_eq!(
                select_gsp_boot_route_for_chip(
                    ArchFamily::Blackwell2,
                    non_gb202,
                    GspFirmwareChipFamily::Gb20x,
                    GspAbiVersion::R580
                ),
                Err(-95),
                "Blackwell2 impl {non_gb202:#x} must not reach Gb202FspCot"
            );
        }
    }

    #[test]
    fn b1_hopper_plus_refuses_partial_bringup_levels() {
        assert_eq!(validate_gsp_bringup_level(false, false, false, 0), Err(-95));
        assert_eq!(validate_gsp_bringup_level(true, true, false, 0), Err(-95));
        assert_eq!(validate_gsp_bringup_level(true, true, true, 0), Err(-95));
        for lvl in 1..=9 {
            assert_eq!(validate_gsp_bringup_level(false, false, false, lvl), Ok(()));
        }
        for lvl in 1..=8 {
            assert_eq!(validate_gsp_bringup_level(true, true, false, lvl), Err(-95));
            assert_eq!(validate_gsp_bringup_level(true, false, false, lvl), Err(-95));
            assert_eq!(validate_gsp_bringup_level(true, false, true, lvl), Err(-95));
            assert_eq!(validate_gsp_bringup_level(true, true, true, lvl), Ok(()));
        }
        assert_eq!(validate_gsp_bringup_level(true, true, false, 9), Ok(()));
        assert_eq!(validate_gsp_bringup_level(true, true, true, 9), Ok(()));
    }

}

#[cfg(test)]
mod abi_615_tests {
    use super::*;
    extern crate std;
    use std::vec;

    #[test]
    fn gsp_arguments_cached_615_matches_stock_gcc_offsets() {
        let mut buf = [0xffu8; 256];
        let args = GspArgumentsCached615::stock_normal_boot(
            0x1_2345_6000,
            2,
            0x3_4567_8000,
            8_837_632,
        );
        assert_eq!(args.write_le_bytes(&mut buf), Some(GSP_ARGUMENTS_CACHED_615_BYTES));
        assert_eq!(GSP_ARGUMENTS_CACHED_615_BYTES, 184);
        assert_eq!(rd_u32_le(&buf, 0x00), GSP_ARGUMENTS_MAGIC_615);
        assert_eq!(u16::from_le_bytes([buf[0x04], buf[0x05]]), 184);
        assert_eq!(u16::from_le_bytes([buf[0x06], buf[0x07]]), 0);
        assert_eq!(
            u64::from_le_bytes(buf[0x08..0x10].try_into().unwrap()),
            GSP_ARGUMENTS_FLAG_STACK_IN_DMEM
        );
        // MESSAGE_QUEUE_INIT_ARGUMENTS at +0x10..+0x50
        assert_eq!(u64::from_le_bytes(buf[0x10..0x18].try_into().unwrap()), 0);
        assert_eq!(u64::from_le_bytes(buf[0x18..0x20].try_into().unwrap()), 0x1_2345_6000);
        assert_eq!(u64::from_le_bytes(buf[0x20..0x28].try_into().unwrap()), 0x1000);
        assert_eq!(u64::from_le_bytes(buf[0x28..0x30].try_into().unwrap()), 0x4_1000);
        assert_eq!(rd_u32_le(&buf, 0x30), 24);
        assert_eq!(rd_u32_le(&buf, 0x34), 4096);
        assert_eq!(rd_u32_le(&buf, 0x38), 65536);
        assert_eq!(rd_u32_le(&buf, 0x3c), 4);
        assert_eq!(rd_u32_le(&buf, 0x40), 12);
        assert_eq!(rd_u32_le(&buf, 0x44), 129);
        assert_eq!(rd_u32_le(&buf, 0x64), 2);
        // bindataArgs at +0x98..+0xa8
        assert_eq!(u64::from_le_bytes(buf[0x98..0xa0].try_into().unwrap()), 0x3_4567_8000);
        assert_eq!(u64::from_le_bytes(buf[0xa0..0xa8].try_into().unwrap()), 8_837_632);
        // Trailing bytes untouched beyond 184
        assert_eq!(buf[184], 0xff);
    }

    #[test]
    fn msgq_615_v2_init_link_tx_rx_wrap_and_stale_skip() {
        let mut shared = vec![0xa5u8; MSGQ_615_SHARED_BYTES];
        assert!(init_shared_msgq_615(&mut shared, 0x2_0000_0000));
        // PTE[0] and PTE[128]
        assert_eq!(u64::from_le_bytes(shared[0..8].try_into().unwrap()), 0x2_0000_0000);
        assert_eq!(
            u64::from_le_bytes(shared[128 * 8..129 * 8].try_into().unwrap()),
            0x2_0000_0000 + 128 * 4096
        );
        // cmdq v2.0 header at 0x1000
        let h = MSGQ_615_CMDQ_OFFSET;
        assert_eq!(u16::from_le_bytes([shared[h], shared[h + 1]]), 2);
        assert_eq!(u16::from_le_bytes([shared[h + 2], shared[h + 3]]), 0);
        assert_eq!(rd_u32_le(&shared, h + 0x04), 0x4_0000);
        assert_eq!(rd_u32_le(&shared, h + 0x08), 0x1000);
        assert_eq!(rd_u32_le(&shared, h + 0x0c), 63);
        assert_eq!(rd_u32_le(&shared, h + 0x10), 0x1000);

        // Uninitialized status queue fails with -7 (size 0)
        assert_eq!(msgq_615_statq_link(&shared), Err(-7));
        // Simulate GSP writing status queue header v2.0
        let s = MSGQ_615_STATQ_OFFSET;
        wr_u16_le(&mut shared, s + 0x00, 2);
        wr_u16_le(&mut shared, s + 0x02, 0);
        wr_u32_le(&mut shared, s + 0x04, 0x4_0000);
        wr_u32_le(&mut shared, s + 0x08, 0x1000);
        wr_u32_le(&mut shared, s + 0x0c, 63);
        wr_u32_le(&mut shared, s + 0x10, 0x1000);
        let st = msgq_615_statq_link(&shared).expect("valid statq v2.0");
        assert_eq!(st.entry_off, 0x1000);
        assert_eq!(st.msg_count, 63);

        // Exercise monotonic TX push past wraparound (slot 62 -> slot 0)
        let mut q = Msgq615State::new();
        q.link_rx(st);
        let mut tx_tail = 0u32;
        for step in 0..70u32 {
            let hdr = step.to_le_bytes();
            let wp = q
                .tx_push_nvdm_parts(&mut shared, tx_tail, 0x25, &hdr, &[0x11, 0x22], &[0x33])
                .expect("tx push");
            assert_eq!(wp, step + 1);
            // Simulate GSP consuming immediately
            tx_tail = wp;
        }
        // Verify slot (69 % 63) = 6 has MCTP + NVDM 0x25 + payload
        let slot6 = MSGQ_615_CMDQ_OFFSET + MSGQ_615_ENTRY_OFF + 6 * 4096;
        assert_eq!(rd_u32_le(&shared, slot6), MCTP_MAGIC_615);
        assert_eq!(rd_u32_le(&shared, slot6 + 0x04), 24 + 7);
        assert_eq!(rd_u32_le(&shared, slot6 + 0x08), MCTP_HEADER_SINGLE_615);
        assert_eq!(rd_u32_le(&shared, slot6 + 0x0c), 0x2510_de7e);
        assert_eq!(rd_u32_le(&shared, slot6 + 0x10), 7);
        assert_eq!(rd_u32_le(&shared, slot6 + 0x18), 69);

        // Exercise RX pop + MCTP_MAGIC_SEEN overwrite + stale skip
        let rx0 = MSGQ_615_STATQ_OFFSET + MSGQ_615_ENTRY_OFF;
        wr_u32_le(&mut shared, rx0, MCTP_MAGIC_615);
        wr_u32_le(&mut shared, rx0 + 0x04, 24 + 8);
        wr_u32_le(&mut shared, rx0 + 0x08, MCTP_HEADER_SINGLE_615);
        wr_u32_le(&mut shared, rx0 + 0x0c, 0x2610_de7e);
        wr_u32_le(&mut shared, rx0 + 0x10, 8);
        wr_u64_le(&mut shared, rx0 + 0x18, 0x0102_0304_0506_0708);
        let mut out = vec![0u8; MSGQ_615_ELEMENT_MAX_BYTES];
        assert_eq!(
            q.rx_pop_frame(&mut shared, 1, &mut out),
            Ok(Msgq615RxPop::Frame {
                bytes: 4096,
                nvdm_type: 0x26,
                payload_len: 8,
                new_rx_tail: 1,
            })
        );
        assert_eq!(rd_u32_le(&shared, rx0), MCTP_MAGIC_SEEN_615);
        assert_eq!(
            u64::from_le_bytes(out[24..32].try_into().unwrap()),
            0x0102_0304_0506_0708
        );

        // Next slot holds a stale SEEN element -> returns Stale and advances tail to 2
        let rx1 = rx0 + 4096;
        wr_u32_le(&mut shared, rx1, MCTP_MAGIC_SEEN_615);
        wr_u32_le(&mut shared, rx1 + 0x04, 24 + 4);
        wr_u32_le(&mut shared, rx1 + 0x08, MCTP_HEADER_SINGLE_615);
        wr_u32_le(&mut shared, rx1 + 0x0c, 0x2510_de7e);
        wr_u32_le(&mut shared, rx1 + 0x10, 4);
        assert_eq!(
            q.rx_pop_frame(&mut shared, 2, &mut out),
            Ok(Msgq615RxPop::Stale { new_rx_tail: 2 })
        );
    }
}
