//! 615.71.09 GA100 GSP-RM GMCAPI / NVKV boot handshake, MSGQ v2.0 MCTP+NVDM
//! transport, and versioned RPC wire codecs derived from the MIT-licensed
//! 615.71.09 open-gpu-kernel-modules sources.
//!
//! Design notes for `no_std` kernel module builds:
//! - `#![forbid(unsafe_code)]`: pure safe Rust over byte slices.
//! - Zero-GOT byte copy/zero loops using `core::hint::black_box` to avoid
//!   `memcpy@GOTPCREL` / `memset@GOTPCREL` in kernel object code.
//! - Large client/decode helpers are marked `#[inline(never)]` and operate on
//!   caller-supplied heap buffers so kernel stack frames stay <= 1024 bytes.

use nv_rs_abi::NvStatus;

use crate::gpu::{
    gsp_boot::{
        msgq_615_statq_link, GspSystemInfo580Inputs, Msgq615RxPop, Msgq615State, StatQueue615,
        MAX_USER_VA_X86_64_4LEVEL, MSGQ_615_ELEMENT_MAX_BYTES, MSGQ_615_HDR_BYTES_NO_ENC, NV_PGSP_MSGQ_HEAD_0,
        NV_PGSP_MSGQ_TAIL_0, NV_PGSP_QUEUE_HEAD_0, NV_PGSP_QUEUE_TAIL_0,
    },
    gsp_falcon_hs::RM_FLCN_BL_DMEM_DESC_BYTES,
    gsp_cuda_mem_580::func_580,
    gsp_rpc::{
        event, func, gmcapi_cmd, Error, GspPostNocatRecord, GspUnlockRegistryConfig, RpcHeader,
        NVDM_MAX_PAYLOAD_615, NVDM_TYPE_GMCAPI, NVDM_TYPE_RM_RPC, RPC_HEADER_BYTES,
    },
    gsp_rpc_580::{
        AllocRootRequest580, DupObjectParams580, FbRegionInfo580, FreeParams580, Gsp580Host,
        GspRmAllocHeader580, GspRmControlHeader580, GspStaticConfigInfo580, OsErrorLog580,
        RpcCallReply580, RpcWait, TailCopyPolicy, ENGINE_CAPS_WORDS_580, MAX_FB_REGIONS_580,
        RMAPI_RPC_FLAGS_COPYOUT_ON_ERROR,
    },
};

/// `VGX_MAJOR_VERSION_NUMBER` in 615.71.09 (`vgpu_version.h`).
pub const VGX_MAJOR_VERSION_615: u32 = 0x2f;
/// `VGX_MINOR_VERSION_NUMBER` in 615.71.09 (`vgpu_version.h`).
pub const VGX_MINOR_VERSION_615: u32 = 0x06;
/// `NV_BUILD_CHANGELIST_NUM` in 615.71.09 (`nvBldVer.h`).
pub const NV_BUILD_CHANGELIST_615: u32 = 38_888_698;
/// `NV_VERSION_STRING` in 615.71.09 (`nvUnixVersion.h`).
pub const NV_VERSION_STRING_615: &str = "615.71.09";
/// `NV_RM_DRIVER_NAME` sent in `NVGMC_SI_KERNEL_DRIVER_NAME`.
pub const NV_KERNEL_DRIVER_NAME_615: &str = "NVRM";

/// Largest unencrypted 615.71.09 RPC / GMCAPI payload (`65536 - 24 = 65512 = 0xffe8`).
pub const MAX_RPC_SIZE_615: usize = NVDM_MAX_PAYLOAD_615;
/// `sizeof(GMCAPI_HEADER)` (`gmcapi_base.h`).
pub const GMCAPI_HEADER_BYTES: usize = 40;
/// `maxStaticInfoDataSize` requested in `kgspSendInitRpcs_IMPL` (`48 KiB`).
pub const GMCAPI_GSP_INIT_MAX_RESP_BYTES: usize = 48 * 1024;
/// `GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE` (`gmcapi_base.h`).
pub const GMCAPI_RESPONSE_FLAG: u32 = 0x0100_0000;
/// `GMCAPI_HEADER_COMMAND_ID_MASK` (`gmcapi_base.h`).
pub const GMCAPI_CMD_ID_MASK: u32 = 0x00ff_ffff;
/// `GMCAPI_HEADER_COMMAND_FLAGS_INVALID_MASK` (`gmcapi_base.h`).
pub const GMCAPI_CMD_FLAGS_INVALID_MASK: u32 = 0xfe00_0000;

/// Exact byte sizes of 615.71.09 wire structs verified via GCC against open-gpu-kernel-modules 615.71.09.
pub const GMCAPI_GSP_SUSPEND_PARAMS_BYTES: usize = 8;
pub const GSP_LOAD_EXEC_GENERIC_BOOTLOADER_PARAMS_BYTES: usize = 112;
pub const GSP_LOAD_EXEC_HS_BINARY_PARAMS_BYTES: usize = 80;
pub const MAP_MEMORY_DMA_615_BYTES: usize = 56;
pub const UNMAP_MEMORY_DMA_615_BYTES: usize = 48;
pub const RC_TRIGGERED_615_BYTES: usize = 64;

/// Maximum number of consecutive `MCTP_MAGIC_SEEN` stale frames ignored per receive attempt
/// (matches `message_queue_cpu.c` resiliency cap).
const MAX_STALE_IGNORES: u32 = 16;

// -----------------------------------------------------------------------------
// Zero-GOT byte helpers
// -----------------------------------------------------------------------------

#[inline]
fn zero_bytes(buf: &mut [u8]) {
    let mut i = 0usize;
    while i < buf.len() {
        buf[i] = core::hint::black_box(0u8);
        i += 1;
    }
}

#[inline]
fn copy_bytes(dst: &mut [u8], src: &[u8]) {
    let n = if dst.len() < src.len() {
        dst.len()
    } else {
        src.len()
    };
    let mut i = 0usize;
    while i < n {
        dst[i] = core::hint::black_box(src[i]);
        i += 1;
    }
}

#[inline]
fn rd_u32(src: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
}

#[inline]
fn rd_u64(src: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        src[off],
        src[off + 1],
        src[off + 2],
        src[off + 3],
        src[off + 4],
        src[off + 5],
        src[off + 6],
        src[off + 7],
    ])
}

#[inline]
fn wr_u32(dst: &mut [u8], off: usize, v: u32) {
    let b = v.to_le_bytes();
    dst[off] = core::hint::black_box(b[0]);
    dst[off + 1] = core::hint::black_box(b[1]);
    dst[off + 2] = core::hint::black_box(b[2]);
    dst[off + 3] = core::hint::black_box(b[3]);
}

#[inline]
fn wr_u64(dst: &mut [u8], off: usize, v: u64) {
    let b = v.to_le_bytes();
    let mut i = 0usize;
    while i < 8 {
        dst[off + i] = core::hint::black_box(b[i]);
        i += 1;
    }
}

// -----------------------------------------------------------------------------
// GMCAPI header & payload structs (`gmcapi_base.h`, `gmcapi_gsp.h`, `rmgspseq.h`)
// -----------------------------------------------------------------------------

/// 40-byte `GMCAPI_HEADER` (`gmcapi_base.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GmcApiHeader {
    pub command: u32,
    pub size: u32,
    pub sequence: u64,
    /// `request.max_response_size` on requests; `response.status` on responses.
    pub status_or_max_resp: u32,
}

impl GmcApiHeader {
    pub const fn new_request(command: u32, size: u32, sequence: u64, max_resp: u32) -> Self {
        Self {
            command,
            size,
            sequence,
            status_or_max_resp: max_resp,
        }
    }

    pub const fn is_response(&self) -> bool {
        (self.command & GMCAPI_RESPONSE_FLAG) != 0
    }

    pub const fn command_id(&self) -> u32 {
        self.command & GMCAPI_CMD_ID_MASK
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < GMCAPI_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_bytes(&mut out[..GMCAPI_HEADER_BYTES]);
        wr_u32(out, 0x00, self.command);
        wr_u32(out, 0x04, self.size);
        wr_u64(out, 0x08, self.sequence);
        wr_u32(out, 0x10, self.status_or_max_resp);
        Ok(GMCAPI_HEADER_BYTES)
    }

    pub fn decode(src: &[u8]) -> Result<Self, Error> {
        if src.len() < GMCAPI_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let command = rd_u32(src, 0x00);
        if (command & GMCAPI_CMD_FLAGS_INVALID_MASK) != 0 {
            return Err(Error::BadSignature);
        }
        Ok(Self {
            command,
            size: rd_u32(src, 0x04),
            sequence: rd_u64(src, 0x08),
            status_or_max_resp: rd_u32(src, 0x10),
        })
    }
}

/// 8-byte `GmcApiGspSuspendParams` (`gmcapi_gsp.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GspSuspendParams615 {
    pub flags: u64,
}

impl GspSuspendParams615 {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < GMCAPI_GSP_SUSPEND_PARAMS_BYTES {
            return Err(Error::BufferTooSmall);
        }
        wr_u64(out, 0x00, self.flags);
        Ok(GMCAPI_GSP_SUSPEND_PARAMS_BYTES)
    }
}

/// 112-byte `GspLoadExecGenericBootloaderParams` (`rmgspseq.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspLoadExecGenericBootloaderParams {
    pub dmem_desc: [u8; RM_FLCN_BL_DMEM_DESC_BYTES],
    pub dmem_desc_size: u32,
    pub addr_space: u32,
    pub cpu_cache_attrib: u32,
}

impl GspLoadExecGenericBootloaderParams {
    pub fn decode(src: &[u8]) -> Result<Self, Error> {
        if src.len() < GSP_LOAD_EXEC_GENERIC_BOOTLOADER_PARAMS_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let mut dmem_desc = [0u8; RM_FLCN_BL_DMEM_DESC_BYTES];
        copy_bytes(&mut dmem_desc, &src[..RM_FLCN_BL_DMEM_DESC_BYTES]);
        Ok(Self {
            dmem_desc,
            dmem_desc_size: rd_u32(src, 0x54),
            addr_space: rd_u32(src, 0x58),
            cpu_cache_attrib: rd_u32(src, 0x5c),
        })
    }
}

/// 80-byte `GspLoadExecHsBinaryParams` (`rmgspseq.h`, GA102+ only; decoded for completeness).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspLoadExecHsBinaryParams {
    pub imem_phys_addr: u64,
    pub dmem_phys_addr: u64,
    pub ucode_imem_va: u32,
    pub ucode_imem_pa: u32,
    pub ucode_imem_size: u32,
    pub ucode_dmem_va: u32,
    pub ucode_dmem_pa: u32,
    pub ucode_dmem_size: u32,
    pub hs_sig_dmem_addr: u32,
    pub engine_id_mask: u32,
    pub ucode_id: u32,
    pub fuse_ver: u32,
    pub addr_space: u32,
    pub cpu_cache_attrib: u32,
}

impl GspLoadExecHsBinaryParams {
    pub fn decode(src: &[u8]) -> Result<Self, Error> {
        if src.len() < GSP_LOAD_EXEC_HS_BINARY_PARAMS_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            imem_phys_addr: rd_u64(src, 0x00),
            dmem_phys_addr: rd_u64(src, 0x08),
            ucode_imem_va: rd_u32(src, 0x20),
            ucode_imem_pa: rd_u32(src, 0x24),
            ucode_imem_size: rd_u32(src, 0x28),
            ucode_dmem_va: rd_u32(src, 0x2c),
            ucode_dmem_pa: rd_u32(src, 0x30),
            ucode_dmem_size: rd_u32(src, 0x34),
            hs_sig_dmem_addr: rd_u32(src, 0x38),
            engine_id_mask: rd_u32(src, 0x3c),
            ucode_id: rd_u32(src, 0x40),
            fuse_ver: rd_u32(src, 0x44),
            addr_space: rd_u32(src, 0x48),
            cpu_cache_attrib: rd_u32(src, 0x4c),
        })
    }
}

// -----------------------------------------------------------------------------
// Changed 615.71.09 RPC payload structs (`g_rpc-structures.h`)
// -----------------------------------------------------------------------------

/// 615.71.09 `rpc_map_memory_dma_v2C_05` (`NVOS46_PARAMETERS_v2C_05`, 56 bytes).
/// Same size as 580 `v03_00`, adding `kind_override` in the former 4-byte pad at `+0x24`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapMemoryDmaParams615 {
    pub h_client: u32,
    pub h_device: u32,
    pub h_dma: u32,
    pub h_memory: u32,
    pub offset: u64,
    pub length: u64,
    pub flags: u32,
    pub kind_override: u32,
    pub dma_offset: u64,
    pub status: u32,
}

impl MapMemoryDmaParams615 {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < MAP_MEMORY_DMA_615_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_bytes(&mut out[..MAP_MEMORY_DMA_615_BYTES]);
        wr_u32(out, 0x00, self.h_client);
        wr_u32(out, 0x04, self.h_device);
        wr_u32(out, 0x08, self.h_dma);
        wr_u32(out, 0x0c, self.h_memory);
        wr_u64(out, 0x10, self.offset);
        wr_u64(out, 0x18, self.length);
        wr_u32(out, 0x20, self.flags);
        wr_u32(out, 0x24, self.kind_override);
        wr_u64(out, 0x28, self.dma_offset);
        wr_u32(out, 0x30, self.status);
        Ok(MAP_MEMORY_DMA_615_BYTES)
    }

    pub fn decode(src: &[u8]) -> Result<Self, Error> {
        if src.len() < MAP_MEMORY_DMA_615_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32(src, 0x00),
            h_device: rd_u32(src, 0x04),
            h_dma: rd_u32(src, 0x08),
            h_memory: rd_u32(src, 0x0c),
            offset: rd_u64(src, 0x10),
            length: rd_u64(src, 0x18),
            flags: rd_u32(src, 0x20),
            kind_override: rd_u32(src, 0x24),
            dma_offset: rd_u64(src, 0x28),
            status: rd_u32(src, 0x30),
        })
    }
}

/// 615.71.09 `rpc_unmap_memory_dma_v2C_05` (`NVOS47_PARAMETERS_v2C_05`, 48 bytes).
/// Grew from 40 B (`v03_00`) by inserting `size: u64` at `+0x20`, shifting `status` to `+0x28`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnmapMemoryDmaParams615 {
    pub h_client: u32,
    pub h_device: u32,
    pub h_dma: u32,
    pub h_memory: u32,
    pub flags: u32,
    pub dma_offset: u64,
    pub size: u64,
    pub status: u32,
}

impl UnmapMemoryDmaParams615 {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < UNMAP_MEMORY_DMA_615_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_bytes(&mut out[..UNMAP_MEMORY_DMA_615_BYTES]);
        wr_u32(out, 0x00, self.h_client);
        wr_u32(out, 0x04, self.h_device);
        wr_u32(out, 0x08, self.h_dma);
        wr_u32(out, 0x0c, self.h_memory);
        wr_u32(out, 0x10, self.flags);
        wr_u64(out, 0x18, self.dma_offset);
        wr_u64(out, 0x20, self.size);
        wr_u32(out, 0x28, self.status);
        Ok(UNMAP_MEMORY_DMA_615_BYTES)
    }

    pub fn decode(src: &[u8]) -> Result<Self, Error> {
        if src.len() < UNMAP_MEMORY_DMA_615_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32(src, 0x00),
            h_device: rd_u32(src, 0x04),
            h_dma: rd_u32(src, 0x08),
            h_memory: rd_u32(src, 0x0c),
            flags: rd_u32(src, 0x10),
            dma_offset: rd_u64(src, 0x18),
            size: rd_u64(src, 0x20),
            status: rd_u32(src, 0x28),
        })
    }
}

/// 615.71.09 `rpc_rc_triggered_v17_02` (64-byte fixed header before `rcJournalBuffer[]`,
/// verified against `open-gpu-kernel-modules 615.71.09 src/nvidia/generated/g_rpc-structures.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RcTriggeredHeader615 {
    pub nv2080_engine_type: u32,
    pub chid: u32,
    pub gfid: u32,
    pub except_level: u32,
    pub except_type: u32,
    pub scope: u32,
    pub partition_attribution_id: u16,
    pub mmu_fault_addr: u64,
    pub mmu_fault_type: u32,
    pub b_callback_needed: bool,
    pub rc_channel_info_type: u32,
    pub instblk_addr_lo: u32,
    pub instblk_addr_hi: u32,
    pub instblk_aperture: u32,
    pub rc_journal_buffer_size: u32,
}

impl RcTriggeredHeader615 {
    pub fn decode(src: &[u8]) -> Result<Self, Error> {
        if src.len() < RC_TRIGGERED_615_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let fault_lo = rd_u32(src, 0x1c);
        let fault_hi = rd_u32(src, 0x20);
        Ok(Self {
            nv2080_engine_type: rd_u32(src, 0x00),
            chid: rd_u32(src, 0x04),
            gfid: rd_u32(src, 0x08),
            except_level: rd_u32(src, 0x0c),
            except_type: rd_u32(src, 0x10),
            scope: rd_u32(src, 0x14),
            partition_attribution_id: u16::from_le_bytes([src[0x18], src[0x19]]),
            mmu_fault_addr: u64::from(fault_lo) | (u64::from(fault_hi) << 32),
            mmu_fault_type: rd_u32(src, 0x24),
            b_callback_needed: src[0x28] != 0,
            rc_channel_info_type: rd_u32(src, 0x2c),
            instblk_addr_lo: rd_u32(src, 0x30),
            instblk_addr_hi: rd_u32(src, 0x34),
            instblk_aperture: rd_u32(src, 0x38),
            rc_journal_buffer_size: rd_u32(src, 0x3c),
        })
    }
}

// -----------------------------------------------------------------------------
// NVKV encoder / decoder (`nvkv.h` / `nvkv.c`)
// -----------------------------------------------------------------------------

pub const NVKV_OPCODE_IMM32: u64 = 0;
pub const NVKV_OPCODE_SEQ32: u64 = 1;
pub const NVKV_OPCODE_SEQ64: u64 = 2;
pub const NVKV_OPCODE_ARRAY8: u64 = 3;
pub const NVKV_OPCODE_ARRAY32: u64 = 4;
pub const NVKV_OPCODE_ARRAY64: u64 = 5;

#[inline]
const fn nvkv_insn(opcode: u64, idx: u16, key: u16, imm_or_count: u32) -> u64 {
    ((imm_or_count as u64) << 32)
        | ((opcode & 0xf) << 28)
        | (((idx as u64) & 0xfff) << 16)
        | (key as u64)
}

/// Safe `no_std` NVKV stream encoder writing 8-byte-aligned instructions into `buf`.
pub struct NvkvWriter<'a> {
    buf: &'a mut [u8],
    word_pos: usize,
    word_limit: usize,
    overflowed: bool,
}

impl<'a> NvkvWriter<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        let word_limit = buf.len() / 8;
        Self {
            buf,
            word_pos: 0,
            word_limit,
            overflowed: false,
        }
    }

    pub fn set_imm32(&mut self, idx: u16, key: u16, val: u32) {
        if self.word_pos + 1 > self.word_limit {
            self.overflowed = true;
            return;
        }
        wr_u64(
            self.buf,
            self.word_pos * 8,
            nvkv_insn(NVKV_OPCODE_IMM32, idx, key, val),
        );
        self.word_pos += 1;
    }

    pub fn set_seq32(&mut self, idx: u16, start_key: u16, vals: &[u32]) {
        let words_data = vals.len().div_ceil(2);
        let need = 1 + words_data;
        if self.word_pos + need > self.word_limit {
            self.overflowed = true;
            return;
        }
        wr_u64(
            self.buf,
            self.word_pos * 8,
            nvkv_insn(NVKV_OPCODE_SEQ32, idx, start_key, vals.len() as u32),
        );
        let base = (self.word_pos + 1) * 8;
        zero_bytes(&mut self.buf[base..base + words_data * 8]);
        let mut i = 0usize;
        while i < vals.len() {
            wr_u32(self.buf, base + i * 4, vals[i]);
            i += 1;
        }
        self.word_pos += need;
    }

    pub fn set_seq64(&mut self, idx: u16, start_key: u16, vals: &[u64]) {
        let need = 1 + vals.len();
        if self.word_pos + need > self.word_limit {
            self.overflowed = true;
            return;
        }
        wr_u64(
            self.buf,
            self.word_pos * 8,
            nvkv_insn(NVKV_OPCODE_SEQ64, idx, start_key, vals.len() as u32),
        );
        let mut i = 0usize;
        while i < vals.len() {
            wr_u64(self.buf, (self.word_pos + 1 + i) * 8, vals[i]);
            i += 1;
        }
        self.word_pos += need;
    }

    pub fn set_array8(&mut self, idx: u16, key: u16, bytes: &[u8]) {
        let words_data = bytes.len().div_ceil(8);
        let need = 1 + words_data;
        if self.word_pos + need > self.word_limit {
            self.overflowed = true;
            return;
        }
        wr_u64(
            self.buf,
            self.word_pos * 8,
            nvkv_insn(NVKV_OPCODE_ARRAY8, idx, key, bytes.len() as u32),
        );
        let base = (self.word_pos + 1) * 8;
        zero_bytes(&mut self.buf[base..base + words_data * 8]);
        copy_bytes(&mut self.buf[base..base + bytes.len()], bytes);
        self.word_pos += need;
    }

    pub fn set_array32(&mut self, idx: u16, key: u16, vals: &[u32]) {
        let words_data = vals.len().div_ceil(2);
        let need = 1 + words_data;
        if self.word_pos + need > self.word_limit {
            self.overflowed = true;
            return;
        }
        wr_u64(
            self.buf,
            self.word_pos * 8,
            nvkv_insn(NVKV_OPCODE_ARRAY32, idx, key, vals.len() as u32),
        );
        let base = (self.word_pos + 1) * 8;
        zero_bytes(&mut self.buf[base..base + words_data * 8]);
        let mut i = 0usize;
        while i < vals.len() {
            wr_u32(self.buf, base + i * 4, vals[i]);
            i += 1;
        }
        self.word_pos += need;
    }

    pub fn set_array64(&mut self, idx: u16, key: u16, vals: &[u64]) {
        let need = 1 + vals.len();
        if self.word_pos + need > self.word_limit {
            self.overflowed = true;
            return;
        }
        wr_u64(
            self.buf,
            self.word_pos * 8,
            nvkv_insn(NVKV_OPCODE_ARRAY64, idx, key, vals.len() as u32),
        );
        let mut i = 0usize;
        while i < vals.len() {
            wr_u64(self.buf, (self.word_pos + 1 + i) * 8, vals[i]);
            i += 1;
        }
        self.word_pos += need;
    }

    /// `nvkvSetString8`: writes `s` bytes plus NUL terminator (count = `s.len() + 1`),
    /// zero-padded to an 8-byte boundary.
    pub fn set_string8(&mut self, idx: u16, key: u16, s: &str) {
        let raw = s.as_bytes();
        let mut slen = 0usize;
        while slen < raw.len() && raw[slen] != 0 {
            slen += 1;
        }
        let size = slen + 1;
        let words_data = size.div_ceil(8);
        let need = 1 + words_data;
        if self.word_pos + need > self.word_limit {
            self.overflowed = true;
            return;
        }
        wr_u64(
            self.buf,
            self.word_pos * 8,
            nvkv_insn(NVKV_OPCODE_ARRAY8, idx, key, size as u32),
        );
        let base = (self.word_pos + 1) * 8;
        zero_bytes(&mut self.buf[base..base + words_data * 8]);
        copy_bytes(&mut self.buf[base..base + slen], &raw[..slen]);
        self.word_pos += need;
    }

    pub fn finish(self) -> Result<usize, Error> {
        if self.overflowed {
            Err(Error::BufferTooSmall)
        } else {
            Ok(self.word_pos * 8)
        }
    }
}

/// One decoded NVKV key/value item passed to the decoder callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NvkvValue<'a> {
    U32(u32),
    U64(u64),
    Array8(&'a [u8]),
    /// Little-endian 32-bit array bytes (`len == count * 4`).
    Array32 { bytes: &'a [u8], count: usize },
    /// Little-endian 64-bit array bytes (`len == count * 8`).
    Array64 { bytes: &'a [u8], count: usize },
}

/// Decodes an 8-byte-aligned NVKV stream matching `nvkv.c:nvkvDecode`.
#[inline(never)]
pub fn nvkv_decode<F>(bytes: &[u8], mut handler: F) -> Result<(), Error>
where
    F: FnMut(u16, u16, NvkvValue<'_>) -> Result<bool, Error>,
{
    if bytes.len() % 8 != 0 {
        return Err(Error::BadSignature);
    }
    let max_words = bytes.len() / 8;
    let mut wi = 0usize;
    while wi < max_words {
        let insn = rd_u64(bytes, wi * 8);
        wi += 1;
        let mut key = (insn & 0xffff) as u16;
        let idx = ((insn >> 16) & 0xfff) as u16;
        let opcode = (insn >> 28) & 0xf;
        let imm_or_count = (insn >> 32) as u32;
        match opcode {
            NVKV_OPCODE_IMM32 => {
                if !handler(idx, key, NvkvValue::U32(imm_or_count))? {
                    return Ok(());
                }
            }
            NVKV_OPCODE_SEQ32 => {
                let count = imm_or_count as usize;
                let words = count.div_ceil(2);
                if wi + words > max_words {
                    return Err(Error::BufferTooSmall);
                }
                let base = wi * 8;
                let mut i = 0usize;
                while i < count {
                    let v = rd_u32(bytes, base + i * 4);
                    if !handler(idx, key, NvkvValue::U32(v))? {
                        return Ok(());
                    }
                    key = key.wrapping_add(1);
                    i += 1;
                }
                wi += words;
            }
            NVKV_OPCODE_SEQ64 => {
                let count = imm_or_count as usize;
                if wi + count > max_words {
                    return Err(Error::BufferTooSmall);
                }
                let mut i = 0usize;
                while i < count {
                    let v = rd_u64(bytes, (wi + i) * 8);
                    if !handler(idx, key, NvkvValue::U64(v))? {
                        return Ok(());
                    }
                    key = key.wrapping_add(1);
                    i += 1;
                }
                wi += count;
            }
            NVKV_OPCODE_ARRAY8 => {
                let count = imm_or_count as usize;
                let words = count.div_ceil(8);
                if wi + words > max_words {
                    return Err(Error::BufferTooSmall);
                }
                let base = wi * 8;
                if !handler(idx, key, NvkvValue::Array8(&bytes[base..base + count]))? {
                    return Ok(());
                }
                wi += words;
            }
            NVKV_OPCODE_ARRAY32 => {
                let count = imm_or_count as usize;
                let words = count.div_ceil(2);
                if wi + words > max_words {
                    return Err(Error::BufferTooSmall);
                }
                let base = wi * 8;
                let nbytes = count * 4;
                if !handler(
                    idx,
                    key,
                    NvkvValue::Array32 {
                        bytes: &bytes[base..base + nbytes],
                        count,
                    },
                )? {
                    return Ok(());
                }
                wi += words;
            }
            NVKV_OPCODE_ARRAY64 => {
                let count = imm_or_count as usize;
                if wi + count > max_words {
                    return Err(Error::BufferTooSmall);
                }
                let base = wi * 8;
                let nbytes = count * 8;
                if !handler(
                    idx,
                    key,
                    NvkvValue::Array64 {
                        bytes: &bytes[base..base + nbytes],
                        count,
                    },
                )? {
                    return Ok(());
                }
                wi += count;
            }
            _ => return Err(Error::BadSignature),
        }
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// NVGMC System Info (CPU -> GSP) keys (`gmcapi_system_info.h`, `_unstable.h`)
// -----------------------------------------------------------------------------

pub mod nvgmc_si {
    pub const PCI_DEVICE_ID: u16 = 0x0001;
    pub const PCI_SUB_DEVICE_ID: u16 = 0x0002;
    pub const PCI_REVISION_ID: u16 = 0x0003;
    pub const PCI_CONFIG_MIRROR_BASE: u16 = 0x0010;
    pub const PCI_CONFIG_MIRROR_SIZE: u16 = 0x0011;
    pub const PCIE_ATOMICS_CPL_DEV_CAP_MASK: u16 = 0x0020;
    pub const CHIPSET: u16 = 0x0030;
    pub const CHIPSET_L1SS_ENABLE: u16 = 0x0031;
    pub const HYPERVISOR_TYPE: u16 = 0x0040;
    pub const VIRTUAL_CONFIG_BITS: u16 = 0x0041;
    pub const PCIE_POWER_CONTROL_VALUE: u16 = 0x0050;
    pub const PF0_DEVICE_CONTROL2_REG: u16 = 0x0051;
    pub const PCIE_LINK_CAP: u16 = 0x0052;
    pub const GRID_BUILD_CSP: u16 = 0x0060;
    pub const HOST_ARCH: u16 = 0x0070;
    pub const HOST_ARCH_X86_64: u32 = 1;
    pub const HOST_OS_TYPE: u16 = 0x0071;
    pub const HOST_OS_TYPE_UNIX: u32 = 1;
    pub const HOST_PAGE_SIZE: u16 = 0x0078;
    pub const VF_TOTAL_VFS: u16 = 0x0080;
    pub const VF_FIRST_VF_OFFSET: u16 = 0x0081;
    pub const FHB_BUSINFO_REVISION_ID: u16 = 0x0090;
    pub const CHIPSET_BUSINFO_REVISION_ID: u16 = 0x0091;

    pub const PCIE_FLAGS: u16 = 0x1000;
    pub const PCIE_FLAG_GPU_BEHIND_BRIDGE: u64 = 1 << 0;
    pub const PCIE_FLAG_FLR_SUPPORTED: u64 = 1 << 1;
    pub const PCIE_FLAG_64B_BAR0_SUPPORTED: u64 = 1 << 2;
    pub const PCIE_FLAG_MNOC_AVAILABLE: u64 = 1 << 3;
    pub const PCIE_FLAG_UPSTREAM_L0S_UNSUPPORTED: u64 = 1 << 4;
    pub const PCIE_FLAG_UPSTREAM_L1_UNSUPPORTED: u64 = 1 << 5;
    pub const PCIE_FLAG_UPSTREAM_ADDRESS_VALID: u64 = 1 << 10;

    pub const PLATFORM_FLAGS: u16 = 0x1001;
    pub const PLATFORM_FLAG_IS_PASSTHRU: u64 = 1 << 1;
    pub const PLATFORM_FLAG_IS_PRIMARY: u64 = 1 << 2;

    pub const FEATURE_FLAGS: u16 = 0x1002;
    pub const FEATURE_FLAG_CLOCK_BOOST_SUPPORTED: u64 = 1 << 4;

    pub const VF_FLAGS: u16 = 0x1003;
    pub const VF_FLAG_64BIT_BAR0: u64 = 1 << 0;
    pub const VF_FLAG_64BIT_BAR1: u64 = 1 << 1;
    pub const VF_FLAG_64BIT_BAR2: u64 = 1 << 2;

    pub const GPU_PHYS_ADDR: u16 = 0x1010;
    pub const GPU_PHYS_FB_ADDR: u16 = 0x1011;
    pub const GPU_PHYS_INST_ADDR: u16 = 0x1012;
    pub const GPU_PHYS_IO_ADDR: u16 = 0x1013;

    pub const NV_DOMAIN_BUS_DEVICE_FUNC: u16 = 0x1020;
    pub const NOTIFY_OP_SHARED_SURF_PHYS_ADDR: u16 = 0x1022;

    pub const PCIE_ATOMICS_OP_MASK: u16 = 0x1030;
    pub const CONSOLE_MEM_SIZE: u16 = 0x1031;
    pub const MAX_USER_VA: u16 = 0x1032;
    /// Unstable chipset PDB flags (`gmcapi_system_info_unstable.h`).
    pub const CL_FLAGS: u16 = 0x1033;
    pub const CL_FLAG_PCIE_CONFIG_ACCESSIBLE: u64 = 1 << 0;
    pub const CL_FLAG_ASLM_SUPPORTS_FAST_LINK_UPGRADE: u64 = 1 << 4;
    pub const CL_FLAG_ASLM_SUPPORTS_GEN2_LINK_UPGRADE: u64 = 1 << 6;
    pub const CL_FLAG_IS_CHIPSET_IN_ASPM_POR_LIST: u64 = 1 << 7;
    pub const CL_FLAG_PCIE_FORCE_GEN2_ENABLE: u64 = 1 << 19;
    pub const CL_FLAG_IS_CHIPSET_IO_COHERENT: u64 = 1 << 32;
    pub const CL_FLAG_WAR_AMD_5107271: u64 = 1 << 37;
    /// `CS_AMD_X370` (`nvdevid.h` chipset ID for AMD Family 17h/19h Zen/EPYC platforms).
    pub const CS_AMD_X370: u32 = 67;
    /// `OS_HYPERVISOR_UNKNOWN` (`nv-hypervisor.h`: 0=XEN..3=KVM, 4=UNKNOWN/bare-metal).
    pub const OS_HYPERVISOR_UNKNOWN: u32 = 4;

    pub const SYS_TIMER_OFFSET_NS: u16 = 0x1040;

    pub const VF_FIRST_BAR0_ADDRESS: u16 = 0x1050;
    pub const VF_FIRST_BAR1_ADDRESS: u16 = 0x1051;
    pub const VF_FIRST_BAR2_ADDRESS: u16 = 0x1052;

    pub const FHB_BUSINFO: u16 = 0x1090;
    pub const CHIPSET_BUSINFO: u16 = 0x1091;

    pub const KERNEL_DRIVER_NAME: u16 = 0x1100;
    pub const KERNEL_DRIVER_VERSION_STRING: u16 = 0x1101;
    pub const KERNEL_DRIVER_CHANGELIST: u16 = 0x1102;

    pub const UNSTABLE_INTERFACE_SUPPORT: u16 = 0x1110;
    pub const UNSTABLE_SUPPORT_RPC: u32 = 1 << 0;
    pub const UNSTABLE_SUPPORT_EVENTS: u32 = 1 << 1;

    pub const REGKEY_NAME: u16 = 0x3070;
    pub const REGKEY_VALUE_U32: u16 = 0x3071;
    pub const REGKEY_VALUE_STRING: u16 = 0x3072;
    pub const REGKEY_VALUE_BINARY: u16 = 0x3073;
}

/// Encodes 615.71.09 SystemInfo + unlock registry keys into an NVKV stream for
/// `GMCAPI_CMD_GSP_INIT` (`kernel_gsp.c:_kgspEncodeSystemInfo` + `_kgspEncodePackedRegistryKeys`).
#[inline(never)]
pub fn encode_gsp_system_info_615(
    inp: &GspSystemInfo580Inputs,
    reg: GspUnlockRegistryConfig,
    out: &mut [u8],
) -> Result<usize, Error> {
    let mut w = NvkvWriter::new(out);

    let pci_dev_id = (u32::from(inp.device) << 16) | u32::from(inp.vendor);
    let pci_sub_id = (u32::from(inp.subdevice) << 16) | u32::from(inp.subvendor);
    let pci_rev_id = u32::from(inp.revision);
    w.set_seq32(0, nvgmc_si::PCI_DEVICE_ID, &[pci_dev_id, pci_sub_id, pci_rev_id]);

    w.set_seq64(
        0,
        nvgmc_si::GPU_PHYS_ADDR,
        &[inp.bar0_phys, inp.bar1_phys, inp.bar2_phys, 0],
    );
    let dbf = (u64::from(inp.domain) << 32)
        | (u64::from(inp.bus & 0xff) << 8)
        | u64::from(inp.slot & 0x1f);
    w.set_seq64(0, nvgmc_si::NV_DOMAIN_BUS_DEVICE_FUNC, &[dbf]);
    if inp.notify_op_surface_pa != 0 {
        w.set_seq64(0, nvgmc_si::NOTIFY_OP_SHARED_SURF_PHYS_ADDR, &[inp.notify_op_surface_pa]);
    }
    w.set_imm32(0, nvgmc_si::HOST_ARCH, nvgmc_si::HOST_ARCH_X86_64);
    w.set_imm32(0, nvgmc_si::HOST_OS_TYPE, nvgmc_si::HOST_OS_TYPE_UNIX);

    w.set_seq32(
        0,
        nvgmc_si::PCI_CONFIG_MIRROR_BASE,
        &[inp.pci_config_mirror_base, inp.pci_config_mirror_size],
    );
    w.set_imm32(0, nvgmc_si::CHIPSET_L1SS_ENABLE, 0);
    w.set_seq32(0, nvgmc_si::PCIE_POWER_CONTROL_VALUE, &[0, 0, inp.link_cap]);
    w.set_seq64(0, nvgmc_si::PCIE_ATOMICS_OP_MASK, &[0]);
    w.set_imm32(0, nvgmc_si::PCIE_ATOMICS_CPL_DEV_CAP_MASK, 0);

    let max_user_va = if inp.max_user_va != 0 {
        inp.max_user_va
    } else {
        MAX_USER_VA_X86_64_4LEVEL
    };
    w.set_seq64(0, nvgmc_si::CONSOLE_MEM_SIZE, &[0, max_user_va]);

    // Chipset info: match Stock 615 clSyncWithGsp (IO coherent + ASLM link upgrade +
    // optional PCIE_FORCE_GEN2_ENABLE + AMD EPYC/Zen CS_AMD_X370 when AMD host bridge present).
    let mut cl_flags = nvgmc_si::CL_FLAG_PCIE_CONFIG_ACCESSIBLE
        | nvgmc_si::CL_FLAG_ASLM_SUPPORTS_FAST_LINK_UPGRADE
        | nvgmc_si::CL_FLAG_ASLM_SUPPORTS_GEN2_LINK_UPGRADE
        | nvgmc_si::CL_FLAG_IS_CHIPSET_IO_COHERENT;
    let (chipset_id, chipset_businfo) = if inp.fhb_vendor == 0x1022 {
        cl_flags |= nvgmc_si::CL_FLAG_IS_CHIPSET_IN_ASPM_POR_LIST | nvgmc_si::CL_FLAG_WAR_AMD_5107271;
        (nvgmc_si::CS_AMD_X370, (0x1022u64 << 16) | 0x790eu64)
    } else {
        (0u32, 0u64)
    };
    if inp.cl_force_gen2_enable || reg.force_enable_gen2 == Some(1) {
        cl_flags |= nvgmc_si::CL_FLAG_PCIE_FORCE_GEN2_ENABLE;
    }
    w.set_seq64(0, nvgmc_si::CL_FLAGS, &[cl_flags]);
    let fhb_businfo = (u64::from(inp.fhb_vendor) << 16) | u64::from(inp.fhb_device);
    w.set_seq64(0, nvgmc_si::FHB_BUSINFO, &[fhb_businfo, chipset_businfo]);
    w.set_seq32(0, nvgmc_si::FHB_BUSINFO_REVISION_ID, &[0, 0]);
    w.set_imm32(0, nvgmc_si::CHIPSET, chipset_id);

    w.set_imm32(0, nvgmc_si::HOST_PAGE_SIZE, 4096);
    // Default to OS_HYPERVISOR_UNKNOWN (4 = bare metal); sending 0 advertises OS_HYPERVISOR_XEN,
    // which causes GSP-RM to lock down PCIe Gen3/Gen4 link speed transitions.
    let hypervisor_type = inp
        .hypervisor_type
        .unwrap_or(nvgmc_si::OS_HYPERVISOR_UNKNOWN);
    w.set_seq32(0, nvgmc_si::HYPERVISOR_TYPE, &[hypervisor_type, 0]);

    w.set_seq32(
        0,
        nvgmc_si::VF_TOTAL_VFS,
        &[inp.total_vfs, inp.first_vf_offset],
    );
    w.set_seq64(
        0,
        nvgmc_si::VF_FIRST_BAR0_ADDRESS,
        &[inp.vf_bar0, inp.vf_bar1, inp.vf_bar2],
    );
    w.set_seq64(0, nvgmc_si::SYS_TIMER_OFFSET_NS, &[0]);
    w.set_imm32(0, nvgmc_si::GRID_BUILD_CSP, 0);

    let mut pcie_flags = 0u64;
    if inp.gpu_behind_bridge {
        pcie_flags |= nvgmc_si::PCIE_FLAG_GPU_BEHIND_BRIDGE;
    }
    if inp.flr_supported {
        pcie_flags |= nvgmc_si::PCIE_FLAG_FLR_SUPPORTED;
    }
    if inp.bar0_64bit {
        pcie_flags |= nvgmc_si::PCIE_FLAG_64B_BAR0_SUPPORTED;
    }
    if inp.upstream_l0s_unsupported {
        pcie_flags |= nvgmc_si::PCIE_FLAG_UPSTREAM_L0S_UNSUPPORTED;
    }
    if inp.upstream_l1_unsupported {
        pcie_flags |= nvgmc_si::PCIE_FLAG_UPSTREAM_L1_UNSUPPORTED;
    }
    if inp.upstream_address_valid {
        pcie_flags |= nvgmc_si::PCIE_FLAG_UPSTREAM_ADDRESS_VALID;
    }

    let mut platform_flags = 0u64;
    if inp.is_passthru {
        platform_flags |= nvgmc_si::PLATFORM_FLAG_IS_PASSTHRU;
    }
    if inp.is_primary {
        platform_flags |= nvgmc_si::PLATFORM_FLAG_IS_PRIMARY;
    }

    let feature_flags = nvgmc_si::FEATURE_FLAG_CLOCK_BOOST_SUPPORTED;

    let mut vf_flags = 0u64;
    if inp.vf_bar1_64bit {
        vf_flags |= nvgmc_si::VF_FLAG_64BIT_BAR1;
    }
    if inp.vf_bar2_64bit {
        vf_flags |= nvgmc_si::VF_FLAG_64BIT_BAR2;
    }

    w.set_seq64(
        0,
        nvgmc_si::PCIE_FLAGS,
        &[pcie_flags, platform_flags, feature_flags, vf_flags],
    );

    w.set_string8(0, nvgmc_si::KERNEL_DRIVER_NAME, NV_KERNEL_DRIVER_NAME_615);
    w.set_string8(
        0,
        nvgmc_si::KERNEL_DRIVER_VERSION_STRING,
        NV_VERSION_STRING_615,
    );
    w.set_imm32(0, nvgmc_si::KERNEL_DRIVER_CHANGELIST, NV_BUILD_CHANGELIST_615);
    // Required so GSP-RM enables vGPU RPCs (`GSP_RM_ALLOC`, `GSP_RM_CONTROL`, etc.) and events.
    w.set_imm32(
        0,
        nvgmc_si::UNSTABLE_INTERFACE_SUPPORT,
        nvgmc_si::UNSTABLE_SUPPORT_RPC | nvgmc_si::UNSTABLE_SUPPORT_EVENTS,
    );

    // Pack the same unlock registry keys as `pack_unlock_registry` via NVKV REGKEY_NAME/VALUE_U32.
    let mut emit_dword = |name: &str, val: u32| {
        w.set_string8(0, nvgmc_si::REGKEY_NAME, name);
        w.set_imm32(0, nvgmc_si::REGKEY_VALUE_U32, val);
    };
    if reg.enable_resizable_bar {
        emit_dword("EnableResizableBar", 1);
    }
    if reg.enable_dyn_bar1_p2p {
        emit_dword("RMDynBar1P2PEnable", 1);
        emit_dword("RMDisableFeatureDisablement", 1);
        emit_dword("RMForceP2PType", 2);
    }
    if reg.unpriv_profiling {
        emit_dword("RMRestrictProfilingToAdminUsers", 0);
    }
    if reg.disable_ecc {
        emit_dword("RMEnableEcc", 0);
    }
    if let Some(speed) = reg.pcie_link_speed {
        emit_dword("RMPcieLinkSpeed", speed);
    }
    if let Some(gen2) = reg.force_enable_gen2 {
        emit_dword("RmForceEnableGen2", gen2);
    }
    emit_dword("RMSetClientRMAllocatedCtxBuffer", 1);
    emit_dword("RMSplitVasMgmtServerClientRm", 0);

    w.finish()
}

// -----------------------------------------------------------------------------
// NVGMC Static Config (GSP -> CPU) keys (`gmcapi_gsp_config.h`)
// -----------------------------------------------------------------------------

pub mod nvgmc_sc {
    pub const SKU_BOARD_ID: u16 = 0x0001;
    pub const SKU_CONFIG_VERSION: u16 = 0x0002;
    pub const SKU_BUSINESS_CYCLE: u16 = 0x0003;
    pub const CHIP_SUB_REV: u16 = 0x0004;
    pub const EMULATION_REV1: u16 = 0x0005;

    pub const FB_REGION_COUNT: u16 = 0x0010;
    pub const FB_REGION_PERFORMANCE: u16 = 0x0011;
    pub const FB_REGION_FLAGS: u16 = 0x0012;
    pub const FB_REGION_TAG: u16 = 0x0013;

    pub const PDI: u16 = 0x0020;

    pub const VBIOS_SUB_VENDOR: u16 = 0x0050;
    pub const VBIOS_SUB_DEVICE: u16 = 0x0051;
    pub const VBIOS_REVISION: u16 = 0x0052;
    pub const VBIOS_OEM_REVISION: u16 = 0x0053;

    pub const SRIOV_MAX_GFID: u16 = 0x0200;
    pub const VGX_VERSION: u16 = 0x0210;

    pub const INTERNAL_CLIENT_HANDLE: u16 = 0x0ff0;
    pub const INTERNAL_DEVICE_HANDLE: u16 = 0x0ff1;
    pub const INTERNAL_SUBDEVICE_HANDLE: u16 = 0x0ff2;

    pub const BRANDING: u16 = 0x1000;
    pub const MISC_FEATURES: u16 = 0x1001;
    pub const POWER_FEATURES: u16 = 0x1002;

    pub const FB_LENGTH: u16 = 0x1010;
    pub const FB_REGION_BASE: u16 = 0x1011;
    pub const FB_REGION_LIMIT: u16 = 0x1012;
    pub const FB_REGION_RESERVED: u16 = 0x1013;

    pub const BAR1_PDE_BASE: u16 = 0x1020;
    pub const BAR2_PDE_BASE: u16 = 0x1021;

    pub const ECID_INFO: u16 = 0x1040;
    pub const VMMU_SEGMENT_SIZE: u16 = 0x1050;

    pub const WPR_LAYOUT_NON_WPR_HEAP_OFFSET: u16 = 0x1080;
    pub const WPR_LAYOUT_FRTS_OFFSET: u16 = 0x1081;

    pub const ENGINE_MASK: u16 = 0x1100;

    pub const SRIOV_BAR0_SIZE: u16 = 0x1200;
    pub const SRIOV_BAR1_SIZE: u16 = 0x1201;
    pub const SRIOV_BAR2_SIZE: u16 = 0x1202;

    pub const GPU_NAME_STRING: u16 = 0x2000;
    pub const GPU_SHORT_NAME_STRING: u16 = 0x2001;
    pub const GPU_GID_SHA1: u16 = 0x2002;
    pub const CHIP_SKU: u16 = 0x2003;
    pub const CHIP_SKU_MODIFIER: u16 = 0x2004;
    pub const PROJECT: u16 = 0x2005;
    pub const PROJECT_SKU: u16 = 0x2006;
    pub const PROJECT_SKU_MODIFIER: u16 = 0x2007;
    pub const CDP: u16 = 0x2008;
}

/// 615.71.09 static config fields returned via `GMCAPI_CMD_GSP_INIT` NVKV that do not exist in
/// `GspStaticConfigInfo580`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GspStaticConfigExt615 {
    pub vgx_version: u32,
    pub pdi_valid: bool,
    pub pdi: u64,
    pub is_cmp_sku: bool,
    pub vbios_revision: u32,
    pub vbios_oem_revision: u32,
    pub bus_reset_required: bool,
    pub sys_l2_cache_coherent: bool,
    pub chip_sub_rev: u32,
    pub emulation_rev1: u32,
    pub vmmu_segment_size: u64,
}

impl GspStaticConfigExt615 {
    pub const fn zeroed() -> Self {
        Self {
            vgx_version: 0,
            pdi_valid: false,
            pdi: 0,
            is_cmp_sku: false,
            vbios_revision: 0,
            vbios_oem_revision: 0,
            bus_reset_required: false,
            sys_l2_cache_coherent: false,
            chip_sub_rev: 0,
            emulation_rev1: 0,
            vmmu_segment_size: 0,
        }
    }

    pub fn reset_in_place(&mut self) {
        self.vgx_version = 0;
        self.pdi_valid = false;
        self.pdi = 0;
        self.is_cmp_sku = false;
        self.vbios_revision = 0;
        self.vbios_oem_revision = 0;
        self.bus_reset_required = false;
        self.sys_l2_cache_coherent = false;
        self.chip_sub_rev = 0;
        self.emulation_rev1 = 0;
        self.vmmu_segment_size = 0;
    }
}

/// Converts `(NVGMC_ENGINE_TYPE, index)` into `RM_ENGINE_TYPE` (`gpu_engine_type.c`).
pub const fn gmc_engine_id_to_rm_engine_type(gmc_type: u32, idx: u32) -> Option<u32> {
    match gmc_type {
        0x01 if idx < 8 => Some(0x01 + idx),
        0x02 if idx < 20 => Some(0x09 + idx),
        0x03 if idx < 8 => Some(0x1d + idx),
        0x04 if idx < 4 => Some(0x25 + idx),
        0x05 if idx == 0 => Some(0x29),
        0x06 if idx == 0 => Some(0x2a),
        0x07 if idx == 0 => Some(0x2b),
        0x08 if idx == 0 => Some(0x2c),
        0x09 if idx == 0 => Some(0x2d),
        0x0a if idx == 0 => Some(0x2e),
        0x0b if idx == 0 => Some(0x2f),
        0x0c if idx == 0 => Some(0x30),
        0x0d if idx == 0 => Some(0x31),
        0x0e if idx == 0 => Some(0x32),
        0x0f if idx == 0 => Some(0x33),
        0x10 if idx == 0 => Some(0x34),
        0x11 if idx == 0 => Some(0x35),
        0x12 if idx < 8 => Some(0x36 + idx),
        0x13 if idx < 2 => Some(0x3e + idx),
        _ => None,
    }
}

/// Populates `engine_caps` (`NVGPU_SET_ENGINE_CAPS_MASK`) from `NVGMC_SC_ENGINE_MASK` array64.
pub fn apply_gmc_engine_masks(
    caps: &mut [u32; ENGINE_CAPS_WORDS_580],
    masks_le: &[u8],
    count: usize,
    start_type: u32,
) {
    let mut i = 0usize;
    while i < count {
        let mask = rd_u64(masks_le, i * 8);
        if mask != 0 {
            let gmc_type = start_type.wrapping_add(i as u32);
            let mut bit = 0u32;
            while bit < 64 {
                if (mask & (1u64 << bit)) != 0 {
                    if let Some(rm_id) = gmc_engine_id_to_rm_engine_type(gmc_type, bit) {
                        let word = (rm_id / 32) as usize;
                        if word < caps.len() {
                            caps[word] |= 1u32 << (rm_id % 32);
                        }
                    }
                }
                bit += 1;
            }
        }
        i += 1;
    }
}

#[inline]
fn copy_cstr_field(dst: &mut [u8], src: &[u8]) {
    zero_bytes(dst);
    let max_copy = if dst.is_empty() { 0 } else { dst.len() - 1 };
    let mut i = 0usize;
    while i < src.len() && i < max_copy && src[i] != 0 {
        dst[i] = core::hint::black_box(src[i]);
        i += 1;
    }
}

/// Resets `out_580` and `out_ext` in place and decodes a 615.71.09 `GMCAPI_CMD_GSP_INIT` NVKV
/// reply into both structures (`kernel_gsp.c:_kgspDecodeGspStaticInfo`).
#[inline(never)]
pub fn decode_gsp_static_info_615(
    nvkv_bytes: &[u8],
    out_580: &mut GspStaticConfigInfo580,
    out_ext: &mut GspStaticConfigExt615,
) -> Result<(), Error> {
    zero_bytes(&mut out_580.gr_caps_bits);
    out_580.gid_index = 0;
    out_580.gid_flags = 0;
    out_580.gid_length = 0;
    zero_bytes(&mut out_580.gid_data);
    out_580.sku_board_id = 0;
    out_580.sku_config_version = 0;
    out_580.sku_business_cycle = 0;
    zero_bytes(&mut out_580.chip_sku);
    zero_bytes(&mut out_580.chip_sku_mod);
    zero_bytes(&mut out_580.project);
    zero_bytes(&mut out_580.project_sku);
    out_580.num_fb_regions = 0;
    let mut r = 0usize;
    while r < MAX_FB_REGIONS_580 {
        out_580.fb_regions[r] = FbRegionInfo580::zeroed();
        r += 1;
    }
    out_580.sriov_total_vfs = 0;
    out_580.sriov_first_vf_offset = 0;
    out_580.sriov_bar0_size = 0;
    out_580.sriov_bar1_size = 0;
    out_580.sriov_bar2_size = 0;
    out_580.sriov_max_gfid = 0;
    out_580.engine_caps = [0; ENGINE_CAPS_WORDS_580];
    out_580.poison_fuse_enabled = false;
    out_580.fb_length = 0;
    out_580.fbio_mask = 0;
    out_580.fb_bus_width = 0;
    out_580.fb_ram_type = 0;
    out_580.fbp_mask = 0;
    out_580.l2_cache_size = 0;
    zero_bytes(&mut out_580.gpu_name);
    zero_bytes(&mut out_580.gpu_short_name);
    out_580.is_internal_sku = false;
    out_580.is_quadro = false;
    out_580.is_tesla = false;
    out_580.is_titan = false;
    out_580.is_mig_supported = false;
    out_580.bar1_pde_base = 0;
    out_580.bar2_pde_base = 0;
    out_580.vbios_valid = false;
    out_580.vbios_sub_vendor = 0;
    out_580.vbios_sub_device = 0;
    out_580.page_retirement_supported = false;
    out_580.split_vas_between_server_client_rm = false;
    out_580.cl_rootport_needs_nosnoop_war = false;
    out_580.displayless_max_heads = 0;
    out_580.displayless_max_pixels = 0;
    out_580.h_internal_client = 0;
    out_580.h_internal_device = 0;
    out_580.h_internal_subdevice = 0;
    out_580.self_hosted_mode = false;
    out_580.ats_supported = false;
    out_580.is_gpu_uefi = false;
    out_580.is_efi_init = false;
    out_580.ecid = [[0; 3]; 2];
    out_580.fw_wpr_non_wpr_heap_offset = 0;
    out_580.fw_wpr_frts_offset = 0;
    out_580.system_reboot_required = false;
    out_ext.reset_in_place();

    nvkv_decode(nvkv_bytes, |idx, key, val| {
        let i = idx as usize;
        match (key, val) {
            (nvgmc_sc::GPU_NAME_STRING, NvkvValue::Array8(b)) if idx == 0 => {
                copy_cstr_field(&mut out_580.gpu_name, b);
            }
            (nvgmc_sc::GPU_SHORT_NAME_STRING, NvkvValue::Array8(b)) if idx == 0 => {
                copy_cstr_field(&mut out_580.gpu_short_name, b);
            }
            (nvgmc_sc::GPU_GID_SHA1, NvkvValue::Array8(b)) if idx == 0 => {
                let n = b.len().min(out_580.gid_data.len());
                copy_bytes(&mut out_580.gid_data[..n], &b[..n]);
                out_580.gid_length = n as u32;
            }
            (nvgmc_sc::SKU_BOARD_ID, NvkvValue::U32(v)) if idx == 0 => out_580.sku_board_id = v,
            (nvgmc_sc::SKU_CONFIG_VERSION, NvkvValue::U32(v)) if idx == 0 => {
                out_580.sku_config_version = v;
            }
            (nvgmc_sc::SKU_BUSINESS_CYCLE, NvkvValue::U32(v)) if idx == 0 => {
                out_580.sku_business_cycle = v;
            }
            (nvgmc_sc::CHIP_SUB_REV, NvkvValue::U32(v)) if idx == 0 => out_ext.chip_sub_rev = v,
            (nvgmc_sc::EMULATION_REV1, NvkvValue::U32(v)) if idx == 0 => out_ext.emulation_rev1 = v,
            (nvgmc_sc::CHIP_SKU, NvkvValue::Array8(b)) if idx == 0 => {
                copy_bytes(&mut out_580.chip_sku, b);
            }
            (nvgmc_sc::CHIP_SKU_MODIFIER, NvkvValue::Array8(b)) if idx == 0 => {
                copy_bytes(&mut out_580.chip_sku_mod, b);
            }
            (nvgmc_sc::PROJECT, NvkvValue::Array8(b)) if idx == 0 => {
                copy_bytes(&mut out_580.project, b);
            }
            (nvgmc_sc::PROJECT_SKU, NvkvValue::Array8(b)) if idx == 0 => {
                copy_bytes(&mut out_580.project_sku, b);
            }
            (nvgmc_sc::INTERNAL_CLIENT_HANDLE, NvkvValue::U32(v)) if idx == 0 => {
                out_580.h_internal_client = v;
            }
            (nvgmc_sc::INTERNAL_DEVICE_HANDLE, NvkvValue::U32(v)) if idx == 0 => {
                out_580.h_internal_device = v;
            }
            (nvgmc_sc::INTERNAL_SUBDEVICE_HANDLE, NvkvValue::U32(v)) if idx == 0 => {
                out_580.h_internal_subdevice = v;
            }
            (nvgmc_sc::FB_REGION_COUNT, NvkvValue::U32(v)) if idx == 0 => {
                out_580.num_fb_regions = v.min(MAX_FB_REGIONS_580 as u32);
            }
            (nvgmc_sc::FB_REGION_BASE, NvkvValue::U64(v)) if i < MAX_FB_REGIONS_580 => {
                out_580.fb_regions[i].base = v;
            }
            (nvgmc_sc::FB_REGION_LIMIT, NvkvValue::U64(v)) if i < MAX_FB_REGIONS_580 => {
                out_580.fb_regions[i].limit = v;
            }
            (nvgmc_sc::FB_REGION_RESERVED, NvkvValue::U64(v)) if i < MAX_FB_REGIONS_580 => {
                out_580.fb_regions[i].reserved = v;
            }
            (nvgmc_sc::FB_REGION_PERFORMANCE, NvkvValue::U32(v)) if i < MAX_FB_REGIONS_580 => {
                out_580.fb_regions[i].performance = v;
            }
            (nvgmc_sc::FB_REGION_FLAGS, NvkvValue::U32(v)) if i < MAX_FB_REGIONS_580 => {
                out_580.fb_regions[i].support_compressed = (v & 1) != 0;
                out_580.fb_regions[i].support_iso = (v & 2) != 0;
                out_580.fb_regions[i].protected = (v & 4) != 0;
            }
            (nvgmc_sc::FB_LENGTH, NvkvValue::U64(v)) if idx == 0 => out_580.fb_length = v,
            (nvgmc_sc::SRIOV_MAX_GFID, NvkvValue::U32(v)) if idx == 0 => {
                out_580.sriov_max_gfid = v;
            }
            (nvgmc_sc::SRIOV_BAR0_SIZE, NvkvValue::U64(v)) if idx == 0 => {
                out_580.sriov_bar0_size = v;
            }
            (nvgmc_sc::SRIOV_BAR1_SIZE, NvkvValue::U64(v)) if idx == 0 => {
                out_580.sriov_bar1_size = v;
            }
            (nvgmc_sc::SRIOV_BAR2_SIZE, NvkvValue::U64(v)) if idx == 0 => {
                out_580.sriov_bar2_size = v;
            }
            (nvgmc_sc::BAR1_PDE_BASE, NvkvValue::U64(v)) if idx == 0 => out_580.bar1_pde_base = v,
            (nvgmc_sc::BAR2_PDE_BASE, NvkvValue::U64(v)) if idx == 0 => out_580.bar2_pde_base = v,
            (nvgmc_sc::VMMU_SEGMENT_SIZE, NvkvValue::U64(v)) if idx == 0 => {
                out_ext.vmmu_segment_size = v;
            }
            (nvgmc_sc::PDI, NvkvValue::U64(v)) if idx == 0 => {
                out_ext.pdi = v;
                out_ext.pdi_valid = true;
            }
            (nvgmc_sc::VBIOS_SUB_VENDOR, NvkvValue::U32(v)) if idx == 0 => {
                out_580.vbios_sub_vendor = v;
                out_580.vbios_valid = true;
            }
            (nvgmc_sc::VBIOS_SUB_DEVICE, NvkvValue::U32(v)) if idx == 0 => {
                out_580.vbios_sub_device = v;
                out_580.vbios_valid = true;
            }
            (nvgmc_sc::VBIOS_REVISION, NvkvValue::U32(v)) if idx == 0 => {
                out_ext.vbios_revision = v;
                out_580.vbios_valid = true;
            }
            (nvgmc_sc::VBIOS_OEM_REVISION, NvkvValue::U32(v)) if idx == 0 => {
                out_ext.vbios_oem_revision = v;
                out_580.vbios_valid = true;
            }
            (nvgmc_sc::WPR_LAYOUT_NON_WPR_HEAP_OFFSET, NvkvValue::U64(v)) if idx == 0 => {
                out_580.fw_wpr_non_wpr_heap_offset = v;
            }
            (nvgmc_sc::WPR_LAYOUT_FRTS_OFFSET, NvkvValue::U64(v)) if idx == 0 => {
                out_580.fw_wpr_frts_offset = v;
            }
            (nvgmc_sc::BRANDING, NvkvValue::U64(v)) if idx == 0 => {
                out_580.is_quadro = (v & 1) != 0;
                out_580.is_tesla = ((v >> 4) & 1) != 0;
                out_580.is_titan = ((v >> 5) & 1) != 0;
                out_ext.is_cmp_sku = ((v >> 8) & 1) != 0;
            }
            (nvgmc_sc::MISC_FEATURES, NvkvValue::U64(v)) if idx == 0 => {
                out_580.is_mig_supported = (v & 1) != 0;
                out_580.self_hosted_mode = ((v >> 1) & 1) != 0;
                out_580.ats_supported = ((v >> 2) & 1) != 0;
                out_580.is_gpu_uefi = ((v >> 3) & 1) != 0;
                out_580.is_efi_init = ((v >> 4) & 1) != 0;
                out_ext.bus_reset_required = ((v >> 5) & 1) != 0;
                out_580.page_retirement_supported = ((v >> 6) & 1) != 0;
                out_580.split_vas_between_server_client_rm = ((v >> 7) & 1) != 0;
                out_580.cl_rootport_needs_nosnoop_war = ((v >> 8) & 1) != 0;
                out_580.poison_fuse_enabled = ((v >> 9) & 1) != 0;
                out_ext.sys_l2_cache_coherent = ((v >> 10) & 1) != 0;
            }
            (nvgmc_sc::ENGINE_MASK, NvkvValue::Array64 { bytes, count }) => {
                apply_gmc_engine_masks(&mut out_580.engine_caps, bytes, count, u32::from(idx));
            }
            (nvgmc_sc::VGX_VERSION, NvkvValue::U32(v)) if idx == 0 => {
                out_ext.vgx_version = v;
            }
            _ => {}
        }
        Ok(true)
    })
}

// -----------------------------------------------------------------------------
// 615.71.09 Host Trait & Synchronous RPC / GMCAPI Client
// -----------------------------------------------------------------------------

/// Host hooks for 615.71.09 GSP-RM transport, extending [`Gsp580Host`] with
/// GMCAPI kernel command callbacks (`EXEC_GENERIC_BOOTLOADER`, `EXEC_HS_BINARY`,
/// `MMU_FAULT_QUEUED`).
pub trait Gsp615Host: Gsp580Host {
    fn exec_generic_bootloader(
        &mut self,
        _params: &GspLoadExecGenericBootloaderParams,
    ) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }

    fn exec_hs_binary(&mut self, _params: &GspLoadExecHsBinaryParams) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }

    fn on_gmcapi_event(&mut self, _command: u32, _payload: &[u8]) {}
}

/// 615.71.09 MSGQ v2.0 + MCTP/NVDM synchronous RPC and GMCAPI client.
#[derive(Clone, Copy, Debug)]
pub struct Gsp615RpcClient {
    pub mq: Msgq615State,
    pub rpc_seq: u32,
    pub gmcapi_seq: u64,
    pub gfid: u32,
    pub timeout_us: u32,
    pub max_rpc_size: usize,
    pub generic_bl_executed: u32,
    pub nocat_records_seen: u32,
    pub os_error_logs_seen: u32,
    pub mmu_faults_seen: u32,
    pub other_events_seen: u32,
    pub last_nocat: Option<GspPostNocatRecord>,
    pub last_os_error: Option<OsErrorLog580>,
    pub last_records_sent: u32,
    pub last_records_received: u32,
    pub queue_corrupt: bool,
}

impl Gsp615RpcClient {
    pub const fn new(timeout_us: u32) -> Self {
        Self {
            mq: Msgq615State::new(),
            rpc_seq: 0,
            gmcapi_seq: 1,
            gfid: 0,
            timeout_us,
            max_rpc_size: MAX_RPC_SIZE_615,
            generic_bl_executed: 0,
            nocat_records_seen: 0,
            os_error_logs_seen: 0,
            mmu_faults_seen: 0,
            other_events_seen: 0,
            last_nocat: None,
            last_os_error: None,
            last_records_sent: 0,
            last_records_received: 0,
            queue_corrupt: false,
        }
    }

    /// Initializes all fields in place without building a temporary struct on the stack.
    #[inline(never)]
    pub fn reset_in_place(&mut self, timeout_us: u32) {
        self.mq.reset_in_place();
        self.rpc_seq = 0;
        self.gmcapi_seq = 1;
        self.gfid = 0;
        self.timeout_us = timeout_us;
        self.max_rpc_size = MAX_RPC_SIZE_615;
        self.generic_bl_executed = 0;
        self.nocat_records_seen = 0;
        self.os_error_logs_seen = 0;
        self.mmu_faults_seen = 0;
        self.other_events_seen = 0;
        self.last_nocat = None;
        self.last_os_error = None;
        self.last_records_sent = 0;
        self.last_records_received = 0;
        self.queue_corrupt = false;
    }

    /// `GspStatusQueueInit`: polls `msgq_615_statq_link` until GSP creates its status queue
    /// header v2.0, links the RX ring, and writes `0` to `NV_PGSP_MSGQ_TAIL_0`.
    #[inline(never)]
    pub fn link_status_queue<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &[u8],
        timeout_us: u32,
    ) -> Result<StatQueue615, NvStatus> {
        let mut wait = RpcWait::start(host, timeout_us);
        loop {
            let elapsed_us = wait.elapsed_us(host);
            let expired = elapsed_us >= wait.timeout_us();
            host.flush_shared_mq();
            match msgq_615_statq_link(shared_mq) {
                Ok(st) => {
                    self.mq.link_rx(st);
                    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
                    host.write32(NV_PGSP_MSGQ_TAIL_0, 0)?;
                    return Ok(st);
                }
                Err(_) if !expired => {
                    wait.backoff_at(host, elapsed_us);
                }
                Err(_) => return Err(NvStatus(0x65)),
            }
        }
    }

    #[inline(never)]
    fn push_nvdm_wait_space<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        nvdm_type: u8,
        hdr: &[u8],
        part0: &[u8],
        part1: &[u8],
    ) -> Result<(), NvStatus> {
        if self.queue_corrupt {
            return Err(NvStatus(0x25));
        }
        let tx_tail = host.read32(NV_PGSP_QUEUE_TAIL_0)?;
        host.flush_shared_mq();
        if let Some(new_wp) =
            self.mq
                .tx_push_nvdm_parts(shared_mq, tx_tail, nvdm_type, hdr, part0, part1)
        {
            host.flush_shared_mq();
            if let Err(e) = host.write32(NV_PGSP_QUEUE_HEAD_0, new_wp) {
                self.queue_corrupt = true;
                return Err(e);
            }
            return Ok(());
        }
        let mut wait = RpcWait::start(host, self.timeout_us);
        loop {
            let elapsed_us = wait.elapsed_us(host);
            let expired = elapsed_us >= wait.timeout_us();
            let tx_tail = host.read32(NV_PGSP_QUEUE_TAIL_0)?;
            host.flush_shared_mq();
            if let Some(new_wp) =
                self.mq
                    .tx_push_nvdm_parts(shared_mq, tx_tail, nvdm_type, hdr, part0, part1)
            {
                host.flush_shared_mq();
                if let Err(e) = host.write32(NV_PGSP_QUEUE_HEAD_0, new_wp) {
                    self.queue_corrupt = true;
                    return Err(e);
                }
                return Ok(());
            }
            if expired {
                return Err(NvStatus(0x28));
            }
            wait.backoff_at(host, elapsed_us);
        }
    }

    /// Dispatches one incoming `NVDM_TYPE_RM_RPC` asynchronous event.
    #[inline(never)]
    pub fn handle_async_rpc_event<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        rpc: &RpcHeader,
        payload: &[u8],
    ) -> Result<(), NvStatus> {
        host.on_async_event(rpc.function, payload);
        if rpc.function == event::GSP_POST_NOCAT_RECORD {
            if let Ok(rec) = GspPostNocatRecord::decode(payload) {
                self.last_nocat = Some(rec);
            }
            self.nocat_records_seen = self.nocat_records_seen.saturating_add(1);
        } else if rpc.function == event::OS_ERROR_LOG {
            if let Ok(err) = OsErrorLog580::decode(payload) {
                self.last_os_error = Some(err);
            }
            self.os_error_logs_seen = self.os_error_logs_seen.saturating_add(1);
        } else if rpc.function == event::GSP_LOAD_EXEC_GENERIC_BOOTLOADER {
            let params = GspLoadExecGenericBootloaderParams::decode(payload)
                .map_err(|_| NvStatus(0x25))?;
            host.exec_generic_bootloader(&params)?;
            self.generic_bl_executed = self.generic_bl_executed.saturating_add(1);
        } else if rpc.function == event::GSP_LOAD_EXEC_HS_BINARY {
            let params = GspLoadExecHsBinaryParams::decode(payload).map_err(|_| NvStatus(0x25))?;
            host.exec_hs_binary(&params)?;
        } else {
            self.other_events_seen = self.other_events_seen.saturating_add(1);
        }
        Ok(())
    }

    /// Dispatches one incoming `NVDM_TYPE_GMCAPI` kernel command/event from GSP.
    #[inline(never)]
    pub fn handle_gmcapi_event<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        hdr: &GmcApiHeader,
        payload: &[u8],
    ) -> Result<(), NvStatus> {
        let cmd = hdr.command_id();
        host.on_gmcapi_event(cmd, payload);
        match cmd {
            gmcapi_cmd::EXEC_GENERIC_BOOTLOADER => {
                let params = GspLoadExecGenericBootloaderParams::decode(payload)
                    .map_err(|_| NvStatus(0x25))?;
                host.exec_generic_bootloader(&params)?;
                self.generic_bl_executed = self.generic_bl_executed.saturating_add(1);
            }
            gmcapi_cmd::EXEC_HS_BINARY => {
                let params =
                    GspLoadExecHsBinaryParams::decode(payload).map_err(|_| NvStatus(0x25))?;
                host.exec_hs_binary(&params)?;
            }
            gmcapi_cmd::MMU_FAULT_QUEUED => {
                self.mmu_faults_seen = self.mmu_faults_seen.saturating_add(1);
            }
            _ => {
                self.other_events_seen = self.other_events_seen.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Non-blocking pop of one queued message from the 615 status queue (for IRQ/idle drain).
    #[inline(never)]
    pub fn drain_one_event<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
    ) -> Result<Option<(u8, u32, usize)>, NvStatus> {
        let mut stale_left = MAX_STALE_IGNORES;
        loop {
            let rx_head = host.read32(NV_PGSP_MSGQ_HEAD_0)?;
            host.flush_shared_mq();
            match self.mq.rx_pop_frame(shared_mq, rx_head, rx_frame) {
                Ok(Msgq615RxPop::Empty) => return Ok(None),
                Ok(Msgq615RxPop::Stale { new_rx_tail }) => {
                    host.write32(NV_PGSP_MSGQ_TAIL_0, new_rx_tail)?;
                    if stale_left == 0 {
                        return Err(NvStatus(0x25));
                    }
                    stale_left -= 1;
                    continue;
                }
                Ok(Msgq615RxPop::Frame {
                    nvdm_type: nt,
                    payload_len,
                    new_rx_tail,
                    ..
                }) => {
                    host.flush_shared_mq();
                    host.write32(NV_PGSP_MSGQ_TAIL_0, new_rx_tail)?;
                    let body = &rx_frame
                        [MSGQ_615_HDR_BYTES_NO_ENC..MSGQ_615_HDR_BYTES_NO_ENC + payload_len];
                    if nt == NVDM_TYPE_RM_RPC {
                        let rpc = RpcHeader::decode(body).map_err(|_| NvStatus(0x25))?;
                        let rpc_len = rpc.length as usize;
                        if rpc_len < RPC_HEADER_BYTES || rpc_len > body.len() {
                            return Err(NvStatus(0x25));
                        }
                        let plen = rpc_len - RPC_HEADER_BYTES;
                        self.handle_async_rpc_event(
                            host,
                            &rpc,
                            &body[RPC_HEADER_BYTES..RPC_HEADER_BYTES + plen],
                        )?;
                        return Ok(Some((nt, rpc.function, plen)));
                    } else if nt == NVDM_TYPE_GMCAPI {
                        let gh = GmcApiHeader::decode(body).map_err(|_| NvStatus(0x25))?;
                        let plen = gh.size as usize;
                        if GMCAPI_HEADER_BYTES + plen > body.len() {
                            return Err(NvStatus(0x25));
                        }
                        if !gh.is_response() {
                            self.handle_gmcapi_event(
                                host,
                                &gh,
                                &body[GMCAPI_HEADER_BYTES..GMCAPI_HEADER_BYTES + plen],
                            )?;
                        }
                        return Ok(Some((nt, gh.command_id(), plen)));
                    } else {
                        self.other_events_seen = self.other_events_seen.saturating_add(1);
                        return Ok(Some((nt, 0, payload_len)));
                    }
                }
                Err(()) => {
                    self.queue_corrupt = true;
                    return Err(NvStatus(0x25));
                }
            }
        }
    }

    /// `kgspSendInitRpcs_IMPL`: sends synchronous `GMCAPI_CMD_GSP_INIT` (`0x0001_0001`),
    /// services incoming `EXEC_GENERIC_BOOTLOADER` and async events while waiting, and decodes
    /// the NVKV static config reply into `out_static` and `out_ext`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn gsp_init<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        nvkv_req: &[u8],
        out_static: &mut GspStaticConfigInfo580,
        out_ext: &mut GspStaticConfigExt615,
    ) -> Result<usize, NvStatus> {
        if rx_frame.len() < MSGQ_615_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let seq = self.gmcapi_seq;
        self.gmcapi_seq = self.gmcapi_seq.wrapping_add(1);
        let req_hdr = GmcApiHeader::new_request(
            gmcapi_cmd::GSP_INIT,
            nvkv_req.len() as u32,
            seq,
            GMCAPI_GSP_INIT_MAX_RESP_BYTES as u32,
        );
        let mut hdr_bytes = [0u8; GMCAPI_HEADER_BYTES];
        req_hdr
            .encode(&mut hdr_bytes)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        self.push_nvdm_wait_space(host, shared_mq, NVDM_TYPE_GMCAPI, &hdr_bytes, nvkv_req, &[])?;
        let mut wait = RpcWait::start(host, self.timeout_us);
        let mut stale_left = MAX_STALE_IGNORES;
        loop {
            let elapsed_us = wait.elapsed_us(host);
            let expired = elapsed_us >= wait.timeout_us();
            let rx_head = host.read32(NV_PGSP_MSGQ_HEAD_0)?;
            host.flush_shared_mq();
            match self.mq.rx_pop_frame(shared_mq, rx_head, rx_frame) {
                Ok(Msgq615RxPop::Empty) => {
                    if expired {
                        return Err(NvStatus(0x65));
                    }
                    wait.backoff_at(host, elapsed_us);
                }
                Ok(Msgq615RxPop::Stale { new_rx_tail }) => {
                    host.write32(NV_PGSP_MSGQ_TAIL_0, new_rx_tail)?;
                    if stale_left == 0 {
                        return Err(NvStatus(0x25));
                    }
                    stale_left -= 1;
                    wait.note_record();
                    if expired {
                        return Err(NvStatus(0x65));
                    }
                }
                Ok(Msgq615RxPop::Frame {
                    nvdm_type: nt,
                    payload_len,
                    new_rx_tail,
                    ..
                }) => {
                    host.flush_shared_mq();
                    host.write32(NV_PGSP_MSGQ_TAIL_0, new_rx_tail)?;
                    wait.note_record();
                    let body_start = MSGQ_615_HDR_BYTES_NO_ENC;
                    let body_end = body_start + payload_len;
                    if nt == NVDM_TYPE_GMCAPI {
                        let gh = GmcApiHeader::decode(&rx_frame[body_start..body_end])
                            .map_err(|_| NvStatus(0x25))?;
                        let plen = gh.size as usize;
                        if GMCAPI_HEADER_BYTES + plen > payload_len {
                            return Err(NvStatus(0x25));
                        }
                        let data_start = body_start + GMCAPI_HEADER_BYTES;
                        let data_end = data_start + plen;
                        if gh.is_response()
                            && gh.command_id() == gmcapi_cmd::GSP_INIT
                            && gh.sequence == seq
                        {
                            let status = NvStatus(gh.status_or_max_resp);
                            if status != NvStatus::OK {
                                return Err(status);
                            }
                            decode_gsp_static_info_615(
                                &rx_frame[data_start..data_end],
                                out_static,
                                out_ext,
                            )
                            .map_err(|_| NvStatus(0x25))?;
                            return Ok(plen);
                        } else if !gh.is_response() {
                            self.handle_gmcapi_event(host, &gh, &rx_frame[data_start..data_end])?;
                        }
                    } else if nt == NVDM_TYPE_RM_RPC {
                        if let Ok(rpc) = RpcHeader::decode(&rx_frame[body_start..body_end]) {
                            let rpc_len = rpc.length as usize;
                            if rpc_len >= RPC_HEADER_BYTES && rpc_len <= payload_len {
                                let pstart = body_start + RPC_HEADER_BYTES;
                                let pend = body_start + rpc_len;
                                self.handle_async_rpc_event(host, &rpc, &rx_frame[pstart..pend])?;
                            } else {
                                self.other_events_seen = self.other_events_seen.saturating_add(1);
                            }
                        } else {
                            self.other_events_seen = self.other_events_seen.saturating_add(1);
                        }
                    }
                    if expired {
                        return Err(NvStatus(0x65));
                    }
                }
                Err(()) => {
                    self.queue_corrupt = true;
                    return Err(NvStatus(0x25));
                }
            }
        }
    }

    /// Sends fire-and-forget `GMCAPI_CMD_GSP_SUSPEND` (`0x0001_0004`) to begin GSP-RM unload.
    #[inline(never)]
    pub fn gsp_suspend<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        flags: u64,
    ) -> Result<(), NvStatus> {
        let seq = self.gmcapi_seq;
        self.gmcapi_seq = self.gmcapi_seq.wrapping_add(1);
        let req_hdr = GmcApiHeader::new_request(
            gmcapi_cmd::GSP_SUSPEND,
            GMCAPI_GSP_SUSPEND_PARAMS_BYTES as u32,
            seq,
            0,
        );
        let mut hdr_bytes = [0u8; GMCAPI_HEADER_BYTES];
        let mut body = [0u8; GMCAPI_GSP_SUSPEND_PARAMS_BYTES];
        req_hdr
            .encode(&mut hdr_bytes)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        GspSuspendParams615 { flags }
            .encode(&mut body)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        self.push_nvdm_wait_space(host, shared_mq, NVDM_TYPE_GMCAPI, &hdr_bytes, &body, &[])
    }

    /// `kgspWaitForProcessorSuspend_TU102(..., bProcessRpcs = NV_TRUE)`: polls
    /// `NV_PGSP_FALCON_MAILBOX0` for `LIBOS_INTERRUPT_PROCESSOR_SUSPENDED` (`0x8000_0000`)
    /// while draining incoming 615 status-queue messages so GSP-RM cannot stall on a full
    /// ring before halting. Returns the number of drained status-queue messages on success.
    #[inline(never)]
    pub fn wait_for_processor_suspend<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        mailbox0_reg: u32,
        timeout_us: u32,
    ) -> Result<u32, NvStatus> {
        if rx_frame.len() < MSGQ_615_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let is_suspended = |val: u32| {
            !crate::gpu::chip_arch::is_bad_bar0_val(val)
                && (val & crate::gpu::gsp_falcon_hs::GSP_PROCESSOR_SUSPENDED) != 0
        };
        let mut wait = RpcWait::start(host, timeout_us);
        let mut drained = 0u32;
        loop {
            let elapsed_us = wait.elapsed_us(host);
            let expired = elapsed_us >= wait.timeout_us();
            let mbox = host.read32(mailbox0_reg)?;
            if is_suspended(mbox) {
                // Once GSP asserts SUSPENDED, stop draining immediately so no EXEC_* GMCAPI
                // request runs against an already-halted processor.
                return Ok(drained);
            }
            match self.drain_one_event(host, shared_mq, rx_frame) {
                Ok(Some(_)) => {
                    drained = drained.saturating_add(1);
                    wait.note_record();
                    if expired {
                        if is_suspended(host.read32(mailbox0_reg)?) {
                            return Ok(drained);
                        }
                        return Err(NvStatus(0x65));
                    }
                }
                Ok(None) => {
                    if expired {
                        return Err(NvStatus(0x65));
                    }
                    wait.backoff_at(host, elapsed_us);
                }
                Err(e) => {
                    if is_suspended(host.read32(mailbox0_reg)?) {
                        return Ok(drained);
                    }
                    return Err(e);
                }
            }
        }
    }

    #[inline(never)]
    fn recv_one_rpc_record<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        expected_func: u32,
        expected_seq: u32,
        wait: &mut RpcWait,
    ) -> Result<(RpcHeader, usize, usize), NvStatus> {
        if rx_frame.len() < MSGQ_615_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut stale_left = MAX_STALE_IGNORES;
        loop {
            let elapsed_us = wait.elapsed_us(host);
            let expired = elapsed_us >= wait.timeout_us();
            let rx_head = host.read32(NV_PGSP_MSGQ_HEAD_0)?;
            host.flush_shared_mq();
            match self.mq.rx_pop_frame(shared_mq, rx_head, rx_frame) {
                Ok(Msgq615RxPop::Empty) => {
                    if expired {
                        return Err(NvStatus(0x65));
                    }
                    wait.backoff_at(host, elapsed_us);
                }
                Ok(Msgq615RxPop::Stale { new_rx_tail }) => {
                    host.write32(NV_PGSP_MSGQ_TAIL_0, new_rx_tail)?;
                    if stale_left == 0 {
                        return Err(NvStatus(0x25));
                    }
                    stale_left -= 1;
                    wait.note_record();
                    if expired {
                        return Err(NvStatus(0x65));
                    }
                }
                Ok(Msgq615RxPop::Frame {
                    bytes: frame_bytes,
                    nvdm_type: nt,
                    payload_len,
                    new_rx_tail,
                }) => {
                    host.flush_shared_mq();
                    host.write32(NV_PGSP_MSGQ_TAIL_0, new_rx_tail)?;
                    wait.note_record();
                    let body_start = MSGQ_615_HDR_BYTES_NO_ENC;
                    let body_end = body_start + payload_len;
                    if nt == NVDM_TYPE_RM_RPC {
                        if let Ok(rpc) = RpcHeader::decode(&rx_frame[body_start..body_end]) {
                            let rpc_len = rpc.length as usize;
                            if rpc.function == expected_func && rpc.sequence == expected_seq {
                                if rpc_len < RPC_HEADER_BYTES
                                    || rpc_len > payload_len
                                    || rpc_len > self.max_rpc_size
                                {
                                    return Err(NvStatus(0x25));
                                }
                                return Ok((rpc, rpc_len - RPC_HEADER_BYTES, frame_bytes));
                            }
                            if rpc_len >= RPC_HEADER_BYTES && rpc_len <= payload_len {
                                let plen = rpc_len - RPC_HEADER_BYTES;
                                if rpc.function >= 0x1000 {
                                    let pstart = body_start + RPC_HEADER_BYTES;
                                    self.handle_async_rpc_event(
                                        host,
                                        &rpc,
                                        &rx_frame[pstart..pstart + plen],
                                    )?;
                                } else {
                                    self.other_events_seen =
                                        self.other_events_seen.saturating_add(1);
                                }
                            } else {
                                self.other_events_seen = self.other_events_seen.saturating_add(1);
                            }
                        } else {
                            self.other_events_seen = self.other_events_seen.saturating_add(1);
                        }
                    } else if nt == NVDM_TYPE_GMCAPI {
                        if let Ok(gh) = GmcApiHeader::decode(&rx_frame[body_start..body_end]) {
                            let plen = gh.size as usize;
                            if GMCAPI_HEADER_BYTES + plen <= payload_len && !gh.is_response() {
                                let dstart = body_start + GMCAPI_HEADER_BYTES;
                                self.handle_gmcapi_event(
                                    host,
                                    &gh,
                                    &rx_frame[dstart..dstart + plen],
                                )?;
                            } else {
                                self.other_events_seen = self.other_events_seen.saturating_add(1);
                            }
                        } else {
                            self.other_events_seen = self.other_events_seen.saturating_add(1);
                        }
                    }
                    if expired {
                        return Err(NvStatus(0x65));
                    }
                }
                Err(()) => {
                    self.queue_corrupt = true;
                    return Err(NvStatus(0x25));
                }
            }
        }
    }

    #[inline(never)]
    fn send_vectored_records<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        function: u32,
        tx_head: &[u8],
        tx_tail: &[u8],
    ) -> Result<(u32, u32), NvStatus> {
        let max_payload = self.max_rpc_size.saturating_sub(RPC_HEADER_BYTES);
        if max_payload == 0 || self.max_rpc_size > MAX_RPC_SIZE_615 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let total_payload = tx_head
            .len()
            .checked_add(tx_tail.len())
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        let _total_payload_u32 =
            u32::try_from(total_payload).map_err(|_| NvStatus::INVALID_ARGUMENT)?;

        let first_seq = self.rpc_seq;
        self.rpc_seq = self.rpc_seq.wrapping_add(1);

        // Stock 615 `_issueRpcLarge` (vgpu/rpc.c:2135-2141): each queue element carries
        // `rpc_message_header_v.length` bounded by `maxRpcSize` (65512 B = 65480 B body),
        // NOT the combined multi-record total.
        let first_len = total_payload.min(max_payload);
        let h0_len = tx_head.len().min(first_len);
        let t0_len = first_len - h0_len;
        let hdr = RpcHeader::request(function, first_len as u32, first_seq, self.gfid);
        let mut hdr_bytes = [0u8; RPC_HEADER_BYTES];
        hdr.encode(&mut hdr_bytes)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        self.push_nvdm_wait_space(
            host,
            shared_mq,
            NVDM_TYPE_RM_RPC,
            &hdr_bytes,
            &tx_head[..h0_len],
            &tx_tail[..t0_len],
        )?;

        let mut sent = first_len;
        let mut continuations = 0u32;
        while sent < total_payload {
            let chunk = (total_payload - sent).min(max_payload);
            let h_start = sent.min(tx_head.len());
            let h_end = (sent + chunk).min(tx_head.len());
            let h_slice = &tx_head[h_start..h_end];
            let t_take = chunk - h_slice.len();
            let t_start = sent.saturating_sub(tx_head.len());
            let t_slice = &tx_tail[t_start..t_start + t_take];

            let cseq = self.rpc_seq;
            self.rpc_seq = self.rpc_seq.wrapping_add(1);
            let mut chdr = RpcHeader::request(
                func::CONTINUATION_RECORD,
                chunk as u32,
                cseq,
                self.gfid,
            );
            // Match stock 615 `_issueRpcLarge` (vgpu/rpc.c:2168-2171): continuation headers
            // carry zeroed result fields rather than `0xffff_ffff`.
            chdr.rpc_result = 0;
            chdr.rpc_result_private = 0;
            chdr.encode(&mut hdr_bytes)
                .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
            self.push_nvdm_wait_space(
                host,
                shared_mq,
                NVDM_TYPE_RM_RPC,
                &hdr_bytes,
                h_slice,
                t_slice,
            )?;
            sent += chunk;
            continuations += 1;
        }
        Ok((first_seq, continuations))
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn recv_vectored_reply<H: Gsp615Host>(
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
        let max_body = self.max_rpc_size.saturating_sub(RPC_HEADER_BYTES);
        if max_body == 0 || self.max_rpc_size > MAX_RPC_SIZE_615 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if rx_frame.len() < MSGQ_615_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut wait = RpcWait::start(host, self.timeout_us);
        let (first_hdr, first_chunk, primary_frame_bytes) =
            self.recv_one_rpc_record(host, shared_mq, rx_frame, function, first_seq, &mut wait)?;
        let payload_base = MSGQ_615_HDR_BYTES_NO_ENC + RPC_HEADER_BYTES;

        // First copy the fixed header portion so OnInnerStatusOrFlag can inspect rx_head.
        let head_from_first = rx_head.len().min(first_chunk);
        if head_from_first > 0 {
            copy_bytes(
                &mut rx_head[..head_from_first],
                &rx_frame[payload_base..payload_base + head_from_first],
            );
        }
        let copy_tail = bidirectional
            && match tail_policy {
                TailCopyPolicy::OnTransportOk => first_hdr.rpc_result == 0,
                TailCopyPolicy::OnInnerStatusOrFlag {
                    status_off,
                    flags_off,
                    copyout_mask,
                } => {
                    if first_hdr.rpc_result != 0 || rx_head.len() < status_off + 4 {
                        false
                    } else if rd_u32(rx_head, status_off) == 0 {
                        true
                    } else if let Some(foff) = flags_off {
                        rx_head.len() >= foff + 4 && (rd_u32(rx_head, foff) & copyout_mask) != 0
                    } else {
                        false
                    }
                }
            };
        if copy_tail && first_chunk > head_from_first {
            let tail_avail = first_chunk - head_from_first;
            let want = rx_tail.len().min(tail_avail);
            if want > 0 {
                copy_bytes(
                    &mut rx_tail[..want],
                    &rx_frame[payload_base + head_from_first..payload_base + head_from_first + want],
                );
            }
        }
        let mut received = first_chunk;
        let mut records_received = 1u32;
        let mut wait_seq = first_seq.wrapping_add(1);
        let rx_cap = rx_head.len().saturating_add(rx_tail.len());

        // Stock 615 `_issueRpcLarge` (vgpu/rpc.c:2241-2281): receive continuation records
        // ONLY for bidirectional split requests (`tx_continuations > 0`), reading all
        // `tx_continuations` sequential `CONTINUATION_RECORD` packets (`first_seq + 1, +2, ...`)
        // with a fresh per-record wait timer (`rpc.c:2245`) so `statQueue` never retains orphans.
        if bidirectional && tx_continuations > 0 {
            let mut rem_records = tx_continuations;
            while rem_records > 0 {
                let mut cont_wait = RpcWait::start(host, self.timeout_us);
                let (_chdr, cchunk, _) = self.recv_one_rpc_record(
                    host,
                    shared_mq,
                    rx_frame,
                    func::CONTINUATION_RECORD,
                    wait_seq,
                    &mut cont_wait,
                )?;
                if cchunk == 0 {
                    return Err(NvStatus(0x25));
                }
                let chunk_bytes = &rx_frame[payload_base..payload_base + cchunk];
                let mut off = 0usize;
                if received < rx_head.len() {
                    let want = (rx_head.len() - received).min(chunk_bytes.len());
                    copy_bytes(&mut rx_head[received..received + want], &chunk_bytes[..want]);
                    off += want;
                }
                if copy_tail && off < chunk_bytes.len() {
                    let tail_off = (received + off).saturating_sub(rx_head.len());
                    if tail_off < rx_tail.len() {
                        let want = (rx_tail.len() - tail_off).min(chunk_bytes.len() - off);
                        copy_bytes(
                            &mut rx_tail[tail_off..tail_off + want],
                            &chunk_bytes[off..off + want],
                        );
                    }
                }
                received = received.saturating_add(cchunk);
                records_received = records_received.saturating_add(1);
                wait_seq = wait_seq.wrapping_add(1);
                rem_records -= 1;
            }
            if copy_tail && received < rx_cap {
                return Err(NvStatus(0x25));
            }
        }

        if first_hdr.rpc_result == 0 && !rx_head.is_empty() && received < rx_head.len() {
            return Err(NvStatus(0x25));
        }

        Ok(RpcCallReply580 {
            rpc_result: first_hdr.rpc_result,
            rpc_result_private: first_hdr.rpc_result_private,
            payload_bytes: received,
            primary_frame_bytes,
            records_sent: 1 + tx_continuations,
            records_received,
        })
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call_sync_vectored<H: Gsp615Host>(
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
        self.last_records_sent = 0;
        self.last_records_received = 0;
        if rx_frame.len() < MSGQ_615_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let (first_seq, tx_cont) =
            self.send_vectored_records(host, shared_mq, function, tx_head, tx_tail)?;
        let reply = self.recv_vectored_reply(
            host,
            shared_mq,
            rx_frame,
            function,
            first_seq,
            tx_cont,
            rx_head,
            rx_tail,
            bidirectional,
            tail_policy,
        )?;
        self.last_records_sent = reply.records_sent;
        self.last_records_received = reply.records_received;
        Ok(reply)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call_sync_inplace_tail<H: Gsp615Host>(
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
        self.last_records_sent = 0;
        self.last_records_received = 0;
        if rx_frame.len() < MSGQ_615_ELEMENT_MAX_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let (first_seq, tx_cont) =
            self.send_vectored_records(host, shared_mq, function, tx_head, tail)?;
        let reply = self.recv_vectored_reply(
            host,
            shared_mq,
            rx_frame,
            function,
            first_seq,
            tx_cont,
            rx_head,
            tail,
            bidirectional,
            tail_policy,
        )?;
        self.last_records_sent = reply.records_sent;
        self.last_records_received = reply.records_received;
        Ok(reply)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call_sync<H: Gsp615Host>(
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

    /// `ALLOC_ROOT` (`0x02`, `rpc_alloc_root_v07_00`, unchanged 108 B).
    #[inline(never)]
    pub fn alloc_root<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        req: &AllocRootRequest580<'_>,
    ) -> Result<NvStatus, NvStatus> {
        let mut buf = [0u8; 108];
        let n = req.encode(&mut buf).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::ALLOC_ROOT,
            &[],
            &mut [],
            &mut buf[..n],
            true,
            TailCopyPolicy::OnTransportOk,
        )?;
        Ok(NvStatus(reply.rpc_result))
    }

    /// `GSP_RM_ALLOC` (`0x67`, `rpc_gsp_rm_alloc_v03_00`, unchanged 32 B header).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn gsp_rm_alloc<H: Gsp615Host>(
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
        let mut tx_hdr = [0u8; 32];
        let mut rx_hdr = [0u8; 32];
        let hdr = GspRmAllocHeader580 {
            h_client,
            h_parent,
            h_object,
            h_class,
            status: 0,
            params_size: params.len() as u32,
            flags,
        };
        hdr.encode(&mut tx_hdr)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::GSP_RM_ALLOC,
            &tx_hdr,
            &mut rx_hdr,
            params,
            true,
            TailCopyPolicy::OnInnerStatusOrFlag {
                status_off: 0x10,
                flags_off: None,
                copyout_mask: 0,
            },
        )?;
        let decoded = if reply.payload_bytes >= 32 {
            GspRmAllocHeader580::decode(&rx_hdr).ok()
        } else {
            None
        };
        if reply.rpc_result != 0 {
            if let Some(h) = decoded {
                if h.status != 0 {
                    return Ok(NvStatus(h.status));
                }
            }
            return Ok(NvStatus(reply.rpc_result));
        }
        let inner_status = decoded.map_or(0, |h| h.status);
        if inner_status == 0
            && !params.is_empty()
            && reply.records_received == 1
            && reply.payload_bytes == 32
        {
            let tail_off = MSGQ_615_HDR_BYTES_NO_ENC + RPC_HEADER_BYTES + 32;
            if let Some(end) = tail_off.checked_add(params.len()) {
                if end <= reply.primary_frame_bytes && end <= rx_frame.len() {
                    copy_bytes(params, &rx_frame[tail_off..end]);
                }
            }
        }
        Ok(NvStatus(inner_status))
    }

    /// `GSP_RM_CONTROL` (`0x4c`, `rpc_gsp_rm_control_v03_00`, unchanged 40 B header).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn gsp_rm_control<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        h_client: u32,
        h_object: u32,
        cmd: u32,
        flags: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        let mut tx_hdr = [0u8; 40];
        let mut rx_hdr = [0u8; 40];
        let hdr = GspRmControlHeader580 {
            h_client,
            h_object,
            cmd,
            status: 0,
            params_size: params.len() as u32,
            rmapi_rpc_flags: flags,
            rmctrl_flags: 0,
            rmctrl_access_right: 0,
            reserved0: 0,
        };
        hdr.encode(&mut tx_hdr)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::GSP_RM_CONTROL,
            &tx_hdr,
            &mut rx_hdr,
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
        let decoded = GspRmControlHeader580::decode(&rx_hdr).map_err(|_| NvStatus(0x25))?;
        if decoded.status == 0 {
            let expected_out = (decoded.params_size as usize).min(params.len());
            if reply.payload_bytes < rx_hdr.len().saturating_add(expected_out) {
                return Err(NvStatus(0x25));
            }
        }
        Ok(NvStatus(decoded.status))
    }

    /// `FREE` (`0x0a`, `rpc_free_v03_00`, unchanged 16 B).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn free<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        h_root: u32,
        h_object_parent: u32,
        h_object_old: u32,
    ) -> Result<NvStatus, NvStatus> {
        let params = FreeParams580 {
            h_root,
            h_object_parent,
            h_object_old,
            status: 0,
        };
        let mut buf = [0u8; 16];
        params
            .encode(&mut buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::FREE,
            &[],
            &mut [],
            &mut buf,
            true,
            TailCopyPolicy::OnTransportOk,
        )?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        let out = FreeParams580::decode(&buf).map_err(|_| NvStatus(0x25))?;
        Ok(NvStatus(out.status))
    }

    /// `DUP_OBJECT` (`0x15`, `rpc_dup_object_v03_00`, unchanged 28 B).
    #[inline(never)]
    pub fn dup_object<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        params: &DupObjectParams580,
    ) -> Result<NvStatus, NvStatus> {
        let mut buf = [0u8; 28];
        params
            .encode(&mut buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::DUP_OBJECT,
            &[],
            &mut [],
            &mut buf,
            true,
            TailCopyPolicy::OnTransportOk,
        )?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        let out = DupObjectParams580::decode(&buf).map_err(|_| NvStatus(0x25))?;
        Ok(NvStatus(out.status))
    }

    /// `MAP_MEMORY_DMA` (`0x0e`, 615 `v2C_05`, 56 B with `kind_override`).
    #[inline(never)]
    pub fn map_memory_dma<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        params: &mut MapMemoryDmaParams615,
    ) -> Result<NvStatus, NvStatus> {
        let mut buf = [0u8; MAP_MEMORY_DMA_615_BYTES];
        params
            .encode(&mut buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::MAP_MEMORY_DMA,
            &[],
            &mut [],
            &mut buf,
            true,
            TailCopyPolicy::OnTransportOk,
        )?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes < MAP_MEMORY_DMA_615_BYTES {
            return Err(NvStatus(0x25));
        }
        *params = MapMemoryDmaParams615::decode(&buf).map_err(|_| NvStatus(0x25))?;
        Ok(NvStatus(params.status))
    }

    /// `UNMAP_MEMORY_DMA` (`0x0f`, 615 `v2C_05`, 48 B with `size@0x20`, `status@0x28`).
    #[inline(never)]
    pub fn unmap_memory_dma<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        params: &mut UnmapMemoryDmaParams615,
    ) -> Result<NvStatus, NvStatus> {
        let mut buf = [0u8; UNMAP_MEMORY_DMA_615_BYTES];
        params
            .encode(&mut buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let reply = self.rpc_call_sync_inplace_tail(
            host,
            shared_mq,
            rx_frame,
            func::UNMAP_MEMORY_DMA,
            &[],
            &mut [],
            &mut buf,
            true,
            TailCopyPolicy::OnTransportOk,
        )?;
        if reply.rpc_result != 0 {
            return Ok(NvStatus(reply.rpc_result));
        }
        if reply.payload_bytes < UNMAP_MEMORY_DMA_615_BYTES {
            return Err(NvStatus(0x25));
        }
        *params = UnmapMemoryDmaParams615::decode(&buf).map_err(|_| NvStatus(0x25))?;
        Ok(NvStatus(params.status))
    }

    /// `UPDATE_BAR_PDE` (`0x46`, `rpc_update_bar_pde_v15_00`, unchanged 24 B).
    #[inline(never)]
    pub fn update_bar_pde<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        bar_type: crate::gpu::gsp_cuda_mem_580::UpdateBarPdeType,
        entry_value: u64,
        entry_level_shift: u64,
    ) -> Result<NvStatus, NvStatus> {
        let mut buf = [0u8; 24];
        wr_u32(&mut buf, 0x00, bar_type as u32);
        wr_u64(&mut buf, 0x08, entry_value);
        wr_u64(&mut buf, 0x10, entry_level_shift);
        let mut out = [0u8; 24];
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            func::UPDATE_BAR_PDE,
            &buf,
            &mut out,
        )?;
        Ok(NvStatus(reply.rpc_result))
    }

    /// `ALLOC_MEMORY` (`0x04`, `rpc_alloc_memory_v13_01`, unchanged).
    #[inline(never)]
    pub fn alloc_memory<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        payload: &[u8],
    ) -> Result<NvStatus, NvStatus> {
        use crate::gpu::gsp_cuda_mem_580::ALLOC_MEMORY_V13_01_FIXED_BYTES;
        if payload.len() < ALLOC_MEMORY_V13_01_FIXED_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let reply = self.rpc_call_sync_vectored(
            host,
            shared_mq,
            rx_frame,
            func::ALLOC_MEMORY,
            payload,
            &[],
            &mut [],
            &mut [],
            false,
            TailCopyPolicy::OnTransportOk,
        )?;
        Ok(NvStatus(reply.rpc_result))
    }

    /// `INVALIDATE_TLB` (`0x3e`, `rpc_invalidate_tlb_v23_03`, unchanged 16 B).
    #[inline(never)]
    pub fn invalidate_tlb<H: Gsp615Host>(
        &mut self,
        host: &mut H,
        shared_mq: &mut [u8],
        rx_frame: &mut [u8],
        tx_payload: &[u8],
    ) -> Result<NvStatus, NvStatus> {
        let mut out = [0u8; 16];
        let reply = self.rpc_call_sync(
            host,
            shared_mq,
            rx_frame,
            func_580::INVALIDATE_TLB,
            tx_payload,
            &mut out,
        )?;
        Ok(NvStatus(reply.rpc_result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{
        gsp_boot::{
            init_shared_msgq_615, MCTP_HEADER_SINGLE_615, MCTP_MAGIC_615, MCTP_MAGIC_SEEN_615,
            MSGQ_615_CMDQ_OFFSET, MSGQ_615_ELEMENT_MAX_BYTES, MSGQ_615_ENTRY_COUNT,
            MSGQ_615_ENTRY_OFF, MSGQ_615_PAGE_BYTES, MSGQ_615_SHARED_BYTES, MSGQ_615_STATQ_OFFSET,
            NVDM_HEADER_BASE_615,
        },
        gsp_rpc::GspAbiVersion,
        gsp_sequencer::SequencerHost,
        registers::RegisterIo,
    };
    extern crate std;
    use std::{collections::BTreeMap, vec, vec::Vec};

    #[test]
    fn wire_struct_sizes_and_offsets_match_r615_gcc() {
        let mut gh_buf = [0xffu8; 48];
        let gh = GmcApiHeader::new_request(gmcapi_cmd::GSP_INIT, 0x120, 7, 49152);
        assert_eq!(gh.encode(&mut gh_buf), Ok(40));
        assert_eq!(rd_u32(&gh_buf, 0x00), gmcapi_cmd::GSP_INIT);
        assert_eq!(rd_u32(&gh_buf, 0x04), 0x120);
        assert_eq!(rd_u64(&gh_buf, 0x08), 7);
        assert_eq!(rd_u32(&gh_buf, 0x10), 49152);
        assert_eq!(rd_u32(&gh_buf, 0x14), 0);
        assert_eq!(rd_u32(&gh_buf, 0x24), 0);
        assert_eq!(GmcApiHeader::decode(&gh_buf[..40]), Ok(gh));

        let mut map_buf = [0xffu8; 64];
        let mp = MapMemoryDmaParams615 {
            h_client: 0xc1d0_0001,
            h_device: 0x0080_0001,
            h_dma: 0x90f1_0001,
            h_memory: 0x0040_0001,
            offset: 0x1000,
            length: 0x2_0000,
            flags: 0x1234,
            kind_override: 0x06,
            dma_offset: 0x7f00_0000_0000,
            status: 0,
        };
        assert_eq!(mp.encode(&mut map_buf), Ok(56));
        assert_eq!(rd_u32(&map_buf, 0x24), 0x06);
        assert_eq!(rd_u64(&map_buf, 0x28), 0x7f00_0000_0000);
        assert_eq!(rd_u32(&map_buf, 0x30), 0);
        assert_eq!(MapMemoryDmaParams615::decode(&map_buf[..56]), Ok(mp));

        let mut unmap_buf = [0xffu8; 64];
        let up = UnmapMemoryDmaParams615 {
            h_client: 0xc1d0_0001,
            h_device: 0x0080_0001,
            h_dma: 0x90f1_0001,
            h_memory: 0x0040_0001,
            flags: 0x55,
            dma_offset: 0x7f00_0000_0000,
            size: 0x2_0000,
            status: 0x1e,
        };
        assert_eq!(up.encode(&mut unmap_buf), Ok(48));
        assert_eq!(rd_u64(&unmap_buf, 0x18), 0x7f00_0000_0000);
        assert_eq!(rd_u64(&unmap_buf, 0x20), 0x2_0000);
        assert_eq!(rd_u32(&unmap_buf, 0x28), 0x1e);
        assert_eq!(UnmapMemoryDmaParams615::decode(&unmap_buf[..48]), Ok(up));

        let mut rc_buf = [0u8; 64];
        wr_u32(&mut rc_buf, 0x00, 1); // nv2080EngineType
        wr_u32(&mut rc_buf, 0x04, 7); // chid
        wr_u32(&mut rc_buf, 0x08, 0); // gfid (PF = 0)
        wr_u32(&mut rc_buf, 0x0c, 3); // exceptLevel
        wr_u32(&mut rc_buf, 0x10, 31); // exceptType (Xid 31)
        wr_u32(&mut rc_buf, 0x14, 2); // scope
        rc_buf[0x18..0x1a].copy_from_slice(&0x0042u16.to_le_bytes()); // partitionAttributionId
        wr_u32(&mut rc_buf, 0x1c, 0xbeef_0000); // mmuFaultAddrLo
        wr_u32(&mut rc_buf, 0x20, 0x0000_dead); // mmuFaultAddrHi
        wr_u32(&mut rc_buf, 0x24, 5); // mmuFaultType
        rc_buf[0x28] = 1; // bCallbackNeeded
        wr_u32(&mut rc_buf, 0x2c, 2); // rcChannelInfoType
        wr_u32(&mut rc_buf, 0x30, 0x1111_2222); // instblkAddrLo
        wr_u32(&mut rc_buf, 0x34, 0x3333_4444); // instblkAddrHi
        wr_u32(&mut rc_buf, 0x38, 1); // instblkAperture
        wr_u32(&mut rc_buf, 0x3c, 128); // rcJournalBufferSize
        let rc = RcTriggeredHeader615::decode(&rc_buf).unwrap();
        assert_eq!(rc.nv2080_engine_type, 1);
        assert_eq!(rc.chid, 7);
        assert_eq!(rc.gfid, 0);
        assert_eq!(rc.except_level, 3);
        assert_eq!(rc.except_type, 31);
        assert_eq!(rc.scope, 2);
        assert_eq!(rc.partition_attribution_id, 0x0042);
        assert_eq!(rc.mmu_fault_addr, 0x0000_dead_beef_0000);
        assert_eq!(rc.mmu_fault_type, 5);
        assert!(rc.b_callback_needed);
        assert_eq!(rc.rc_channel_info_type, 2);
        assert_eq!(rc.instblk_addr_lo, 0x1111_2222);
        assert_eq!(rc.instblk_addr_hi, 0x3333_4444);
        assert_eq!(rc.instblk_aperture, 1);
        assert_eq!(rc.rc_journal_buffer_size, 128);

        assert_eq!(func::num_functions(GspAbiVersion::R580), 229);
        assert_eq!(func::num_functions(GspAbiVersion::R615), 232);
        assert_eq!(event::num_events(GspAbiVersion::R580), 0x1024);
        assert_eq!(event::num_events(GspAbiVersion::R615), 0x102e);
        assert_eq!(
            event::nvlink_abm_fabric_health_mask_update(GspAbiVersion::R580),
            0x1023
        );
        assert_eq!(
            event::nvlink_abm_fabric_health_mask_update(GspAbiVersion::R615),
            0x102d
        );
    }

    #[test]
    fn nvkv_encode_decode_roundtrip_all_opcodes() {
        let mut buf = [0u8; 512];
        let mut w = NvkvWriter::new(&mut buf);
        w.set_imm32(0, 0x0010, 0x1234_5678);
        w.set_seq32(2, 0x0020, &[10, 20, 30]);
        w.set_seq64(0, 0x1010, &[0x1111_2222_3333_4444, 0x5555_6666_7777_8888]);
        w.set_array8(0, 0x2002, &[1, 2, 3, 4, 5]);
        w.set_array32(1, 0x0210, &[0xaa, 0xbb, 0xcc]);
        w.set_array64(1, 0x1100, &[0x01, 0x03]);
        w.set_string8(0, 0x1101, "615.71.09");
        let len = w.finish().unwrap();
        assert_eq!(len % 8, 0);

        let mut seen_u32 = Vec::new();
        let mut seen_u64 = Vec::new();
        let mut seen_str = Vec::new();
        let mut seen_a32 = 0usize;
        let mut seen_a64 = 0usize;
        nvkv_decode(&buf[..len], |idx, key, val| {
            match val {
                NvkvValue::U32(v) => seen_u32.push((idx, key, v)),
                NvkvValue::U64(v) => seen_u64.push((idx, key, v)),
                NvkvValue::Array8(b) => {
                    if key == 0x1101 {
                        seen_str.extend_from_slice(b);
                    }
                }
                NvkvValue::Array32 { count, .. } => seen_a32 = count,
                NvkvValue::Array64 { count, .. } => seen_a64 = count,
            }
            Ok(true)
        })
        .unwrap();
        assert_eq!(
            seen_u32,
            vec![
                (0, 0x0010, 0x1234_5678),
                (2, 0x0020, 10),
                (2, 0x0021, 20),
                (2, 0x0022, 30),
            ]
        );
        assert_eq!(
            seen_u64,
            vec![
                (0, 0x1010, 0x1111_2222_3333_4444),
                (0, 0x1011, 0x5555_6666_7777_8888),
            ]
        );
        assert_eq!(seen_str, b"615.71.09\0");
        assert_eq!(seen_a32, 3);
        assert_eq!(seen_a64, 2);
    }

    #[test]
    fn system_info_and_static_info_615_nvkv_codecs() {
        let inp = GspSystemInfo580Inputs {
            bar0_phys: 0xde00_0000,
            bar1_phys: 0x3800_0000_0000,
            bar2_phys: 0x3810_0000_0000,
            domain: 0,
            bus: 0x65,
            slot: 0,
            vendor: 0x10de,
            device: 0x20f2,
            subvendor: 0x10de,
            subdevice: 0x1533,
            revision: 0xa1,
            flr_supported: true,
            bar0_64bit: true,
            ..Default::default()
        };
        let mut buf = [0u8; 4096];
        let n = encode_gsp_system_info_615(&inp, GspUnlockRegistryConfig::default(), &mut buf)
            .unwrap();
        assert!(n > 0 && n % 8 == 0);

        let mut host_arch = 0u32;
        let mut host_os = 0u32;
        let mut unstable = 0u32;
        let mut changelist = 0u32;
        let mut drv_ver = Vec::new();
        let mut regkeys = Vec::new();
        let mut last_reg_name = Vec::new();
        nvkv_decode(&buf[..n], |_idx, key, val| {
            match (key, val) {
                (nvgmc_si::HOST_ARCH, NvkvValue::U32(v)) => host_arch = v,
                (nvgmc_si::HOST_OS_TYPE, NvkvValue::U32(v)) => host_os = v,
                (nvgmc_si::UNSTABLE_INTERFACE_SUPPORT, NvkvValue::U32(v)) => unstable = v,
                (nvgmc_si::KERNEL_DRIVER_CHANGELIST, NvkvValue::U32(v)) => changelist = v,
                (nvgmc_si::KERNEL_DRIVER_VERSION_STRING, NvkvValue::Array8(b)) => {
                    drv_ver = b.to_vec();
                }
                (nvgmc_si::REGKEY_NAME, NvkvValue::Array8(b)) => {
                    last_reg_name = b.to_vec();
                }
                (nvgmc_si::REGKEY_VALUE_U32, NvkvValue::U32(v)) => {
                    regkeys.push((last_reg_name.clone(), v));
                }
                _ => {}
            }
            Ok(true)
        })
        .unwrap();
        assert_eq!(host_arch, 1);
        assert_eq!(host_os, 1);
        assert_eq!(unstable, 3);
        assert_eq!(changelist, NV_BUILD_CHANGELIST_615);
        assert_eq!(drv_ver, b"615.71.09\0");
        assert!(regkeys
            .iter()
            .any(|(k, v)| k == b"RMSetClientRMAllocatedCtxBuffer\0" && *v == 1));
        assert!(regkeys
            .iter()
            .any(|(k, v)| k == b"RMSplitVasMgmtServerClientRm\0" && *v == 0));

        let mut sc_buf = [0u8; 2048];
        let mut sw = NvkvWriter::new(&mut sc_buf);
        sw.set_string8(0, nvgmc_sc::GPU_NAME_STRING, "NVIDIA CMP 170HX");
        sw.set_string8(0, nvgmc_sc::GPU_SHORT_NAME_STRING, "GA100");
        sw.set_array8(0, nvgmc_sc::GPU_GID_SHA1, &[0xab; 16]);
        sw.set_imm32(0, nvgmc_sc::FB_REGION_COUNT, 1);
        sw.set_seq64(0, nvgmc_sc::FB_REGION_BASE, &[0, 0x13_efff_ffff, 0]);
        sw.set_imm32(0, nvgmc_sc::FB_REGION_FLAGS, 0x3);
        sw.set_seq64(0, nvgmc_sc::FB_LENGTH, &[80u64 << 30]);
        sw.set_seq64(0, nvgmc_sc::BAR1_PDE_BASE, &[0x13_fc00_0000, 0x13_fd00_0000]);
        sw.set_seq32(
            0,
            nvgmc_sc::INTERNAL_CLIENT_HANDLE,
            &[0xc1d0_0001, 0x0080_0001, 0x2080_0001],
        );
        sw.set_seq64(0, nvgmc_sc::BRANDING, &[1u64 << 8]);
        sw.set_imm32(0, nvgmc_sc::VGX_VERSION, (0x2f << 16) | 0x06);
        sw.set_array64(1, nvgmc_sc::ENGINE_MASK, &[0x1, 0x7]);
        let sc_len = sw.finish().unwrap();

        let mut st580 = GspStaticConfigInfo580::zeroed();
        let mut st615 = GspStaticConfigExt615::zeroed();
        decode_gsp_static_info_615(&sc_buf[..sc_len], &mut st580, &mut st615).unwrap();
        assert_eq!(st580.gpu_name_bytes(), b"NVIDIA CMP 170HX");
        assert_eq!(st580.gpu_short_name_bytes(), b"GA100");
        assert_eq!(st580.gid_length, 16);
        assert_eq!(st580.fb_length, 80u64 << 30);
        assert_eq!(st580.num_fb_regions, 1);
        assert_eq!(st580.fb_regions[0].limit, 0x13_efff_ffff);
        assert!(st580.fb_regions[0].support_compressed);
        assert_eq!(st580.bar1_pde_base, 0x13_fc00_0000);
        assert_eq!(st580.bar2_pde_base, 0x13_fd00_0000);
        assert_eq!(st580.h_internal_client, 0xc1d0_0001);
        assert!(st615.is_cmp_sku);
        assert_eq!(st615.vgx_version, 0x002f_0006);
        assert_ne!(st580.engine_caps[0] & (1 << 1), 0);
        assert_ne!(st580.engine_caps[0] & (1 << 9), 0);
        assert_ne!(st580.engine_caps[0] & (1 << 10), 0);
        assert_ne!(st580.engine_caps[0] & (1 << 11), 0);
    }

    /// The kernel's `populate_615_boot_queues` fills the four `GspSystemInfo580Inputs` fields the
    /// merge train added for 580 (`sys_timer_offset_ns`, `clock_boost_supported`,
    /// `hypervisor_type`, `is_passthru`) with constants. That is right only while the 615
    /// encoder reads none of them: its NVKV output must not change with them.
    #[test]
    fn system_info_615_ignores_the_580_only_inputs() {
        let base = GspSystemInfo580Inputs {
            bar0_phys: 0xde00_0000,
            vendor: 0x10de,
            device: 0x20f2,
            flr_supported: true,
            notify_op_surface_pa: 0x1_2345_6000,
            ..Default::default()
        };
        let other = GspSystemInfo580Inputs {
            sys_timer_offset_ns: 0x1234_5678_9abc,
            clock_boost_supported: true,
            ..base
        };
        let mut a = [0u8; 4096];
        let mut b = [0xffu8; 4096];
        let na = encode_gsp_system_info_615(&base, GspUnlockRegistryConfig::default(), &mut a)
            .unwrap();
        let nb = encode_gsp_system_info_615(&other, GspUnlockRegistryConfig::default(), &mut b)
            .unwrap();
        assert_eq!(na, nb);
        assert_eq!(a[..na], b[..nb]);
    }

    #[test]
    fn system_info_615_encodes_bare_metal_hypervisor_fhb_and_gen2_cl_flag() {
        let inp = GspSystemInfo580Inputs {
            bar0_phys: 0xde00_0000,
            vendor: 0x10de,
            device: 0x20c2,
            fhb_vendor: 0x1022,
            fhb_device: 0x1480,
            ..Default::default()
        };
        let reg = GspUnlockRegistryConfig {
            pcie_link_speed: Some(5),
            force_enable_gen2: Some(1),
            ..Default::default()
        };
        let mut buf = [0u8; 4096];
        let n = encode_gsp_system_info_615(&inp, reg, &mut buf).unwrap();
        let mut hv = None;
        let mut cl_flags = None;
        let mut fhb = None;
        let mut pcie_speed = None;
        let mut last_key = [0u8; 64];
        let mut last_len = 0usize;
        nvkv_decode(&buf[..n], |_idx, key, val| {
            match (key, val) {
                (nvgmc_si::HYPERVISOR_TYPE, NvkvValue::U32(v)) => hv = Some(v),
                (nvgmc_si::CL_FLAGS, NvkvValue::U64(v)) => cl_flags = Some(v),
                (nvgmc_si::FHB_BUSINFO, NvkvValue::U64(v)) => fhb = Some(v),
                (nvgmc_si::REGKEY_NAME, NvkvValue::Array8(b)) => {
                    let take = b.len().min(last_key.len());
                    last_key[..take].copy_from_slice(&b[..take]);
                    last_len = take;
                }
                (nvgmc_si::REGKEY_VALUE_U32, NvkvValue::U32(v)) => {
                    if &last_key[..last_len] == b"RMPcieLinkSpeed\0" {
                        pcie_speed = Some(v);
                    }
                }
                _ => {}
            }
            Ok(true)
        })
        .unwrap();
        assert_eq!(hv, Some(nvgmc_si::OS_HYPERVISOR_UNKNOWN));
        assert_eq!(
            cl_flags,
            Some(
                nvgmc_si::CL_FLAG_PCIE_CONFIG_ACCESSIBLE
                    | nvgmc_si::CL_FLAG_ASLM_SUPPORTS_FAST_LINK_UPGRADE
                    | nvgmc_si::CL_FLAG_ASLM_SUPPORTS_GEN2_LINK_UPGRADE
                    | nvgmc_si::CL_FLAG_IS_CHIPSET_IN_ASPM_POR_LIST
                    | nvgmc_si::CL_FLAG_PCIE_FORCE_GEN2_ENABLE
                    | nvgmc_si::CL_FLAG_IS_CHIPSET_IO_COHERENT
                    | nvgmc_si::CL_FLAG_WAR_AMD_5107271
            )
        );
        assert_eq!(fhb, Some((0x1022u64 << 16) | 0x1480u64));
        assert_eq!(pcie_speed, Some(5));
    }

    struct Mock615Host {
        regs: BTreeMap<u32, u32>,
        bl_calls: u32,
        gmcapi_events: Vec<u32>,
        rpc_events: Vec<u32>,
    }

    impl Mock615Host {
        fn new() -> Self {
            Self {
                regs: BTreeMap::new(),
                bl_calls: 0,
                gmcapi_events: Vec::new(),
                rpc_events: Vec::new(),
            }
        }
    }

    impl RegisterIo for Mock615Host {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            Ok(self.regs.get(&offset).copied().unwrap_or(0))
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.regs.insert(offset, value);
            Ok(())
        }
    }

    impl SequencerHost for Mock615Host {
        fn delay_us(&mut self, _us: u32) {}
        fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
            Ok(())
        }
        fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
            Ok(())
        }
    }

    impl Gsp580Host for Mock615Host {
        fn on_async_event(&mut self, function: u32, _payload: &[u8]) {
            self.rpc_events.push(function);
        }
    }

    impl Gsp615Host for Mock615Host {
        fn exec_generic_bootloader(
            &mut self,
            params: &GspLoadExecGenericBootloaderParams,
        ) -> Result<(), NvStatus> {
            assert_eq!(params.dmem_desc_size, RM_FLCN_BL_DMEM_DESC_BYTES as u32);
            self.bl_calls += 1;
            Ok(())
        }
        fn on_gmcapi_event(&mut self, command: u32, _payload: &[u8]) {
            self.gmcapi_events.push(command);
        }
    }

    fn push_statq_nvdm(shared: &mut [u8], rx_head: &mut u32, nvdm: u8, payload: &[u8], seen: bool) {
        let mctp_size = MSGQ_615_HDR_BYTES_NO_ENC + payload.len();
        let pages = mctp_size.div_ceil(MSGQ_615_PAGE_BYTES) as u32;
        let mut frame = vec![0u8; (pages as usize) * MSGQ_615_PAGE_BYTES];
        wr_u32(
            &mut frame,
            0x00,
            if seen {
                MCTP_MAGIC_SEEN_615
            } else {
                MCTP_MAGIC_615
            },
        );
        wr_u32(&mut frame, 0x04, mctp_size as u32);
        wr_u32(&mut frame, 0x08, MCTP_HEADER_SINGLE_615);
        wr_u32(&mut frame, 0x0c, NVDM_HEADER_BASE_615 | (u32::from(nvdm) << 24));
        wr_u32(&mut frame, 0x10, payload.len() as u32);
        frame[24..24 + payload.len()].copy_from_slice(payload);
        for i in 0..pages {
            let slot = (*rx_head + i) % MSGQ_615_ENTRY_COUNT;
            let off = MSGQ_615_STATQ_OFFSET
                + MSGQ_615_ENTRY_OFF
                + (slot as usize) * MSGQ_615_PAGE_BYTES;
            let src_off = (i as usize) * MSGQ_615_PAGE_BYTES;
            shared[off..off + MSGQ_615_PAGE_BYTES]
                .copy_from_slice(&frame[src_off..src_off + MSGQ_615_PAGE_BYTES]);
        }
        *rx_head = rx_head.wrapping_add(pages);
    }

    #[test]
    fn mock_615_boot_gsp_init_generic_bl_continuation_and_suspend() {
        let mut shared = vec![0u8; MSGQ_615_SHARED_BYTES];
        assert!(init_shared_msgq_615(&mut shared, 0x4_0000_0000));
        let s = MSGQ_615_STATQ_OFFSET;
        shared[s..s + 2].copy_from_slice(&2u16.to_le_bytes());
        wr_u32(&mut shared, s + 0x04, 0x4_0000);
        wr_u32(&mut shared, s + 0x08, 0x1000);
        wr_u32(&mut shared, s + 0x0c, 63);
        wr_u32(&mut shared, s + 0x10, 0x1000);

        let mut host = Mock615Host::new();
        let mut client = Gsp615RpcClient::new(100_000);
        client.link_status_queue(&mut host, &shared, 100_000).unwrap();
        assert_eq!(host.regs.get(&NV_PGSP_MSGQ_TAIL_0), Some(&0));

        let mut rx_head = 0u32;
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_GMCAPI, &[0u8; 40], true);

        let mut bl_msg =
            vec![0u8; GMCAPI_HEADER_BYTES + GSP_LOAD_EXEC_GENERIC_BOOTLOADER_PARAMS_BYTES];
        GmcApiHeader::new_request(
            gmcapi_cmd::EXEC_GENERIC_BOOTLOADER,
            GSP_LOAD_EXEC_GENERIC_BOOTLOADER_PARAMS_BYTES as u32,
            0,
            0,
        )
        .encode(&mut bl_msg[..GMCAPI_HEADER_BYTES])
        .unwrap();
        wr_u32(
            &mut bl_msg,
            GMCAPI_HEADER_BYTES + 0x54,
            RM_FLCN_BL_DMEM_DESC_BYTES as u32,
        );
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_GMCAPI, &bl_msg, false);

        let mut sc_nvkv = [0u8; 256];
        let mut sw = NvkvWriter::new(&mut sc_nvkv);
        sw.set_string8(0, nvgmc_sc::GPU_NAME_STRING, "GA100 Test");
        sw.set_seq64(0, nvgmc_sc::FB_LENGTH, &[16u64 << 30]);
        let sc_len = sw.finish().unwrap();
        let mut resp_msg = vec![0u8; GMCAPI_HEADER_BYTES + sc_len];
        GmcApiHeader {
            command: gmcapi_cmd::GSP_INIT | GMCAPI_RESPONSE_FLAG,
            size: sc_len as u32,
            sequence: 1,
            status_or_max_resp: 0,
        }
        .encode(&mut resp_msg[..GMCAPI_HEADER_BYTES])
        .unwrap();
        resp_msg[GMCAPI_HEADER_BYTES..].copy_from_slice(&sc_nvkv[..sc_len]);
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_GMCAPI, &resp_msg, false);
        host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);

        let mut req_nvkv = [0u8; 2048];
        let req_len = encode_gsp_system_info_615(
            &GspSystemInfo580Inputs::default(),
            GspUnlockRegistryConfig::default(),
            &mut req_nvkv,
        )
        .unwrap();
        let mut rx_frame = vec![0u8; MSGQ_615_ELEMENT_MAX_BYTES];
        let mut st580 = GspStaticConfigInfo580::zeroed();
        let mut st615 = GspStaticConfigExt615::zeroed();
        let got_len = client
            .gsp_init(
                &mut host,
                &mut shared,
                &mut rx_frame,
                &req_nvkv[..req_len],
                &mut st580,
                &mut st615,
            )
            .unwrap();
        assert_eq!(got_len, sc_len);
        assert_eq!(host.bl_calls, 1);
        assert_eq!(client.generic_bl_executed, 1);
        assert_eq!(st580.gpu_name_bytes(), b"GA100 Test");
        assert_eq!(st580.fb_length, 16u64 << 30);

        let cur_tx_head = host.regs.get(&NV_PGSP_QUEUE_HEAD_0).copied().unwrap_or(0);
        host.regs.insert(NV_PGSP_QUEUE_TAIL_0, cur_tx_head);
        let big_len = 81_952usize;
        let mut big_reply = vec![0u8; big_len];
        for (idx, b) in big_reply.iter_mut().enumerate() {
            *b = (idx.wrapping_mul(37) ^ 0x5a) as u8;
        }
        let max_chunk = MAX_RPC_SIZE_615 - RPC_HEADER_BYTES;
        let mut r0 = vec![0u8; RPC_HEADER_BYTES + max_chunk];
        let mut rh0 = RpcHeader::request(func::GSP_RM_CONTROL, max_chunk as u32, 0, 0);
        rh0.rpc_result = 0;
        rh0.encode(&mut r0[..RPC_HEADER_BYTES]).unwrap();
        r0[RPC_HEADER_BYTES..].copy_from_slice(&big_reply[..max_chunk]);
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_RM_RPC, &r0, false);
        let rem = big_len - max_chunk;
        let mut r1 = vec![0u8; RPC_HEADER_BYTES + rem];
        let mut rh1 = RpcHeader::request(func::CONTINUATION_RECORD, rem as u32, 1, 0);
        rh1.rpc_result = 0;
        rh1.encode(&mut r1[..RPC_HEADER_BYTES]).unwrap();
        r1[RPC_HEADER_BYTES..].copy_from_slice(&big_reply[max_chunk..]);
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_RM_RPC, &r1, false);
        host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);

        let big_req: Vec<u8> = (0..big_len).map(|i| (i.wrapping_mul(17) ^ 0x3c) as u8).collect();
        let mut rx_out = vec![0u8; big_len];
        let rep = client
            .rpc_call_sync(
                &mut host,
                &mut shared,
                &mut rx_frame,
                func::GSP_RM_CONTROL,
                &big_req,
                &mut rx_out,
            )
            .unwrap();
        assert_eq!(rep.rpc_result, 0);
        assert_eq!(rep.records_sent, 2);
        assert_eq!(rep.records_received, rep.records_sent);
        assert_eq!(rep.payload_bytes, big_len);
        assert_eq!(rx_out, big_reply);
        assert_eq!(host.regs.get(&NV_PGSP_MSGQ_TAIL_0), Some(&rx_head));

        let mut mmu_evt = [0u8; GMCAPI_HEADER_BYTES];
        GmcApiHeader::new_request(gmcapi_cmd::MMU_FAULT_QUEUED, 0, 0, 0)
            .encode(&mut mmu_evt)
            .unwrap();
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_GMCAPI, &mmu_evt, false);
        host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);
        assert_eq!(
            client.drain_one_event(&mut host, &mut shared, &mut rx_frame),
            Ok(Some((NVDM_TYPE_GMCAPI, gmcapi_cmd::MMU_FAULT_QUEUED, 0)))
        );
        assert_eq!(client.mmu_faults_seen, 1);

        let cur_tx = host.regs.get(&NV_PGSP_QUEUE_HEAD_0).copied().unwrap_or(0);
        host.regs.insert(NV_PGSP_QUEUE_TAIL_0, cur_tx);
        client.gsp_suspend(&mut host, &mut shared, 0).unwrap();
        assert_eq!(host.regs.get(&NV_PGSP_QUEUE_HEAD_0), Some(&(cur_tx + 1)));
        let slot = cur_tx % MSGQ_615_ENTRY_COUNT;
        let slot_off =
            MSGQ_615_CMDQ_OFFSET + MSGQ_615_ENTRY_OFF + (slot as usize) * MSGQ_615_PAGE_BYTES;
        assert_eq!(rd_u32(&shared, slot_off + 24), gmcapi_cmd::GSP_SUSPEND);
    }

    fn init_mock_615_queues(shared: &mut [u8]) {
        assert!(init_shared_msgq_615(shared, 0x4_0000_0000));
        let s = MSGQ_615_STATQ_OFFSET;
        shared[s..s + 2].copy_from_slice(&2u16.to_le_bytes());
        wr_u32(shared, s + 0x04, 0x4_0000);
        wr_u32(shared, s + 0x08, 0x1000);
        wr_u32(shared, s + 0x0c, 63);
        wr_u32(shared, s + 0x10, 0x1000);
    }

    fn pop_cmdq_nvdm(shared: &[u8], tx_tail: &mut u32) -> (u8, Vec<u8>) {
        let slot = *tx_tail % MSGQ_615_ENTRY_COUNT;
        let off = MSGQ_615_CMDQ_OFFSET + MSGQ_615_ENTRY_OFF + (slot as usize) * MSGQ_615_PAGE_BYTES;
        assert_eq!(rd_u32(shared, off), MCTP_MAGIC_615);
        let mctp_sz = rd_u32(shared, off + 0x04) as usize;
        assert!(mctp_sz >= MSGQ_615_HDR_BYTES_NO_ENC && mctp_sz <= MSGQ_615_ELEMENT_MAX_BYTES);
        let mctp_hdr = rd_u32(shared, off + 0x08);
        assert_eq!(mctp_hdr & 0xf, 1);
        let nvdm_hdr = rd_u32(shared, off + 0x0c);
        assert_eq!((nvdm_hdr >> 8) & 0xffff, 0x10de);
        let nvdm_type = (nvdm_hdr >> 24) as u8;
        let payload_len = rd_u32(shared, off + 0x10) as usize;
        assert!(MSGQ_615_HDR_BYTES_NO_ENC + payload_len <= mctp_sz);
        let pages = mctp_sz.div_ceil(MSGQ_615_PAGE_BYTES) as u32;
        let mut raw = vec![0u8; (pages as usize) * MSGQ_615_PAGE_BYTES];
        for i in 0..pages {
            let s = tx_tail.wrapping_add(i) % MSGQ_615_ENTRY_COUNT;
            let soff = MSGQ_615_CMDQ_OFFSET + MSGQ_615_ENTRY_OFF + (s as usize) * MSGQ_615_PAGE_BYTES;
            let dst = (i as usize) * MSGQ_615_PAGE_BYTES;
            raw[dst..dst + MSGQ_615_PAGE_BYTES]
                .copy_from_slice(&shared[soff..soff + MSGQ_615_PAGE_BYTES]);
        }
        *tx_tail = tx_tail.wrapping_add(pages);
        let payload = raw[MSGQ_615_HDR_BYTES_NO_ENC..MSGQ_615_HDR_BYTES_NO_ENC + payload_len].to_vec();
        (nvdm_type, payload)
    }

    #[test]
    fn continuation_records_70k_and_96k_tx_rx_and_truncation_guard() {
        let mut shared = vec![0u8; MSGQ_615_SHARED_BYTES];
        init_mock_615_queues(&mut shared);
        let mut host = Mock615Host::new();
        let mut client = Gsp615RpcClient::new(50_000);
        client.link_status_queue(&mut host, &shared, 50_000).unwrap();

        let max_body = MAX_RPC_SIZE_615 - RPC_HEADER_BYTES;
        assert_eq!(max_body, 65_480);
        let mut rx_head = 0u32;
        let mut tx_tail = 0u32;
        let mut rx_frame = vec![0u8; MSGQ_615_ELEMENT_MAX_BYTES];

        for &param_len in &[70_000usize, 96_024usize] {
            let mut params = vec![0u8; param_len];
            for (i, b) in params.iter_mut().enumerate() {
                *b = (i.wrapping_mul(29) ^ 0xa3) as u8;
            }
            let expected_tx_params = params.clone();

            let mut reply_params = vec![0u8; param_len];
            for (i, b) in reply_params.iter_mut().enumerate() {
                *b = (i.wrapping_mul(53) ^ 0x5c) as u8;
            }
            let first_seq = client.rpc_seq;
            let mut full_reply = Vec::with_capacity(40 + param_len);
            let mut rx_ctrl_hdr = [0u8; 40];
            GspRmControlHeader580 {
                h_client: 0xc1d0_0001,
                h_object: 0x2080_0001,
                cmd: 0x2080_a637,
                status: 0,
                params_size: param_len as u32,
                rmapi_rpc_flags: 0,
                rmctrl_flags: 0,
                rmctrl_access_right: 0,
                reserved0: 0,
            }
            .encode(&mut rx_ctrl_hdr)
            .unwrap();
            full_reply.extend_from_slice(&rx_ctrl_hdr);
            full_reply.extend_from_slice(&reply_params);

            // Enqueue primary + sequential continuation reply records matching real 615 GSP-RM.
            let mut off = 0usize;
            let mut seq = first_seq;
            let mut rec_idx = 0u32;
            while off < full_reply.len() {
                let take = (full_reply.len() - off).min(max_body);
                let f = if rec_idx == 0 {
                    func::GSP_RM_CONTROL
                } else {
                    func::CONTINUATION_RECORD
                };
                let mut pkt = vec![0u8; RPC_HEADER_BYTES + take];
                let mut rh = RpcHeader::request(f, take as u32, seq, 0);
                rh.rpc_result = 0;
                rh.encode(&mut pkt[..RPC_HEADER_BYTES]).unwrap();
                pkt[RPC_HEADER_BYTES..].copy_from_slice(&full_reply[off..off + take]);
                push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_RM_RPC, &pkt, false);
                off += take;
                seq = seq.wrapping_add(1);
                rec_idx += 1;
            }
            host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);

            let st = client
                .gsp_rm_control(
                    &mut host,
                    &mut shared,
                    &mut rx_frame,
                    0xc1d0_0001,
                    0x2080_0001,
                    0x2080_a637,
                    0,
                    &mut params,
                )
                .unwrap();
            assert_eq!(st, NvStatus::OK);
            assert_eq!(params, reply_params);
            assert_eq!(client.last_records_sent, 2);
            assert_eq!(client.last_records_received, 2);
            assert_eq!(host.regs.get(&NV_PGSP_MSGQ_TAIL_0), Some(&rx_head));

            // Inspect wire TX records in cmdQueue: primary must cap length at MAX_RPC_SIZE_615,
            // and continuations must use CONTINUATION_RECORD with sequential sequence numbers
            // and zeroed rpc_result fields (stock vgpu/rpc.c:2168-2171).
            let tx_head = host.regs.get(&NV_PGSP_QUEUE_HEAD_0).copied().unwrap_or(0);
            let mut reassembled_tx = Vec::new();
            let mut expected_seq = first_seq;
            let mut tx_records = 0u32;
            while tx_tail != tx_head {
                let (nt, pkt) = pop_cmdq_nvdm(&shared, &mut tx_tail);
                assert_eq!(nt, NVDM_TYPE_RM_RPC);
                let rh = RpcHeader::decode(&pkt).unwrap();
                assert!(rh.length as usize <= MAX_RPC_SIZE_615);
                assert_eq!(rh.length as usize, pkt.len());
                assert_eq!(rh.sequence, expected_seq);
                if tx_records == 0 {
                    assert_eq!(rh.function, func::GSP_RM_CONTROL);
                    assert_eq!(rh.length as usize, MAX_RPC_SIZE_615);
                } else {
                    assert_eq!(rh.function, func::CONTINUATION_RECORD);
                    assert_eq!(rh.rpc_result, 0);
                    assert_eq!(rh.rpc_result_private, 0);
                }
                reassembled_tx.extend_from_slice(&pkt[RPC_HEADER_BYTES..]);
                expected_seq = expected_seq.wrapping_add(1);
                tx_records += 1;
            }
            host.regs.insert(NV_PGSP_QUEUE_TAIL_0, tx_tail);
            assert_eq!(tx_records, 2);
            assert_eq!(reassembled_tx.len(), 40 + param_len);
            assert_eq!(&reassembled_tx[40..], expected_tx_params.as_slice());
        }

        // Truncated continuation reply MUST NEVER return Ok (must fail with NV_ERR_INVALID_DATA 0x25).
        let trunc_param_len = 70_000usize;
        let mut trunc_params = vec![0x11u8; trunc_param_len];
        let first_seq = client.rpc_seq;
        let mut p0 = vec![0u8; RPC_HEADER_BYTES + max_body];
        let mut rh0 = RpcHeader::request(func::GSP_RM_CONTROL, max_body as u32, first_seq, 0);
        rh0.rpc_result = 0;
        rh0.encode(&mut p0[..RPC_HEADER_BYTES]).unwrap();
        let mut hdr_ok = [0u8; 40];
        GspRmControlHeader580 {
            h_client: 1,
            h_object: 2,
            cmd: 0x2080_a613,
            status: 0,
            params_size: trunc_param_len as u32,
            rmapi_rpc_flags: 0,
            rmctrl_flags: 0,
            rmctrl_access_right: 0,
            reserved0: 0,
        }
        .encode(&mut hdr_ok)
        .unwrap();
        p0[RPC_HEADER_BYTES..RPC_HEADER_BYTES + 40].copy_from_slice(&hdr_ok);
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_RM_RPC, &p0, false);
        // Short continuation: only 100 bytes instead of 40 + 70000 - 65480 = 4560 bytes.
        let mut p1 = vec![0u8; RPC_HEADER_BYTES + 100];
        let mut rh1 = RpcHeader::request(func::CONTINUATION_RECORD, 100, first_seq + 1, 0);
        rh1.rpc_result = 0;
        rh1.encode(&mut p1[..RPC_HEADER_BYTES]).unwrap();
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_RM_RPC, &p1, false);
        host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);

        let err = client.gsp_rm_control(
            &mut host,
            &mut shared,
            &mut rx_frame,
            1,
            2,
            0x2080_a613,
            0,
            &mut trunc_params,
        );
        assert_eq!(err, Err(NvStatus(0x25)));
    }

    #[test]
    fn rc_triggered_615_golden_offsets_decode_real_xid() {
        // Golden wire image of `rpc_rc_triggered_v17_02` (64 B): gfid=0 at +0x08,
        // exceptLevel=2 at +0x0c, Xid 79 (0x4f) at +0x10.
        let mut raw = [0u8; RC_TRIGGERED_615_BYTES];
        wr_u32(&mut raw, 0x00, 0x0000_0001); // nv2080EngineType = GR0
        wr_u32(&mut raw, 0x04, 0x0000_0015); // chid = 21
        wr_u32(&mut raw, 0x08, 0x0000_0000); // gfid = 0 (must NOT be decoded as Xid!)
        wr_u32(&mut raw, 0x0c, 0x0000_0002); // exceptLevel
        wr_u32(&mut raw, 0x10, 79);          // exceptType = Xid 79
        wr_u32(&mut raw, 0x14, 1);           // scope
        raw[0x18..0x1a].copy_from_slice(&0x1234u16.to_le_bytes()); // partitionAttributionId
        wr_u32(&mut raw, 0x1c, 0x89ab_cdef); // mmuFaultAddrLo
        wr_u32(&mut raw, 0x20, 0x0000_0042); // mmuFaultAddrHi
        wr_u32(&mut raw, 0x24, 0x0000_000c); // mmuFaultType
        raw[0x28] = 1;                       // bCallbackNeeded
        wr_u32(&mut raw, 0x2c, 3);           // rcChannelInfoType
        wr_u32(&mut raw, 0x30, 0xdead_0000); // instblkAddrLo
        wr_u32(&mut raw, 0x34, 0x0000_000f); // instblkAddrHi
        wr_u32(&mut raw, 0x38, 1);           // instblkAperture
        wr_u32(&mut raw, 0x3c, 256);         // rcJournalBufferSize

        let rc = RcTriggeredHeader615::decode(&raw).unwrap();
        assert_eq!(rc.nv2080_engine_type, 1);
        assert_eq!(rc.chid, 21);
        assert_eq!(rc.gfid, 0);
        assert_eq!(rc.except_level, 2);
        assert_eq!(rc.except_type, 79);
        assert_eq!(rc.scope, 1);
        assert_eq!(rc.partition_attribution_id, 0x1234);
        assert_eq!(rc.mmu_fault_addr, 0x0000_0042_89ab_cdef);
        assert_eq!(rc.mmu_fault_type, 0x0c);
        assert!(rc.b_callback_needed);
        assert_eq!(rc.rc_channel_info_type, 3);
        assert_eq!(rc.instblk_addr_lo, 0xdead_0000);
        assert_eq!(rc.instblk_addr_hi, 0x0000_000f);
        assert_eq!(rc.instblk_aperture, 1);
        assert_eq!(rc.rc_journal_buffer_size, 256);
    }

    #[test]
    fn rpc_wait_times_out_under_continuous_async_events() {
        struct AsyncFloodHost {
            regs: BTreeMap<u32, u32>,
            now_ns: u64,
        }
        impl RegisterIo for AsyncFloodHost {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                // Advance monotonic clock by 2 ms on every status-queue poll.
                if offset == NV_PGSP_MSGQ_HEAD_0 {
                    self.now_ns += 2_000_000;
                }
                Ok(self.regs.get(&offset).copied().unwrap_or(0))
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.regs.insert(offset, value);
                Ok(())
            }
        }
        impl SequencerHost for AsyncFloodHost {
            fn delay_us(&mut self, us: u32) {
                self.now_ns += u64::from(us) * 1_000;
            }
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        impl Gsp580Host for AsyncFloodHost {
            fn monotonic_ns(&mut self) -> Option<u64> {
                Some(self.now_ns)
            }
        }
        impl Gsp615Host for AsyncFloodHost {}

        let mut shared = vec![0u8; MSGQ_615_SHARED_BYTES];
        init_mock_615_queues(&mut shared);
        let mut host = AsyncFloodHost {
            regs: BTreeMap::new(),
            now_ns: 1_000_000,
        };
        let mut client = Gsp615RpcClient::new(10_000); // 10 ms deadline
        client.link_status_queue(&mut host, &shared, 10_000).unwrap();

        // Fill status queue with 20 async OS_ERROR_LOG events and NO reply to GSP_RM_CONTROL.
        let mut rx_head = 0u32;
        for i in 0..20u32 {
            let mut ev = vec![0u8; RPC_HEADER_BYTES + 12];
            RpcHeader::request(event::OS_ERROR_LOG, 12, i, 0)
                .encode(&mut ev[..RPC_HEADER_BYTES])
                .unwrap();
            wr_u32(&mut ev, RPC_HEADER_BYTES, 48); // Xid 48
            push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_RM_RPC, &ev, false);
        }
        host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);

        let mut rx_frame = vec![0u8; MSGQ_615_ELEMENT_MAX_BYTES];
        let mut params = [0u8; 16];
        let res = client.gsp_rm_control(
            &mut host,
            &mut shared,
            &mut rx_frame,
            1,
            2,
            0x2080_0110,
            0,
            &mut params,
        );
        assert_eq!(res, Err(NvStatus(0x65)));
        assert!(client.os_error_logs_seen >= 4 && client.os_error_logs_seen < 20);
    }

    #[test]
    fn wait_for_processor_suspend_drains_status_queue_until_suspended() {
        const MOCK_MBOX0: u32 = 0x0011_0040;
        struct SuspendDrainHost {
            regs: BTreeMap<u32, u32>,
            suspend_at_tail: u32,
            now_ns: u64,
        }
        impl RegisterIo for SuspendDrainHost {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                if offset == MOCK_MBOX0 {
                    let tail = self.regs.get(&NV_PGSP_MSGQ_TAIL_0).copied().unwrap_or(0);
                    return Ok(if tail >= self.suspend_at_tail {
                        crate::gpu::gsp_falcon_hs::GSP_PROCESSOR_SUSPENDED
                    } else {
                        0
                    });
                }
                Ok(self.regs.get(&offset).copied().unwrap_or(0))
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.regs.insert(offset, value);
                Ok(())
            }
        }
        impl SequencerHost for SuspendDrainHost {
            fn delay_us(&mut self, us: u32) {
                self.now_ns += u64::from(us) * 1_000;
            }
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        impl Gsp580Host for SuspendDrainHost {
            fn monotonic_ns(&mut self) -> Option<u64> {
                Some(self.now_ns)
            }
        }
        impl Gsp615Host for SuspendDrainHost {}

        let mut shared = vec![0u8; MSGQ_615_SHARED_BYTES];
        init_mock_615_queues(&mut shared);
        let mut host = SuspendDrainHost {
            regs: BTreeMap::new(),
            suspend_at_tail: 3,
            now_ns: 1_000_000,
        };
        let mut client = Gsp615RpcClient::new(50_000);
        client.link_status_queue(&mut host, &shared, 50_000).unwrap();

        // Queue 3 status-queue messages; GSP refuses to assert SUSPENDED in MAILBOX0 until
        // all 3 have been drained and acknowledged via NV_PGSP_MSGQ_TAIL_0.
        let mut rx_head = 0u32;
        for _ in 0..3 {
            let mut mmu_evt = [0u8; GMCAPI_HEADER_BYTES];
            GmcApiHeader::new_request(gmcapi_cmd::MMU_FAULT_QUEUED, 0, 0, 0)
                .encode(&mut mmu_evt)
                .unwrap();
            push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_GMCAPI, &mmu_evt, false);
        }
        host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);

        let mut rx_frame = vec![0u8; MSGQ_615_ELEMENT_MAX_BYTES];
        let drained = client
            .wait_for_processor_suspend(&mut host, &mut shared, &mut rx_frame, MOCK_MBOX0, 50_000)
            .unwrap();
        assert_eq!(drained, 3);
        assert_eq!(client.mmu_faults_seen, 3);
        assert_eq!(host.regs.get(&NV_PGSP_MSGQ_TAIL_0), Some(&3));

        // Problem #15: once SUSPENDED is asserted, queued post-suspend frames are NOT drained.
        let mut extra_evt = [0u8; GMCAPI_HEADER_BYTES];
        GmcApiHeader::new_request(gmcapi_cmd::MMU_FAULT_QUEUED, 0, 99, 0)
            .encode(&mut extra_evt)
            .unwrap();
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_GMCAPI, &extra_evt, false);
        host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);
        let drained2 = client
            .wait_for_processor_suspend(&mut host, &mut shared, &mut rx_frame, MOCK_MBOX0, 50_000)
            .unwrap();
        assert_eq!(drained2, 0);
        assert_eq!(client.mmu_faults_seen, 3);
        assert_eq!(host.regs.get(&NV_PGSP_MSGQ_TAIL_0), Some(&3));
    }

    #[test]
    fn malformed_unrelated_frame_skipped_and_short_rx_frame_rejected_before_send() {
        let mut shared = vec![0u8; MSGQ_615_SHARED_BYTES];
        init_mock_615_queues(&mut shared);
        let mut host = Mock615Host::new();
        let mut client = Gsp615RpcClient::new(50_000);
        client.link_status_queue(&mut host, &shared, 50_000).unwrap();

        // Problem #14: short rx_frame must fail BEFORE touching cmdQueue head or sequence.
        let mut short_rx = vec![0u8; 64];
        let seq_before = client.rpc_seq;
        let gmc_seq_before = client.gmcapi_seq;
        let mut rx_out = [0u8; 16];
        assert_eq!(
            client.rpc_call_sync(&mut host, &mut shared, &mut short_rx, func::GSP_RM_CONTROL, &[0u8; 8], &mut rx_out),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(client.rpc_seq, seq_before);
        assert_eq!(host.regs.get(&NV_PGSP_QUEUE_HEAD_0).copied().unwrap_or(0), 0);

        let mut st580 = GspStaticConfigInfo580::zeroed();
        let mut st615 = GspStaticConfigExt615::zeroed();
        assert_eq!(
            client.gsp_init(&mut host, &mut shared, &mut short_rx, &[0u8; 8], &mut st580, &mut st615),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(client.gmcapi_seq, gmc_seq_before);
        assert_eq!(host.regs.get(&NV_PGSP_QUEUE_HEAD_0).copied().unwrap_or(0), 0);

        // Problem #8: a malformed unrelated RM_RPC frame (bogus rpc.length > payload_len) queued
        // ahead of our reply is skipped and counted rather than aborting our RPC with 0x25.
        let mut rx_head = 0u32;
        let mut bad_unrelated = [0u8; RPC_HEADER_BYTES + 4];
        let mut bad_hdr = RpcHeader::request(0x1006, 0x1_0000, 999, 0);
        bad_hdr.rpc_result = 0;
        bad_hdr.encode(&mut bad_unrelated[..RPC_HEADER_BYTES]).unwrap();
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_RM_RPC, &bad_unrelated, false);

        // Enqueue the real matching reply right behind it.
        let mut good_reply = [0u8; RPC_HEADER_BYTES + 16];
        let mut good_hdr = RpcHeader::request(func::GSP_RM_CONTROL, 16, client.rpc_seq, 0);
        good_hdr.rpc_result = 0;
        good_hdr.encode(&mut good_reply[..RPC_HEADER_BYTES]).unwrap();
        good_reply[RPC_HEADER_BYTES..].fill(0x5a);
        push_statq_nvdm(&mut shared, &mut rx_head, NVDM_TYPE_RM_RPC, &good_reply, false);
        host.regs.insert(NV_PGSP_MSGQ_HEAD_0, rx_head);

        let mut rx_frame = vec![0u8; MSGQ_615_ELEMENT_MAX_BYTES];
        let rep = client
            .rpc_call_sync(&mut host, &mut shared, &mut rx_frame, func::GSP_RM_CONTROL, &[0u8; 8], &mut rx_out)
            .unwrap();
        assert_eq!(rep.rpc_result, 0);
        assert_eq!(rep.records_sent, 1);
        assert_eq!(rep.records_received, 1);
        assert_eq!(rx_out, [0x5au8; 16]);
        assert_eq!(client.other_events_seen, 1);
        assert_eq!(host.regs.get(&NV_PGSP_MSGQ_TAIL_0), Some(&rx_head));
    }
}
