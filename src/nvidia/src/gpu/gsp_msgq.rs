//! Exact 580.178.04 GSP-RM sysmem shared-memory message queue (`GspMsgQueuesInit` /
//! `msgqTxCreate` / `msgqRxLink` with `MSGQ_FLAGS_SWAP_RX = 1`), `RMARGS`
//! (`GSP_ARGUMENTS_CACHED`), `LIBOS_ARGS` (`LibosMemoryRegionInitArgument[]`),
//! `GSP_SET_SYSTEM_INFO` (`0x3a8` = 936 bytes), and GSP CPU sequencer core ops.
//!
//! Verified directly against NVIDIA 580.178.04 `nv-kernel.o_binary`:
//! - `GspMsgQueuesInit`, `GspStatusQueueInit`, `msgqTxCreate`, `msgqRxMarkConsumed`
//! - `kgspSetupLibosInitArgs_IMPL`, `kgspPopulateGspRmInitArgs_IMPL`
//! - `rpcGspSetSystemInfo_v17_00` (`0x3a8` payload), `kgspSetCmdQueueHead_TU102` (`0x110c00`)
//! - `kgspExecuteSequencerBuffer_IMPL` (`CORE_RESET` / `CORE_START` / `CORE_WAIT_FOR_HALT` / `CORE_RESUME`)

use crate::gpu::gsp_boot::{
    program_libos_boot_args_addr, LibosMemoryRegionInitArgument, LibosMemoryRegionKind,
    LibosMemoryRegionLoc,
};
use crate::gpu::gsp_hs_falcon::{
    flcn_off, is_riscv_active_ga102, reset_falcon_ga102, reset_into_riscv_ga102,
    start_falcon_cpu_tu102, wait_falcon_halt, FalconRegs, NV_PGC6_BSI_SECURE_SCRATCH_14,
    NV_PGC6_BSI_SECURE_SCRATCH_14_RELOAD_DONE,
};
use crate::gpu::gsp_rpc::{
    pack_message, unpack_message, ContinuationSplitter, RpcHeader, MSG_ELEM_HEADER_BYTES,
    MSG_PAGE_BYTES,
};
use crate::gpu::gsp_sequencer::opcode;
use crate::gpu::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// Default command queue bytes (`0x40000` = 256 KiB = 1 header page + 63 message pages).
pub const GSP_CMDQ_BYTES: usize = 0x4_0000;
/// Default status queue bytes (`0x40000` = 256 KiB = 1 header page + 63 message pages).
pub const GSP_STATQ_BYTES: usize = 0x4_0000;
/// Shared queue page-table size (`0x1000` = 4 KiB, holds up to 512 64-bit page addresses).
pub const GSP_QUEUE_PT_BYTES: usize = 0x1000;
/// Total shared queue buffer size (`0x81000` = 516 KiB = 129 pages).
pub const GSP_SHARED_QUEUE_BYTES: usize = GSP_QUEUE_PT_BYTES + GSP_CMDQ_BYTES + GSP_STATQ_BYTES;
/// Total 4 KiB pages in the default shared queue (`1 + 64 + 64 = 129`).
pub const GSP_SHARED_QUEUE_PAGES: u32 = (GSP_SHARED_QUEUE_BYTES / MSG_PAGE_BYTES) as u32;
/// Offset of `cmdq` inside the shared queue buffer (`0x1000`).
pub const GSP_CMDQ_OFFSET: usize = GSP_QUEUE_PT_BYTES;
/// Offset of `statq` inside the shared queue buffer (`0x41000`).
pub const GSP_STATQ_OFFSET: usize = GSP_QUEUE_PT_BYTES + GSP_CMDQ_BYTES;

/// `msgqTxHeader.flags` bit 0 (`MSGQ_FLAGS_SWAP_RX = 1`):
/// CPU writes `cmdq.writePtr` (`cmdq + 0x10`) AND `statq.readPtr` (`cmdq + 0x20`),
/// while GSP writes `statq.writePtr` (`statq + 0x10`) AND `cmdq.readPtr` (`statq + 0x20`).
pub const MSGQ_FLAGS_SWAP_RX: u32 = 1;
/// Offset of `msgqRxHeader` (`readPtr`) inside each queue's header page (`hdrAlign = 4` -> `0x20`).
pub const MSGQ_RX_HDR_OFF: usize = 0x20;
/// Offset of the first 4 KiB message entry inside each queue (`msgAlign = 12` -> `0x1000`).
pub const MSGQ_ENTRY_OFF: usize = 0x1000;
/// Number of 4 KiB message slots in a 256 KiB queue (`(0x40000 - 0x1000) / 0x1000 = 63`).
pub const MSGQ_MSG_COUNT: u32 = ((GSP_CMDQ_BYTES - MSGQ_ENTRY_OFF) / MSG_PAGE_BYTES) as u32;

/// Exact `rpcGspSetSystemInfo_v17_00` payload size (`0x3a8` = 936 bytes).
pub const GSP_SET_SYSTEM_INFO_BYTES: usize = 0x3a8;
/// Exact `rpcGetGspStaticInfo_v14_00` (`func::GET_GSP_STATIC_INFO = 0x41`) payload size (`0x700` = 1792 bytes).
pub const GSP_STATIC_INFO_BYTES: usize = 0x700;
/// Default LIBOS log buffer size (64 KiB each for `LOGINIT`, `LOGINTR`, `LOGRM`).
pub const LIBOS_LOG_BUFFER_BYTES: usize = 0x1_0000;

/// Parsed subset of 580.178.04 `GspStaticConfigInfo` (`0x700` bytes from `GET_GSP_STATIC_INFO = 0x41`).
///
/// Field offsets verified directly in `nv-kernel.o_binary`:
/// - `+0x24..+0x34`: `gpuUuid` (`gpuGenGidData_FWCLIENT` `0x1ee1cc`)
/// - `+0x56c..+0x5ac`: `gpuNameString` (`gpuGetNameString_FWCLIENT` `0x1ee506`)
/// - `+0x5ac..+0x5ec`: `gpuShortNameString` (`gpuGetShortNameString_FWCLIENT` `0x1ee563`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspStaticInfo {
    pub gpu_uuid: [u8; 16],
    pub gpu_name: [u8; 64],
    pub gpu_short_name: [u8; 64],
}

impl GspStaticInfo {
    pub const fn empty() -> Self {
        Self {
            gpu_uuid: [0; 16],
            gpu_name: [0; 64],
            gpu_short_name: [0; 64],
        }
    }

    /// Parses `GspStaticConfigInfo` (`0x700` bytes) in-place into `out` (zero large-struct stack return / `memcpy`).
    pub fn parse_into(buf: &[u8], out: &mut Self) -> bool {
        if buf.len() < GSP_STATIC_INFO_BYTES {
            return false;
        }
        copy_bytes_novec(&mut out.gpu_uuid, &buf[0x24..0x34]);
        copy_bytes_novec(&mut out.gpu_name, &buf[0x56c..0x5ac]);
        copy_bytes_novec(&mut out.gpu_short_name, &buf[0x5ac..0x5ec]);
        true
    }

    pub fn parse(buf: &[u8]) -> Option<Self> {
        let mut info = Self::empty();
        if Self::parse_into(buf, &mut info) {
            Some(info)
        } else {
            None
        }
    }
}

/// Classification of an RM ioctl escape when a live GSP-RM session is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspEscapeRoute {
    /// Handled exclusively by CPU-RM (`ControlNode`), e.g. `NV0000_CTRL_CMD_*`,
    /// `NV01_ROOT` / `NV01_ROOT_CLIENT` allocation, `CARD_INFO`, `SYS_PARAMS`, etc.
    LocalOnly,
    /// Forwarded over the live GSP-RM RPC queue (`GSP_RM_CONTROL`, `GSP_RM_ALLOC`,
    /// `FREE` of non-root object, `DUP_OBJECT`, `MAP_MEMORY_DMA`, `UNMAP_MEMORY_DMA`).
    ForwardGsp,
    /// Root client `FREE` (`object == client`): free on GSP-RM (if registered) AND
    /// fall through to CPU-RM (`ControlNode`) to release local client state.
    FreeRootBoth,
}

/// Decides whether an RM ioctl escape stays in CPU-RM (`ControlNode`) or forwards to GSP-RM.
pub fn classify_gsp_escape(escape: u32, top: &[u8]) -> GspEscapeRoute {
    match escape {
        // NV_ESC_RM_FREE (0x29): client @ +0, parent @ +4, object @ +8
        0x29 if top.len() >= 0x10 => {
            let client = rd_u32_le(top, 0);
            let object = rd_u32_le(top, 8);
            if client != 0 && object == client {
                GspEscapeRoute::FreeRootBoth
            } else {
                GspEscapeRoute::ForwardGsp
            }
        }
        // NV_ESC_RM_CONTROL (0x2a): client @ +0, object @ +4, cmd @ +8
        0x2a if top.len() >= 0x20 => {
            let cmd = rd_u32_le(top, 8);
            let cls = cmd >> 16;
            // All NV0000_CTRL_CMD_* (class 0x0000: system/GPU probe/attach/UUID/version)
            // and NV_CONF_COMPUTE_CTRL_CMD_* (class 0xcb33: CPU-RM system object)
            // are CPU-RM controls handled locally by ControlNode.
            if cls == 0x0000 || cls == 0xcb33 {
                GspEscapeRoute::LocalOnly
            } else {
                GspEscapeRoute::ForwardGsp
            }
        }
        // NV_ESC_RM_ALLOC (0x2b): client @ +0, parent @ +4, object @ +8, class @ +12
        0x2b if top.len() >= 0x20 => {
            let class = rd_u32_le(top, 12);
            // CPU-RM objects (root, confidential compute, user shared data, and
            // CPU-RM-managed system/video/virtual/os-desc memory allocations).
            if matches!(
                class,
                0x0000 | 0x0041 | 0xcb33 | 0x00de | 0x003e | 0x0040 | 0x0071 | 0x50a0
            ) {
                GspEscapeRoute::LocalOnly
            } else {
                GspEscapeRoute::ForwardGsp
            }
        }
        // NV_ESC_RM_DUP_OBJECT (0x34), MAP_MEMORY_DMA (0x57), UNMAP_MEMORY_DMA (0x58)
        0x34 if top.len() >= 0x1c => GspEscapeRoute::ForwardGsp,
        0x57 if top.len() >= 0x40 => GspEscapeRoute::ForwardGsp,
        0x58 if top.len() >= 0x30 => GspEscapeRoute::ForwardGsp,
        _ => GspEscapeRoute::LocalOnly,
    }
}

/// Computes the userspace parameter `(address, length)` to copy in `nv_rs_rmapi_prepare`
/// for a GSP-forwarded `RM_CONTROL` (`0x2a`) or `NVOS64` `RM_ALLOC` (`0x2b`, `0x30` bytes).
///
/// Returns:
/// - `Ok(Some((addr, len)))`: copy `len` bytes from `addr` for GSP forwarding.
/// - `Ok(None)`: not a direct GSP-sized copy (fall back to `ControlNode::prepare`, e.g. `0x20`-byte legacy `RM_ALLOC`).
/// - `Err(NvStatus)`: invalid argument (e.g. non-zero size with null pointer, or size > `max_params`).
pub fn gsp_prepare_params_range(
    escape: u32,
    top: &[u8],
    max_params: usize,
) -> Result<Option<(u64, usize)>, NvStatus> {
    if classify_gsp_escape(escape, top) != GspEscapeRoute::ForwardGsp {
        return Ok(None);
    }
    match escape {
        // NVOS54_PARAMETERS (0x20 bytes): pParams @ +16 (u64), paramsSize @ +24 (u32)
        0x2a if top.len() >= 0x20 => {
            let addr = u64::from_le_bytes([
                top[16], top[17], top[18], top[19], top[20], top[21], top[22], top[23],
            ]);
            let len = rd_u32_le(top, 24) as usize;
            if (len != 0) != (addr != 0) || len > max_params {
                return Err(NvStatus::INVALID_ARGUMENT);
            }
            Ok(Some((addr, len)))
        }
        // NVOS64_PARAMETERS (0x30 bytes): pAllocParms @ +16 (u64), paramsSize @ +32 (u32)
        0x2b if top.len() >= 0x30 => {
            let addr = u64::from_le_bytes([
                top[16], top[17], top[18], top[19], top[20], top[21], top[22], top[23],
            ]);
            let len = rd_u32_le(top, 32) as usize;
            if addr == 0 {
                if len != 0 {
                    return Err(NvStatus::INVALID_ARGUMENT);
                }
                return Ok(Some((0, 0)));
            }
            if len == 0 {
                // Caller passed a non-null pointer with paramsSize == 0 (legacy style in NVOS64);
                // fall back to ControlNode::prepare's class parameter-size table.
                return Ok(None);
            }
            if len > max_params {
                return Err(NvStatus::INVALID_ARGUMENT);
            }
            Ok(Some((addr, len)))
        }
        _ => Ok(None),
    }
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
fn wr_u64_le(buf: &mut [u8], off: usize, val: u64) {
    let b = val.to_le_bytes();
    let mut i = 0;
    while i < 8 {
        buf[off + i] = b[i];
        i += 1;
    }
}

#[inline]
fn copy_bytes_novec(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    let mut i = 0;
    while i < n {
        dst[i] = core::hint::black_box(src[i]);
        i += 1;
    }
}

#[inline]
fn zero_bytes_novec(dst: &mut [u8]) {
    let mut i = 0;
    while i < dst.len() {
        dst[i] = core::hint::black_box(0);
        i += 1;
    }
}

/// Live sysmem-backed GSP-RM message queue matching 580.178.04 `GspMsgQueuesInit` (`SWAP_RX = 1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SysmemGspQueue {
    pub cmdq_off: usize,
    pub statq_off: usize,
    pub cmdq_count: u32,
    pub statq_count: u32,
    pub statq_entry_off: usize,
    pub statq_rx_hdr_off: usize,
    pub statq_swap_rx: bool,
    pub statq_linked: bool,
    pub tx_write_ptr: u32,
    pub rx_read_ptr: u32,
    pub tx_seq: u32,
    pub rx_seq: u32,
}

impl SysmemGspQueue {
    pub const fn new() -> Self {
        Self {
            cmdq_off: GSP_CMDQ_OFFSET,
            statq_off: GSP_STATQ_OFFSET,
            cmdq_count: MSGQ_MSG_COUNT,
            statq_count: 0,
            statq_entry_off: MSGQ_ENTRY_OFF,
            statq_rx_hdr_off: MSGQ_RX_HDR_OFF,
            statq_swap_rx: true,
            statq_linked: false,
            tx_write_ptr: 0,
            rx_read_ptr: 0,
            tx_seq: 0,
            rx_seq: 0,
        }
    }

    /// Initializes `cmdq`'s 32-byte `msgqTxHeader` and zero `msgqRxHeader` in `shared_mem`,
    /// matching `msgqTxCreate(..., 0x40000, 0x1000, 4, 12, MSGQ_FLAGS_SWAP_RX)`.
    pub fn init_cmdq(&mut self, shared_mem: &mut [u8]) -> Result<(), NvStatus> {
        if shared_mem.len() < GSP_SHARED_QUEUE_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut shared_mem[self.cmdq_off..self.cmdq_off + MSG_PAGE_BYTES]);
        // `msgqTxHeader` at `cmdq + 0x00`:
        wr_u32_le(shared_mem, self.cmdq_off, 0); // version = 0
        wr_u32_le(shared_mem, self.cmdq_off + 0x04, GSP_CMDQ_BYTES as u32); // size
        wr_u32_le(shared_mem, self.cmdq_off + 0x08, MSG_PAGE_BYTES as u32); // msgSize
        wr_u32_le(shared_mem, self.cmdq_off + 0x0c, self.cmdq_count); // msgCount = 63
        wr_u32_le(shared_mem, self.cmdq_off + 0x10, 0); // writePtr = 0
        wr_u32_le(shared_mem, self.cmdq_off + 0x14, MSGQ_FLAGS_SWAP_RX); // flags = 1
        wr_u32_le(shared_mem, self.cmdq_off + 0x18, MSGQ_RX_HDR_OFF as u32); // rxHdrOff = 0x20
        wr_u32_le(shared_mem, self.cmdq_off + 0x1c, MSGQ_ENTRY_OFF as u32); // entryOff = 0x1000
                                                                            // `statq` readPtr slot inside `cmdq` header page (`SWAP_RX = 1`) starts at 0.
        wr_u32_le(shared_mem, self.cmdq_off + MSGQ_RX_HDR_OFF, 0);
        self.tx_write_ptr = 0;
        self.rx_read_ptr = 0;
        self.tx_seq = 0;
        self.rx_seq = 0;
        self.statq_linked = false;
        Ok(())
    }

    /// Attempts to link to GSP's status queue header at `statq + 0x00` (`GspStatusQueueInit` / `msgqRxLink`).
    /// Returns `Ok(true)` once GSP has written a valid `msgqTxHeader`, `Ok(false)` while still zeroed.
    pub fn try_link_statq(&mut self, shared_mem: &[u8]) -> Result<bool, NvStatus> {
        if shared_mem.len() < GSP_SHARED_QUEUE_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let base = self.statq_off;
        let version = rd_u32_le(shared_mem, base);
        let size = rd_u32_le(shared_mem, base + 0x04);
        let msg_size = rd_u32_le(shared_mem, base + 0x08);
        let msg_count = rd_u32_le(shared_mem, base + 0x0c);
        let flags = rd_u32_le(shared_mem, base + 0x14);
        let rx_hdr_off = rd_u32_le(shared_mem, base + 0x18) as usize;
        let entry_off = rd_u32_le(shared_mem, base + 0x1c) as usize;
        if size == 0 || msg_size == 0 || msg_count == 0 {
            return Ok(false);
        }
        if version != 0
            || msg_size as usize != MSG_PAGE_BYTES
            || (size as usize) > GSP_STATQ_BYTES
            || entry_off < MSG_PAGE_BYTES
            || entry_off + (msg_count as usize) * MSG_PAGE_BYTES > (size as usize)
        {
            return Err(NvStatus(0x25));
        }
        self.statq_count = msg_count;
        self.statq_entry_off = entry_off;
        self.statq_rx_hdr_off = if rx_hdr_off >= 0x20 && rx_hdr_off + 4 <= MSG_PAGE_BYTES {
            rx_hdr_off
        } else {
            MSGQ_RX_HDR_OFF
        };
        self.statq_swap_rx = (flags & MSGQ_FLAGS_SWAP_RX) != 0;
        self.statq_linked = true;
        Ok(true)
    }

    fn cmdq_read_ptr(&self, shared_mem: &[u8]) -> u32 {
        // When SWAP_RX=1 and statq is linked, GSP writes cmdq's readPtr into `statq + rxHdrOff`.
        // Before statq is linked (async init RPCs queued prior to boot), readPtr is 0.
        if !self.statq_linked {
            0
        } else if self.statq_swap_rx {
            rd_u32_le(shared_mem, self.statq_off + self.statq_rx_hdr_off) % self.cmdq_count
        } else {
            rd_u32_le(shared_mem, self.cmdq_off + MSGQ_RX_HDR_OFF) % self.cmdq_count
        }
    }

    fn cmdq_free_slots(&self, shared_mem: &[u8]) -> u32 {
        let r = self.cmdq_read_ptr(shared_mem);
        let used = (self.tx_write_ptr + self.cmdq_count - r) % self.cmdq_count;
        self.cmdq_count.saturating_sub(1 + used)
    }

    /// Packs and enqueues one 580.178.04 `GSP_MSG_QUEUE_ELEMENT` frame into `cmdq` in `shared_mem`,
    /// advances `cmdq.txHdr.writePtr`, invokes `sync_write` (memory barrier / DMA flush), and
    /// invokes `ring_doorbell` (pass `|| Ok(())` when pre-queueing async init RPCs before boot,
    /// or `|| io.write32(NV_PGSP_QUEUE_HEAD_0, 0)` when GSP is running).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn send_one_580(
        &mut self,
        shared_mem: &mut [u8],
        scratch: &mut [u8],
        function: u32,
        payload: &[u8],
        gfid: u32,
        mut ring_doorbell: impl FnMut() -> Result<(), NvStatus>,
        mut sync_write: impl FnMut(),
    ) -> Result<u32, NvStatus> {
        if shared_mem.len() < GSP_SHARED_QUEUE_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let seq = self.tx_seq;
        let rpc = RpcHeader::request(function, payload.len() as u32, seq, gfid);
        let (total_len, elem_count) =
            pack_message(scratch, seq, &rpc, payload).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        if elem_count == 0 || self.cmdq_free_slots(shared_mem) < elem_count {
            return Err(NvStatus(0x1a)); // NV_ERR_INSUFFICIENT_RESOURCES
        }
        let mut rem = &scratch[..total_len];
        let mut slot = self.tx_write_ptr % self.cmdq_count;
        while !rem.is_empty() {
            let dst_off = self.cmdq_off + MSGQ_ENTRY_OFF + (slot as usize) * MSG_PAGE_BYTES;
            let chunk = rem.len().min(MSG_PAGE_BYTES);
            copy_bytes_novec(&mut shared_mem[dst_off..dst_off + chunk], &rem[..chunk]);
            if chunk < MSG_PAGE_BYTES {
                zero_bytes_novec(&mut shared_mem[dst_off + chunk..dst_off + MSG_PAGE_BYTES]);
            }
            rem = &rem[chunk..];
            slot = (slot + 1) % self.cmdq_count;
        }
        sync_write();
        wr_u32_le(shared_mem, self.cmdq_off + 0x10, slot);
        sync_write();
        self.tx_write_ptr = slot;
        self.tx_seq = seq.wrapping_add(1);
        ring_doorbell()?;
        Ok(seq)
    }

    /// Sends an arbitrarily sized 580.178.04 RPC, fragmenting with `CONTINUATION_RECORD` (`0x47`)
    /// whenever `payload` exceeds `max_rpc_bytes`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn send_fragmented_580(
        &mut self,
        shared_mem: &mut [u8],
        scratch: &mut [u8],
        function: u32,
        payload: &[u8],
        gfid: u32,
        max_rpc_bytes: usize,
        mut ring_doorbell: impl FnMut() -> Result<(), NvStatus>,
        mut sync_write: impl FnMut(),
    ) -> Result<(u32, u32), NvStatus> {
        let start_seq = self.tx_seq;
        // Dry-run the splitter so a capacity failure never leaves a partial RPC queued.
        let mut probe =
            ContinuationSplitter::new(function, payload, start_seq, gfid, max_rpc_bytes)
                .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let mut needed = 0u32;
        while let Some((_, chunk)) = probe.next_chunk() {
            let bytes = MSG_ELEM_HEADER_BYTES + crate::gpu::gsp_rpc::RPC_HEADER_BYTES + chunk.len();
            needed = needed.saturating_add(bytes.div_ceil(MSG_PAGE_BYTES) as u32);
        }
        if needed == 0 || self.cmdq_free_slots(shared_mem) < needed {
            return Err(NvStatus(0x1a));
        }
        let mut splitter =
            ContinuationSplitter::new(function, payload, start_seq, gfid, max_rpc_bytes)
                .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let mut packets = 0u32;
        while let Some((hdr, chunk)) = splitter.next_chunk() {
            let _ = self.send_one_580(
                shared_mem,
                scratch,
                hdr.function,
                chunk,
                gfid,
                &mut ring_doorbell,
                &mut sync_write,
            )?;
            packets += 1;
        }
        Ok((start_seq, packets))
    }

    /// Polls `statq` in `shared_mem` for the next incoming 580.178.04 RPC/event message,
    /// copies it into `scratch`, verifies the XOR checksum, advances `statq.readPtr`
    /// (`cmdq + 0x20` when `SWAP_RX = 1`), and returns `Some((seq_num, RpcHeader, payload_len))`.
    #[inline(never)]
    pub fn recv_one_580(
        &mut self,
        shared_mem: &mut [u8],
        scratch: &mut [u8],
        mut sync_read: impl FnMut(),
        mut sync_write: impl FnMut(),
    ) -> Result<Option<(u32, RpcHeader, usize)>, NvStatus> {
        if !self.statq_linked || self.statq_count == 0 {
            return Ok(None);
        }
        sync_read();
        let w = rd_u32_le(shared_mem, self.statq_off + 0x10) % self.statq_count;
        let pending = (w + self.statq_count - self.rx_read_ptr) % self.statq_count;
        if pending == 0 {
            return Ok(None);
        }
        // Copy first page to read `elem_count` at +0x28.
        let first_off =
            self.statq_off + self.statq_entry_off + (self.rx_read_ptr as usize) * MSG_PAGE_BYTES;
        if scratch.len() < MSG_PAGE_BYTES || first_off + MSG_PAGE_BYTES > shared_mem.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        copy_bytes_novec(
            &mut scratch[..MSG_PAGE_BYTES],
            &shared_mem[first_off..first_off + MSG_PAGE_BYTES],
        );
        let elem_count = rd_u32_le(scratch, 0x28);
        if elem_count == 0
            || elem_count > pending
            || (elem_count as usize) * MSG_PAGE_BYTES > scratch.len()
        {
            return Err(NvStatus(0x2f));
        }
        for i in 1..(elem_count as usize) {
            let slot = (self.rx_read_ptr + i as u32) % self.statq_count;
            let src_off = self.statq_off + self.statq_entry_off + (slot as usize) * MSG_PAGE_BYTES;
            let dst_off = i * MSG_PAGE_BYTES;
            copy_bytes_novec(
                &mut scratch[dst_off..dst_off + MSG_PAGE_BYTES],
                &shared_mem[src_off..src_off + MSG_PAGE_BYTES],
            );
        }
        let frame_bytes = (elem_count as usize) * MSG_PAGE_BYTES;
        let (seq, rpc, payload) =
            unpack_message(&scratch[..frame_bytes]).map_err(|_| NvStatus(0x2f))?;
        let payload_len = payload.len();
        let new_read = (self.rx_read_ptr + elem_count) % self.statq_count;
        // Write CPU's readPtr into `cmdq + 0x20` when SWAP_RX=1 (or `statq + rxHdrOff` otherwise).
        let read_ptr_off = if self.statq_swap_rx {
            self.cmdq_off + MSGQ_RX_HDR_OFF
        } else {
            self.statq_off + self.statq_rx_hdr_off
        };
        wr_u32_le(shared_mem, read_ptr_off, new_read);
        sync_write();
        self.rx_read_ptr = new_read;
        self.rx_seq = seq.wrapping_add(1);
        Ok(Some((seq, rpc, payload_len)))
    }
}

impl Default for SysmemGspQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Populates the 4 KiB `RMARGS` (`GSP_ARGUMENTS_CACHED`) DMA page matching
/// `kgspPopulateGspRmInitArgs_IMPL` (`nv-kernel.o_binary` `0x219880`).
pub fn write_gsp_rm_init_args(
    out_page: &mut [u8],
    shared_mem_phys_addr: u64,
    page_table_entry_count: u32,
    cmd_queue_offset: u64,
    stat_queue_offset: u64,
) -> Result<(), NvStatus> {
    if out_page.len() < 0x60 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    zero_bytes_novec(out_page);
    wr_u64_le(out_page, 0x00, shared_mem_phys_addr);
    wr_u32_le(out_page, 0x08, page_table_entry_count);
    wr_u64_le(out_page, 0x10, cmd_queue_offset);
    wr_u64_le(out_page, 0x18, stat_queue_offset);
    // +0x20..+0x28: init_msg_sr_data = 0 (cold boot)
    // +0x28: bDmemStack / bInPMTransition = 0
    // +0x2c: gpuInstance = 0
    // +0x30: `kgspPopulateGspRmInitArgs_IMPL` (`0x2199b7`) sets `0x30(%rbx) = 1` on cold boot!
    out_page[0x30] = 1;
    // +0x38..+0x58: profiler & SR meta = 0
    Ok(())
}

/// Populates page 0 of a contiguous LIBOS log buffer (`LOGINIT`, `LOGINTR`, `LOGRM`) matching
/// `_setupLogBufferBaremetal` (`nv-kernel.o_binary` `0x21768b..0x2176bd`):
/// - `+0x00..+0x08`: `0u64` (initial `put` pointer)
/// - `+0x08 + i*8`: `base_dma + i * 0x1000` for `i in 0..(log_bytes / 0x1000)`
pub fn init_libos_log_page_table(
    page0: &mut [u8],
    base_dma: u64,
    log_bytes: usize,
) -> Result<(), NvStatus> {
    let num_pages = log_bytes.div_ceil(MSG_PAGE_BYTES);
    let table_end = 8usize
        .checked_add(num_pages.checked_mul(8).ok_or(NvStatus::INVALID_ARGUMENT)?)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if page0.len() < MSG_PAGE_BYTES || table_end > MSG_PAGE_BYTES || num_pages == 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    zero_bytes_novec(&mut page0[..MSG_PAGE_BYTES]);
    let mut i = 0usize;
    while i < num_pages {
        wr_u64_le(
            page0,
            8 + i * 8,
            base_dma.wrapping_add((i as u64) * (MSG_PAGE_BYTES as u64)),
        );
        i += 1;
    }
    Ok(())
}

/// Populates the 4 KiB `LibosMemoryRegionInitArgument[]` page (`LOGINIT`, `LOGINTR`, `LOGRM`,
/// `RMARGS`, zero terminator) matching `kgspSetupLibosInitArgs_IMPL` (`0x21a0d0`).
pub fn write_libos_init_args(
    out_page: &mut [u8],
    loginit_dma: u64,
    logintr_dma: u64,
    logrm_dma: u64,
    log_bytes: u64,
    rmargs_dma: u64,
    rmargs_bytes: u64,
) -> Result<(), NvStatus> {
    if out_page.len() < 5 * 32 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    zero_bytes_novec(out_page);
    let entries = [
        LibosMemoryRegionInitArgument::new(
            *b"LOGINIT\0",
            loginit_dma,
            log_bytes,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"LOGINTR\0",
            logintr_dma,
            log_bytes,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"LOGRM\0\0\0",
            logrm_dma,
            log_bytes,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"RMARGS\0\0",
            rmargs_dma,
            rmargs_bytes,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
    ];
    for (idx, e) in entries.iter().enumerate() {
        let base = idx * 32;
        wr_u64_le(out_page, base, e.id8);
        wr_u64_le(out_page, base + 0x08, e.pa);
        wr_u64_le(out_page, base + 0x10, e.size);
        out_page[base + 0x18] = e.kind;
        out_page[base + 0x19] = e.loc;
    }
    Ok(())
}

/// Exact 580.178.04 LIBOS3 (`GA10x`/`AD10x`/`GH100`/`GB10x`/`GB20x`) `LOGINIT` buffer size (`4 KiB`).
pub const LIBOS3_LOGINIT_BYTES: usize = 0x1000;

/// Populates the 4 KiB `LibosMemoryRegionInitArgument[]` page for 580.178.04 LIBOS3
/// (`GA10x`/`AD10x` `gsp_ga10x.bin`), matching `kgspInitRm_IMPL` (`0x21a580..0x21a884`) +
/// `kgspSetupLibosInitArgs_IMPL` (`0x21a0d0`):
/// `[LOGINTR, LOGRM, LOGMNOC, LOGDBG, LOGROOT, LOGINIT, LOGKRNL, RMARGS, 0]`.
#[allow(clippy::too_many_arguments)]
pub fn write_libos_init_args_v3(
    out_page: &mut [u8],
    logintr_dma: u64,
    logrm_dma: u64,
    logmnoc_dma: u64,
    logdbg_dma: u64,
    logroot_dma: u64,
    loginit_dma: u64,
    logkrnl_dma: u64,
    rmargs_dma: u64,
) -> Result<(), NvStatus> {
    if out_page.len() < 9 * 32 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    zero_bytes_novec(out_page);
    let log_sz = LIBOS_LOG_BUFFER_BYTES as u64;
    let entries = [
        LibosMemoryRegionInitArgument::new(
            *b"LOGINTR\0",
            logintr_dma,
            log_sz,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"LOGRM\0\0\0",
            logrm_dma,
            log_sz,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"LOGMNOC\0",
            logmnoc_dma,
            log_sz,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"LOGDBG\0\0",
            logdbg_dma,
            log_sz,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"LOGROOT\0",
            logroot_dma,
            log_sz,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"LOGINIT\0",
            loginit_dma,
            LIBOS3_LOGINIT_BYTES as u64,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"LOGKRNL\0",
            logkrnl_dma,
            log_sz,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
        LibosMemoryRegionInitArgument::new(
            *b"RMARGS\0\0",
            rmargs_dma,
            MSG_PAGE_BYTES as u64,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ),
    ];
    for (idx, e) in entries.iter().enumerate() {
        let base = idx * 32;
        wr_u64_le(out_page, base, e.id8);
        wr_u64_le(out_page, base + 0x08, e.pa);
        wr_u64_le(out_page, base + 0x10, e.size);
        out_page[base + 0x18] = e.kind;
        out_page[base + 0x19] = e.loc;
    }
    Ok(())
}

/// Host PCI & system metadata for `GSP_SET_SYSTEM_INFO` (`rpcGspSetSystemInfo_v17_00`, `0x3a8` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspSystemInfoParams {
    pub gpu_phys_addr: u64,
    pub gpu_phys_fb_addr: u64,
    pub gpu_phys_inst_addr: u64,
    pub domain: u32,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub subvendor_id: u16,
    pub subdevice_id: u16,
    pub revision_id: u8,
    pub is_primary: bool,
    pub max_user_va: u64,
    pub host_page_size: u64,
    pub notify_op_shared_surface_phys_addr: u64,
}

impl GspSystemInfoParams {
    /// Encodes `nvDomainBusDeviceFunc` matching NVIDIA's PCI locator packing:
    /// `(domain << 32) | (bus << 8) | (device << 3) | function`.
    pub const fn domain_bus_dev_fn(&self) -> u64 {
        ((self.domain as u64) << 32)
            | ((self.bus as u64) << 8)
            | (((self.device & 0x1f) as u64) << 3)
            | ((self.function & 0x7) as u64)
    }

    /// Serializes the exact `0x3a8`-byte `GspSystemInfo` RPC payload matching
    /// `rpcGspSetSystemInfo_v17_00` (`nv-kernel.o_binary` `0x35ce87..0x35d244`).
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, NvStatus> {
        if out.len() < GSP_SET_SYSTEM_INFO_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut out[..GSP_SET_SYSTEM_INFO_BYTES]);
        // Offsets are `r15_off - 0x20` (because r15 includes the 0x20-byte RpcHeader).
        wr_u64_le(out, 0x00, self.gpu_phys_addr);
        wr_u64_le(out, 0x08, self.gpu_phys_fb_addr);
        wr_u64_le(out, 0x10, self.gpu_phys_inst_addr);
        wr_u64_le(out, 0x18, 0); // gpuPhysIoAddr
        wr_u64_le(out, 0x20, self.domain_bus_dev_fn());
        wr_u64_le(out, 0x28, 0); // simAccessBufPhysAddr
        wr_u64_le(out, 0x30, self.notify_op_shared_surface_phys_addr); // notifyOpSharedSurfacePhysAddr
                                                                       // +0x48 (`0x68(%r15)`): maxUserVa
        wr_u64_le(out, 0x48, self.max_user_va);
        // +0x50 (`0x70(%r15)`): pciConfigMirrorBase (`0x88000` on Turing/Ampere/Ada)
        wr_u32_le(out, 0x50, 0x0008_8000);
        // +0x54 (`0x74(%r15)`): pciConfigMirrorSize (`0x1000`)
        wr_u32_le(out, 0x54, 0x0000_1000);
        // +0x58 (`0x78(%r15)`): PCIDeviceID = (device_id << 16) | vendor_id
        wr_u32_le(
            out,
            0x58,
            (u32::from(self.device_id) << 16) | u32::from(self.vendor_id),
        );
        // +0x5c (`0x7c(%r15)`): PCISubDeviceID = (subdevice_id << 16) | subvendor_id
        wr_u32_le(
            out,
            0x5c,
            (u32::from(self.subdevice_id) << 16) | u32::from(self.subvendor_id),
        );
        // +0x60 (`0x80(%r15)`): PCIRevisionID
        wr_u32_le(out, 0x60, u32::from(self.revision_id));
        // +0x68 (`0x88(%r15)`): bIsPrimary
        out[0x68] = u8::from(self.is_primary);
        // +0x398 (`0x3b8(%r15)`): hostPageSize
        wr_u64_le(out, 0x398, self.host_page_size);
        Ok(GSP_SET_SYSTEM_INFO_BYTES)
    }
}

/// Executes a GSP CPU Sequencer `CORE_*` opcode (`5..=8`) on GA102 matching
/// `kgspExecuteSequencerBuffer_IMPL` (`0x21bd10`) and `kgspExecuteSequencerCommand_GA102` (`0x20f3e0`).
#[inline(never)]
pub fn execute_gsp_sequencer_core_op(
    io: &mut impl RegisterIo,
    op: u32,
    libos_args_dma: u64,
    boot_app_version: u32,
    mut delay_us: impl FnMut(u32),
) -> Result<(), NvStatus> {
    let gsp = FalconRegs::GA102_GSP;
    let sec2 = FalconRegs::GA102_SEC2;
    match op {
        opcode::CORE_RESET => {
            // Exact `kgspExecuteSequencerBuffer_IMPL` (`0x21c080..0x21c0c6`):
            // `kflcnReset_TU102` followed by `kflcnDisableCtxReq_TU102` (`0x1bbed0`).
            reset_falcon_ga102(io, gsp, 200_000, &mut delay_us)?;
            let fbif_ctl = io.read32(gsp.fbif_base + flcn_off::FBIF_CTL)?;
            io.write32(gsp.fbif_base + flcn_off::FBIF_CTL, fbif_ctl | (1 << 7))?;
            io.write32(gsp.reg_base + flcn_off::DMACTL, 0)?;
            Ok(())
        }
        opcode::CORE_START => start_falcon_cpu_tu102(io, gsp),
        opcode::CORE_WAIT_FOR_HALT => wait_falcon_halt(io, gsp, 200_000, &mut delay_us),
        opcode::CORE_RESUME => {
            // Exact `kgspExecuteSequencerCommand_GA102` (`0x20f430..0x20f540`):
            // 1. Reset GSP into RISC-V BootROM mode (`kflcnResetIntoRiscv_GA102`).
            reset_into_riscv_ga102(io, gsp, 200_000, &mut delay_us)?;
            // 2. Program LIBOS boot args physical address into GSP MAILBOX0/1.
            program_libos_boot_args_addr(io, libos_args_dma)?;
            // 3. Kick SEC2 reloader (`kflcnStartCpu_TU102` on SEC2).
            start_falcon_cpu_tu102(io, sec2)?;
            // 4. Wait for `_kgspIsReloadCompleted` (`0x1180f8` bit 26 == 1).
            let mut reloaded = false;
            for _ in 0..400_000u32 {
                let s14 = io.read32(NV_PGC6_BSI_SECURE_SCRATCH_14)?;
                if (s14 & NV_PGC6_BSI_SECURE_SCRATCH_14_RELOAD_DONE) != 0 {
                    reloaded = true;
                    break;
                }
                delay_us(10);
            }
            let sec2_mb0 = io.read32(sec2.reg_base + flcn_off::MAILBOX0)?;
            if !reloaded || sec2_mb0 != 0 {
                return Err(NvStatus(0x65));
            }
            // 5. Write `boot_app_version` to GSP `FALCON_OS` (`0x110080`) and verify RISC-V active.
            io.write32(gsp.reg_base + flcn_off::FALCON_OS, boot_app_version)?;
            if !is_riscv_active_ga102(io, gsp)? {
                return Err(NvStatus(0x55));
            }
            Ok(())
        }
        _ => Err(NvStatus::INVALID_ARGUMENT),
    }
}

/// Payload offset inside a single-packet 580.178.04 scratch buffer.
pub const MSG_580_PAYLOAD_OFFSET: usize = MSG_ELEM_HEADER_BYTES + 32;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::gsp_rpc::{event, func, NV_PGSP_QUEUE_HEAD_0, RPC_HEADER_BYTES};
    extern crate std;
    use std::vec;

    struct DummyIo {
        doorbells: u32,
        last_reg: u32,
        last_val: u32,
    }

    impl RegisterIo for DummyIo {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            if offset == FalconRegs::GA102_GSP.reg_base + flcn_off::CPUCTL {
                return Ok(flcn_off::CPUCTL_HALTED);
            }
            if offset == FalconRegs::GA102_GSP.reg_base + flcn_off::HWCFG2 {
                return Ok(flcn_off::HWCFG2_RESET_READY);
            }
            if offset == NV_PGC6_BSI_SECURE_SCRATCH_14 {
                return Ok(NV_PGC6_BSI_SECURE_SCRATCH_14_RELOAD_DONE);
            }
            if offset == FalconRegs::GA102_GSP.reg_base2 + flcn_off::RISCV_CPUCTL {
                return Ok(flcn_off::RISCV_CPUCTL_ACTIVE_STAT);
            }
            Ok(0)
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            if offset == NV_PGSP_QUEUE_HEAD_0 {
                self.doorbells += 1;
            }
            self.last_reg = offset;
            self.last_val = value;
            Ok(())
        }
    }

    #[test]
    fn sysmem_gsp_queue_swap_rx_roundtrip_matches_580() {
        let mut shared = vec![0u8; GSP_SHARED_QUEUE_BYTES];
        let mut scratch = vec![0u8; 2 * MSG_PAGE_BYTES];
        let mut q = SysmemGspQueue::new();
        q.init_cmdq(&mut shared).unwrap();

        // Verify cmdq msgqTxHeader matches msgqTxCreate(0x40000, 0x1000, 4, 12, SWAP_RX=1)
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x04), 0x40000);
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x08), 0x1000);
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x0c), 63);
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x14), 1);
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x18), 0x20);
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x1c), 0x1000);

        // Before GSP initializes statq, try_link_statq returns false.
        assert!(!q.try_link_statq(&shared).unwrap());

        // Enqueue GSP_SET_SYSTEM_INFO (936B) before boot (no doorbell yet).
        let sys_info = GspSystemInfoParams {
            gpu_phys_addr: 0xf600_0000,
            gpu_phys_fb_addr: 0x0000_0060_0000_0000,
            gpu_phys_inst_addr: 0x0000_0064_0000_0000,
            domain: 0,
            bus: 1,
            device: 0,
            function: 0,
            vendor_id: 0x10de,
            device_id: 0x2208,
            subvendor_id: 0x1462,
            subdevice_id: 0x389b,
            revision_id: 0xa1,
            is_primary: true,
            max_user_va: 0x0000_7fff_ffff_f000,
            host_page_size: 4096,
            notify_op_shared_surface_phys_addr: 0x0000_0001_2345_0000,
        };
        let mut sys_buf = [0u8; GSP_SET_SYSTEM_INFO_BYTES];
        let n = sys_info.encode(&mut sys_buf).unwrap();
        assert_eq!(n, 0x3a8);
        assert_eq!(
            u64::from_le_bytes(sys_buf[0x30..0x38].try_into().unwrap()),
            0x0000_0001_2345_0000
        );
        assert_eq!(rd_u32_le(&sys_buf, 0x58), 0x2208_10de);
        assert_eq!(rd_u32_le(&sys_buf, 0x5c), 0x389b_1462);

        let mut io = DummyIo {
            doorbells: 0,
            last_reg: 0,
            last_val: 0,
        };
        let seq = q
            .send_one_580(
                &mut shared,
                &mut scratch,
                func::GSP_SET_SYSTEM_INFO,
                &sys_buf,
                0,
                || io.write32(NV_PGSP_QUEUE_HEAD_0, 0),
                || {},
            )
            .unwrap();
        assert_eq!(seq, 0);
        assert_eq!(io.doorbells, 1);
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x10), 1);

        // Simulate GSP initializing statq header (SWAP_RX=1) and posting GSP_INIT_DONE!
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x04, GSP_STATQ_BYTES as u32);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x08, MSG_PAGE_BYTES as u32);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x0c, 63);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x14, MSGQ_FLAGS_SWAP_RX);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x18, 0x20);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x1c, 0x1000);
        assert!(q.try_link_statq(&shared).unwrap());

        let mut evt_frame = [0u8; MSG_PAGE_BYTES];
        let mut rpc = RpcHeader::request(event::GSP_INIT_DONE, 0, 0, 0);
        rpc.rpc_result = 0;
        rpc.rpc_result_private = 0;
        let (flen, elems) = pack_message(&mut evt_frame, 0, &rpc, &[]).unwrap();
        assert_eq!(elems, 1);
        shared[GSP_STATQ_OFFSET + MSGQ_ENTRY_OFF..GSP_STATQ_OFFSET + MSGQ_ENTRY_OFF + flen]
            .copy_from_slice(&evt_frame[..flen]);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x10, 1); // statq.writePtr = 1

        let (rseq, rrpc, rlen) = q
            .recv_one_580(&mut shared, &mut scratch, || {}, || {})
            .unwrap()
            .unwrap();
        assert_eq!(rseq, 0);
        assert_eq!(rrpc.function, event::GSP_INIT_DONE);
        assert_eq!(rrpc.length, RPC_HEADER_BYTES as u32);
        assert_eq!(rlen, 0);
        // SWAP_RX=1 -> CPU wrote statq.readPtr into `cmdq + 0x20`!
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + MSGQ_RX_HDR_OFF), 1);
    }

    #[test]
    fn rmargs_and_libos_init_args_match_580_layout() {
        let mut rmargs = [0u8; MSG_PAGE_BYTES];
        write_gsp_rm_init_args(&mut rmargs, 0x1_2345_0000, 129, 0x1000, 0x41000).unwrap();
        assert_eq!(
            u64::from_le_bytes(rmargs[0x00..0x08].try_into().unwrap()),
            0x1_2345_0000
        );
        assert_eq!(rd_u32_le(&rmargs, 0x08), 129);
        assert_eq!(
            u64::from_le_bytes(rmargs[0x10..0x18].try_into().unwrap()),
            0x1000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x18..0x20].try_into().unwrap()),
            0x41000
        );

        let mut libos = [0u8; MSG_PAGE_BYTES];
        write_libos_init_args(
            &mut libos,
            0x2_0000_0000,
            0x2_0001_0000,
            0x2_0002_0000,
            0x1_0000,
            0x2_0003_0000,
            0x1000,
        )
        .unwrap();
        // Entry 0: LOGINIT (kind=1, loc=1)
        assert_eq!(libos[0x18], 1);
        assert_eq!(libos[0x19], 1);
        // Entry 3: RMARGS (pa = 0x2_0003_0000)
        assert_eq!(
            u64::from_le_bytes(libos[3 * 32 + 0x08..3 * 32 + 0x10].try_into().unwrap()),
            0x2_0003_0000
        );
        // Cold-boot byte at RMARGS + 0x30 must be 1 (`kgspPopulateGspRmInitArgs_IMPL` `0x2199b7`).
        assert_eq!(rmargs[0x30], 1);

        // Verify `_setupLogBufferBaremetal` page-0 physical address table at +0x08..+0x88.
        let mut log_page0 = [0xa5u8; MSG_PAGE_BYTES];
        init_libos_log_page_table(&mut log_page0, 0x2_0000_0000, LIBOS_LOG_BUFFER_BYTES).unwrap();
        assert_eq!(u64::from_le_bytes(log_page0[0..8].try_into().unwrap()), 0);
        for i in 0..16usize {
            let off = 8 + i * 8;
            let pa = u64::from_le_bytes(log_page0[off..off + 8].try_into().unwrap());
            assert_eq!(pa, 0x2_0000_0000 + (i as u64) * 0x1000);
        }
        assert_eq!(
            u64::from_le_bytes(log_page0[8 + 16 * 8..8 + 17 * 8].try_into().unwrap()),
            0
        );

        // Verify 580.178.04 LIBOS3 (GA10x) 8-entry table + zero terminator.
        let mut libos3 = [0u8; MSG_PAGE_BYTES];
        write_libos_init_args_v3(
            &mut libos3,
            0x1_0000,
            0x2_0000,
            0x3_0000,
            0x4_0000,
            0x5_0000,
            0x6_0000,
            0x7_0000,
            0x8_0000,
        )
        .unwrap();
        // Entry 5 is LOGINIT (size = 0x1000)
        assert_eq!(
            u64::from_le_bytes(libos3[5 * 32 + 0x10..5 * 32 + 0x18].try_into().unwrap()),
            0x1000
        );
        // Entry 7 is RMARGS (pa = 0x8_0000, kind=1, loc=1)
        assert_eq!(
            u64::from_le_bytes(libos3[7 * 32 + 0x08..7 * 32 + 0x10].try_into().unwrap()),
            0x8_0000
        );
        assert_eq!(libos3[7 * 32 + 0x18], 1);
        assert_eq!(libos3[7 * 32 + 0x19], 1);
        // Entry 8 is zero terminator
        assert_eq!(
            u64::from_le_bytes(libos3[8 * 32..8 * 32 + 8].try_into().unwrap()),
            0
        );
        // Entry 4: zero terminator
        assert_eq!(
            u64::from_le_bytes(libos[4 * 32..4 * 32 + 8].try_into().unwrap()),
            0
        );
    }

    #[test]
    fn gsp_static_info_parses_uuid_and_name_at_580_offsets() {
        let mut buf = vec![0u8; GSP_STATIC_INFO_BYTES];
        let expected_uuid: [u8; 16] = [
            0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0x00,
            0xfe, 0xed,
        ];
        buf[0x24..0x34].copy_from_slice(&expected_uuid);
        let name = b"NVIDIA GeForce RTX 3080 Ti\0";
        buf[0x56c..0x56c + name.len()].copy_from_slice(name);
        let short = b"RTX 3080 Ti\0";
        buf[0x5ac..0x5ac + short.len()].copy_from_slice(short);

        let info = GspStaticInfo::parse(&buf).expect("valid 0x700 buffer");
        assert_eq!(info.gpu_uuid, expected_uuid);
        assert_eq!(&info.gpu_name[..name.len()], name);
        assert_eq!(&info.gpu_short_name[..short.len()], short);
        assert!(GspStaticInfo::parse(&buf[..GSP_STATIC_INFO_BYTES - 1]).is_none());
    }

    #[test]
    fn classify_gsp_escape_and_prepare_params_preserve_cpu_rm_vs_gsp_split() {
        // NV0000_CTRL_CMD_GPU_GET_PROBED_IDS (0x0000_0201) -> stays LocalOnly
        let mut ctrl = [0u8; 0x20];
        wr_u32_le(&mut ctrl, 0, 0xc1d0_0001);
        wr_u32_le(&mut ctrl, 4, 0xc1d0_0001);
        wr_u32_le(&mut ctrl, 8, 0x0000_0201);
        assert_eq!(classify_gsp_escape(0x2a, &ctrl), GspEscapeRoute::LocalOnly);
        assert_eq!(gsp_prepare_params_range(0x2a, &ctrl, 0x2_0000), Ok(None));

        // NV2080_CTRL_CMD_PERF_VPSTATES_GET_INFO (0x2080_a0a4, 67396 bytes) -> ForwardGsp
        wr_u32_le(&mut ctrl, 8, 0x2080_a0a4);
        wr_u64_le(&mut ctrl, 16, 0x7f00_1000);
        wr_u32_le(&mut ctrl, 24, 67_396);
        assert_eq!(classify_gsp_escape(0x2a, &ctrl), GspEscapeRoute::ForwardGsp);
        assert_eq!(
            gsp_prepare_params_range(0x2a, &ctrl, 0x2_0000),
            Ok(Some((0x7f00_1000, 67_396)))
        );

        // Invalid: non-zero paramsSize with null pointer -> INVALID_ARGUMENT
        wr_u64_le(&mut ctrl, 16, 0);
        assert_eq!(
            gsp_prepare_params_range(0x2a, &ctrl, 0x2_0000),
            Err(NvStatus::INVALID_ARGUMENT)
        );

        // NV_ESC_RM_ALLOC NV01_ROOT_CLIENT (0x0041) -> LocalOnly
        let mut alloc64 = [0u8; 0x30];
        wr_u32_le(&mut alloc64, 0, 0xc1d0_0001);
        wr_u32_le(&mut alloc64, 12, 0x0041);
        assert_eq!(
            classify_gsp_escape(0x2b, &alloc64),
            GspEscapeRoute::LocalOnly
        );

        // NV_ESC_RM_ALLOC AMPERE_COMPUTE_B (0xc7c0) with NVOS64 paramsSize @ +0x20 -> ForwardGsp
        wr_u32_le(&mut alloc64, 12, 0xc7c0);
        wr_u64_le(&mut alloc64, 16, 0x7f00_2000);
        wr_u32_le(&mut alloc64, 32, 0x40);
        assert_eq!(
            classify_gsp_escape(0x2b, &alloc64),
            GspEscapeRoute::ForwardGsp
        );
        assert_eq!(
            gsp_prepare_params_range(0x2b, &alloc64, 0x2_0000),
            Ok(Some((0x7f00_2000, 0x40)))
        );

        // NV_ESC_RM_FREE root (object == client) -> FreeRootBoth; child object -> ForwardGsp
        let mut free_req = [0u8; 0x10];
        wr_u32_le(&mut free_req, 0, 0xc1d0_0001);
        wr_u32_le(&mut free_req, 8, 0xc1d0_0001);
        assert_eq!(
            classify_gsp_escape(0x29, &free_req),
            GspEscapeRoute::FreeRootBoth
        );
        wr_u32_le(&mut free_req, 8, 0xdead_0080);
        assert_eq!(
            classify_gsp_escape(0x29, &free_req),
            GspEscapeRoute::ForwardGsp
        );
    }

    #[test]
    fn synthetic_ga102_boot_and_static_info_rpc_sequence() {
        use crate::gpu::gsp_rpc::{
            pack_unlock_registry, GspUnlockRegistryConfig, UnloadingGuestDriverPayload,
            UNLOADING_GUEST_DRIVER_V1_BYTES,
        };
        let mut shared = vec![0u8; GSP_SHARED_QUEUE_BYTES];
        let mut scratch = vec![0u8; 2 * MSG_PAGE_BYTES];
        let mut q = SysmemGspQueue::new();
        q.init_cmdq(&mut shared).unwrap();

        // 1. Pre-queue GSP_SET_SYSTEM_INFO (0x3a8) and SET_REGISTRY before boot (no doorbell).
        let sys_info = GspSystemInfoParams {
            gpu_phys_addr: 0xf600_0000,
            gpu_phys_fb_addr: 0x0000_0060_0000_0000,
            gpu_phys_inst_addr: 0x0000_0064_0000_0000,
            domain: 0,
            bus: 1,
            device: 0,
            function: 0,
            vendor_id: 0x10de,
            device_id: 0x2208,
            subvendor_id: 0x1462,
            subdevice_id: 0x389b,
            revision_id: 0xa1,
            is_primary: true,
            max_user_va: 0x0000_7fff_ffff_f000,
            host_page_size: 4096,
            notify_op_shared_surface_phys_addr: 0x0000_0001_2345_0000,
        };
        let mut payload = vec![0u8; GSP_STATIC_INFO_BYTES];
        let n_sys = sys_info.encode(&mut payload).unwrap();
        assert_eq!(n_sys, GSP_SET_SYSTEM_INFO_BYTES);
        assert_eq!(
            q.send_one_580(
                &mut shared,
                &mut scratch,
                func::GSP_SET_SYSTEM_INFO,
                &payload[..n_sys],
                0,
                || Ok(()),
                || {},
            )
            .unwrap(),
            0
        );
        let n_reg = pack_unlock_registry(
            GspUnlockRegistryConfig {
                enable_resizable_bar: true,
                enable_dyn_bar1_p2p: false,
                unpriv_profiling: false,
                disable_ecc: false,
            },
            &mut payload,
        )
        .unwrap();
        assert_eq!(
            q.send_one_580(
                &mut shared,
                &mut scratch,
                func::SET_REGISTRY,
                &payload[..n_reg],
                0,
                || Ok(()),
                || {},
            )
            .unwrap(),
            1
        );
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x10), 2);

        // 2. Simulate GSP booting, consuming cmdq[0..2], linking statq, and posting GSP_INIT_DONE.
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x04, GSP_STATQ_BYTES as u32);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x08, MSG_PAGE_BYTES as u32);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x0c, 63);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x14, MSGQ_FLAGS_SWAP_RX);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x18, 0x20);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x1c, 0x1000);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x20, 2); // cmdq.readPtr = 2
        assert!(q.try_link_statq(&shared).unwrap());

        let mut io = DummyIo {
            doorbells: 0,
            last_reg: 0,
            last_val: 0,
        };
        // Execute sequencer core ops (CORE_WAIT_FOR_HALT sees halted bit, CORE_RESUME kicks SEC2 reloader).
        execute_gsp_sequencer_core_op(&mut io, opcode::CORE_WAIT_FOR_HALT, 0, 0, |_| {}).unwrap();
        execute_gsp_sequencer_core_op(
            &mut io,
            opcode::CORE_RESUME,
            0x0000_0001_0020_0000,
            0x1234_5678,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            io.last_reg,
            FalconRegs::GA102_GSP.reg_base + flcn_off::FALCON_OS
        );
        assert_eq!(io.last_val, 0x1234_5678);

        // 3. Send 0x700-byte zeroed GET_GSP_STATIC_INFO (0x41) and receive 0x700-byte reply.
        payload.fill(0);
        let (seq_static, pkts) = q
            .send_fragmented_580(
                &mut shared,
                &mut scratch,
                func::GET_GSP_STATIC_INFO,
                &payload[..GSP_STATIC_INFO_BYTES],
                0,
                MSG_PAGE_BYTES - MSG_ELEM_HEADER_BYTES,
                || io.write32(NV_PGSP_QUEUE_HEAD_0, 0),
                || {},
            )
            .unwrap();
        assert_eq!(seq_static, 2);
        assert_eq!(pkts, 1);
        assert_eq!(io.doorbells, 1);

        // Simulate GSP reply with RTX 3080 Ti static info at statq slot 0.
        let mut reply_payload = vec![0u8; GSP_STATIC_INFO_BYTES];
        reply_payload[0x24..0x28].copy_from_slice(&0x3080_71a2u32.to_le_bytes());
        let mut reply_frame = vec![0u8; MSG_PAGE_BYTES];
        let mut rpc_rep = RpcHeader::request(
            func::GET_GSP_STATIC_INFO,
            GSP_STATIC_INFO_BYTES as u32,
            seq_static,
            0,
        );
        rpc_rep.rpc_result = 0;
        let (flen, elems) = pack_message(&mut reply_frame, 0, &rpc_rep, &reply_payload).unwrap();
        assert_eq!(elems, 1);
        shared[GSP_STATQ_OFFSET + MSGQ_ENTRY_OFF..GSP_STATQ_OFFSET + MSGQ_ENTRY_OFF + flen]
            .copy_from_slice(&reply_frame[..flen]);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + 0x10, 1);

        let (_rseq, rrpc, rlen) = q
            .recv_one_580(&mut shared, &mut scratch, || {}, || {})
            .unwrap()
            .unwrap();
        assert_eq!(rrpc.function, func::GET_GSP_STATIC_INFO);
        assert_eq!(rlen, GSP_STATIC_INFO_BYTES);
        let info =
            GspStaticInfo::parse(&scratch[MSG_580_PAYLOAD_OFFSET..MSG_580_PAYLOAD_OFFSET + rlen])
                .unwrap();
        assert_eq!(rd_u32_le(&info.gpu_uuid, 0), 0x3080_71a2);

        // 4. Send UNLOADING_GUEST_DRIVER (0x2f, 8 bytes) on teardown.
        let mut unload_buf = [0u8; UNLOADING_GUEST_DRIVER_V1_BYTES];
        let un = UnloadingGuestDriverPayload {
            in_pm_transition: false,
            gc6_entering: false,
            new_level: 0,
        }
        .encode_v1(&mut unload_buf)
        .unwrap();
        assert_eq!(un, 8);
        let seq_unload = q
            .send_one_580(
                &mut shared,
                &mut scratch,
                func::UNLOADING_GUEST_DRIVER,
                &unload_buf[..un],
                0,
                || io.write32(NV_PGSP_QUEUE_HEAD_0, 0),
                || {},
            )
            .unwrap();
        assert_eq!(seq_unload, 3);
        assert_eq!(io.doorbells, 2);
    }

    #[test]
    fn send_fragmented_580_rejects_without_partial_publish_when_cmdq_full() {
        let mut shared = vec![0u8; GSP_SHARED_QUEUE_BYTES];
        let mut scratch = vec![0u8; 4 * MSG_PAGE_BYTES];
        let mut q = SysmemGspQueue::new();
        q.init_cmdq(&mut shared).unwrap();
        // Pretend cmdq has only 2 free slots remaining (writePtr = 60, readPtr = 0 -> 2 free of 62).
        q.tx_write_ptr = 60;
        wr_u32_le(&mut shared, GSP_CMDQ_OFFSET + 0x10, 60);
        wr_u32_le(&mut shared, GSP_STATQ_OFFSET + MSGQ_RX_HDR_OFF, 0);

        let payload = vec![0xa5u8; 3 * MSG_PAGE_BYTES];
        let mut doorbells = 0u32;
        let err = q
            .send_fragmented_580(
                &mut shared,
                &mut scratch,
                0x4c,
                &payload,
                0,
                MSG_PAGE_BYTES - MSG_ELEM_HEADER_BYTES,
                || {
                    doorbells += 1;
                    Ok(())
                },
                || {},
            )
            .unwrap_err();
        assert_eq!(err, NvStatus(0x1a));
        assert_eq!(doorbells, 0);
        assert_eq!(q.tx_write_ptr, 60);
        assert_eq!(q.tx_seq, 0);
        assert_eq!(rd_u32_le(&shared, GSP_CMDQ_OFFSET + 0x10), 60);
    }
}
