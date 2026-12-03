//! Exact 580.178.04 GSP-RM CUDA memory, BAR1 mapping, DMA mapping, page-directory,
//! TLB invalidation, and GA100 class-admission codecs (`#![no_std]`, zero unsafe).
//!
//! All RPC function numbers, struct sizes, and byte offsets in this module were
//! GCC-verified directly against the NVIDIA 580.178.04 MIT reference headers:
//! - `src/nvidia/inc/kernel/vgpu/rpc_global_enums.h`
//! - `src/nvidia/inc/kernel/vgpu/sdk-structures.h`
//! - `src/nvidia/generated/g_rpc-structures.h`
//! - `src/nvidia/generated/g_sdk-structures.h`
//! - `src/common/sdk/nvidia/inc/nvos.h`
//! - `src/common/sdk/nvidia/inc/ctrl/ctrl0080/ctrl0080dma.h`
//! - `src/common/sdk/nvidia/inc/ctrl/ctrla06f/ctrla06fgpfifo.h`
//! - `src/nvidia/interface/deprecated/rmapi_deprecated_utils.c`
//! - `src/common/inc/swref/published/ampere/ga100/dev_mmu.h`

#![forbid(unsafe_code)]

use crate::gpu::gsp_rpc::{RPC_HEADER_BYTES, RPC_MAX_LENGTH};
use crate::gpu::gsp_sequencer::SequencerHost;
use crate::rmapi::gsp_route::ChannelAllocLayout;
use nv_rs_abi::NvStatus;

/// Exact 580.178.04 `NV_VGPU_MSG_FUNCTION_*` RPC opcodes (`rpc_global_enums.h`).
pub mod func_580 {
    pub const ALLOC_ROOT: u32 = 2;
    pub const ALLOC_MEMORY: u32 = 4;
    pub const MAP_MEMORY: u32 = 7;
    pub const FREE: u32 = 10;
    pub const ALLOC_VIDMEM: u32 = 12;
    pub const UNMAP_MEMORY: u32 = 13;
    pub const MAP_MEMORY_DMA: u32 = 14;
    pub const UNMAP_MEMORY_DMA: u32 = 15;
    pub const DUP_OBJECT: u32 = 21;
    pub const DMA_FILL_PTE_MEM: u32 = 27;
    pub const ALLOC_SHARE_DEVICE: u32 = 32;
    pub const SET_PAGE_DIRECTORY: u32 = 54;
    pub const GET_GSP_STATIC_INFO: u32 = 65;
    pub const UPDATE_BAR_PDE: u32 = 70;
    pub const CONTINUATION_RECORD: u32 = 71;
    pub const GSP_RM_CONTROL: u32 = 76;
    pub const UNSET_PAGE_DIRECTORY: u32 = 79;
    pub const GSP_RM_ALLOC: u32 = 103;
    pub const INVALIDATE_TLB: u32 = 200;
}

/// Exact 580.178.04 RM control commands used by CUDA memory, UVM, and GA100 channels.
pub mod ctrl_cmd {
    /// `NV0080_CTRL_CMD_DMA_SET_PAGE_DIRECTORY` (`ctrl0080dma.h:828`, 32 bytes).
    pub const DMA_SET_PAGE_DIRECTORY: u32 = 0x0080_1813;
    /// `NV0080_CTRL_CMD_DMA_UNSET_PAGE_DIRECTORY` (`ctrl0080dma.h:878`, 8 bytes).
    pub const DMA_UNSET_PAGE_DIRECTORY: u32 = 0x0080_1814;
    /// `NVA06C_CTRL_CMD_GPFIFO_SCHEDULE` (3 bytes).
    pub const GPFIFO_SCHEDULE: u32 = 0xa06c_0101;
    /// `NVA06C_CTRL_CMD_SET_TIMESLICE` (8 bytes).
    pub const GPFIFO_SET_TIMESLICE: u32 = 0xa06c_0103;
    /// `NVA06C_CTRL_CMD_PREEMPT` (8 bytes).
    pub const GPFIFO_PREEMPT: u32 = 0xa06c_0105;
    /// `NVA06F_CTRL_CMD_STOP_CHANNEL` (`ctrla06fgpfifo.h:237`, 1 byte `NvBool`).
    pub const STOP_CHANNEL: u32 = 0xa06f_0112;
    /// `NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN` (4 bytes).
    pub const GPFIFO_GET_WORK_SUBMIT_TOKEN: u32 = 0xc36f_0108;
    /// `NVC36F_CTRL_CMD_INTERNAL_GPFIFO_GET_WORK_SUBMIT_TOKEN` (4 bytes, Kernel->GSP-RM, no notifier write).
    pub const GPFIFO_INTERNAL_GET_WORK_SUBMIT_TOKEN: u32 = 0xc36f_0301;
    /// `NV2080_CTRL_CMD_FIFO_GET_DEVICE_INFO_TABLE` (3212 bytes: `baseIndex@0`, `numEntries@4`, `bMore@8`, `entries[32]@12`).
    pub const FIFO_GET_DEVICE_INFO_TABLE: u32 = 0x2080_1112;
    /// `NVC36F_CTRL_CMD_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX` (4 bytes).
    pub const GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX: u32 = 0xc36f_010a;
    /// `NV2080_CTRL_CMD_CE_GET_FAULT_METHOD_BUFFER_SIZE` (4 bytes: `u32 size`).
    pub const CE_GET_FAULT_METHOD_BUFFER_SIZE: u32 = 0x2080_2a08;
    /// `NVA06C_CTRL_CMD_INTERNAL_PROMOTE_FAULT_METHOD_BUFFERS` (88 bytes = `0x58`).
    pub const TSG_PROMOTE_FAULT_METHOD_BUFFERS: u32 = 0xa06c_010a;
    /// `NV2080_CTRL_CMD_GR_GET_CTX_BUFFER_INFO` (5136 bytes = `0x1410`).
    pub const GR_GET_CTX_BUFFER_INFO: u32 = 0x2080_1219;
    /// `NV2080_CTRL_CMD_KGR_GET_CTX_BUFFER_PTES` (1056 bytes = `0x420`).
    pub const KGR_GET_CTX_BUFFER_PTES: u32 = 0x2080_0a28;
    /// `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` (560 bytes = `0x230`).
    pub const GPU_PROMOTE_CTX: u32 = 0x2080_012b;
    /// `NV2080_CTRL_CMD_GPU_EVICT_CTX` (20 bytes = `0x14`).
    pub const GPU_EVICT_CTX: u32 = 0x2080_012c;
}

/// Exact 580.178.04 channel memory descriptor, TSG fault method buffer, and GR ctx constants.
pub const TSG_PROMOTE_FAULT_BUF_BYTES: usize = 0x58;
pub const GR_CTX_BUFFER_INFO_BYTES: usize = 0x1410;
pub const FIFO_DEVICE_INFO_TABLE_BYTES: usize = 3212;
pub const KGR_GET_CTX_BUFFER_PTES_BYTES: usize = 0x420;
pub const GPU_PROMOTE_CTX_BYTES: usize = 0x230;
pub const GPU_EVICT_CTX_BYTES: usize = 0x14;
pub const NV_RAMIN_ALLOC_SIZE: u64 = 0x1000;
pub const NV_RAMIN_RAMFC_SIZE: u64 = 0x0200;
pub const NV_RAMUSERD_SIZE: u64 = 0x0200;
pub const ADDR_SYSMEM: u32 = 1;
pub const ADDR_FBMEM: u32 = 2;
pub const CACHE_CACHED: u32 = 0;
pub const CACHE_UNCACHED: u32 = 1;
pub const CACHE_WRITECOMBINED: u32 = 2;
pub const ERROR_NOTIFIER_TYPE_NONE: u32 = 1;
pub const ERROR_NOTIFIER_TYPE_MEMORY: u32 = 3;

/// `NV_CHANNEL_ALLOC_PARAMS.cid` (`alloc_channel.h`): output only; stock
/// `_kchannelSendChannelAllocRpc` never copies it into the RPC (`kernel_channel.c:2704-2712`).
pub const CHANNEL_ALLOC_CID_OFF: usize = 0x84;
/// First kernel-owned byte of `NV_CHANNEL_ALLOC_PARAMS`: `instanceMem@0x90`, `userdMem@0xa8`,
/// `ramfcMem@0xc0`, `mthdbufMem@0xd8`, `hPhysChannelGroup@0xf0`, `internalFlags@0xf4`,
/// `errorNotifierMem@0xf8`, `eccErrorNotifierMem@0x110`, `ProcessID@0x128`,
/// `SubProcessID@0x12c`, `encryptIv@0x130`, `decryptIv@0x13c`, `hmacNonce@0x148`,
/// `tpcConfigID@0x168`. Stock clears all of them for RM API callers (`kernel_channel.c:223-233`)
/// and builds the RPC from a zeroed struct plus kernel memdescs (`kernel_channel.c:2704-2860`).
pub const CHANNEL_ALLOC_KERNEL_OWNED_START: usize = 0x90;

/// Copies the caller-owned head (`0x00..0x90`) of a user `NV_CHANNEL_ALLOC_PARAMS` into `dst`
/// and zeroes `cid` and the whole kernel-owned tail (`0x90..0x170`), so no user-supplied
/// physical address, aperture, internal flag, process id or physical channel group can reach
/// GSP-RM. Returns `false` (and leaves `dst` untouched) when either buffer is short.
pub fn scrub_channel_alloc_params(dst: &mut [u8], src: &[u8]) -> bool {
    if dst.len() < NV_CHANNEL_ALLOC_PARAMS_BYTES || src.len() < NV_CHANNEL_ALLOC_PARAMS_BYTES {
        return false;
    }
    let mut k = 0usize;
    while k < NV_CHANNEL_ALLOC_PARAMS_BYTES {
        let keep = k < CHANNEL_ALLOC_KERNEL_OWNED_START
            && !(CHANNEL_ALLOC_CID_OFF..CHANNEL_ALLOC_CID_OFF + 4).contains(&k);
        dst[k] = core::hint::black_box(if keep { src[k] } else { 0u8 });
        k += 1;
    }
    true
}

/// 615.71.09 counterpart to [`scrub_channel_alloc_params`]: copies only the caller-owned head
/// fields forwarded by stock 615 `_kchannelSendChannelAllocRpc` (`kernel_channel.c:2623-2647`),
/// zeroing `hObjectBuffer` (`0x04..0x08`), `hHandleVASpace` (`0x20..0x24`, never forwarded to
/// GSP by stock 615), alignment padding (`0x44..0x48`), `cid` (`0x8c..0x90`), and the entire
/// kernel-owned tail (`0x98..0x178`).
pub fn scrub_channel_alloc_params_615(dst: &mut [u8], src: &[u8]) -> bool {
    if dst.len() < NV_CHANNEL_ALLOC_PARAMS_615_BYTES
        || src.len() < NV_CHANNEL_ALLOC_PARAMS_615_BYTES
    {
        return false;
    }
    let mut k = 0usize;
    while k < NV_CHANNEL_ALLOC_PARAMS_615_BYTES {
        let keep = k < CHANNEL_ALLOC_615_KERNEL_OWNED_START
            && !(0x04..0x08).contains(&k) // hObjectBuffer = 0 in stock
            && !(CHANNEL_ALLOC_615_HANDLE_VASPACE_OFF..CHANNEL_ALLOC_615_HANDLE_VASPACE_OFF + 4)
                .contains(&k) // hHandleVASpace = 0 in stock 615 RPC
            && !(0x44..0x48).contains(&k) // pad between hUserdMemory[8] and userdOffset[8]
            && !(CHANNEL_ALLOC_615_CID_OFF..CHANNEL_ALLOC_615_CID_OFF + 4).contains(&k);
        dst[k] = core::hint::black_box(if keep { src[k] } else { 0u8 });
        k += 1;
    }
    true
}

/// ABI-parameterized `NV_CHANNEL_ALLOC_PARAMS` scrub helper (`R580` = 368 B, `R615` = 376 B).
pub fn scrub_channel_alloc_params_for_abi(
    abi: crate::gpu::gsp_rpc::GspAbiVersion,
    dst: &mut [u8],
    src: &[u8],
) -> bool {
    match abi {
        crate::gpu::gsp_rpc::GspAbiVersion::R615 => scrub_channel_alloc_params_615(dst, src),
        _ => scrub_channel_alloc_params(dst, src),
    }
}

/// Writes a 24-byte `NV_MEMORY_DESC_PARAMS` (`base@0`, `size@8`, `addressSpace@16`, `cacheAttrib@20`)
/// into `dst` at `off`.
#[inline]
pub fn write_mem_desc(
    dst: &mut [u8],
    off: usize,
    base: u64,
    size: u64,
    addr_space: u32,
    cache: u32,
) {
    wr_u64(dst, off + 0x00, base);
    wr_u64(dst, off + 0x08, size);
    wr_u32(dst, off + 0x10, addr_space);
    wr_u32(dst, off + 0x14, cache);
}

/// `NV_CHANNEL_ALLOC_PARAMS.hObjectError` (`alloc_channel.h:296-342`): `0x00` under both
/// 580.178.04 and 615.71.09. The other notifier fields moved in 615.71.09 (`hObjectEccError`
/// 0x8c -> 0x94, `internalFlags` 0xf4 -> 0xfc, `errorNotifierMem` 0xf8 -> 0x100,
/// `eccErrorNotifierMem` 0x110 -> 0x118), so the helpers below take those offsets from the
/// block's [`ChannelAllocLayout`] (`ChannelAllocLayout::for_abi`), never from constants.
pub const CHANNEL_ALLOC_H_OBJECT_ERROR_OFF: usize = 0x00;
/// Shifts of `NV_KERNELCHANNEL_ALLOC_INTERNALFLAGS_ERROR_NOTIFIER_TYPE` (3:2) and
/// `_ECC_ERROR_NOTIFIER_TYPE` (5:4) in `internalFlags`, the same in 580.178.04
/// (`g_kernel_channel_nvoc.h:185-194`) and 615.71.09 (`g_kernel_channel_nvoc.h:177-186`).
pub const INTERNALFLAGS_ERROR_NOTIFIER_TYPE_SHIFT: u32 = 2;
pub const INTERNALFLAGS_ECC_ERROR_NOTIFIER_TYPE_SHIFT: u32 = 4;
/// `NV_KERNELCHANNEL_ALLOC_INTERNALFLAGS_PRIVILEGE` (1:0) values
/// (`g_kernel_channel_nvoc.h:181-184` in 580.178.04, `:173-176` in 615.71.09).
pub const INTERNALFLAGS_PRIVILEGE_USER: u32 = 0;
pub const INTERNALFLAGS_PRIVILEGE_ADMIN: u32 = 1;
pub const INTERNALFLAGS_PRIVILEGE_KERNEL: u32 = 2;

/// `internalFlags` with `privilege` (1:0), the error notifier type (3:2) and the ECC error
/// notifier type (5:4), both `ERROR_NOTIFIER_TYPE_*`, and every other bit clear.
pub const fn channel_internal_flags(privilege: u32, err_type: u32, ecc_type: u32) -> u32 {
    (privilege & 0x3)
        | ((err_type & 0x3) << INTERNALFLAGS_ERROR_NOTIFIER_TYPE_SHIFT)
        | ((ecc_type & 0x3) << INTERNALFLAGS_ECC_ERROR_NOTIFIER_TYPE_SHIFT)
}

/// One of the two notifier slots of `NV_CHANNEL_ALLOC_PARAMS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelNotifier {
    /// `hObjectError`, `errorNotifierMem`, `internalFlags` 3:2.
    Error,
    /// `hObjectEccError`, `eccErrorNotifierMem`, `internalFlags` 5:4.
    EccError,
}

impl ChannelNotifier {
    /// `(handle offset, memdesc offset)` of this slot in a channel alloc block of `layout`.
    pub const fn offsets(self, layout: &ChannelAllocLayout) -> (usize, usize) {
        match self {
            Self::Error => (CHANNEL_ALLOC_H_OBJECT_ERROR_OFF, layout.error_notifier_mem),
            Self::EccError => (layout.h_object_ecc_error, layout.ecc_error_notifier_mem),
        }
    }

    /// Shift of this slot's `ErrorNotifierType` in `internalFlags`.
    pub const fn type_shift(self) -> u32 {
        match self {
            Self::Error => INTERNALFLAGS_ERROR_NOTIFIER_TYPE_SHIFT,
            Self::EccError => INTERNALFLAGS_ECC_ERROR_NOTIFIER_TYPE_SHIFT,
        }
    }
}

/// The `ErrorNotifierType` that `internal_flags` (`NV_CHANNEL_ALLOC_PARAMS.internalFlags`)
/// carries for `slot`.
pub const fn internal_flags_notifier_type(internal_flags: u32, slot: ChannelNotifier) -> u32 {
    (internal_flags >> slot.type_shift()) & 0x3
}

/// The `ErrorNotifierType` that `internalFlags` of a channel alloc block of `layout` carries
/// for `slot`. Read it before the block goes to GSP-RM: `kchannelConstruct` zeroes
/// `internalFlags` and both notifier memdescs in the params it hands back
/// (`kernel_channel.c:1086-1092`).
pub fn channel_alloc_notifier_type(
    buf: &[u8],
    layout: &ChannelAllocLayout,
    slot: ChannelNotifier,
) -> u32 {
    internal_flags_notifier_type(rd_u32(buf, layout.internal_flags), slot)
}

/// Withdraws one notifier from GSP-RM's copy of `NV_CHANNEL_ALLOC_PARAMS` (a block of
/// `layout`): handle 0, a zeroed memdesc and `ERROR_NOTIFIER_TYPE_NONE` in `internalFlags`,
/// which is what stock sends for a channel without that notifier (`kernel_channel.c:525-528`,
/// `551-554`, `619-626`). Every other field, the other slot included, is left as it is.
pub fn clear_channel_alloc_notifier(
    buf: &mut [u8],
    layout: &ChannelAllocLayout,
    slot: ChannelNotifier,
) {
    let (h_off, desc_off) = slot.offsets(layout);
    let shift = slot.type_shift();
    wr_u32(buf, h_off, 0);
    write_mem_desc(buf, desc_off, 0, 0, 0, 0);
    let flags = rd_u32(buf, layout.internal_flags) & !(0x3 << shift);
    wr_u32(
        buf,
        layout.internal_flags,
        flags | (ERROR_NOTIFIER_TYPE_NONE << shift),
    );
}

/// Error or ECC notifier descriptor to forward to GSP-RM, from a resolved
/// `(phys, remaining_bytes, addressSpace, cacheAttrib)`. Stock forwards the notifier memdesc
/// for any aperture (`kernel_channel.c:579-617`). FBMEM is forwarded as resolved; SYSMEM is
/// clamped to the 4 KiB page that holds it, because the pages behind a sysmem object are not
/// physically contiguous. `None` when there is no notifier, the aperture is neither, or less
/// than one `NvNotification` (16 bytes) fits.
pub fn notifier_mem_desc(resolved: Option<(u64, u64, u32, u32)>) -> Option<(u64, u64, u32, u32)> {
    let (phys, size, aspace, cache) = resolved?;
    let size = if aspace == ADDR_SYSMEM {
        size.min(0x1000 - (phys & 0xfff))
    } else if aspace == ADDR_FBMEM {
        size
    } else {
        return None;
    };
    if size < NV_NOTIFICATION_BYTES {
        return None;
    }
    Some((phys, size, aspace, cache))
}

/// Writes one notifier slot of GSP-RM's copy of `NV_CHANNEL_ALLOC_PARAMS` (a block of
/// `layout`): forwarded as `(handle, (base, size, addressSpace, cacheAttrib))` with
/// `ERROR_NOTIFIER_TYPE_MEMORY` in `internalFlags`, as stock sends a channel's notifier
/// (`kernel_channel.c:579-617`), or withdrawn with `None` ([`clear_channel_alloc_notifier`]).
/// Every other field, the other slot included, is left as it is, so successive `GSP_RM_ALLOC`
/// attempts can switch a slot either way and back.
pub fn set_channel_alloc_notifier(
    buf: &mut [u8],
    layout: &ChannelAllocLayout,
    slot: ChannelNotifier,
    notifier: Option<(u32, (u64, u64, u32, u32))>,
) {
    let Some((handle, (base, size, aspace, cache))) = notifier else {
        clear_channel_alloc_notifier(buf, layout, slot);
        return;
    };
    let (h_off, desc_off) = slot.offsets(layout);
    let shift = slot.type_shift();
    wr_u32(buf, h_off, handle);
    write_mem_desc(buf, desc_off, base, size, aspace, cache);
    let flags = rd_u32(buf, layout.internal_flags) & !(0x3 << shift);
    wr_u32(
        buf,
        layout.internal_flags,
        flags | (ERROR_NOTIFIER_TYPE_MEMORY << shift),
    );
}

/// Aperture of a channel notifier as resolved for GSP-RM ([`notifier_mem_desc`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifierAperture {
    /// No notifier, or one that cannot be forwarded.
    Absent,
    /// `ADDR_FBMEM`: always forwarded.
    Fbmem,
    /// `ADDR_SYSMEM`: forwarded only together with a CPU-owned ChID, because GSP-RM's
    /// `0xc36f_0108` asserts FBMEM for such a channel (`kernel_channel.c:1914-1915`), whose work
    /// submit token must then come from CPU-RM.
    Sysmem,
}

impl NotifierAperture {
    /// The aperture of a [`notifier_mem_desc`] result.
    pub const fn of(desc: Option<(u64, u64, u32, u32)>) -> Self {
        match desc {
            Some((_, _, ADDR_FBMEM, _)) => Self::Fbmem,
            Some((_, _, ADDR_SYSMEM, _)) => Self::Sysmem,
            _ => Self::Absent,
        }
    }
}

/// The notifier slots GSP-RM's copy of `NV_CHANNEL_ALLOC_PARAMS` carries in one `GSP_RM_ALLOC`
/// attempt: `true` forwards the slot ([`set_channel_alloc_notifier`]), `false` withdraws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotifierSlots {
    pub err: bool,
    pub ecc: bool,
}

impl NotifierSlots {
    /// The slots of one attempt. FBMEM notifiers always ride along; a SYSMEM one only where
    /// `sysmem_err` / `sysmem_ecc` allow it (the attempt carries a CPU-owned ChID and the
    /// notifier is registered with GSP-RM); an absent one never.
    pub const fn plan(
        err: NotifierAperture,
        ecc: NotifierAperture,
        sysmem_err: bool,
        sysmem_ecc: bool,
    ) -> Self {
        Self {
            err: Self::slot(err, sysmem_err),
            ecc: Self::slot(ecc, sysmem_ecc),
        }
    }

    const fn slot(aperture: NotifierAperture, sysmem: bool) -> bool {
        match aperture {
            NotifierAperture::Absent => false,
            NotifierAperture::Fbmem => true,
            NotifierAperture::Sysmem => sysmem,
        }
    }

    /// GSP-RM holds a SYSMEM notifier of a channel allocated with these slots, so the channel's
    /// work submit token must never be asked of GSP-RM.
    pub const fn sysmem_on_gsp(self, err: NotifierAperture, ecc: NotifierAperture) -> bool {
        (self.err && matches!(err, NotifierAperture::Sysmem))
            || (self.ecc && matches!(ecc, NotifierAperture::Sysmem))
    }

    /// The slots of one `GSP_RM_ALLOC` attempt of a channel: `with_sysmem` when the attempt
    /// forwards the channel's SYSMEM notifiers (`sysmem_attempt`,
    /// [`ChannelAllocAttempt::sysmem_notifier`](crate::rmapi::cpu_rm_fast_ctrl::ChannelAllocAttempt::sysmem_notifier)),
    /// else `without_sysmem`. For the attempt that allocated the channel, `err` tells whether
    /// GSP-RM holds the channel's error notifier and so writes it when it RCs the channel
    /// (`kernel_rc_notification.c:85-90, 353-363`): an FBMEM one always, a SYSMEM one only when
    /// it was registered and sent with a CPU-owned ChID, an absent one never.
    pub const fn sent(sysmem_attempt: bool, with_sysmem: Self, without_sysmem: Self) -> Self {
        if sysmem_attempt {
            with_sysmem
        } else {
            without_sysmem
        }
    }

    /// An attempt with these slots gives GSP-RM a channel whose SYSMEM error notifier (`err`)
    /// GSP-RM does not hold, so only CPU-RM can write it when GSP-RM RCs the channel
    /// (`rc_notifier_cpu_write`). False for an FBMEM or absent error notifier.
    pub const fn leaves_sysmem_err_off_gsp(self, err: NotifierAperture) -> bool {
        matches!(err, NotifierAperture::Sysmem) && !self.err
    }
}

/// A channel's error and ECC notifiers as resolved for GSP-RM: handle plus
/// `(base, size, addressSpace, cacheAttrib)` ([`notifier_mem_desc`]), `None` when absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelNotifiers {
    pub h_err: u32,
    pub err: Option<(u64, u64, u32, u32)>,
    pub h_ecc: u32,
    pub ecc: Option<(u64, u64, u32, u32)>,
}

impl ChannelNotifiers {
    /// Writes the notifier slots of one `GSP_RM_ALLOC` attempt into GSP-RM's copy of a channel
    /// alloc block of `layout`: the slots `slots` selects are forwarded, the others withdrawn
    /// ([`set_channel_alloc_notifier`]).
    pub fn apply(&self, buf: &mut [u8], layout: &ChannelAllocLayout, slots: NotifierSlots) {
        let err = if slots.err { self.err.map(|d| (self.h_err, d)) } else { None };
        let ecc = if slots.ecc { self.ecc.map(|d| (self.h_ecc, d)) } else { None };
        set_channel_alloc_notifier(buf, layout, ChannelNotifier::Error, err);
        set_channel_alloc_notifier(buf, layout, ChannelNotifier::EccError, ecc);
    }
}

/// The notifier fields of a channel alloc block as sent to GSP-RM: `internalFlags` and the
/// `errorNotifierMem` base, size and addressSpace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SentChannelNotifiers {
    pub internal_flags: u32,
    pub err_base: u64,
    pub err_size: u64,
    pub err_aspace: u32,
}

impl SentChannelNotifiers {
    /// Reads them from a channel alloc block of `layout`.
    pub fn read(buf: &[u8], layout: &ChannelAllocLayout) -> Self {
        let desc = layout.error_notifier_mem;
        Self {
            internal_flags: rd_u32(buf, layout.internal_flags),
            err_base: rd_u64(buf, desc),
            err_size: rd_u64(buf, desc + 0x08),
            err_aspace: rd_u32(buf, desc + 0x10),
        }
    }
}

/// `sizeof(NvNotification)` (`nvgputypes.h:57-64`): `timeStamp.nanoseconds[2]@0`,
/// `info32@8`, `info16@12`, `status@14`.
pub const NV_NOTIFICATION_BYTES: u64 = 16;
/// `NV_CHANNELGPFIFO_NOTIFICATION_TYPE_ERROR` (`nvos.h:2858`): the error notifier entry.
pub const NV_CHANNELGPFIFO_NOTIFICATION_TYPE_ERROR: u32 = 0;
/// `notifierStatus` stock writes into an RC'd channel's error notifier
/// (`krcErrorSetNotifier`, `kernel_rc_notification.c:335`).
pub const RC_NOTIFIER_STATUS: u16 = 0xffff;
/// `RC_NOTIFIER_SCOPE_TSG` (`g_kernel_rc_nvoc.h:74-77`; `RC_NOTIFIER_SCOPE_CHANNEL` = 0).
pub const RC_NOTIFIER_SCOPE_TSG: u32 = 1;
/// `ROBUST_CHANNEL_FAST_PATH_ERROR` (`nverror.h:136`): an RC_TRIGGERED record that only asks
/// for an acknowledgement and notifies nothing (`_kgspRpcRCTriggered`, `kernel_gsp.c:606-611`).
pub const ROBUST_CHANNEL_FAST_PATH_ERROR: u32 = 141;

/// Encodes `NVA06C_CTRL_INTERNAL_PROMOTE_FAULT_METHOD_BUFFERS_PARAMS` (`0xa06c_010a`, 88 bytes)
/// for 2 runqueue fault method buffers with explicit per-entry `(addr_space, cache)` attributes.
#[inline(never)]
pub fn encode_tsg_promote_fault_bufs_with_attrs(
    phys: &[u64; 2],
    addr_space: &[u32; 2],
    cache: &[u32; 2],
    size: u64,
    out: &mut [u8; TSG_PROMOTE_FAULT_BUF_BYTES],
) {
    zero_bytes(out);
    let mut i = 0usize;
    while i < 2 {
        let base_off = i * 0x20;
        // NV2080_CTRL_INTERNAL_MEMDESC_INFO (32 B): base@0, size@8, alignment@16, addrSpace@24, cache@28.
        wr_u64(out, base_off + 0x00, phys[i]);
        wr_u64(out, base_off + 0x08, size);
        wr_u64(out, base_off + 0x10, 1); // alignment = 1
        wr_u32(out, base_off + 0x18, addr_space[i]);
        wr_u32(out, base_off + 0x1c, cache[i]);
        i += 1;
    }
    wr_u32(out, 0x50, 2); // numValidEntries = 2
}

/// Encodes `NVA06C_CTRL_INTERNAL_PROMOTE_FAULT_METHOD_BUFFERS_PARAMS` (`0xa06c_010a`, 88 bytes)
/// for up to 2 runqueue fault method buffers in coherent `ADDR_SYSMEM`.
#[inline(never)]
pub fn encode_tsg_promote_fault_bufs(
    phys: &[u64; 2],
    size: u64,
    out: &mut [u8; TSG_PROMOTE_FAULT_BUF_BYTES],
) {
    encode_tsg_promote_fault_bufs_with_attrs(
        phys,
        &[ADDR_SYSMEM, ADDR_SYSMEM],
        &[CACHE_CACHED, CACHE_CACHED],
        size,
        out,
    );
}

/// Exact 580.178.04 RM class IDs relevant to GA100 CUDA memory, channels, and UVM.
pub mod class_id {
    pub const DEVICE: u32 = 0x0080;
    pub const SUBDEVICE: u32 = 0x2080;
    pub const MEMORY_SYSTEM: u32 = 0x003e;
    pub const MEMORY_LOCAL_USER: u32 = 0x0040;
    pub const MEMORY_OS_DESCRIPTOR: u32 = 0x0071;
    pub const MEMORY_LIST_SYSTEM: u32 = 0x0081;
    pub const MEMORY_LIST_FBMEM: u32 = 0x0082;
    pub const MEMORY_LIST_OBJECT: u32 = 0x0083;
    pub const MEMORY_VIRTUAL: u32 = 0x50a0;
    pub const FERMI_CONTEXT_SHARE_A: u32 = 0x9067;
    pub const GF100_SUBDEVICE_MASTER: u32 = 0x90e6;
    pub const FERMI_VASPACE_A: u32 = 0x90f1;
    pub const KEPLER_CHANNEL_GROUP_A: u32 = 0xa06c;
    pub const VOLTA_USERMODE_A: u32 = 0xc361;
    pub const TURING_USERMODE_A: u32 = 0xc461;
    pub const AMPERE_USERMODE_A: u32 = 0xc561;
    pub const HOPPER_USERMODE_A: u32 = 0xc661;
    pub const AMPERE_CHANNEL_GPFIFO_A: u32 = 0xc56f;
    pub const AMPERE_DMA_COPY_A: u32 = 0xc6b5;
    pub const AMPERE_COMPUTE_A: u32 = 0xc6c0;
}

/// GA100 `NV_MMU_PTE_KIND_*` constants (`ampere/ga100/dev_mmu.h`).
pub mod ga100_pte_kind {
    pub const PITCH: u8 = 0x00;
    pub const GENERIC_MEMORY: u8 = 0x06;
    pub const INVALID: u8 = 0x07;
    pub const GENERIC_MEMORY_COMPRESSIBLE_DISABLE_PLC: u8 = 0x09;
    pub const SMSKED_MESSAGE: u8 = 0x0f;
}

/// `AMPERE_USERMODE_A` (`0xc561`) BAR0 physical doorbell window (`dev_vm.h`, `kern_gpu_tu102.c`).
pub const GA100_USERMODE_BAR0_OFFSET: u64 = 0x00bb_0000;
pub const GA100_USERMODE_BAR0_BYTES: u64 = 0x0001_0000;

/// Exact GCC-verified wire sizes (in bytes) of 580.178.04 RPC and SDK structs.
pub const ALLOC_MEMORY_V13_01_FIXED_BYTES: usize = 0x38;
pub const PTE_DESC_HEADER_BYTES: usize = 0x08;
pub const MAP_MEMORY_V09_0B_BYTES: usize = 0x38;
pub const UNMAP_MEMORY_V03_00_BYTES: usize = 0x20;
pub const MAP_MEMORY_DMA_V03_00_BYTES: usize = 0x38;
pub const UNMAP_MEMORY_DMA_V03_00_BYTES: usize = 0x28;
pub const SET_PAGE_DIR_CTRL_BYTES: usize = 0x20;
pub const UNSET_PAGE_DIR_CTRL_BYTES: usize = 0x08;
pub const RPC_SET_PAGE_DIR_V1E_05_BYTES: usize = 0x30;
pub const RPC_UNSET_PAGE_DIR_V1E_05_BYTES: usize = 0x10;
pub const RPC_INVALIDATE_TLB_V23_03_BYTES: usize = 0x10;
pub const RPC_UPDATE_BAR_PDE_V15_00_BYTES: usize = 0x18;
pub const NV_MEMORY_ALLOCATION_PARAMS_BYTES: usize = 0x80;
pub const NV_OS_DESC_MEMORY_ALLOCATION_PARAMS_BYTES: usize = 0x28;
pub const NV_CHANNEL_ALLOC_PARAMS_BYTES: usize = 0x170;
pub const NV_CHANNEL_GROUP_ALLOC_PARAMS_BYTES: usize = 0x14;
/// 615.71.09 `NV_CHANNEL_ALLOC_PARAMS` (`0x178` = 376 B; inserted `hHandleVASpace@0x20`).
pub const NV_CHANNEL_ALLOC_PARAMS_615_BYTES: usize = 0x178;
/// 615.71.09 `NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS` (`0x1c` = 28 B; appended `reserved`, `internalFlags`).
pub const NV_CHANNEL_GROUP_ALLOC_PARAMS_615_BYTES: usize = 0x1c;
/// 615.71.09 `NV2080_CTRL_FIFO_DEVICE_ENTRY` (`0x68` = 104 B; `engineData[17]`) and table (`0xd0c` = 3340 B).
pub const FIFO_DEVICE_ENTRY_615_BYTES: usize = 0x68;
pub const FIFO_DEVICE_INFO_TABLE_615_BYTES: usize = 0xd0c;
/// 615.71.09 `rpc_unmap_memory_dma_v2C_05` (`0x30` = 48 B; inserted `size@0x20`, `status@0x28`).
pub const UNMAP_MEMORY_DMA_V2C_05_BYTES: usize = 0x30;
/// 615.71.09 `NV_CHANNEL_ALLOC_PARAMS` field offsets (+8 B shift from `userdOffset` onward).
pub const CHANNEL_ALLOC_615_HANDLE_VASPACE_OFF: usize = 0x20;
pub const CHANNEL_ALLOC_615_USERD_MEM_OFF: usize = 0x24;
pub const CHANNEL_ALLOC_615_USERD_OFFSET_OFF: usize = 0x48;
pub const CHANNEL_ALLOC_615_ENGINE_TYPE_OFF: usize = 0x88;
pub const CHANNEL_ALLOC_615_CID_OFF: usize = 0x8c;
pub const CHANNEL_ALLOC_615_KERNEL_OWNED_START: usize = 0x98;
pub const CHANNEL_ALLOC_615_INSTANCE_MEM_OFF: usize = 0x98;
pub const CHANNEL_ALLOC_615_USERD_MEM_DESC_OFF: usize = 0xb0;
pub const CHANNEL_ALLOC_615_RAMFC_MEM_OFF: usize = 0xc8;
pub const CHANNEL_ALLOC_615_MTHDBUF_MEM_OFF: usize = 0xe0;
pub const CHANNEL_ALLOC_615_PHYS_CHANNEL_GROUP_OFF: usize = 0xf8;
pub const CHANNEL_ALLOC_615_INTERNAL_FLAGS_OFF: usize = 0xfc;
pub const CHANNEL_ALLOC_615_ERROR_NOTIFIER_MEM_OFF: usize = 0x100;
pub const CHANNEL_ALLOC_615_ECC_ERROR_NOTIFIER_MEM_OFF: usize = 0x118;
pub const CHANNEL_ALLOC_615_PROCESS_ID_OFF: usize = 0x130;
pub const CHANNEL_ALLOC_615_SUB_PROCESS_ID_OFF: usize = 0x134;
pub const NV_VASPACE_ALLOC_PARAMS_BYTES: usize = 0x38;
pub const NVOS02_WITH_FD_BYTES: usize = 0x38;
pub const NVOS33_WITH_FD_BYTES: usize = 0x38;
pub const NVOS34_BYTES: usize = 0x20;
pub const NVOS46_USER_BYTES: usize = 0x40;
pub const NVOS47_USER_BYTES: usize = 0x30;

/// Maximum 64-bit PFNs that fit inside a single 580.178.04 `ALLOC_MEMORY` RPC record
/// (`RPC_MAX_LENGTH = 0xffd0`, minus `0x20` RPC header and `0x38` fixed `rpc_alloc_memory_v13_01`).
/// Larger page lists must be split using `CONTINUATION_RECORD` (`71` / `0x47`).
pub const MAX_INLINE_PTES_PER_RPC: usize =
    (RPC_MAX_LENGTH - RPC_HEADER_BYTES - ALLOC_MEMORY_V13_01_FIXED_BYTES) / 8;

/// Maximum payload bytes carried by a single `CONTINUATION_RECORD` (`0x47`) message.
pub const MAX_CONTINUATION_CHUNK_BYTES: usize = RPC_MAX_LENGTH - RPC_HEADER_BYTES;

/// `NV_VGPU_PTEDESC_IDR_NONE` (`sdk-structures.h`): direct 64-bit PFN list (no indirection).
pub const PTEDESC_IDR_NONE: u8 = 0;

/// `NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_FLAGS_*` bitfield constants (`ctrl0080dma.h:842-857`).
pub mod set_page_dir_flags {
    pub const APERTURE_VIDMEM: u32 = 0;
    pub const APERTURE_SYSMEM_COH: u32 = 1;
    pub const APERTURE_SYSMEM_NONCOH: u32 = 2;
    pub const PRESERVE_PDES_TRUE: u32 = 1 << 2;
    pub const ALL_CHANNELS_TRUE: u32 = 1 << 3;
    pub const IGNORE_CHANNEL_BUSY_TRUE: u32 = 1 << 4;
    pub const EXTEND_VASPACE_TRUE: u32 = 1 << 5;
}

/// Codec validation and buffer errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    BufferTooSmall,
    InvalidLength,
    InvalidFlags,
    TooManyPages,
    InvalidValue,
}

#[inline]
fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn rd_u64(buf: &[u8], off: usize) -> u64 {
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

#[inline]
fn wr_u32(buf: &mut [u8], off: usize, val: u32) {
    let b = val.to_le_bytes();
    buf[off] = b[0];
    buf[off + 1] = b[1];
    buf[off + 2] = b[2];
    buf[off + 3] = b[3];
}

#[inline]
fn wr_u64(buf: &mut [u8], off: usize, val: u64) {
    let b = val.to_le_bytes();
    let mut i = 0;
    while i < 8 {
        buf[off + i] = b[i];
        i += 1;
    }
}

#[inline]
fn zero_bytes(buf: &mut [u8]) {
    let mut i = 0;
    while i < buf.len() {
        buf[i] = core::hint::black_box(0u8);
        i += 1;
    }
}

/// Converts `NVOS32` allocation attributes (`attr`, `attr2`, `os32_flags`) into legacy
/// `NVOS02_FLAGS_*` bitmask for `rpc_alloc_memory_v13_01.flags`, matching
/// `RmDeprecatedConvertOs32ToOs02Flags` (`rmapi_deprecated_utils.c:179-349`) bit-for-bit.
pub const fn os32_to_os02_flags(
    attr: u32,
    attr2: u32,
    os32_flags: u32,
) -> Result<u32, CodecError> {
    let mut os02 = 0u32;

    // NVOS32_ATTR_PHYSICALITY: bits 28:27 (0=DEFAULT, 1=NONCONTIGUOUS, 2=CONTIGUOUS)
    match (attr >> 27) & 0x3 {
        0 | 2 => {}             // NVOS02_FLAGS_PHYSICALITY_CONTIGUOUS = 0 << 4
        1 => os02 |= 1u32 << 4, // NVOS02_FLAGS_PHYSICALITY_NONCONTIGUOUS = 1 << 4
        _ => return Err(CodecError::InvalidFlags),
    }

    // NVOS32_ATTR_LOCATION: bits 26:25 (0=VIDMEM, 1=PCI, 2=AGP, 3=ANY)
    match (attr >> 25) & 0x3 {
        1 | 3 => {}             // NVOS02_FLAGS_LOCATION_PCI = 0 << 8
        0 => os02 |= 2u32 << 8, // NVOS02_FLAGS_LOCATION_VIDMEM = 2 << 8
        _ => return Err(CodecError::InvalidFlags),
    }

    // NVOS32_ATTR_COHERENCY: bits 31:29 (0..=5 map 1:1 to NVOS02_FLAGS_COHERENCY 15:12)
    let coh = (attr >> 29) & 0x7;
    if coh > 5 {
        return Err(CodecError::InvalidFlags);
    }
    os02 |= coh << 12;

    // NVOS32_ATTR2_GPU_CACHEABLE: bits 3:2 (0=DEFAULT, 1=YES, 2=NO)
    match (attr2 >> 2) & 0x3 {
        1 => os02 |= 1u32 << 18, // NVOS02_FLAGS_GPU_CACHEABLE_YES
        0 | 2 => {}              // NVOS02_FLAGS_GPU_CACHEABLE_NO
        _ => return Err(CodecError::InvalidFlags),
    }

    // NVOS32_ATTR2_REGISTER_MEMDESC_TO_PHYS_RM: bit 31 (0=FALSE, 1=TRUE)
    if (attr2 >> 31) & 0x1 != 0 {
        os02 |= 1u32 << 27; // NVOS02_FLAGS_REGISTER_MEMDESC_TO_PHYS_RM_TRUE
    }

    // VidHeapControl never creates a user mapping: NVOS02_FLAGS_MAPPING_NO_MAP = 1 << 30
    os02 |= 1u32 << 30;

    // NVOS32_ALLOC_FLAGS_KERNEL_MAPPING_MAP: bit 25 (0x0200_0000)
    if (os32_flags & 0x0200_0000) != 0 {
        os02 |= 1u32 << 19; // NVOS02_FLAGS_KERNEL_MAPPING_MAP
    }
    // NVOS32_ALLOC_FLAGS_USER_READ_ONLY (0x0400_0000) or NVOS32_ATTR2_PROTECTION_USER (22:22 == 1)
    if (os32_flags & 0x0400_0000) != 0 || ((attr2 >> 22) & 0x1) != 0 {
        os02 |= 1u32 << 21; // NVOS02_FLAGS_ALLOC_USER_READ_ONLY_YES
    }
    // NVOS32_ALLOC_FLAGS_DEVICE_READ_ONLY (0x0800_0000) or NVOS32_ATTR2_PROTECTION_DEVICE (23:23 == 1)
    if (os32_flags & 0x0800_0000) != 0 || ((attr2 >> 23) & 0x1) != 0 {
        os02 |= 1u32 << 22; // NVOS02_FLAGS_ALLOC_DEVICE_READ_ONLY_YES
    }
    // NVOS32_ATTR2_NISO_DISPLAY: bit 16 (1=YES)
    if ((attr2 >> 16) & 0x1) != 0 {
        os02 |= 1u32 << 20; // NVOS02_FLAGS_ALLOC_NISO_DISPLAY_YES
    }
    // NVOS32_ATTR2_MEMORY_PROTECTION: bits 26:25 (1=PROTECTED, 2=UNPROTECTED)
    match (attr2 >> 25) & 0x3 {
        1 => os02 |= 1u32 << 25,
        2 => os02 |= 2u32 << 25,
        _ => {}
    }

    Ok(os02)
}

/// Exact 580.178.04 `rpc_alloc_memory_v13_01` header (`func_580::ALLOC_MEMORY = 4`).
///
/// GCC-verified layout (56 bytes fixed header + `pte_count * 8` bytes of 64-bit PFNs):
/// - `+0x00`: `hClient` (`u32`)
/// - `+0x04`: `hDevice` (`u32`)
/// - `+0x08`: `hMemory` (`u32`)
/// - `+0x0c`: `hClass` (`u32`: `0x81` `NV01_MEMORY_LIST_SYSTEM` or `0x82` `NV01_MEMORY_LIST_FBMEM`)
/// - `+0x10`: `flags` (`u32`, `NVOS02_FLAGS_*`)
/// - `+0x14`: `pteAdjust` (`u32`, sub-page offset in bytes)
/// - `+0x18`: `format` (`u32`, hardware PTE kind)
/// - `+0x1c..+0x1f`: 4 bytes alignment padding
/// - `+0x20`: `length` (`u64`, allocation size in bytes)
/// - `+0x28`: `pageCount` (`u32`, number of PTE array entries sent for GSP)
/// - `+0x2c..+0x2f`: 4 bytes alignment padding
/// - `+0x30`: `pteDesc` (`u32`: `idr:2 | reserved1:14 | length:16`), `+0x34..+0x37`: 4 bytes pad
/// - `+0x38`: `pteDesc.pte_pde[0..pte_count]` (`u64` entries, each `phys_addr >> 12`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocMemoryV1301 {
    pub client: u32,
    pub device: u32,
    pub memory: u32,
    pub class: u32,
    pub flags: u32,
    pub pte_adjust: u32,
    pub format: u32,
    pub length: u64,
    pub page_count: u32,
}

impl AllocMemoryV1301 {
    /// Constructs an `NV01_MEMORY_LIST_SYSTEM` (`0x81`) descriptor for host sysmem pages
    /// (`0x3e` / `0x71`), matching `memRegisterWithGsp_IMPL` (`mem.c:548-575`).
    pub const fn for_host_sysmem(
        client: u32,
        device: u32,
        memory: u32,
        os02_flags: u32,
        length: u64,
        page_count: u32,
    ) -> Self {
        Self {
            client,
            device,
            memory,
            class: class_id::MEMORY_LIST_SYSTEM,
            flags: os02_flags,
            pte_adjust: 0,
            format: ga100_pte_kind::PITCH as u32,
            length,
            page_count,
        }
    }

    /// Constructs an `NV01_MEMORY_LIST_FBMEM` (`0x82`) descriptor for VRAM allocations.
    pub const fn for_vidmem(
        client: u32,
        device: u32,
        memory: u32,
        os02_flags: u32,
        pte_kind: u32,
        length: u64,
        pte_count: u32,
    ) -> Self {
        Self {
            client,
            device,
            memory,
            class: class_id::MEMORY_LIST_FBMEM,
            flags: os02_flags,
            pte_adjust: 0,
            format: pte_kind,
            length,
            page_count: pte_count,
        }
    }

    /// Total serialized payload length in bytes (`0x38 + page_count * 8`).
    pub const fn encoded_len(pte_count: usize) -> Option<usize> {
        match pte_count.checked_mul(8) {
            Some(bytes) => ALLOC_MEMORY_V13_01_FIXED_BYTES.checked_add(bytes),
            None => None,
        }
    }

    /// Encodes `rpc_alloc_memory_v13_01` from a slice of 4 KiB-aligned physical/DMA addresses.
    pub fn encode(&self, page_phys: &[u64], out: &mut [u8]) -> Result<usize, CodecError> {
        self.encode_from_fn(page_phys.len(), |idx| page_phys.get(idx).copied(), out)
    }

    /// Streams physical addresses into `rpc_alloc_memory_v13_01` without a temporary stack array.
    pub fn encode_from_fn<F>(
        &self,
        pte_count: usize,
        mut phys_at: F,
        out: &mut [u8],
    ) -> Result<usize, CodecError>
    where
        F: FnMut(usize) -> Option<u64>,
    {
        if pte_count > u16::MAX as usize {
            return Err(CodecError::TooManyPages);
        }
        if self.page_count as usize != pte_count {
            return Err(CodecError::InvalidLength);
        }
        let total = Self::encoded_len(pte_count).ok_or(CodecError::InvalidLength)?;
        if out.len() < total {
            return Err(CodecError::BufferTooSmall);
        }
        zero_bytes(&mut out[..ALLOC_MEMORY_V13_01_FIXED_BYTES]);
        wr_u32(out, 0x00, self.client);
        wr_u32(out, 0x04, self.device);
        wr_u32(out, 0x08, self.memory);
        wr_u32(out, 0x0c, self.class);
        wr_u32(out, 0x10, self.flags);
        wr_u32(out, 0x14, self.pte_adjust);
        wr_u32(out, 0x18, self.format);
        wr_u64(out, 0x20, self.length);
        wr_u32(out, 0x28, self.page_count);
        // struct pte_desc at +0x30: idr (bits 1:0 = 0), reserved1 (15:2 = 0), length (31:16).
        let pte_desc_word = (u32::from(PTEDESC_IDR_NONE) & 0x3) | ((pte_count as u32) << 16);
        wr_u32(out, 0x30, pte_desc_word);
        let mut i = 0usize;
        while i < pte_count {
            let phys = phys_at(i).ok_or(CodecError::InvalidLength)?;
            wr_u64(out, ALLOC_MEMORY_V13_01_FIXED_BYTES + i * 8, phys >> 12);
            i += 1;
        }
        Ok(total)
    }

    /// Decodes the fixed header and validates the trailing `pte_pde` array length.
    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), CodecError> {
        if bytes.len() < ALLOC_MEMORY_V13_01_FIXED_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        let hdr = Self {
            client: rd_u32(bytes, 0x00),
            device: rd_u32(bytes, 0x04),
            memory: rd_u32(bytes, 0x08),
            class: rd_u32(bytes, 0x0c),
            flags: rd_u32(bytes, 0x10),
            pte_adjust: rd_u32(bytes, 0x14),
            format: rd_u32(bytes, 0x18),
            length: rd_u64(bytes, 0x20),
            page_count: rd_u32(bytes, 0x28),
        };
        let pte_desc_word = rd_u32(bytes, 0x30);
        let idr = (pte_desc_word & 0x3) as u8;
        if idr != PTEDESC_IDR_NONE {
            return Err(CodecError::InvalidValue);
        }
        let pte_count = (pte_desc_word >> 16) as usize;
        let total = Self::encoded_len(pte_count).ok_or(CodecError::InvalidLength)?;
        if bytes.len() < total {
            return Err(CodecError::InvalidLength);
        }
        Ok((hdr, pte_count))
    }

    /// Reads the `idx`-th physical page address (`pfn << 12`) from an encoded payload.
    pub fn read_pte_phys(bytes: &[u8], idx: usize) -> Option<u64> {
        let (_, pte_count) = Self::decode(bytes).ok()?;
        if idx >= pte_count {
            return None;
        }
        Some(rd_u64(bytes, ALLOC_MEMORY_V13_01_FIXED_BYTES + idx * 8) << 12)
    }
}

/// Computes the number of `CONTINUATION_RECORD` (`0x47`) frames needed after the initial
/// RPC record when a full `rpc_alloc_memory_v13_01` payload exceeds `RPC_MAX_LENGTH`.
pub const fn continuation_chunks_needed(payload_bytes: usize) -> usize {
    let first_max = RPC_MAX_LENGTH - RPC_HEADER_BYTES;
    if payload_bytes <= first_max {
        0
    } else {
        (payload_bytes - first_max).div_ceil(MAX_CONTINUATION_CHUNK_BYTES)
    }
}

/// Returns the `(offset, len)` byte slice for the initial frame (`chunk_index == 0`) or
/// `chunk_index`-th `CONTINUATION_RECORD` (`chunk_index >= 1`) of a large RPC payload.
pub const fn continuation_slice(payload_bytes: usize, chunk_index: usize) -> Option<(usize, usize)> {
    let chunk_cap = MAX_CONTINUATION_CHUNK_BYTES;
    let start = match chunk_index.checked_mul(chunk_cap) {
        Some(v) => v,
        None => return None,
    };
    if start >= payload_bytes {
        return None;
    }
    let remain = payload_bytes - start;
    let len = if remain > chunk_cap { chunk_cap } else { remain };
    Some((start, len))
}

/// Exact 580.178.04 `NVOS33_PARAMETERS_v09_0B` (`g_sdk-structures.h:283`, 56 bytes).
///
/// GCC-verified layout:
/// - `+0x00`: `hClient`, `+0x04`: `hDevice`, `+0x08`: `hMemory`, `+0x0c`: pad
/// - `+0x10`: `offset` (`u64`), `+0x18`: `length` (`u64`), `+0x20`: `pLinearAddress` (`u64`)
/// - `+0x28`: `status` (`u32`), `+0x2c`: `flags` (`u32`), `+0x30`: `bar1_offset` (`u64`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapMemoryV090B {
    pub client: u32,
    pub device: u32,
    pub memory: u32,
    pub offset: u64,
    pub length: u64,
    pub linear_address: u64,
    pub status: u32,
    pub flags: u32,
    pub bar1_offset: u64,
}

impl MapMemoryV090B {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < MAP_MEMORY_V09_0B_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        zero_bytes(&mut out[..MAP_MEMORY_V09_0B_BYTES]);
        wr_u32(out, 0x00, self.client);
        wr_u32(out, 0x04, self.device);
        wr_u32(out, 0x08, self.memory);
        wr_u64(out, 0x10, self.offset);
        wr_u64(out, 0x18, self.length);
        wr_u64(out, 0x20, self.linear_address);
        wr_u32(out, 0x28, self.status);
        wr_u32(out, 0x2c, self.flags);
        wr_u64(out, 0x30, self.bar1_offset);
        Ok(MAP_MEMORY_V09_0B_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < MAP_MEMORY_V09_0B_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            client: rd_u32(bytes, 0x00),
            device: rd_u32(bytes, 0x04),
            memory: rd_u32(bytes, 0x08),
            offset: rd_u64(bytes, 0x10),
            length: rd_u64(bytes, 0x18),
            linear_address: rd_u64(bytes, 0x20),
            status: rd_u32(bytes, 0x28),
            flags: rd_u32(bytes, 0x2c),
            bar1_offset: rd_u64(bytes, 0x30),
        })
    }

    /// Parses the common 48-byte `NVOS33_PARAMETERS` prefix of userspace `NV_ESC_RM_MAP_MEMORY`
    /// (`NVOS33_PARAMETERS_WITH_FD`, where `+0x30` is `s32 fd`, not `bar1_offset`).
    pub fn from_user_nvos33(top: &[u8]) -> Result<(Self, i32), CodecError> {
        if top.len() < NVOS33_WITH_FD_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        let msg = Self {
            client: rd_u32(top, 0x00),
            device: rd_u32(top, 0x04),
            memory: rd_u32(top, 0x08),
            offset: rd_u64(top, 0x10),
            length: rd_u64(top, 0x18),
            linear_address: rd_u64(top, 0x20),
            status: rd_u32(top, 0x28),
            flags: rd_u32(top, 0x2c),
            bar1_offset: 0,
        };
        let fd = rd_u32(top, 0x30) as i32;
        Ok((msg, fd))
    }
}

/// Exact 580.178.04 `NVOS34_PARAMETERS_v03_00` (`g_sdk-structures.h:298`, 32 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnmapMemoryV0300 {
    pub client: u32,
    pub device: u32,
    pub memory: u32,
    pub linear_address: u64,
    pub status: u32,
    pub flags: u32,
}

impl UnmapMemoryV0300 {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < UNMAP_MEMORY_V03_00_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        zero_bytes(&mut out[..UNMAP_MEMORY_V03_00_BYTES]);
        wr_u32(out, 0x00, self.client);
        wr_u32(out, 0x04, self.device);
        wr_u32(out, 0x08, self.memory);
        wr_u64(out, 0x10, self.linear_address);
        wr_u32(out, 0x18, self.status);
        wr_u32(out, 0x1c, self.flags);
        Ok(UNMAP_MEMORY_V03_00_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < UNMAP_MEMORY_V03_00_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            client: rd_u32(bytes, 0x00),
            device: rd_u32(bytes, 0x04),
            memory: rd_u32(bytes, 0x08),
            linear_address: rd_u64(bytes, 0x10),
            status: rd_u32(bytes, 0x18),
            flags: rd_u32(bytes, 0x1c),
        })
    }
}

/// Exact 580.178.04 `rpc_map_memory_dma_v03_00` / `NVOS46_PARAMETERS_v03_00` (56 bytes).
///
/// Note: userspace `NVOS46_PARAMETERS` is 64 bytes (`dmaOffset` at `+0x30`, `status` at `+0x38`),
/// while the RPC struct omits `kindOverride` so `dmaOffset` is at `+0x28` and `status` at `+0x30`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapMemoryDmaV0300 {
    pub client: u32,
    pub device: u32,
    pub dma: u32,
    pub memory: u32,
    pub offset: u64,
    pub length: u64,
    pub flags: u32,
    pub dma_offset: u64,
    pub status: u32,
}

impl MapMemoryDmaV0300 {
    pub fn from_user_nvos46(top: &[u8]) -> Result<Self, CodecError> {
        if top.len() < NVOS46_USER_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            client: rd_u32(top, 0x00),
            device: rd_u32(top, 0x04),
            dma: rd_u32(top, 0x08),
            memory: rd_u32(top, 0x0c),
            offset: rd_u64(top, 0x10),
            length: rd_u64(top, 0x18),
            flags: rd_u32(top, 0x20),
            dma_offset: rd_u64(top, 0x30),
            status: rd_u32(top, 0x38),
        })
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < MAP_MEMORY_DMA_V03_00_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        zero_bytes(&mut out[..MAP_MEMORY_DMA_V03_00_BYTES]);
        wr_u32(out, 0x00, self.client);
        wr_u32(out, 0x04, self.device);
        wr_u32(out, 0x08, self.dma);
        wr_u32(out, 0x0c, self.memory);
        wr_u64(out, 0x10, self.offset);
        wr_u64(out, 0x18, self.length);
        wr_u32(out, 0x20, self.flags);
        wr_u64(out, 0x28, self.dma_offset);
        wr_u32(out, 0x30, self.status);
        Ok(MAP_MEMORY_DMA_V03_00_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < MAP_MEMORY_DMA_V03_00_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            client: rd_u32(bytes, 0x00),
            device: rd_u32(bytes, 0x04),
            dma: rd_u32(bytes, 0x08),
            memory: rd_u32(bytes, 0x0c),
            offset: rd_u64(bytes, 0x10),
            length: rd_u64(bytes, 0x18),
            flags: rd_u32(bytes, 0x20),
            dma_offset: rd_u64(bytes, 0x28),
            status: rd_u32(bytes, 0x30),
        })
    }
}

/// Exact 580.178.04 `rpc_unmap_memory_dma_v03_00` / `NVOS47_PARAMETERS_v03_00` (40 bytes).
///
/// Userspace `NVOS47_PARAMETERS` is 48 bytes (`dmaOffset` at `+0x18`, `status` at `+0x28`),
/// while the RPC struct has `dmaOffset` at `+0x18` and `status` at `+0x20`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnmapMemoryDmaV0300 {
    pub client: u32,
    pub device: u32,
    pub dma: u32,
    pub memory: u32,
    pub flags: u32,
    pub dma_offset: u64,
    pub status: u32,
}

impl UnmapMemoryDmaV0300 {
    pub fn from_user_nvos47(top: &[u8]) -> Result<Self, CodecError> {
        if top.len() < NVOS47_USER_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            client: rd_u32(top, 0x00),
            device: rd_u32(top, 0x04),
            dma: rd_u32(top, 0x08),
            memory: rd_u32(top, 0x0c),
            flags: rd_u32(top, 0x10),
            dma_offset: rd_u64(top, 0x18),
            status: rd_u32(top, 0x28),
        })
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < UNMAP_MEMORY_DMA_V03_00_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        zero_bytes(&mut out[..UNMAP_MEMORY_DMA_V03_00_BYTES]);
        wr_u32(out, 0x00, self.client);
        wr_u32(out, 0x04, self.device);
        wr_u32(out, 0x08, self.dma);
        wr_u32(out, 0x0c, self.memory);
        wr_u32(out, 0x10, self.flags);
        wr_u64(out, 0x18, self.dma_offset);
        wr_u32(out, 0x20, self.status);
        Ok(UNMAP_MEMORY_DMA_V03_00_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < UNMAP_MEMORY_DMA_V03_00_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            client: rd_u32(bytes, 0x00),
            device: rd_u32(bytes, 0x04),
            dma: rd_u32(bytes, 0x08),
            memory: rd_u32(bytes, 0x0c),
            flags: rd_u32(bytes, 0x10),
            dma_offset: rd_u64(bytes, 0x18),
            status: rd_u32(bytes, 0x20),
        })
    }
}

/// Exact 580.178.04 `NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS` (`ctrl0080dma.h:832`, 32 bytes).
///
/// Sent directly as the `params` body of `GSP_RM_CONTROL` (`0x4c`) with command
/// `ctrl_cmd::DMA_SET_PAGE_DIRECTORY` (`0x0080_1813`) on GSP-RM (`IS_FW_CLIENT`), and also
/// embedded at `+0x10` inside `rpc_set_page_directory_v1E_05` (`func_580::SET_PAGE_DIRECTORY = 54`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetPageDirectoryParams {
    pub phys_address: u64,
    pub num_entries: u32,
    pub flags: u32,
    pub h_vaspace: u32,
    pub ch_id: u32,
    pub subdevice_id: u32,
    pub pasid: u32,
}

impl SetPageDirectoryParams {
    /// Builds standard UVM `SET_PAGE_DIRECTORY` parameters (`ALL_CHANNELS=1`, unicast `subdevice_id=1`).
    pub const fn for_uvm_vaspace(
        phys_address: u64,
        num_entries: u32,
        sysmem_coherent: bool,
        h_vaspace: u32,
        pasid: u32,
    ) -> Self {
        let aperture = if sysmem_coherent {
            set_page_dir_flags::APERTURE_SYSMEM_COH
        } else {
            set_page_dir_flags::APERTURE_VIDMEM
        };
        Self {
            phys_address,
            num_entries,
            flags: aperture | set_page_dir_flags::ALL_CHANNELS_TRUE,
            h_vaspace,
            ch_id: 0,
            subdevice_id: 1,
            pasid,
        }
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < SET_PAGE_DIR_CTRL_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        wr_u64(out, 0x00, self.phys_address);
        wr_u32(out, 0x08, self.num_entries);
        wr_u32(out, 0x0c, self.flags);
        wr_u32(out, 0x10, self.h_vaspace);
        wr_u32(out, 0x14, self.ch_id);
        wr_u32(out, 0x18, self.subdevice_id);
        wr_u32(out, 0x1c, self.pasid);
        Ok(SET_PAGE_DIR_CTRL_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < SET_PAGE_DIR_CTRL_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            phys_address: rd_u64(bytes, 0x00),
            num_entries: rd_u32(bytes, 0x08),
            flags: rd_u32(bytes, 0x0c),
            h_vaspace: rd_u32(bytes, 0x10),
            ch_id: rd_u32(bytes, 0x14),
            subdevice_id: rd_u32(bytes, 0x18),
            pasid: rd_u32(bytes, 0x1c),
        })
    }
}

/// Exact 580.178.04 `rpc_set_page_directory_v1E_05` (`g_rpc-structures.h:421`, 48 bytes).
///
/// GCC-verified layout:
/// - `+0x00`: `hClient`, `+0x04`: `hDevice`, `+0x08`: `pasid`, `+0x0c..+0x0f`: 4 bytes pad
/// - `+0x10..+0x30`: `NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS_v1E_05` (32 bytes)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcSetPageDirectoryV1E05 {
    pub client: u32,
    pub device: u32,
    pub pasid: u32,
    pub params: SetPageDirectoryParams,
}

impl RpcSetPageDirectoryV1E05 {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < RPC_SET_PAGE_DIR_V1E_05_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        zero_bytes(&mut out[..0x10]);
        wr_u32(out, 0x00, self.client);
        wr_u32(out, 0x04, self.device);
        wr_u32(out, 0x08, self.pasid);
        self.params.encode(&mut out[0x10..0x30])?;
        Ok(RPC_SET_PAGE_DIR_V1E_05_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < RPC_SET_PAGE_DIR_V1E_05_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            client: rd_u32(bytes, 0x00),
            device: rd_u32(bytes, 0x04),
            pasid: rd_u32(bytes, 0x08),
            params: SetPageDirectoryParams::decode(&bytes[0x10..0x30])?,
        })
    }
}

/// Exact 580.178.04 `NV0080_CTRL_DMA_UNSET_PAGE_DIRECTORY_PARAMS` (`ctrl0080dma.h:882`, 8 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnsetPageDirectoryParams {
    pub h_vaspace: u32,
    pub subdevice_id: u32,
}

impl UnsetPageDirectoryParams {
    pub const fn for_uvm_vaspace(h_vaspace: u32) -> Self {
        Self {
            h_vaspace,
            subdevice_id: 1,
        }
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < UNSET_PAGE_DIR_CTRL_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        wr_u32(out, 0x00, self.h_vaspace);
        wr_u32(out, 0x04, self.subdevice_id);
        Ok(UNSET_PAGE_DIR_CTRL_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < UNSET_PAGE_DIR_CTRL_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            h_vaspace: rd_u32(bytes, 0x00),
            subdevice_id: rd_u32(bytes, 0x04),
        })
    }
}

/// Exact 580.178.04 `rpc_unset_page_directory_v1E_05` (`g_rpc-structures.h:431`, 16 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcUnsetPageDirectoryV1E05 {
    pub client: u32,
    pub device: u32,
    pub params: UnsetPageDirectoryParams,
}

impl RpcUnsetPageDirectoryV1E05 {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < RPC_UNSET_PAGE_DIR_V1E_05_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        wr_u32(out, 0x00, self.client);
        wr_u32(out, 0x04, self.device);
        self.params.encode(&mut out[0x08..0x10])?;
        Ok(RPC_UNSET_PAGE_DIR_V1E_05_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < RPC_UNSET_PAGE_DIR_V1E_05_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            client: rd_u32(bytes, 0x00),
            device: rd_u32(bytes, 0x04),
            params: UnsetPageDirectoryParams::decode(&bytes[0x08..0x10])?,
        })
    }
}

/// Exact 580.178.04 `rpc_invalidate_tlb_v23_03` (`func_580::INVALIDATE_TLB = 200`, 16 bytes).
///
/// GCC-verified layout: `+0x00`: `pdbAddress` (`u64`), `+0x08`: `regVal` (`u32`), `+0x0c`: pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcInvalidateTlbV2303 {
    pub pdb_address: u64,
    pub reg_val: u32,
}

impl RpcInvalidateTlbV2303 {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < RPC_INVALIDATE_TLB_V23_03_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        zero_bytes(&mut out[..RPC_INVALIDATE_TLB_V23_03_BYTES]);
        wr_u64(out, 0x00, self.pdb_address);
        wr_u32(out, 0x08, self.reg_val);
        Ok(RPC_INVALIDATE_TLB_V23_03_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < RPC_INVALIDATE_TLB_V23_03_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            pdb_address: rd_u64(bytes, 0x00),
            reg_val: rd_u32(bytes, 0x08),
        })
    }
}

/// Bare-metal PF `NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET` (`turing/tu102/dev_vm.h:28`).
pub const NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET: u32 = 0x00b8_0000;
/// Bare-metal GA100/TU102 `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB` (`turing/tu102/dev_vm.h:120`).
pub const NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB: u32 =
    NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x30a0;
/// Bare-metal GA100/TU102 `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_UPPER_PDB` (`turing/tu102/dev_vm.h:128`).
pub const NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_UPPER_PDB: u32 =
    NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x30a4;
/// Bare-metal GA100 `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE` (`ampere/ga100/dev_vm.h:63`).
pub const NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE: u32 =
    NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET + 0x30b0;
pub const MMU_INVALIDATE_PDB_APERTURE_VID_MEM: u32 = 0 << 1;
pub const MMU_INVALIDATE_PDB_APERTURE_SYS_MEM: u32 = 1 << 1;
pub const MMU_INVALIDATE_PDB_ADDR_SHIFT: u32 = 4;
pub const MMU_INVALIDATE_PDB_ADDR_MASK: u32 = 0x0fff_ffff;
pub const MMU_INVALIDATE_PDB_ADDR_ALIGNMENT: u32 = 12;
pub const MMU_INVALIDATE_UPPER_PDB_ADDR_MASK: u32 = 0x000f_ffff;
pub const MMU_INVALIDATE_ALL_VA: u32 = 1 << 0;
pub const MMU_INVALIDATE_ALL_PDB: u32 = 1 << 1;
pub const MMU_INVALIDATE_HUBTLB_ONLY: u32 = 1 << 2;
pub const MMU_INVALIDATE_SYS_MEMBAR: u32 = 1 << 6;
pub const MMU_INVALIDATE_TRIGGER: u32 = 1 << 31;
/// Static BAR1 HUBTLB flush (`TRIGGER | SYS_MEMBAR | HUBTLB_ONLY | ALL_PDB | ALL_VA`).
pub const MMU_INVALIDATE_BAR1_HUBTLB: u32 = MMU_INVALIDATE_TRIGGER
    | MMU_INVALIDATE_SYS_MEMBAR
    | MMU_INVALIDATE_HUBTLB_ONLY
    | MMU_INVALIDATE_ALL_PDB
    | MMU_INVALIDATE_ALL_VA;
/// Runtime UVM full MMU TLB flush (`TRIGGER | SYS_MEMBAR | ALL_PDB | ALL_VA`).
pub const MMU_INVALIDATE_ALL_TLB: u32 = MMU_INVALIDATE_TRIGGER
    | MMU_INVALIDATE_SYS_MEMBAR
    | MMU_INVALIDATE_ALL_PDB
    | MMU_INVALIDATE_ALL_VA;
/// Targeted single-PDB MMU TLB flush (`TRIGGER | SYS_MEMBAR | ALL_VA`, without `ALL_PDB`).
pub const MMU_INVALIDATE_SINGLE_PDB_TLB: u32 =
    MMU_INVALIDATE_TRIGGER | MMU_INVALIDATE_SYS_MEMBAR | MMU_INVALIDATE_ALL_VA;
pub const MMU_INVALIDATE_POLL_SPINS: u32 = 50_000;

/// Normalizes an incoming `RpcInvalidateTlbV2303.reg_val` for bare-metal GA100 BAR0 MMIO:
/// preserves `HUBTLB_ONLY` when requested while forcing `TRIGGER | SYS_MEMBAR | ALL_PDB | ALL_VA`.
pub const fn ga100_mmio_tlb_reg_val(incoming_reg_val: u32) -> u32 {
    (incoming_reg_val & MMU_INVALIDATE_HUBTLB_ONLY) | MMU_INVALIDATE_ALL_TLB
}

/// Encodes `(MMU_INVALIDATE_PDB, MMU_INVALIDATE_UPPER_PDB)` for a 4 KiB-aligned PDB address
/// and aperture, matching `kgmmuSetPdbToInvalidate_TU102` (`kern_gmmu_tu102.c:143-153`).
pub const fn ga100_mmio_pdb_reg_vals(pdb_phys: u64, is_video: bool) -> (u32, u32) {
    let aligned = pdb_phys >> MMU_INVALIDATE_PDB_ADDR_ALIGNMENT;
    let aperture = if is_video {
        MMU_INVALIDATE_PDB_APERTURE_VID_MEM
    } else {
        MMU_INVALIDATE_PDB_APERTURE_SYS_MEM
    };
    let lo = (((aligned as u32) & MMU_INVALIDATE_PDB_ADDR_MASK) << MMU_INVALIDATE_PDB_ADDR_SHIFT)
        | aperture;
    let hi = ((aligned >> 28) as u32) & MMU_INVALIDATE_UPPER_PDB_ADDR_MASK;
    (lo, hi)
}

/// Decodes a 64-bit RAMIN `PAGE_DIR_BASE` / `SC_PAGE_DIR_BASE` word (`volta/gv100/dev_ram.h`,
/// `NV_RAMIN_PAGE_DIR_BASE_TARGET` bits `[1:0]`: `0=VID_MEM`, `1=INVALID`, `2=SYS_MEM_COHERENT`,
/// `3=SYS_MEM_NONCOHERENT`) into `(pdb_phys, pdb_is_video)` for [`ga100_mmio_invalidate_pdb`].
/// An invalid target (`1`) yields `(0, false)` so the caller falls back to `ALL_PDB`.
pub const fn ramin_pdb_to_tlb_target(pdb_word: u64) -> (u64, bool) {
    let target = pdb_word & 0x3;
    let phys = pdb_word & !0xfffu64;
    if phys == 0 {
        return (0, false);
    }
    match target {
        0 => (phys, true),
        2 | 3 => (phys, false),
        _ => (0, false),
    }
}

/// Normalizes `reg_val` for targeted single-PDB vs full `ALL_PDB` GA100 BAR0 MMIO invalidation:
/// when `(pdb_phys & !0xfff) != 0` and `ALL_PDB` is clear, keeps `ALL_PDB` clear and sets
/// `TRIGGER | SYS_MEMBAR | ALL_VA` (plus optional `HUBTLB_ONLY`); otherwise forces `ALL_PDB`.
pub const fn ga100_mmio_tlb_pdb_reg_val(incoming_reg_val: u32, pdb_phys: u64) -> u32 {
    let hub_only = incoming_reg_val & MMU_INVALIDATE_HUBTLB_ONLY;
    if (pdb_phys & !0xfffu64) != 0 && (incoming_reg_val & MMU_INVALIDATE_ALL_PDB) == 0 {
        hub_only | MMU_INVALIDATE_SINGLE_PDB_TLB
    } else {
        hub_only | MMU_INVALIDATE_ALL_TLB
    }
}

/// Targeted single-PDB or full `ALL_PDB` bare-metal GA100 MMU TLB invalidation via BAR0
/// `0x00B8_30A0`/`0x00B8_30A4`/`0x00B8_30B0`, matching `kgmmuCommitTlbInvalidate_TU102` +
/// `kgmmuSetPdbToInvalidate_TU102` (`kern_gmmu_tu102.c:100-154`).
pub fn ga100_mmio_invalidate_pdb<H: SequencerHost>(
    host: &mut H,
    pdb_phys: u64,
    is_video: bool,
    reg_val: u32,
) -> Result<NvStatus, NvStatus> {
    let mmio_reg = ga100_mmio_tlb_pdb_reg_val(reg_val, pdb_phys);
    if (mmio_reg & MMU_INVALIDATE_ALL_PDB) == 0 {
        let (pdb_lo, pdb_hi) = ga100_mmio_pdb_reg_vals(pdb_phys, is_video);
        host.write32(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB, pdb_lo)?;
        host.write32(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_UPPER_PDB, pdb_hi)?;
    }
    ga100_mmio_invalidate_tlb(host, mmio_reg)
}

/// Bare-metal GA100 MMU TLB invalidation directly via BAR0 `0x00B8_30B0`
/// (`NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE`, matching `kgmmuCommitTlbInvalidate_TU102`).
pub fn ga100_mmio_invalidate_tlb<H: SequencerHost>(
    host: &mut H,
    reg_val: u32,
) -> Result<NvStatus, NvStatus> {
    let write_val = reg_val | MMU_INVALIDATE_TRIGGER;
    host.write32(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE, write_val)?;
    let mut spins = 0u32;
    while spins < MMU_INVALIDATE_POLL_SPINS {
        let v = host.read32(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE)?;
        // F5: 0xffff_ffff (bus dropped) or 0xbadf_xxxx (PRI error, bit 31 set) is an immediate
        // MMU fault; never burn the 50 ms poll while holding driver locks.
        if v == 0xffff_ffff || (v & 0xffff_0000) == 0xbadf_0000 {
            return Err(NvStatus(0x40));
        }
        if (v & MMU_INVALIDATE_TRIGGER) == 0 {
            return Ok(NvStatus::OK);
        }
        if spins < 16 {
            core::hint::spin_loop();
        } else {
            host.delay_us(1);
        }
        spins += 1;
    }
    Err(NvStatus(0x65))
}

/// `NV_RPC_UPDATE_PDE_BAR_TYPE` (`rpc_headers.h:223-228`).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateBarPdeType {
    Bar1 = 0,
    Bar2 = 1,
}

/// Exact 580.178.04 `rpc_update_bar_pde_v15_00` / `UpdateBarPde_v15_00` (`0x46`, 24 bytes).
///
/// GCC-verified layout: `+0x00`: `barType` (`u32`), `+0x04`: pad, `+0x08`: `entryValue` (`u64`),
/// `+0x10`: `entryLevelShift` (`u64`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcUpdateBarPdeV1500 {
    pub bar_type: UpdateBarPdeType,
    pub entry_value: u64,
    pub entry_level_shift: u64,
}

impl RpcUpdateBarPdeV1500 {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.len() < RPC_UPDATE_BAR_PDE_V15_00_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        zero_bytes(&mut out[..RPC_UPDATE_BAR_PDE_V15_00_BYTES]);
        wr_u32(out, 0x00, self.bar_type as u32);
        wr_u64(out, 0x08, self.entry_value);
        wr_u64(out, 0x10, self.entry_level_shift);
        Ok(RPC_UPDATE_BAR_PDE_V15_00_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < RPC_UPDATE_BAR_PDE_V15_00_BYTES {
            return Err(CodecError::BufferTooSmall);
        }
        let bar_type = match rd_u32(bytes, 0x00) {
            0 => UpdateBarPdeType::Bar1,
            1 => UpdateBarPdeType::Bar2,
            _ => return Err(CodecError::InvalidValue),
        };
        Ok(Self {
            bar_type,
            entry_value: rd_u64(bytes, 0x08),
            entry_level_shift: rd_u64(bytes, 0x10),
        })
    }
}

/// Parsed fields from 128-byte `NV_MEMORY_ALLOCATION_PARAMS` (`nvos.h:1608-1642`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryAllocParamsView {
    pub flags: u32,
    pub attr: u32,
    pub attr2: u32,
    pub format: u32,
    pub size: u64,
    pub offset: u64,
    pub limit: u64,
    pub h_vaspace: u32,
}

impl MemoryAllocParamsView {
    pub fn decode(params: &[u8]) -> Option<Self> {
        if params.len() < NV_MEMORY_ALLOCATION_PARAMS_BYTES {
            return None;
        }
        Some(Self {
            flags: rd_u32(params, 0x08),
            attr: rd_u32(params, 0x18),
            attr2: rd_u32(params, 0x1c),
            format: rd_u32(params, 0x20),
            size: rd_u64(params, 0x40),
            offset: rd_u64(params, 0x50),
            limit: rd_u64(params, 0x58),
            h_vaspace: rd_u32(params, 0x6c),
        })
    }
}

/// Parsed fields from 368-byte `NV_CHANNEL_ALLOC_PARAMS` (`nvos.h`, GCC-verified).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelAllocParamsView {
    pub h_object_error: u32,
    pub h_object_buffer: u32,
    pub h_context_share: u32,
    pub h_vaspace: u32,
    pub h_userd_memory_0: u32,
    pub userd_offset_0: u64,
    pub engine_type: u32,
    pub cid: u32,
    pub h_phys_channel_group: u32,
}

impl ChannelAllocParamsView {
    pub fn decode(params: &[u8]) -> Option<Self> {
        if params.len() < NV_CHANNEL_ALLOC_PARAMS_BYTES {
            return None;
        }
        Some(Self {
            h_object_error: rd_u32(params, 0x00),
            h_object_buffer: rd_u32(params, 0x04),
            h_context_share: rd_u32(params, 0x18),
            h_vaspace: rd_u32(params, 0x1c),
            h_userd_memory_0: rd_u32(params, 0x20),
            userd_offset_0: rd_u64(params, 0x40),
            engine_type: rd_u32(params, 0x80),
            cid: rd_u32(params, 0x84),
            h_phys_channel_group: rd_u32(params, 0xf0),
        })
    }
}

/// Routing policy for a GA100 CUDA / UVM / memory RM class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ga100RouteKind {
    /// Mirrored in local CPU-RM (`ControlNode`) AND forwarded to GSP-RM (`GSP_RM_ALLOC`).
    MirrorLocalAndGsp,
    /// Host sysmem pages allocated/pinned locally in CPU-RM, then registered with GSP-RM via
    /// `ALLOC_MEMORY` (`0x04`, `NV01_MEMORY_LIST_SYSTEM = 0x81`) carrying real physical PFNs.
    LocalPagesThenGspAllocMemory,
    /// Allocated purely on GSP-RM (`GSP_RM_ALLOC`), with handle + metadata tracked in `GspRouteTable`.
    GspOnlyTracked,
}

/// Exact admission descriptor for a GA100 class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ga100ClassPolicy {
    pub class: u32,
    pub param_bytes: usize,
    pub params_required: bool,
    pub route: Ga100RouteKind,
    pub allowed_parents: &'static [u32],
}

static PARENTS_DEVICE_OR_SUBDEV: [u32; 2] = [class_id::DEVICE, class_id::SUBDEVICE];
static PARENTS_DEVICE: [u32; 1] = [class_id::DEVICE];
static PARENTS_SUBDEV: [u32; 1] = [class_id::SUBDEVICE];
static PARENTS_TSG: [u32; 1] = [class_id::KEPLER_CHANNEL_GROUP_A];
static PARENTS_DEVICE_OR_TSG: [u32; 2] = [class_id::DEVICE, class_id::KEPLER_CHANNEL_GROUP_A];
static PARENTS_GA100_CHANNEL: [u32; 1] = [class_id::AMPERE_CHANNEL_GPFIFO_A];

/// Authoritative GA100 CUDA / UVM / memory class admission table for 580.178.04.
pub static GA100_CLASS_TABLE: [Ga100ClassPolicy; 11] = [
    Ga100ClassPolicy {
        class: class_id::MEMORY_SYSTEM,
        param_bytes: NV_MEMORY_ALLOCATION_PARAMS_BYTES,
        params_required: true,
        route: Ga100RouteKind::LocalPagesThenGspAllocMemory,
        allowed_parents: &PARENTS_DEVICE,
    },
    Ga100ClassPolicy {
        class: class_id::MEMORY_LOCAL_USER,
        param_bytes: NV_MEMORY_ALLOCATION_PARAMS_BYTES,
        params_required: true,
        route: Ga100RouteKind::GspOnlyTracked,
        allowed_parents: &PARENTS_DEVICE_OR_SUBDEV,
    },
    Ga100ClassPolicy {
        class: class_id::MEMORY_OS_DESCRIPTOR,
        param_bytes: NV_OS_DESC_MEMORY_ALLOCATION_PARAMS_BYTES,
        params_required: true,
        route: Ga100RouteKind::LocalPagesThenGspAllocMemory,
        allowed_parents: &PARENTS_DEVICE,
    },
    Ga100ClassPolicy {
        class: class_id::MEMORY_VIRTUAL,
        param_bytes: NV_MEMORY_ALLOCATION_PARAMS_BYTES,
        params_required: true,
        route: Ga100RouteKind::GspOnlyTracked,
        allowed_parents: &PARENTS_DEVICE,
    },
    Ga100ClassPolicy {
        class: class_id::FERMI_CONTEXT_SHARE_A,
        param_bytes: 12,
        params_required: true,
        route: Ga100RouteKind::GspOnlyTracked,
        allowed_parents: &PARENTS_TSG,
    },
    Ga100ClassPolicy {
        class: class_id::FERMI_VASPACE_A,
        param_bytes: NV_VASPACE_ALLOC_PARAMS_BYTES,
        params_required: true,
        route: Ga100RouteKind::GspOnlyTracked,
        allowed_parents: &PARENTS_DEVICE_OR_SUBDEV,
    },
    Ga100ClassPolicy {
        class: class_id::KEPLER_CHANNEL_GROUP_A,
        param_bytes: NV_CHANNEL_GROUP_ALLOC_PARAMS_BYTES,
        params_required: true,
        route: Ga100RouteKind::GspOnlyTracked,
        allowed_parents: &PARENTS_DEVICE,
    },
    Ga100ClassPolicy {
        class: class_id::AMPERE_USERMODE_A,
        param_bytes: 0,
        params_required: false,
        route: Ga100RouteKind::MirrorLocalAndGsp,
        allowed_parents: &PARENTS_SUBDEV,
    },
    Ga100ClassPolicy {
        class: class_id::AMPERE_CHANNEL_GPFIFO_A,
        param_bytes: NV_CHANNEL_ALLOC_PARAMS_BYTES,
        params_required: true,
        route: Ga100RouteKind::GspOnlyTracked,
        allowed_parents: &PARENTS_DEVICE_OR_TSG,
    },
    Ga100ClassPolicy {
        class: class_id::AMPERE_DMA_COPY_A,
        param_bytes: 8,
        params_required: false,
        route: Ga100RouteKind::GspOnlyTracked,
        allowed_parents: &PARENTS_GA100_CHANNEL,
    },
    Ga100ClassPolicy {
        class: class_id::AMPERE_COMPUTE_A,
        param_bytes: 16,
        params_required: false,
        route: Ga100RouteKind::GspOnlyTracked,
        allowed_parents: &PARENTS_GA100_CHANNEL,
    },
];

/// Looks up the GA100 admission policy for `h_class`.
pub fn ga100_class_policy(h_class: u32) -> Option<&'static Ga100ClassPolicy> {
    let mut i = 0;
    while i < GA100_CLASS_TABLE.len() {
        if GA100_CLASS_TABLE[i].class == h_class {
            return Some(&GA100_CLASS_TABLE[i]);
        }
        i += 1;
    }
    None
}

/// Returns `true` for GA100 compute, copy-engine, GPFIFO, TSG, context-share, usermode,
/// and VASpace classes (`0xc6c0`, `0xc6b5`, `0xc56f`, `0xc561`, `0xa06c`, `0x90f1`, `0x9067`).
pub const fn is_ga100_cuda_class(h_class: u32) -> bool {
    matches!(
        h_class,
        class_id::AMPERE_COMPUTE_A
            | class_id::AMPERE_DMA_COPY_A
            | class_id::AMPERE_CHANNEL_GPFIFO_A
            | class_id::AMPERE_USERMODE_A
            | class_id::KEPLER_CHANNEL_GROUP_A
            | class_id::FERMI_VASPACE_A
            | class_id::FERMI_CONTEXT_SHARE_A
    )
}

/// Returns `true` for Turing-Blackwell GPFIFO channel classes handled on GSP-RM.
pub const fn is_gsp_gpfifo_channel_class(h_class: u32) -> bool {
    matches!(h_class, 0xc36f | 0xc46f | 0xc56f | 0xc86f | 0xc96f | 0xca6f)
}

/// Returns `true` when `parent_class` is an allowed parent for `h_class` on GA100.
pub fn ga100_parent_allowed(h_class: u32, parent_class: u32) -> bool {
    let Some(policy) = ga100_class_policy(h_class) else {
        return false;
    };
    let mut i = 0;
    while i < policy.allowed_parents.len() {
        if policy.allowed_parents[i] == parent_class {
            return true;
        }
        i += 1;
    }
    false
}

/// Returns `(bar0_offset, bytes)` for `AMPERE_USERMODE_A` (`0xc561`).
pub const fn ga100_usermode_doorbell_bar0() -> (u64, u64) {
    (GA100_USERMODE_BAR0_OFFSET, GA100_USERMODE_BAR0_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_enum_and_ctrl_constants_match_580_headers() {
        assert_eq!(func_580::ALLOC_MEMORY, 4);
        assert_eq!(func_580::MAP_MEMORY, 7);
        assert_eq!(func_580::ALLOC_VIDMEM, 12);
        assert_eq!(func_580::UNMAP_MEMORY, 13);
        assert_eq!(func_580::MAP_MEMORY_DMA, 14);
        assert_eq!(func_580::UNMAP_MEMORY_DMA, 15);
        assert_eq!(func_580::DMA_FILL_PTE_MEM, 27);
        assert_eq!(func_580::SET_PAGE_DIRECTORY, 54);
        assert_eq!(func_580::UPDATE_BAR_PDE, 70);
        assert_eq!(func_580::CONTINUATION_RECORD, 71);
        assert_eq!(func_580::GSP_RM_CONTROL, 76);
        assert_eq!(func_580::UNSET_PAGE_DIRECTORY, 79);
        assert_eq!(func_580::GSP_RM_ALLOC, 103);
        assert_eq!(func_580::INVALIDATE_TLB, 200);
        assert_eq!(ctrl_cmd::DMA_SET_PAGE_DIRECTORY, 0x0080_1813);
        assert_eq!(ctrl_cmd::DMA_UNSET_PAGE_DIRECTORY, 0x0080_1814);
        assert_eq!(ctrl_cmd::STOP_CHANNEL, 0xa06f_0112);
        assert_eq!(MAX_INLINE_PTES_PER_RPC, 8175);
    }

    #[test]
    fn channel_alloc_scrub_drops_every_kernel_owned_field() {
        let mut user = [0xa5u8; NV_CHANNEL_ALLOC_PARAMS_BYTES];
        // Attacker-chosen mthdbufMem (base, size, SYSMEM) and hPhysChannelGroup.
        wr_u64(&mut user, 0xd8, 0xdead_b000);
        wr_u64(&mut user, 0xe0, 0x1000);
        wr_u32(&mut user, 0xe8, ADDR_SYSMEM);
        wr_u32(&mut user, 0xf0, 0xcafe_0001);
        let mut out = [0x5au8; NV_CHANNEL_ALLOC_PARAMS_BYTES];
        assert!(scrub_channel_alloc_params(&mut out, &user));
        for (i, b) in out.iter().enumerate() {
            if i < CHANNEL_ALLOC_KERNEL_OWNED_START && !(0x84..0x88).contains(&i) {
                assert_eq!(*b, 0xa5, "user byte {i:#x} must be kept");
            } else {
                assert_eq!(*b, 0, "kernel-owned byte {i:#x} must be zero");
            }
        }
        assert_eq!(rd_u64(&out, 0xd8), 0);
        assert_eq!(rd_u32(&out, 0xf0), 0);
        assert_eq!(rd_u32(&out, 0xf4), 0);
        // Short buffers are refused and leave dst untouched.
        let mut short = [0x77u8; 0x100];
        assert!(!scrub_channel_alloc_params(&mut short, &user));
        assert!(short.iter().all(|&b| b == 0x77));
    }

    /// The notifier fields per ABI, read off `alloc_channel.h` and kept apart from
    /// `ChannelAllocLayout` so a wrong table entry fails here too: `(layout, hObjectEccError,
    /// internalFlags, errorNotifierMem, eccErrorNotifierMem, block size)`.
    fn notifier_abis() -> [(ChannelAllocLayout, usize, usize, usize, usize, usize); 2] {
        [
            (ChannelAllocLayout::R580, 0x8c, 0xf4, 0xf8, 0x110, 0x170),
            (ChannelAllocLayout::R615, 0x94, 0xfc, 0x100, 0x118, 0x178),
        ]
    }

    /// `after` equals `before` everywhere outside the `(offset, len)` ranges of `written`.
    fn assert_unchanged_outside(
        before: &[u8],
        after: &[u8],
        written: &[(usize, usize)],
        what: &str,
        layout: &ChannelAllocLayout,
    ) {
        let abi = if *layout == ChannelAllocLayout::R615 { 615 } else { 580 };
        assert_eq!(before.len(), after.len(), "{what} abi {abi}: length");
        for i in 0..before.len() {
            if written.iter().any(|&(off, len)| (off..off + len).contains(&i)) {
                continue;
            }
            assert_eq!(
                after[i], before[i],
                "{what} abi {abi}: byte {i:#x} outside the notifier fields changed"
            );
        }
    }

    #[test]
    fn channel_alloc_notifier_offsets_match_alloc_channel_h() {
        // NV_CHANNEL_ALLOC_PARAMS with NV_MAX_SUBDEVICES = 8 (580.178.04): hUserdMemory[8]@0x20,
        // userdOffset[8]@0x40, engineType@0x80, cid@0x84, subDeviceId@0x88, hObjectEccError@0x8c,
        // four 24-byte NV_MEMORY_DESC_PARAMS from 0x90, hPhysChannelGroup@0xf0,
        // internalFlags@0xf4, errorNotifierMem@0xf8, eccErrorNotifierMem@0x110, ProcessID@0x128.
        // 615.71.09 inserts hHandleVASpace@0x20 and shifts the rest by 4 (hUserdMemory) or 8:
        // hObjectEccError@0x94, the memdescs from 0x98, hPhysChannelGroup@0xf8,
        // internalFlags@0xfc, errorNotifierMem@0x100, eccErrorNotifierMem@0x118, ProcessID@0x130.
        assert_eq!(CHANNEL_ALLOC_H_OBJECT_ERROR_OFF, 0x00);
        assert_eq!(CHANNEL_ALLOC_KERNEL_OWNED_START + 4 * 24, 0xf0);
        assert_eq!(CHANNEL_ALLOC_615_KERNEL_OWNED_START + 4 * 24, 0xf8);
        for (layout, h_ecc, iflags, err_mem, ecc_mem, size) in notifier_abis() {
            assert_eq!(layout.size, size);
            assert_eq!(ChannelNotifier::Error.offsets(&layout), (0x00, err_mem));
            assert_eq!(ChannelNotifier::EccError.offsets(&layout), (h_ecc, ecc_mem));
            assert_eq!(layout.internal_flags, iflags);
            assert_eq!(layout.h_phys_channel_group + 4, iflags);
            assert_eq!(iflags + 4, err_mem);
            assert_eq!(err_mem + 24, ecc_mem);
            assert_eq!(ecc_mem + 24, layout.process_id);
        }
        assert_eq!(ChannelNotifier::Error.type_shift(), 2);
        assert_eq!(ChannelNotifier::EccError.type_shift(), 4);
        assert_eq!(
            (INTERNALFLAGS_PRIVILEGE_USER, INTERNALFLAGS_PRIVILEGE_ADMIN, INTERNALFLAGS_PRIVILEGE_KERNEL),
            (0, 1, 2)
        );
        assert_eq!(channel_internal_flags(INTERNALFLAGS_PRIVILEGE_KERNEL, 1, 1), 0x16);
        assert_eq!(channel_internal_flags(INTERNALFLAGS_PRIVILEGE_ADMIN, 3, 1), 0x1d);
        assert_eq!(channel_internal_flags(0xff, 0xff, 0xff), 0x3f);
        assert_eq!((ERROR_NOTIFIER_TYPE_NONE, ERROR_NOTIFIER_TYPE_MEMORY), (1, 3));
        assert_eq!(NV_NOTIFICATION_BYTES, 16);
        assert_eq!(NV_CHANNELGPFIFO_NOTIFICATION_TYPE_ERROR, 0);
        assert_eq!(RC_NOTIFIER_STATUS, 0xffff);
        assert_eq!(RC_NOTIFIER_SCOPE_TSG, 1);
        assert_eq!(ROBUST_CHANNEL_FAST_PATH_ERROR, 141);
    }

    #[test]
    fn clear_channel_alloc_notifier_withdraws_one_slot_only() {
        assert_eq!(internal_flags_notifier_type(1 | (3 << 2) | (1 << 4), ChannelNotifier::Error), 3);
        assert_eq!(internal_flags_notifier_type(1 | (3 << 2) | (1 << 4), ChannelNotifier::EccError), 1);
        assert_eq!(internal_flags_notifier_type(0, ChannelNotifier::Error), 0);
        for (layout, h_ecc, iflags_off, err_mem, ecc_mem, size) in notifier_abis() {
            // Every other byte is 0x5a, so a write outside the slot's own fields shows.
            let mut full = [0x5au8; NV_CHANNEL_ALLOC_PARAMS_615_BYTES];
            let buf = &mut full[..size];
            wr_u32(buf, 0x00, 0x5c00_0010);
            wr_u32(buf, h_ecc, 0x5c00_0011);
            write_mem_desc(buf, err_mem, 0x1_2345_6000, 0x1000, ADDR_SYSMEM, CACHE_CACHED);
            write_mem_desc(buf, ecc_mem, 0x8000_0000, 0x2000, ADDR_FBMEM, CACHE_WRITECOMBINED);
            // PRIVILEGE_ADMIN | ERROR_NOTIFIER_TYPE_MEMORY | ECC_ERROR_NOTIFIER_TYPE_MEMORY.
            let iflags = 1 | (ERROR_NOTIFIER_TYPE_MEMORY << 2) | (ERROR_NOTIFIER_TYPE_MEMORY << 4);
            wr_u32(buf, iflags_off, iflags);
            assert_eq!(channel_alloc_notifier_type(buf, &layout, ChannelNotifier::Error), 3);
            assert_eq!(channel_alloc_notifier_type(buf, &layout, ChannelNotifier::EccError), 3);
            let mut before = [0u8; NV_CHANNEL_ALLOC_PARAMS_615_BYTES];
            before[..size].copy_from_slice(buf);

            clear_channel_alloc_notifier(buf, &layout, ChannelNotifier::Error);
            assert_eq!(rd_u32(buf, 0x00), 0);
            assert!(buf[err_mem..err_mem + 24].iter().all(|&b| b == 0));
            assert_eq!(rd_u32(buf, iflags_off), 1 | (1 << 2) | (3 << 4));
            assert_eq!(channel_alloc_notifier_type(buf, &layout, ChannelNotifier::Error), 1);
            // The ECC slot and every field around the notifiers (cid, mthdbufMem,
            // hPhysChannelGroup, ProcessID) are untouched.
            let err_fields = [(0x00, 4), (err_mem, 24), (iflags_off, 4)];
            assert_unchanged_outside(&before[..size], buf, &err_fields, "clear Error", &layout);

            clear_channel_alloc_notifier(buf, &layout, ChannelNotifier::EccError);
            assert_eq!(rd_u32(buf, h_ecc), 0);
            assert!(buf[ecc_mem..ecc_mem + 24].iter().all(|&b| b == 0));
            assert_eq!(rd_u32(buf, iflags_off), 1 | (1 << 2) | (1 << 4));
            let both = [(0x00, 4), (h_ecc, 4), (err_mem, 24), (ecc_mem, 24), (iflags_off, 4)];
            assert_unchanged_outside(&before[..size], buf, &both, "clear both", &layout);
            // Clearing again is idempotent.
            clear_channel_alloc_notifier(buf, &layout, ChannelNotifier::Error);
            assert_eq!(rd_u32(buf, iflags_off), 1 | (1 << 2) | (1 << 4));
        }
    }

    #[test]
    fn sent_channel_notifiers_read_the_abi_offsets() {
        for (layout, _, iflags_off, err_mem, _, size) in notifier_abis() {
            let mut full = [0x5au8; NV_CHANNEL_ALLOC_PARAMS_615_BYTES];
            let buf = &mut full[..size];
            wr_u32(buf, iflags_off, 0x1d);
            write_mem_desc(buf, err_mem, 0x1_2345_6000, 0x1000, ADDR_SYSMEM, CACHE_CACHED);
            assert_eq!(
                SentChannelNotifiers::read(buf, &layout),
                SentChannelNotifiers {
                    internal_flags: 0x1d,
                    err_base: 0x1_2345_6000,
                    err_size: 0x1000,
                    err_aspace: ADDR_SYSMEM,
                }
            );
        }
    }

    #[test]
    fn notifier_mem_desc_clamps_sysmem_to_its_page() {
        // libcuda's notifier: a page-aligned 4 KiB NVOS32_TYPE_NOTIFIER sysmem object.
        assert_eq!(
            notifier_mem_desc(Some((0x1_2345_6000, 0x1000, ADDR_SYSMEM, CACHE_CACHED))),
            Some((0x1_2345_6000, 0x1000, ADDR_SYSMEM, CACHE_CACHED))
        );
        // A larger sysmem object is clamped to the page that holds its start.
        assert_eq!(
            notifier_mem_desc(Some((0x1_2345_6f00, 0x4000, ADDR_SYSMEM, CACHE_CACHED))),
            Some((0x1_2345_6f00, 0x100, ADDR_SYSMEM, CACHE_CACHED))
        );
        // FBMEM is contiguous and forwarded as resolved.
        assert_eq!(
            notifier_mem_desc(Some((0x8000_0000, 0x3000, ADDR_FBMEM, CACHE_WRITECOMBINED))),
            Some((0x8000_0000, 0x3000, ADDR_FBMEM, CACHE_WRITECOMBINED))
        );
        // Less than one NvNotification, another aperture, or no notifier: nothing forwarded.
        assert_eq!(notifier_mem_desc(Some((0x1_2345_6ff8, 0x100, ADDR_SYSMEM, 0))), None);
        assert_eq!(notifier_mem_desc(Some((0x8000_0000, 8, ADDR_FBMEM, 0))), None);
        assert_eq!(notifier_mem_desc(Some((0x1000, 0x1000, 0, 0))), None);
        assert_eq!(notifier_mem_desc(None), None);
    }

    #[test]
    fn notifier_slots_forward_sysmem_only_when_allowed() {
        use NotifierAperture::{Absent, Fbmem, Sysmem};
        let sys = Some((0x1_2345_6000, 0x1000, ADDR_SYSMEM, CACHE_CACHED));
        let fb = Some((0x8000_0000, 0x1000, ADDR_FBMEM, CACHE_WRITECOMBINED));
        assert_eq!(NotifierAperture::of(sys), Sysmem);
        assert_eq!(NotifierAperture::of(fb), Fbmem);
        assert_eq!(NotifierAperture::of(None), Absent);
        assert_eq!(NotifierAperture::of(Some((0x1000, 0x1000, 0, 0))), Absent);

        // libcuda's channel: one SYSMEM error notifier, no ECC notifier.
        let with_chid = NotifierSlots::plan(Sysmem, Absent, true, true);
        assert_eq!(with_chid, NotifierSlots { err: true, ecc: false });
        assert!(with_chid.sysmem_on_gsp(Sysmem, Absent));
        // GSP-RM picks the ChID (or registration failed): the SYSMEM notifier stays off GSP.
        let bare = NotifierSlots::plan(Sysmem, Absent, false, false);
        assert_eq!(bare, NotifierSlots { err: false, ecc: false });
        assert!(!bare.sysmem_on_gsp(Sysmem, Absent));
        // FBMEM always rides along and never makes the token CPU-only.
        let mixed = NotifierSlots::plan(Fbmem, Sysmem, false, false);
        assert_eq!(mixed, NotifierSlots { err: true, ecc: false });
        assert!(!mixed.sysmem_on_gsp(Fbmem, Sysmem));
        let mixed = NotifierSlots::plan(Fbmem, Sysmem, true, true);
        assert_eq!(mixed, NotifierSlots { err: true, ecc: true });
        assert!(mixed.sysmem_on_gsp(Fbmem, Sysmem));
        // Per-slot permission: a refused ECC registration withdraws only that slot.
        let one = NotifierSlots::plan(Sysmem, Sysmem, true, false);
        assert_eq!(one, NotifierSlots { err: true, ecc: false });
        assert!(one.sysmem_on_gsp(Sysmem, Sysmem));
        // Nothing to forward.
        let none = NotifierSlots::plan(Absent, Absent, true, true);
        assert_eq!(none, NotifierSlots { err: false, ecc: false });
        assert!(!none.sysmem_on_gsp(Absent, Absent));
    }

    /// Whether GSP-RM holds a channel's error notifier: the `err` slot of the attempt that
    /// allocated the channel, as `gsp_exec_channel_alloc` records it (`FLAG_ERR_NOTIF_ON_GSP`).
    #[test]
    fn the_allocating_attempt_tells_whether_gsp_rm_holds_the_error_notifier() {
        use crate::rmapi::cpu_rm_fast_ctrl::ChannelAllocAttempt::{
            self, First, FreshChid, GspPicked, SameChidWithoutSysmemNotifier,
        };
        use NotifierAperture::{Absent, Fbmem, Sysmem};
        let err_on_gsp = |err, sysmem_err, attempt: ChannelAllocAttempt| {
            let with_sysmem = NotifierSlots::plan(err, Absent, sysmem_err, false);
            let without_sysmem = NotifierSlots::plan(err, Absent, false, false);
            NotifierSlots::sent(attempt.sysmem_notifier(), with_sysmem, without_sysmem).err
        };
        // GA100 at defaults: SYSMEM notifier registered with a CPU-owned ChID, first attempt.
        assert!(err_on_gsp(Sysmem, true, First));
        // ...and a fresh ChID after a collision keeps it.
        assert!(err_on_gsp(Sysmem, true, FreshChid));
        // GSP-RM refused the descriptor, or picked the ChID: the notifier stays off GSP.
        assert!(!err_on_gsp(Sysmem, true, SameChidWithoutSysmemNotifier));
        assert!(!err_on_gsp(Sysmem, true, GspPicked));
        // GB202 (no CPU-owned ChID) or a refused registration: never on GSP, whatever the attempt.
        for attempt in [First, SameChidWithoutSysmemNotifier, FreshChid, GspPicked] {
            assert!(!err_on_gsp(Sysmem, false, attempt));
            // FBMEM always rides along; an absent notifier never does.
            assert!(err_on_gsp(Fbmem, false, attempt));
            assert!(err_on_gsp(Fbmem, true, attempt));
            assert!(!err_on_gsp(Absent, true, attempt));
        }
        // The attempt's own slots are the ones the send loop forwards.
        let with_sysmem = NotifierSlots { err: true, ecc: true };
        let without_sysmem = NotifierSlots { err: false, ecc: true };
        assert_eq!(NotifierSlots::sent(true, with_sysmem, without_sysmem), with_sysmem);
        assert_eq!(NotifierSlots::sent(false, with_sysmem, without_sysmem), without_sysmem);
    }

    /// The attempts that arm their GPU for `rc_notifier_cpu_write=2` (`RcAutoGpus`): those that
    /// give GSP-RM a channel whose SYSMEM error notifier it does not hold.
    #[test]
    fn an_attempt_leaving_a_sysmem_error_notifier_off_gsp_is_told_apart() {
        use NotifierAperture::{Absent, Fbmem, Sysmem};
        // GB202: no CPU-owned ChID, so the SYSMEM notifier is never planned on GSP.
        assert!(NotifierSlots::plan(Sysmem, Absent, false, false).leaves_sysmem_err_off_gsp(Sysmem));
        // GA100 at defaults: planned and sent; an attempt that withdraws it leaves it off GSP.
        let with_sysmem = NotifierSlots::plan(Sysmem, Sysmem, true, true);
        let without_sysmem = NotifierSlots::plan(Sysmem, Sysmem, false, false);
        assert!(!with_sysmem.leaves_sysmem_err_off_gsp(Sysmem));
        assert!(without_sysmem.leaves_sysmem_err_off_gsp(Sysmem));
        // Only the error notifier counts (the CPU writer fills entry 0 of hObjectError).
        let ecc_only = NotifierSlots::plan(Sysmem, Sysmem, true, false);
        assert!(!ecc_only.leaves_sysmem_err_off_gsp(Sysmem));
        // FBMEM is always on GSP; an absent notifier needs no write.
        assert!(!NotifierSlots::plan(Fbmem, Absent, false, false).leaves_sysmem_err_off_gsp(Fbmem));
        assert!(!NotifierSlots { err: false, ecc: false }.leaves_sysmem_err_off_gsp(Fbmem));
        assert!(!NotifierSlots::plan(Absent, Absent, false, false).leaves_sysmem_err_off_gsp(Absent));
    }

    #[test]
    fn set_channel_alloc_notifier_switches_a_slot_both_ways() {
        let err = (0x5c00_0010u32, (0x1_2345_6000u64, 0x1000u64, ADDR_SYSMEM, CACHE_CACHED));
        let ecc = (0x5c00_0011u32, (0x8000_0000u64, 0x2000u64, ADDR_FBMEM, CACHE_WRITECOMBINED));
        for (layout, h_ecc, iflags_off, err_mem, ecc_mem, size) in notifier_abis() {
            // Every other byte is 0x5a, so a write outside the slots' own fields shows.
            let mut full = [0x5au8; NV_CHANNEL_ALLOC_PARAMS_615_BYTES];
            let buf = &mut full[..size];
            // PRIVILEGE_ADMIN plus both slots forwarded.
            wr_u32(buf, iflags_off, 1);
            let mut before = [0u8; NV_CHANNEL_ALLOC_PARAMS_615_BYTES];
            before[..size].copy_from_slice(buf);
            set_channel_alloc_notifier(buf, &layout, ChannelNotifier::Error, Some(err));
            set_channel_alloc_notifier(buf, &layout, ChannelNotifier::EccError, Some(ecc));
            assert_eq!(rd_u32(buf, iflags_off), 1 | (3 << 2) | (3 << 4));
            assert_eq!(rd_u32(buf, 0x00), 0x5c00_0010);
            assert_eq!(rd_u64(buf, err_mem), 0x1_2345_6000);
            assert_eq!(rd_u64(buf, err_mem + 0x08), 0x1000);
            assert_eq!(rd_u32(buf, err_mem + 0x10), ADDR_SYSMEM);
            assert_eq!(rd_u32(buf, err_mem + 0x14), CACHE_CACHED);
            assert_eq!(rd_u32(buf, h_ecc), 0x5c00_0011);
            assert_eq!(rd_u64(buf, ecc_mem), 0x8000_0000);
            assert_eq!(rd_u64(buf, ecc_mem + 0x08), 0x2000);
            assert_eq!(rd_u32(buf, ecc_mem + 0x10), ADDR_FBMEM);
            assert_eq!(rd_u32(buf, ecc_mem + 0x14), CACHE_WRITECOMBINED);
            let both = [(0x00, 4), (h_ecc, 4), (err_mem, 24), (ecc_mem, 24), (iflags_off, 4)];
            assert_unchanged_outside(&before[..size], buf, &both, "set both", &layout);
            let mut forwarded = [0u8; NV_CHANNEL_ALLOC_PARAMS_615_BYTES];
            forwarded[..size].copy_from_slice(buf);

            // Withdraw the SYSMEM error slot for one attempt; the ECC slot is untouched.
            set_channel_alloc_notifier(buf, &layout, ChannelNotifier::Error, None);
            assert_eq!(rd_u32(buf, 0x00), 0);
            assert!(buf[err_mem..err_mem + 24].iter().all(|&b| b == 0));
            assert_eq!(rd_u32(buf, iflags_off), 1 | (1 << 2) | (3 << 4));
            assert_eq!(buf[h_ecc..h_ecc + 4], forwarded[h_ecc..h_ecc + 4]);
            assert_eq!(buf[ecc_mem..ecc_mem + 24], forwarded[ecc_mem..ecc_mem + 24]);
            assert_unchanged_outside(&before[..size], buf, &both, "withdraw Error", &layout);

            // A later attempt forwards it again: the block is exactly as first sent.
            set_channel_alloc_notifier(buf, &layout, ChannelNotifier::Error, Some(err));
            assert_eq!(buf[..], forwarded[..size]);
        }
    }

    #[test]
    fn alloc_memory_v13_01_roundtrip_and_pfn_layout() {
        let pages = [
            0x0000_0001_0000_2000u64,
            0x0000_0002_3456_7000u64,
            0x0000_0008_9abc_d000u64,
        ];
        let hdr = AllocMemoryV1301::for_host_sysmem(
            0xc1d0_0001,
            0x0001_0001,
            0x0002_0007,
            0x4000_1010,
            0x3000,
            3,
        );
        let mut buf = [0xaau8; 128];
        let n = hdr.encode(&pages, &mut buf).unwrap();
        assert_eq!(n, ALLOC_MEMORY_V13_01_FIXED_BYTES + 24);
        assert_eq!(rd_u32(&buf, 0x00), 0xc1d0_0001);
        assert_eq!(rd_u32(&buf, 0x04), 0x0001_0001);
        assert_eq!(rd_u32(&buf, 0x08), 0x0002_0007);
        assert_eq!(rd_u32(&buf, 0x0c), class_id::MEMORY_LIST_SYSTEM);
        assert_eq!(rd_u32(&buf, 0x10), 0x4000_1010);
        assert_eq!(rd_u32(&buf, 0x14), 0);
        assert_eq!(rd_u32(&buf, 0x18), 0);
        assert_eq!(rd_u64(&buf, 0x20), 0x3000);
        assert_eq!(rd_u32(&buf, 0x28), 3);
        // pteDesc at +0x30: idr=0 (bits 1:0), length=3 (bits 31:16)
        assert_eq!(rd_u32(&buf, 0x30), 3u32 << 16);
        assert_eq!(rd_u32(&buf, 0x34), 0);
        assert_eq!(rd_u64(&buf, 0x38), 0x0000_0000_0010_0002);
        assert_eq!(rd_u64(&buf, 0x40), 0x0000_0000_0023_4567);
        assert_eq!(rd_u64(&buf, 0x48), 0x0000_0000_0089_abcd);

        let (dec, count) = AllocMemoryV1301::decode(&buf[..n]).unwrap();
        assert_eq!(dec, hdr);
        assert_eq!(count, 3);
        assert_eq!(AllocMemoryV1301::read_pte_phys(&buf[..n], 0), Some(pages[0]));
        assert_eq!(AllocMemoryV1301::read_pte_phys(&buf[..n], 2), Some(pages[2]));
        assert_eq!(AllocMemoryV1301::read_pte_phys(&buf[..n], 3), None);
    }

    #[test]
    fn continuation_chunking_matches_max_rpc_size() {
        let max_single = AllocMemoryV1301::encoded_len(MAX_INLINE_PTES_PER_RPC).unwrap();
        assert!(max_single <= MAX_CONTINUATION_CHUNK_BYTES);
        assert_eq!(continuation_chunks_needed(max_single), 0);

        let over_one = AllocMemoryV1301::encoded_len(MAX_INLINE_PTES_PER_RPC + 1).unwrap();
        assert_eq!(continuation_chunks_needed(over_one), 1);
        let (off0, len0) = continuation_slice(over_one, 0).unwrap();
        let (off1, len1) = continuation_slice(over_one, 1).unwrap();
        assert_eq!(off0, 0);
        assert_eq!(len0, MAX_CONTINUATION_CHUNK_BYTES);
        assert_eq!(off1, MAX_CONTINUATION_CHUNK_BYTES);
        assert_eq!(len0 + len1, over_one);
        assert_eq!(continuation_slice(over_one, 2), None);
    }

    #[test]
    fn os32_to_os02_flags_matches_580_conversion() {
        // Non-contiguous PCI cached sysmem with GPU cacheable + REGISTER_MEMDESC_TO_PHYS_RM
        let attr = (1u32 << 27) | (1u32 << 25) | (1u32 << 29);
        let attr2 = (1u32 << 2) | (1u32 << 31) | (2u32 << 21);
        let flags = os32_to_os02_flags(attr, attr2, 0).unwrap();
        assert_eq!((flags >> 4) & 0xf, 1); // NONCONTIGUOUS
        assert_eq!((flags >> 8) & 0xf, 0); // LOCATION_PCI
        assert_eq!((flags >> 12) & 0xf, 1); // COHERENCY_CACHED
        assert_eq!((flags >> 18) & 0x1, 1); // GPU_CACHEABLE_YES
        assert_eq!((flags >> 21) & 0x1, 1); // USER_READ_ONLY_YES
        assert_eq!((flags >> 27) & 0x1, 1); // REGISTER_MEMDESC_TO_PHYS_RM_TRUE
        assert_eq!((flags >> 30) & 0x3, 1); // MAPPING_NO_MAP

        // Read-only os32_flags with attr2 == 0 and independent attr2 bits (22:22, 23:23)
        let u_ro = os32_to_os02_flags(attr, 0, 0x0400_0000).unwrap();
        assert_eq!((u_ro >> 21) & 0x1, 1);
        assert_eq!((u_ro >> 22) & 0x1, 0);
        let d_ro = os32_to_os02_flags(attr, 0, 0x0800_0000).unwrap();
        assert_eq!((d_ro >> 21) & 0x1, 0);
        assert_eq!((d_ro >> 22) & 0x1, 1);
        // Adjacent bit 21 (512 MiB page size) must not clear PROTECTION_USER (bit 22)
        let u_ro_512m = os32_to_os02_flags(attr, (1u32 << 22) | (1u32 << 21), 0).unwrap();
        assert_eq!((u_ro_512m >> 21) & 0x1, 1);
        // PROTECTION_DEVICE is bit 23 independent of bit 24
        let d_ro_b23 = os32_to_os02_flags(attr, 1u32 << 23, 0).unwrap();
        assert_eq!((d_ro_b23 >> 22) & 0x1, 1);
        let no_d_ro_b24 = os32_to_os02_flags(attr, 1u32 << 24, 0).unwrap();
        assert_eq!((no_d_ro_b24 >> 22) & 0x1, 0);

        // Contiguous VIDMEM uncached
        let vid_attr = 2u32 << 27; // CONTIGUOUS, LOCATION_VIDMEM(0), UNCACHED(0)
        let vid_flags = os32_to_os02_flags(vid_attr, 0, 0).unwrap();
        assert_eq!((vid_flags >> 4) & 0xf, 0); // CONTIGUOUS
        assert_eq!((vid_flags >> 8) & 0xf, 2); // LOCATION_VIDMEM
        assert_eq!((vid_flags >> 30) & 0x3, 1); // MAPPING_NO_MAP
    }

    #[test]
    fn map_and_unmap_memory_codecs_match_580_offsets() {
        let req = MapMemoryV090B {
            client: 0xc1d0_0001,
            device: 0x0001_0001,
            memory: 0x0002_0005,
            offset: 0x1000,
            length: 0x20000,
            linear_address: 0x60_0000_1000,
            status: 0,
            flags: 0x010d_0000,
            bar1_offset: 0x0040_0000,
        };
        let mut buf = [0u8; MAP_MEMORY_V09_0B_BYTES];
        assert_eq!(req.encode(&mut buf).unwrap(), 0x38);
        assert_eq!(rd_u64(&buf, 0x30), 0x0040_0000);
        assert_eq!(MapMemoryV090B::decode(&buf).unwrap(), req);

        let unmap = UnmapMemoryV0300 {
            client: 0xc1d0_0001,
            device: 0x0001_0001,
            memory: 0x0002_0005,
            linear_address: 0x60_0000_1000,
            status: 0,
            flags: 0,
        };
        let mut ubuf = [0u8; UNMAP_MEMORY_V03_00_BYTES];
        assert_eq!(unmap.encode(&mut ubuf).unwrap(), 0x20);
        assert_eq!(UnmapMemoryV0300::decode(&ubuf).unwrap(), unmap);
    }

    #[test]
    fn map_and_unmap_memory_dma_user_to_rpc_conversion() {
        let mut nvos46 = [0u8; NVOS46_USER_BYTES];
        wr_u32(&mut nvos46, 0x00, 0xc1d0_0001);
        wr_u32(&mut nvos46, 0x04, 0x0001_0001);
        wr_u32(&mut nvos46, 0x08, 0x0003_0001);
        wr_u32(&mut nvos46, 0x0c, 0x0002_0001);
        wr_u64(&mut nvos46, 0x10, 0x2000);
        wr_u64(&mut nvos46, 0x18, 0x10000);
        wr_u32(&mut nvos46, 0x20, 0x3);
        wr_u64(&mut nvos46, 0x30, 0x7f00_0000_0000);
        let dma = MapMemoryDmaV0300::from_user_nvos46(&nvos46).unwrap();
        let mut rpc_buf = [0u8; MAP_MEMORY_DMA_V03_00_BYTES];
        assert_eq!(dma.encode(&mut rpc_buf).unwrap(), 0x38);
        assert_eq!(rd_u64(&rpc_buf, 0x28), 0x7f00_0000_0000);
        assert_eq!(MapMemoryDmaV0300::decode(&rpc_buf).unwrap(), dma);

        let mut nvos47 = [0u8; NVOS47_USER_BYTES];
        wr_u32(&mut nvos47, 0x00, 0xc1d0_0001);
        wr_u32(&mut nvos47, 0x04, 0x0001_0001);
        wr_u32(&mut nvos47, 0x08, 0x0003_0001);
        wr_u32(&mut nvos47, 0x0c, 0x0002_0001);
        wr_u32(&mut nvos47, 0x10, 0x1);
        wr_u64(&mut nvos47, 0x18, 0x7f00_0000_0000);
        let udma = UnmapMemoryDmaV0300::from_user_nvos47(&nvos47).unwrap();
        let mut urpc = [0u8; UNMAP_MEMORY_DMA_V03_00_BYTES];
        assert_eq!(udma.encode(&mut urpc).unwrap(), 0x28);
        assert_eq!(rd_u64(&urpc, 0x18), 0x7f00_0000_0000);
        assert_eq!(UnmapMemoryDmaV0300::decode(&urpc).unwrap(), udma);
    }

    #[test]
    fn set_and_unset_page_directory_and_tlb_and_bar_pde_roundtrip() {
        let params = SetPageDirectoryParams::for_uvm_vaspace(
            0x0000_0001_8000_0000,
            4,
            true,
            0x0009_0001,
            0,
        );
        assert_eq!(
            params.flags,
            set_page_dir_flags::APERTURE_SYSMEM_COH | set_page_dir_flags::ALL_CHANNELS_TRUE
        );
        let mut cbuf = [0u8; SET_PAGE_DIR_CTRL_BYTES];
        assert_eq!(params.encode(&mut cbuf).unwrap(), 0x20);
        assert_eq!(SetPageDirectoryParams::decode(&cbuf).unwrap(), params);

        let rpc_set = RpcSetPageDirectoryV1E05 {
            client: 0xc1d0_0001,
            device: 0x0001_0001,
            pasid: 0,
            params,
        };
        let mut sbuf = [0u8; RPC_SET_PAGE_DIR_V1E_05_BYTES];
        assert_eq!(rpc_set.encode(&mut sbuf).unwrap(), 0x30);
        // Verify 4-byte alignment padding at +0x0c before params at +0x10
        assert_eq!(rd_u32(&sbuf, 0x0c), 0);
        assert_eq!(rd_u64(&sbuf, 0x10), 0x0000_0001_8000_0000);
        assert_eq!(RpcSetPageDirectoryV1E05::decode(&sbuf).unwrap(), rpc_set);

        let unset_p = UnsetPageDirectoryParams::for_uvm_vaspace(0x0009_0001);
        let rpc_unset = RpcUnsetPageDirectoryV1E05 {
            client: 0xc1d0_0001,
            device: 0x0001_0001,
            params: unset_p,
        };
        let mut ubuf = [0u8; RPC_UNSET_PAGE_DIR_V1E_05_BYTES];
        assert_eq!(rpc_unset.encode(&mut ubuf).unwrap(), 0x10);
        assert_eq!(RpcUnsetPageDirectoryV1E05::decode(&ubuf).unwrap(), rpc_unset);

        let inv = RpcInvalidateTlbV2303 {
            pdb_address: 0x0000_0001_8000_0000,
            reg_val: 0x0000_0005,
        };
        let mut ibuf = [0u8; RPC_INVALIDATE_TLB_V23_03_BYTES];
        assert_eq!(inv.encode(&mut ibuf).unwrap(), 0x10);
        assert_eq!(RpcInvalidateTlbV2303::decode(&ibuf).unwrap(), inv);

        let bar = RpcUpdateBarPdeV1500 {
            bar_type: UpdateBarPdeType::Bar1,
            entry_value: 0x0000_0000_7fdf_700a,
            entry_level_shift: 47,
        };
        let mut bbuf = [0u8; RPC_UPDATE_BAR_PDE_V15_00_BYTES];
        assert_eq!(bar.encode(&mut bbuf).unwrap(), 0x18);
        assert_eq!(RpcUpdateBarPdeV1500::decode(&bbuf).unwrap(), bar);
    }

    #[test]
    fn ga100_class_admission_matches_resources_and_580_hierarchy() {
        let required_ga100 = [
            (class_id::AMPERE_COMPUTE_A, 16, false, class_id::AMPERE_CHANNEL_GPFIFO_A),
            (class_id::AMPERE_DMA_COPY_A, 8, false, class_id::AMPERE_CHANNEL_GPFIFO_A),
            (class_id::AMPERE_CHANNEL_GPFIFO_A, 368, true, class_id::KEPLER_CHANNEL_GROUP_A),
            (class_id::AMPERE_USERMODE_A, 0, false, class_id::SUBDEVICE),
            (class_id::KEPLER_CHANNEL_GROUP_A, 20, true, class_id::DEVICE),
            (class_id::FERMI_VASPACE_A, 56, true, class_id::DEVICE),
            (class_id::FERMI_CONTEXT_SHARE_A, 12, true, class_id::KEPLER_CHANNEL_GROUP_A),
        ];
        for &(cls, expected_sz, expected_req, valid_parent) in &required_ga100 {
            assert!(is_ga100_cuda_class(cls), "class 0x{cls:x} must be admitted");
            let pol = ga100_class_policy(cls).expect("policy exists");
            assert_eq!(pol.param_bytes, expected_sz, "param size for 0x{cls:x}");
            assert_eq!(pol.params_required, expected_req, "required for 0x{cls:x}");
            assert!(
                ga100_parent_allowed(cls, valid_parent),
                "parent 0x{valid_parent:x} allowed for 0x{cls:x}"
            );
            // Cross-check against crate::resources table so prepare() matches exactly!
            let res_sz = crate::resources::parameter_size(cls, true).unwrap();
            assert_eq!(res_sz as usize, expected_sz, "resources.rs mismatch for 0x{cls:x}");
        }
        assert_eq!(ga100_usermode_doorbell_bar0(), (0x00bb_0000, 0x1_0000));
        assert_eq!(
            ga100_class_policy(class_id::MEMORY_SYSTEM).unwrap().route,
            Ga100RouteKind::LocalPagesThenGspAllocMemory
        );
        assert_eq!(
            ga100_class_policy(class_id::MEMORY_OS_DESCRIPTOR).unwrap().route,
            Ga100RouteKind::LocalPagesThenGspAllocMemory
        );
        assert_eq!(
            ga100_class_policy(class_id::MEMORY_LOCAL_USER).unwrap().route,
            Ga100RouteKind::GspOnlyTracked
        );
        assert!(is_gsp_gpfifo_channel_class(class_id::AMPERE_CHANNEL_GPFIFO_A));
        assert!(!ga100_parent_allowed(class_id::AMPERE_COMPUTE_A, class_id::DEVICE));
    }

    #[test]
    fn channel_mem_desc_and_tsg_fault_buf_encoder_match_580_abi() {
        let mut md = [0u8; 24];
        write_mem_desc(&mut md, 0, 0x1_2345_0000, 0x1000, ADDR_SYSMEM, CACHE_CACHED);
        assert_eq!(rd_u64(&md, 0x00), 0x1_2345_0000);
        assert_eq!(rd_u64(&md, 0x08), 0x1000);
        assert_eq!(rd_u32(&md, 0x10), ADDR_SYSMEM);
        assert_eq!(rd_u32(&md, 0x14), CACHE_CACHED);

        let mut tsg = [0u8; TSG_PROMOTE_FAULT_BUF_BYTES];
        encode_tsg_promote_fault_bufs(&[0x2_0000_0000, 0x2_0001_0000], 0x2000, &mut tsg);
        // NV2080_CTRL_INTERNAL_MEMDESC_INFO: base@0, size@8, alignment@16, addrSpace@24, cache@28
        assert_eq!(rd_u64(&tsg, 0x00), 0x2_0000_0000);
        assert_eq!(rd_u64(&tsg, 0x08), 0x2000);
        assert_eq!(rd_u64(&tsg, 0x10), 1);
        assert_eq!(rd_u32(&tsg, 0x18), ADDR_SYSMEM);
        assert_eq!(rd_u32(&tsg, 0x1c), CACHE_CACHED);
        assert_eq!(rd_u64(&tsg, 0x20), 0x2_0001_0000);
        assert_eq!(rd_u64(&tsg, 0x28), 0x2000);
        assert_eq!(rd_u64(&tsg, 0x30), 1);
        assert_eq!(rd_u32(&tsg, 0x38), ADDR_SYSMEM);
        assert_eq!(rd_u32(&tsg, 0x3c), CACHE_CACHED);
        assert_eq!(rd_u32(&tsg, 0x50), 2);

        encode_tsg_promote_fault_bufs_with_attrs(
            &[0x0040_0000, 0x1_8000_0000],
            &[ADDR_FBMEM, ADDR_SYSMEM],
            &[CACHE_WRITECOMBINED, CACHE_CACHED],
            0x2000,
            &mut tsg,
        );
        assert_eq!(rd_u64(&tsg, 0x00), 0x0040_0000);
        assert_eq!(rd_u32(&tsg, 0x18), ADDR_FBMEM);
        assert_eq!(rd_u32(&tsg, 0x1c), CACHE_WRITECOMBINED);
        assert_eq!(rd_u64(&tsg, 0x20), 0x1_8000_0000);
        assert_eq!(rd_u32(&tsg, 0x38), ADDR_SYSMEM);
        assert_eq!(rd_u32(&tsg, 0x3c), CACHE_CACHED);
        assert_eq!(rd_u32(&tsg, 0x50), 2);
    }

    #[test]
    fn ga100_mmio_invalidate_tlb_reg_bits_and_polling() {
        use crate::gpu::registers::RegisterIo;

        assert_eq!(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE, 0x00b8_30b0);
        assert_eq!(MMU_INVALIDATE_BAR1_HUBTLB, 0x8000_0047);
        assert_eq!(MMU_INVALIDATE_ALL_TLB, 0x8000_0043);
        assert_eq!(ga100_mmio_tlb_reg_val(0x8000_0003), 0x8000_0043);
        assert_eq!(ga100_mmio_tlb_reg_val(0x8000_0007), 0x8000_0047);
        assert_eq!(ga100_mmio_tlb_reg_val(0), 0x8000_0043);

        struct MockTlbHost {
            last_write: Option<(u32, u32)>,
            reads: &'static [u32],
            read_idx: usize,
            delays: u32,
        }
        impl RegisterIo for MockTlbHost {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                assert_eq!(offset, NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE);
                let v = self.reads[self.read_idx.min(self.reads.len() - 1)];
                self.read_idx += 1;
                Ok(v)
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.last_write = Some((offset, value));
                Ok(())
            }
        }
        impl SequencerHost for MockTlbHost {
            fn delay_us(&mut self, _us: u32) {
                self.delays += 1;
            }
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }

        // Clears on third poll (BAR1 HUBTLB).
        static CLEAR_SEQ: [u32; 3] = [0x8000_0047, 0x8000_0047, 0x0000_0047];
        let mut ok_host = MockTlbHost {
            last_write: None,
            reads: &CLEAR_SEQ,
            read_idx: 0,
            delays: 0,
        };
        assert_eq!(
            ga100_mmio_invalidate_tlb(&mut ok_host, MMU_INVALIDATE_BAR1_HUBTLB),
            Ok(NvStatus::OK)
        );
        assert_eq!(ok_host.last_write, Some((0x00b8_30b0, 0x8000_0047)));
        assert_eq!(ok_host.read_idx, 3);
        assert_eq!(ok_host.delays, 0);

        // GPU lost (0xffff_ffff) fails immediately with INVALID_STATE (0x40).
        static LOST_SEQ: [u32; 1] = [0xffff_ffff];
        let mut lost_host = MockTlbHost {
            last_write: None,
            reads: &LOST_SEQ,
            read_idx: 0,
            delays: 0,
        };
        assert_eq!(
            ga100_mmio_invalidate_tlb(&mut lost_host, MMU_INVALIDATE_ALL_TLB),
            Err(NvStatus(0x40))
        );
        assert_eq!(lost_host.last_write, Some((0x00b8_30b0, 0x8000_0043)));
        assert_eq!(lost_host.read_idx, 1);

        // F5: 0xbadfxxxx PRI fault (bit 31 set!) must fail immediately on read 1 (zero delays).
        static BADF_SEQ: [u32; 1] = [0xbadf_0001];
        let mut badf_host = MockTlbHost {
            last_write: None,
            reads: &BADF_SEQ,
            read_idx: 0,
            delays: 0,
        };
        assert_eq!(
            ga100_mmio_invalidate_tlb(&mut badf_host, MMU_INVALIDATE_ALL_TLB),
            Err(NvStatus(0x40))
        );
        assert_eq!(badf_host.read_idx, 1);
        assert_eq!(badf_host.delays, 0);

        // Stuck TRIGGER bit times out with NV_ERR_TIMEOUT (0x65).
        static STUCK_SEQ: [u32; 1] = [0x8000_0043];
        let mut timeout_host = MockTlbHost {
            last_write: None,
            reads: &STUCK_SEQ,
            read_idx: 0,
            delays: 0,
        };
        assert_eq!(
            ga100_mmio_invalidate_tlb(&mut timeout_host, 0x0000_0043),
            Err(NvStatus(0x65))
        );
        assert_eq!(timeout_host.last_write, Some((0x00b8_30b0, 0x8000_0043)));
        assert_eq!(timeout_host.read_idx, MMU_INVALIDATE_POLL_SPINS as usize);
        assert_eq!(timeout_host.delays, MMU_INVALIDATE_POLL_SPINS - 16);
    }

    #[test]
    fn ga100_mmio_invalidate_pdb_targeted_and_fallback() {
        use crate::gpu::registers::RegisterIo;

        assert_eq!(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB, 0x00b8_30a0);
        assert_eq!(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_UPPER_PDB, 0x00b8_30a4);
        assert_eq!(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE, 0x00b8_30b0);
        assert_eq!(MMU_INVALIDATE_SINGLE_PDB_TLB, 0x8000_0041);

        // Encoding checks: bits [39:12] -> PDB[31:4], bit 1 = aperture (0 VID, 1 SYS), bits [59:40] -> UPPER[19:0].
        assert_eq!(
            ga100_mmio_pdb_reg_vals(0x0000_0001_2345_6000, false),
            (0x0123_4562, 0x0000_0000)
        );
        assert_eq!(
            ga100_mmio_pdb_reg_vals(0x0000_0001_2345_6000, true),
            (0x0123_4560, 0x0000_0000)
        );
        assert_eq!(
            ga100_mmio_pdb_reg_vals(0x0000_03ab_cdef_1000, true),
            (0xabcd_ef10, 0x0000_0003)
        );
        assert_eq!(
            ga100_mmio_pdb_reg_vals(0x0000_03ab_cdef_1000, false),
            (0xabcd_ef12, 0x0000_0003)
        );

        struct LogTlbHost {
            writes: [(u32, u32); 4],
            write_len: usize,
            reads: &'static [u32],
            read_idx: usize,
        }
        impl RegisterIo for LogTlbHost {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                assert_eq!(offset, NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE);
                let v = self.reads[self.read_idx.min(self.reads.len() - 1)];
                self.read_idx += 1;
                Ok(v)
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.writes[self.write_len] = (offset, value);
                self.write_len += 1;
                Ok(())
            }
        }
        impl SequencerHost for LogTlbHost {
            fn delay_us(&mut self, _us: u32) {}
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }

        static DONE_SINGLE: [u32; 2] = [0x8000_0041, 0x0000_0041];
        // Targeted SYS_MEM PDB: writes 0x00b8_30a0, 0x00b8_30a4, then 0x00b8_30b0 without ALL_PDB.
        let mut sys_host = LogTlbHost {
            writes: [(0, 0); 4],
            write_len: 0,
            reads: &DONE_SINGLE,
            read_idx: 0,
        };
        assert_eq!(
            ga100_mmio_invalidate_pdb(
                &mut sys_host,
                0x0000_0002_5678_9000,
                false,
                MMU_INVALIDATE_SINGLE_PDB_TLB,
            ),
            Ok(NvStatus::OK)
        );
        assert_eq!(sys_host.write_len, 3);
        assert_eq!(sys_host.writes[0], (0x00b8_30a0, 0x0256_7892));
        assert_eq!(sys_host.writes[1], (0x00b8_30a4, 0x0000_0000));
        assert_eq!(sys_host.writes[2], (0x00b8_30b0, 0x8000_0041));

        // Targeted VID_MEM PDB above 1 TiB: sets UPPER_PDB and aperture = VID_MEM (bit 1 = 0).
        let mut vid_host = LogTlbHost {
            writes: [(0, 0); 4],
            write_len: 0,
            reads: &DONE_SINGLE,
            read_idx: 0,
        };
        assert_eq!(
            ga100_mmio_invalidate_pdb(
                &mut vid_host,
                0x0000_0512_3456_7000,
                true,
                MMU_INVALIDATE_TRIGGER | MMU_INVALIDATE_ALL_VA,
            ),
            Ok(NvStatus::OK)
        );
        assert_eq!(vid_host.write_len, 3);
        assert_eq!(vid_host.writes[0], (0x00b8_30a0, 0x1234_5670));
        assert_eq!(vid_host.writes[1], (0x00b8_30a4, 0x0000_0005));
        assert_eq!(vid_host.writes[2], (0x00b8_30b0, 0x8000_0041));

        // ALL_PDB fallback when pdb_phys == 0: skips 30a0/30a4 and writes ALL_PDB | ALL_VA.
        static DONE_ALL: [u32; 1] = [0x0000_0043];
        let mut zero_host = LogTlbHost {
            writes: [(0, 0); 4],
            write_len: 0,
            reads: &DONE_ALL,
            read_idx: 0,
        };
        assert_eq!(
            ga100_mmio_invalidate_pdb(&mut zero_host, 0, false, MMU_INVALIDATE_SINGLE_PDB_TLB),
            Ok(NvStatus::OK)
        );
        assert_eq!(zero_host.write_len, 1);
        assert_eq!(zero_host.writes[0], (0x00b8_30b0, 0x8000_0043));

        // Explicit ALL_PDB request overrides non-zero pdb_phys (e.g. BAR1 / pool retirement).
        let mut all_host = LogTlbHost {
            writes: [(0, 0); 4],
            write_len: 0,
            reads: &DONE_ALL,
            read_idx: 0,
        };
        assert_eq!(
            ga100_mmio_invalidate_pdb(
                &mut all_host,
                0x0000_0001_0000_0000,
                true,
                MMU_INVALIDATE_BAR1_HUBTLB,
            ),
            Ok(NvStatus::OK)
        );
        assert_eq!(all_host.write_len, 1);
        assert_eq!(all_host.writes[0], (0x00b8_30b0, 0x8000_0047));
    }

    #[test]
    fn ga100_tlb_aperture_vidmem_and_sysmem_end_to_end() {
        use crate::gpu::registers::RegisterIo;
        // Verify NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB_APERTURE bit [1:1]:
        // VID_MEM = 0 (bit 1 clear), SYS_MEM = 1 (bit 1 set), matching turing/tu102/dev_vm.h.
        let pdb_lo_vid = 0x0000_0000_8040_2000u64;
        let (lo_v, hi_v) = ga100_mmio_pdb_reg_vals(pdb_lo_vid, true);
        let (lo_s, hi_s) = ga100_mmio_pdb_reg_vals(pdb_lo_vid, false);
        assert_eq!(lo_v & (1 << 1), MMU_INVALIDATE_PDB_APERTURE_VID_MEM);
        assert_eq!(lo_s & (1 << 1), MMU_INVALIDATE_PDB_APERTURE_SYS_MEM);
        assert_eq!(lo_s ^ lo_v, 1 << 1);
        assert_eq!(hi_v, 0);
        assert_eq!(hi_s, 0);

        // Above 1 TiB (40-bit boundary) propagates cleanly into UPPER_PDB without disturbing bit 1.
        let pdb_hi = 0x0000_07f0_1234_5000u64;
        let (lo_v2, hi_v2) = ga100_mmio_pdb_reg_vals(pdb_hi, true);
        let (lo_s2, hi_s2) = ga100_mmio_pdb_reg_vals(pdb_hi, false);
        assert_eq!(lo_v2, 0xf012_3450);
        assert_eq!(hi_v2, 0x0000_0007);
        assert_eq!(lo_s2, 0xf012_3452);
        assert_eq!(hi_s2, 0x0000_0007);

        // RAMIN PAGE_DIR_BASE_TARGET decoding: 0=VID_MEM, 2/3=SYS_MEM, 1=INVALID -> ALL_PDB.
        assert_eq!(ramin_pdb_to_tlb_target(pdb_hi | 0x4), (pdb_hi, true));
        assert_eq!(ramin_pdb_to_tlb_target(pdb_hi | 0x6), (pdb_hi, false));
        assert_eq!(ramin_pdb_to_tlb_target(pdb_hi | 0x7), (pdb_hi, false));
        assert_eq!(ramin_pdb_to_tlb_target(pdb_hi | 0x1), (0, false));
        assert_eq!(ramin_pdb_to_tlb_target(0x2), (0, false));

        // Verify that targeted VID_MEM and SYS_MEM invalidates write distinct APERTURE bits
        // while keeping ALL_PDB clear, and INVALID target falls back to ALL_PDB.
        struct CapHost {
            writes: [(u32, u32); 4],
            n: usize,
        }
        impl RegisterIo for CapHost {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                assert_eq!(offset, NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE);
                Ok(0)
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.writes[self.n] = (offset, value);
                self.n += 1;
                Ok(())
            }
        }
        impl SequencerHost for CapHost {
            fn delay_us(&mut self, _us: u32) {}
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }

        let (vid_phys, vid_is_v) = ramin_pdb_to_tlb_target(pdb_hi | 0x0);
        let mut h_vid = CapHost { writes: [(0, 0); 4], n: 0 };
        assert_eq!(
            ga100_mmio_invalidate_pdb(&mut h_vid, vid_phys, vid_is_v, MMU_INVALIDATE_SINGLE_PDB_TLB),
            Ok(NvStatus::OK)
        );
        assert_eq!(h_vid.n, 3);
        assert_eq!(h_vid.writes[0], (NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB, 0xf012_3450));
        assert_eq!(h_vid.writes[1], (NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_UPPER_PDB, 0x0000_0007));
        assert_eq!(h_vid.writes[2], (NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE, MMU_INVALIDATE_SINGLE_PDB_TLB));

        let (sys_phys, sys_is_v) = ramin_pdb_to_tlb_target(pdb_hi | 0x2);
        let mut h_sys = CapHost { writes: [(0, 0); 4], n: 0 };
        assert_eq!(
            ga100_mmio_invalidate_pdb(&mut h_sys, sys_phys, sys_is_v, MMU_INVALIDATE_SINGLE_PDB_TLB),
            Ok(NvStatus::OK)
        );
        assert_eq!(h_sys.n, 3);
        assert_eq!(h_sys.writes[0], (NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB, 0xf012_3452));
        assert_eq!(h_sys.writes[1], (NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_UPPER_PDB, 0x0000_0007));
        assert_eq!(h_sys.writes[2], (NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE, MMU_INVALIDATE_SINGLE_PDB_TLB));

        let (inv_phys, inv_is_v) = ramin_pdb_to_tlb_target(pdb_hi | 0x1);
        let mut h_inv = CapHost { writes: [(0, 0); 4], n: 0 };
        assert_eq!(
            ga100_mmio_invalidate_pdb(&mut h_inv, inv_phys, inv_is_v, MMU_INVALIDATE_SINGLE_PDB_TLB),
            Ok(NvStatus::OK)
        );
        assert_eq!(h_inv.n, 1);
        assert_eq!(h_inv.writes[0], (NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE, MMU_INVALIDATE_ALL_TLB));
    }
}

#[cfg(test)]
mod abi_615_layout_tests {
    use super::*;
    use crate::gpu::gsp_rpc::GspAbiVersion;

    #[test]
    fn channel_alloc_615_scrub_zeroes_handle_vaspace_cid_and_kernel_tail() {
        let mut src = [0xaa; NV_CHANNEL_ALLOC_PARAMS_615_BYTES];
        src[0x04..0x08].copy_from_slice(&0xdead_0001u32.to_le_bytes()); // hObjectBuffer
        src[0x1c..0x20].copy_from_slice(&0x55aa_1122u32.to_le_bytes()); // hVASpace
        src[0x20..0x24].copy_from_slice(&0x1234_5678u32.to_le_bytes()); // hHandleVASpace
        src[0x24..0x28].copy_from_slice(&0xbeef_0002u32.to_le_bytes()); // hUserdMemory[0]
        src[0x88..0x8c].copy_from_slice(&0x0000_0001u32.to_le_bytes()); // engineType
        let mut dst = [0xff; NV_CHANNEL_ALLOC_PARAMS_615_BYTES];
        assert!(scrub_channel_alloc_params_for_abi(GspAbiVersion::R615, &mut dst, &src));
        assert_eq!(&dst[0x04..0x08], &[0, 0, 0, 0]); // hObjectBuffer scrubbed
        assert_eq!(&dst[0x1c..0x20], &0x55aa_1122u32.to_le_bytes()); // hVASpace preserved
        assert_eq!(&dst[0x20..0x24], &[0, 0, 0, 0]); // hHandleVASpace scrubbed to 0
        assert_eq!(&dst[0x24..0x28], &0xbeef_0002u32.to_le_bytes()); // hUserdMemory[0] preserved
        assert_eq!(&dst[0x44..0x48], &[0, 0, 0, 0]); // alignment padding scrubbed
        assert_eq!(&dst[0x88..0x8c], &0x0000_0001u32.to_le_bytes());
        assert_eq!(&dst[0x8c..0x90], &[0, 0, 0, 0]); // cid scrubbed
        assert_eq!(&dst[0x90..0x98], &[0xaa; 8]);
        assert!(dst[0x98..0x178].iter().all(|&b| b == 0));
        assert_eq!(NV_CHANNEL_ALLOC_PARAMS_615_BYTES, 376);
        assert_eq!(NV_CHANNEL_GROUP_ALLOC_PARAMS_615_BYTES, 28);
        assert_eq!(FIFO_DEVICE_ENTRY_615_BYTES, 104);
        assert_eq!(FIFO_DEVICE_INFO_TABLE_615_BYTES, 3340);
        assert_eq!(UNMAP_MEMORY_DMA_V2C_05_BYTES, 48);
    }
}
