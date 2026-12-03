//! Per-GPU immutable read-only GSP-RM control response cache (`NV_ESC_RM_CONTROL`, `0x2a`).
//!
//! Caches strictly allowlisted, flat inline-parameter hardware-static RM control replies
//! per GPU session so repeated `cuInit` / `cuCtxCreate` / `nvidia-smi` / multi-process
//! client opens avoid redundant GSP-RM RPC round-trips.
//!
//! Safety invariants:
//! - Every command in the allowlist is verified against 580.178.04 open headers
//!   (`src/common/sdk/nvidia/inc/ctrl/`) to have ZERO embedded user pointers and ONLY
//!   boot-immutable hardware/firmware facts (never clocks, thermals, power, utilization,
//!   ECC counters, free VRAM/BAR1 heap, active channels, compute mode, or P2P state).
//! - InfoList controls (`0x2080_0102`, `0x2080_0810`, `0x2080_1109`, `0x2080_1228`,
//!   `0x0080_1110`, `0x2080_1303`, `0x2080_1823`) are cached ONLY when EVERY requested
//!   index in the list is in a strictly verified static-index allowlist.
//! - Callers MUST execute `server::user_control_access` (privilege/internal checks) and
//!   client/object ownership validation BEFORE consulting this cache.
//! - Object class (`obj_class`) must match `cmd >> 16`.
//! - Entries are keyed on `(gpu_id, cmd, param_len, req_hash)` PLUS exact byte-for-byte
//!   equality of canonicalized request input fields (never relying on hash alone, and
//!   ignoring uninitialized caller output bytes).
//! - Unused tail bytes of variable-length replies are sanitized so uninitialized caller
//!   stack bytes are never leaked across processes.
//! - `purge_gpu(gpu_id)` / `clear()` run on every GPU teardown / unload path so cached
//!   data never outlives a GSP-RM session.
//! - Designed for heap allocation via `nv_rs_clock_store_alloc` (`kvzalloc`): zero `.bss`
//!   bloat, all-zero valid initial state, and byte-wise `black_box` copies so kernel
//!   objects emit no `memcpy`/`memset`/SIMD/GOT relocations and stay well under the
//!   1024-byte stack limit.

/// Number of regular slots (up to `MAX_REGULAR_RESP_BYTES` per reply).
pub const REGULAR_SLOTS: usize = 256;
/// Number of large slots (for `NV2080_CTRL_CMD_GR_GET_GLOBAL_SM_ORDER`, ~9-10 KiB).
pub const LARGE_SLOTS: usize = 16;
/// Maximum canonicalized input key length for regular slots (covers 128 InfoList indices).
pub const MAX_KEY_BYTES: usize = 544;
/// Maximum canonicalized input key length for large slots (`grRouteInfo` = 16 B).
pub const MAX_LARGE_KEY_BYTES: usize = 16;
/// Maximum parameter buffer size for regular slots (`NV2080_CTRL_FIFO_GET_INFO_PARAMS` = 2056 B).
pub const MAX_REGULAR_RESP_BYTES: usize = 2064;
/// Maximum parameter buffer size for large slots (`GR_GET_GLOBAL_SM_ORDER`: 9240 B on 580, 10264 B on 615).
pub const MAX_LARGE_RESP_BYTES: usize = 10400;

// Verified immutable allowlisted control IDs (580.178.04 open headers).
pub const CMD_DEV_GPU_GET_NUM_SUBDEVICES: u32 = 0x0080_0280;
pub const CMD_DEV_GPU_GET_VIRTUALIZATION_MODE: u32 = 0x0080_0289;
pub const CMD_DEV_GPU_GET_CLASSLIST_V2: u32 = 0x0080_0292;
pub const CMD_DEV_GR_GET_CAPS_V2: u32 = 0x0080_1109;
pub const CMD_DEV_GR_GET_INFO_V2: u32 = 0x0080_1110;
pub const CMD_DEV_FB_GET_CAPS_V2: u32 = 0x0080_1307;
pub const CMD_DEV_HOST_GET_CAPS_V2: u32 = 0x0080_1402;
pub const CMD_DEV_FIFO_GET_CAPS_V2: u32 = 0x0080_1713;
pub const CMD_DEV_MSENC_GET_CAPS_V2: u32 = 0x0080_1b02;
pub const CMD_DEV_BSP_GET_CAPS_V2: u32 = 0x0080_1c02;

pub const CMD_SUBDEV_GPU_GET_INFO_V2: u32 = 0x2080_0102;
pub const CMD_SUBDEV_GPU_GET_NAME_STRING: u32 = 0x2080_0110;
pub const CMD_SUBDEV_GPU_GET_SHORT_NAME_STRING: u32 = 0x2080_0111;
pub const CMD_SUBDEV_GPU_GET_SIMULATION_INFO: u32 = 0x2080_0119;
pub const CMD_SUBDEV_GPU_GET_OEM_BOARD_INFO: u32 = 0x2080_013f;
pub const CMD_SUBDEV_GPU_GET_ID: u32 = 0x2080_0142;
pub const CMD_SUBDEV_GPU_GET_GID_INFO: u32 = 0x2080_014a;
pub const CMD_SUBDEV_GPU_GET_INFOROM_IMAGE_VERSION: u32 = 0x2080_0156;
pub const CMD_SUBDEV_GPU_GET_OEM_INFO: u32 = 0x2080_0169;
pub const CMD_SUBDEV_GPU_GET_ENGINES_V2: u32 = 0x2080_0170;
pub const CMD_SUBDEV_GPU_GET_VMMU_SEGMENT_SIZE: u32 = 0x2080_017e;
pub const CMD_SUBDEV_GPU_GET_SKYLINE_INFO: u32 = 0x2080_019f;
pub const CMD_SUBDEV_GPU_GET_CHIP_DETAILS: u32 = 0x2080_01a4;
pub const CMD_SUBDEV_GPU_GET_FIRST_ASYNC_CE_IDX: u32 = 0x2080_01e6;
pub const CMD_SUBDEV_BIOS_GET_INFO_V2: u32 = 0x2080_0810;
pub const CMD_SUBDEV_FIFO_GET_INFO: u32 = 0x2080_1109;
pub const CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER: u32 = 0x2080_121b;
pub const CMD_SUBDEV_GR_GET_CAPS_V2: u32 = 0x2080_1227;
pub const CMD_SUBDEV_GR_GET_INFO_V2: u32 = 0x2080_1228;
pub const CMD_SUBDEV_GR_GET_GPC_MASK: u32 = 0x2080_122a;
pub const CMD_SUBDEV_GR_GET_TPC_MASK: u32 = 0x2080_122b;
pub const CMD_SUBDEV_FB_GET_INFO_V2: u32 = 0x2080_1303;
pub const CMD_SUBDEV_FB_GET_SEMAPHORE_SURFACE_LAYOUT: u32 = 0x2080_1352;
pub const CMD_SUBDEV_MC_GET_ARCH_INFO: u32 = 0x2080_1701;
pub const CMD_SUBDEV_BUS_GET_INFO_V2: u32 = 0x2080_1823;
pub const CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS: u32 = 0x2080_182a;
pub const CMD_SUBDEV_BUS_GET_PCIE_CPL_ATOMICS_CAPS: u32 = 0x2080_1830;
pub const CMD_SUBDEV_CE_GET_CE_PCE_MASK: u32 = 0x2080_2a02;
pub const CMD_SUBDEV_CE_GET_CAPS_V2: u32 = 0x2080_2a03;
pub const CMD_SUBDEV_CE_GET_ALL_CAPS: u32 = 0x2080_2a0a;
pub const CMD_SUBDEV_CE_GET_LCE_SHIM_INFO: u32 = 0x2080_2a0c;
pub const CMD_SUBDEV_GSP_GET_FEATURES: u32 = 0x2080_3601;
pub const CMD_MASTER_GET_VF_ERROR_CONT_INTR_MASK: u32 = 0x90e6_0102;

/// Compact token returned on a cacheable miss so `store_prepared` can commit the
/// pre-call canonical request key paired with the post-RPC reply bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparedKey {
    gpu_id: u32,
    cmd: u32,
    param_len: u16,
    key_len: u16,
    is_large: bool,
    is_info_list: bool,
    info_count: u16,
    req_hash: u64,
}

/// Outcome of `GspCtrlCache::lookup_or_prepare`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookupResult {
    /// Command is not allowlisted, carries dynamic indices/inputs, mismatches class,
    /// or exceeds size limits. Caller forwards normally without storing.
    Bypass,
    /// Cache hit: `params` has been populated with the cached reply.
    Hit,
    /// Cacheable miss: caller forwards to GSP-RM and on `NvStatus::OK` calls
    /// `store_prepared(token, params)`.
    Miss(PreparedKey),
}

/// Diagnostic counters for unit tests and telemetry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub inserts: u64,
    pub evictions: u64,
    pub used_regular: usize,
    pub used_large: usize,
}

struct RegularEntry {
    used: bool,
    gpu_id: u32,
    cmd: u32,
    param_len: u16,
    key_len: u16,
    req_hash: u64,
    last_used: u64,
    key: [u8; MAX_KEY_BYTES],
    resp: [u8; MAX_REGULAR_RESP_BYTES],
}

struct LargeEntry {
    used: bool,
    gpu_id: u32,
    cmd: u32,
    param_len: u16,
    key_len: u16,
    req_hash: u64,
    last_used: u64,
    key: [u8; MAX_LARGE_KEY_BYTES],
    resp: [u8; MAX_LARGE_RESP_BYTES],
}

/// Per-GPU immutable RM control cache. All-zero memory (`kvzalloc`) is a valid empty cache
/// for gsp_abi=580.
pub struct GspCtrlCache {
    clock: u64,
    hits: u64,
    misses: u64,
    inserts: u64,
    evictions: u64,
    scratch_valid: bool,
    scratch_gpu_id: u32,
    scratch_cmd: u32,
    scratch_param_len: u16,
    scratch_key_len: u16,
    scratch_hash: u64,
    scratch_key: [u8; MAX_KEY_BYTES],
    /// Replies come from 615.71.09 GSP-RM ([`GspCtrlCache::set_abi_615`]): the one layout the
    /// reply sanitizer cannot tell apart by size is `MSENC_GET_CAPS_V2` (12 bytes on both).
    abi_615: bool,
    regular: [RegularEntry; REGULAR_SLOTS],
    large: [LargeEntry; LARGE_SLOTS],
}

#[inline]
fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn wr_u32(buf: &mut [u8], off: usize, val: u32) {
    let b = val.to_le_bytes();
    buf[off] = b[0];
    buf[off + 1] = b[1];
    buf[off + 2] = b[2];
    buf[off + 3] = b[3];
}

#[inline]
fn copy_bytes(dst: &mut [u8], src: &[u8], len: usize) {
    let mut i = 0usize;
    while i < len {
        dst[i] = core::hint::black_box(src[i]);
        i += 1;
    }
}

#[inline]
fn zero_bytes(dst: &mut [u8], start: usize, end: usize) {
    let mut i = start;
    while i < end {
        dst[i] = core::hint::black_box(0u8);
        i += 1;
    }
}

#[inline]
fn eq_bytes(a: &[u8], b: &[u8], len: usize) -> bool {
    let mut i = 0usize;
    while i < len {
        if core::hint::black_box(a[i]) != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[inline]
fn fnv1a_u32(mut h: u64, v: u32) -> u64 {
    let b = v.to_le_bytes();
    let mut i = 0usize;
    while i < 4 {
        h ^= u64::from(b[i]);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h
}

#[inline]
fn hash_request(gpu_id: u32, cmd: u32, param_len: u16, key: &[u8], key_len: usize) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    h = fnv1a_u32(h, gpu_id);
    h = fnv1a_u32(h, cmd);
    h = fnv1a_u32(h, (u32::from(param_len) << 16) | u32::from(key_len as u16));
    let mut i = 0usize;
    while i < key_len {
        h ^= u64::from(key[i]);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h
}

/// Returns `true` if `cmd` is in the strictly verified immutable hardware-fact allowlist.
/// Note: InfoList commands and conditionally-cacheable controls also undergo input
/// validation in `canonicalize_into` before any cache lookup or insertion.
pub const fn is_allowlisted_cmd(cmd: u32) -> bool {
    matches!(
        cmd,
        CMD_DEV_GPU_GET_NUM_SUBDEVICES
            | CMD_DEV_GPU_GET_VIRTUALIZATION_MODE
            | CMD_DEV_GPU_GET_CLASSLIST_V2
            | CMD_DEV_GR_GET_CAPS_V2
            | CMD_DEV_GR_GET_INFO_V2
            | CMD_DEV_FB_GET_CAPS_V2
            | CMD_DEV_HOST_GET_CAPS_V2
            | CMD_DEV_FIFO_GET_CAPS_V2
            | CMD_DEV_MSENC_GET_CAPS_V2
            | CMD_DEV_BSP_GET_CAPS_V2
            | CMD_SUBDEV_GPU_GET_INFO_V2
            | CMD_SUBDEV_GPU_GET_NAME_STRING
            | CMD_SUBDEV_GPU_GET_SHORT_NAME_STRING
            | CMD_SUBDEV_GPU_GET_SIMULATION_INFO
            | CMD_SUBDEV_GPU_GET_OEM_BOARD_INFO
            | CMD_SUBDEV_GPU_GET_ID
            | CMD_SUBDEV_GPU_GET_GID_INFO
            | CMD_SUBDEV_GPU_GET_INFOROM_IMAGE_VERSION
            | CMD_SUBDEV_GPU_GET_OEM_INFO
            | CMD_SUBDEV_GPU_GET_ENGINES_V2
            | CMD_SUBDEV_GPU_GET_VMMU_SEGMENT_SIZE
            | CMD_SUBDEV_GPU_GET_SKYLINE_INFO
            | CMD_SUBDEV_GPU_GET_CHIP_DETAILS
            | CMD_SUBDEV_GPU_GET_FIRST_ASYNC_CE_IDX
            | CMD_SUBDEV_BIOS_GET_INFO_V2
            | CMD_SUBDEV_FIFO_GET_INFO
            | CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER
            | CMD_SUBDEV_GR_GET_CAPS_V2
            | CMD_SUBDEV_GR_GET_INFO_V2
            | CMD_SUBDEV_GR_GET_GPC_MASK
            | CMD_SUBDEV_GR_GET_TPC_MASK
            | CMD_SUBDEV_FB_GET_INFO_V2
            | CMD_SUBDEV_FB_GET_SEMAPHORE_SURFACE_LAYOUT
            | CMD_SUBDEV_MC_GET_ARCH_INFO
            | CMD_SUBDEV_BUS_GET_INFO_V2
            | CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS
            | CMD_SUBDEV_BUS_GET_PCIE_CPL_ATOMICS_CAPS
            | CMD_SUBDEV_CE_GET_CE_PCE_MASK
            | CMD_SUBDEV_CE_GET_CAPS_V2
            | CMD_SUBDEV_CE_GET_ALL_CAPS
            | CMD_SUBDEV_CE_GET_LCE_SHIM_INFO
            | CMD_SUBDEV_GSP_GET_FEATURES
            | CMD_MASTER_GET_VF_ERROR_CONT_INTR_MASK
    )
}

/// Static indices of `NV2080_CTRL_CMD_GPU_GET_INFO_V2` (`0x2080_0102`), verified against
/// `ctrl2080gpu.h`, `subdevice_ctrl_gpu_kernel.c`, and `rmapi_cache.c`. Excludes
/// `NVSWITCH_PROXY_DETECTED` (`0x28`), `GPU_SMC_MODE` (`0x2a`),
/// `NVENC_STATS_REPORTING_STATE` (`0x31`), and any unlisted/closed index.
pub const fn is_static_gpu_info_index(index: u32) -> bool {
    matches!(
        index,
        0x01 // ECID_LO32
            | 0x02 // ECID_HI32
            | 0x04 // MINOR_REVISION_EXT
            | 0x12 // NETLIST_REV0
            | 0x13 // NETLIST_REV1
            | 0x1b // ECID_EXTENDED
            | 0x1f // SYSMEM_ACCESS
            | 0x22 // GEMINI_BOARD
            | 0x25 // SURPRISE_REMOVAL_POSSIBLE
            | 0x27 // GLOBAL_POISON_FUSE_ENABLED
            | 0x29 // GPU_SR_SUPPORT
            | 0x2b // SPLIT_VAS_MGMT_SERVER_CLIENT_RM
            | 0x2c // GPU_SM_VERSION
            | 0x2d // GPU_FLA_CAPABILITY
            | 0x2f // PER_RUNLIST_CHANNEL_RAM
            | 0x30 // GPU_ATS_CAPABILITY
            | 0x33 // 4K_PAGE_ISOLATION_REQUIRED
            | 0x34 // DISPLAY_ENABLED
            | 0x35 // MOBILE_CONFIG_ENABLED
            | 0x36 // GPU_PROFILING_CAPABILITY
            | 0x37 // GPU_DEBUGGING_CAPABILITY
            | 0x3a // GPU_LOCAL_EGM_CAPABILITY
            | 0x3b // GPU_SELF_HOSTED_CAPABILITY
            | 0x3c // CMP_SKU
            | 0x3d // DMABUF_CAPABILITY
            | 0x3f // IS_RESETLESS_MIG_SUPPORTED
            | 0x41 // IS_LOCALIZATION_SUPPORTED
            | 0x42 // GPU_NON_PASID_ATS_CAPABILITY
            | 0x43 // GPU_FLA_SYSMEM_CAPABILITY (615.71.09)
            | 0x44 // COHERENT_GPU_MEMORY_MODE
            | 0x45 // COMPR_BIT_BACKING_COPY_TYPE
            | 0x46 // CPU_COHERENT_CACHING_GPU_MEMORY_CAPABILITY (615.71.09)
            | 0x47 // GPU_COHERENT_CACHING_CPU_MEMORY_CAPABILITY (615.71.09)
    )
}

/// Static indices of `NV2080_CTRL_CMD_BIOS_GET_INFO_V2` (`0x2080_0810`), verified against
/// `ctrl2080bios.h` and `rmapi_cache.c`.
pub const fn is_static_bios_info_index(index: u32) -> bool {
    matches!(
        index,
        0x00 // REVISION
            | 0x01 // OEM_REVISION
    )
}

/// Static indices of `NV2080_CTRL_CMD_FIFO_GET_INFO` (`0x2080_1109`), verified against
/// `ctrl2080fifo.h` and `rmapi_cache.c`. Excludes `DEFAULT_CHANNEL_TIMESLICE` (`0x05`),
/// `CHANNEL_GROUPS_IN_USE` (`0x06`), and `CHANNEL_GROUPS_IN_USE_PER_ENGINE` (`0x09`).
pub const fn is_static_fifo_info_index(index: u32) -> bool {
    matches!(
        index,
        0x00 // INSTANCE_TOTAL
            | 0x01 // MAX_CHANNEL_GROUPS
            | 0x02 // MAX_CHANNELS_PER_GROUP
            | 0x03 // MAX_SUBCONTEXT_PER_GROUP
            | 0x04 // BAR1_USERD_START_OFFSET
            | 0x07 // IS_PER_RUNLIST_CHANNEL_RAM_SUPPORTED
            | 0x08 // MAX_CHANNEL_GROUPS_PER_ENGINE
            | 0x0a // MAX_LOWER_SUBCONTEXT
    )
}

/// Static indices of `NV2080_CTRL_CMD_GR_GET_INFO_V2` (`0x2080_1228`) and
/// `NV0080_CTRL_CMD_GR_GET_INFO_V2` (`0x0080_1110`), verified against `ctrl0080gr.h` and
/// `_kgraphicsCtrlCmdGrGetInfoV2` (reads strictly from `KGRAPHICS_STATIC_INFO`).
pub const fn is_static_gr_info_index(index: u32) -> bool {
    index <= 0x3e
}

/// Static indices of `NV2080_CTRL_CMD_FB_GET_INFO_V2` (`0x2080_1303`), verified against
/// `ctrl2080fb.h` and `_kmemsysGetFbInfos`. Excludes ALL dynamic heap/free/BAR1-avail/
/// offline/protected-free indices (`0x03`, `0x09`, `0x0a`, `0x11`..=`0x13`, `0x15`,
/// `0x16` HEAP_FREE, `0x18`, `0x1d` BAR1_AVAIL, `0x1e`, `0x1f`, `0x20` USABLE_RAM_SIZE,
/// `0x26`, `0x27` HEAP_OFFLINE_SIZE, `0x29`, `0x2a`, `0x30`..=`0x34`, `0x39`).
pub const fn is_static_fb_info_index(index: u32) -> bool {
    matches!(
        index,
        0x01 // COMPRESSION_SIZE
            | 0x02 // DRAM_PAGE_STRIDE
            | 0x04 // PARTITION_COUNT
            | 0x05 // BAR1_SIZE
            | 0x06 // BANK_SWIZZLE_ALIGNMENT
            | 0x07 // RAM_SIZE
            | 0x08 // TOTAL_RAM_SIZE
            | 0x0b // BUS_WIDTH
            | 0x0c // RAM_CFG
            | 0x0d // RAM_TYPE
            | 0x0e // BANK_COUNT
            | 0x14 // PARTITION_MASK
            | 0x17 // RAM_LOCATION
            | 0x19 // FBP_COUNT
            | 0x1a // FBP_MASK
            | 0x1b // L2CACHE_SIZE
            | 0x1c // MEMORYINFO_VENDOR_ID
            | 0x21 // TRAINIG_2T
            | 0x22 // LTC_COUNT
            | 0x23 // LTS_COUNT
            | 0x24 // L2CACHE_ONLY_MODE
            | 0x25 // PSEUDO_CHANNEL_MODE
            | 0x28 // 1TO1_COMPTAG_ENABLED
            | 0x2b // LTC_MASK
            | 0x2f // FORCED_BAR1_64KB_MAPPING_ENABLED
            | 0x35 // ECC_STATUS_SIZE
            | 0x36 // IS_ZERO_FB
            | 0x37 // PARTITION_MASK_1
            | 0x38 // LTC_MASK_1
            | 0x3a // COHERENCE_INFO
            | 0x3b // NUMA_NODE_ID
            | 0x3c // PARTITION_MASK_2 (615.71.09)
            | 0x3d // PARTITION_MASK_3 (615.71.09)
            | 0x3e // LTC_MASK_2 (615.71.09)
            | 0x3f // LTC_MASK_3 (615.71.09)
            | 0x40 // LTC_MASK_4 (615.71.09)
            | 0x41 // LTC_MASK_5 (615.71.09)
            | 0x42 // LTC_MASK_6 (615.71.09)
            | 0x43 // LTC_MASK_7 (615.71.09); 0x44 HEAP_RECLAIMABLE is dynamic and excluded
    )
}

/// Static indices of `NV2080_CTRL_CMD_BUS_GET_INFO_V2` (`0x2080_1823`), verified against
/// `ctrl2080bus.h`, `kern_bus_ctrl.c`, and `rmapi_cache.c`. Excludes ALL dynamic PCIe
/// link status/speed/ASPM/AER/error counters and ALL `*_CLEAR` indices with write side
/// effects (`0x07`..=`0x0a`, `0x11`..=`0x12`, `0x14`..=`0x15`, `0x17`..=`0x2b`, `0x2d`,
/// `0x2f`, `0x30`, `0x31`).
pub const fn is_static_bus_info_index(index: u32) -> bool {
    matches!(
        index,
        0x00 // TYPE
            | 0x01 // INTLINE
            | 0x02 // CAPS
            | 0x03 // PCIE_GPU_LINK_CAPS
            | 0x04 // PCIE_ROOT_LINK_CAPS
            | 0x05 // PCIE_UPSTREAM_LINK_CAPS
            | 0x06 // PCIE_DOWNSTREAM_LINK_CAPS
            | 0x0b // COHERENT_DMA_FLAGS
            | 0x0c // NONCOHERENT_DMA_FLAGS
            | 0x0d // GPU_GART_SIZE
            | 0x0e // GPU_GART_FLAGS
            | 0x0f // BUS_NUMBER
            | 0x10 // DEVICE_NUMBER
            | 0x13 // INTERFACE_TYPE
            | 0x16 // PCIE_BOARD_LINK_CAPS
            | 0x2c // DOMAIN_NUMBER
            | 0x2e // GPU_INTERFACE_TYPE
            | 0x32 // GPU_GART_SIZE_HI
            | 0x33 // SYSMEM_CONNECTION_TYPE
    )
}

#[derive(Clone, Copy)]
struct KeySpec {
    key_len: u16,
    is_large: bool,
    is_info_list: bool,
    info_count: u16,
}

/// Extracts canonical 16-byte `NV0080_CTRL_GR_ROUTE_INFO` (`flags: u32, pad: u32, route: u64`):
/// - Rejects `TYPE_CHANNEL` (`(flags & 3) == 2`) because channel handles are client-local.
/// - Always zeroes the 4-byte struct padding (`+4..+8`).
/// - Zeroes ignored `route` (`+8..+16`) when `TYPE_NONE` (`(flags & 3) == 0`).
#[inline]
fn canonicalize_gr_route_info(
    params: &[u8],
    off: usize,
    out_key: &mut [u8],
    key_off: usize,
) -> bool {
    if off + 16 > params.len() || key_off + 16 > out_key.len() {
        return false;
    }
    let flags = rd_u32(params, off);
    if (flags & 0x3) == 0x2 {
        return false;
    }
    wr_u32(out_key, key_off, flags);
    wr_u32(out_key, key_off + 4, 0);
    if (flags & 0x3) == 0x0 {
        zero_bytes(out_key, key_off + 8, key_off + 16);
    } else {
        copy_bytes(
            &mut out_key[key_off + 8..key_off + 16],
            &params[off + 8..off + 16],
            8,
        );
    }
    true
}

/// Scrubs `NV0080_CTRL_GR_ROUTE_INFO` padding (`+4..+8`) and ignored `route` (`+8..+16` when
/// `TYPE_NONE`) in-place so caller stack garbage cannot reach GSP-RM or populate the cache.
#[inline]
fn scrub_gr_route_info(buf: &mut [u8], off: usize) {
    if off + 16 <= buf.len() {
        zero_bytes(buf, off + 4, off + 8);
        if (rd_u32(buf, off) & 0x3) == 0x0 {
            zero_bytes(buf, off + 8, off + 16);
        }
    }
}

#[inline(never)]
fn canonicalize_info_list(
    cmd: u32,
    params: &[u8],
    max_entries: usize,
    extra_off: usize,
    extra_len: usize,
    extra_is_gr_route: bool,
    out_key: &mut [u8; MAX_KEY_BYTES],
) -> Option<KeySpec> {
    if params.len() < 12 || params.len() > MAX_REGULAR_RESP_BYTES {
        return None;
    }
    let count = rd_u32(params, 0) as usize;
    if count == 0 || count > max_entries {
        return None;
    }
    let list_end = 4usize.checked_add(count.checked_mul(8)?)?;
    if list_end > params.len() {
        return None;
    }
    if extra_len > 0 && extra_off.checked_add(extra_len)? > params.len() {
        return None;
    }
    let key_len = 4usize.checked_add(extra_len)?.checked_add(count.checked_mul(4)?)?;
    if key_len > MAX_KEY_BYTES {
        return None;
    }
    wr_u32(out_key, 0, count as u32);
    if extra_is_gr_route {
        if !canonicalize_gr_route_info(params, extra_off, out_key, 4) {
            return None;
        }
    } else if extra_len > 0 {
        copy_bytes(
            &mut out_key[4..4 + extra_len],
            &params[extra_off..extra_off + extra_len],
            extra_len,
        );
    }
    let base = 4 + extra_len;
    let mut i = 0usize;
    while i < count {
        let idx = rd_u32(params, 4 + i * 8);
        let ok = match cmd {
            CMD_SUBDEV_GPU_GET_INFO_V2 => is_static_gpu_info_index(idx),
            CMD_SUBDEV_BIOS_GET_INFO_V2 => is_static_bios_info_index(idx),
            CMD_SUBDEV_FIFO_GET_INFO => is_static_fifo_info_index(idx),
            CMD_SUBDEV_GR_GET_INFO_V2 | CMD_DEV_GR_GET_INFO_V2 => is_static_gr_info_index(idx),
            CMD_SUBDEV_FB_GET_INFO_V2 => is_static_fb_info_index(idx),
            CMD_SUBDEV_BUS_GET_INFO_V2 => is_static_bus_info_index(idx),
            _ => false,
        };
        if !ok {
            return None;
        }
        wr_u32(out_key, base + i * 4, idx);
        i += 1;
    }
    Some(KeySpec {
        key_len: key_len as u16,
        is_large: false,
        is_info_list: true,
        info_count: count as u16,
    })
}

/// Validates allowlist membership, object class, parameter size, and input fields, and
/// extracts the canonical input-only key into `out_key`.
#[inline(never)]
fn canonicalize_into(
    obj_class: u32,
    cmd: u32,
    params: &[u8],
    out_key: &mut [u8; MAX_KEY_BYTES],
) -> Option<KeySpec> {
    if obj_class != (cmd >> 16) || params.is_empty() || params.len() > MAX_LARGE_RESP_BYTES {
        return None;
    }
    // Large slot: NV2080_CTRL_CMD_GR_GET_GLOBAL_SM_ORDER (9240 B on 580, 10264 B on 615).
    if cmd == CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER {
        if params.len() != 9240 && params.len() != 10264 {
            return None;
        }
        let route_off = params.len() - MAX_LARGE_KEY_BYTES;
        if !canonicalize_gr_route_info(params, route_off, out_key, 0) {
            return None;
        }
        return Some(KeySpec {
            key_len: MAX_LARGE_KEY_BYTES as u16,
            is_large: true,
            is_info_list: false,
            info_count: 0,
        });
    }
    if params.len() > MAX_REGULAR_RESP_BYTES {
        return None;
    }

    match cmd {
        // Group A: Pure output-only immutable hardware facts (0 input bytes).
        CMD_DEV_GPU_GET_NUM_SUBDEVICES if params.len() >= 4 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_DEV_GPU_GET_VIRTUALIZATION_MODE if params.len() >= 8 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_DEV_GPU_GET_CLASSLIST_V2 if params.len() >= 804 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_DEV_FB_GET_CAPS_V2 if params.len() >= 3 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_DEV_HOST_GET_CAPS_V2 if params.len() >= 3 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_DEV_FIFO_GET_CAPS_V2 if params.len() >= 2 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_SHORT_NAME_STRING if params.len() >= 64 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_SIMULATION_INFO if params.len() >= 4 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_OEM_BOARD_INFO if params.len() >= 136 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_ID if params.len() >= 4 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_INFOROM_IMAGE_VERSION if params.len() >= 16 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_OEM_INFO if params.len() == 504 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_ENGINES_V2 if params.len() >= 340 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_VMMU_SEGMENT_SIZE if params.len() >= 8 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_SKYLINE_INFO if params.len() >= 220 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_CHIP_DETAILS if params.len() >= 16 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GPU_GET_FIRST_ASYNC_CE_IDX if params.len() >= 4 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_FB_GET_SEMAPHORE_SURFACE_LAYOUT if params.len() >= 32 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_MC_GET_ARCH_INFO if params.len() >= 16 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_BUS_GET_PCIE_CPL_ATOMICS_CAPS if params.len() >= 4 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_CE_GET_ALL_CAPS if params.len() >= 136 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_SUBDEV_GSP_GET_FEATURES if params.len() >= 72 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),
        CMD_MASTER_GET_VF_ERROR_CONT_INTR_MASK if params.len() >= 8 => Some(KeySpec {
            key_len: 0, is_large: false, is_info_list: false, info_count: 0,
        }),

        // Group B: Fixed-input immutable hardware controls.
        CMD_DEV_GR_GET_CAPS_V2 | CMD_SUBDEV_GR_GET_CAPS_V2 => {
            // bCapsPopulated@40 is IN/OUT: stock leaves capsTbl untouched when != 0.
            if params.len() < 48 || params[40] != 0 {
                return None;
            }
            if !canonicalize_gr_route_info(params, 24, out_key, 0) {
                return None;
            }
            out_key[16] = 0;
            Some(KeySpec {
                key_len: 17, is_large: false, is_info_list: false, info_count: 0,
            })
        }
        CMD_DEV_MSENC_GET_CAPS_V2 | CMD_DEV_BSP_GET_CAPS_V2 => {
            if params.len() < 12 {
                return None;
            }
            copy_bytes(out_key, &params[8..12], 4);
            Some(KeySpec {
                key_len: 4, is_large: false, is_info_list: false, info_count: 0,
            })
        }
        CMD_SUBDEV_GPU_GET_NAME_STRING => {
            if params.len() < 68 {
                return None;
            }
            copy_bytes(out_key, &params[0..4], 4);
            Some(KeySpec {
                key_len: 4, is_large: false, is_info_list: false, info_count: 0,
            })
        }
        CMD_SUBDEV_GPU_GET_GID_INFO => {
            if params.len() < 268 {
                return None;
            }
            copy_bytes(out_key, &params[0..8], 8);
            Some(KeySpec {
                key_len: 8, is_large: false, is_info_list: false, info_count: 0,
            })
        }
        CMD_SUBDEV_GR_GET_GPC_MASK => {
            if params.len() < 24 || !canonicalize_gr_route_info(params, 0, out_key, 0) {
                return None;
            }
            Some(KeySpec {
                key_len: 16, is_large: false, is_info_list: false, info_count: 0,
            })
        }
        CMD_SUBDEV_GR_GET_TPC_MASK => {
            if params.len() < 24 || !canonicalize_gr_route_info(params, 0, out_key, 0) {
                return None;
            }
            copy_bytes(&mut out_key[16..20], &params[16..20], 4);
            Some(KeySpec {
                key_len: 20, is_large: false, is_info_list: false, info_count: 0,
            })
        }
        CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS => {
            // Only cache CAPTYPE_SYSMEM (0); never cache CAPTYPE_P2P (2).
            // dbdf@4..8 is used ONLY for CAPTYPE_P2P (ctrl2080bus.h:1264), so exclude and scrub it.
            if params.len() < 112 || rd_u32(params, 0) != 0 {
                return None;
            }
            wr_u32(out_key, 0, 0);
            Some(KeySpec {
                key_len: 4, is_large: false, is_info_list: false, info_count: 0,
            })
        }
        CMD_SUBDEV_CE_GET_CE_PCE_MASK | CMD_SUBDEV_CE_GET_CAPS_V2 => {
            if params.len() < 8 {
                return None;
            }
            copy_bytes(out_key, &params[0..4], 4);
            Some(KeySpec {
                key_len: 4, is_large: false, is_info_list: false, info_count: 0,
            })
        }
        CMD_SUBDEV_CE_GET_LCE_SHIM_INFO => {
            if params.len() < 12 {
                return None;
            }
            copy_bytes(out_key, &params[0..4], 4);
            Some(KeySpec {
                key_len: 4, is_large: false, is_info_list: false, info_count: 0,
            })
        }

        // Group C: Strictly index-validated InfoLists.
        CMD_SUBDEV_GPU_GET_INFO_V2 => canonicalize_info_list(cmd, params, 72, 0, 0, false, out_key),
        CMD_SUBDEV_BIOS_GET_INFO_V2 => canonicalize_info_list(cmd, params, 15, 0, 0, false, out_key),
        CMD_SUBDEV_FIFO_GET_INFO => {
            if params.len() != 2056 {
                return None;
            }
            canonicalize_info_list(cmd, params, 128, 2052, 4, false, out_key)
        }
        CMD_SUBDEV_GR_GET_INFO_V2 | CMD_DEV_GR_GET_INFO_V2 => match params.len() {
            488 => canonicalize_info_list(cmd, params, 58, 472, 16, true, out_key),
            528 => canonicalize_info_list(cmd, params, 63, 512, 16, true, out_key),
            _ => None,
        },
        CMD_SUBDEV_FB_GET_INFO_V2 => canonicalize_info_list(cmd, params, 128, 0, 0, false, out_key),
        CMD_SUBDEV_BUS_GET_INFO_V2 => canonicalize_info_list(cmd, params, 52, 0, 0, false, out_key),

        _ => None,
    }
}

#[inline]
fn zero_cstr_tail(buf: &mut [u8], start: usize, end: usize) {
    let lim = end.min(buf.len());
    let mut i = start;
    while i < lim {
        if buf[i] == 0 {
            zero_bytes(buf, i + 1, lim);
            return;
        }
        i += 1;
    }
}

#[inline]
fn zero_utf16_tail(buf: &mut [u8], start: usize, end: usize) {
    let lim = end.min(buf.len());
    let mut i = start;
    while i + 1 < lim {
        if buf[i] == 0 && buf[i + 1] == 0 {
            zero_bytes(buf, i + 2, lim);
            return;
        }
        i += 2;
    }
}

/// Zeroes every non-input byte of `params` on a cache miss BEFORE forwarding to GSP-RM so
/// uninitialized caller stack/heap padding, unused array slots, and output buffers from
/// Process A can never survive GSP-RM's partial write and leak into Process B's cached reply.
#[inline(never)]
fn scrub_request_non_input(cmd: u32, params: &mut [u8]) {
    let len = params.len();
    match cmd {
        // Group A: pure-OUT controls (0 input bytes) -> zero entire buffer.
        CMD_DEV_GPU_GET_NUM_SUBDEVICES
        | CMD_DEV_GPU_GET_VIRTUALIZATION_MODE
        | CMD_DEV_GPU_GET_CLASSLIST_V2
        | CMD_DEV_FB_GET_CAPS_V2
        | CMD_DEV_HOST_GET_CAPS_V2
        | CMD_DEV_FIFO_GET_CAPS_V2
        | CMD_SUBDEV_GPU_GET_SHORT_NAME_STRING
        | CMD_SUBDEV_GPU_GET_SIMULATION_INFO
        | CMD_SUBDEV_GPU_GET_OEM_BOARD_INFO
        | CMD_SUBDEV_GPU_GET_ID
        | CMD_SUBDEV_GPU_GET_INFOROM_IMAGE_VERSION
        | CMD_SUBDEV_GPU_GET_OEM_INFO
        | CMD_SUBDEV_GPU_GET_ENGINES_V2
        | CMD_SUBDEV_GPU_GET_VMMU_SEGMENT_SIZE
        | CMD_SUBDEV_GPU_GET_SKYLINE_INFO
        | CMD_SUBDEV_GPU_GET_CHIP_DETAILS
        | CMD_SUBDEV_GPU_GET_FIRST_ASYNC_CE_IDX
        | CMD_SUBDEV_FB_GET_SEMAPHORE_SURFACE_LAYOUT
        | CMD_SUBDEV_MC_GET_ARCH_INFO
        | CMD_SUBDEV_BUS_GET_PCIE_CPL_ATOMICS_CAPS
        | CMD_SUBDEV_CE_GET_ALL_CAPS
        | CMD_SUBDEV_GSP_GET_FEATURES
        | CMD_MASTER_GET_VF_ERROR_CONT_INTR_MASK => {
            zero_bytes(params, 0, len);
        }

        // Large slot: grRouteInfo occupies the final 16 bytes; everything before it is OUT.
        CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER if len >= MAX_LARGE_KEY_BYTES => {
            let route_off = len - MAX_LARGE_KEY_BYTES;
            zero_bytes(params, 0, route_off);
            scrub_gr_route_info(params, route_off);
        }

        // Group B: keep ONLY validated input fields, zero all OUT / padding / trailing bytes.
        CMD_DEV_GR_GET_CAPS_V2 | CMD_SUBDEV_GR_GET_CAPS_V2 if len >= 48 => {
            zero_bytes(params, 0, 24);
            scrub_gr_route_info(params, 24);
            zero_bytes(params, 40, len);
        }
        CMD_DEV_MSENC_GET_CAPS_V2 | CMD_DEV_BSP_GET_CAPS_V2 if len >= 12 => {
            zero_bytes(params, 0, 8);
            zero_bytes(params, 12, len);
        }
        CMD_SUBDEV_GPU_GET_NAME_STRING
        | CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS
        | CMD_SUBDEV_CE_GET_CE_PCE_MASK
        | CMD_SUBDEV_CE_GET_CAPS_V2
        | CMD_SUBDEV_CE_GET_LCE_SHIM_INFO
            if len >= 4 =>
        {
            zero_bytes(params, 4, len);
        }
        CMD_SUBDEV_GPU_GET_GID_INFO if len >= 8 => {
            zero_bytes(params, 8, len);
        }
        CMD_SUBDEV_GR_GET_GPC_MASK if len >= 24 => {
            scrub_gr_route_info(params, 0);
            zero_bytes(params, 16, len);
        }
        CMD_SUBDEV_GR_GET_TPC_MASK if len >= 24 => {
            scrub_gr_route_info(params, 0);
            zero_bytes(params, 20, len);
        }

        // Group C: InfoLists -> zero every .data output word, unused tail, and route padding.
        CMD_SUBDEV_GPU_GET_INFO_V2
        | CMD_SUBDEV_BIOS_GET_INFO_V2
        | CMD_SUBDEV_FB_GET_INFO_V2
        | CMD_SUBDEV_BUS_GET_INFO_V2
            if len >= 4 =>
        {
            let n = (rd_u32(params, 0) as usize).min((len - 4) / 8);
            let mut i = 0usize;
            while i < n {
                zero_bytes(params, 4 + i * 8 + 4, 4 + i * 8 + 8);
                i += 1;
            }
            zero_bytes(params, 4 + n * 8, len);
        }
        CMD_SUBDEV_FIFO_GET_INFO if len == 2056 => {
            let n = (rd_u32(params, 0) as usize).min(256);
            let mut i = 0usize;
            while i < n {
                zero_bytes(params, 4 + i * 8 + 4, 4 + i * 8 + 8);
                i += 1;
            }
            zero_bytes(params, 4 + n * 8, 2052);
        }
        CMD_SUBDEV_GR_GET_INFO_V2 | CMD_DEV_GR_GET_INFO_V2 if len == 488 => {
            let n = (rd_u32(params, 0) as usize).min(58);
            let mut i = 0usize;
            while i < n {
                zero_bytes(params, 4 + i * 8 + 4, 4 + i * 8 + 8);
                i += 1;
            }
            zero_bytes(params, 4 + n * 8, 472);
            scrub_gr_route_info(params, 472);
        }
        CMD_SUBDEV_GR_GET_INFO_V2 | CMD_DEV_GR_GET_INFO_V2 if len == 528 => {
            let n = (rd_u32(params, 0) as usize).min(63);
            let mut i = 0usize;
            while i < n {
                zero_bytes(params, 4 + i * 8 + 4, 4 + i * 8 + 8);
                i += 1;
            }
            zero_bytes(params, 4 + n * 8, 512);
            scrub_gr_route_info(params, 512);
        }
        _ => {}
    }
}

/// Defense-in-depth reply sanitizer run on BOTH regular and large cached replies: zeroes
/// struct padding, unused array tails, NUL-terminated string tails, and `grRouteInfo` padding.
/// `abi_615`: the reply came from 615.71.09 GSP-RM.
#[inline(never)]
fn sanitize_stored_reply(cmd: u32, param_len: usize, buf: &mut [u8], abi_615: bool) {
    let lim = param_len.min(buf.len());
    match cmd {
        CMD_DEV_GPU_GET_VIRTUALIZATION_MODE if lim >= 8 => {
            zero_bytes(buf, 5, lim);
        }
        CMD_DEV_GPU_GET_CLASSLIST_V2 if lim >= 4 => {
            let n = (rd_u32(buf, 0) as usize).min((lim - 4) / 4);
            zero_bytes(buf, 4 + n * 4, lim);
        }
        CMD_DEV_GR_GET_CAPS_V2 | CMD_SUBDEV_GR_GET_CAPS_V2 if lim >= 48 => {
            zero_bytes(buf, 23, 24);
            scrub_gr_route_info(buf, 24);
            zero_bytes(buf, 41, lim);
        }
        CMD_DEV_MSENC_GET_CAPS_V2 if lim >= 12 => {
            // 12 bytes on both ABIs: 580 has capsTbl[5]@0 and padding 5..8, 615 (NVENC)
            // capsTbl[6]@0 and padding 6..8 before instanceId@8. Byte 5 is data under 615 and
            // padding under 580, where whatever GSP-RM left there is not handed to other clients.
            zero_bytes(buf, if abi_615 { 6 } else { 5 }, 8);
            zero_bytes(buf, 12, lim);
        }
        CMD_DEV_BSP_GET_CAPS_V2 if lim >= 12 => {
            zero_bytes(buf, 12, lim);
        }
        CMD_SUBDEV_GPU_GET_NAME_STRING if lim >= 68 => {
            let flags = rd_u32(buf, 0);
            if flags != 0 {
                zero_utf16_tail(buf, 4, lim.min(132));
                zero_bytes(buf, 132, lim);
            } else {
                zero_cstr_tail(buf, 4, lim.min(68));
                zero_bytes(buf, 68, lim);
            }
        }
        CMD_SUBDEV_GPU_GET_SHORT_NAME_STRING if lim >= 64 => {
            zero_cstr_tail(buf, 0, 64);
            zero_bytes(buf, 64, lim);
        }
        CMD_SUBDEV_GPU_GET_INFOROM_IMAGE_VERSION if lim >= 16 => {
            zero_cstr_tail(buf, 0, 16);
            zero_bytes(buf, 16, lim);
        }
        CMD_SUBDEV_GPU_GET_ENGINES_V2 if lim >= 4 => {
            let n = (rd_u32(buf, 0) as usize).min((lim - 4) / 4);
            zero_bytes(buf, 4 + n * 4, lim);
        }
        CMD_SUBDEV_GPU_GET_GID_INFO if lim >= 12 => {
            let n = (rd_u32(buf, 8) as usize).min(lim - 12);
            zero_bytes(buf, 12 + n, lim);
        }
        CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER if lim == 9240 || lim == 10264 => {
            let route_off = lim - MAX_LARGE_KEY_BYTES;
            let count_off = route_off - 8;
            let stride = (lim - 24) / 512;
            let num_sm = u16::from_le_bytes([buf[count_off], buf[count_off + 1]]) as usize;
            let used_bytes = num_sm.saturating_mul(stride).min(count_off);
            zero_bytes(buf, used_bytes, count_off);
            // 4-byte alignment padding between (numSm, numTpc) and 8-byte aligned grRouteInfo.
            zero_bytes(buf, count_off + 4, route_off);
            scrub_gr_route_info(buf, route_off);
        }
        CMD_SUBDEV_GR_GET_GPC_MASK if lim >= 24 => {
            scrub_gr_route_info(buf, 0);
            zero_bytes(buf, 20, lim);
        }
        CMD_SUBDEV_GR_GET_TPC_MASK if lim >= 24 => {
            scrub_gr_route_info(buf, 0);
            zero_bytes(buf, 24, lim);
        }
        CMD_SUBDEV_FB_GET_SEMAPHORE_SURFACE_LAYOUT if lim >= 32 => {
            zero_bytes(buf, 28, lim);
        }
        CMD_SUBDEV_MC_GET_ARCH_INFO if lim >= 16 => {
            zero_bytes(buf, 13, lim);
        }
        CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS if lim >= 112 => {
            zero_bytes(buf, 4, 8); // dbdf unused for CAPTYPE_SYSMEM
            let mut k = 0usize;
            while k < 13 {
                let op_off = 8 + k * 8;
                zero_bytes(buf, op_off + 1, op_off + 4);
                k += 1;
            }
            zero_bytes(buf, 112, lim);
        }
        CMD_SUBDEV_GSP_GET_FEATURES if lim >= 72 => {
            zero_cstr_tail(buf, 6, 70);
            zero_bytes(buf, 70, lim);
        }
        CMD_SUBDEV_GPU_GET_INFO_V2
        | CMD_SUBDEV_BIOS_GET_INFO_V2
        | CMD_SUBDEV_FB_GET_INFO_V2
        | CMD_SUBDEV_BUS_GET_INFO_V2
            if lim >= 4 =>
        {
            let n = (rd_u32(buf, 0) as usize).min((lim - 4) / 8);
            zero_bytes(buf, 4 + n * 8, lim);
        }
        CMD_SUBDEV_FIFO_GET_INFO if lim == 2056 => {
            let n = (rd_u32(buf, 0) as usize).min(256);
            zero_bytes(buf, 4 + n * 8, 2052);
        }
        CMD_SUBDEV_GR_GET_INFO_V2 | CMD_DEV_GR_GET_INFO_V2 if lim == 488 => {
            let n = (rd_u32(buf, 0) as usize).min(58);
            zero_bytes(buf, 4 + n * 8, 472);
            scrub_gr_route_info(buf, 472);
        }
        CMD_SUBDEV_GR_GET_INFO_V2 | CMD_DEV_GR_GET_INFO_V2 if param_len == 528 => {
            let n = (rd_u32(buf, 0) as usize).min(63);
            zero_bytes(buf, 4 + n * 8, 512);
            scrub_gr_route_info(buf, 512);
        }
        _ => {}
    }
}

/// Copies a cached InfoList output `.data` words into `params` without touching
/// caller-owned unused tail slots.
#[inline(never)]
fn restore_info_list_data(dst: &mut [u8], cached: &[u8], count: usize) {
    let mut i = 0usize;
    while i < count {
        let data_off = 4 + i * 8 + 4;
        copy_bytes(&mut dst[data_off..data_off + 4], &cached[data_off..data_off + 4], 4);
        i += 1;
    }
}

impl GspCtrlCache {
    /// Sets the GSP-RM ABI the cached replies come from (`false`, the all-zero default:
    /// 580.178.04). Configuration, not cache metadata: [`GspCtrlCache::clear`] keeps it.
    #[inline]
    pub fn set_abi_615(&mut self, abi_615: bool) {
        self.abi_615 = abi_615;
    }

    /// Resets all cache metadata in place without constructing a large struct on the stack.
    #[inline(never)]
    pub fn clear(&mut self) {
        self.clock = 0;
        self.hits = 0;
        self.misses = 0;
        self.inserts = 0;
        self.evictions = 0;
        self.scratch_valid = false;
        self.scratch_gpu_id = 0;
        self.scratch_cmd = 0;
        self.scratch_param_len = 0;
        self.scratch_key_len = 0;
        self.scratch_hash = 0;
        let mut i = 0usize;
        while i < REGULAR_SLOTS {
            self.regular[i].used = false;
            self.regular[i].gpu_id = 0;
            self.regular[i].cmd = 0;
            self.regular[i].param_len = 0;
            self.regular[i].key_len = 0;
            self.regular[i].req_hash = 0;
            self.regular[i].last_used = 0;
            i += 1;
        }
        let mut j = 0usize;
        while j < LARGE_SLOTS {
            self.large[j].used = false;
            self.large[j].gpu_id = 0;
            self.large[j].cmd = 0;
            self.large[j].param_len = 0;
            self.large[j].key_len = 0;
            self.large[j].req_hash = 0;
            self.large[j].last_used = 0;
            j += 1;
        }
    }

    /// Purges all cached replies belonging to `gpu_id`. Must be called whenever a GPU
    /// GSP-RM session is torn down, deactivated, removed, or reset.
    #[inline(never)]
    pub fn purge_gpu(&mut self, gpu_id: u32) -> usize {
        if self.scratch_valid && self.scratch_gpu_id == gpu_id {
            self.scratch_valid = false;
        }
        let mut removed = 0usize;
        let mut i = 0usize;
        while i < REGULAR_SLOTS {
            if self.regular[i].used && self.regular[i].gpu_id == gpu_id {
                self.regular[i].used = false;
                self.regular[i].gpu_id = 0;
                self.regular[i].cmd = 0;
                self.regular[i].param_len = 0;
                self.regular[i].key_len = 0;
                self.regular[i].req_hash = 0;
                self.regular[i].last_used = 0;
                removed += 1;
            }
            i += 1;
        }
        let mut j = 0usize;
        while j < LARGE_SLOTS {
            if self.large[j].used && self.large[j].gpu_id == gpu_id {
                self.large[j].used = false;
                self.large[j].gpu_id = 0;
                self.large[j].cmd = 0;
                self.large[j].param_len = 0;
                self.large[j].key_len = 0;
                self.large[j].req_hash = 0;
                self.large[j].last_used = 0;
                removed += 1;
            }
            j += 1;
        }
        removed
    }

    /// Cancels any pending prepared miss without inserting.
    #[inline]
    pub fn cancel_prepared(&mut self) {
        self.scratch_valid = false;
    }

    /// Looks up `(gpu_id, obj_class, cmd, params)`.
    /// - Returns `LookupResult::Bypass` if the command or its input fields are not cacheable.
    /// - Returns `LookupResult::Hit` after writing the cached reply into `params`.
    /// - Returns `LookupResult::Miss(token)` after staging the canonical pre-call input key
    ///   inside `self.scratch_key` so `store_prepared` can commit it after GSP-RM replies OK.
    #[inline(never)]
    pub fn lookup_or_prepare(
        &mut self,
        gpu_id: u32,
        obj_class: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> LookupResult {
        self.scratch_valid = false;
        if gpu_id == 0 {
            return LookupResult::Bypass;
        }
        let Some(spec) = canonicalize_into(obj_class, cmd, params, &mut self.scratch_key) else {
            return LookupResult::Bypass;
        };
        let param_len = params.len() as u16;
        let key_len = usize::from(spec.key_len);
        let req_hash = hash_request(gpu_id, cmd, param_len, &self.scratch_key, key_len);

        if spec.is_large {
            let mut i = 0usize;
            while i < LARGE_SLOTS {
                let slot = &mut self.large[i];
                if slot.used
                    && slot.gpu_id == gpu_id
                    && slot.cmd == cmd
                    && slot.param_len == param_len
                    && slot.key_len == spec.key_len
                    && slot.req_hash == req_hash
                    && eq_bytes(&slot.key, &self.scratch_key, key_len)
                {
                    self.clock = self.clock.wrapping_add(1);
                    slot.last_used = self.clock;
                    copy_bytes(params, &slot.resp, usize::from(param_len));
                    self.hits = self.hits.wrapping_add(1);
                    return LookupResult::Hit;
                }
                i += 1;
            }
        } else {
            let mut i = 0usize;
            while i < REGULAR_SLOTS {
                let slot = &mut self.regular[i];
                if slot.used
                    && slot.gpu_id == gpu_id
                    && slot.cmd == cmd
                    && slot.param_len == param_len
                    && slot.key_len == spec.key_len
                    && slot.req_hash == req_hash
                    && eq_bytes(&slot.key, &self.scratch_key, key_len)
                {
                    self.clock = self.clock.wrapping_add(1);
                    slot.last_used = self.clock;
                    if spec.is_info_list {
                        restore_info_list_data(params, &slot.resp, usize::from(spec.info_count));
                    } else {
                        copy_bytes(params, &slot.resp, usize::from(param_len));
                    }
                    self.hits = self.hits.wrapping_add(1);
                    return LookupResult::Hit;
                }
                i += 1;
            }
        }

        // Zero every non-input byte BEFORE caller forwards `params` to GSP-RM so leftover
        // stack/padding/output bytes from Process A cannot be echoed back and cached for Process B.
        scrub_request_non_input(cmd, params);
        self.misses = self.misses.wrapping_add(1);
        self.scratch_valid = true;
        self.scratch_gpu_id = gpu_id;
        self.scratch_cmd = cmd;
        self.scratch_param_len = param_len;
        self.scratch_key_len = spec.key_len;
        self.scratch_hash = req_hash;
        LookupResult::Miss(PreparedKey {
            gpu_id,
            cmd,
            param_len,
            key_len: spec.key_len,
            is_large: spec.is_large,
            is_info_list: spec.is_info_list,
            info_count: spec.info_count,
            req_hash,
        })
    }

    /// Commits a successful (`NvStatus::OK`) GSP-RM reply paired with the pre-call request
    /// key staged by `lookup_or_prepare`. Uses LRU eviction when all slots are full.
    #[inline(never)]
    pub fn store_prepared(&mut self, token: PreparedKey, resp: &[u8]) -> bool {
        let abi_615 = self.abi_615;
        let valid = self.scratch_valid
            && self.scratch_gpu_id == token.gpu_id
            && self.scratch_cmd == token.cmd
            && self.scratch_param_len == token.param_len
            && self.scratch_key_len == token.key_len
            && self.scratch_hash == token.req_hash;
        self.scratch_valid = false;
        if !valid || resp.len() != usize::from(token.param_len) {
            return false;
        }
        let param_len = usize::from(token.param_len);
        let key_len = usize::from(token.key_len);
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;

        if token.is_large {
            if param_len > MAX_LARGE_RESP_BYTES || key_len > MAX_LARGE_KEY_BYTES {
                return false;
            }
            let mut target: Option<usize> = None;
            let mut lru_idx = 0usize;
            let mut lru_tick = u64::MAX;
            let mut i = 0usize;
            while i < LARGE_SLOTS {
                let s = &self.large[i];
                if s.used
                    && s.gpu_id == token.gpu_id
                    && s.cmd == token.cmd
                    && s.param_len == token.param_len
                    && s.key_len == token.key_len
                    && s.req_hash == token.req_hash
                    && eq_bytes(&s.key, &self.scratch_key, key_len)
                {
                    target = Some(i);
                    break;
                }
                if !s.used && target.is_none() {
                    target = Some(i);
                } else if s.used && s.last_used < lru_tick {
                    lru_tick = s.last_used;
                    lru_idx = i;
                }
                i += 1;
            }
            let idx = match target {
                Some(idx) => idx,
                None => {
                    self.evictions = self.evictions.wrapping_add(1);
                    lru_idx
                }
            };
            let slot = &mut self.large[idx];
            slot.used = true;
            slot.gpu_id = token.gpu_id;
            slot.cmd = token.cmd;
            slot.param_len = token.param_len;
            slot.key_len = token.key_len;
            slot.req_hash = token.req_hash;
            slot.last_used = tick;
            copy_bytes(&mut slot.key, &self.scratch_key, key_len);
            copy_bytes(&mut slot.resp, resp, param_len);
            sanitize_stored_reply(token.cmd, param_len, &mut slot.resp, abi_615);
            self.inserts = self.inserts.wrapping_add(1);
            return true;
        }

        if param_len > MAX_REGULAR_RESP_BYTES || key_len > MAX_KEY_BYTES {
            return false;
        }
        let mut target: Option<usize> = None;
        let mut lru_idx = 0usize;
        let mut lru_tick = u64::MAX;
        let mut i = 0usize;
        while i < REGULAR_SLOTS {
            let s = &self.regular[i];
            if s.used
                && s.gpu_id == token.gpu_id
                && s.cmd == token.cmd
                && s.param_len == token.param_len
                && s.key_len == token.key_len
                && s.req_hash == token.req_hash
                && eq_bytes(&s.key, &self.scratch_key, key_len)
            {
                target = Some(i);
                break;
            }
            if !s.used && target.is_none() {
                target = Some(i);
            } else if s.used && s.last_used < lru_tick {
                lru_tick = s.last_used;
                lru_idx = i;
            }
            i += 1;
        }
        let idx = match target {
            Some(idx) => idx,
            None => {
                self.evictions = self.evictions.wrapping_add(1);
                lru_idx
            }
        };
        let slot = &mut self.regular[idx];
        slot.used = true;
        slot.gpu_id = token.gpu_id;
        slot.cmd = token.cmd;
        slot.param_len = token.param_len;
        slot.key_len = token.key_len;
        slot.req_hash = token.req_hash;
        slot.last_used = tick;
        copy_bytes(&mut slot.key, &self.scratch_key, key_len);
        copy_bytes(&mut slot.resp, resp, param_len);
        sanitize_stored_reply(token.cmd, param_len, &mut slot.resp, abi_615);
        self.inserts = self.inserts.wrapping_add(1);
        true
    }

    /// Convenience helper for direct lookup (copies cached reply into `params` on hit).
    pub fn lookup(&mut self, gpu_id: u32, obj_class: u32, cmd: u32, params: &mut [u8]) -> bool {
        let hit = matches!(
            self.lookup_or_prepare(gpu_id, obj_class, cmd, params),
            LookupResult::Hit
        );
        self.scratch_valid = false;
        hit
    }

    /// Convenience helper to insert `(req, resp)` in one step (used by unit tests).
    pub fn insert(
        &mut self,
        gpu_id: u32,
        obj_class: u32,
        cmd: u32,
        req: &[u8],
        resp: &[u8],
    ) -> bool {
        if gpu_id == 0 || req.len() != resp.len() {
            return false;
        }
        let Some(spec) = canonicalize_into(obj_class, cmd, req, &mut self.scratch_key) else {
            return false;
        };
        let param_len = req.len() as u16;
        let key_len = usize::from(spec.key_len);
        let req_hash = hash_request(gpu_id, cmd, param_len, &self.scratch_key, key_len);
        self.scratch_valid = true;
        self.scratch_gpu_id = gpu_id;
        self.scratch_cmd = cmd;
        self.scratch_param_len = param_len;
        self.scratch_key_len = spec.key_len;
        self.scratch_hash = req_hash;
        let token = PreparedKey {
            gpu_id,
            cmd,
            param_len,
            key_len: spec.key_len,
            is_large: spec.is_large,
            is_info_list: spec.is_info_list,
            info_count: spec.info_count,
            req_hash,
        };
        self.store_prepared(token, resp)
    }

    /// Returns current hit/miss/insert/eviction/occupancy counters.
    pub fn stats(&self) -> CacheStats {
        let mut used_regular = 0usize;
        let mut i = 0usize;
        while i < REGULAR_SLOTS {
            if self.regular[i].used {
                used_regular += 1;
            }
            i += 1;
        }
        let mut used_large = 0usize;
        let mut j = 0usize;
        while j < LARGE_SLOTS {
            if self.large[j].used {
                used_large += 1;
            }
            j += 1;
        }
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            inserts: self.inserts,
            evictions: self.evictions,
            used_regular,
            used_large,
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::boxed::Box;
    use std::vec;

    use super::*;
    use crate::rmapi::server;

    fn make_cache() -> Box<GspCtrlCache> {
        const EMPTY_REG: RegularEntry = RegularEntry {
            used: false,
            gpu_id: 0,
            cmd: 0,
            param_len: 0,
            key_len: 0,
            req_hash: 0,
            last_used: 0,
            key: [0u8; MAX_KEY_BYTES],
            resp: [0u8; MAX_REGULAR_RESP_BYTES],
        };
        const EMPTY_LARGE: LargeEntry = LargeEntry {
            used: false,
            gpu_id: 0,
            cmd: 0,
            param_len: 0,
            key_len: 0,
            req_hash: 0,
            last_used: 0,
            key: [0u8; MAX_LARGE_KEY_BYTES],
            resp: [0u8; MAX_LARGE_RESP_BYTES],
        };
        Box::new(GspCtrlCache {
            clock: 0,
            hits: 0,
            misses: 0,
            inserts: 0,
            evictions: 0,
            scratch_valid: false,
            scratch_gpu_id: 0,
            scratch_cmd: 0,
            scratch_param_len: 0,
            scratch_key_len: 0,
            scratch_hash: 0,
            scratch_key: [0u8; MAX_KEY_BYTES],
            abi_615: false,
            regular: [EMPTY_REG; REGULAR_SLOTS],
            large: [EMPTY_LARGE; LARGE_SLOTS],
        })
    }

    #[test]
    fn rejects_dynamic_and_mutable_commands() {
        let mut c = make_cache();
        // Clocks, thermals, power, utilization, ECC status/errors, compute mode,
        // NVLink status, P2P, channel scheduling, timers, memory ops, internal cmds.
        let forbidden: &[(u32, u32, usize)] = &[
            (0x2080, 0x2080_012f, 1664), // GPU_QUERY_ECC_STATUS (runtime poison/uncorr)
            (0x2080, 0x2080_0131, 4),    // GPU_QUERY_COMPUTE_MODE_RULES (mutable)
            (0x2080, 0x2080_0406, 264),  // TIMER_GET_GPU_CPU_TIME_CORRELATION_INFO
            (0x2080, 0x2080_0513, 1432), // THERMAL_SYSTEM_EXECUTE_V2
            (0x2080, 0x2080_182b, 28),   // BUS_GET_C2C_INFO (link up state)
            (0x2080, 0x2080_200a, 8),    // PERF_BOOST
            (0x2080, 0x2080_2087, 64),   // PERF_GET_ENGINE_UTILIZATION
            (0x2080, 0x2080_220c, 4),    // RC_RELEASE_WATCHDOG_REQUESTS
            (0x2080, 0x2080_3002, 13864), // NVLINK_GET_NVLINK_STATUS
            (0x2080, 0x2080_853b, 1832), // THERMAL_CHANNEL_GET_STATUS
            (0x2080, 0x2080_9019, 1024), // CLK_DOMAINS_GET_INFO
            (0x2080, 0x2080_a080, 16),   // PERF_GET_CURRENT_CLOCKS_THROTTLE_REASONS
            (0x2080, 0x2080_a097, 64),   // PERF_GET_UTILIZATION_V2
            (0x2080, 0x2080_a613, 1024), // PMGR_PWR_MONITOR_GET_STATUS
            (0x2080, 0x2080_b400, 1440), // ECC_GET_AGGREGATE_ERROR_COUNTS
            (0x2080, 0x2080_0a71, 64),   // INTERNAL P2P mailbox
            (0x2080, 0x2080_182e, 64),   // BUS_SET_P2P_MAPPING
            (0x0080, 0x0080_170d, 24),   // FIFO_GET_CHANNELLIST (pointer + dynamic)
            (0x0080, 0x0080_1813, 32),   // DMA_SET_PAGE_DIRECTORY
            (0x0080, 0x0080_1909, 4),    // PERF_CUDA_LIMIT_SET_CONTROL
            (0x2080, 0x2080_0101, 16),   // V1 pointer-bearing GPU_GET_INFO
            (0x2080, 0x2080_1201, 32),   // V1 pointer-bearing GR_GET_INFO
            (0x2080, 0x2080_1301, 16),   // V1 pointer-bearing FB_GET_INFO
            (0x2080, 0x2080_1802, 16),   // V1 pointer-bearing BUS_GET_INFO
            (0x2080, 0x2080_2a01, 16),   // V1 pointer-bearing CE_GET_CAPS
            (0x906f, 0x906f_0101, 16),   // GET_CLASS_ENGINEID (per-channel)
            (0xa06c, 0xa06c_0101, 4),    // GPFIFO_SCHEDULE
            (0xc36f, 0xc36f_0108, 4),    // GET_WORK_SUBMIT_TOKEN
        ];
        for &(cls, cmd, len) in forbidden {
            assert!(!is_allowlisted_cmd(cmd), "cmd {cmd:#x} must not be allowlisted");
            let mut buf = vec![0u8; len];
            assert_eq!(c.lookup_or_prepare(0x200, cls, cmd, &mut buf), LookupResult::Bypass);
            assert!(!c.insert(0x200, cls, cmd, &buf, &buf));
        }
        assert_eq!(c.stats().used_regular, 0);
        assert_eq!(c.stats().used_large, 0);
    }

    #[test]
    fn fb_info_v2_caches_static_and_rejects_dynamic_indices() {
        let mut c = make_cache();
        // Static query: TOTAL_RAM_SIZE (0x08) + FBP_COUNT (0x19)
        let mut req = vec![0u8; 1028];
        wr_u32(&mut req, 0, 2);
        wr_u32(&mut req, 4, 0x08);
        wr_u32(&mut req, 12, 0x19);

        let mut resp = req.clone();
        wr_u32(&mut resp, 8, 0x0300_0000);
        wr_u32(&mut resp, 16, 12);
        // Simulate caller stack garbage in unused tail of Process A.
        resp[100] = 0xde;
        resp[101] = 0xad;

        let tok = match c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_FB_GET_INFO_V2, &mut req) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        assert!(c.store_prepared(tok, &resp));

        // Process B passes different uninitialized output `.data` and tail bytes.
        let mut q2 = vec![0x55u8; 1028];
        wr_u32(&mut q2, 0, 2);
        wr_u32(&mut q2, 4, 0x08);
        wr_u32(&mut q2, 12, 0x19);
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_FB_GET_INFO_V2, &mut q2),
            LookupResult::Hit
        );
        assert_eq!(rd_u32(&q2, 8), 0x0300_0000);
        assert_eq!(rd_u32(&q2, 16), 12);
        // Process A tail garbage must NOT leak into Process B.
        assert_eq!(q2[100], 0x55);
        assert_eq!(q2[101], 0x55);

        // Dynamic query mixing static TOTAL_RAM_SIZE (0x08) + dynamic HEAP_FREE (0x16) MUST bypass!
        let mut dyn_req = vec![0u8; 1028];
        wr_u32(&mut dyn_req, 0, 2);
        wr_u32(&mut dyn_req, 4, 0x08);
        wr_u32(&mut dyn_req, 12, 0x16); // HEAP_FREE
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_FB_GET_INFO_V2, &mut dyn_req),
            LookupResult::Bypass
        );

        // BAR1_AVAIL_SIZE (0x1d), HEAP_SIZE (0x09), HEAP_OFFLINE_SIZE (0x27), etc. MUST bypass!
        for &bad_idx in &[0x03u32, 0x09, 0x0a, 0x12, 0x13, 0x16, 0x18, 0x1d, 0x1f, 0x20, 0x27, 0x34]
        {
            let mut b = vec![0u8; 1028];
            wr_u32(&mut b, 0, 1);
            wr_u32(&mut b, 4, bad_idx);
            assert_eq!(
                c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_FB_GET_INFO_V2, &mut b),
                LookupResult::Bypass,
                "FB index {bad_idx:#x} must bypass"
            );
        }
    }

    #[test]
    fn bus_gpu_fifo_info_reject_dynamic_and_clear_indices() {
        let mut c = make_cache();
        // BUS_GET_INFO_V2: CLEAR indices and link status MUST bypass.
        for &bad in &[0x07u32, 0x08, 0x11, 0x14, 0x15, 0x1c, 0x20, 0x21, 0x28, 0x2d] {
            let mut b = vec![0u8; 420];
            wr_u32(&mut b, 0, 1);
            wr_u32(&mut b, 4, bad);
            assert_eq!(
                c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_BUS_GET_INFO_V2, &mut b),
                LookupResult::Bypass,
                "BUS index {bad:#x} must bypass"
            );
        }
        // Static BUS_GET_INFO_V2 succeeds.
        let mut bus_req = vec![0u8; 420];
        wr_u32(&mut bus_req, 0, 3);
        wr_u32(&mut bus_req, 4, 0x00); // TYPE
        wr_u32(&mut bus_req, 12, 0x0f); // BUS_NUMBER
        wr_u32(&mut bus_req, 20, 0x2c); // DOMAIN_NUMBER
        let mut bus_resp = bus_req.clone();
        wr_u32(&mut bus_resp, 8, 3);
        wr_u32(&mut bus_resp, 16, 2);
        wr_u32(&mut bus_resp, 24, 0);
        assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_BUS_GET_INFO_V2, &bus_req, &bus_resp));
        let mut bus_q = bus_req.clone();
        assert!(c.lookup(0x200, 0x2080, CMD_SUBDEV_BUS_GET_INFO_V2, &mut bus_q));
        assert_eq!(rd_u32(&bus_q, 16), 2);

        // GPU_GET_INFO_V2: SMC_MODE (0x2a), NVENC_STATS (0x31), unknown/closed (0x11) bypass.
        for &bad in &[0x11u32, 0x28, 0x2a, 0x31, 0x99] {
            let mut b = vec![0u8; 564];
            wr_u32(&mut b, 0, 1);
            wr_u32(&mut b, 4, bad);
            assert_eq!(
                c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_GPU_GET_INFO_V2, &mut b),
                LookupResult::Bypass
            );
        }

        // FIFO_GET_INFO: CHANNEL_GROUPS_IN_USE (0x06) and *_PER_ENGINE (0x09) bypass.
        for &bad in &[0x05u32, 0x06, 0x09] {
            let mut b = vec![0u8; 2056];
            wr_u32(&mut b, 0, 1);
            wr_u32(&mut b, 4, bad);
            assert_eq!(
                c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_FIFO_GET_INFO, &mut b),
                LookupResult::Bypass
            );
        }
        // Static FIFO_GET_INFO differentiates by engineType@2052.
        let mut f1 = vec![0u8; 2056];
        wr_u32(&mut f1, 0, 1);
        wr_u32(&mut f1, 4, 0x01); // MAX_CHANNEL_GROUPS
        wr_u32(&mut f1, 2052, 1); // GR0
        let mut f1_resp = f1.clone();
        wr_u32(&mut f1_resp, 8, 64);
        assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_FIFO_GET_INFO, &f1, &f1_resp));

        let mut f2 = f1.clone();
        wr_u32(&mut f2, 2052, 9); // COPY0 -> must MISS!
        assert!(!c.lookup(0x200, 0x2080, CMD_SUBDEV_FIFO_GET_INFO, &mut f2));
        let mut f1_q = f1.clone();
        assert!(c.lookup(0x200, 0x2080, CMD_SUBDEV_FIFO_GET_INFO, &mut f1_q));
        assert_eq!(rd_u32(&f1_q, 8), 64);
    }

    #[test]
    fn exact_input_matching_and_class_isolation() {
        let mut c = make_cache();
        // CE_GET_CE_PCE_MASK distinguishes ceEngineType@0.
        for ce in 0x0bu32..=0x12u32 {
            let mut req = [0u8; 8];
            wr_u32(&mut req, 0, ce);
            let mut resp = req;
            wr_u32(&mut resp, 4, 1u32 << (ce - 9));
            assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &req, &resp));
        }
        for ce in 0x0bu32..=0x12u32 {
            // Caller leaves stale garbage in output pceMask@4 -> still hits!
            let mut q = [0xffu8; 8];
            wr_u32(&mut q, 0, ce);
            assert!(c.lookup(0x200, 0x2080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &mut q));
            assert_eq!(rd_u32(&q, 4), 1u32 << (ce - 9));
        }
        // Wrong object class (Device 0x0080 for Subdevice 0x2080 cmd) MUST bypass!
        let mut bad_cls = [0u8; 8];
        wr_u32(&mut bad_cls, 0, 0x0b);
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x0080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &mut bad_cls),
            LookupResult::Bypass
        );

        // GR_GET_TPC_MASK distinguishes gpcId@16 and grRouteInfo@0..16.
        let mut tpc0 = [0u8; 24];
        wr_u32(&mut tpc0, 16, 0);
        let mut tpc0_r = tpc0;
        wr_u32(&mut tpc0_r, 20, 0xff);
        assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_GR_GET_TPC_MASK, &tpc0, &tpc0_r));

        let mut tpc1 = [0u8; 24];
        wr_u32(&mut tpc1, 16, 1);
        assert!(!c.lookup(0x200, 0x2080, CMD_SUBDEV_GR_GET_TPC_MASK, &mut tpc1));

        // GR_GET_CAPS_V2 with bCapsPopulated != 0 MUST bypass!
        let mut caps = [0u8; 48];
        caps[40] = 1;
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_GR_GET_CAPS_V2, &mut caps),
            LookupResult::Bypass
        );

        // PCIE_SUPPORTED_GPU_ATOMICS with CAPTYPE_P2P (2) MUST bypass!
        let mut p2p_atomics = [0u8; 112];
        wr_u32(&mut p2p_atomics, 0, 2);
        assert_eq!(
            c.lookup_or_prepare(
                0x200,
                0x2080,
                CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS,
                &mut p2p_atomics,
            ),
            LookupResult::Bypass
        );
        // CAPTYPE_SYSMEM (0) caches cleanly.
        let mut sys_atomics = [0u8; 112];
        let mut sys_resp = [0u8; 112];
        sys_resp[8] = 1;
        assert!(c.insert(
            0x200,
            0x2080,
            CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS,
            &sys_atomics,
            &sys_resp,
        ));
        assert!(c.lookup(
            0x200,
            0x2080,
            CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS,
            &mut sys_atomics,
        ));
        assert_eq!(sys_atomics[8], 1);
    }

    #[test]
    fn large_global_sm_order_and_oversized_rejection() {
        let mut c = make_cache();
        // 580.178.04 size (9240 B) and 615 size (10264 B) both cache independently.
        let mut req580 = vec![0u8; 9240];
        req580[9224] = 0x11; // grRouteInfo
        let mut resp580 = req580.clone();
        resp580[9216] = 108; // numSm = 108
        assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &req580, &resp580));

        let mut q580 = vec![0u8; 9240];
        q580[9224] = 0x11;
        assert!(c.lookup(0x200, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &mut q580));
        assert_eq!(q580[9216], 108);

        // Different grRouteInfo misses.
        let mut q_other = vec![0u8; 9240];
        q_other[9224] = 0x22;
        assert!(!c.lookup(0x200, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &mut q_other));

        // Oversized (> MAX_LARGE_RESP_BYTES) bypasses.
        let mut huge = vec![0u8; MAX_LARGE_RESP_BYTES + 8];
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &mut huge),
            LookupResult::Bypass
        );
        // Regular oversized (> MAX_REGULAR_RESP_BYTES) bypasses.
        let mut big_reg = vec![0u8; MAX_REGULAR_RESP_BYTES + 4];
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_MC_GET_ARCH_INFO, &mut big_reg),
            LookupResult::Bypass
        );
    }

    #[test]
    fn purge_gpu_isolates_gpus_and_clear_empties_all() {
        let mut c = make_cache();
        let mut a_resp = [0u8; 16];
        wr_u32(&mut a_resp, 0, 0x170);
        let mut b_resp = [0u8; 16];
        wr_u32(&mut b_resp, 0, 0x190);
        let req = [0u8; 16];
        assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_MC_GET_ARCH_INFO, &req, &a_resp));
        assert!(c.insert(0x300, 0x2080, CMD_SUBDEV_MC_GET_ARCH_INFO, &req, &b_resp));

        let sm_req = vec![0u8; 9240];
        let mut sm_resp = sm_req.clone();
        sm_resp[9216] = 108;
        assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &sm_req, &sm_resp));
        assert!(c.insert(0x300, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &sm_req, &sm_resp));

        // Purge GPU 0x200 only.
        assert_eq!(c.purge_gpu(0x200), 2);
        let mut q = [0u8; 16];
        assert!(!c.lookup(0x200, 0x2080, CMD_SUBDEV_MC_GET_ARCH_INFO, &mut q));
        assert!(c.lookup(0x300, 0x2080, CMD_SUBDEV_MC_GET_ARCH_INFO, &mut q));
        assert_eq!(rd_u32(&q, 0), 0x190);

        let mut sm_q = vec![0u8; 9240];
        assert!(!c.lookup(0x200, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &mut sm_q));
        assert!(c.lookup(0x300, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &mut sm_q));

        c.clear();
        assert_eq!(c.stats().used_regular, 0);
        assert_eq!(c.stats().used_large, 0);
        assert!(!c.lookup(0x300, 0x2080, CMD_SUBDEV_MC_GET_ARCH_INFO, &mut q));
    }

    #[test]
    fn lru_eviction_preserves_hot_entries() {
        let mut c = make_cache();
        // Fill all REGULAR_SLOTS with distinct ceEngineType keys (0..REGULAR_SLOTS).
        for i in 0..REGULAR_SLOTS {
            let mut req = [0u8; 8];
            wr_u32(&mut req, 0, i as u32);
            let mut resp = req;
            wr_u32(&mut resp, 4, (i as u32) + 1000);
            assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &req, &resp));
        }
        assert_eq!(c.stats().used_regular, REGULAR_SLOTS);
        assert_eq!(c.stats().evictions, 0);

        // Touch slot 0 so slot 1 becomes the least-recently-used entry.
        let mut q0 = [0u8; 8];
        wr_u32(&mut q0, 0, 0);
        assert!(c.lookup(0x200, 0x2080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &mut q0));
        assert_eq!(rd_u32(&q0, 4), 1000);

        // Insert one more entry -> must evict slot 1, keeping slot 0.
        let mut extra_req = [0u8; 8];
        wr_u32(&mut extra_req, 0, 999);
        let mut extra_resp = extra_req;
        wr_u32(&mut extra_resp, 4, 7777);
        assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &extra_req, &extra_resp));
        assert_eq!(c.stats().evictions, 1);

        let mut q1 = [0u8; 8];
        wr_u32(&mut q1, 0, 1);
        assert!(!c.lookup(0x200, 0x2080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &mut q1));

        let mut q0_again = [0u8; 8];
        wr_u32(&mut q0_again, 0, 0);
        assert!(c.lookup(0x200, 0x2080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &mut q0_again));
        assert_eq!(rd_u32(&q0_again, 4), 1000);

        let mut q_extra = [0u8; 8];
        wr_u32(&mut q_extra, 0, 999);
        assert!(c.lookup(0x200, 0x2080, CMD_SUBDEV_CE_GET_CE_PCE_MASK, &mut q_extra));
        assert_eq!(rd_u32(&q_extra, 4), 7777);
    }

    #[test]
    fn privilege_check_must_gate_privileged_allowlisted_controls() {
        // 0x2080_2a0c (CE_GET_LCE_SHIM_INFO) is PRIVILEGED in stock 580.178.04.
        // Verify server::user_control_access rejects non-admin BEFORE cache lookup could run,
        // while allowing admin (who can populate and hit the cache).
        assert!(server::user_control_access(CMD_SUBDEV_CE_GET_LCE_SHIM_INFO, false).is_err());
        assert!(server::user_control_access(CMD_SUBDEV_CE_GET_LCE_SHIM_INFO, true).is_ok());

        let mut c = make_cache();
        let mut req = [0u8; 12];
        wr_u32(&mut req, 0, 0x0b);
        let mut resp = req;
        wr_u32(&mut resp, 4, 0);
        wr_u32(&mut resp, 8, 2);

        // Simulate gsp_exec_control ordering: privilege check runs FIRST.
        let exec = |cache: &mut GspCtrlCache, admin: bool, buf: &mut [u8]| -> Result<bool, u32> {
            server::user_control_access(CMD_SUBDEV_CE_GET_LCE_SHIM_INFO, admin)
                .map_err(|st| st.0)?;
            Ok(cache.lookup(0x200, 0x2080, CMD_SUBDEV_CE_GET_LCE_SHIM_INFO, buf))
        };

        assert!(c.insert(0x200, 0x2080, CMD_SUBDEV_CE_GET_LCE_SHIM_INFO, &req, &resp));
        // Even with a populated entry, non-admin is rejected and buffer stays untouched.
        let mut unpriv_buf = req;
        assert!(exec(&mut c, false, &mut unpriv_buf).is_err());
        assert_eq!(rd_u32(&unpriv_buf, 8), 0);

        // Admin passes privilege check and hits the cached reply.
        let mut admin_buf = req;
        assert_eq!(exec(&mut c, true, &mut admin_buf), Ok(true));
        assert_eq!(rd_u32(&admin_buf, 8), 2);
    }

    #[test]
    fn no_allowlisted_cmd_is_internal_or_kernel_only() {
        // Every allowlisted control must be permitted for an admin userspace caller by
        // stock privilege rules, proving no INTERNAL or KERNEL_PRIVILEGED
        // control was accidentally allowlisted.
        let all: &[u32] = &[
            CMD_DEV_GPU_GET_NUM_SUBDEVICES,
            CMD_DEV_GPU_GET_VIRTUALIZATION_MODE,
            CMD_DEV_GPU_GET_CLASSLIST_V2,
            CMD_DEV_GR_GET_CAPS_V2,
            CMD_DEV_GR_GET_INFO_V2,
            CMD_DEV_FB_GET_CAPS_V2,
            CMD_DEV_HOST_GET_CAPS_V2,
            CMD_DEV_FIFO_GET_CAPS_V2,
            CMD_DEV_MSENC_GET_CAPS_V2,
            CMD_DEV_BSP_GET_CAPS_V2,
            CMD_SUBDEV_GPU_GET_INFO_V2,
            CMD_SUBDEV_GPU_GET_NAME_STRING,
            CMD_SUBDEV_GPU_GET_SHORT_NAME_STRING,
            CMD_SUBDEV_GPU_GET_SIMULATION_INFO,
            CMD_SUBDEV_GPU_GET_OEM_BOARD_INFO,
            CMD_SUBDEV_GPU_GET_ID,
            CMD_SUBDEV_GPU_GET_GID_INFO,
            CMD_SUBDEV_GPU_GET_INFOROM_IMAGE_VERSION,
            CMD_SUBDEV_GPU_GET_OEM_INFO,
            CMD_SUBDEV_GPU_GET_ENGINES_V2,
            CMD_SUBDEV_GPU_GET_VMMU_SEGMENT_SIZE,
            CMD_SUBDEV_GPU_GET_SKYLINE_INFO,
            CMD_SUBDEV_GPU_GET_CHIP_DETAILS,
            CMD_SUBDEV_GPU_GET_FIRST_ASYNC_CE_IDX,
            CMD_SUBDEV_BIOS_GET_INFO_V2,
            CMD_SUBDEV_FIFO_GET_INFO,
            CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER,
            CMD_SUBDEV_GR_GET_CAPS_V2,
            CMD_SUBDEV_GR_GET_INFO_V2,
            CMD_SUBDEV_GR_GET_GPC_MASK,
            CMD_SUBDEV_GR_GET_TPC_MASK,
            CMD_SUBDEV_FB_GET_INFO_V2,
            CMD_SUBDEV_FB_GET_SEMAPHORE_SURFACE_LAYOUT,
            CMD_SUBDEV_MC_GET_ARCH_INFO,
            CMD_SUBDEV_BUS_GET_INFO_V2,
            CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS,
            CMD_SUBDEV_BUS_GET_PCIE_CPL_ATOMICS_CAPS,
            CMD_SUBDEV_CE_GET_CE_PCE_MASK,
            CMD_SUBDEV_CE_GET_CAPS_V2,
            CMD_SUBDEV_CE_GET_ALL_CAPS,
            CMD_SUBDEV_CE_GET_LCE_SHIM_INFO,
            CMD_SUBDEV_GSP_GET_FEATURES,
            CMD_MASTER_GET_VF_ERROR_CONT_INTR_MASK,
        ];
        assert_eq!(all.len(), 43);
        for &cmd in all {
            assert!(is_allowlisted_cmd(cmd), "missing allowlist entry {cmd:#x}");
            assert!(
                server::user_control_access(cmd, true).is_ok(),
                "allowlisted cmd {cmd:#x} rejected by user_control_access for admin"
            );
        }
    }

    #[test]
    fn cross_process_leftover_input_and_padding_bytes_never_replay() {
        let mut c = make_cache();
        const SECRET: u8 = 0xa5;

        // 1) Group A with struct padding: VIRTUALIZATION_MODE (bytes 5..8 are padding).
        // Process A fills its entire stack buffer with SECRET before calling RM.
        let mut proc_a = [SECRET; 8];
        let tok = match c.lookup_or_prepare(
            0x200,
            0x0080,
            CMD_DEV_GPU_GET_VIRTUALIZATION_MODE,
            &mut proc_a,
        ) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        // Pre-call scrub zeroed all non-input bytes before GSP-RM sees the buffer.
        assert_eq!(proc_a, [0u8; 8]);
        // Mock GSP writes ONLY documented fields (virtualizationMode@0..4, isGridBuild@4),
        // leaving padding bytes 5..8 untouched.
        wr_u32(&mut proc_a, 0, 1);
        proc_a[4] = 0;
        assert!(c.store_prepared(tok, &proc_a));

        let mut proc_b = [0x11u8; 8];
        assert_eq!(
            c.lookup_or_prepare(
                0x200,
                0x0080,
                CMD_DEV_GPU_GET_VIRTUALIZATION_MODE,
                &mut proc_b,
            ),
            LookupResult::Hit
        );
        assert_eq!(rd_u32(&proc_b, 0), 1);
        assert_eq!(proc_b[4], 0);
        assert_eq!(&proc_b[5..8], &[0u8; 3]);

        // 2) Group B with input + string tail: NAME_STRING (flags@0..4 IN, ascii@4..68 OUT).
        let mut name_a = [SECRET; 132];
        wr_u32(&mut name_a, 0, 0); // ASCII
        let tok = match c.lookup_or_prepare(
            0x200,
            0x2080,
            CMD_SUBDEV_GPU_GET_NAME_STRING,
            &mut name_a,
        ) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        assert_eq!(rd_u32(&name_a, 0), 0);
        assert!(name_a[4..].iter().all(|&b| b == 0));
        // Mock GSP copies NUL-terminated string only.
        let label = b"NVIDIA CMP 170HX\0";
        name_a[4..4 + label.len()].copy_from_slice(label);
        assert!(c.store_prepared(tok, &name_a));

        let mut name_b = [0x22u8; 132];
        wr_u32(&mut name_b, 0, 0);
        assert_eq!(
            c.lookup_or_prepare(
                0x200,
                0x2080,
                CMD_SUBDEV_GPU_GET_NAME_STRING,
                &mut name_b,
            ),
            LookupResult::Hit
        );
        assert_eq!(&name_b[4..4 + label.len()], label);
        assert!(name_b[4 + label.len()..].iter().all(|&b| b == 0));
        assert!(!name_b.contains(&SECRET));

        // 3) Group B with grRouteInfo padding (+4..+8) and ignored route when TYPE_NONE:
        // GR_GET_GPC_MASK (grRouteInfo@0..16, gpcMask@16..20, pad@20..24).
        let mut gpc_a = [SECRET; 24];
        wr_u32(&mut gpc_a, 0, 0); // TYPE_NONE
        let tok = match c.lookup_or_prepare(
            0x200,
            0x2080,
            CMD_SUBDEV_GR_GET_GPC_MASK,
            &mut gpc_a,
        ) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        assert_eq!(gpc_a, [0u8; 24]);
        wr_u32(&mut gpc_a, 16, 0x7f);
        assert!(c.store_prepared(tok, &gpc_a));

        // Process B with clean zeroed grRouteInfo hits Process A's entry and gets ZERO SECRET bytes.
        let mut gpc_b = [0u8; 24];
        assert_eq!(
            c.lookup_or_prepare(
                0x200,
                0x2080,
                CMD_SUBDEV_GR_GET_GPC_MASK,
                &mut gpc_b,
            ),
            LookupResult::Hit
        );
        assert_eq!(rd_u32(&gpc_b, 16), 0x7f);
        assert_eq!(&gpc_b[4..16], &[0u8; 12]);
        assert_eq!(&gpc_b[20..24], &[0u8; 4]);

        // TYPE_CHANNEL (flags & 3 == 2) carries a client-local handle and MUST bypass.
        let mut gpc_chan = [0u8; 24];
        wr_u32(&mut gpc_chan, 0, 2);
        assert_eq!(
            c.lookup_or_prepare(
                0x200,
                0x2080,
                CMD_SUBDEV_GR_GET_GPC_MASK,
                &mut gpc_chan,
            ),
            LookupResult::Bypass
        );

        // 4) Group B PCIE_SUPPORTED_GPU_ATOMICS: dbdf@4..8 ignored for SYSMEM and atomicOp has 3B pad/entry.
        let mut atm_a = [SECRET; 112];
        wr_u32(&mut atm_a, 0, 0); // CAPTYPE_SYSMEM
        let tok = match c.lookup_or_prepare(
            0x200,
            0x2080,
            CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS,
            &mut atm_a,
        ) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        assert!(atm_a[4..].iter().all(|&b| b == 0));
        atm_a[8] = 1;
        wr_u32(&mut atm_a, 12, 0x1f);
        assert!(c.store_prepared(tok, &atm_a));

        let mut atm_b = [0u8; 112];
        wr_u32(&mut atm_b, 0, 0);
        assert_eq!(
            c.lookup_or_prepare(
                0x200,
                0x2080,
                CMD_SUBDEV_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS,
                &mut atm_b,
            ),
            LookupResult::Hit
        );
        assert_eq!(atm_b[8], 1);
        assert_eq!(rd_u32(&atm_b, 12), 0x1f);
        assert!(!atm_b.contains(&SECRET));

        // 5) Large slot: GR_GET_GLOBAL_SM_ORDER (9240 B) with 7000+ unused SM bytes + padding.
        let mut sm_a = vec![SECRET; 9240];
        wr_u32(&mut sm_a, 9224, 1); // TYPE_ENGID
        wr_u32(&mut sm_a, 9232, 0); // GR0
        wr_u32(&mut sm_a, 9236, 0);
        let tok = match c.lookup_or_prepare(
            0x200,
            0x2080,
            CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER,
            &mut sm_a,
        ) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        assert!(sm_a[..9224].iter().all(|&b| b == 0));
        assert_eq!(&sm_a[9228..9232], &[0u8; 4]);
        // Mock GSP writes 2 SM entries (36 B) and numSm=2@9216, numTpc=1@9218.
        sm_a[0] = 1;
        sm_a[18] = 2;
        sm_a[9216] = 2;
        sm_a[9218] = 1;
        assert!(c.store_prepared(tok, &sm_a));

        let mut sm_b = vec![0x33u8; 9240];
        wr_u32(&mut sm_b, 9224, 1);
        wr_u32(&mut sm_b, 9232, 0);
        wr_u32(&mut sm_b, 9236, 0);
        assert_eq!(
            c.lookup_or_prepare(
                0x200,
                0x2080,
                CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER,
                &mut sm_b,
            ),
            LookupResult::Hit
        );
        assert_eq!(sm_b[0], 1);
        assert_eq!(sm_b[18], 2);
        assert_eq!(sm_b[9216], 2);
        assert!(sm_b[36..9216].iter().all(|&b| b == 0));
        assert_eq!(&sm_b[9220..9224], &[0u8; 4]);
        assert_eq!(&sm_b[9228..9232], &[0u8; 4]);
        assert!(!sm_b.contains(&SECRET));

        // 6) Defense-in-depth on direct insert() even if dirty padding bytes exist in resp.
        let mut dirty_req = vec![0u8; 9240];
        wr_u32(&mut dirty_req, 9224, 1);
        wr_u32(&mut dirty_req, 9232, 1); // GR1
        let mut dirty_resp = vec![SECRET; 9240];
        wr_u32(&mut dirty_resp, 9224, 1);
        wr_u32(&mut dirty_resp, 9232, 1);
        wr_u32(&mut dirty_resp, 9236, 0);
        dirty_resp[9216] = 1; // numSm = 1 (18 B valid)
        dirty_resp[9217] = 0;
        dirty_resp[9218] = 1;
        dirty_resp[9219] = 0;
        assert!(c.insert(
            0x200,
            0x2080,
            CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER,
            &dirty_req,
            &dirty_resp,
        ));
        let mut clean_q = vec![0u8; 9240];
        wr_u32(&mut clean_q, 9224, 1);
        wr_u32(&mut clean_q, 9232, 1);
        assert!(c.lookup(
            0x200,
            0x2080,
            CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER,
            &mut clean_q,
        ));
        assert!(clean_q[18..9216].iter().all(|&b| b == 0));
        assert_eq!(&clean_q[9220..9224], &[0u8; 4]);
        assert_eq!(&clean_q[9228..9232], &[0u8; 4]);
    }

    #[test]
    fn oem_info_preserves_504_byte_blob_and_rejects_short_buffers() {
        let mut c = make_cache();

        // Short 128-byte buffer must be bypassed (N5: OEM_INFO is 504 B exact).
        let mut short_buf = [0x44u8; 128];
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_GPU_GET_OEM_INFO, &mut short_buf),
            LookupResult::Bypass
        );

        // 504-byte opaque blob with interior 0x00 bytes AND non-zero payload past byte 128.
        let mut req_a = [0xeeu8; 504];
        let tok = match c.lookup_or_prepare(
            0x200,
            0x2080,
            CMD_SUBDEV_GPU_GET_OEM_INFO,
            &mut req_a,
        ) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        // Pre-RPC scrub zeroes all 504 bytes.
        assert!(req_a.iter().all(|&b| b == 0));

        // Mock GSP fills opaque binary payload with interior NULs and data past offset 128.
        let mut expected = [0u8; 504];
        expected[0] = 0x5a;
        expected[1] = 0x00;
        expected[2] = 0xa5;
        expected[127] = 0x11;
        expected[128] = 0x22;
        expected[300] = 0x7f;
        expected[503] = 0x99;
        req_a.copy_from_slice(&expected);
        assert!(c.store_prepared(tok, &req_a));

        let mut req_b = [0x33u8; 504];
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_GPU_GET_OEM_INFO, &mut req_b),
            LookupResult::Hit
        );
        assert_eq!(req_b, expected);
    }

    #[test]
    fn global_sm_order_615_10264_byte_stride_preserves_all_entries() {
        let mut c = make_cache();
        // 615 layout: 512 entries * 20 B = 10240 B, numSm@10240, numTpc@10242, pad@10244..10248, grRouteInfo@10248..10264.
        let mut req_a = vec![0xabu8; 10264];
        wr_u32(&mut req_a, 10248, 1); // TYPE_ENGID
        wr_u32(&mut req_a, 10256, 0); // GR0
        wr_u32(&mut req_a, 10260, 0);

        let tok = match c.lookup_or_prepare(
            0x200,
            0x2080,
            CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER,
            &mut req_a,
        ) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        assert!(req_a[..10248].iter().all(|&b| b == 0));

        // Populate 108 SMs * 20 B = 2160 B (old 18 B stride would wipe bytes 1944..2160!).
        let num_sm = 108usize;
        for sm in 0..num_sm {
            let off = sm * 20;
            req_a[off] = (sm as u8).wrapping_add(1);
            req_a[off + 19] = (sm as u8).wrapping_mul(3).wrapping_add(7);
        }
        // Dirty trailing unused SM entries and pad bytes to verify sanitizer zeroes them cleanly.
        req_a[2160..10240].fill(0xde);
        req_a[10240..10242].copy_from_slice(&(num_sm as u16).to_le_bytes());
        req_a[10242..10244].copy_from_slice(&54u16.to_le_bytes());
        req_a[10244..10248].fill(0xfe);
        assert!(c.store_prepared(tok, &req_a));

        let mut req_b = vec![0x11u8; 10264];
        wr_u32(&mut req_b, 10248, 1);
        wr_u32(&mut req_b, 10256, 0);
        wr_u32(&mut req_b, 10260, 0);
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_GR_GET_GLOBAL_SM_ORDER, &mut req_b),
            LookupResult::Hit
        );
        for sm in 0..num_sm {
            let off = sm * 20;
            assert_eq!(req_b[off], (sm as u8).wrapping_add(1), "sm {sm} byte 0");
            assert_eq!(
                req_b[off + 19],
                (sm as u8).wrapping_mul(3).wrapping_add(7),
                "sm {sm} byte 19"
            );
        }
        assert!(req_b[2160..10240].iter().all(|&b| b == 0));
        assert_eq!(&req_b[10244..10248], &[0u8; 4]);
    }

    #[test]
    fn name_string_treats_any_nonzero_flags_as_utf16() {
        let mut c = make_cache();
        let mut req_a = [0xccu8; 132];
        wr_u32(&mut req_a, 0, 2); // flags=2 (non-zero -> UTF-16LE, matching stock gpu_gspclient.c)

        let tok = match c.lookup_or_prepare(
            0x200,
            0x2080,
            CMD_SUBDEV_GPU_GET_NAME_STRING,
            &mut req_a,
        ) {
            LookupResult::Miss(t) => t,
            other => panic!("expected miss, got {other:?}"),
        };
        assert_eq!(rd_u32(&req_a, 0), 2);
        assert!(req_a[4..].iter().all(|&b| b == 0));

        // UTF-16LE "GA100\0" (12 bytes) followed by dirty tail bytes after the UTF-16 NUL terminator.
        let utf16 = [
            b'G', 0, b'A', 0, b'1', 0, b'0', 0, b'0', 0, 0, 0,
        ];
        req_a[4..4 + utf16.len()].copy_from_slice(&utf16);
        req_a[4 + utf16.len()..].fill(0xdd);
        assert!(c.store_prepared(tok, &req_a));

        let mut req_b = [0x55u8; 132];
        wr_u32(&mut req_b, 0, 2);
        assert_eq!(
            c.lookup_or_prepare(0x200, 0x2080, CMD_SUBDEV_GPU_GET_NAME_STRING, &mut req_b),
            LookupResult::Hit
        );
        assert_eq!(rd_u32(&req_b, 0), 2);
        assert_eq!(&req_b[4..4 + utf16.len()], &utf16);
        assert!(req_b[4 + utf16.len()..].iter().all(|&b| b == 0));
    }

    #[test]
    fn abi_615_ctrl_cache_layouts_and_static_index_guards() {
        let mut cache = make_cache();
        cache.set_abi_615(true);

        // 1. 615 GR_GET_INFO_V2 (528B, max 63 entries, grRouteInfo@512) caches and distinguishes route keys.
        for &(cls, cmd) in &[
            (0x2080u32, CMD_SUBDEV_GR_GET_INFO_V2),
            (0x0080u32, CMD_DEV_GR_GET_INFO_V2),
        ] {
            let mut p1 = [0u8; 528];
            wr_u32(&mut p1, 0, 2);
            wr_u32(&mut p1, 4, 0x3a); // 615 LITTER_NUM_CPC_PER_GPC
            wr_u32(&mut p1, 12, 0x3d); // 615 LITTER_HSHUB_PCIE_MASK
            wr_u32(&mut p1, 512, 1); // grRouteInfo.flags
            let tok = match cache.lookup_or_prepare(1, cls, cmd, &mut p1) {
                LookupResult::Miss(t) => t,
                other => panic!("expected Miss for 528B {cmd:#x}, got {other:?}"),
            };
            wr_u32(&mut p1, 8, 0x1111);
            wr_u32(&mut p1, 16, 0x2222);
            p1[400] = 0xde; // unused tail byte must be sanitized
            assert!(cache.store_prepared(tok, &p1));

            // Hit with same grRouteInfo restores data words without leaking tail byte.
            let mut p2 = [0u8; 528];
            wr_u32(&mut p2, 0, 2);
            wr_u32(&mut p2, 4, 0x3a);
            wr_u32(&mut p2, 12, 0x3d);
            wr_u32(&mut p2, 512, 1);
            p2[400] = 0x77;
            assert_eq!(cache.lookup_or_prepare(1, cls, cmd, &mut p2), LookupResult::Hit);
            assert_eq!(rd_u32(&p2, 8), 0x1111);
            assert_eq!(rd_u32(&p2, 16), 0x2222);
            assert_eq!(p2[400], 0x77);

            // Different grRouteInfo@512 must miss: same TYPE_ENGID flags, another route.
            let mut p3 = [0u8; 528];
            wr_u32(&mut p3, 0, 2);
            wr_u32(&mut p3, 4, 0x3a);
            wr_u32(&mut p3, 12, 0x3d);
            wr_u32(&mut p3, 512, 1);
            wr_u32(&mut p3, 520, 1);
            assert!(matches!(
                cache.lookup_or_prepare(1, cls, cmd, &mut p3),
                LookupResult::Miss(_)
            ));
            cache.cancel_prepared();
            // A TYPE_CHANNEL route (flags & 3 == 2) names a client-local handle: never cached.
            let mut p4 = [0u8; 528];
            wr_u32(&mut p4, 0, 2);
            wr_u32(&mut p4, 4, 0x3a);
            wr_u32(&mut p4, 12, 0x3d);
            wr_u32(&mut p4, 512, 2);
            assert_eq!(cache.lookup_or_prepare(1, cls, cmd, &mut p4), LookupResult::Bypass);
        }

        // 2. 615 GPU_GET_INFO_V2 (580B, new static indices 0x43/0x46/0x47).
        let mut gi = [0u8; 580];
        wr_u32(&mut gi, 0, 3);
        wr_u32(&mut gi, 4, 0x43);
        wr_u32(&mut gi, 12, 0x46);
        wr_u32(&mut gi, 20, 0x47);
        let tok = match cache.lookup_or_prepare(1, 0x2080, CMD_SUBDEV_GPU_GET_INFO_V2, &mut gi) {
            LookupResult::Miss(t) => t,
            other => panic!("expected Miss for 580B GPU_GET_INFO_V2, got {other:?}"),
        };
        wr_u32(&mut gi, 8, 1);
        wr_u32(&mut gi, 16, 0);
        wr_u32(&mut gi, 24, 1);
        assert!(cache.store_prepared(tok, &gi));
        let mut gi2 = [0u8; 580];
        wr_u32(&mut gi2, 0, 3);
        wr_u32(&mut gi2, 4, 0x43);
        wr_u32(&mut gi2, 12, 0x46);
        wr_u32(&mut gi2, 20, 0x47);
        assert_eq!(
            cache.lookup_or_prepare(1, 0x2080, CMD_SUBDEV_GPU_GET_INFO_V2, &mut gi2),
            LookupResult::Hit
        );
        assert_eq!(rd_u32(&gi2, 8), 1);
        assert_eq!(rd_u32(&gi2, 24), 1);

        // 3. 615 GPU_GET_NAME_STRING (68B) and GPU_GET_SKYLINE_INFO (688B) cache cleanly.
        let mut nm = [0u8; 68];
        let tok = match cache.lookup_or_prepare(1, 0x2080, CMD_SUBDEV_GPU_GET_NAME_STRING, &mut nm) {
            LookupResult::Miss(t) => t,
            other => panic!("expected Miss for 68B NAME_STRING, got {other:?}"),
        };
        nm[4..20].copy_from_slice(b"NVIDIA CMP 170HX");
        assert!(cache.store_prepared(tok, &nm));
        let mut nm2 = [0u8; 68];
        assert_eq!(
            cache.lookup_or_prepare(1, 0x2080, CMD_SUBDEV_GPU_GET_NAME_STRING, &mut nm2),
            LookupResult::Hit
        );
        assert_eq!(&nm2[4..20], b"NVIDIA CMP 170HX");

        let mut sky = [0u8; 688];
        let tok = match cache.lookup_or_prepare(1, 0x2080, CMD_SUBDEV_GPU_GET_SKYLINE_INFO, &mut sky) {
            LookupResult::Miss(t) => t,
            other => panic!("expected Miss for 688B SKYLINE_INFO, got {other:?}"),
        };
        wr_u32(&mut sky, 684, 3);
        assert!(cache.store_prepared(tok, &sky));
        let mut sky2 = [0u8; 688];
        assert_eq!(
            cache.lookup_or_prepare(1, 0x2080, CMD_SUBDEV_GPU_GET_SKYLINE_INFO, &mut sky2),
            LookupResult::Hit
        );
        assert_eq!(rd_u32(&sky2, 684), 3);

        // 4. 615 FB_GET_INFO_V2: 0x3c..=0x43 are static; 0x44 (HEAP_RECLAIMABLE) MUST bypass!
        assert!(is_static_fb_info_index(0x3c));
        assert!(is_static_fb_info_index(0x43));
        assert!(!is_static_fb_info_index(0x44));
        let mut fb_dyn = [0u8; 1028];
        wr_u32(&mut fb_dyn, 0, 1);
        wr_u32(&mut fb_dyn, 4, 0x44);
        assert_eq!(
            cache.lookup_or_prepare(1, 0x2080, CMD_SUBDEV_FB_GET_INFO_V2, &mut fb_dyn),
            LookupResult::Bypass
        );

        // 5. 615 MSENC_GET_CAPS_V2 preserves all 6 capsTbl bytes (0..6) and sanitizes pad (6..8).
        let mut ms = [0u8; 12];
        wr_u32(&mut ms, 8, 0);
        let tok = match cache.lookup_or_prepare(1, 0x0080, CMD_DEV_MSENC_GET_CAPS_V2, &mut ms) {
            LookupResult::Miss(t) => t,
            other => panic!("expected Miss for MSENC_GET_CAPS_V2, got {other:?}"),
        };
        ms[5] = 0x5a;
        ms[6] = 0xff;
        ms[7] = 0xff;
        assert!(cache.store_prepared(tok, &ms));
        let mut ms2 = [0u8; 12];
        assert_eq!(
            cache.lookup_or_prepare(1, 0x0080, CMD_DEV_MSENC_GET_CAPS_V2, &mut ms2),
            LookupResult::Hit
        );
        assert_eq!(ms2[5], 0x5a);
        assert_eq!(ms2[6], 0);
        assert_eq!(ms2[7], 0);
    }

    /// `MSENC_GET_CAPS_V2` is 12 bytes under both ABIs, so only the cache's ABI tells the stored
    /// reply sanitizer whether byte 5 is padding (580: capsTbl[5]) or data (615: capsTbl[6]).
    /// Bytes 6..8 are padding under both; `clear()` keeps the ABI.
    #[test]
    fn msenc_caps_v2_stored_reply_byte_5_follows_the_abi() {
        for abi_615 in [false, true] {
            let mut cache = make_cache();
            cache.set_abi_615(abi_615);
            for round in 0..2 {
                let mut req = [0u8; 12];
                wr_u32(&mut req, 8, 1); // instanceId (the key)
                let tok = match cache.lookup_or_prepare(1, 0x0080, CMD_DEV_MSENC_GET_CAPS_V2, &mut req)
                {
                    LookupResult::Miss(t) => t,
                    other => panic!("expected Miss for MSENC_GET_CAPS_V2, got {other:?}"),
                };
                let reply = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x5a, 0xff, 0xff, 1, 0, 0, 0];
                assert!(cache.store_prepared(tok, &reply));
                let mut hit = [0u8; 12];
                wr_u32(&mut hit, 8, 1);
                assert_eq!(
                    cache.lookup_or_prepare(1, 0x0080, CMD_DEV_MSENC_GET_CAPS_V2, &mut hit),
                    LookupResult::Hit
                );
                let byte5 = if abi_615 { 0x5a } else { 0 };
                assert_eq!(
                    hit,
                    [0x11, 0x22, 0x33, 0x44, 0x55, byte5, 0, 0, 1, 0, 0, 0],
                    "abi_615={abi_615} round={round}"
                );
                cache.clear();
            }
        }
    }
}
