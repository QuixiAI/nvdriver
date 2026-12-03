//! NVIDIA 580.178.04 GSP-RM synchronous RPC wire codecs and `SWAP_RX` shared
//! message-queue client (`no_std`, zero allocation, kernel-ABI safe).
//!
//! All struct sizes and field offsets are verified by GCC against the 580.178.04
//! reference headers (`gsp_static_config.h`, `g_rpc-structures.h`,
//! `g_sdk-structures.h`, `vgpu_version.h`, `rpc_global_enums.h`) and cross-checked
//! against compiled 580.178.04 `rpc.o`:
//! - `SET_GUEST_SYSTEM_INFO` (`0x01`): `rpc_set_guest_system_info_v03_00` (`0x318` = 792 B)
//! - `SET_GUEST_SYSTEM_INFO_EXT` (`0x40`): `rpc_set_guest_system_info_ext_v25_1B` (`0x10c` = 268 B)
//! - `GET_GSP_STATIC_INFO` (`0x41`): `GspStaticConfigInfo` (`0x700` = 1792 B)
//! - `GSP_INIT_POST_OBJGPU` (`0x4a`): deprecated in 580.178.04 (`rpc_global_enums.h:84`),
//!   never sent by stock 580.178.04 CPU-RM after `GSP_INIT_DONE`.
//! - `ALLOC_ROOT` (`0x02`): `rpc_alloc_root_v07_00` (`0x6c` = 108 B)
//! - `FREE` (`0x0a`): `rpc_free_v03_00` / `NVOS00_PARAMETERS_v03_00` (`0x10` = 16 B)
//! - `MAP_MEMORY_DMA` (`0x0e`): `rpc_map_memory_dma_v03_00` / `NVOS46_PARAMETERS_v03_00` (`0x38` = 56 B)
//! - `UNMAP_MEMORY_DMA` (`0x0f`): `rpc_unmap_memory_dma_v03_00` / `NVOS47_PARAMETERS_v03_00` (`0x28` = 40 B)
//! - `DUP_OBJECT` (`0x15`): `rpc_dup_object_v03_00` / `NVOS55_PARAMETERS_v03_00` (`0x1c` = 28 B)
//! - `UNLOADING_GUEST_DRIVER` (`0x2f`): `rpc_unloading_guest_driver_v1F_07` (`0x08` = 8 B)
//! - `CONTINUATION_RECORD` (`0x47`): `_issueRpcLarge` splitting and bidirectional reassembly
//!   at `pRpc->maxRpcSize = 0xffd0` (max `0xffb0` payload bytes per queue element).
//! - `GSP_RM_CONTROL` (`0x4c`): `rpc_gsp_rm_control_v03_00` (`0x28` = 40 B header + `params[]`)
//! - `GSP_RM_ALLOC` (`0x67`): `rpc_gsp_rm_alloc_v03_00` (`0x20` = 32 B header + `params[]`)
//! - `OS_ERROR_LOG` (`0x1006`): `rpc_os_error_log_v17_00` (`0x110` = 272 B)
//!
//! Note on SM/GPC geometry: in 580.178.04, `GspStaticConfigInfo` carries FB regions,
//! total FB length, `fbp_mask`, `fbio_mask`, `fb_bus_width`, `fb_ram_type`, `l2_cache_size`,
//! `grCapsBits`, `engineCaps`, `SKUInfo`, `gidInfo` (UUID), `gpuNameString`, `bar1PdeBase`,
//! `bar2PdeBase`, `hInternalClient/Device/Subdevice`, and `fwWprLayoutOffset`. Per-GPC
//! TPC/SM masks are not inside `GspStaticConfigInfo`; they are queried through
//! `GSP_RM_CONTROL` (e.g. `NV2080_CTRL_CMD_GR_GET_GPC_MASK` / `GET_TPC_MASK`) on a
//! subdevice handle once the session is live.

use super::{
    gsp_boot::{
        msgq_580_rx_pop, msgq_580_tx_push_rpc_parts, MSGQ_580_ELEMENT_MAX_BYTES,
        MSGQ_580_RPC_MAX_BYTES,
    },
    gsp_rpc::{
        event, func, unpack_message, Error, GspPostNocatRecord, RpcHeader, MSG_ELEM_HEADER_BYTES,
        NV_PGSP_QUEUE_HEAD_0, RPC_HEADER_BYTES,
    },
    gsp_sequencer::SequencerHost,
    gsp_transport,
};
use nv_rs_abi::NvStatus;

/// `NV_VGPU_MSG_FUNCTION_SET_GUEST_SYSTEM_INFO_EXT` (`64` = `0x40`, `rpc_global_enums.h:74`).
pub const FUNC_SET_GUEST_SYSTEM_INFO_EXT: u32 = 0x40;

/// Deprecated in 580.178.04 (`rpc_global_enums.h:84`: `X(GSP, GSP_INIT_POST_OBJGPU, 74) // deprecated`).
/// Kept as a documented constant so callers know not to transmit it on 580.178.04.
pub const FUNC_GSP_INIT_POST_OBJGPU_DEPRECATED: u32 = func::GSP_INIT_POST_OBJGPU;

/// Stock 580.178.04 `VGX_MAJOR_VERSION_NUMBER` (`vgpu_version.h:33`).
pub const VGX_MAJOR_VERSION_580: u32 = 0x2b;
/// Stock 580.178.04 `VGX_MINOR_VERSION_NUMBER` (`vgpu_version.h:34`).
pub const VGX_MINOR_VERSION_580: u32 = 0x13;
/// Minimum host VGX version accepted on retry (`g_rpc-structures.h`: `0x25.0x0e`).
pub const VGX_MIN_MAJOR_580: u32 = 0x25;
pub const VGX_MIN_MINOR_580: u32 = 0x0e;

/// `NV0000_CTRL_CMD_SYSTEM_GET_VGX_SYSTEM_INFO_BUFFER_SIZE` (`256`).
pub const VGX_SYSINFO_STR_BYTES: usize = 0x100;

/// Stock 580.178.04 driver identity strings (`nvUnixVersion.h` + `nvBldVer.h`).
pub const DRIVER_VERSION_580: &str = "580.178.04";
pub const BUILD_BRANCH_580: &str = "r582_73";
pub const BUILD_BRANCH_VERSION_580: &str = "rel/gpu_drv/r580/r582_73-627";
pub const DISPLAY_DRIVER_TITLE_580: &str =
    "Private r582_73 rel/gpu_drv/r580/r582_73-627 unknown";

/// `RMAPI_RPC_FLAGS_*` (`rmapi.h:161-163`).
pub const RMAPI_RPC_FLAGS_NONE: u32 = 0;
pub const RMAPI_RPC_FLAGS_COPYOUT_ON_ERROR: u32 = 1 << 0;
pub const RMAPI_RPC_FLAGS_SERIALIZED: u32 = 1 << 1;

/// `NVOS54_FLAGS_FINN_SERIALIZED` (`nvos.h:2226`).
pub const NVOS54_FLAGS_FINN_SERIALIZED: u32 = 1 << 2;
/// `NVOS64_FLAGS_FINN_SERIALIZED` (`nvos.h:474`).
pub const NVOS64_FLAGS_FINN_SERIALIZED: u32 = 1 << 0;

/// Maximum per-record RPC byte length (`0xffd0`, including 32-byte `rpc_message_header_v`).
pub const MAX_RPC_SIZE_580: usize = MSGQ_580_RPC_MAX_BYTES;
/// Maximum payload bytes carried in a single 580.178.04 RPC record (`0xffb0` = 65456 bytes).
pub const MAX_RPC_PAYLOAD_PER_RECORD_580: usize = MAX_RPC_SIZE_580 - RPC_HEADER_BYTES;

/// GCC-verified wire sizes of 580.178.04 RPC payloads.
pub const SET_GUEST_SYSTEM_INFO_580_BYTES: usize = 0x318; // 792
pub const SET_GUEST_SYSTEM_INFO_EXT_580_BYTES: usize = 0x10c; // 268
pub const GSP_STATIC_CONFIG_INFO_580_BYTES: usize = 0x700; // 1792
pub const ALLOC_ROOT_580_BYTES: usize = 0x6c; // 108
pub const FREE_580_BYTES: usize = 0x10; // 16
pub const DUP_OBJECT_580_BYTES: usize = 0x1c; // 28
pub const MAP_MEMORY_DMA_580_BYTES: usize = 0x38; // 56
pub const UNMAP_MEMORY_DMA_580_BYTES: usize = 0x28; // 40
pub const UNLOADING_GUEST_DRIVER_580_BYTES: usize = 0x08; // 8
pub const GSP_RM_ALLOC_HEADER_580_BYTES: usize = 0x20; // 32
pub const GSP_RM_CONTROL_HEADER_580_BYTES: usize = 0x28; // 40
pub const OS_ERROR_LOG_580_BYTES: usize = 0x110; // 272

/// `NV2080_CTRL_CMD_FB_GET_FB_REGION_INFO_MAX_ENTRIES` (`16`).
pub const MAX_FB_REGIONS_580: usize = 16;
/// `sizeof(NV2080_CTRL_CMD_FB_GET_FB_REGION_FB_REGION_INFO)` (`0x38` = 56 bytes).
pub const FB_REGION_ENTRY_580_BYTES: usize = 0x38;
/// `NV0080_CTRL_GR_CAPS_TBL_SIZE` (`23`).
pub const GR_CAPS_TBL_580_BYTES: usize = 23;
/// `NVGPU_ENGINE_CAPS_MASK_ARRAY_MAX` (`3`).
pub const ENGINE_CAPS_WORDS_580: usize = 3;
/// `NV2080_GPU_MAX_NAME_STRING_LENGTH` (`64`).
pub const GPU_NAME_580_BYTES: usize = 64;

/// GCC-verified field offsets inside `GspStaticConfigInfo` (`0x700` = 1792 bytes).
pub mod static_info_off {
    pub const GR_CAPS_BITS: usize = 0x0000;
    pub const GID_INDEX: usize = 0x0018;
    pub const GID_FLAGS: usize = 0x001c;
    pub const GID_LENGTH: usize = 0x0020;
    pub const GID_DATA: usize = 0x0024;
    pub const SKU_BOARD_ID: usize = 0x0124;
    pub const SKU_CHIP_SKU: usize = 0x0128;
    pub const SKU_CHIP_SKU_MOD: usize = 0x0131;
    pub const SKU_CONFIG_VERSION: usize = 0x0138;
    pub const SKU_PROJECT: usize = 0x013c;
    pub const SKU_PROJECT_SKU: usize = 0x0141;
    pub const SKU_CDP: usize = 0x0146;
    pub const SKU_PROJECT_SKU_MOD: usize = 0x014c;
    pub const SKU_BUSINESS_CYCLE: usize = 0x0150;
    pub const NUM_FB_REGIONS: usize = 0x0158;
    pub const FB_REGIONS: usize = 0x0160;
    pub const SRIOV_TOTAL_VFS: usize = 0x04e0;
    pub const SRIOV_FIRST_VF_OFFSET: usize = 0x04e4;
    pub const SRIOV_BAR0_SIZE: usize = 0x0508;
    pub const SRIOV_BAR1_SIZE: usize = 0x0510;
    pub const SRIOV_BAR2_SIZE: usize = 0x0518;
    pub const SRIOV_MAX_GFID: usize = 0x0530;
    pub const ENGINE_CAPS: usize = 0x0534;
    pub const POISON_FUSE_ENABLED: usize = 0x0540;
    pub const FB_LENGTH: usize = 0x0548;
    pub const FBIO_MASK: usize = 0x0550;
    pub const FB_BUS_WIDTH: usize = 0x0558;
    pub const FB_RAM_TYPE: usize = 0x055c;
    pub const FBP_MASK: usize = 0x0560;
    pub const L2_CACHE_SIZE: usize = 0x0568;
    pub const GPU_NAME_STRING: usize = 0x056c;
    pub const GPU_SHORT_NAME_STRING: usize = 0x05ac;
    pub const GPU_NAME_UNICODE: usize = 0x05ec;
    pub const B_GPU_INTERNAL_SKU: usize = 0x066c;
    pub const B_IS_QUADRO_GENERIC: usize = 0x066d;
    pub const B_IS_QUADRO_AD: usize = 0x066e;
    pub const B_IS_NVIDIA_NVS: usize = 0x066f;
    pub const B_IS_VGX: usize = 0x0670;
    pub const B_GEFORCE_SMB: usize = 0x0671;
    pub const B_IS_TITAN: usize = 0x0672;
    pub const B_IS_TESLA: usize = 0x0673;
    pub const B_IS_MOBILE: usize = 0x0674;
    pub const B_IS_MIG_SUPPORTED: usize = 0x0679;
    pub const BAR1_PDE_BASE: usize = 0x0680;
    pub const BAR2_PDE_BASE: usize = 0x0688;
    pub const B_VBIOS_VALID: usize = 0x0690;
    pub const VBIOS_SUB_VENDOR: usize = 0x0694;
    pub const VBIOS_SUB_DEVICE: usize = 0x0698;
    pub const B_PAGE_RETIREMENT_SUPPORTED: usize = 0x069c;
    pub const B_SPLIT_VAS: usize = 0x069d;
    pub const B_CL_ROOTPORT_NOSNOOP_WAR: usize = 0x069e;
    pub const DISPLAYLESS_MAX_HEADS: usize = 0x06a0;
    pub const DISPLAYLESS_MAX_RES: usize = 0x06a8;
    pub const DISPLAYLESS_MAX_PIXELS: usize = 0x06b8;
    pub const H_INTERNAL_CLIENT: usize = 0x06c0;
    pub const H_INTERNAL_DEVICE: usize = 0x06c4;
    pub const H_INTERNAL_SUBDEVICE: usize = 0x06c8;
    pub const B_SELF_HOSTED_MODE: usize = 0x06cc;
    pub const B_ATS_SUPPORTED: usize = 0x06cd;
    pub const B_IS_GPU_UEFI: usize = 0x06ce;
    pub const B_IS_EFI_INIT: usize = 0x06cf;
    pub const ECID_INFO: usize = 0x06d0;
    pub const FW_WPR_NON_WPR_HEAP_OFFSET: usize = 0x06e8;
    pub const FW_WPR_FRTS_OFFSET: usize = 0x06f0;
    pub const B_SYSTEM_REBOOT_REQUIRED: usize = 0x06f8;
}

#[inline]
fn zero_slice_novec(dst: &mut [u8]) {
    let (chunks, rem) = dst.as_chunks_mut::<8>();
    for c in chunks {
        *c = core::hint::black_box(0u64).to_ne_bytes();
    }
    for b in rem {
        *b = core::hint::black_box(0);
    }
}

#[inline]
fn copy_slice_novec(dst: &mut [u8], src: &[u8]) {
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

#[inline]
fn copy_cstr_novec(dst: &mut [u8], src: &[u8]) {
    if dst.is_empty() {
        return;
    }
    let max_copy = dst.len() - 1;
    let n = if src.len() < max_copy {
        src.len()
    } else {
        max_copy
    };
    let mut i = 0usize;
    while i < n {
        let b = src[i];
        if b == 0 {
            break;
        }
        dst[i] = core::hint::black_box(b);
        i += 1;
    }
    dst[i] = core::hint::black_box(0);
}

#[cfg(test)]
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
    u64::from(rd_u32_le(buf, off)) | (u64::from(rd_u32_le(buf, off + 4)) << 32)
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
    wr_u32_le(buf, off, v as u32);
    wr_u32_le(buf, off + 4, (v >> 32) as u32);
}

/// Inputs for `SET_GUEST_SYSTEM_INFO` (`0x01`, `rpc_set_guest_system_info_v03_00`, `0x318` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetGuestSystemInfo580<'a> {
    pub vgx_major: u32,
    pub vgx_minor: u32,
    pub guest_cl_num: u32,
    pub driver_version: &'a [u8],
    pub branch_version: &'a [u8],
    pub driver_title: &'a [u8],
}

impl<'a> SetGuestSystemInfo580<'a> {
    /// Stock 580.178.04 bare-metal Linux values verified against open-gpu-kernel-modules 580.178.04.
    pub const fn stock_580() -> Self {
        Self {
            vgx_major: VGX_MAJOR_VERSION_580,
            vgx_minor: VGX_MINOR_VERSION_580,
            guest_cl_num: 0,
            driver_version: DRIVER_VERSION_580.as_bytes(),
            branch_version: BUILD_BRANCH_VERSION_580.as_bytes(),
            driver_title: DISPLAY_DRIVER_TITLE_580.as_bytes(),
        }
    }

    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < SET_GUEST_SYSTEM_INFO_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice_novec(&mut out[..SET_GUEST_SYSTEM_INFO_580_BYTES]);
        wr_u32_le(out, 0x000, self.vgx_major);
        wr_u32_le(out, 0x004, self.vgx_minor);
        wr_u32_le(out, 0x008, VGX_SYSINFO_STR_BYTES as u32);
        wr_u32_le(out, 0x00c, VGX_SYSINFO_STR_BYTES as u32);
        wr_u32_le(out, 0x010, VGX_SYSINFO_STR_BYTES as u32);
        wr_u32_le(out, 0x014, self.guest_cl_num);
        copy_cstr_novec(&mut out[0x018..0x118], self.driver_version);
        copy_cstr_novec(&mut out[0x118..0x218], self.branch_version);
        copy_cstr_novec(&mut out[0x218..0x318], self.driver_title);
        Ok(SET_GUEST_SYSTEM_INFO_580_BYTES)
    }
}

/// Negotiated VGX version decoded from the `SET_GUEST_SYSTEM_INFO` reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetGuestSystemInfoReply580 {
    pub vgx_major: u32,
    pub vgx_minor: u32,
}

impl SetGuestSystemInfoReply580 {
    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 8 {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            vgx_major: rd_u32_le(bytes, 0x00),
            vgx_minor: rd_u32_le(bytes, 0x04),
        })
    }

    /// True if `(vgx_major, vgx_minor)` meets the 580.178.04 minimum (`0x25.0x0e`).
    pub const fn meets_min_580(&self) -> bool {
        ((self.vgx_major << 16) | (self.vgx_minor & 0xffff))
            >= ((VGX_MIN_MAJOR_580 << 16) | VGX_MIN_MINOR_580)
    }
}

/// Inputs for `SET_GUEST_SYSTEM_INFO_EXT` (`0x40`, `rpc_set_guest_system_info_ext_v25_1B`, `0x10c` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetGuestSystemInfoExt580<'a> {
    pub driver_branch: &'a [u8],
    pub domain: u32,
    pub bus: u16,
    pub device: u16,
    pub grid_build_csp: u32,
}

impl<'a> SetGuestSystemInfoExt580<'a> {
    pub const fn stock_580(domain: u32, bus: u16, device: u16) -> Self {
        Self {
            driver_branch: BUILD_BRANCH_580.as_bytes(),
            domain,
            bus,
            device,
            grid_build_csp: 0,
        }
    }

    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < SET_GUEST_SYSTEM_INFO_EXT_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice_novec(&mut out[..SET_GUEST_SYSTEM_INFO_EXT_580_BYTES]);
        copy_cstr_novec(&mut out[0x000..0x100], self.driver_branch);
        wr_u32_le(out, 0x100, self.domain);
        wr_u16_le(out, 0x104, self.bus);
        wr_u16_le(out, 0x106, self.device);
        wr_u32_le(out, 0x108, self.grid_build_csp);
        Ok(SET_GUEST_SYSTEM_INFO_EXT_580_BYTES)
    }
}

/// One FB region entry decoded from `GspStaticConfigInfo.fbRegionInfoParams.fbRegion[i]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FbRegionInfo580 {
    pub base: u64,
    pub limit: u64,
    pub reserved: u64,
    pub performance: u32,
    pub support_compressed: bool,
    pub support_iso: bool,
    pub protected: bool,
}

impl FbRegionInfo580 {
    pub const fn zeroed() -> Self {
        Self {
            base: 0,
            limit: 0,
            reserved: 0,
            performance: 0,
            support_compressed: false,
            support_iso: false,
            protected: false,
        }
    }

    /// Inclusive byte span (`limit - base + 1`) when `limit >= base`.
    pub const fn span_bytes(&self) -> u64 {
        if self.limit >= self.base {
            (self.limit - self.base).saturating_add(1)
        } else {
            0
        }
    }
}

/// Compact, copy-safe summary of `GspStaticConfigInfo580` suitable for passing on kernel stacks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GspStaticConfigSummary580 {
    pub uuid: [u8; 16],
    pub uuid_valid: bool,
    pub fb_length: u64,
    pub usable_fb_bytes: u64,
    pub usable_fb_base: u64,
    pub usable_fb_limit: u64,
    /// True only when GSP-RM reported at least one usable FB region (`largest_usable_fb_region`
    /// returned `Some`), false when `fill_summary` fell back to `[0, fb_length - 1]`.
    pub usable_fb_from_gsp: bool,
    pub reserved_fb_bytes: u64,
    pub num_fb_regions: u32,
    pub fbp_mask: u64,
    pub fbio_mask: u64,
    pub fb_bus_width: u32,
    pub fb_ram_type: u32,
    pub l2_cache_size: u32,
    pub bar1_pde_base: u64,
    pub bar2_pde_base: u64,
    pub h_internal_client: u32,
    pub h_internal_device: u32,
    pub h_internal_subdevice: u32,
    pub fw_wpr_non_wpr_heap_offset: u64,
    pub fw_wpr_frts_offset: u64,
    pub sriov_max_gfid: u32,
    pub is_mig_supported: bool,
    pub poison_fuse_enabled: bool,
    pub system_reboot_required: bool,
}

impl GspStaticConfigSummary580 {
    pub const ZERO: Self = Self {
        uuid: [0; 16],
        uuid_valid: false,
        fb_length: 0,
        usable_fb_bytes: 0,
        usable_fb_base: 0,
        usable_fb_limit: 0,
        usable_fb_from_gsp: false,
        reserved_fb_bytes: 0,
        num_fb_regions: 0,
        fbp_mask: 0,
        fbio_mask: 0,
        fb_bus_width: 0,
        fb_ram_type: 0,
        l2_cache_size: 0,
        bar1_pde_base: 0,
        bar2_pde_base: 0,
        h_internal_client: 0,
        h_internal_device: 0,
        h_internal_subdevice: 0,
        fw_wpr_non_wpr_heap_offset: 0,
        fw_wpr_frts_offset: 0,
        sriov_max_gfid: 0,
        is_mig_supported: false,
        poison_fuse_enabled: false,
        system_reboot_required: false,
    };
}

/// Decoded 580.178.04 `GspStaticConfigInfo` (`GET_GSP_STATIC_INFO` `0x41`, `0x700` = 1792 bytes).
///
/// Store inside a heap-allocated workspace in kernel code and populate in place via
/// [`GspStaticConfigInfo580::decode_into`] so no large copy ever lands on a kernel stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspStaticConfigInfo580 {
    pub gr_caps_bits: [u8; GR_CAPS_TBL_580_BYTES],
    pub gid_index: u32,
    pub gid_flags: u32,
    pub gid_length: u32,
    /// First 64 bytes of `gidInfo.data` (covers both 16-byte binary SHA1 and 41-byte ASCII UUID).
    pub gid_data: [u8; 64],
    pub sku_board_id: u32,
    pub sku_config_version: u32,
    pub sku_business_cycle: u32,
    pub chip_sku: [u8; 9],
    pub chip_sku_mod: [u8; 5],
    pub project: [u8; 5],
    pub project_sku: [u8; 5],
    pub num_fb_regions: u32,
    pub fb_regions: [FbRegionInfo580; MAX_FB_REGIONS_580],
    pub sriov_total_vfs: u32,
    pub sriov_first_vf_offset: u32,
    pub sriov_bar0_size: u64,
    pub sriov_bar1_size: u64,
    pub sriov_bar2_size: u64,
    pub sriov_max_gfid: u32,
    pub engine_caps: [u32; ENGINE_CAPS_WORDS_580],
    pub poison_fuse_enabled: bool,
    pub fb_length: u64,
    pub fbio_mask: u64,
    pub fb_bus_width: u32,
    pub fb_ram_type: u32,
    pub fbp_mask: u64,
    pub l2_cache_size: u32,
    pub gpu_name: [u8; GPU_NAME_580_BYTES],
    pub gpu_short_name: [u8; GPU_NAME_580_BYTES],
    pub is_internal_sku: bool,
    pub is_quadro: bool,
    pub is_tesla: bool,
    pub is_titan: bool,
    pub is_mig_supported: bool,
    pub bar1_pde_base: u64,
    pub bar2_pde_base: u64,
    pub vbios_valid: bool,
    pub vbios_sub_vendor: u32,
    pub vbios_sub_device: u32,
    pub page_retirement_supported: bool,
    pub split_vas_between_server_client_rm: bool,
    pub cl_rootport_needs_nosnoop_war: bool,
    pub displayless_max_heads: u32,
    pub displayless_max_pixels: u64,
    pub h_internal_client: u32,
    pub h_internal_device: u32,
    pub h_internal_subdevice: u32,
    pub self_hosted_mode: bool,
    pub ats_supported: bool,
    pub is_gpu_uefi: bool,
    pub is_efi_init: bool,
    pub ecid: [[u32; 3]; 2],
    pub fw_wpr_non_wpr_heap_offset: u64,
    pub fw_wpr_frts_offset: u64,
    pub system_reboot_required: bool,
}

impl GspStaticConfigInfo580 {
    pub const fn zeroed() -> Self {
        Self {
            gr_caps_bits: [0; GR_CAPS_TBL_580_BYTES],
            gid_index: 0,
            gid_flags: 0,
            gid_length: 0,
            gid_data: [0; 64],
            sku_board_id: 0,
            sku_config_version: 0,
            sku_business_cycle: 0,
            chip_sku: [0; 9],
            chip_sku_mod: [0; 5],
            project: [0; 5],
            project_sku: [0; 5],
            num_fb_regions: 0,
            fb_regions: [FbRegionInfo580::zeroed(); MAX_FB_REGIONS_580],
            sriov_total_vfs: 0,
            sriov_first_vf_offset: 0,
            sriov_bar0_size: 0,
            sriov_bar1_size: 0,
            sriov_bar2_size: 0,
            sriov_max_gfid: 0,
            engine_caps: [0; ENGINE_CAPS_WORDS_580],
            poison_fuse_enabled: false,
            fb_length: 0,
            fbio_mask: 0,
            fb_bus_width: 0,
            fb_ram_type: 0,
            fbp_mask: 0,
            l2_cache_size: 0,
            gpu_name: [0; GPU_NAME_580_BYTES],
            gpu_short_name: [0; GPU_NAME_580_BYTES],
            is_internal_sku: false,
            is_quadro: false,
            is_tesla: false,
            is_titan: false,
            is_mig_supported: false,
            bar1_pde_base: 0,
            bar2_pde_base: 0,
            vbios_valid: false,
            vbios_sub_vendor: 0,
            vbios_sub_device: 0,
            page_retirement_supported: false,
            split_vas_between_server_client_rm: false,
            cl_rootport_needs_nosnoop_war: false,
            displayless_max_heads: 0,
            displayless_max_pixels: 0,
            h_internal_client: 0,
            h_internal_device: 0,
            h_internal_subdevice: 0,
            self_hosted_mode: false,
            ats_supported: false,
            is_gpu_uefi: false,
            is_efi_init: false,
            ecid: [[0; 3]; 2],
            fw_wpr_non_wpr_heap_offset: 0,
            fw_wpr_frts_offset: 0,
            system_reboot_required: false,
        }
    }

    /// Decodes a raw 1792-byte (`0x700`) 580.178.04 `GspStaticConfigInfo` reply in place.
    #[inline(never)]
    pub fn decode_into(&mut self, bytes: &[u8]) -> Result<(), Error> {
        use static_info_off as o;
        if bytes.len() < GSP_STATIC_CONFIG_INFO_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        copy_slice_novec(
            &mut self.gr_caps_bits,
            &bytes[o::GR_CAPS_BITS..o::GR_CAPS_BITS + GR_CAPS_TBL_580_BYTES],
        );
        self.gid_index = rd_u32_le(bytes, o::GID_INDEX);
        self.gid_flags = rd_u32_le(bytes, o::GID_FLAGS);
        self.gid_length = rd_u32_le(bytes, o::GID_LENGTH);
        zero_slice_novec(&mut self.gid_data);
        let gid_copy = (self.gid_length as usize).min(self.gid_data.len());
        copy_slice_novec(
            &mut self.gid_data[..gid_copy],
            &bytes[o::GID_DATA..o::GID_DATA + gid_copy],
        );

        self.sku_board_id = rd_u32_le(bytes, o::SKU_BOARD_ID);
        copy_slice_novec(
            &mut self.chip_sku,
            &bytes[o::SKU_CHIP_SKU..o::SKU_CHIP_SKU + 9],
        );
        copy_slice_novec(
            &mut self.chip_sku_mod,
            &bytes[o::SKU_CHIP_SKU_MOD..o::SKU_CHIP_SKU_MOD + 5],
        );
        self.sku_config_version = rd_u32_le(bytes, o::SKU_CONFIG_VERSION);
        copy_slice_novec(
            &mut self.project,
            &bytes[o::SKU_PROJECT..o::SKU_PROJECT + 5],
        );
        copy_slice_novec(
            &mut self.project_sku,
            &bytes[o::SKU_PROJECT_SKU..o::SKU_PROJECT_SKU + 5],
        );
        self.sku_business_cycle = rd_u32_le(bytes, o::SKU_BUSINESS_CYCLE);

        let raw_regions = rd_u32_le(bytes, o::NUM_FB_REGIONS);
        self.num_fb_regions = raw_regions.min(MAX_FB_REGIONS_580 as u32);
        let mut i = 0usize;
        while i < MAX_FB_REGIONS_580 {
            if i < self.num_fb_regions as usize {
                let base_off = o::FB_REGIONS + i * FB_REGION_ENTRY_580_BYTES;
                self.fb_regions[i] = FbRegionInfo580 {
                    base: rd_u64_le(bytes, base_off),
                    limit: rd_u64_le(bytes, base_off + 0x08),
                    reserved: rd_u64_le(bytes, base_off + 0x10),
                    performance: rd_u32_le(bytes, base_off + 0x18),
                    support_compressed: bytes[base_off + 0x1c] != 0,
                    support_iso: bytes[base_off + 0x1d] != 0,
                    protected: bytes[base_off + 0x1e] != 0,
                };
            } else {
                self.fb_regions[i] = FbRegionInfo580::zeroed();
            }
            i += 1;
        }

        self.sriov_total_vfs = rd_u32_le(bytes, o::SRIOV_TOTAL_VFS);
        self.sriov_first_vf_offset = rd_u32_le(bytes, o::SRIOV_FIRST_VF_OFFSET);
        self.sriov_bar0_size = rd_u64_le(bytes, o::SRIOV_BAR0_SIZE);
        self.sriov_bar1_size = rd_u64_le(bytes, o::SRIOV_BAR1_SIZE);
        self.sriov_bar2_size = rd_u64_le(bytes, o::SRIOV_BAR2_SIZE);
        self.sriov_max_gfid = rd_u32_le(bytes, o::SRIOV_MAX_GFID);

        let mut e = 0usize;
        while e < ENGINE_CAPS_WORDS_580 {
            self.engine_caps[e] = rd_u32_le(bytes, o::ENGINE_CAPS + e * 4);
            e += 1;
        }
        self.poison_fuse_enabled = bytes[o::POISON_FUSE_ENABLED] != 0;
        self.fb_length = rd_u64_le(bytes, o::FB_LENGTH);
        self.fbio_mask = rd_u64_le(bytes, o::FBIO_MASK);
        self.fb_bus_width = rd_u32_le(bytes, o::FB_BUS_WIDTH);
        self.fb_ram_type = rd_u32_le(bytes, o::FB_RAM_TYPE);
        self.fbp_mask = rd_u64_le(bytes, o::FBP_MASK);
        self.l2_cache_size = rd_u32_le(bytes, o::L2_CACHE_SIZE);

        copy_slice_novec(
            &mut self.gpu_name,
            &bytes[o::GPU_NAME_STRING..o::GPU_NAME_STRING + GPU_NAME_580_BYTES],
        );
        copy_slice_novec(
            &mut self.gpu_short_name,
            &bytes[o::GPU_SHORT_NAME_STRING..o::GPU_SHORT_NAME_STRING + GPU_NAME_580_BYTES],
        );
        self.is_internal_sku = bytes[o::B_GPU_INTERNAL_SKU] != 0;
        self.is_quadro = bytes[o::B_IS_QUADRO_GENERIC] != 0 || bytes[o::B_IS_QUADRO_AD] != 0;
        self.is_titan = bytes[o::B_IS_TITAN] != 0;
        self.is_tesla = bytes[o::B_IS_TESLA] != 0;
        self.is_mig_supported = bytes[o::B_IS_MIG_SUPPORTED] != 0;

        self.bar1_pde_base = rd_u64_le(bytes, o::BAR1_PDE_BASE);
        self.bar2_pde_base = rd_u64_le(bytes, o::BAR2_PDE_BASE);
        self.vbios_valid = bytes[o::B_VBIOS_VALID] != 0;
        self.vbios_sub_vendor = rd_u32_le(bytes, o::VBIOS_SUB_VENDOR);
        self.vbios_sub_device = rd_u32_le(bytes, o::VBIOS_SUB_DEVICE);
        self.page_retirement_supported = bytes[o::B_PAGE_RETIREMENT_SUPPORTED] != 0;
        self.split_vas_between_server_client_rm = bytes[o::B_SPLIT_VAS] != 0;
        self.cl_rootport_needs_nosnoop_war = bytes[o::B_CL_ROOTPORT_NOSNOOP_WAR] != 0;
        self.displayless_max_heads = rd_u32_le(bytes, o::DISPLAYLESS_MAX_HEADS + 4);
        self.displayless_max_pixels = rd_u64_le(bytes, o::DISPLAYLESS_MAX_PIXELS);
        self.h_internal_client = rd_u32_le(bytes, o::H_INTERNAL_CLIENT);
        self.h_internal_device = rd_u32_le(bytes, o::H_INTERNAL_DEVICE);
        self.h_internal_subdevice = rd_u32_le(bytes, o::H_INTERNAL_SUBDEVICE);
        self.self_hosted_mode = bytes[o::B_SELF_HOSTED_MODE] != 0;
        self.ats_supported = bytes[o::B_ATS_SUPPORTED] != 0;
        self.is_gpu_uefi = bytes[o::B_IS_GPU_UEFI] != 0;
        self.is_efi_init = bytes[o::B_IS_EFI_INIT] != 0;

        let mut g = 0usize;
        while g < 2 {
            let eoff = o::ECID_INFO + g * 12;
            self.ecid[g][0] = rd_u32_le(bytes, eoff);
            self.ecid[g][1] = rd_u32_le(bytes, eoff + 4);
            self.ecid[g][2] = rd_u32_le(bytes, eoff + 8);
            g += 1;
        }
        self.fw_wpr_non_wpr_heap_offset = rd_u64_le(bytes, o::FW_WPR_NON_WPR_HEAP_OFFSET);
        self.fw_wpr_frts_offset = rd_u64_le(bytes, o::FW_WPR_FRTS_OFFSET);
        self.system_reboot_required = bytes[o::B_SYSTEM_REBOOT_REQUIRED] != 0;
        Ok(())
    }

    /// Computes usable and reserved FB byte totals matching `memmgrInitBaseFbRegions_FWCLIENT`.
    pub fn fb_region_totals(&self) -> (u64, u64) {
        let mut usable = 0u64;
        let mut reserved = 0u64;
        let count = (self.num_fb_regions as usize).min(MAX_FB_REGIONS_580);
        let mut i = 0usize;
        while i < count {
            let r = &self.fb_regions[i];
            if r.reserved != 0 {
                reserved = reserved.saturating_add(r.reserved);
            } else {
                usable = usable.saturating_add(r.span_bytes());
            }
            i += 1;
        }
        (usable, reserved)
    }

    pub fn gpu_name_bytes(&self) -> &[u8] {
        cstr_prefix(&self.gpu_name)
    }

    pub fn gpu_short_name_bytes(&self) -> &[u8] {
        cstr_prefix(&self.gpu_short_name)
    }

    pub fn gid_bytes(&self) -> &[u8] {
        let n = (self.gid_length as usize).min(self.gid_data.len());
        &self.gid_data[..n]
    }

    /// Finds the largest non-reserved, non-protected usable FB region `[base, limit]` (inclusive).
    pub fn largest_usable_fb_region(&self) -> Option<(u64, u64)> {
        let count = (self.num_fb_regions as usize).min(MAX_FB_REGIONS_580);
        let mut best: Option<(u64, u64, u64)> = None;
        let mut i = 0usize;
        while i < count {
            let r = &self.fb_regions[i];
            if r.reserved == 0 && !r.protected {
                let span = r.span_bytes();
                if span != 0 && best.is_none_or(|(_, _, bs)| span > bs) {
                    best = Some((r.base, r.limit, span));
                }
            }
            i += 1;
        }
        best.map(|(base, limit, _)| (base, limit))
    }

    #[inline(never)]
    pub fn fill_summary(&self, out: &mut GspStaticConfigSummary580) {
        let (usable_fb_bytes, reserved_fb_bytes) = self.fb_region_totals();
        let mut nonzero_uuid = false;
        let mut u = 0usize;
        while u < 16 {
            let b = if self.gid_length >= 16 {
                self.gid_data[u]
            } else {
                0
            };
            out.uuid[u] = core::hint::black_box(b);
            if b != 0 {
                nonzero_uuid = true;
            }
            u += 1;
        }
        out.uuid_valid = self.gid_length >= 16 && nonzero_uuid;
        out.fb_length = self.fb_length;
        out.usable_fb_bytes = usable_fb_bytes;
        let (usable_base, usable_limit, usable_from_gsp) = match self.largest_usable_fb_region() {
            Some((b, l)) => (b, l, true),
            None => (0, self.fb_length.saturating_sub(1), false),
        };
        out.usable_fb_base = usable_base;
        out.usable_fb_limit = usable_limit;
        out.usable_fb_from_gsp = usable_from_gsp;
        out.reserved_fb_bytes = reserved_fb_bytes;
        out.num_fb_regions = self.num_fb_regions;
        out.fbp_mask = self.fbp_mask;
        out.fbio_mask = self.fbio_mask;
        out.fb_bus_width = self.fb_bus_width;
        out.fb_ram_type = self.fb_ram_type;
        out.l2_cache_size = self.l2_cache_size;
        out.bar1_pde_base = self.bar1_pde_base;
        out.bar2_pde_base = self.bar2_pde_base;
        out.h_internal_client = self.h_internal_client;
        out.h_internal_device = self.h_internal_device;
        out.h_internal_subdevice = self.h_internal_subdevice;
        out.fw_wpr_non_wpr_heap_offset = self.fw_wpr_non_wpr_heap_offset;
        out.fw_wpr_frts_offset = self.fw_wpr_frts_offset;
        out.sriov_max_gfid = self.sriov_max_gfid;
        out.is_mig_supported = self.is_mig_supported;
        out.poison_fuse_enabled = self.poison_fuse_enabled;
        out.system_reboot_required = self.system_reboot_required;
    }

    #[inline(never)]
    pub fn summary(&self) -> GspStaticConfigSummary580 {
        let mut out = GspStaticConfigSummary580::default();
        self.fill_summary(&mut out);
        out
    }
}

fn cstr_prefix(buf: &[u8]) -> &[u8] {
    let mut i = 0usize;
    while i < buf.len() && buf[i] != 0 {
        i += 1;
    }
    &buf[..i]
}

/// `ALLOC_ROOT` (`0x02`, `rpc_alloc_root_v07_00`, `0x6c` = 108 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocRootRequest580<'a> {
    pub h_client: u32,
    pub process_id: u32,
    pub process_name: &'a [u8],
}

impl<'a> AllocRootRequest580<'a> {
    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < ALLOC_ROOT_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice_novec(&mut out[..ALLOC_ROOT_580_BYTES]);
        wr_u32_le(out, 0x00, self.h_client);
        wr_u32_le(out, 0x04, self.process_id);
        copy_cstr_novec(&mut out[0x08..0x6c], self.process_name);
        Ok(ALLOC_ROOT_580_BYTES)
    }
}

/// `GSP_RM_ALLOC` (`0x67`, `rpc_gsp_rm_alloc_v03_00`, `0x20` = 32-byte header + `params[]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GspRmAllocHeader580 {
    pub h_client: u32,    // +0x00
    pub h_parent: u32,    // +0x04
    pub h_object: u32,    // +0x08
    pub h_class: u32,     // +0x0c
    pub status: u32,      // +0x10
    pub params_size: u32, // +0x14
    pub flags: u32,       // +0x18 (`RMAPI_RPC_FLAGS_*`)
}

impl GspRmAllocHeader580 {
    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < GSP_RM_ALLOC_HEADER_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice_novec(&mut out[..GSP_RM_ALLOC_HEADER_580_BYTES]);
        wr_u32_le(out, 0x00, self.h_client);
        wr_u32_le(out, 0x04, self.h_parent);
        wr_u32_le(out, 0x08, self.h_object);
        wr_u32_le(out, 0x0c, self.h_class);
        wr_u32_le(out, 0x10, self.status);
        wr_u32_le(out, 0x14, self.params_size);
        wr_u32_le(out, 0x18, self.flags);
        Ok(GSP_RM_ALLOC_HEADER_580_BYTES)
    }

    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < GSP_RM_ALLOC_HEADER_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32_le(bytes, 0x00),
            h_parent: rd_u32_le(bytes, 0x04),
            h_object: rd_u32_le(bytes, 0x08),
            h_class: rd_u32_le(bytes, 0x0c),
            status: rd_u32_le(bytes, 0x10),
            params_size: rd_u32_le(bytes, 0x14),
            flags: rd_u32_le(bytes, 0x18),
        })
    }
}

/// `GSP_RM_CONTROL` (`0x4c`, `rpc_gsp_rm_control_v03_00`, `0x28` = 40-byte header + `params[]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GspRmControlHeader580 {
    pub h_client: u32,            // +0x00
    pub h_object: u32,            // +0x04
    pub cmd: u32,                 // +0x08
    pub status: u32,              // +0x0c
    pub params_size: u32,         // +0x10
    pub rmapi_rpc_flags: u32,     // +0x14 (`RMAPI_RPC_FLAGS_*`)
    pub rmctrl_flags: u32,        // +0x18
    pub rmctrl_access_right: u32, // +0x1c
    pub reserved0: u64,           // +0x20
}

impl GspRmControlHeader580 {
    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < GSP_RM_CONTROL_HEADER_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice_novec(&mut out[..GSP_RM_CONTROL_HEADER_580_BYTES]);
        wr_u32_le(out, 0x00, self.h_client);
        wr_u32_le(out, 0x04, self.h_object);
        wr_u32_le(out, 0x08, self.cmd);
        wr_u32_le(out, 0x0c, self.status);
        wr_u32_le(out, 0x10, self.params_size);
        wr_u32_le(out, 0x14, self.rmapi_rpc_flags);
        wr_u32_le(out, 0x18, self.rmctrl_flags);
        wr_u32_le(out, 0x1c, self.rmctrl_access_right);
        wr_u64_le(out, 0x20, self.reserved0);
        Ok(GSP_RM_CONTROL_HEADER_580_BYTES)
    }

    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < GSP_RM_CONTROL_HEADER_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32_le(bytes, 0x00),
            h_object: rd_u32_le(bytes, 0x04),
            cmd: rd_u32_le(bytes, 0x08),
            status: rd_u32_le(bytes, 0x0c),
            params_size: rd_u32_le(bytes, 0x10),
            rmapi_rpc_flags: rd_u32_le(bytes, 0x14),
            rmctrl_flags: rd_u32_le(bytes, 0x18),
            rmctrl_access_right: rd_u32_le(bytes, 0x1c),
            reserved0: rd_u64_le(bytes, 0x20),
        })
    }
}

/// `FREE` (`0x0a`, `rpc_free_v03_00` = `NVOS00_PARAMETERS_v03_00`, `0x10` = 16 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FreeParams580 {
    pub h_root: u32,          // +0x00
    pub h_object_parent: u32, // +0x04
    pub h_object_old: u32,    // +0x08
    pub status: u32,          // +0x0c
}

impl FreeParams580 {
    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < FREE_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        wr_u32_le(out, 0x00, self.h_root);
        wr_u32_le(out, 0x04, self.h_object_parent);
        wr_u32_le(out, 0x08, self.h_object_old);
        wr_u32_le(out, 0x0c, self.status);
        Ok(FREE_580_BYTES)
    }

    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < FREE_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            h_root: rd_u32_le(bytes, 0x00),
            h_object_parent: rd_u32_le(bytes, 0x04),
            h_object_old: rd_u32_le(bytes, 0x08),
            status: rd_u32_le(bytes, 0x0c),
        })
    }
}

/// `DUP_OBJECT` (`0x15`, `rpc_dup_object_v03_00` = `NVOS55_PARAMETERS_v03_00`, `0x1c` = 28 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DupObjectParams580 {
    pub h_client: u32,     // +0x00
    pub h_parent: u32,     // +0x04
    pub h_object: u32,     // +0x08
    pub h_client_src: u32, // +0x0c
    pub h_object_src: u32, // +0x10
    pub flags: u32,        // +0x14
    pub status: u32,       // +0x18
}

impl DupObjectParams580 {
    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < DUP_OBJECT_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        wr_u32_le(out, 0x00, self.h_client);
        wr_u32_le(out, 0x04, self.h_parent);
        wr_u32_le(out, 0x08, self.h_object);
        wr_u32_le(out, 0x0c, self.h_client_src);
        wr_u32_le(out, 0x10, self.h_object_src);
        wr_u32_le(out, 0x14, self.flags);
        wr_u32_le(out, 0x18, self.status);
        Ok(DUP_OBJECT_580_BYTES)
    }

    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < DUP_OBJECT_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32_le(bytes, 0x00),
            h_parent: rd_u32_le(bytes, 0x04),
            h_object: rd_u32_le(bytes, 0x08),
            h_client_src: rd_u32_le(bytes, 0x0c),
            h_object_src: rd_u32_le(bytes, 0x10),
            flags: rd_u32_le(bytes, 0x14),
            status: rd_u32_le(bytes, 0x18),
        })
    }
}

/// `MAP_MEMORY_DMA` (`0x0e`, `rpc_map_memory_dma_v03_00` = `NVOS46_PARAMETERS_v03_00`, `0x38` = 56 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapMemoryDmaParams580 {
    pub h_client: u32,   // +0x00
    pub h_device: u32,   // +0x04
    pub h_dma: u32,      // +0x08
    pub h_memory: u32,   // +0x0c
    pub offset: u64,     // +0x10
    pub length: u64,     // +0x18
    pub flags: u32,      // +0x20 (+0x24..+0x28 pad)
    pub dma_offset: u64, // +0x28 (IN/OUT)
    pub status: u32,     // +0x30 (+0x34..+0x38 pad)
}

impl MapMemoryDmaParams580 {
    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < MAP_MEMORY_DMA_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice_novec(&mut out[..MAP_MEMORY_DMA_580_BYTES]);
        wr_u32_le(out, 0x00, self.h_client);
        wr_u32_le(out, 0x04, self.h_device);
        wr_u32_le(out, 0x08, self.h_dma);
        wr_u32_le(out, 0x0c, self.h_memory);
        wr_u64_le(out, 0x10, self.offset);
        wr_u64_le(out, 0x18, self.length);
        wr_u32_le(out, 0x20, self.flags);
        wr_u64_le(out, 0x28, self.dma_offset);
        wr_u32_le(out, 0x30, self.status);
        Ok(MAP_MEMORY_DMA_580_BYTES)
    }

    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < MAP_MEMORY_DMA_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32_le(bytes, 0x00),
            h_device: rd_u32_le(bytes, 0x04),
            h_dma: rd_u32_le(bytes, 0x08),
            h_memory: rd_u32_le(bytes, 0x0c),
            offset: rd_u64_le(bytes, 0x10),
            length: rd_u64_le(bytes, 0x18),
            flags: rd_u32_le(bytes, 0x20),
            dma_offset: rd_u64_le(bytes, 0x28),
            status: rd_u32_le(bytes, 0x30),
        })
    }
}

/// `UNMAP_MEMORY_DMA` (`0x0f`, `rpc_unmap_memory_dma_v03_00` = `NVOS47_PARAMETERS_v03_00`, `0x28` = 40 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnmapMemoryDmaParams580 {
    pub h_client: u32,   // +0x00
    pub h_device: u32,   // +0x04
    pub h_dma: u32,      // +0x08
    pub h_memory: u32,   // +0x0c
    pub flags: u32,      // +0x10 (+0x14..+0x18 pad)
    pub dma_offset: u64, // +0x18
    pub status: u32,     // +0x20 (+0x24..+0x28 pad)
}

impl UnmapMemoryDmaParams580 {
    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < UNMAP_MEMORY_DMA_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice_novec(&mut out[..UNMAP_MEMORY_DMA_580_BYTES]);
        wr_u32_le(out, 0x00, self.h_client);
        wr_u32_le(out, 0x04, self.h_device);
        wr_u32_le(out, 0x08, self.h_dma);
        wr_u32_le(out, 0x0c, self.h_memory);
        wr_u32_le(out, 0x10, self.flags);
        wr_u64_le(out, 0x18, self.dma_offset);
        wr_u32_le(out, 0x20, self.status);
        Ok(UNMAP_MEMORY_DMA_580_BYTES)
    }

    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < UNMAP_MEMORY_DMA_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32_le(bytes, 0x00),
            h_device: rd_u32_le(bytes, 0x04),
            h_dma: rd_u32_le(bytes, 0x08),
            h_memory: rd_u32_le(bytes, 0x0c),
            flags: rd_u32_le(bytes, 0x10),
            dma_offset: rd_u64_le(bytes, 0x18),
            status: rd_u32_le(bytes, 0x20),
        })
    }
}

/// `UNLOADING_GUEST_DRIVER` (`0x2f`, `rpc_unloading_guest_driver_v1F_07`, `0x08` = 8 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnloadingGuestDriver580 {
    pub in_pm_transition: bool, // +0x00
    pub gc6_entering: bool,     // +0x01
    pub new_level: u32,         // +0x04
}

impl UnloadingGuestDriver580 {
    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < UNLOADING_GUEST_DRIVER_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice_novec(&mut out[..UNLOADING_GUEST_DRIVER_580_BYTES]);
        out[0x00] = core::hint::black_box(u8::from(self.in_pm_transition));
        out[0x01] = core::hint::black_box(u8::from(self.gc6_entering));
        wr_u32_le(out, 0x04, self.new_level);
        Ok(UNLOADING_GUEST_DRIVER_580_BYTES)
    }

    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < UNLOADING_GUEST_DRIVER_580_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            in_pm_transition: bytes[0x00] != 0,
            gc6_entering: bytes[0x01] != 0,
            new_level: rd_u32_le(bytes, 0x04),
        })
    }
}

/// Decoded header of `OS_ERROR_LOG` (`event::OS_ERROR_LOG = 0x1006`, `rpc_os_error_log_v17_00`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OsErrorLog580 {
    pub except_type: u32,                 // +0x00 (XID)
    pub preemptive_removal_prev_xid: u32, // +0x04
    pub runlist_id: u32,                  // +0x08
    pub chid: u32,                        // +0x0c
}

impl OsErrorLog580 {
    #[inline(never)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 0x10 {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            except_type: rd_u32_le(bytes, 0x00),
            preemptive_removal_prev_xid: rd_u32_le(bytes, 0x04),
            runlist_id: rd_u32_le(bytes, 0x08),
            chid: rd_u32_le(bytes, 0x0c),
        })
    }
}

/// Host bridge for the 580.178.04 `SWAP_RX` shared message queue.
///
/// Extends [`SequencerHost`] with a static-dispatch cache/DMA synchronization hook
/// (zero vtables, zero indirect calls) so the same RPC engine runs in `no_std` unit
/// tests and inside the live Linux kernel driver.
pub trait Gsp580Host: SequencerHost {
    /// Synchronizes CPU and device views of the coherent shared message queue.
    fn flush_shared_mq(&mut self) {}
    /// Observes an asynchronous GSP-RM status-queue event (e.g. `OS_ERROR_LOG` `0x1006`).
    fn on_async_event(&mut self, _function: u32, _payload: &[u8]) {}
    /// Monotonic time in nanoseconds; bounds every RPC wait by wall-clock time. `None` (the
    /// default, for hosts without a clock) makes waits count the delays they request instead.
    fn monotonic_ns(&mut self) -> Option<u64> {
        None
    }
    /// Sleeps (process context) for `min_us..=max_us`. Defaults to a `min_us` delay.
    fn sleep_us(&mut self, min_us: u32, max_us: u32) {
        let _ = max_us;
        self.delay_us(min_us);
    }
}

/// Wall-clock bound of one RPC record wait (reply or queue space). Stock `_kgspRpcRecvPoll`
/// (`kernel_gsp.c`) allows `defaultus + defaultus / 2` with the 4 s default GPU timeout
/// (`os.c` `osGetTimeoutParams`), i.e. 6 s.
pub const RPC_WAIT_TIMEOUT_US: u32 = 6_000_000;

/// Wall-clock duration (microseconds) of tight `spin_loop()` polling with zero `udelay`
/// overshoot. Also used as the synthetic tight-spin poll count when `monotonic_ns()` is `None`.
pub const RPC_POLL_TIGHT_SPIN_US: u64 = 150;
/// Wall-clock end (microseconds) of the 1 us fine-spin phase (`150..500 us`).
pub const RPC_POLL_FINE_SPIN_END_US: u64 = 500;
/// Wall-clock end (microseconds) of the 5 us coarse-spin phase (`500..2000 us`) before sleeping.
pub const RPC_POLL_COARSE_SPIN_END_US: u64 = 2_000;
/// Step duration (microseconds) during the `500..2000 us` coarse-spin phase.
pub const RPC_POLL_COARSE_SPIN_US: u32 = 5;
/// Synthetic tight-spin polls when no host clock is available (150 polls, 1 synthetic us each).
pub const RPC_POLL_TIGHT_POLLS: u32 = RPC_POLL_TIGHT_SPIN_US as u32;
/// Cumulative polls through the 1 us fine-spin phase without a host clock (500 polls, 500 us).
pub const RPC_POLL_FINE_POLLS: u32 =
    RPC_POLL_TIGHT_POLLS + (RPC_POLL_FINE_SPIN_END_US - RPC_POLL_TIGHT_SPIN_US) as u32;
/// Cumulative polls through the 5 us coarse-spin phase without a host clock (800 polls, 2 ms).
pub const RPC_POLL_SPIN_POLLS: u32 = RPC_POLL_FINE_POLLS
    + ((RPC_POLL_COARSE_SPIN_END_US - RPC_POLL_FINE_SPIN_END_US) / RPC_POLL_COARSE_SPIN_US as u64)
        as u32;
/// Sleep range once spinning ends (`>= 2 ms`).
pub const RPC_POLL_SLEEP_MIN_US: u32 = 30;
pub const RPC_POLL_SLEEP_MAX_US: u32 = 60;

/// One back-off step of an RPC wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RpcPollStep {
    /// Tight CPU-relax spin (`core::hint::spin_loop()`): zero blind `udelay` overshoot.
    TightSpin,
    /// Busy-wait this many microseconds.
    Spin(u32),
    /// Sleep for `min_us..=max_us`.
    Sleep { min_us: u32, max_us: u32 },
}

/// Wall-clock back-off step for `elapsed_us` elapsed wait time:
/// - `0..150 us`: tight `spin_loop()` (zero blind delay for typical ~30-150 us GSP RPCs)
/// - `150..500 us`: 1 us busy-wait steps
/// - `500..2000 us`: 5 us busy-wait steps
/// - `>= 2000 us`: 30-60 us sleeps up to the 6 s deadline
#[inline]
pub const fn rpc_poll_step_for_elapsed(elapsed_us: u64) -> RpcPollStep {
    if elapsed_us < RPC_POLL_TIGHT_SPIN_US {
        RpcPollStep::TightSpin
    } else if elapsed_us < RPC_POLL_FINE_SPIN_END_US {
        RpcPollStep::Spin(1)
    } else if elapsed_us < RPC_POLL_COARSE_SPIN_END_US {
        RpcPollStep::Spin(RPC_POLL_COARSE_SPIN_US)
    } else {
        RpcPollStep::Sleep {
            min_us: RPC_POLL_SLEEP_MIN_US,
            max_us: RPC_POLL_SLEEP_MAX_US,
        }
    }
}

/// Poll-count back-off schedule matching [`rpc_poll_step_for_elapsed`] when no host clock is
/// available: 150 tight spins, 350 x 1 us spins, 300 x 5 us spins (2 ms total), then 30-60 us
/// sleeps.
#[inline]
pub const fn rpc_poll_step(poll: u32) -> RpcPollStep {
    if poll < RPC_POLL_TIGHT_POLLS {
        RpcPollStep::TightSpin
    } else if poll < RPC_POLL_FINE_POLLS {
        RpcPollStep::Spin(1)
    } else if poll < RPC_POLL_SPIN_POLLS {
        RpcPollStep::Spin(RPC_POLL_COARSE_SPIN_US)
    } else {
        RpcPollStep::Sleep {
            min_us: RPC_POLL_SLEEP_MIN_US,
            max_us: RPC_POLL_SLEEP_MAX_US,
        }
    }
}

/// Back-to-back RPC timeouts after which a session is treated as dead: stock
/// `RPC_TIMEOUT_GPU_RESET_THRESHOLD` (`objrpc.h`), at which `_kgspRpcRecvPoll` marks the GPU for
/// reset and sets `bFatalError`.
pub const RPC_TIMEOUT_FAULT_THRESHOLD: u32 = 3;

/// RPC session health across calls. One timeout is not fatal: stock soldiers on and discards
/// the late reply by function + sequence matching. The session turns fatal after
/// [`RPC_TIMEOUT_FAULT_THRESHOLD`] consecutive timeouts (`NV_ERR_TIMEOUT` or a command queue
/// that stayed full, `NV_ERR_BUSY_RETRY`), or at once when the status queue is corrupt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RpcHealth {
    pub consecutive_timeouts: u32,
    pub fatal: bool,
}

impl RpcHealth {
    pub const fn new() -> Self {
        Self {
            consecutive_timeouts: 0,
            fatal: false,
        }
    }

    /// Records the transport outcome of one RPC (`Ok` means a reply arrived, whatever its RM
    /// status). Returns `true` when this outcome made the session fatal.
    pub fn record(&mut self, outcome: Result<NvStatus, NvStatus>, queue_corrupt: bool) -> bool {
        if self.fatal {
            return false;
        }
        match outcome {
            Ok(_) => {
                self.consecutive_timeouts = 0;
                return false;
            }
            Err(NvStatus(0x65)) | Err(NvStatus(0x28)) => {
                self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
            }
            Err(_) => {}
        }
        if queue_corrupt || self.consecutive_timeouts >= RPC_TIMEOUT_FAULT_THRESHOLD {
            self.fatal = true;
            return true;
        }
        false
    }

    pub fn mark_fatal(&mut self) {
        self.fatal = true;
    }

    pub fn reset(&mut self) {
        self.consecutive_timeouts = 0;
        self.fatal = false;
    }
}

/// Deadline and back-off state of one RPC wait.
///
/// With a host clock the deadline is wall-clock time and is checked on every iteration,
/// including iterations that pop an unrelated event, so a GSP that keeps emitting events but
/// never replies cannot hold the caller forever. Without a clock, elapsed time is the sum of
/// requested delays plus 1 us per popped record.
#[derive(Clone, Copy, Debug)]
pub struct RpcWait {
    start_ns: u64,
    has_clock: bool,
    synthetic_us: u64,
    polls: u32,
    timeout_us: u64,
}

impl RpcWait {
    #[inline]
    pub fn start<H: Gsp580Host>(host: &mut H, timeout_us: u32) -> Self {
        let now = host.monotonic_ns();
        Self {
            start_ns: now.unwrap_or(0),
            has_clock: now.is_some(),
            synthetic_us: 0,
            polls: 0,
            timeout_us: u64::from(timeout_us.max(1)),
        }
    }

    /// Elapsed time of this wait in microseconds.
    #[inline]
    pub fn elapsed_us<H: Gsp580Host>(&self, host: &mut H) -> u64 {
        if self.has_clock {
            if let Some(now) = host.monotonic_ns() {
                return now.saturating_sub(self.start_ns) / 1_000;
            }
        }
        self.synthetic_us
    }

    #[inline]
    pub const fn timeout_us(&self) -> u64 {
        self.timeout_us
    }

    #[inline]
    pub fn expired<H: Gsp580Host>(&self, host: &mut H) -> bool {
        self.elapsed_us(host) >= self.timeout_us
    }

    /// Accounts for one popped record that was not the awaited one.
    #[inline]
    pub fn note_record(&mut self) {
        self.synthetic_us = self.synthetic_us.saturating_add(1);
    }

    /// Backs off after an empty poll using a pre-sampled `elapsed_us` (single clock read per
    /// poll loop iteration). Uses wall-clock [`rpc_poll_step_for_elapsed`] when a host clock is
    /// present, or synthetic poll counts [`rpc_poll_step`] otherwise.
    #[inline]
    pub fn backoff_at<H: Gsp580Host>(&mut self, host: &mut H, elapsed_us: u64) {
        let step = if self.has_clock {
            rpc_poll_step_for_elapsed(elapsed_us)
        } else {
            rpc_poll_step(self.polls)
        };
        match step {
            RpcPollStep::TightSpin => {
                core::hint::spin_loop();
                self.synthetic_us = self.synthetic_us.saturating_add(1);
            }
            RpcPollStep::Spin(us) => {
                host.delay_us(us);
                self.synthetic_us = self.synthetic_us.saturating_add(u64::from(us));
            }
            RpcPollStep::Sleep { min_us, max_us } => {
                host.sleep_us(min_us, max_us);
                self.synthetic_us = self.synthetic_us.saturating_add(u64::from(min_us));
            }
        }
        self.polls = self.polls.saturating_add(1);
    }

    /// Backs off after an empty poll according to [`rpc_poll_step_for_elapsed`] (with clock) or
    /// [`rpc_poll_step`] (without clock).
    #[inline]
    pub fn backoff<H: Gsp580Host>(&mut self, host: &mut H) {
        let elapsed = if self.has_clock {
            self.elapsed_us(host)
        } else {
            self.synthetic_us
        };
        self.backoff_at(host, elapsed);
    }

    #[inline]
    pub const fn polls(&self) -> u32 {
        self.polls
    }
}

/// Controls whether reply tail bytes are copied into the caller's `rx_tail` slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailCopyPolicy {
    /// Copy reply tail bytes into `rx_tail` whenever `rpc_result == 0`.
    OnTransportOk,
    /// Copy reply tail bytes only when `rpc_result == 0` and either `status == 0`
    /// at `rx_head[status_off..status_off + 4]` or the `copyout_mask` bit is set
    /// in `rx_head[flags_off..flags_off + 4]`.
    OnInnerStatusOrFlag {
        status_off: usize,
        flags_off: Option<usize>,
        copyout_mask: u32,
    },
}

/// Metadata returned by a completed synchronous 580.178.04 RPC transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcCallReply580 {
    pub rpc_result: u32,
    pub rpc_result_private: u32,
    pub payload_bytes: usize,
    pub primary_frame_bytes: usize,
    pub records_sent: u32,
    pub records_received: u32,
}

fn split_vectored<'a>(
    head: &'a [u8],
    tail: &'a [u8],
    offset: usize,
    len: usize,
) -> (&'a [u8], &'a [u8]) {
    let h_len = head.len();
    if offset >= h_len {
        let t_off = offset - h_len;
        (&[], &tail[t_off..t_off + len])
    } else if offset + len <= h_len {
        (&head[offset..offset + len], &[])
    } else {
        let h_take = h_len - offset;
        let t_take = len - h_take;
        (&head[offset..h_len], &tail[..t_take])
    }
}

fn should_copy_tail(policy: TailCopyPolicy, rpc_result: u32, rx_head: &[u8]) -> bool {
    if rpc_result != 0 {
        return false;
    }
    match policy {
        TailCopyPolicy::OnTransportOk => true,
        TailCopyPolicy::OnInnerStatusOrFlag {
            status_off,
            flags_off,
            copyout_mask,
        } => {
            if rx_head.len() < status_off + 4 {
                return false;
            }
            let inner_status = rd_u32_le(rx_head, status_off);
            if inner_status == 0 {
                return true;
            }
            if let Some(foff) = flags_off {
                if rx_head.len() >= foff + 4 && (rd_u32_le(rx_head, foff) & copyout_mask) != 0 {
                    return true;
                }
            }
            false
        }
    }
}

/// Synchronous 580.178.04 GSP-RM RPC client over the `SWAP_RX` shared message queue.
///
/// Mirrors `_kgspRpcSendMessage`, `GspMsgQueueSendCommand`, `_issueRpcAndWait`,
/// `_issueRpcLarge`, `_kgspRpcDrainEvents`, and `_kgspRpcRecvPoll`:
/// - Separate `tx_elem_seq` (`pMQI->txSeqNum`) and `rpc_seq` (`pRpc->sequence`).
/// - Automatic `CONTINUATION_RECORD` (`0x47`) TX splitting and RX reassembly at
///   `max_rpc_size` (`0xffd0` -> `0xffb0` payload bytes per queue element).
/// - Rings `NV_PGSP_QUEUE_HEAD_0 = 0` after each submitted element.
/// - Drains asynchronous GSP events (`GSP_RUN_CPU_SEQUENCER`, `GSP_POST_NOCAT_RECORD`,
///   `OS_ERROR_LOG`, and any other `>= FIRST_EVENT`) without dropping the synchronous
///   reply or interrupting mid-continuation reassembly.
#[derive(Clone, Copy, Debug)]
pub struct Gsp580RpcClient {
    pub tx_elem_seq: u32,
    pub rx_elem_seq: u32,
    pub rpc_seq: u32,
    pub gfid: u32,
    /// Bound of each record wait in microseconds (see [`RpcWait`]).
    pub timeout_us: u32,
    pub max_rpc_size: usize,
    pub sequencer_cmds_executed: u32,
    pub nocat_records_seen: u32,
    pub os_error_logs_seen: u32,
    pub other_events_seen: u32,
    pub last_nocat: Option<GspPostNocatRecord>,
    pub last_os_error: Option<OsErrorLog580>,
    /// Set when the status queue's read side is corrupt (bad read pointer or element count):
    /// nothing can be received any more.
    pub queue_corrupt: bool,
    /// Finding #8: First `GSP_RUN_CPU_SEQUENCER` failure seen during runtime async-event
    /// handling (e.g. GB202 `CORE_RESET` refused with `NV_ERR_NOT_SUPPORTED`), so the caller
    /// can mark the session fatal, emit `NOTE_GSP_SEQ_FAIL`, and latch `boot_dead`.
    pub last_seq_error: Option<NvStatus>,
}

impl Gsp580RpcClient {
    pub const fn new(tx_elem_seq: u32, rx_elem_seq: u32, rpc_seq: u32, timeout_us: u32) -> Self {
        Self {
            tx_elem_seq,
            rx_elem_seq,
            rpc_seq,
            gfid: 0,
            timeout_us,
            max_rpc_size: MAX_RPC_SIZE_580,
            sequencer_cmds_executed: 0,
            nocat_records_seen: 0,
            os_error_logs_seen: 0,
            other_events_seen: 0,
            last_nocat: None,
            last_os_error: None,
            queue_corrupt: false,
            last_seq_error: None,
        }
    }

    /// Initializes all client fields in place without building a temporary struct copy
    /// (prevents LLVM from emitting `memcpy@GOTPCREL` in `no_std` kernel builds).
    #[inline(never)]
    pub fn reset_in_place(
        &mut self,
        tx_elem_seq: u32,
        rx_elem_seq: u32,
        rpc_seq: u32,
        timeout_us: u32,
    ) {
        self.tx_elem_seq = tx_elem_seq;
        self.rx_elem_seq = rx_elem_seq;
        self.rpc_seq = rpc_seq;
        self.gfid = 0;
        self.timeout_us = timeout_us;
        self.max_rpc_size = MAX_RPC_SIZE_580;
        self.sequencer_cmds_executed = 0;
        self.nocat_records_seen = 0;
        self.os_error_logs_seen = 0;
        self.other_events_seen = 0;
        self.last_nocat = None;
        self.last_os_error = None;
        self.queue_corrupt = false;
        self.last_seq_error = None;
    }

    /// Consumes any recorded runtime sequencer error (Finding #8).
    pub fn take_last_seq_error(&mut self) -> Option<NvStatus> {
        self.last_seq_error.take()
    }

    #[inline(never)]
    fn push_record_wait_space<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        hdr: &RpcHeader,
        part0: &[u8],
        part1: &[u8],
    ) -> Result<(), NvStatus> {
        let mut hdr_bytes = [0u8; RPC_HEADER_BYTES];
        hdr.encode(&mut hdr_bytes)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        // Fast path: the 63-slot command queue almost always has space immediately.
        host.flush_shared_mq();
        if msgq_580_tx_push_rpc_parts(shared_mq, self.tx_elem_seq, &hdr_bytes, part0, part1)
            .is_some()
        {
            self.tx_elem_seq = self.tx_elem_seq.wrapping_add(1);
            host.flush_shared_mq();
            host.write32(NV_PGSP_QUEUE_HEAD_0, 0)?;
            return Ok(());
        }
        let mut wait = RpcWait::start(host, self.timeout_us);
        loop {
            let elapsed_us = wait.elapsed_us(host);
            let expired = elapsed_us >= wait.timeout_us();
            host.flush_shared_mq();
            if msgq_580_tx_push_rpc_parts(shared_mq, self.tx_elem_seq, &hdr_bytes, part0, part1)
                .is_some()
            {
                self.tx_elem_seq = self.tx_elem_seq.wrapping_add(1);
                host.flush_shared_mq();
                host.write32(NV_PGSP_QUEUE_HEAD_0, 0)?;
                return Ok(());
            }
            if expired {
                return Err(NvStatus(0x28)); // NV_ERR_BUSY_RETRY
            }
            wait.backoff_at(host, elapsed_us);
        }
    }

    #[inline(never)]
    pub fn handle_async_event<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        rpc: &RpcHeader,
        payload: &[u8],
    ) -> Result<(), NvStatus> {
        host.on_async_event(rpc.function, payload);
        if rpc.function == event::GSP_RUN_CPU_SEQUENCER {
            match gsp_transport::dispatch_sequencer_event(host, rpc, payload) {
                Ok(ran) => {
                    self.sequencer_cmds_executed = self.sequencer_cmds_executed.saturating_add(ran);
                }
                Err(st) => {
                    if self.last_seq_error.is_none() {
                        self.last_seq_error = Some(st);
                    }
                    return Err(st);
                }
            }
        } else if rpc.function == event::GSP_POST_NOCAT_RECORD {
            if let Ok(rec) = GspPostNocatRecord::decode(payload) {
                self.last_nocat = Some(rec);
            }
            self.nocat_records_seen = self.nocat_records_seen.saturating_add(1);
        } else if rpc.function == event::OS_ERROR_LOG {
            if let Ok(err) = OsErrorLog580::decode(payload) {
                self.last_os_error = Some(err);
            }
            self.os_error_logs_seen = self.os_error_logs_seen.saturating_add(1);
        } else {
            self.other_events_seen = self.other_events_seen.saturating_add(1);
        }
        Ok(())
    }

    /// Polls `statQueue` until a record matching `(expected_func, expected_seq)` arrives,
    /// servicing any intervening async events without dropping the awaited record.
    ///
    /// On success, the raw `GSP_MSG_QUEUE_ELEMENT` resides in `rx_frame[..frame_bytes]`,
    /// with payload bytes in `rx_frame[0x50..0x50 + payload_len]`.
    #[inline(never)]
    fn recv_matching_record<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        expected_func: u32,
        expected_seq: u32,
    ) -> Result<(RpcHeader, usize, usize), NvStatus> {
        if rx_frame.len() < MSGQ_580_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let pstart = MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES;
        let mut wait = RpcWait::start(host, self.timeout_us);
        loop {
            // Like `_kgspRpcRecvPoll`: sample the deadline before looking, so a reply that is
            // already queued still wins, and check it after every record, not just after an
            // empty poll.
            let elapsed_us = wait.elapsed_us(host);
            let expired = elapsed_us >= wait.timeout_us();
            host.flush_shared_mq();
            match msgq_580_rx_pop(shared_mq, rx_frame) {
                Ok(Some(frame_bytes)) => {
                    host.flush_shared_mq();
                    let (elem_seq, rpc, payload_slice) =
                        unpack_message(&rx_frame[..frame_bytes]).map_err(|_| NvStatus(0x25))?;
                    let plen = payload_slice.len();
                    self.rx_elem_seq = elem_seq.wrapping_add(1);
                    if rpc.function == expected_func && rpc.sequence == expected_seq {
                        return Ok((rpc, plen, frame_bytes));
                    }
                    self.handle_async_event(host, &rpc, &rx_frame[pstart..pstart + plen])?;
                    wait.note_record();
                    if expired {
                        return Err(NvStatus(0x65)); // NV_ERR_TIMEOUT
                    }
                }
                Ok(None) => {
                    if expired {
                        return Err(NvStatus(0x65)); // NV_ERR_TIMEOUT
                    }
                    wait.backoff_at(host, elapsed_us);
                }
                Err(()) => {
                    self.queue_corrupt = true;
                    return Err(NvStatus(0x25)); // NV_ERR_INVALID_DATA
                }
            }
        }
    }

    /// Enqueues the primary RPC record and any `CONTINUATION_RECORD` (`0x47`) records for
    /// `tx_head || tx_tail`, returning `(first_rpc_seq, tx_continuation_count)`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn send_vectored_records<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        function: u32,
        tx_head: &[u8],
        tx_tail: &[u8],
    ) -> Result<(u32, u32), NvStatus> {
        if self.max_rpc_size <= RPC_HEADER_BYTES || self.max_rpc_size > MAX_RPC_SIZE_580 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let max_body = self.max_rpc_size - RPC_HEADER_BYTES;
        let tx_total = tx_head
            .len()
            .checked_add(tx_tail.len())
            .ok_or(NvStatus::INVALID_ARGUMENT)?;

        let first_seq = self.rpc_seq;
        let first_take = tx_total.min(max_body);
        let (p0, p1) = split_vectored(tx_head, tx_tail, 0, first_take);
        let primary_hdr = RpcHeader::request(function, first_take as u32, self.rpc_seq, self.gfid);
        self.rpc_seq = self.rpc_seq.wrapping_add(1);
        self.push_record_wait_space(host, shared_mq, &primary_hdr, p0, p1)?;

        let mut tx_offset = first_take;
        let mut tx_continuations = 0u32;
        while tx_offset < tx_total {
            let take = (tx_total - tx_offset).min(max_body);
            let (c0, c1) = split_vectored(tx_head, tx_tail, tx_offset, take);
            let cont_hdr = RpcHeader::request(
                func::CONTINUATION_RECORD,
                take as u32,
                self.rpc_seq,
                self.gfid,
            );
            self.rpc_seq = self.rpc_seq.wrapping_add(1);
            self.push_record_wait_space(host, shared_mq, &cont_hdr, c0, c1)?;
            tx_offset += take;
            tx_continuations = tx_continuations.saturating_add(1);
        }

        Ok((first_seq, tx_continuations))
    }

    /// Receives the primary reply matching `(function, first_seq)` and reassembles any
    /// trailing `CONTINUATION_RECORD`s into `rx_head || rx_tail`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn recv_vectored_reply<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        function: u32,
        first_seq: u32,
        tx_continuations: u32,
        rx_head: &mut [u8],
        rx_tail: &mut [u8],
        bidirectional: bool,
        tail_policy: TailCopyPolicy,
    ) -> Result<RpcCallReply580, NvStatus> {
        let max_body = self.max_rpc_size - RPC_HEADER_BYTES;
        let pstart = MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES;
        let (rx_hdr, primary_plen, primary_frame_bytes) =
            self.recv_matching_record(host, shared_mq, rx_frame, function, first_seq)?;
        let primary_payload = &rx_frame[pstart..pstart + primary_plen];

        let mut head_written = rx_head.len().min(primary_plen);
        if head_written > 0 {
            copy_slice_novec(&mut rx_head[..head_written], &primary_payload[..head_written]);
        }
        let mut copy_tail = head_written == rx_head.len()
            && should_copy_tail(tail_policy, rx_hdr.rpc_result, rx_head);
        let mut tail_written = 0usize;
        if copy_tail && primary_plen > rx_head.len() {
            let avail = primary_plen - rx_head.len();
            let take = avail.min(rx_tail.len());
            if take > 0 {
                copy_slice_novec(
                    &mut rx_tail[..take],
                    &primary_payload[rx_head.len()..rx_head.len() + take],
                );
                tail_written = take;
            }
        }

        let mut total_rx_payload = primary_plen;
        let mut records_received = 1u32;
        let mut wait_seq = first_seq.wrapping_add(1);

        // RX CONTINUATION_RECORDs:
        // - Bidirectional split RPCs (`tx_continuations > 0`): receive all `tx_continuations`
        //   records so `statQueue` never retains orphaned continuation records.
        // - Asymmetric large RX (`tx_continuations == 0` but expected rx exceeds `max_body`
        //   and primary packet was completely full): keep receiving until capacity is filled
        //   or a short (< `max_body`) continuation terminates the transfer.
        if bidirectional && tx_continuations > 0 {
            let mut rem_records = tx_continuations;
            while rem_records > 0 {
                let (_chdr, cplen, _cframe) = self.recv_matching_record(
                    host,
                    shared_mq,
                    rx_frame,
                    func::CONTINUATION_RECORD,
                    wait_seq,
                )?;
                let cpayload = &rx_frame[pstart..pstart + cplen];
                let mut coff = 0usize;
                if head_written < rx_head.len() {
                    let take = cplen.min(rx_head.len() - head_written);
                    if take > 0 {
                        copy_slice_novec(
                            &mut rx_head[head_written..head_written + take],
                            &cpayload[..take],
                        );
                        head_written += take;
                        coff += take;
                    }
                    if head_written == rx_head.len() {
                        copy_tail = should_copy_tail(tail_policy, rx_hdr.rpc_result, rx_head);
                    }
                }
                if copy_tail && coff < cplen && tail_written < rx_tail.len() {
                    let take = (cplen - coff).min(rx_tail.len() - tail_written);
                    if take > 0 {
                        copy_slice_novec(
                            &mut rx_tail[tail_written..tail_written + take],
                            &cpayload[coff..coff + take],
                        );
                        tail_written += take;
                    }
                }
                total_rx_payload = total_rx_payload.saturating_add(cplen);
                records_received = records_received.saturating_add(1);
                wait_seq = wait_seq.wrapping_add(1);
                rem_records -= 1;
            }
        } else if bidirectional
            && tx_continuations == 0
            && rx_head.len().saturating_add(rx_tail.len()) > max_body
            && primary_plen == max_body
        {
            let rx_cap = rx_head.len().saturating_add(rx_tail.len());
            while total_rx_payload < rx_cap {
                let (_chdr, cplen, _cframe) = self.recv_matching_record(
                    host,
                    shared_mq,
                    rx_frame,
                    func::CONTINUATION_RECORD,
                    wait_seq,
                )?;
                let cpayload = &rx_frame[pstart..pstart + cplen];
                let mut coff = 0usize;
                if head_written < rx_head.len() {
                    let take = cplen.min(rx_head.len() - head_written);
                    if take > 0 {
                        copy_slice_novec(
                            &mut rx_head[head_written..head_written + take],
                            &cpayload[..take],
                        );
                        head_written += take;
                        coff += take;
                    }
                    if head_written == rx_head.len() {
                        copy_tail = should_copy_tail(tail_policy, rx_hdr.rpc_result, rx_head);
                    }
                }
                if copy_tail && coff < cplen && tail_written < rx_tail.len() {
                    let take = (cplen - coff).min(rx_tail.len() - tail_written);
                    if take > 0 {
                        copy_slice_novec(
                            &mut rx_tail[tail_written..tail_written + take],
                            &cpayload[coff..coff + take],
                        );
                        tail_written += take;
                    }
                }
                total_rx_payload = total_rx_payload.saturating_add(cplen);
                records_received = records_received.saturating_add(1);
                wait_seq = wait_seq.wrapping_add(1);
                if cplen < max_body {
                    break;
                }
            }
        }

        Ok(RpcCallReply580 {
            rpc_result: rx_hdr.rpc_result,
            rpc_result_private: rx_hdr.rpc_result_private,
            payload_bytes: total_rx_payload,
            primary_frame_bytes,
            records_sent: 1 + tx_continuations,
            records_received,
        })
    }

    /// Executes one synchronous 580.178.04 RPC transaction with separate vectored TX
    /// (`tx_head || tx_tail`) and RX (`rx_head || rx_tail`) slices, performing automatic
    /// `CONTINUATION_RECORD` (`0x47`) TX splitting and RX reassembly above `max_rpc_size - 0x20`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call_sync_vectored<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        function: u32,
        tx_head: &[u8],
        tx_tail: &[u8],
        rx_head: &mut [u8],
        rx_tail: &mut [u8],
        bidirectional: bool,
        tail_policy: TailCopyPolicy,
    ) -> Result<RpcCallReply580, NvStatus> {
        if rx_frame.len() < MSGQ_580_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let (first_seq, tx_continuations) =
            self.send_vectored_records(host, shared_mq, function, tx_head, tx_tail)?;
        self.recv_vectored_reply(
            host,
            shared_mq,
            rx_frame,
            function,
            first_seq,
            tx_continuations,
            rx_head,
            rx_tail,
            bidirectional,
            tail_policy,
        )
    }

    /// Executes one synchronous 580.178.04 RPC transaction where the tail buffer is shared
    /// in-place across TX (read completely before polling RX) and RX copyout.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call_sync_inplace_tail<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        function: u32,
        tx_head: &[u8],
        rx_head: &mut [u8],
        tail: &mut [u8],
        bidirectional: bool,
        tail_policy: TailCopyPolicy,
    ) -> Result<RpcCallReply580, NvStatus> {
        if rx_frame.len() < MSGQ_580_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let (first_seq, tx_continuations) =
            self.send_vectored_records(host, shared_mq, function, tx_head, tail)?;
        self.recv_vectored_reply(
            host,
            shared_mq,
            rx_frame,
            function,
            first_seq,
            tx_continuations,
            rx_head,
            tail,
            bidirectional,
            tail_policy,
        )
    }

    /// Convenience wrapper for contiguous single-slice TX and RX buffers.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call_sync<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        function: u32,
        tx_payload: &[u8],
        rx_out: &mut [u8],
    ) -> Result<RpcCallReply580, NvStatus> {
        self.rpc_call_sync_vectored(
            host,
            shared_mq,
            rx_frame,
            function,
            tx_payload,
            &[],
            &mut [],
            rx_out,
            true,
            TailCopyPolicy::OnTransportOk,
        )
    }

    /// `SET_GUEST_SYSTEM_INFO` (`0x01`, `RmRpcSetGuestSystemInfo` lines 8714-8816),
    /// including the stock retry when GSP requests a lower compatible VGX version.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn set_guest_system_info<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        inputs: &SetGuestSystemInfo580<'_>,
    ) -> Result<SetGuestSystemInfoReply580, NvStatus> {
        if tx_buf.len() < SET_GUEST_SYSTEM_INFO_580_BYTES
            || rx_buf.len() < SET_GUEST_SYSTEM_INFO_580_BYTES
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let n = inputs
            .encode(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            func::SET_GUEST_SYSTEM_INFO,
            &tx_buf[..n],
            &mut rx_buf[..SET_GUEST_SYSTEM_INFO_580_BYTES],
        )?;
        if reply.rpc_result != 0 {
            return Err(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes > SET_GUEST_SYSTEM_INFO_580_BYTES {
            return Err(NvStatus(0x25));
        }
        let negotiated = SetGuestSystemInfoReply580::decode(&rx_buf[..reply.payload_bytes])
            .map_err(|_| NvStatus(0x25))?;
        if reply.rpc_result_private != 0 {
            if (negotiated.vgx_major != inputs.vgx_major
                || negotiated.vgx_minor != inputs.vgx_minor)
                && negotiated.meets_min_580()
            {
                let mut retry = *inputs;
                retry.vgx_major = negotiated.vgx_major;
                retry.vgx_minor = negotiated.vgx_minor;
                let rn = retry
                    .encode(tx_buf)
                    .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
                let retry_reply = self.rpc_call_sync(
                    host,
                    shared_mq,
                    rx_frame,
                    func::SET_GUEST_SYSTEM_INFO,
                    &tx_buf[..rn],
                    &mut rx_buf[..SET_GUEST_SYSTEM_INFO_580_BYTES],
                )?;
                if retry_reply.rpc_result != 0 {
                    return Err(NvStatus(retry_reply.rpc_result));
                }
                if retry_reply.rpc_result_private != 0 {
                    return Err(NvStatus(retry_reply.rpc_result_private));
                }
                if retry_reply.payload_bytes > SET_GUEST_SYSTEM_INFO_580_BYTES {
                    return Err(NvStatus(0x25));
                }
                return SetGuestSystemInfoReply580::decode(&rx_buf[..retry_reply.payload_bytes])
                    .map_err(|_| NvStatus(0x25));
            }
            return Err(NvStatus(reply.rpc_result_private));
        }
        Ok(negotiated)
    }

    /// `SET_GUEST_SYSTEM_INFO_EXT` (`0x40`, `rpcSetGuestSystemInfoExt_v25_1B`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn set_guest_system_info_ext<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        inputs: &SetGuestSystemInfoExt580<'_>,
    ) -> Result<NvStatus, NvStatus> {
        if tx_buf.len() < SET_GUEST_SYSTEM_INFO_EXT_580_BYTES
            || rx_buf.len() < SET_GUEST_SYSTEM_INFO_EXT_580_BYTES
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let n = inputs
            .encode(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            FUNC_SET_GUEST_SYSTEM_INFO_EXT,
            &tx_buf[..n],
            &mut rx_buf[..SET_GUEST_SYSTEM_INFO_EXT_580_BYTES],
        )?;
        Ok(NvStatus(reply.rpc_result))
    }

    /// `GET_GSP_STATIC_INFO` (`0x41`, `rpcGetGspStaticInfo_v14_00`, `0x700` = 1792 bytes).
    ///
    /// Sends a 1792-byte zeroed request payload matching stock
    /// `rpcWriteCommonHeader(..., sizeof(GspStaticConfigInfo))` and decodes the 1792-byte
    /// reply directly into `out`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn get_gsp_static_info<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        out: &mut GspStaticConfigInfo580,
    ) -> Result<NvStatus, NvStatus> {
        if tx_buf.len() < GSP_STATIC_CONFIG_INFO_580_BYTES
            || rx_buf.len() < GSP_STATIC_CONFIG_INFO_580_BYTES
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_slice_novec(&mut tx_buf[..GSP_STATIC_CONFIG_INFO_580_BYTES]);
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            func::GET_GSP_STATIC_INFO,
            &tx_buf[..GSP_STATIC_CONFIG_INFO_580_BYTES],
            &mut rx_buf[..GSP_STATIC_CONFIG_INFO_580_BYTES],
        )?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes > GSP_STATIC_CONFIG_INFO_580_BYTES {
            return Err(NvStatus(0x25));
        }
        out.decode_into(&rx_buf[..reply.payload_bytes])
            .map_err(|_| NvStatus(0x25))?;
        Ok(NvStatus::OK)
    }

    /// Runs the exact stock 580.178.04 bare-metal GSP-RM post-`GSP_INIT_DONE` handshake
    /// (`kernel_gsp.c:4262-4276`, `rpc_vgpu.h:74`):
    /// 1. `SET_GUEST_SYSTEM_INFO` (`0x01`)
    /// 2. `GET_GSP_STATIC_INFO` (`0x41`) -> populates `static_info_out`
    ///
    /// Note: `SET_GUEST_SYSTEM_INFO_EXT` (`0x40`) is vGPU-only (`GPU_GET_VGPU_RPC` is NULL on
    /// bare-metal GSP-RM, and live GA100 GSP-RM rejects `0x40` with `NV_ERR_INVALID_FUNCTION 0x2a`).
    /// Does not send `GSP_INIT_POST_OBJGPU` (`0x4a`), which is deprecated and unused in 580.178.04.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn post_init_handshake<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        _pci_domain: u32,
        _pci_bus: u16,
        _pci_device: u16,
        static_info_out: &mut GspStaticConfigInfo580,
    ) -> Result<SetGuestSystemInfoReply580, NvStatus> {
        let sys_in = SetGuestSystemInfo580::stock_580();
        let vgx =
            self.set_guest_system_info(host, shared_mq, rx_frame, tx_buf, rx_buf, &sys_in)?;
        let static_st = self.get_gsp_static_info(
            host,
            shared_mq,
            rx_frame,
            tx_buf,
            rx_buf,
            static_info_out,
        )?;
        if static_st != NvStatus::OK {
            return Err(static_st);
        }
        Ok(vgx)
    }

    /// `ALLOC_ROOT` (`0x02`, `rpc_alloc_root_v07_00`, `0x6c` = 108 bytes).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn alloc_root<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        h_client: u32,
        process_id: u32,
        process_name: &[u8],
    ) -> Result<NvStatus, NvStatus> {
        if tx_buf.len() < ALLOC_ROOT_580_BYTES || rx_buf.len() < ALLOC_ROOT_580_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let req = AllocRootRequest580 {
            h_client,
            process_id,
            process_name,
        };
        let n = req.encode(tx_buf).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            func::ALLOC_ROOT,
            &tx_buf[..n],
            &mut rx_buf[..ALLOC_ROOT_580_BYTES],
        )?;
        Ok(NvStatus(reply.rpc_result))
    }

    /// `GSP_RM_ALLOC` (`0x67`, `rpc_gsp_rm_alloc_v03_00`).
    ///
    /// Streams `[header (32B) | params]` directly into the `SWAP_RX` command queue
    /// (with automatic `CONTINUATION_RECORD` splitting above `0xffb0`) and copies
    /// response `params` back in place on `NV_OK`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn gsp_rm_alloc<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        h_client: u32,
        h_parent: u32,
        h_object: u32,
        h_class: u32,
        flags: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        let mut hdr_tx = [0u8; GSP_RM_ALLOC_HEADER_580_BYTES];
        let mut hdr_rx = [0u8; GSP_RM_ALLOC_HEADER_580_BYTES];
        let hdr = GspRmAllocHeader580 {
            h_client,
            h_parent,
            h_object,
            h_class,
            status: 0,
            params_size: params.len() as u32,
            flags,
        };
        hdr.encode(&mut hdr_tx)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;

        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::GSP_RM_ALLOC,
            &hdr_tx,
            &mut hdr_rx,
            params,
            true,
            TailCopyPolicy::OnInnerStatusOrFlag {
                status_off: 0x10,
                flags_off: None,
                copyout_mask: 0,
            },
        )?;

        let decoded_hdr = if reply.payload_bytes >= GSP_RM_ALLOC_HEADER_580_BYTES {
            GspRmAllocHeader580::decode(&hdr_rx).ok()
        } else {
            None
        };

        if reply.rpc_result != 0 {
            if let Some(h) = decoded_hdr {
                if h.status != 0 {
                    return Ok(NvStatus(h.status));
                }
            }
            return Ok(NvStatus(reply.rpc_result));
        }

        let inner_status = decoded_hdr.map_or(0, |h| h.status);
        // Stock rpcRmApiAlloc_GSP quirk fallback: if GSP replied with rpc.length == 0x40
        // (header-only length) on a single-record reply while placing params in the same
        // 4 KiB queue element after offset 0x70, recover params from `rx_frame`.
        if inner_status == 0
            && !params.is_empty()
            && reply.records_received == 1
            && reply.payload_bytes == GSP_RM_ALLOC_HEADER_580_BYTES
        {
            let tail_off =
                MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES + GSP_RM_ALLOC_HEADER_580_BYTES;
            if let Some(end) = tail_off.checked_add(params.len()) {
                if end <= reply.primary_frame_bytes && end <= rx_frame.len() {
                    copy_slice_novec(params, &rx_frame[tail_off..end]);
                }
            }
        }
        Ok(NvStatus(inner_status))
    }

    /// `GSP_RM_CONTROL` (`0x4c`, `rpc_gsp_rm_control_v03_00`).
    ///
    /// Streams `[header (40B) | params]` directly with automatic >64 KiB
    /// `CONTINUATION_RECORD` splitting and bidirectional reassembly, respecting
    /// `RMAPI_RPC_FLAGS_COPYOUT_ON_ERROR` and returning `rpc_params->status`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn gsp_rm_control<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        h_client: u32,
        h_object: u32,
        cmd: u32,
        rmapi_rpc_flags: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        let mut hdr_tx = [0u8; GSP_RM_CONTROL_HEADER_580_BYTES];
        let mut hdr_rx = [0u8; GSP_RM_CONTROL_HEADER_580_BYTES];
        let hdr = GspRmControlHeader580 {
            h_client,
            h_object,
            cmd,
            status: 0,
            params_size: params.len() as u32,
            rmapi_rpc_flags,
            rmctrl_flags: 0,
            rmctrl_access_right: 0,
            reserved0: 0,
        };
        hdr.encode(&mut hdr_tx)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;

        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::GSP_RM_CONTROL,
            &hdr_tx,
            &mut hdr_rx,
            params,
            true,
            TailCopyPolicy::OnInnerStatusOrFlag {
                status_off: 0x0c,
                flags_off: Some(0x14),
                copyout_mask: RMAPI_RPC_FLAGS_COPYOUT_ON_ERROR,
            },
        )?;

        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes < GSP_RM_CONTROL_HEADER_580_BYTES {
            return Err(NvStatus(0x25));
        }
        let out_hdr = GspRmControlHeader580::decode(&hdr_rx).map_err(|_| NvStatus(0x25))?;
        Ok(NvStatus(out_hdr.status))
    }

    /// `FREE` (`0x0a`, `rpc_free_v03_00`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn free<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        h_root: u32,
        h_object_parent: u32,
        h_object_old: u32,
    ) -> Result<NvStatus, NvStatus> {
        let mut tx = [0u8; FREE_580_BYTES];
        let mut rx = [0u8; FREE_580_BYTES];
        let req = FreeParams580 {
            h_root,
            h_object_parent,
            h_object_old,
            status: 0,
        };
        req.encode(&mut tx).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync(host, shared_mq, rx_frame, func::FREE, &tx, &mut rx)?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes >= FREE_580_BYTES {
            if let Ok(decoded) = FreeParams580::decode(&rx) {
                if decoded.status != 0 {
                    return Ok(NvStatus(decoded.status));
                }
            }
        }
        Ok(NvStatus::OK)
    }

    /// `DUP_OBJECT` (`0x15`, `rpc_dup_object_v03_00`).
    #[inline(never)]
    pub fn dup_object<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        params: &DupObjectParams580,
    ) -> Result<NvStatus, NvStatus> {
        let mut tx = [0u8; DUP_OBJECT_580_BYTES];
        let mut rx = [0u8; DUP_OBJECT_580_BYTES];
        params
            .encode(&mut tx)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply =
            self.rpc_call_sync(host, shared_mq, rx_frame, func::DUP_OBJECT, &tx, &mut rx)?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes >= DUP_OBJECT_580_BYTES {
            if let Ok(decoded) = DupObjectParams580::decode(&rx) {
                if decoded.status != 0 {
                    return Ok(NvStatus(decoded.status));
                }
            }
        }
        Ok(NvStatus::OK)
    }

    /// `MAP_MEMORY_DMA` (`0x0e`, `rpc_map_memory_dma_v03_00`). Updates `params.dma_offset` on `NV_OK`.
    #[inline(never)]
    pub fn map_memory_dma<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        params: &mut MapMemoryDmaParams580,
    ) -> Result<NvStatus, NvStatus> {
        let mut tx = [0u8; MAP_MEMORY_DMA_580_BYTES];
        let mut rx = [0u8; MAP_MEMORY_DMA_580_BYTES];
        params
            .encode(&mut tx)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            func::MAP_MEMORY_DMA,
            &tx,
            &mut rx,
        )?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes < MAP_MEMORY_DMA_580_BYTES {
            return Err(NvStatus(0x25));
        }
        let decoded = MapMemoryDmaParams580::decode(&rx).map_err(|_| NvStatus(0x25))?;
        if decoded.status != 0 {
            return Ok(NvStatus(decoded.status));
        }
        params.dma_offset = decoded.dma_offset;
        Ok(NvStatus::OK)
    }

    /// `UNMAP_MEMORY_DMA` (`0x0f`, `rpc_unmap_memory_dma_v03_00`).
    #[inline(never)]
    pub fn unmap_memory_dma<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        params: &UnmapMemoryDmaParams580,
    ) -> Result<NvStatus, NvStatus> {
        let mut tx = [0u8; UNMAP_MEMORY_DMA_580_BYTES];
        let mut rx = [0u8; UNMAP_MEMORY_DMA_580_BYTES];
        params
            .encode(&mut tx)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            func::UNMAP_MEMORY_DMA,
            &tx,
            &mut rx,
        )?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes >= UNMAP_MEMORY_DMA_580_BYTES {
            if let Ok(decoded) = UnmapMemoryDmaParams580::decode(&rx) {
                if decoded.status != 0 {
                    return Ok(NvStatus(decoded.status));
                }
            }
        }
        Ok(NvStatus::OK)
    }

    /// `UNLOADING_GUEST_DRIVER` (`0x2f`, `rpc_unloading_guest_driver_v1F_07`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn unloading_guest_driver<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        in_pm_transition: bool,
        gc6_entering: bool,
        new_level: u32,
    ) -> Result<NvStatus, NvStatus> {
        let mut tx = [0u8; UNLOADING_GUEST_DRIVER_580_BYTES];
        let mut rx = [0u8; UNLOADING_GUEST_DRIVER_580_BYTES];
        let req = UnloadingGuestDriver580 {
            in_pm_transition,
            gc6_entering,
            new_level,
        };
        req.encode(&mut tx).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            func::UNLOADING_GUEST_DRIVER,
            &tx,
            &mut rx,
        )?;
        Ok(NvStatus(reply.rpc_result))
    }

    /// `ALLOC_MEMORY` (`0x04`, `rpc_alloc_memory_v13_01` + 8B PFNs).
    ///
    /// Matches `_issueRpcAndWaitLarge(..., NV_FALSE)` (`rpc.c:2302`): automatically splits
    /// payloads exceeding `max_rpc_size - 0x20` (`0xffb0`) across `CONTINUATION_RECORD` (`71`)
    /// messages on TX while expecting a single non-bidirectional reply.
    #[inline(never)]
    pub fn alloc_memory<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        payload: &[u8],
    ) -> Result<NvStatus, NvStatus> {
        use crate::gpu::gsp_cuda_mem_580::{func_580, ALLOC_MEMORY_V13_01_FIXED_BYTES};
        if payload.len() < ALLOC_MEMORY_V13_01_FIXED_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let reply = self.rpc_call_sync_vectored(
            host,
            shared_mq,
            rx_frame,
            func_580::ALLOC_MEMORY,
            payload,
            &[],
            &mut [],
            &mut [],
            false,
            TailCopyPolicy::OnTransportOk,
        )?;
        Ok(NvStatus(reply.rpc_result))
    }

    /// `INVALIDATE_TLB` (`200` / `0xc8`, 16-byte `rpc_invalidate_tlb_v23_03`).
    #[inline(never)]
    pub fn invalidate_tlb<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        payload: &[u8],
    ) -> Result<NvStatus, NvStatus> {
        use crate::gpu::gsp_cuda_mem_580::{func_580, RPC_INVALIDATE_TLB_V23_03_BYTES};
        if payload.len() < RPC_INVALIDATE_TLB_V23_03_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let reply = self.rpc_call_sync_vectored(
            host,
            shared_mq,
            rx_frame,
            func_580::INVALIDATE_TLB,
            &payload[..RPC_INVALIDATE_TLB_V23_03_BYTES],
            &[],
            &mut [],
            &mut [],
            false,
            TailCopyPolicy::OnTransportOk,
        )?;
        Ok(NvStatus(reply.rpc_result))
    }

    /// `UPDATE_BAR_PDE` (`70` / `0x46`, 24-byte `rpc_update_bar_pde_v15_00`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn update_bar_pde<H: Gsp580Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        bar_type: crate::gpu::gsp_cuda_mem_580::UpdateBarPdeType,
        entry_value: u64,
        entry_level_shift: u64,
    ) -> Result<NvStatus, NvStatus> {
        use crate::gpu::gsp_cuda_mem_580::{
            func_580, RpcUpdateBarPdeV1500, RPC_UPDATE_BAR_PDE_V15_00_BYTES,
        };
        let mut tx = [0u8; RPC_UPDATE_BAR_PDE_V15_00_BYTES];
        let req = RpcUpdateBarPdeV1500 {
            bar_type,
            entry_value,
            entry_level_shift,
        };
        req.encode(&mut tx).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync_vectored(
            host,
            shared_mq,
            rx_frame,
            func_580::UPDATE_BAR_PDE,
            &tx,
            &[],
            &mut [],
            &mut [],
            false,
            TailCopyPolicy::OnTransportOk,
        )?;
        Ok(NvStatus(reply.rpc_result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{
        gsp_boot::{
            init_shared_msgq_580, MSGQ_580_CMDQ_OFFSET, MSGQ_580_ENTRY_COUNT, MSGQ_580_ENTRY_OFF,
            MSGQ_580_FLAGS_SWAP_RX, MSGQ_580_PAGE_BYTES, MSGQ_580_SHARED_BYTES,
            MSGQ_580_STATQ_BYTES, MSGQ_580_STATQ_OFFSET,
        },
        gsp_rpc::{message_checksum, pack_message, RPC_HEADER_VERSION, RPC_SIGNATURE},
        registers::RegisterIo,
    };
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    struct Mock580Host {
        doorbells: u32,
        flushes: u32,
        writes: Vec<(u32, u32)>,
        regs: [(u32, u32); 8],
        reg_count: usize,
        /// Simulated monotonic clock; advances `clock_step_ns` per read when `Some`.
        clock_ns: Option<u64>,
        clock_step_ns: u64,
        spun_us: u64,
        sleeps: u32,
    }

    impl Mock580Host {
        fn new() -> Self {
            Self {
                doorbells: 0,
                flushes: 0,
                writes: Vec::new(),
                regs: [(0, 0); 8],
                reg_count: 0,
                clock_ns: None,
                clock_step_ns: 0,
                spun_us: 0,
                sleeps: 0,
            }
        }

        fn with_clock(step_ns: u64) -> Self {
            let mut h = Self::new();
            h.clock_ns = Some(1_000_000);
            h.clock_step_ns = step_ns;
            h
        }
    }

    impl RegisterIo for Mock580Host {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            for i in 0..self.reg_count {
                if self.regs[i].0 == offset {
                    return Ok(self.regs[i].1);
                }
            }
            Ok(0)
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            if offset == NV_PGSP_QUEUE_HEAD_0 {
                self.doorbells += 1;
            } else {
                self.writes.push((offset, value));
                for i in 0..self.reg_count {
                    if self.regs[i].0 == offset {
                        self.regs[i].1 = value;
                        return Ok(());
                    }
                }
                if self.reg_count < self.regs.len() {
                    self.regs[self.reg_count] = (offset, value);
                    self.reg_count += 1;
                }
            }
            Ok(())
        }
    }

    impl SequencerHost for Mock580Host {
        fn delay_us(&mut self, us: u32) {
            self.spun_us += u64::from(us);
        }
        fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
            Ok(())
        }
        fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
            Ok(())
        }
    }

    impl Gsp580Host for Mock580Host {
        fn flush_shared_mq(&mut self) {
            self.flushes += 1;
        }
        fn monotonic_ns(&mut self) -> Option<u64> {
            let now = self.clock_ns?;
            self.clock_ns = Some(now + self.clock_step_ns);
            Some(now)
        }
        fn sleep_us(&mut self, min_us: u32, max_us: u32) {
            assert!(min_us <= max_us);
            self.sleeps += 1;
        }
    }

    /// Simulated GSP-side peer operating on the same 580.178.04 `SWAP_RX` shared memory buffer.
    struct MockGspPeer {
        statq_write_ptr: u32,
        statq_tx_seq: u32,
        cmdq_read_ptr: u32,
    }

    impl MockGspPeer {
        fn init_shared(shared: &mut [u8]) -> Self {
            assert!(init_shared_msgq_580(shared, 0x2_0000_0000));
            let s = MSGQ_580_STATQ_OFFSET;
            wr_u32_le(shared, s + 0x00, 0);
            wr_u32_le(shared, s + 0x04, MSGQ_580_STATQ_BYTES as u32);
            wr_u32_le(shared, s + 0x08, MSGQ_580_PAGE_BYTES as u32);
            wr_u32_le(shared, s + 0x0c, MSGQ_580_ENTRY_COUNT);
            wr_u32_le(shared, s + 0x10, 0);
            wr_u32_le(shared, s + 0x14, MSGQ_580_FLAGS_SWAP_RX);
            wr_u32_le(shared, s + 0x18, 32);
            wr_u32_le(shared, s + 0x1c, MSGQ_580_ENTRY_OFF as u32);
            wr_u32_le(shared, s + 0x20, 0);
            Self {
                statq_write_ptr: 0,
                statq_tx_seq: 0,
                cmdq_read_ptr: 0,
            }
        }

        fn push_stat_record(
            &mut self,
            shared: &mut [u8],
            function: u32,
            rpc_seq: u32,
            rpc_result: u32,
            rpc_result_private: u32,
            payload: &[u8],
        ) {
            let hdr = RpcHeader {
                header_version: RPC_HEADER_VERSION,
                signature: RPC_SIGNATURE,
                length: (RPC_HEADER_BYTES + payload.len()) as u32,
                function,
                rpc_result,
                rpc_result_private,
                sequence: rpc_seq,
                cpu_rm_gfid: 0,
            };
            let total = MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES + payload.len();
            let pages = total.div_ceil(MSGQ_580_PAGE_BYTES);
            let mut frame = vec![0u8; pages * MSGQ_580_PAGE_BYTES];
            let (packed_len, elem_count) =
                pack_message(&mut frame, self.statq_tx_seq, &hdr, payload).unwrap();
            assert_eq!(elem_count as usize, pages);
            assert_eq!(packed_len, total);
            self.statq_tx_seq = self.statq_tx_seq.wrapping_add(1);
            let entries = MSGQ_580_STATQ_OFFSET + MSGQ_580_ENTRY_OFF;
            for k in 0..pages {
                let slot = ((self.statq_write_ptr as usize) + k) % (MSGQ_580_ENTRY_COUNT as usize);
                let off = entries + slot * MSGQ_580_PAGE_BYTES;
                shared[off..off + MSGQ_580_PAGE_BYTES]
                    .copy_from_slice(&frame[k * MSGQ_580_PAGE_BYTES..(k + 1) * MSGQ_580_PAGE_BYTES]);
            }
            self.statq_write_ptr =
                (self.statq_write_ptr + pages as u32) % MSGQ_580_ENTRY_COUNT;
            wr_u32_le(shared, MSGQ_580_STATQ_OFFSET + 0x10, self.statq_write_ptr);
        }

        /// Pushes a raw frame with explicit `rpc.length` (to test the stock 0x40 alloc quirk).
        fn push_stat_raw_with_extra_tail(
            &mut self,
            shared: &mut [u8],
            function: u32,
            rpc_seq: u32,
            header_payload: &[u8],
            extra_tail: &[u8],
        ) {
            let mut frame = vec![0u8; MSGQ_580_PAGE_BYTES];
            let rpc_len = RPC_HEADER_BYTES + header_payload.len();
            let hdr = RpcHeader {
                header_version: RPC_HEADER_VERSION,
                signature: RPC_SIGNATURE,
                length: rpc_len as u32,
                function,
                rpc_result: 0,
                rpc_result_private: 0,
                sequence: rpc_seq,
                cpu_rm_gfid: 0,
            };
            wr_u32_le(&mut frame, 0x24, self.statq_tx_seq);
            wr_u32_le(&mut frame, 0x28, 1);
            hdr.encode(&mut frame[0x30..0x50]).unwrap();
            frame[0x50..0x50 + header_payload.len()].copy_from_slice(header_payload);
            let msg_len = MSG_ELEM_HEADER_BYTES + rpc_len;
            let csum = message_checksum(&frame[..msg_len]);
            wr_u32_le(&mut frame, 0x20, csum);
            frame[msg_len..msg_len + extra_tail.len()].copy_from_slice(extra_tail);
            self.statq_tx_seq = self.statq_tx_seq.wrapping_add(1);
            let entries = MSGQ_580_STATQ_OFFSET + MSGQ_580_ENTRY_OFF;
            let slot = self.statq_write_ptr as usize;
            let off = entries + slot * MSGQ_580_PAGE_BYTES;
            shared[off..off + MSGQ_580_PAGE_BYTES].copy_from_slice(&frame);
            self.statq_write_ptr = (self.statq_write_ptr + 1) % MSGQ_580_ENTRY_COUNT;
            wr_u32_le(shared, MSGQ_580_STATQ_OFFSET + 0x10, self.statq_write_ptr);
        }

        /// Pops one CPU-submitted command element from `cmdQueue` and advances GSP's read pointer.
        fn pop_cmd_record(&mut self, shared: &mut [u8]) -> Option<(u32, RpcHeader, Vec<u8>)> {
            let wp = rd_u32_le(shared, MSGQ_580_CMDQ_OFFSET + 0x10);
            if self.cmdq_read_ptr == wp {
                return None;
            }
            let entries = MSGQ_580_CMDQ_OFFSET + MSGQ_580_ENTRY_OFF;
            let first = entries + (self.cmdq_read_ptr as usize) * MSGQ_580_PAGE_BYTES;
            let elem_count = rd_u32_le(shared, first + 0x28);
            assert!((1..=16).contains(&elem_count));
            let mut raw = vec![0u8; (elem_count as usize) * MSGQ_580_PAGE_BYTES];
            for k in 0..(elem_count as usize) {
                let slot = ((self.cmdq_read_ptr as usize) + k) % (MSGQ_580_ENTRY_COUNT as usize);
                let off = entries + slot * MSGQ_580_PAGE_BYTES;
                raw[k * MSGQ_580_PAGE_BYTES..(k + 1) * MSGQ_580_PAGE_BYTES]
                    .copy_from_slice(&shared[off..off + MSGQ_580_PAGE_BYTES]);
            }
            self.cmdq_read_ptr = (self.cmdq_read_ptr + elem_count) % MSGQ_580_ENTRY_COUNT;
            wr_u32_le(shared, MSGQ_580_STATQ_OFFSET + 0x20, self.cmdq_read_ptr);
            let (seq, hdr, body) = unpack_message(&raw).unwrap();
            Some((seq, hdr, body.to_vec()))
        }
    }

    #[test]
    fn gcc_verified_wire_codecs_and_offsets() {
        let mut buf = vec![0xa5u8; 2048];

        // 1. SET_GUEST_SYSTEM_INFO (0x318 = 792 bytes)
        let sys = SetGuestSystemInfo580::stock_580();
        assert_eq!(sys.encode(&mut buf).unwrap(), 0x318);
        assert_eq!(rd_u32_le(&buf, 0x000), 0x2b);
        assert_eq!(rd_u32_le(&buf, 0x004), 0x13);
        assert_eq!(rd_u32_le(&buf, 0x008), 0x100);
        assert_eq!(rd_u32_le(&buf, 0x00c), 0x100);
        assert_eq!(rd_u32_le(&buf, 0x010), 0x100);
        assert_eq!(rd_u32_le(&buf, 0x014), 0);
        assert_eq!(&buf[0x018..0x018 + 11], b"580.178.04\0");
        assert_eq!(&buf[0x118..0x118 + 29], b"rel/gpu_drv/r580/r582_73-627\0");
        assert_eq!(
            &buf[0x218..0x218 + DISPLAY_DRIVER_TITLE_580.len() + 1],
            b"Private r582_73 rel/gpu_drv/r580/r582_73-627 unknown\0"
        );

        // 2. SET_GUEST_SYSTEM_INFO_EXT (0x10c = 268 bytes)
        let ext = SetGuestSystemInfoExt580::stock_580(0x0001, 0x41, 0x02);
        assert_eq!(ext.encode(&mut buf).unwrap(), 0x10c);
        assert_eq!(&buf[0x000..0x008], b"r582_73\0");
        assert_eq!(rd_u32_le(&buf, 0x100), 1);
        assert_eq!(rd_u16_le(&buf, 0x104), 0x41);
        assert_eq!(rd_u16_le(&buf, 0x106), 0x02);
        assert_eq!(rd_u32_le(&buf, 0x108), 0);

        // 3. ALLOC_ROOT (0x6c = 108 bytes)
        let root = AllocRootRequest580 {
            h_client: 0xc1d0_0001,
            process_id: 4242,
            process_name: b"cuda-test",
        };
        assert_eq!(root.encode(&mut buf).unwrap(), 0x6c);
        assert_eq!(rd_u32_le(&buf, 0x00), 0xc1d0_0001);
        assert_eq!(rd_u32_le(&buf, 0x04), 4242);
        assert_eq!(&buf[0x08..0x12], b"cuda-test\0");

        // 4. GSP_RM_ALLOC header (0x20 = 32 bytes)
        let alloc_hdr = GspRmAllocHeader580 {
            h_client: 1,
            h_parent: 2,
            h_object: 3,
            h_class: 0xc6c0,
            status: 0,
            params_size: 128,
            flags: RMAPI_RPC_FLAGS_SERIALIZED,
        };
        assert_eq!(alloc_hdr.encode(&mut buf).unwrap(), 0x20);
        assert_eq!(rd_u32_le(&buf, 0x14), 128);
        assert_eq!(rd_u32_le(&buf, 0x18), RMAPI_RPC_FLAGS_SERIALIZED);
        assert_eq!(rd_u32_le(&buf, 0x1c), 0);
        assert_eq!(GspRmAllocHeader580::decode(&buf[..0x20]).unwrap(), alloc_hdr);

        // 5. GSP_RM_CONTROL header (0x28 = 40 bytes)
        let ctrl_hdr = GspRmControlHeader580 {
            h_client: 0xc1d0_0001,
            h_object: 0x0002_0001,
            cmd: 0x2080_0102,
            status: 0x11,
            params_size: 0x400,
            rmapi_rpc_flags: RMAPI_RPC_FLAGS_COPYOUT_ON_ERROR,
            rmctrl_flags: 0x3,
            rmctrl_access_right: 0x7,
            reserved0: 0,
        };
        assert_eq!(ctrl_hdr.encode(&mut buf).unwrap(), 0x28);
        assert_eq!(rd_u32_le(&buf, 0x14), RMAPI_RPC_FLAGS_COPYOUT_ON_ERROR);
        assert_eq!(rd_u32_le(&buf, 0x18), 3);
        assert_eq!(rd_u32_le(&buf, 0x1c), 7);
        assert_eq!(rd_u64_le(&buf, 0x20), 0);
        assert_eq!(GspRmControlHeader580::decode(&buf[..0x28]).unwrap(), ctrl_hdr);

        // 6. FREE (0x10), DUP_OBJECT (0x1c), MAP_MEMORY_DMA (0x38), UNMAP_MEMORY_DMA (0x28), UNLOAD (0x08)
        let free = FreeParams580 {
            h_root: 10,
            h_object_parent: 20,
            h_object_old: 30,
            status: 0,
        };
        assert_eq!(free.encode(&mut buf).unwrap(), 0x10);
        assert_eq!(FreeParams580::decode(&buf[..0x10]).unwrap(), free);

        let dup = DupObjectParams580 {
            h_client: 1,
            h_parent: 2,
            h_object: 3,
            h_client_src: 4,
            h_object_src: 5,
            flags: 6,
            status: 0,
        };
        assert_eq!(dup.encode(&mut buf).unwrap(), 0x1c);
        assert_eq!(DupObjectParams580::decode(&buf[..0x1c]).unwrap(), dup);

        let mdma = MapMemoryDmaParams580 {
            h_client: 1,
            h_device: 2,
            h_dma: 3,
            h_memory: 4,
            offset: 0x1000,
            length: 0x20000,
            flags: 0x55,
            dma_offset: 0x7f00_0000_0000,
            status: 0,
        };
        assert_eq!(mdma.encode(&mut buf).unwrap(), 0x38);
        assert_eq!(rd_u32_le(&buf, 0x24), 0);
        assert_eq!(rd_u64_le(&buf, 0x28), 0x7f00_0000_0000);
        assert_eq!(rd_u32_le(&buf, 0x30), 0);
        assert_eq!(MapMemoryDmaParams580::decode(&buf[..0x38]).unwrap(), mdma);

        let udma = UnmapMemoryDmaParams580 {
            h_client: 1,
            h_device: 2,
            h_dma: 3,
            h_memory: 4,
            flags: 0x1,
            dma_offset: 0x7f00_0000_0000,
            status: 0,
        };
        assert_eq!(udma.encode(&mut buf).unwrap(), 0x28);
        assert_eq!(rd_u32_le(&buf, 0x14), 0);
        assert_eq!(rd_u64_le(&buf, 0x18), 0x7f00_0000_0000);
        assert_eq!(rd_u32_le(&buf, 0x20), 0);
        assert_eq!(UnmapMemoryDmaParams580::decode(&buf[..0x28]).unwrap(), udma);

        let unload = UnloadingGuestDriver580 {
            in_pm_transition: true,
            gc6_entering: false,
            new_level: 3,
        };
        assert_eq!(unload.encode(&mut buf).unwrap(), 0x08);
        assert_eq!(buf[0], 1);
        assert_eq!(buf[1], 0);
        assert_eq!(rd_u32_le(&buf, 4), 3);
        assert_eq!(
            UnloadingGuestDriver580::decode(&buf[..0x08]).unwrap(),
            unload
        );
    }

    #[test]
    fn gsp_static_config_info_decodes_ga100_layout() {
        let mut raw = vec![0u8; GSP_STATIC_CONFIG_INFO_580_BYTES];
        raw[static_info_off::GR_CAPS_BITS] = 0x5a;
        wr_u32_le(&mut raw, static_info_off::GID_INDEX, 0);
        wr_u32_le(&mut raw, static_info_off::GID_FLAGS, 0x2);
        wr_u32_le(&mut raw, static_info_off::GID_LENGTH, 16);
        let uuid: [u8; 16] = [
            0xde, 0xad, 0xbe, 0xef, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa,
            0xbb, 0xcc,
        ];
        raw[static_info_off::GID_DATA..static_info_off::GID_DATA + 16].copy_from_slice(&uuid);
        wr_u32_le(&mut raw, static_info_off::SKU_BOARD_ID, 0x025c);
        raw[static_info_off::SKU_CHIP_SKU..static_info_off::SKU_CHIP_SKU + 4]
            .copy_from_slice(b"895\0");

        wr_u32_le(&mut raw, static_info_off::NUM_FB_REGIONS, 2);
        let r0 = static_info_off::FB_REGIONS;
        let usable_end = (40u64 << 30) - (128u64 << 20) - 1;
        wr_u64_le(&mut raw, r0, 0);
        wr_u64_le(&mut raw, r0 + 0x08, usable_end);
        wr_u64_le(&mut raw, r0 + 0x10, 0);
        wr_u32_le(&mut raw, r0 + 0x18, 100);
        raw[r0 + 0x1c] = 1;
        raw[r0 + 0x1d] = 0;
        raw[r0 + 0x1e] = 0;

        let r1 = static_info_off::FB_REGIONS + FB_REGION_ENTRY_580_BYTES;
        wr_u64_le(&mut raw, r1, usable_end + 1);
        wr_u64_le(&mut raw, r1 + 0x08, (40u64 << 30) - 1);
        wr_u64_le(&mut raw, r1 + 0x10, 128u64 << 20);
        raw[r1 + 0x1e] = 1;

        wr_u64_le(&mut raw, static_info_off::FB_LENGTH, 40u64 << 30);
        wr_u64_le(&mut raw, static_info_off::FBIO_MASK, 0x3f);
        wr_u32_le(&mut raw, static_info_off::FB_BUS_WIDTH, 5120);
        wr_u32_le(&mut raw, static_info_off::FB_RAM_TYPE, 15);
        wr_u64_le(&mut raw, static_info_off::FBP_MASK, 0x3f);
        wr_u32_le(&mut raw, static_info_off::L2_CACHE_SIZE, 40 << 20);
        let name = b"NVIDIA A100-PCIE-40GB\0";
        raw[static_info_off::GPU_NAME_STRING..static_info_off::GPU_NAME_STRING + name.len()]
            .copy_from_slice(name);
        raw[static_info_off::B_IS_TESLA] = 1;
        raw[static_info_off::B_IS_MIG_SUPPORTED] = 1;
        wr_u64_le(&mut raw, static_info_off::BAR1_PDE_BASE, 0x9_fc00_0000);
        wr_u64_le(&mut raw, static_info_off::BAR2_PDE_BASE, 0x9_fd00_0000);
        wr_u32_le(&mut raw, static_info_off::H_INTERNAL_CLIENT, 0xc1d0_0001);
        wr_u32_le(&mut raw, static_info_off::H_INTERNAL_DEVICE, 0x0080_0001);
        wr_u32_le(&mut raw, static_info_off::H_INTERNAL_SUBDEVICE, 0x2080_0001);
        wr_u64_le(
            &mut raw,
            static_info_off::FW_WPR_NON_WPR_HEAP_OFFSET,
            0x9_f000_0000,
        );
        wr_u64_le(&mut raw, static_info_off::FW_WPR_FRTS_OFFSET, 0x9_ffe0_0000);

        let mut info = GspStaticConfigInfo580::zeroed();
        info.decode_into(&raw).unwrap();
        assert_eq!(info.gr_caps_bits[0], 0x5a);
        assert_eq!(info.gid_bytes(), &uuid);
        assert_eq!(info.sku_board_id, 0x025c);
        assert_eq!(info.gpu_name_bytes(), b"NVIDIA A100-PCIE-40GB");
        assert_eq!(info.fb_length, 40u64 << 30);
        assert_eq!(info.fbp_mask, 0x3f);
        assert_eq!(info.fb_bus_width, 5120);
        assert_eq!(info.l2_cache_size, 40 << 20);
        assert!(info.is_tesla);
        assert!(info.is_mig_supported);
        assert_eq!(info.h_internal_client, 0xc1d0_0001);
        assert_eq!(info.h_internal_device, 0x0080_0001);
        assert_eq!(info.h_internal_subdevice, 0x2080_0001);
        let (usable, reserved) = info.fb_region_totals();
        assert_eq!(usable, (40u64 << 30) - (128u64 << 20));
        assert_eq!(reserved, 128u64 << 20);
        let sum = info.summary();
        assert_eq!(sum.usable_fb_bytes, usable);
        assert_eq!(sum.reserved_fb_bytes, reserved);
        assert_eq!(sum.num_fb_regions, 2);
    }

    #[test]
    fn post_init_handshake_with_vgx_downgrade_and_interleaved_events() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let mut peer = MockGspPeer::init_shared(&mut shared);
        let mut host = Mock580Host::new();
        let mut client = Gsp580RpcClient::new(2, 0, 0, 64);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];
        let mut tx_buf = vec![0u8; 4096];
        let mut rx_buf = vec![0u8; 4096];

        // Queue async events BEFORE the SET_GUEST_SYSTEM_INFO reply:
        // 1. GSP_RUN_CPU_SEQUENCER writing BAR0 register 0x0010_0004 = 0x1234_5678
        // rpc_run_cpu_sequencer_v17_00: bufferSizeDWord(+0x00), cmdIndex(+0x04),
        // regSaveArea[8](+0x08..0x28), commandBuffer(+0x28..).
        let mut seq_payload = vec![0u8; 0x28 + 12];
        wr_u32_le(&mut seq_payload, 0x00, 4);
        wr_u32_le(&mut seq_payload, 0x04, 3);
        wr_u32_le(&mut seq_payload, 0x28, 0); // REG_WRITE
        wr_u32_le(&mut seq_payload, 0x2c, 0x0010_0004);
        wr_u32_le(&mut seq_payload, 0x30, 0x1234_5678);
        peer.push_stat_record(
            &mut shared,
            event::GSP_RUN_CPU_SEQUENCER,
            0,
            0,
            0,
            &seq_payload,
        );
        // 2. GSP_POST_NOCAT_RECORD
        let mut nocat = vec![0u8; 0xb4];
        wr_u64_le(&mut nocat, 0x08, 999_000);
        wr_u32_le(&mut nocat, 0x14, 0x42);
        peer.push_stat_record(&mut shared, event::GSP_POST_NOCAT_RECORD, 0, 0, 0, &nocat);
        // 3. OS_ERROR_LOG (XID 79)
        let mut xid = vec![0u8; OS_ERROR_LOG_580_BYTES];
        wr_u32_le(&mut xid, 0x00, 79);
        peer.push_stat_record(&mut shared, event::OS_ERROR_LOG, 0, 0, 0, &xid);

        // 4. First SET_GUEST_SYSTEM_INFO reply (rpc_seq=0): host requests downgrade to 0x2b.0x10
        let mut vgx_reply1 = vec![0u8; SET_GUEST_SYSTEM_INFO_580_BYTES];
        wr_u32_le(&mut vgx_reply1, 0x00, 0x2b);
        wr_u32_le(&mut vgx_reply1, 0x04, 0x10);
        peer.push_stat_record(
            &mut shared,
            func::SET_GUEST_SYSTEM_INFO,
            0,
            0,
            0x27,
            &vgx_reply1,
        );
        // 5. Retry SET_GUEST_SYSTEM_INFO reply (rpc_seq=1): OK
        peer.push_stat_record(&mut shared, func::SET_GUEST_SYSTEM_INFO, 1, 0, 0, &vgx_reply1);
        // 6. GET_GSP_STATIC_INFO reply (rpc_seq=2): OK with 80 GiB FB
        let mut static_reply = vec![0u8; GSP_STATIC_CONFIG_INFO_580_BYTES];
        wr_u64_le(&mut static_reply, static_info_off::FB_LENGTH, 80u64 << 30);
        wr_u64_le(&mut static_reply, static_info_off::FBP_MASK, 0x3ff);
        wr_u32_le(&mut static_reply, static_info_off::H_INTERNAL_CLIENT, 0xc1d0_0009);
        peer.push_stat_record(
            &mut shared,
            func::GET_GSP_STATIC_INFO,
            2,
            0,
            0,
            &static_reply,
        );

        let mut static_info = GspStaticConfigInfo580::zeroed();
        let vgx = client
            .post_init_handshake(
                &mut host,
                &mut shared,
                &mut rx_frame,
                &mut tx_buf,
                &mut rx_buf,
                0,
                2,
                0,
                &mut static_info,
            )
            .unwrap();
        assert_eq!(
            vgx,
            SetGuestSystemInfoReply580 {
                vgx_major: 0x2b,
                vgx_minor: 0x10
            }
        );
        assert_eq!(static_info.fb_length, 80u64 << 30);
        assert_eq!(static_info.fbp_mask, 0x3ff);
        assert_eq!(static_info.h_internal_client, 0xc1d0_0009);
        assert_eq!(client.sequencer_cmds_executed, 1);
        assert_eq!(client.nocat_records_seen, 1);
        assert_eq!(client.os_error_logs_seen, 1);
        assert_eq!(client.last_os_error.unwrap().except_type, 79);
        assert_eq!(host.writes, vec![(0x0010_0004, 0x1234_5678)]);
        assert_eq!(host.doorbells, 3);

        // Verify exact stock bare-metal GSP-RM TX order (no vGPU-only 0x40, no deprecated 0x4a).
        let (s0, h0, _) = peer.pop_cmd_record(&mut shared).unwrap();
        let (s1, h1, b1) = peer.pop_cmd_record(&mut shared).unwrap();
        let (s2, h2, b2) = peer.pop_cmd_record(&mut shared).unwrap();
        assert!(peer.pop_cmd_record(&mut shared).is_none());
        assert_eq!(
            (s0, h0.function, h0.sequence),
            (2, func::SET_GUEST_SYSTEM_INFO, 0)
        );
        assert_eq!(
            (s1, h1.function, h1.sequence),
            (3, func::SET_GUEST_SYSTEM_INFO, 1)
        );
        assert_eq!((rd_u32_le(&b1, 0), rd_u32_le(&b1, 4)), (0x2b, 0x10));
        assert_eq!(
            (s2, h2.function, h2.sequence),
            (4, func::GET_GSP_STATIC_INFO, 2)
        );
        assert_eq!(b2.len(), GSP_STATIC_CONFIG_INFO_580_BYTES);
    }

    #[test]
    fn rmapi_rpcs_and_inner_status_semantics_over_swap_rx() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let mut peer = MockGspPeer::init_shared(&mut shared);
        let mut host = Mock580Host::new();
        let mut client = Gsp580RpcClient::new(0, 0, 0, 32);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];
        let mut tx_buf = vec![0u8; 4096];
        let mut rx_buf = vec![0u8; 4096];

        // 1. ALLOC_ROOT (seq 0)
        peer.push_stat_record(
            &mut shared,
            func::ALLOC_ROOT,
            0,
            0,
            0,
            &[0u8; ALLOC_ROOT_580_BYTES],
        );
        assert_eq!(
            client
                .alloc_root(
                    &mut host,
                    &mut shared,
                    &mut rx_frame,
                    &mut tx_buf,
                    &mut rx_buf,
                    0xc1d0_0001,
                    100,
                    b"cuda"
                )
                .unwrap(),
            NvStatus::OK
        );

        // 2. GSP_RM_ALLOC (seq 1): normal reply with modified output params
        let mut alloc_params = [0x11u8; 32];
        let mut alloc_reply = vec![0u8; GSP_RM_ALLOC_HEADER_580_BYTES + 32];
        GspRmAllocHeader580 {
            h_client: 0xc1d0_0001,
            h_parent: 0xc1d0_0001,
            h_object: 0x0080_0001,
            h_class: 0x0080,
            status: 0,
            params_size: 32,
            flags: 0,
        }
        .encode(&mut alloc_reply)
        .unwrap();
        alloc_reply[GSP_RM_ALLOC_HEADER_580_BYTES..].fill(0x77);
        peer.push_stat_record(&mut shared, func::GSP_RM_ALLOC, 1, 0, 0, &alloc_reply);
        assert_eq!(
            client
                .gsp_rm_alloc(
                    &mut host,
                    &mut shared,
                    &mut rx_frame,
                    0xc1d0_0001,
                    0xc1d0_0001,
                    0x0080_0001,
                    0x0080,
                    0,
                    &mut alloc_params
                )
                .unwrap(),
            NvStatus::OK
        );
        assert_eq!(alloc_params, [0x77u8; 32]);

        // 3. GSP_RM_ALLOC (seq 2): stock rpc.length == 0x40 quirk recovery from raw 4 KiB frame
        let mut alloc_params_q = [0x22u8; 16];
        let mut hdr_only = [0u8; GSP_RM_ALLOC_HEADER_580_BYTES];
        GspRmAllocHeader580 {
            h_client: 0xc1d0_0001,
            h_parent: 0x0080_0001,
            h_object: 0x2080_0001,
            h_class: 0x2080,
            status: 0,
            params_size: 16,
            flags: 0,
        }
        .encode(&mut hdr_only)
        .unwrap();
        peer.push_stat_raw_with_extra_tail(
            &mut shared,
            func::GSP_RM_ALLOC,
            2,
            &hdr_only,
            &[0x99u8; 16],
        );
        assert_eq!(
            client
                .gsp_rm_alloc(
                    &mut host,
                    &mut shared,
                    &mut rx_frame,
                    0xc1d0_0001,
                    0x0080_0001,
                    0x2080_0001,
                    0x2080,
                    0,
                    &mut alloc_params_q
                )
                .unwrap(),
            NvStatus::OK
        );
        assert_eq!(alloc_params_q, [0x99u8; 16]);

        // 4. GSP_RM_CONTROL (seq 3): inner status error without COPYOUT_ON_ERROR preserves params
        let mut ctrl_params = [0xaa; 24];
        let mut ctrl_err_reply = vec![0u8; GSP_RM_CONTROL_HEADER_580_BYTES + 24];
        GspRmControlHeader580 {
            h_client: 0xc1d0_0001,
            h_object: 0x2080_0001,
            cmd: 0x2080_0102,
            status: 0x56,
            params_size: 24,
            rmapi_rpc_flags: 0,
            rmctrl_flags: 0,
            rmctrl_access_right: 0,
            reserved0: 0,
        }
        .encode(&mut ctrl_err_reply)
        .unwrap();
        ctrl_err_reply[GSP_RM_CONTROL_HEADER_580_BYTES..].fill(0x00);
        peer.push_stat_record(&mut shared, func::GSP_RM_CONTROL, 3, 0, 0, &ctrl_err_reply);
        assert_eq!(
            client
                .gsp_rm_control(
                    &mut host,
                    &mut shared,
                    &mut rx_frame,
                    0xc1d0_0001,
                    0x2080_0001,
                    0x2080_0102,
                    0,
                    &mut ctrl_params
                )
                .unwrap(),
            NvStatus(0x56)
        );
        assert_eq!(ctrl_params, [0xaa; 24]);

        // 5. GSP_RM_CONTROL (seq 4): inner status error WITH COPYOUT_ON_ERROR copies out params
        wr_u32_le(&mut ctrl_err_reply, 0x14, RMAPI_RPC_FLAGS_COPYOUT_ON_ERROR);
        ctrl_err_reply[GSP_RM_CONTROL_HEADER_580_BYTES..].fill(0x55);
        peer.push_stat_record(&mut shared, func::GSP_RM_CONTROL, 4, 0, 0, &ctrl_err_reply);
        assert_eq!(
            client
                .gsp_rm_control(
                    &mut host,
                    &mut shared,
                    &mut rx_frame,
                    0xc1d0_0001,
                    0x2080_0001,
                    0x2080_0102,
                    RMAPI_RPC_FLAGS_COPYOUT_ON_ERROR,
                    &mut ctrl_params
                )
                .unwrap(),
            NvStatus(0x56)
        );
        assert_eq!(ctrl_params, [0x55; 24]);

        // 6. MAP_MEMORY_DMA (seq 5), UNMAP_MEMORY_DMA (seq 6), DUP_OBJECT (seq 7), FREE (seq 8), UNLOAD (seq 9)
        let mut mdma = MapMemoryDmaParams580 {
            h_client: 1,
            h_device: 2,
            h_dma: 3,
            h_memory: 4,
            offset: 0,
            length: 0x10000,
            flags: 0,
            dma_offset: 0,
            status: 0,
        };
        let mut mdma_out = mdma;
        mdma_out.dma_offset = 0x0000_7f00_1234_0000;
        let mut mdma_bytes = [0u8; MAP_MEMORY_DMA_580_BYTES];
        mdma_out.encode(&mut mdma_bytes).unwrap();
        peer.push_stat_record(&mut shared, func::MAP_MEMORY_DMA, 5, 0, 0, &mdma_bytes);
        assert_eq!(
            client
                .map_memory_dma(&mut host, &mut shared, &mut rx_frame, &mut mdma)
                .unwrap(),
            NvStatus::OK
        );
        assert_eq!(mdma.dma_offset, 0x0000_7f00_1234_0000);

        let udma = UnmapMemoryDmaParams580 {
            h_client: 1,
            h_device: 2,
            h_dma: 3,
            h_memory: 4,
            flags: 0,
            dma_offset: 0x0000_7f00_1234_0000,
            status: 0,
        };
        let mut udma_bytes = [0u8; UNMAP_MEMORY_DMA_580_BYTES];
        udma.encode(&mut udma_bytes).unwrap();
        peer.push_stat_record(&mut shared, func::UNMAP_MEMORY_DMA, 6, 0, 0, &udma_bytes);
        assert_eq!(
            client
                .unmap_memory_dma(&mut host, &mut shared, &mut rx_frame, &udma)
                .unwrap(),
            NvStatus::OK
        );

        let dup = DupObjectParams580 {
            h_client: 1,
            h_parent: 2,
            h_object: 9,
            h_client_src: 1,
            h_object_src: 4,
            flags: 0,
            status: 0,
        };
        let mut dup_bytes = [0u8; DUP_OBJECT_580_BYTES];
        dup.encode(&mut dup_bytes).unwrap();
        peer.push_stat_record(&mut shared, func::DUP_OBJECT, 7, 0, 0, &dup_bytes);
        assert_eq!(
            client
                .dup_object(&mut host, &mut shared, &mut rx_frame, &dup)
                .unwrap(),
            NvStatus::OK
        );

        peer.push_stat_record(
            &mut shared,
            func::FREE,
            8,
            0,
            0,
            &[0u8; FREE_580_BYTES],
        );
        assert_eq!(
            client
                .free(&mut host, &mut shared, &mut rx_frame, 1, 2, 9)
                .unwrap(),
            NvStatus::OK
        );

        peer.push_stat_record(
            &mut shared,
            func::UNLOADING_GUEST_DRIVER,
            9,
            0,
            0,
            &[0u8; UNLOADING_GUEST_DRIVER_580_BYTES],
        );
        assert_eq!(
            client
                .unloading_guest_driver(&mut host, &mut shared, &mut rx_frame, false, false, 0)
                .unwrap(),
            NvStatus::OK
        );
    }

    #[test]
    fn continuation_record_over_64kib_split_and_reassembly_with_interleaved_event() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let mut peer = MockGspPeer::init_shared(&mut shared);
        let mut host = Mock580Host::new();
        // Start near ring wraparound (slot 55 of 63) so 16-slot elements wrap around slot 0.
        wr_u32_le(&mut shared, MSGQ_580_CMDQ_OFFSET + 0x10, 55);
        wr_u32_le(&mut shared, MSGQ_580_STATQ_OFFSET + 0x20, 55);
        peer.cmdq_read_ptr = 55;
        wr_u32_le(&mut shared, MSGQ_580_STATQ_OFFSET + 0x10, 55);
        wr_u32_le(&mut shared, MSGQ_580_CMDQ_OFFSET + 0x20, 55);
        peer.statq_write_ptr = 55;

        let mut client = Gsp580RpcClient::new(10, 0, 100, 32);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];

        // 140,000-byte GSP_RM_CONTROL params (> 2 * 0xffb0 = 130,912 -> 3 records: 1 primary + 2 CONTINUATION_RECORDs).
        let big_len = 140_000usize;
        let mut params = vec![0u8; big_len];
        for (i, b) in params.iter_mut().enumerate() {
            *b = ((i * 31 + 7) & 0xff) as u8;
        }
        let expected_out: Vec<u8> = params.iter().map(|b| b ^ 0x5a).collect();

        let mut full_reply = vec![0u8; GSP_RM_CONTROL_HEADER_580_BYTES + big_len];
        GspRmControlHeader580 {
            h_client: 0xc1d0_0001,
            h_object: 0x2080_0001,
            cmd: 0x2080_1234,
            status: 0,
            params_size: big_len as u32,
            rmapi_rpc_flags: 0,
            rmctrl_flags: 0,
            rmctrl_access_right: 0,
            reserved0: 0,
        }
        .encode(&mut full_reply)
        .unwrap();
        full_reply[GSP_RM_CONTROL_HEADER_580_BYTES..].copy_from_slice(&expected_out);

        let chunk0 = &full_reply[..MAX_RPC_PAYLOAD_PER_RECORD_580];
        let chunk1 =
            &full_reply[MAX_RPC_PAYLOAD_PER_RECORD_580..2 * MAX_RPC_PAYLOAD_PER_RECORD_580];
        let chunk2 = &full_reply[2 * MAX_RPC_PAYLOAD_PER_RECORD_580..];
        assert!(!chunk2.is_empty() && chunk2.len() < MAX_RPC_PAYLOAD_PER_RECORD_580);

        // Push primary reply (seq 100), cont 1 (seq 101), interleaved OS_ERROR_LOG, cont 2 (seq 102).
        peer.push_stat_record(&mut shared, func::GSP_RM_CONTROL, 100, 0, 0, chunk0);
        peer.push_stat_record(&mut shared, func::CONTINUATION_RECORD, 101, 0, 0, chunk1);
        let mut xid = vec![0u8; OS_ERROR_LOG_580_BYTES];
        wr_u32_le(&mut xid, 0, 119);
        peer.push_stat_record(&mut shared, event::OS_ERROR_LOG, 0, 0, 0, &xid);
        peer.push_stat_record(&mut shared, func::CONTINUATION_RECORD, 102, 0, 0, chunk2);

        let st = client
            .gsp_rm_control(
                &mut host,
                &mut shared,
                &mut rx_frame,
                0xc1d0_0001,
                0x2080_0001,
                0x2080_1234,
                0,
                &mut params,
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        assert_eq!(params, expected_out);
        assert_eq!(client.os_error_logs_seen, 1);
        assert_eq!(client.last_os_error.unwrap().except_type, 119);
        assert_eq!(client.rpc_seq, 103);
        assert_eq!(client.tx_elem_seq, 13);
        assert_eq!(host.doorbells, 3);

        // Verify TX side actually split into 3 exact records on cmdQueue across ring wraparound.
        let (e0, h0, b0) = peer.pop_cmd_record(&mut shared).unwrap();
        let (e1, h1, b1) = peer.pop_cmd_record(&mut shared).unwrap();
        let (e2, h2, b2) = peer.pop_cmd_record(&mut shared).unwrap();
        assert!(peer.pop_cmd_record(&mut shared).is_none());
        assert_eq!(
            (e0, h0.function, h0.sequence, b0.len()),
            (10, func::GSP_RM_CONTROL, 100, MAX_RPC_PAYLOAD_PER_RECORD_580)
        );
        assert_eq!(
            (e1, h1.function, h1.sequence, b1.len()),
            (
                11,
                func::CONTINUATION_RECORD,
                101,
                MAX_RPC_PAYLOAD_PER_RECORD_580
            )
        );
        assert_eq!(
            (e2, h2.function, h2.sequence, b2.len()),
            (
                12,
                func::CONTINUATION_RECORD,
                102,
                GSP_RM_CONTROL_HEADER_580_BYTES + big_len - 2 * MAX_RPC_PAYLOAD_PER_RECORD_580
            )
        );

        let mut reassembled_tx = Vec::with_capacity(GSP_RM_CONTROL_HEADER_580_BYTES + big_len);
        reassembled_tx.extend_from_slice(&b0);
        reassembled_tx.extend_from_slice(&b1);
        reassembled_tx.extend_from_slice(&b2);
        let decoded_tx_hdr = GspRmControlHeader580::decode(&reassembled_tx).unwrap();
        assert_eq!(decoded_tx_hdr.cmd, 0x2080_1234);
        assert_eq!(decoded_tx_hdr.params_size as usize, big_len);
        for (i, &byte) in reassembled_tx[GSP_RM_CONTROL_HEADER_580_BYTES..]
            .iter()
            .enumerate()
        {
            assert_eq!(byte, ((i * 31 + 7) & 0xff) as u8);
        }
    }

    #[test]
    fn continuation_error_without_copyout_drains_queue_and_preserves_params() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let mut peer = MockGspPeer::init_shared(&mut shared);
        let mut host = Mock580Host::new();
        let mut client = Gsp580RpcClient::new(0, 0, 50, 16);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];

        let big_len = 70_000usize; // 2 records (1 primary + 1 continuation)
        let mut params = vec![0x3cu8; big_len];
        let mut full_err = vec![0xffu8; GSP_RM_CONTROL_HEADER_580_BYTES + big_len];
        GspRmControlHeader580 {
            h_client: 1,
            h_object: 2,
            cmd: 0x2080_9999,
            status: 0x1f, // NV_ERR_INVALID_ARGUMENT
            params_size: big_len as u32,
            rmapi_rpc_flags: 0,
            rmctrl_flags: 0,
            rmctrl_access_right: 0,
            reserved0: 0,
        }
        .encode(&mut full_err)
        .unwrap();

        peer.push_stat_record(
            &mut shared,
            func::GSP_RM_CONTROL,
            50,
            0,
            0,
            &full_err[..MAX_RPC_PAYLOAD_PER_RECORD_580],
        );
        peer.push_stat_record(
            &mut shared,
            func::CONTINUATION_RECORD,
            51,
            0,
            0,
            &full_err[MAX_RPC_PAYLOAD_PER_RECORD_580..],
        );
        // Follow immediately with a FREE reply (seq 52) to prove the continuation record was drained.
        peer.push_stat_record(&mut shared, func::FREE, 52, 0, 0, &[0u8; FREE_580_BYTES]);

        let st = client
            .gsp_rm_control(&mut host, &mut shared, &mut rx_frame, 1, 2, 0x2080_9999, 0, &mut params)
            .unwrap();
        assert_eq!(st, NvStatus(0x1f));
        assert!(params.iter().all(|&b| b == 0x3c));
        assert_eq!(
            client
                .free(&mut host, &mut shared, &mut rx_frame, 1, 0, 2)
                .unwrap(),
            NvStatus::OK
        );

        // Timeout when no reply is queued.
        let timeout_err = client.free(&mut host, &mut shared, &mut rx_frame, 1, 0, 3);
        assert_eq!(timeout_err, Err(NvStatus(0x65)));
    }

    #[test]
    fn alloc_memory_large_continuation_invalidate_tlb_and_update_bar_pde() {
        use crate::gpu::gsp_cuda_mem_580::{
            func_580, AllocMemoryV1301, RpcInvalidateTlbV2303, UpdateBarPdeType,
            RPC_INVALIDATE_TLB_V23_03_BYTES, RPC_UPDATE_BAR_PDE_V15_00_BYTES,
        };
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let mut peer = MockGspPeer::init_shared(&mut shared);
        let mut host = Mock580Host::new();
        let mut client = Gsp580RpcClient::new(0, 0, 100, 16);
        let mut rx_frame = vec![0u8; MAX_RPC_SIZE_580 + MSG_ELEM_HEADER_BYTES];

        // 1. ALLOC_MEMORY with 9000 PFNs (> 0xffb0 -> splits into primary + 1 CONTINUATION_RECORD,
        //    non-bidirectional single reply with rpc_seq=100).
        let page_count = 9000usize;
        let total = AllocMemoryV1301::encoded_len(page_count).unwrap();
        assert!(total > MAX_RPC_PAYLOAD_PER_RECORD_580);
        let mut alloc_buf = vec![0u8; total];
        let hdr = AllocMemoryV1301::for_host_sysmem(1, 2, 3, 0, (page_count as u64) * 0x1000, page_count as u32);
        hdr.encode_from_fn(page_count, |i| Some((0x1000_0000u64) + (i as u64) * 0x1000), &mut alloc_buf).unwrap();
        // Single non-bidirectional reply matching first_seq=100.
        peer.push_stat_record(&mut shared, func_580::ALLOC_MEMORY, 100, 0, 0, &[]);
        let st = client
            .alloc_memory(&mut host, &mut shared, &mut rx_frame, &alloc_buf)
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        let (s0, h0, b0) = peer.pop_cmd_record(&mut shared).unwrap();
        let (s1, h1, b1) = peer.pop_cmd_record(&mut shared).unwrap();
        assert!(peer.pop_cmd_record(&mut shared).is_none());
        assert_eq!((s0, h0.function, h0.sequence, b0.len()), (0, func_580::ALLOC_MEMORY, 100, MAX_RPC_PAYLOAD_PER_RECORD_580));
        assert_eq!((s1, h1.function, h1.sequence, b1.len()), (1, func::CONTINUATION_RECORD, 101, total - MAX_RPC_PAYLOAD_PER_RECORD_580));

        // 2. UPDATE_BAR_PDE (70) with Bar1, shift 47.
        peer.push_stat_record(&mut shared, func_580::UPDATE_BAR_PDE, 102, 0, 0, &[]);
        let st = client
            .update_bar_pde(&mut host, &mut shared, &mut rx_frame, UpdateBarPdeType::Bar1, 0x0000_0002_0000_000c, 47)
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        let (_s2, h2, b2) = peer.pop_cmd_record(&mut shared).unwrap();
        assert_eq!((h2.function, h2.sequence, b2.len()), (func_580::UPDATE_BAR_PDE, 102, RPC_UPDATE_BAR_PDE_V15_00_BYTES));
        assert_eq!(rd_u32_le(&b2, 0), 0); // Bar1
        assert_eq!(rd_u64_le(&b2, 8), 0x0000_0002_0000_000c);
        assert_eq!(rd_u64_le(&b2, 16), 47);

        // 3. INVALIDATE_TLB (200).
        let mut tlb_buf = [0u8; RPC_INVALIDATE_TLB_V23_03_BYTES];
        RpcInvalidateTlbV2303 { pdb_address: 0x0000_0010_0000_0000, reg_val: 0x8000_0007 }
            .encode(&mut tlb_buf)
            .unwrap();
        peer.push_stat_record(&mut shared, func_580::INVALIDATE_TLB, 103, 0, 0, &[]);
        let st = client
            .invalidate_tlb(&mut host, &mut shared, &mut rx_frame, &tlb_buf)
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        let (_s3, h3, b3) = peer.pop_cmd_record(&mut shared).unwrap();
        assert_eq!((h3.function, h3.sequence, b3.len()), (func_580::INVALIDATE_TLB, 103, RPC_INVALIDATE_TLB_V23_03_BYTES));
        assert_eq!(rd_u64_le(&b3, 0), 0x0000_0010_0000_0000);
        assert_eq!(rd_u32_le(&b3, 8), 0x8000_0007);
    }

    #[test]
    fn static_config_summary_decodes_uuid_and_largest_usable_fb_region() {
        let mut info = GspStaticConfigInfo580::zeroed();
        info.fb_length = 12u64 << 30;
        info.gid_length = 16;
        let expected_uuid = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        info.gid_data[..16].copy_from_slice(&expected_uuid);
        info.num_fb_regions = 3;
        info.fb_regions[0].base = 0;
        info.fb_regions[0].limit = 0x00ff_ffff;
        info.fb_regions[0].reserved = 1;
        info.fb_regions[1].base = 0x0100_0000;
        info.fb_regions[1].limit = (11u64 << 30) - 1;
        info.fb_regions[1].reserved = 0;
        info.fb_regions[2].base = 11u64 << 30;
        info.fb_regions[2].limit = (12u64 << 30) - 1;
        info.fb_regions[2].reserved = 1;
        let mut sum = GspStaticConfigSummary580::default();
        info.fill_summary(&mut sum);
        assert!(sum.uuid_valid);
        assert_eq!(sum.uuid, expected_uuid);
        assert!(sum.usable_fb_from_gsp);
        assert_eq!(sum.usable_fb_base, 0x0100_0000);
        assert_eq!(sum.usable_fb_limit, (11u64 << 30) - 1);

        let mut empty = GspStaticConfigInfo580::zeroed();
        empty.fb_length = 96u64 << 30;
        let mut empty_sum = GspStaticConfigSummary580::default();
        empty.fill_summary(&mut empty_sum);
        assert!(!empty_sum.usable_fb_from_gsp);
    }

    #[test]
    fn rpc_poll_schedule_tight_spins_then_fine_spins_then_sleeps() {
        // Poll-count schedule (unclocked hosts / tests).
        assert_eq!(rpc_poll_step(0), RpcPollStep::TightSpin);
        assert_eq!(rpc_poll_step(RPC_POLL_TIGHT_POLLS - 1), RpcPollStep::TightSpin);
        assert_eq!(rpc_poll_step(RPC_POLL_TIGHT_POLLS), RpcPollStep::Spin(1));
        assert_eq!(rpc_poll_step(RPC_POLL_FINE_POLLS - 1), RpcPollStep::Spin(1));
        assert_eq!(rpc_poll_step(RPC_POLL_FINE_POLLS), RpcPollStep::Spin(5));
        assert_eq!(rpc_poll_step(RPC_POLL_SPIN_POLLS - 1), RpcPollStep::Spin(5));
        assert_eq!(
            rpc_poll_step(RPC_POLL_SPIN_POLLS),
            RpcPollStep::Sleep { min_us: 30, max_us: 60 }
        );
        assert_eq!(
            rpc_poll_step(u32::MAX),
            RpcPollStep::Sleep { min_us: 30, max_us: 60 }
        );

        // Wall-clock elapsed schedule (live kernel ktime_get_ns).
        assert_eq!(rpc_poll_step_for_elapsed(0), RpcPollStep::TightSpin);
        assert_eq!(rpc_poll_step_for_elapsed(149), RpcPollStep::TightSpin);
        assert_eq!(rpc_poll_step_for_elapsed(150), RpcPollStep::Spin(1));
        assert_eq!(rpc_poll_step_for_elapsed(499), RpcPollStep::Spin(1));
        assert_eq!(rpc_poll_step_for_elapsed(500), RpcPollStep::Spin(5));
        assert_eq!(rpc_poll_step_for_elapsed(1_999), RpcPollStep::Spin(5));
        assert_eq!(
            rpc_poll_step_for_elapsed(2_000),
            RpcPollStep::Sleep { min_us: 30, max_us: 60 }
        );
        assert_eq!(
            rpc_poll_step_for_elapsed(u64::MAX),
            RpcPollStep::Sleep { min_us: 30, max_us: 60 }
        );

        // 150 synthetic tight spins (0 delay_us), 350 x 1 us spins, 300 x 5 us spins -> 2 ms total.
        let mut tight = 0u64;
        let mut fine = 0u64;
        let mut coarse = 0u64;
        for poll in 0..RPC_POLL_SPIN_POLLS {
            match rpc_poll_step(poll) {
                RpcPollStep::TightSpin => tight += 1,
                RpcPollStep::Spin(1) => fine += 1,
                RpcPollStep::Spin(5) => coarse += 5,
                other => panic!("unexpected step {other:?} at poll {poll}"),
            }
        }
        assert_eq!(tight, 150);
        assert_eq!(fine, 350);
        assert_eq!(coarse, 1_500);
        assert_eq!(tight + fine + coarse, 2_000);
        assert_eq!(RPC_WAIT_TIMEOUT_US, 6_000_000);
    }

    #[test]
    fn rpc_wait_without_clock_spins_then_sleeps_and_times_out() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let _peer = MockGspPeer::init_shared(&mut shared);
        let mut host = Mock580Host::new();
        let mut client = Gsp580RpcClient::new(0, 0, 7, 3_000);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];
        let err = client.free(&mut host, &mut shared, &mut rx_frame, 1, 0, 2);
        assert_eq!(err, Err(NvStatus(0x65)));
        // 150 tight spins (0 delay_us) + 350 x 1 us + 300 x 5 us = 1850 us delay_us (2000 synthetic us),
        // then ceil(1000 / 30) = 34 sleeps of 30..=60 us to cross the 3 ms bound.
        assert_eq!(host.spun_us, 1_850);
        assert_eq!(host.sleeps, 34);
    }

    #[test]
    fn rpc_wait_with_clock_is_bounded_by_wall_time() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let _peer = MockGspPeer::init_shared(&mut shared);
        // Each clock read advances 100 us; a 1 ms bound transitions TightSpin (100 us) ->
        // 3 x Spin(1) (200..400 us) -> 5 x Spin(5) (500..900 us) and times out at 1000 us.
        let mut host = Mock580Host::with_clock(100_000);
        let mut client = Gsp580RpcClient::new(0, 0, 7, 1_000);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];
        let err = client.free(&mut host, &mut shared, &mut rx_frame, 1, 0, 2);
        assert_eq!(err, Err(NvStatus(0x65)));
        assert_eq!(host.spun_us, 3 * 1 + 5 * 5);
        assert_eq!(host.sleeps, 0);
    }

    #[test]
    fn rpc_wait_with_clock_progresses_tight_fine_coarse_sleep_to_6s_deadline() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let _peer = MockGspPeer::init_shared(&mut shared);
        // 50 us per read up to 3 ms: 2 tight spins (50, 100 us -> 0 us delay), 7 x 1 us
        // (150..450 us), 30 x 5 us (500..1950 us), 20 sleeps (2000..2950 us), timeout at 3000 us.
        let mut host = Mock580Host::with_clock(50_000);
        let mut client = Gsp580RpcClient::new(0, 0, 7, 3_000);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];
        let err = client.free(&mut host, &mut shared, &mut rx_frame, 1, 0, 2);
        assert_eq!(err, Err(NvStatus(0x65)));
        assert_eq!(host.spun_us, 7 * 1 + 30 * 5);
        assert_eq!(host.sleeps, 20);

        // Full 6 s default deadline with a coarse 100 ms mock clock step enters Sleep and expires.
        let mut host6 = Mock580Host::with_clock(100_000_000);
        let mut client6 = Gsp580RpcClient::new(0, 0, 8, RPC_WAIT_TIMEOUT_US);
        let err6 = client6.free(&mut host6, &mut shared, &mut rx_frame, 1, 0, 2);
        assert_eq!(err6, Err(NvStatus(0x65)));
        assert_eq!(host6.spun_us, 0);
        assert_eq!(host6.sleeps, 59);
    }

    #[test]
    fn rpc_wait_times_out_while_gsp_floods_events_without_replying() {
        for with_clock in [false, true] {
            let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
            let mut peer = MockGspPeer::init_shared(&mut shared);
            for i in 0..40u32 {
                peer.push_stat_record(&mut shared, 0x1003, i, 0, 0, &[0u8; 32]);
            }
            // Without a clock each popped record counts 1 us; with one, each clock read 1 ms.
            let (mut host, timeout_us) = if with_clock {
                (Mock580Host::with_clock(1_000_000), 5_000)
            } else {
                (Mock580Host::new(), 20)
            };
            let mut client = Gsp580RpcClient::new(0, 0, 7, timeout_us);
            let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];
            let err = client.free(&mut host, &mut shared, &mut rx_frame, 1, 0, 2);
            assert_eq!(err, Err(NvStatus(0x65)), "with_clock={with_clock}");
            // The wait gave up while events were still queued and never slept or spun.
            assert!(client.other_events_seen > 0 && client.other_events_seen < 40);
            assert_eq!(host.spun_us, 0);
            assert_eq!(host.sleeps, 0);
            // A reply queued behind the remaining events is still found by the next call.
            let next_seq = client.rpc_seq;
            peer.push_stat_record(&mut shared, func::FREE, next_seq, 0, 0, &[0u8; FREE_580_BYTES]);
            client.timeout_us = RPC_WAIT_TIMEOUT_US;
            let mut host = Mock580Host::new();
            assert_eq!(
                client.free(&mut host, &mut shared, &mut rx_frame, 1, 0, 3),
                Ok(NvStatus::OK)
            );
            assert_eq!(client.other_events_seen, 40);
        }
    }

    #[test]
    fn rpc_wait_returns_reply_that_is_already_queued_past_the_deadline() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let mut peer = MockGspPeer::init_shared(&mut shared);
        // The clock jumps 10 ms per read: the deadline has passed by the first check, but the
        // reply is already queued, so it wins (stock samples the timeout before draining).
        let mut host = Mock580Host::with_clock(10_000_000);
        let mut client = Gsp580RpcClient::new(0, 0, 9, 1_000);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];
        peer.push_stat_record(&mut shared, func::FREE, 9, 0, 0, &[0u8; FREE_580_BYTES]);
        assert_eq!(
            client.free(&mut host, &mut shared, &mut rx_frame, 1, 0, 2),
            Ok(NvStatus::OK)
        );
    }

    #[test]
    fn rpc_health_faults_only_after_consecutive_timeouts_or_queue_corruption() {
        let mut h = RpcHealth::new();
        // A single timeout (or a full command queue) is not fatal; a reply resets the count.
        assert!(!h.record(Err(NvStatus(0x65)), false));
        assert!(!h.record(Err(NvStatus(0x28)), false));
        assert_eq!(h.consecutive_timeouts, 2);
        assert!(!h.record(Ok(NvStatus(0x1f)), false));
        assert_eq!(h, RpcHealth::new());
        // Other transport errors neither count nor reset.
        assert!(!h.record(Err(NvStatus(0x65)), false));
        assert!(!h.record(Err(NvStatus(0x25)), false));
        assert!(!h.record(Err(NvStatus(0x65)), false));
        assert_eq!(h.consecutive_timeouts, 2);
        // The third back-to-back timeout is fatal, reported once.
        assert!(h.record(Err(NvStatus(0x65)), false));
        assert!(h.fatal);
        assert!(!h.record(Err(NvStatus(0x65)), false));
        assert!(!h.record(Ok(NvStatus::OK), false));
        assert!(h.fatal);
        h.reset();
        assert_eq!(h, RpcHealth::new());
        // A corrupt status queue is fatal at once.
        assert!(h.record(Err(NvStatus(0x25)), true));
        assert!(h.fatal);
    }

    #[test]
    fn corrupt_status_queue_read_pointer_sets_queue_corrupt() {
        let mut shared = vec![0u8; MSGQ_580_SHARED_BYTES];
        let _peer = MockGspPeer::init_shared(&mut shared);
        let mut host = Mock580Host::new();
        let mut client = Gsp580RpcClient::new(0, 0, 7, RPC_WAIT_TIMEOUT_US);
        let mut rx_frame = vec![0u8; MSGQ_580_ELEMENT_MAX_BYTES];
        // CPU read pointer of statQueue (cmdQueue rx header) past the element count.
        wr_u32_le(&mut shared, MSGQ_580_CMDQ_OFFSET + 0x20, 0xffff);
        assert!(!client.queue_corrupt);
        assert_eq!(
            client.free(&mut host, &mut shared, &mut rx_frame, 1, 0, 2),
            Err(NvStatus(0x25))
        );
        assert!(client.queue_corrupt);
        let mut h = RpcHealth::new();
        assert!(h.record(Err(NvStatus(0x25)), client.queue_corrupt));
    }
}
