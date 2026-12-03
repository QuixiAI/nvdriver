//! GA100 / GSP-RM replayable MMU fault servicing on a bare-metal GSP client.
//!
//! Off unless the module parameter `gsp_replayable_faults` is set. With it nvidia_rs owns the
//! replayable fault buffer of a GSP GPU the way stock CPU-RM and nvidia-uvm own it on a
//! bare-metal GSP client (580.178.04):
//!
//! - Size: `NV2080_CTRL_CMD_INTERNAL_GMMU_GET_STATIC_INFO` (`0x2080_0a59`,
//!   `ctrl2080internal.h:1402-1423`), which CPU-RM sends on its internal client at state init
//!   (`_kgmmuInitStaticInfo`, `kern_gmmu.c:140-163`).
//! - Memory: sysmem, CPU-cached, 4 KiB GPU pages, no Confidential Computing
//!   (`kgmmuFaultBufferGetAddressSpace_IMPL`, `kern_gmmu.c:982-1012`; `kgmmuFaultBufferCreateMemDesc`,
//!   `kern_gmmu.c:1040-1099`). GSP-RM describes the pages it is given with the same rule
//!   (`_kgmmuFaultBufferDescribe`, `kern_gmmu.c:3025-3075`), so video memory is not an option.
//! - Registration: `NV2080_CTRL_CMD_INTERNAL_GMMU_REGISTER_FAULT_BUFFER` (`0x2080_0a9b`,
//!   `ctrl2080internal.h:1790-1820`) with one GPU (DMA) address per 4 KiB page, at most 256 pages
//!   (`kgmmuFaultBufferReplayableAllocate_IMPL`, `kern_gmmu.c:1191-1291`). Unregistration:
//!   `0x2080_0a9c` without parameters, before the memory goes (`kern_gmmu.c:1293-1345`).
//! - Ring access: UVM reads `PUT` and writes `GET` of buffer 1 in the virtual-function window itself
//!   (`kgmmuGetFaultRegisterMappings_TU102`, `kern_gmmu_tu102.c:188-232`); `GET` is written twice so
//!   clearing `OVERFLOW` cannot collide with an arriving fault (`kgmmuWriteFaultBufferGetPtr_TU102`,
//!   `kern_gmmu_tu102.c:346-390`; `uvm_hal_volta_fault_buffer_write_get`,
//!   `uvm_volta_fault_buffer.c:57-86`).
//! - Fetch, coalescing, cancel, flush and replay follow `uvm_gpu_replayable_faults.c`
//!   (`fetch_fault_buffer_entries` 844-986, `fault_buffer_flush_locked` 613-672,
//!   `service_fault_batch_for_cancel` 2042-2224, `cancel_faults_all` 2583-2654,
//!   `uvm_parent_gpu_service_replayable_faults` 2906-3028).
//!
//! Cancel: stock UVM cancels a fatal fault on Volta and later with a host `MEM_OP`
//! `REPLAY_CANCEL_VA_GLOBAL` pushed on its own channel (`cancel_fault_precise_va`,
//! `uvm_gpu_replayable_faults.c:438-501`; `uvm_hal_volta_cancel_faults_va`, `uvm_volta_host.c:66-114`;
//! Ampere inherits it, `uvm_hal.c:254-288`). nvidia_rs has no UVM channel on a GSP GPU, and the
//! virtual-function register interface carries no VA (`ampere/ga100/dev_vm.h:63-124`,
//! `turing/tu102/dev_vm.h:120-160`), so the cancel here is a register `REPLAY_CANCEL_TARGETED` on
//! the uTLB that took the fault (GPC id, client id and client type from the packet), committed like
//! `kgmmuCommitTlbInvalidate_TU102` (`kern_gmmu_tu102.c:94-122`). No stock driver writes such a
//! cancel on a bare-metal GSP client: CPU-RM binds `kgmmuFaultCancelTargeted` and
//! `kgmmuFaultCancelIssueInvalidate_GP100` only for a vGPU guest (`RmVariantHal` VF,
//! `g_kern_gmmu_nvoc.c:1659-1684`; every other variant gets a stub that asserts,
//! `g_kern_gmmu_nvoc.h:2871-2885`). The register form is therefore a module parameter
//! (`gsp_replay_cancel_form`, [`CancelForm`]):
//! - [`CancelForm::AllPdb`] (default): the word `kgmmuFaultCancelIssueInvalidate_GP100` builds
//!   (`kern_gmmu_gp100.c:247-283`: `ALL_VA`, `ALL_PDB`, `CANCEL_TARGETED`, client, GPC,
//!   `CACHE_LEVEL_ALL`, `ACK_NONE_REQUIRED`), and the `ALL_PDB` form nvidia_rs's own GV100 cancel uses
//!   (`replayable_faults::issue_mmu_replay`). It stages no page directory, so it neither races
//!   GSP-RM's own invalidates on the shared PDB registers nor depends on whether the MMU matches a
//!   targeted cancel against a page directory.
//! - [`CancelForm::VfDummyPdb`]: the word a vGPU guest's CPU-RM actually writes.
//!   `kgmmuFaultCancelTargeted_VF` zeroes the invalidate parameters (`kern_gmmu.c:2942-2960`),
//!   `kgmmuCommitTlbInvalidate_TU102` clears `ALL_PDB` under `IS_VIRTUAL` (`kern_gmmu_tu102.c:106-110`)
//!   and `kgmmuSetPdbToInvalidate_TU102` stages page directory 0 in `VID_MEM`
//!   (`kern_gmmu_tu102.c:134-154`): the dummy-directory convention of UVM's replay.
//! - [`CancelForm::SpacePdb`]: the faulting space's page directory with `ALL_PDB` clear. No driver
//!   issues this form; it is kept as a bench lever.
//! The cancel is not validated against the context that owns the uTLB the way stock's C076
//! `FAULT_CANCEL` method or Pascal's lockdown pass do (`uvm_gpu_replayable_faults.c:1062-1066`,
//! 2709-2826); see the risks of the bench plan.

use crate::uvm::fault_packet::{AccessType, ClientType, FaultPacket};
use crate::uvm::replayable_faults::{access_intrusiveness, CoalescedFault, FaultMapResult};
use nv_rs_abi::NvStatus;

// ============================================================================================
// 1. Control commands
// ============================================================================================

/// `NV2080_CTRL_CMD_INTERNAL_GMMU_GET_STATIC_INFO` (`ctrl2080internal.h:1414`).
pub const CTRL_GMMU_GET_STATIC_INFO: u32 = 0x2080_0a59;
/// `sizeof(NV2080_CTRL_INTERNAL_GMMU_GET_STATIC_INFO_PARAMS)`: four `NvU32`
/// (`ctrl2080internal.h:1418-1423`).
pub const GMMU_STATIC_INFO_BYTES: usize = 16;

/// `NV2080_CTRL_CMD_INTERNAL_GMMU_REGISTER_FAULT_BUFFER` (`ctrl2080internal.h:1810`).
pub const CTRL_GMMU_REGISTER_FAULT_BUFFER: u32 = 0x2080_0a9b;
/// `NV2080_CTRL_INTERNAL_GMMU_FAULT_BUFFER_MAX_PAGES` (`ctrl2080internal.h:1812`).
pub const FAULT_BUFFER_MAX_PAGES: u32 = 256;
/// Offset of `faultBufferPteArray` (`hClient`, `hObject`, `faultBufferSize`, then the
/// 8-byte aligned array: `ctrl2080internal.h:1815-1820`).
pub const REGISTER_PTE_ARRAY_OFFSET: usize = 0x10;
/// `sizeof(NV2080_CTRL_INTERNAL_GMMU_REGISTER_FAULT_BUFFER_PARAMS)` = 0x810 (2064 bytes).
pub const REGISTER_FAULT_BUFFER_BYTES: usize =
    REGISTER_PTE_ARRAY_OFFSET + 8 * FAULT_BUFFER_MAX_PAGES as usize;

/// `NV2080_CTRL_CMD_INTERNAL_GMMU_UNREGISTER_FAULT_BUFFER` (`ctrl2080internal.h:1830`), no params.
pub const CTRL_GMMU_UNREGISTER_FAULT_BUFFER: u32 = 0x2080_0a9c;

/// `NV2080_CTRL_CMD_GPU_REPORT_NON_REPLAYABLE_FAULT` (`ctrl2080gpu.h:2906`): GSP-RM parses the
/// packet and RCs the channel that owns its instance block (`kgmmuHandleNonReplayableFaultPacket_GV100`).
pub const CTRL_GPU_REPORT_NON_REPLAYABLE_FAULT: u32 = 0x2080_0177;
/// `NV2080_CTRL_GPU_FAULT_PACKET_SIZE` (`ctrl2080gpu.h:2888`).
pub const REPORT_NON_REPLAYABLE_FAULT_BYTES: usize = 32;

/// `NVC369_BUF_SIZE`: one fault packet.
pub const FAULT_PACKET_BYTES: u32 = 32;
const PAGE_BYTES: u64 = 4096;

/// Decoded `NV2080_CTRL_INTERNAL_GMMU_GET_STATIC_INFO_PARAMS`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GmmuStaticInfo {
    pub replayable_size: u32,
    pub replayable_meta_size: u32,
    pub nonreplayable_size: u32,
    pub nonreplayable_meta_size: u32,
}

fn rd32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn wr32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn wr64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

// The kernel object must not call memcpy/memset/memmove (`tools/check_kernel_module.py`): large
// copies and fills below are element-wise, and `black_box` keeps LLVM from turning the loops
// back into library calls. Nothing here builds a large value on the stack either.

fn copy_words(dst: &mut [u32; 8], src: &[u32; 8]) {
    let mut i = 0usize;
    while i < 8 {
        dst[i] = core::hint::black_box(src[i]);
        i += 1;
    }
}

fn copy_fault(dst: &mut CoalescedFault, src: &CoalescedFault) {
    dst.inst_aperture = src.inst_aperture;
    dst.inst_ptr = src.inst_ptr;
    dst.page_va = src.page_va;
    dst.fault_type = src.fault_type;
    dst.access_type = src.access_type;
    dst.access_type_mask = src.access_type_mask;
    dst.engine_id = src.engine_id;
    dst.client_id = src.client_id;
    dst.gpc_id = src.gpc_id;
    dst.is_fatal = src.is_fatal;
    dst.num_instances = src.num_instances;
}

impl GmmuStaticInfo {
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < GMMU_STATIC_INFO_BYTES {
            return None;
        }
        Some(Self {
            replayable_size: rd32(b, 0x0),
            replayable_meta_size: rd32(b, 0x4),
            nonreplayable_size: rd32(b, 0x8),
            nonreplayable_meta_size: rd32(b, 0xc),
        })
    }
}

/// Geometry of the replayable ring for a `replayableFaultBufferSize` from GSP-RM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingGeometry {
    /// `faultBufferSize` sent back in the registration (GSP-RM's own value).
    pub size: u32,
    /// Packets (`size / 32`, `max_faults` in UVM): the modulus of `GET` and `PUT`.
    pub entries: u32,
    /// Whole 4 KiB pages the allocation covers (`RM_PAGE_ALIGN_UP(size) / RM_PAGE_SIZE`).
    pub pages: u32,
}

impl RingGeometry {
    /// `None` for a size stock would refuse or that the 20-bit `GET`/`PUT` cannot index:
    /// zero, not a whole number of packets, or more than 256 pages (`NV_ERR_BUFFER_TOO_SMALL`,
    /// `kern_gmmu.c:1241-1247`).
    pub const fn from_size(size: u32) -> Option<Self> {
        if size == 0 || size % FAULT_PACKET_BYTES != 0 {
            return None;
        }
        let pages = ((size as u64 + PAGE_BYTES - 1) / PAGE_BYTES) as u32;
        let entries = size / FAULT_PACKET_BYTES;
        if pages > FAULT_BUFFER_MAX_PAGES || entries > PTR_MASK + 1 {
            return None;
        }
        Some(Self {
            size,
            entries,
            pages,
        })
    }

    pub const fn alloc_bytes(&self) -> u64 {
        self.pages as u64 * PAGE_BYTES
    }
}

/// Fills `NV2080_CTRL_INTERNAL_GMMU_REGISTER_FAULT_BUFFER_PARAMS` for a DMA-contiguous buffer at
/// `dma_base`: `faultBufferPteArray[i] = dma_base + i * 4 KiB` (`memdescGetPtePhysAddrs(...,
/// AT_GPU, ...)`, `kern_gmmu.c:1249-1251`), unused entries zero. Returns the page count.
pub fn encode_register_fault_buffer(
    out: &mut [u8],
    h_client: u32,
    h_object: u32,
    geometry: &RingGeometry,
    dma_base: u64,
) -> Result<u32, NvStatus> {
    if out.len() < REGISTER_FAULT_BUFFER_BYTES || dma_base & (PAGE_BYTES - 1) != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    if geometry.pages == 0 || geometry.pages > FAULT_BUFFER_MAX_PAGES {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    for b in out[..REGISTER_FAULT_BUFFER_BYTES].iter_mut() {
        *b = core::hint::black_box(0);
    }
    wr32(out, 0x00, h_client);
    wr32(out, 0x04, h_object);
    wr32(out, 0x08, geometry.size);
    let mut i = 0u32;
    while i < geometry.pages {
        let addr = dma_base
            .checked_add(u64::from(i) * PAGE_BYTES)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        wr64(out, REGISTER_PTE_ARRAY_OFFSET + 8 * i as usize, addr);
        i += 1;
    }
    Ok(geometry.pages)
}

/// `NV2080_CTRL_GPU_REPORT_NON_REPLAYABLE_FAULT_PARAMS`: the raw 32-byte packet, little endian
/// (`nvGpuOpsReportNonReplayableFault` copies `NVC369_BUF_SIZE` bytes, `nv_gpu_ops.c:11158-11190`).
pub fn encode_report_fault(out: &mut [u8; REPORT_NON_REPLAYABLE_FAULT_BYTES], packet: &[u32; 8]) {
    for (i, w) in packet.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
}

// ============================================================================================
// 2. Virtual-function registers
// ============================================================================================

/// `NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET` of a bare-metal PF (BAR0).
pub const VF_BASE: u32 = 0x00b8_0000;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_BUFFER_LO(1)` / `_HI(1)` (`tu102/dev_vm.h:74-77`),
/// diagnostics only (GSP-RM programs them).
pub const VF_REPLAYABLE_LO: u32 = VF_BASE + 0x3020;
pub const VF_REPLAYABLE_HI: u32 = VF_BASE + 0x3024;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_BUFFER_GET(1)` (`tu102/dev_vm.h:78`, replayable = 1).
pub const VF_REPLAYABLE_GET: u32 = VF_BASE + 0x3028;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_BUFFER_PUT(1)` (`tu102/dev_vm.h:90`).
pub const VF_REPLAYABLE_PUT: u32 = VF_BASE + 0x302c;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_BUFFER_SIZE(1)` (`tu102/dev_vm.h:100`): checked for
/// `ENABLE` after the registration (GSP-RM sets it, `kgmmuEnableFaultBuffer_GV100`,
/// `kern_gmmu_gv100.c:1458-1517`).
pub const VF_REPLAYABLE_SIZE: u32 = VF_BASE + 0x3030;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB` (`tu102/dev_vm.h:120`).
pub const VF_MMU_INVALIDATE_PDB: u32 = VF_BASE + 0x30a0;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_UPPER_PDB` (`tu102/dev_vm.h:128`).
pub const VF_MMU_INVALIDATE_UPPER_PDB: u32 = VF_BASE + 0x30a4;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE` (`ga100/dev_vm.h:63`).
pub const VF_MMU_INVALIDATE: u32 = VF_BASE + 0x30b0;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_PAGE_FAULT_CTRL` (`tu102/dev_vm.h:113`): the register stock UVM
/// toggles prefetch faults with on Turing and later (`pPrefetchCtrl` of
/// `kgmmuGetFaultRegisterMappings_TU102`, `kern_gmmu_tu102.c:224-228`; `mmu_set_prefetch_faults`,
/// `uvm_pascal_mmu.c:377-402`).
pub const VF_PAGE_FAULT_CTRL: u32 = VF_BASE + 0x3070;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_STATUS` (`tu102/dev_vm.h:119`).
pub const VF_MMU_FAULT_STATUS: u32 = VF_BASE + 0x3094;
/// `NV_PFB_PRI_MMU_FAULT_STATUS_BUSY` (30:30, `volta/gv100/dev_fb.h:195`): packets still in the
/// pipe; `kgmmuDisableFaultBuffer_GV100` waits for it to clear before it clears `SIZE.ENABLE`
/// (`kern_gmmu_gv100.c:1522-1575`).
pub const FAULT_STATUS_BUSY: u32 = 1 << 30;
/// `NV_PFB_PRI_MMU_PAGE_FAULT_CTRL_PRF_FILTER` (1:0, `pascal/gp100/dev_fb.h:67-69`).
pub const PRF_FILTER_MASK: u32 = 0x3;
pub const PRF_FILTER_SEND_ALL: u32 = 0x0;
pub const PRF_FILTER_SEND_NONE: u32 = 0x3;

/// `..._MMU_FAULT_BUFFER_GET/PUT_PTR` (19:0).
pub const PTR_MASK: u32 = 0x000f_ffff;
/// `..._GET_GETPTR_CORRUPTED` / `..._PUT_GETPTR_CORRUPTED` (30:30).
pub const GETPTR_CORRUPTED: u32 = 1 << 30;
/// `..._GET_OVERFLOW` / `..._PUT_OVERFLOW` (31:31).
pub const OVERFLOW: u32 = 1 << 31;
/// `..._SIZE_ENABLE` (31:31).
pub const SIZE_ENABLE: u32 = 1 << 31;

/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE` fields (`ga100/dev_vm.h:64-124`).
pub mod inv {
    pub const ALL_VA: u32 = 1 << 0;
    pub const ALL_PDB: u32 = 1 << 1;
    pub const HUBTLB_ONLY: u32 = 1 << 2;
    pub const REPLAY_SHIFT: u32 = 3;
    pub const REPLAY_START: u32 = 1;
    pub const REPLAY_START_ACK_ALL: u32 = 2;
    pub const REPLAY_CANCEL_TARGETED: u32 = 3;
    pub const REPLAY_CANCEL_GLOBAL: u32 = 4;
    pub const REPLAY_CANCEL_VA_GLOBAL: u32 = 5;
    pub const SYS_MEMBAR: u32 = 1 << 6;
    pub const ACK_SHIFT: u32 = 7;
    pub const ACK_NONE_REQUIRED: u32 = 0;
    pub const ACK_GLOBALLY: u32 = 1;
    pub const CANCEL_CLIENT_ID_SHIFT: u32 = 9;
    pub const CANCEL_CLIENT_ID_MASK: u32 = 0x3f;
    pub const CANCEL_GPC_ID_SHIFT: u32 = 15;
    pub const CANCEL_GPC_ID_MASK: u32 = 0x1f;
    pub const CANCEL_CLIENT_TYPE_SHIFT: u32 = 20;
    pub const CANCEL_CLIENT_TYPE_GPC: u32 = 0;
    pub const CANCEL_CLIENT_TYPE_HUB: u32 = 1;
    pub const CACHE_LEVEL_SHIFT: u32 = 24;
    pub const CACHE_LEVEL_ALL: u32 = 0;
    pub const CACHE_LEVEL_PTE_ONLY: u32 = 1;
    pub const TRIGGER: u32 = 1 << 31;
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB_APERTURE` (1:1, `tu102/dev_vm.h:121-124`).
    pub const PDB_APERTURE_SYS_MEM: u32 = 1 << 1;
    /// `..._PDB_ADDR` (31:4) of the 4 KiB-aligned address (`..._PDB_ADDR_ALIGNMENT` 12).
    pub const PDB_ADDR_SHIFT: u32 = 4;
    pub const PDB_ADDR_MASK: u32 = 0x0fff_ffff;
    /// `..._UPPER_PDB_ADDR` (19:0).
    pub const UPPER_PDB_ADDR_MASK: u32 = 0x000f_ffff;
}

/// One `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE` operation. `pdb` is written first when
/// `ALL_PDB` is clear (`kgmmuCommitTlbInvalidate_TU102`, `kern_gmmu_tu102.c:107-112`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VfInvalidate {
    pub pdb: Option<(u32, u32)>,
    pub reg: u32,
}

/// `(MMU_INVALIDATE_PDB, MMU_INVALIDATE_UPPER_PDB)` for a 4 KiB-aligned page directory
/// (`kgmmuSetPdbToInvalidate_TU102`, `kern_gmmu_tu102.c:134-154`).
pub const fn pdb_reg_vals(pdb: u64, is_video: bool) -> (u32, u32) {
    let aligned = pdb >> 12;
    let aperture = if is_video {
        0
    } else {
        inv::PDB_APERTURE_SYS_MEM
    };
    let lo = (((aligned as u32) & inv::PDB_ADDR_MASK) << inv::PDB_ADDR_SHIFT) | aperture;
    let hi = ((aligned >> 28) as u32) & inv::UPPER_PDB_ADDR_MASK;
    (lo, hi)
}

/// Register form of the targeted cancel (module parameter `gsp_replay_cancel_form`; see the
/// module documentation for the stock references of each).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelForm {
    /// `ALL_PDB` set, no page directory staged (parameter value 0, the default).
    AllPdb,
    /// `ALL_PDB` clear, page directory 0 in `VID_MEM` staged (value 1): the vGPU guest's word.
    VfDummyPdb,
    /// `ALL_PDB` clear, the faulting space's page directory staged (value 2).
    SpacePdb,
}

impl CancelForm {
    /// The parameter value; anything unknown is the default.
    pub const fn from_param(value: u32) -> Self {
        match value {
            1 => Self::VfDummyPdb,
            2 => Self::SpacePdb,
            _ => Self::AllPdb,
        }
    }

    /// Bit of this form in the cancel log line (`nv_rs_gsp_fault_log`, event 6).
    pub const fn log_bit(self) -> u8 {
        match self {
            Self::AllPdb => 1,
            Self::VfDummyPdb => 2,
            Self::SpacePdb => 4,
        }
    }

    /// The form actually written for a fault whose space has `pdb`: [`CancelForm::SpacePdb`]
    /// needs a non-zero 4 KiB-aligned directory and falls back to [`CancelForm::AllPdb`].
    pub const fn effective(self, pdb: Option<(u64, bool)>) -> (Self, Option<(u64, bool)>) {
        match self {
            Self::SpacePdb => match pdb {
                Some((addr, video)) if addr & 0xfff == 0 && addr != 0 => {
                    (Self::SpacePdb, Some((addr, video)))
                }
                _ => (Self::AllPdb, None),
            },
            Self::VfDummyPdb => (Self::VfDummyPdb, None),
            Self::AllPdb => (Self::AllPdb, None),
        }
    }
}

/// `REPLAY_CANCEL_TARGETED` for the uTLB of `(gpc_id, client_id, client_type)`, with the fields
/// `kgmmuFaultCancelIssueInvalidate_GP100` sets (`kern_gmmu_gp100.c:247-283`: `ALL_VA`,
/// `HUBTLB_ONLY` false, `SYS_MEMBAR` false, `ACK_NONE_REQUIRED`, `CACHE_LEVEL_ALL`, `TRIGGER`), in
/// `form` (see [`CancelForm::effective`]; a `SpacePdb` without a usable directory is written as
/// `AllPdb`). GP100 always writes `CLIENT_TYPE_GPC`; a HUB client is written as the packet names it
/// (`CANCEL_CLIENT_TYPE_HUB`, `ga100/dev_vm.h`), without a stock precedent. `None` when the client
/// or GPC id does not fit the 6-bit `CANCEL_CLIENT_ID` or 5-bit `CANCEL_GPC_ID` (every cancel
/// interface, the `MEM_OP_A` and `C076` methods included, has the same widths:
/// `clc56f.h:120-122`, `clc076.h:53-54`).
pub const fn encode_cancel_targeted(
    gpc_id: u8,
    client_id: u8,
    client_type: ClientType,
    form: CancelForm,
    pdb: Option<(u64, bool)>,
) -> Option<VfInvalidate> {
    if client_id as u32 > inv::CANCEL_CLIENT_ID_MASK || gpc_id as u32 > inv::CANCEL_GPC_ID_MASK {
        return None;
    }
    let ty = match client_type {
        ClientType::Gpc => inv::CANCEL_CLIENT_TYPE_GPC,
        ClientType::Hub => inv::CANCEL_CLIENT_TYPE_HUB,
    };
    let mut reg = inv::TRIGGER
        | inv::ALL_VA
        | (inv::REPLAY_CANCEL_TARGETED << inv::REPLAY_SHIFT)
        | (inv::ACK_NONE_REQUIRED << inv::ACK_SHIFT)
        | ((client_id as u32) << inv::CANCEL_CLIENT_ID_SHIFT)
        | ((gpc_id as u32) << inv::CANCEL_GPC_ID_SHIFT)
        | (ty << inv::CANCEL_CLIENT_TYPE_SHIFT)
        | (inv::CACHE_LEVEL_ALL << inv::CACHE_LEVEL_SHIFT);
    let pdb_regs = match form.effective(pdb) {
        (CancelForm::SpacePdb, Some((addr, is_video))) => Some(pdb_reg_vals(addr, is_video)),
        // kgmmuSetPdbToInvalidate_TU102 with zeroed TLB_INVALIDATE_PARAMS: address 0, VID_MEM.
        (CancelForm::VfDummyPdb, _) => Some((0, 0)),
        _ => None,
    };
    if pdb_regs.is_none() {
        reg |= inv::ALL_PDB;
    }
    Some(VfInvalidate { pdb: pdb_regs, reg })
}

/// `REPLAY_START` with `ALL_PDB`: replays every faulted request (Volta and later forward a replay
/// whatever the page directory, `uvm_volta_host.c:240-243`) with `ALL_VA`, `PTE_ONLY`, no membar,
/// no ack, like `uvm_hal_volta_replay_faults` (`uvm_volta_host.c:234-264`). UVM names a dummy
/// directory (address 0, `VID_MEM`) instead, so that no real translation is invalidated; on this
/// register interface that would stage the `MMU_INVALIDATE_PDB` registers GSP-RM's own
/// invalidates use (`kgmmuSetPdbToInvalidate_TU102` then the trigger, `kern_gmmu_tu102.c:94-154`)
/// once per batch. `ALL_PDB` stages nothing, at the cost of a PTE-level invalidate of every
/// directory per batch, only while faults are being serviced.
pub const fn encode_replay_start() -> VfInvalidate {
    VfInvalidate {
        pdb: None,
        reg: inv::TRIGGER
            | inv::ALL_VA
            | inv::ALL_PDB
            | (inv::REPLAY_START << inv::REPLAY_SHIFT)
            | (inv::ACK_NONE_REQUIRED << inv::ACK_SHIFT)
            | (inv::CACHE_LEVEL_PTE_ONLY << inv::CACHE_LEVEL_SHIFT),
    }
}

/// Sets `PRF_FILTER` of `MMU_PAGE_FAULT_CTRL` to `SEND_ALL` (`enable`) or `SEND_NONE`, leaving the
/// other bits (`mmu_set_prefetch_faults`, `uvm_pascal_mmu.c:377-402`). Writes only when the field
/// changes; returns whether it wrote.
pub fn set_prefetch_faults(io: &mut impl VfRegs, enable: bool) -> Result<bool, NvStatus> {
    let v = io.read32(VF_PAGE_FAULT_CTRL)?;
    if v == u32::MAX {
        return Err(NvStatus(0x40));
    }
    let filter = if enable {
        PRF_FILTER_SEND_ALL
    } else {
        PRF_FILTER_SEND_NONE
    };
    let new = (v & !PRF_FILTER_MASK) | filter;
    if new == v {
        return Ok(false);
    }
    io.write32(VF_PAGE_FAULT_CTRL, new)?;
    Ok(true)
}

/// Polls of `MMU_FAULT_STATUS.BUSY` before a CPU-side disable.
pub const FAULT_STATUS_POLLS: u32 = 10_000;

/// CPU-side disable of the replayable buffer after GSP-RM did not confirm its unregister: waits
/// (bounded) for `MMU_FAULT_STATUS.BUSY` to clear and clears `SIZE(1).ENABLE`, as
/// `kgmmuDisableFaultBuffer_GV100` does (`kern_gmmu_gv100.c:1522-1575`). Returns whether `ENABLE`
/// reads clear afterwards.
pub fn force_disable_buffer(io: &mut impl VfRegs) -> Result<bool, NvStatus> {
    let mut polls = 0u32;
    while polls < FAULT_STATUS_POLLS {
        let st = io.read32(VF_MMU_FAULT_STATUS)?;
        if st == u32::MAX {
            return Err(NvStatus(0x40));
        }
        if st & FAULT_STATUS_BUSY == 0 {
            break;
        }
        io.delay_us(1);
        polls += 1;
    }
    let size = io.read32(VF_REPLAYABLE_SIZE)?;
    if size == u32::MAX {
        return Err(NvStatus(0x40));
    }
    if size & SIZE_ENABLE != 0 {
        io.write32(VF_REPLAYABLE_SIZE, size & !SIZE_ENABLE)?;
    }
    let after = io.read32(VF_REPLAYABLE_SIZE)?;
    Ok(after != u32::MAX && after & SIZE_ENABLE == 0)
}

/// Polls per `MMU_INVALIDATE` wait (`kgmmuCheckPendingInvalidates_TU102`, `kern_gmmu_tu102.c:47-83`).
pub const INVALIDATE_POLLS: u32 = 50_000;

/// Register access for the servicer: BAR0 of the live GSP session, under its RPC guard.
pub trait VfRegs {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus>;
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus>;
    /// Short delay between polls (spins only for the first few).
    fn delay_us(&mut self, _us: u32) {}
}

fn wait_invalidate_idle(io: &mut impl VfRegs) -> Result<(), NvStatus> {
    let mut spins = 0u32;
    while spins < INVALIDATE_POLLS {
        let v = io.read32(VF_MMU_INVALIDATE)?;
        if v == u32::MAX {
            // GPU off the bus.
            return Err(NvStatus(0x40));
        }
        if v & inv::TRIGGER == 0 {
            return Ok(());
        }
        if spins >= 16 {
            io.delay_us(1);
        }
        spins += 1;
    }
    Err(NvStatus(0x65))
}

/// Commits one invalidate: wait until no invalidate is pending, the page directory when `ALL_PDB`
/// is clear, the trigger, and wait for `TRIGGER` to clear again (`kgmmuInvalidateTlb_GM107`
/// steps 2-4, `kern_gmmu_gm107.c:171-245`, over the TU102 HALs).
pub fn vf_invalidate(io: &mut impl VfRegs, op: &VfInvalidate) -> Result<(), NvStatus> {
    wait_invalidate_idle(io)?;
    if op.reg & inv::ALL_PDB == 0 {
        let (lo, hi) = op.pdb.unwrap_or((0, 0));
        io.write32(VF_MMU_INVALIDATE_PDB, lo)?;
        io.write32(VF_MMU_INVALIDATE_UPPER_PDB, hi)?;
    }
    io.write32(VF_MMU_INVALIDATE, op.reg | inv::TRIGGER)?;
    wait_invalidate_idle(io)
}

/// Writes `GET(1)`: the index alone, then with `OVERFLOW` and `GETPTR_CORRUPTED` cleared
/// (`kgmmuWriteFaultBufferGetPtr_TU102`).
pub fn write_get(io: &mut impl VfRegs, get: u32) -> Result<(), NvStatus> {
    let ptr = get & PTR_MASK;
    io.write32(VF_REPLAYABLE_GET, ptr)?;
    io.write32(VF_REPLAYABLE_GET, ptr | OVERFLOW | GETPTR_CORRUPTED)
}

/// Decoded `PUT(1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PutReg {
    pub ptr: u32,
    pub overflow: bool,
    pub getptr_corrupted: bool,
}

/// The replayable buffer's registers right after the registration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VfBufferState {
    pub get: u32,
    pub put: u32,
    pub size: u32,
    pub lo: u32,
    pub hi: u32,
}

impl VfBufferState {
    /// The MMU writes the buffer: `SIZE(1).ENABLE` set and readable (not all-ones).
    pub const fn enabled(&self) -> bool {
        self.size != u32::MAX && self.size & SIZE_ENABLE != 0
    }
}

/// Reads `GET`, `PUT`, `SIZE`, `LO` and `HI` of buffer 1. UVM takes over `GET`/`PUT` as it finds
/// them: "this might not be the first time we take control of the fault buffer"
/// (`fault_buffer_reinit_replayable_faults`, `uvm_gpu_replayable_faults.c:119-135`).
pub fn read_buffer_state(io: &mut impl VfRegs) -> Result<VfBufferState, NvStatus> {
    Ok(VfBufferState {
        get: io.read32(VF_REPLAYABLE_GET)? & PTR_MASK,
        put: io.read32(VF_REPLAYABLE_PUT)? & PTR_MASK,
        size: io.read32(VF_REPLAYABLE_SIZE)?,
        lo: io.read32(VF_REPLAYABLE_LO)?,
        hi: io.read32(VF_REPLAYABLE_HI)?,
    })
}

pub fn read_put(io: &mut impl VfRegs) -> Result<PutReg, NvStatus> {
    let raw = io.read32(VF_REPLAYABLE_PUT)?;
    if raw == u32::MAX {
        return Err(NvStatus(0x40));
    }
    Ok(PutReg {
        ptr: raw & PTR_MASK,
        overflow: raw & OVERFLOW != 0,
        getptr_corrupted: raw & GETPTR_CORRUPTED != 0,
    })
}

// ============================================================================================
// 3. Ring memory and fetch
// ============================================================================================

/// The replayable ring as the CPU sees it: coherent sysmem the MMU writes. The kernel
/// implementation uses volatile accesses; packets are 8 little-endian words.
pub trait RingMem {
    fn entries(&self) -> u32;
    fn read_word(&mut self, index: u32, word: u32) -> u32;
    fn write_word(&mut self, index: u32, word: u32, value: u32);
    /// Orders the payload reads after the read of the `VALID` word (`smp_mb__after_atomic`,
    /// `uvm_gpu_replayable_faults.c:909-910`).
    fn acquire(&mut self) {}
    /// One spin of a bounded wait for an entry still being written.
    fn relax(&mut self) {}
}

/// `NVC369_BUF_ENTRY_VALID` (word 7, bit 31).
const VALID: u32 = 1 << 31;

fn entry_valid(mem: &mut impl RingMem, index: u32) -> bool {
    mem.read_word(index, 7) & VALID != 0
}

fn entry_clear_valid(mem: &mut impl RingMem, index: u32) {
    let w = mem.read_word(index, 7);
    mem.write_word(index, 7, w & !VALID);
}

fn read_packet(mem: &mut impl RingMem, index: u32) -> [u32; 8] {
    let mut p = [0u32; 8];
    let mut w = 0u32;
    while w < 8 {
        p[w as usize] = mem.read_word(index, w);
        w += 1;
    }
    p
}

/// Spins on one entry whose `VALID` is not set yet (entries can land out of order:
/// `uvm_gpu_replayable_faults.c:896-907`). Bounded: the MMU writes a packet within microseconds.
pub const ENTRY_SPINS: u32 = 4096;

/// One fetched fault: the coalesced view plus what the GA100 cancel and the fallback report need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ga100Fault {
    pub fault: CoalescedFault,
    pub client_type: ClientType,
    /// The first packet of this fault as the MMU wrote it (for `0x2080_0177`).
    pub raw: [u32; 8],
    /// Set by [`Plan::classify`].
    pub disposition: Disposition,
}

/// What [`Plan::classify`] decided for one fetched fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Pending,
    Mapped,
    AlreadyMapped,
    /// No live channel owns the instance pointer.
    Stale,
    /// Unserviceable prefetch: dropped.
    Prefetch,
    Fatal,
}

impl Ga100Fault {
    pub const fn empty() -> Self {
        Self {
            fault: CoalescedFault::empty(),
            client_type: ClientType::Gpc,
            raw: [0; 8],
            disposition: Disposition::Pending,
        }
    }

    /// Same uTLB: `(GPC, client, client type)` (`fault_source.utlb_id` is derived from these,
    /// `uvm_volta_fault_buffer.c:358-369`).
    pub const fn same_utlb(&self, other: &Self) -> bool {
        self.fault.gpc_id == other.fault.gpc_id
            && self.fault.client_id == other.fault.client_id
            && matches!(
                (self.client_type, other.client_type),
                (ClientType::Gpc, ClientType::Gpc) | (ClientType::Hub, ClientType::Hub)
            )
    }
}

/// Software state of one GPU's replayable ring (`uvm_replayable_fault_buffer_t` subset).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ga100Ring {
    pub entries: u32,
    pub cached_get: u32,
    pub cached_put: u32,
    pub overflows: u32,
    pub corrupted: u32,
    /// Index of the entry the last fetches stalled on, and how many fetches in a row did.
    pub stall_get: u32,
    pub stall_polls: u32,
    /// Entries skipped because they never became valid ([`STALL_SKIP_POLLS`]).
    pub skipped: u32,
}

/// Outcome of one fetch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FetchStats {
    pub raw: u32,
    pub coalesced: u32,
    /// An entry before `PUT` never became valid within [`ENTRY_SPINS`].
    pub stalled: bool,
    /// Entries passed over after [`STALL_SKIP_POLLS`] stalled fetches on them.
    pub skipped: u32,
}

/// Fetches in a row that may stall on one entry before it is passed over. `PUT` moved past it, so
/// the MMU reserved it; a packet lands within microseconds, and one that is still missing after
/// this many polls (at least 64 ticks) never will: a stale `GET`/`PUT` pair or a lost write. Stock
/// spins on such an entry without bound (`UVM_SPIN_WHILE`, `uvm_gpu_replayable_faults.c:896-907`),
/// which on a ring with no live writer at that index hangs every later fault. The request behind
/// a skipped entry, if any, faults again after the next `REPLAY_START`.
pub const STALL_SKIP_POLLS: u32 = 64;

impl Ga100Ring {
    pub const fn new(entries: u32) -> Self {
        Self {
            entries,
            cached_get: 0,
            cached_put: 0,
            overflows: 0,
            corrupted: 0,
            stall_get: 0,
            stall_polls: 0,
            skipped: 0,
        }
    }

    /// Takes over the hardware pointers of a newly enabled buffer. The ring is freshly zeroed, so
    /// entries in `[get, put)` can never become valid: they were reserved by an earlier
    /// registration (GSP-RM's enable path writes only `LO`/`HI`/`SIZE`,
    /// `kgmmuEnableFaultBuffer_GV100`, `kern_gmmu_gv100.c:1458-1517`; RM only notes that a disable
    /// zeroes the hardware `GET`, `kern_gmmu_tu102.c:585-588`, and nvidia_rs does no FLR). The
    /// caller writes `GET := PUT` when they differ ([`Registry::ensure_registered`]).
    pub fn adopt(&mut self, put: u32) {
        let p = if self.entries == 0 {
            0
        } else {
            put % self.entries
        };
        self.cached_get = p;
        self.cached_put = p;
        self.stall_get = 0;
        self.stall_polls = 0;
    }

    /// Stock's fast paths of `uvm_parent_gpu_replayable_faults_pending` without a register read:
    /// a known unconsumed range, or `VALID` set on the entry at `GET`. When `PUT` moved past
    /// `GET`, the entry at `GET` is being written and turns valid, so polling this alone finds
    /// every fault.
    pub fn has_pending(&self, mem: &mut impl RingMem) -> bool {
        if self.entries == 0 || self.cached_get >= self.entries || mem.entries() < self.entries {
            return false;
        }
        self.cached_get != self.cached_put || entry_valid(mem, self.cached_get)
    }

    fn note_put(&mut self, put: PutReg) {
        if put.overflow {
            self.overflows = self.overflows.saturating_add(1);
        }
        if put.getptr_corrupted {
            self.corrupted = self.corrupted.saturating_add(1);
        }
        self.cached_put = put.ptr % self.entries;
    }

    /// `fetch_fault_buffer_entries` in `FAULT_FETCH_MODE_BATCH_READY` (`uvm_gpu_replayable_faults.c:844-986`):
    /// reads `PUT` only when the cached range is used up, takes valid entries up to it (at most
    /// `max_raw`, and only while `out` has room), clears each entry's `VALID` after parsing
    /// (`uvm_hal_volta_fault_buffer_parse_replayable_entry`, `uvm_volta_fault_buffer.c:400-438`), merges
    /// non-fatal duplicates on `(instance, page)` keeping the most intrusive access type, and writes
    /// `GET` when it moved (`write_get`, `uvm_gpu_replayable_faults.c:558-572`).
    pub fn fetch(
        &mut self,
        io: &mut impl VfRegs,
        mem: &mut impl RingMem,
        out: &mut [Ga100Fault],
        max_raw: u32,
    ) -> Result<FetchStats, NvStatus> {
        let mut stats = FetchStats::default();
        if self.entries == 0 || mem.entries() < self.entries || out.is_empty() {
            return Ok(stats);
        }
        if self.cached_get == self.cached_put {
            let put = read_put(io)?;
            self.note_put(put);
        }
        let start = self.cached_get;
        let mut get = start;
        let put = self.cached_put;
        let mut coalesced = 0usize;
        while get != put && stats.raw < max_raw {
            if !entry_valid(mem, get) {
                // Something to work on already: do the rest later. Else wait for it, bounded.
                if stats.raw > 0 || stats.skipped > 0 {
                    break;
                }
                let mut spins = 0u32;
                while spins < ENTRY_SPINS && !entry_valid(mem, get) {
                    mem.relax();
                    spins += 1;
                }
                if !entry_valid(mem, get) {
                    if self.stall_polls > 0 && self.stall_get == get {
                        self.stall_polls = self.stall_polls.saturating_add(1);
                    } else {
                        self.stall_get = get;
                        self.stall_polls = 1;
                    }
                    if self.stall_polls < STALL_SKIP_POLLS {
                        stats.stalled = true;
                        break;
                    }
                    // Never written: pass over it (there is no VALID to clear).
                    self.stall_polls = 0;
                    self.skipped = self.skipped.saturating_add(1);
                    stats.skipped += 1;
                    get += 1;
                    if get == self.entries {
                        get = 0;
                    }
                    continue;
                }
            }
            self.stall_polls = 0;
            mem.acquire();
            let raw = read_packet(mem, get);
            let pkt = FaultPacket::decode(&raw);
            let c = CoalescedFault::from_packet(&pkt);
            let client_type = pkt.client_type;
            let mut merged = false;
            // Duplicates merge only within one uTLB (`is_last_tlb_fault`,
            // `uvm_gpu_replayable_faults.c:792-810`): the cancel targets uTLBs, so every uTLB
            // with a pending fault must stay visible.
            if !c.is_fatal {
                for existing in out[..coalesced].iter_mut() {
                    let same_utlb = existing.fault.gpc_id == c.gpc_id
                        && existing.fault.client_id == c.client_id
                        && existing.client_type == client_type;
                    if !same_utlb {
                        continue;
                    }
                    let e = &mut existing.fault;
                    if !e.is_fatal
                        && e.inst_ptr == c.inst_ptr
                        && e.inst_aperture == c.inst_aperture
                        && e.page_va == c.page_va
                    {
                        e.access_type_mask |= c.access_type_mask;
                        e.num_instances = e.num_instances.saturating_add(1);
                        if access_intrusiveness(c.access_type) > access_intrusiveness(e.access_type)
                        {
                            e.access_type = c.access_type;
                        }
                        merged = true;
                        break;
                    }
                }
            }
            if !merged {
                if coalesced >= out.len() {
                    // No room: leave this entry (still valid) for the next batch.
                    break;
                }
                let dst = &mut out[coalesced];
                copy_fault(&mut dst.fault, &c);
                dst.client_type = client_type;
                copy_words(&mut dst.raw, &raw);
                dst.disposition = Disposition::Pending;
                coalesced += 1;
            }
            entry_clear_valid(mem, get);
            stats.raw += 1;
            get += 1;
            if get == self.entries {
                get = 0;
            }
        }
        if get != start {
            self.cached_get = get;
            write_get(io, get)?;
        }
        stats.coalesced = coalesced as u32;
        Ok(stats)
    }

    /// `fault_buffer_flush_locked` (`uvm_gpu_replayable_faults.c:613-672`): optionally re-reads `PUT`
    /// (`UVM_GPU_BUFFER_FLUSH_MODE_UPDATE_PUT`), skips every entry up to it (clearing `VALID`, waiting
    /// boundedly for entries still being written), writes `GET`, and replays (`REPLAY_START`).
    /// Returns the number of entries discarded.
    pub fn flush(
        &mut self,
        io: &mut impl VfRegs,
        mem: &mut impl RingMem,
        update_put: bool,
    ) -> Result<u32, NvStatus> {
        if self.entries == 0 || mem.entries() < self.entries {
            return Ok(0);
        }
        if update_put {
            let put = read_put(io)?;
            self.note_put(put);
        }
        let start = self.cached_get;
        let mut get = start;
        let put = self.cached_put;
        let mut skipped = 0u32;
        while get != put {
            let mut spins = 0u32;
            while spins < ENTRY_SPINS && !entry_valid(mem, get) {
                mem.relax();
                spins += 1;
            }
            if !entry_valid(mem, get) {
                // Leave it for the next pass rather than skip an entry still being written.
                break;
            }
            entry_clear_valid(mem, get);
            skipped += 1;
            get += 1;
            if get == self.entries {
                get = 0;
            }
        }
        if get != start {
            self.cached_get = get;
            write_get(io, get)?;
        }
        vf_invalidate(io, &encode_replay_start())?;
        Ok(skipped)
    }
}

// ============================================================================================
// 4. Classification and commit of one batch
// ============================================================================================

/// The channel a fault came from, as the kernel resolves it from the instance pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultOwner {
    /// RM client and VA space object of the channel (the UVM tree lookup key).
    pub client: u32,
    pub space: u32,
    /// Identity of the channel (`client << 32 | object`), to report it once.
    pub key: u64,
    /// Hardware ChID when known (RC_TRIGGERED records name it).
    pub chid: Option<u32>,
    /// The faulting space's page directory when nvidia_rs installed it (UVM tree root).
    pub pdb: Option<(u64, bool)>,
}

/// What the kernel does with one fault.
pub trait Ga100FaultHandler {
    /// The live channel whose instance block is `fault.inst_ptr`, or `None` for a stale entry
    /// (stock flushes those instead of cancelling: `translate_instance_ptrs`,
    /// `uvm_gpu_replayable_faults.c:1088-1107`).
    fn resolve(&mut self, fault: &CoalescedFault) -> Option<FaultOwner>;
    /// Services a non-fatal fault of a resolved channel (maps a UVM-managed page and flushes the TLB
    /// of the trees it went into), or returns `Cancel`.
    fn map(&mut self, fault: &CoalescedFault, owner: &FaultOwner) -> FaultMapResult;
}

/// One uTLB to cancel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CancelTarget {
    pub gpc_id: u8,
    pub client_id: u8,
    pub client_type: ClientType,
    /// The form this cancel is written in ([`CancelForm::effective`]): a `SpacePdb` uTLB that two
    /// spaces faulted on, or whose space has no usable directory, goes out as `AllPdb`.
    pub form: CancelForm,
    /// The page directory of a `SpacePdb` cancel.
    pub pdb: Option<(u64, bool)>,
    /// Set by [`Plan::commit`] once the invalidate completed.
    pub issued: bool,
}

impl CancelTarget {
    pub const fn empty() -> Self {
        Self {
            gpc_id: 0,
            client_id: 0,
            client_type: ClientType::Gpc,
            form: CancelForm::AllPdb,
            pdb: None,
            issued: false,
        }
    }

    /// The `MMU_INVALIDATE` operation of this cancel.
    pub const fn encode(&self) -> Option<VfInvalidate> {
        encode_cancel_targeted(
            self.gpc_id,
            self.client_id,
            self.client_type,
            self.form,
            self.pdb,
        )
    }
}

/// A fatal fault worth a log line and, with `gsp_replay_report_fatal`, a deferred report: the
/// first per channel in a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FatalRecord {
    pub fault: CoalescedFault,
    pub client_type: ClientType,
    pub raw: [u32; 8],
    pub owner: Option<FaultOwner>,
    /// No cancel can express this uTLB (ids too wide): report it at once.
    pub uncancellable: bool,
    /// Bit `i` set: `Plan::cancels[i]` targets a uTLB this channel faulted on.
    pub cancel_mask: u64,
    /// A uTLB of this channel did not fit [`MAX_CANCELS`]: it is cancelled in a later batch.
    pub deferred: bool,
}

impl FatalRecord {
    pub const fn empty() -> Self {
        Self {
            fault: CoalescedFault::empty(),
            client_type: ClientType::Gpc,
            raw: [0; 8],
            owner: None,
            uncancellable: false,
            cancel_mask: 0,
            deferred: false,
        }
    }
}

/// Distinct uTLBs cancelled per batch; more wait for the next batch (they fault again after the
/// flush replays them). At most 64: [`FatalRecord::cancel_mask`] has a bit per cancel.
pub const MAX_CANCELS: usize = 64;
const _: () = assert!(MAX_CANCELS <= 64);
/// Fatal records kept per batch (one per channel).
pub const MAX_FATAL_RECORDS: usize = 16;

/// Plan of one batch: built by [`Plan::classify`] without register access, carried out by
/// [`Plan::commit`] under the session's RPC guard.
pub struct Plan {
    pub mapped: u32,
    pub already_mapped: u32,
    /// Prefetch faults that could not be serviced: dropped, never cancelled
    /// (`mark_fault_invalid_prefetch`, `uvm_gpu_replayable_faults.c:1214-1228`, 1280-1281).
    pub dropped_prefetch: u32,
    /// Their raw instances (`num_invalid_prefetch_faults += num_instances`, `:1227`): the input of
    /// the prefetch throttle ([`PrefetchThrottle`]).
    pub invalid_prefetch: u32,
    /// Faults of no live channel.
    pub stale: u32,
    pub fatal: u32,
    pub cancels: [CancelTarget; MAX_CANCELS],
    pub ncancels: usize,
    /// Distinct uTLBs that did not fit `cancels`.
    pub cancels_deferred: u32,
    pub records: [FatalRecord; MAX_FATAL_RECORDS],
    pub nrecords: usize,
}

/// Outcome of [`Plan::commit`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitStats {
    pub cancels_issued: u32,
    pub flushed: u32,
    pub replayed: bool,
}

impl Default for Plan {
    fn default() -> Self {
        Self::new()
    }
}

impl Plan {
    pub const fn new() -> Self {
        Self {
            mapped: 0,
            already_mapped: 0,
            dropped_prefetch: 0,
            invalid_prefetch: 0,
            stale: 0,
            fatal: 0,
            cancels: [CancelTarget::empty(); MAX_CANCELS],
            ncancels: 0,
            cancels_deferred: 0,
            records: [FatalRecord::empty(); MAX_FATAL_RECORDS],
            nrecords: 0,
        }
    }

    /// Resets in place (the plan lives in static storage: never build one on the stack).
    pub fn reset(&mut self) {
        self.mapped = 0;
        self.already_mapped = 0;
        self.dropped_prefetch = 0;
        self.invalid_prefetch = 0;
        self.stale = 0;
        self.fatal = 0;
        self.ncancels = 0;
        self.cancels_deferred = 0;
        self.nrecords = 0;
    }

    /// Queues the cancel of `f`'s uTLB in `form` (for `SpacePdb`, with the space's `pdb`) and
    /// returns its index, or `None` when [`MAX_CANCELS`] distinct uTLBs are queued already.
    fn add_cancel(
        &mut self,
        f: &Ga100Fault,
        form: CancelForm,
        pdb: Option<(u64, bool)>,
    ) -> Option<usize> {
        let (form, pdb) = form.effective(pdb);
        let (gpc, client, ty) = (f.fault.gpc_id, f.fault.client_id, f.client_type);
        let mut i = 0usize;
        while i < self.ncancels {
            let c = &mut self.cancels[i];
            if c.gpc_id == gpc && c.client_id == client && c.client_type == ty {
                // Two spaces on one uTLB: no single page directory names both.
                if c.form != form || c.pdb != pdb {
                    c.form = CancelForm::AllPdb;
                    c.pdb = None;
                }
                return Some(i);
            }
            i += 1;
        }
        if self.ncancels < MAX_CANCELS {
            let idx = self.ncancels;
            let c = &mut self.cancels[idx];
            c.gpc_id = gpc;
            c.client_id = client;
            c.client_type = ty;
            c.form = form;
            c.pdb = pdb;
            c.issued = false;
            self.ncancels += 1;
            Some(idx)
        } else {
            self.cancels_deferred = self.cancels_deferred.saturating_add(1);
            None
        }
    }

    fn add_record(
        &mut self,
        f: &Ga100Fault,
        owner: Option<FaultOwner>,
        uncancellable: bool,
        cancel: Option<usize>,
        deferred: bool,
    ) {
        let key = owner.map(|o| o.key);
        let bit = match cancel {
            Some(i) if i < 64 => 1u64 << i,
            _ => 0,
        };
        let mut i = 0usize;
        while i < self.nrecords {
            let r = &mut self.records[i];
            if r.owner.map(|o| o.key) == key {
                r.uncancellable |= uncancellable;
                r.cancel_mask |= bit;
                r.deferred |= deferred;
                return;
            }
            i += 1;
        }
        if self.nrecords < MAX_FATAL_RECORDS {
            let r = &mut self.records[self.nrecords];
            copy_fault(&mut r.fault, &f.fault);
            r.client_type = f.client_type;
            copy_words(&mut r.raw, &f.raw);
            r.owner = owner;
            r.uncancellable = uncancellable;
            r.cancel_mask = bit;
            r.deferred = deferred;
            self.nrecords += 1;
        }
    }

    /// Classifies the fetched faults (`service_fault_batch` + `mark_fault_fatal`): a fault of no
    /// live channel is stale; a non-fatal fault goes to the handler; a prefetch the handler cannot
    /// service is dropped; everything else is fatal and its uTLB is queued for a cancel in `form`
    /// (module parameter `gsp_replay_cancel_form`).
    pub fn classify(
        &mut self,
        faults: &mut [Ga100Fault],
        handler: &mut impl Ga100FaultHandler,
        form: CancelForm,
    ) {
        self.reset();
        let mut i = 0usize;
        while i < faults.len() {
            let (inst, inst_aperture, page, is_fatal, access) = {
                let f = &faults[i].fault;
                (f.inst_ptr, f.inst_aperture, f.page_va, f.is_fatal, f.access_type)
            };
            // A page another uTLB faulted on earlier in the batch is not mapped twice,
            // only when the instance address AND aperture match the same channel owner.
            let mut earlier = None;
            let mut j = 0usize;
            while j < i {
                let e = &faults[j];
                if e.fault.inst_ptr == inst
                    && e.fault.inst_aperture == inst_aperture
                    && e.fault.page_va == page
                    && e.fault.is_fatal == is_fatal
                {
                    earlier = Some(e.disposition);
                    break;
                }
                j += 1;
            }
            let Some(owner) = handler.resolve(&faults[i].fault) else {
                self.stale += 1;
                faults[i].disposition = Disposition::Stale;
                i += 1;
                continue;
            };
            let mut fatal = is_fatal;
            if !fatal {
                let result = match earlier {
                    Some(Disposition::Mapped) | Some(Disposition::AlreadyMapped) => {
                        FaultMapResult::AlreadyMapped { pdb_phys: 0 }
                    }
                    Some(Disposition::Fatal) | Some(Disposition::Prefetch) => {
                        FaultMapResult::Cancel
                    }
                    _ => handler.map(&faults[i].fault, &owner),
                };
                match result {
                    FaultMapResult::Mapped { .. } => {
                        self.mapped += 1;
                        faults[i].disposition = Disposition::Mapped;
                        i += 1;
                        continue;
                    }
                    FaultMapResult::AlreadyMapped { .. } => {
                        self.already_mapped += 1;
                        faults[i].disposition = Disposition::AlreadyMapped;
                        i += 1;
                        continue;
                    }
                    FaultMapResult::Cancel => fatal = true,
                }
            }
            // Prefetches never trigger a cancel: they go away on replay (cancel algorithm note,
            // `uvm_gpu_replayable_faults.c:2723-2725`).
            if fatal && access == AccessType::Prefetch {
                self.dropped_prefetch += 1;
                self.invalid_prefetch = self
                    .invalid_prefetch
                    .saturating_add(faults[i].fault.num_instances.max(1));
                faults[i].disposition = Disposition::Prefetch;
                i += 1;
                continue;
            }
            self.fatal += 1;
            faults[i].disposition = Disposition::Fatal;
            let f = &faults[i];
            let expressible = encode_cancel_targeted(
                f.fault.gpc_id,
                f.fault.client_id,
                f.client_type,
                CancelForm::AllPdb,
                None,
            )
            .is_some();
            let (cancel, deferred) = if expressible {
                let idx = self.add_cancel(f, form, owner.pdb);
                (idx, idx.is_none())
            } else {
                (None, false)
            };
            self.add_record(f, Some(owner), !expressible, cancel, deferred);
            i += 1;
        }
    }

    /// Carries out the plan under the RPC guard: one `REPLAY_CANCEL_TARGETED` per queued uTLB, then
    /// the flush of `cancel_faults_all` / `service_fault_batch_for_cancel` (`UPDATE_PUT`, which
    /// discards the duplicates each cancel's implicit replay brings in) or, without cancels, the
    /// `UVM_PERF_FAULT_REPLAY_POLICY_BATCH_FLUSH` flush of the cached range, and `REPLAY_START`.
    /// The first invalidate that fails (lost GPU, or `TRIGGER` stuck for [`INVALIDATE_POLLS`]) ends
    /// the commit, so the RPC mutex is never held for more than one timeout; the faults come back
    /// on the next poll. Each cancel that completed is marked `issued`.
    pub fn commit(
        &mut self,
        ring: &mut Ga100Ring,
        io: &mut impl VfRegs,
        mem: &mut impl RingMem,
    ) -> Result<CommitStats, NvStatus> {
        let mut stats = CommitStats::default();
        let mut i = 0usize;
        while i < self.ncancels {
            if let Some(op) = self.cancels[i].encode() {
                vf_invalidate(io, &op)?;
                self.cancels[i].issued = true;
                stats.cancels_issued += 1;
            }
            i += 1;
        }
        stats.flushed = ring.flush(io, mem, self.ncancels > 0)?;
        stats.replayed = true;
        Ok(stats)
    }

    /// How many cancels [`Plan::commit`] issued (all of them unless it failed part-way).
    pub fn issued_count(&self) -> u32 {
        let mut n = 0u32;
        let mut i = 0usize;
        while i < self.ncancels {
            if self.cancels[i].issued {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// The cancels [`Plan::commit`] issued on `rec`'s uTLBs: how many, and the
    /// [`CancelForm::log_bit`]s of the forms they went out in.
    pub fn issued_for(&self, rec: &FatalRecord) -> (u32, u8) {
        let mut n = 0u32;
        let mut forms = 0u8;
        let mut i = 0usize;
        while i < self.ncancels {
            let c = &self.cancels[i];
            if rec.cancel_mask & (1u64 << i) != 0 && c.issued {
                n += 1;
                forms |= c.form.log_bit();
            }
            i += 1;
        }
        (n, forms)
    }
}

// ============================================================================================
// 5. Fallback report (`gsp_replay_report_fatal`)
// ============================================================================================

/// How long a cancelled fault may go without an `RC_TRIGGERED` for its channel before the raw
/// packet is reported with `0x2080_0177` (design: about 100 ms).
pub const REPORT_DELAY_NS: u64 = 100_000_000;
/// Channels tracked at once.
pub const MAX_REPORTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingReport {
    pub active: bool,
    /// Reported already: kept (and never armed again) until the channel is gone.
    pub reported: bool,
    pub key: u64,
    pub inst_ptr: u64,
    pub chid: Option<u32>,
    pub deadline_ns: u64,
    /// RC_TRIGGERED count of the GPU when armed (used when the ChID is unknown).
    pub rc_count: u64,
    pub raw: [u32; 8],
}

impl PendingReport {
    /// Back to [`PendingReport::empty`] in place.
    pub fn reset(&mut self) {
        self.active = false;
        self.reported = false;
        self.key = 0;
        self.inst_ptr = 0;
        self.chid = None;
        self.deadline_ns = 0;
        self.rc_count = 0;
        let mut i = 0usize;
        while i < 8 {
            self.raw[i] = core::hint::black_box(0);
            i += 1;
        }
    }

    fn copy_from(&mut self, src: &PendingReport) {
        self.active = src.active;
        self.reported = src.reported;
        self.key = src.key;
        self.inst_ptr = src.inst_ptr;
        self.chid = src.chid;
        self.deadline_ns = src.deadline_ns;
        self.rc_count = src.rc_count;
        copy_words(&mut self.raw, &src.raw);
    }

    pub const fn empty() -> Self {
        Self {
            active: false,
            reported: false,
            key: 0,
            inst_ptr: 0,
            chid: None,
            deadline_ns: 0,
            rc_count: 0,
            raw: [0; 8],
        }
    }
}

/// The `NV_VGPU_MSG_EVENT_RC_TRIGGERED` records of one GPU, as the GSP event paths note them
/// (the kernel keeps them in atomics: a ChID bitmap and a count).
pub trait RcLedger {
    /// Forgets the RC_TRIGGERED records seen for `chid` so far.
    fn reset(&mut self, chid: u32);
    /// Whether an RC_TRIGGERED settles a report armed when the GPU's count was `armed_count`:
    /// one naming `chid` since its last [`RcLedger::reset`], or, for a ChID that is unknown or
    /// beyond what the ledger tracks, any RC of the GPU since then.
    fn seen(&mut self, chid: Option<u32>, armed_count: u64) -> bool;
    /// RC_TRIGGERED records of the GPU so far.
    fn count(&mut self) -> u64;
}

/// Deferred `0x2080_0177` reports of one GPU, at most one per channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingReports {
    pub slots: [PendingReport; MAX_REPORTS],
}

impl Default for PendingReports {
    fn default() -> Self {
        Self::new()
    }
}

impl PendingReports {
    pub const fn new() -> Self {
        Self {
            slots: [PendingReport::empty(); MAX_REPORTS],
        }
    }

    pub fn clear(&mut self) {
        for s in self.slots.iter_mut() {
            s.reset();
        }
    }

    /// Arms a report for the channel of `rec` (due `delay_ns` from `now_ns`; 0 = at once).
    /// `false` when the channel is unknown, already armed or reported, or the table is full.
    pub fn arm(&mut self, rec: &FatalRecord, now_ns: u64, delay_ns: u64, rc_count: u64) -> bool {
        let Some(owner) = rec.owner else {
            return false;
        };
        if self.slots.iter().any(|s| s.active && s.key == owner.key) {
            return false;
        }
        let Some(slot) = self.slots.iter_mut().find(|s| !s.active) else {
            return false;
        };
        slot.active = true;
        slot.reported = false;
        slot.key = owner.key;
        slot.inst_ptr = rec.fault.inst_ptr;
        slot.chid = owner.chid;
        slot.deadline_ns = now_ns.saturating_add(delay_ns);
        slot.rc_count = rc_count;
        copy_words(&mut slot.raw, &rec.raw);
        true
    }

    /// Arms a report for each record's channel (due [`REPORT_DELAY_NS`] after `now_ns`, at once for
    /// an uncancellable one) and, only for a channel armed now, forgets the RC_TRIGGERED records
    /// `ledger` holds for it: an RC that the next cancel causes then counts, an older one does not.
    /// A channel armed in an earlier batch keeps what the ledger saw since: its RC may already have
    /// arrived, and the duplicates of its faults keep coming until its context is gone. Call it
    /// before the batch's cancels are written. Returns how many were armed.
    pub fn arm_records(
        &mut self,
        records: &[FatalRecord],
        now_ns: u64,
        ledger: &mut impl RcLedger,
    ) -> u32 {
        let rc_count = ledger.count();
        let mut armed = 0u32;
        for rec in records {
            let delay = if rec.uncancellable {
                0
            } else {
                REPORT_DELAY_NS
            };
            if self.arm(rec, now_ns, delay, rc_count) {
                armed += 1;
                if let Some(chid) = rec.owner.and_then(|o| o.chid) {
                    ledger.reset(chid);
                }
            }
        }
        armed
    }

    /// [`PendingReports::poll`] against `ledger` ([`RcLedger::seen`]).
    pub fn settle(
        &mut self,
        now_ns: u64,
        ledger: &mut impl RcLedger,
        out: &mut [PendingReport],
    ) -> usize {
        self.poll(now_ns, |chid, armed_count| ledger.seen(chid, armed_count), out)
    }

    /// Drops entries whose channel is gone (`alive(key, inst_ptr)` false), so a new channel at the
    /// same address can be reported again.
    pub fn forget_dead(&mut self, mut alive: impl FnMut(u64, u64) -> bool) {
        for s in self.slots.iter_mut() {
            if s.active && !alive(s.key, s.inst_ptr) {
                s.reset();
            }
        }
    }

    /// Drops every entry of the instance block at `inst_ptr` (its channel is being freed).
    pub fn forget_instance(&mut self, inst_ptr: u64) {
        let inst = inst_ptr & !0xfff;
        for s in self.slots.iter_mut() {
            if s.active && (s.inst_ptr & !0xfff) == inst {
                s.reset();
            }
        }
    }

    /// Settles due entries: an entry whose channel saw an RC since it was armed (`rc_seen(chid,
    /// rc_count)`) is done without a report; one past its deadline without an RC is returned in
    /// `out` (at most `out.len()`) and marked reported. Returns how many were written to `out`.
    pub fn poll(
        &mut self,
        now_ns: u64,
        mut rc_seen: impl FnMut(Option<u32>, u64) -> bool,
        out: &mut [PendingReport],
    ) -> usize {
        let mut n = 0usize;
        for s in self.slots.iter_mut() {
            if !s.active || s.reported {
                continue;
            }
            if rc_seen(s.chid, s.rc_count) {
                // GSP-RM RC'd the channel: nothing to report; remember it as handled.
                s.reported = true;
                continue;
            }
            if now_ns >= s.deadline_ns && n < out.len() {
                out[n].copy_from(s);
                n += 1;
                s.reported = true;
            }
        }
        n
    }

    pub fn any_due(&self) -> bool {
        self.slots.iter().any(|s| s.active && !s.reported)
    }

    pub fn any_active(&self) -> bool {
        self.slots.iter().any(|s| s.active)
    }
}

// ============================================================================================
// 6. Per-GPU registration state, default-off guarantee and teardown order
// ============================================================================================

/// Lifecycle of one GPU's replayable buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    Free,
    /// Registered with GSP-RM and serviced by the poller.
    Registered,
    /// Teardown started: the poller skips it.
    Stopping,
}

/// First delay after a failed commit or flush, doubled per further failure in a row up to
/// [`BACKOFF_MAX_NS`]. An attempt may hold the GSP RPC mutex for two [`INVALIDATE_POLLS`] waits,
/// so a wedged invalidate unit must not be retried every tick.
pub const BACKOFF_BASE_NS: u64 = 8_000_000;
pub const BACKOFF_MAX_NS: u64 = 4_000_000_000;

/// Backoff of one slot's register work after failures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Backoff {
    /// Failures in a row.
    pub streak: u32,
    /// No register work before this time.
    pub retry_at_ns: u64,
}

impl Backoff {
    pub const fn new() -> Self {
        Self {
            streak: 0,
            retry_at_ns: 0,
        }
    }

    pub const fn ready(&self, now_ns: u64) -> bool {
        self.streak == 0 || now_ns >= self.retry_at_ns
    }

    /// Records a failure at `now_ns`; returns the delay before the next attempt.
    pub fn fail(&mut self, now_ns: u64) -> u64 {
        self.streak = self.streak.saturating_add(1);
        let shift = (self.streak - 1).min(16);
        let delay = BACKOFF_BASE_NS
            .saturating_mul(1u64 << shift)
            .min(BACKOFF_MAX_NS);
        self.retry_at_ns = now_ns.saturating_add(delay);
        delay
    }

    pub fn succeed(&mut self) {
        self.streak = 0;
        self.retry_at_ns = 0;
    }
}

/// `max_batch_size` of stock's prefetch throttle (`UVM_PERF_FAULT_BATCH_COUNT_DEFAULT`,
/// `uvm_gpu_replayable_faults.c:73`).
pub const PREFETCH_BATCH: u32 = 256;
/// `UVM_PERF_REENABLE_PREFETCH_FAULTS_LAPSE_MSEC_DEFAULT` (`uvm_gpu_replayable_faults.c:65`).
pub const PREFETCH_REENABLE_NS: u64 = 1_000_000_000;

/// Stock's prefetch throttle (`enable_disable_prefetch_faults`, `uvm_gpu_replayable_faults.c:2877-2903`):
/// prefetch faults go off when a batch's invalid prefetch instances exceed two thirds of
/// [`PREFETCH_BATCH`], and back on [`PREFETCH_REENABLE_NS`] after that. nvidia_rs maps managed
/// memory eagerly, so a prefetch fault is almost always invalid, and each batch of them costs a
/// flush and a `REPLAY_START` under the RPC mutex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefetchThrottle {
    pub enabled: bool,
    pub disabled_at_ns: u64,
}

impl PrefetchThrottle {
    /// On, as `fault_buffer_reinit_replayable_faults` leaves them (`:119-135`, 215-218).
    pub const fn new() -> Self {
        Self {
            enabled: true,
            disabled_at_ns: 0,
        }
    }

    /// `Some(enable)` when the filter should change after a batch with `invalid` invalid prefetch
    /// instances.
    pub const fn decide(&self, invalid: u32, now_ns: u64) -> Option<bool> {
        if self.enabled {
            if invalid as u64 * 3 > PREFETCH_BATCH as u64 * 2 {
                Some(false)
            } else {
                None
            }
        } else if now_ns.saturating_sub(self.disabled_at_ns) > PREFETCH_REENABLE_NS {
            Some(true)
        } else {
            None
        }
    }

    /// The filter was set to `enable` at `now_ns`.
    pub fn applied(&mut self, enable: bool, now_ns: u64) {
        self.enabled = enable;
        if !enable {
            self.disabled_at_ns = now_ns;
        }
    }
}

/// One GPU's replayable buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayableSlot {
    pub gpu_id: u32,
    pub state: SlotState,
    /// GSP-RM session the buffer was registered with.
    pub generation: u64,
    /// Session DMA handle, device (DMA) address and CPU address of the ring.
    pub handle: u64,
    pub dma: u64,
    pub cpu: usize,
    pub geometry: RingGeometry,
    pub ring: Ga100Ring,
    pub reports: PendingReports,
    /// A commit failed after its faults were consumed: the next poll flushes and replays first,
    /// so the faulted requests come back instead of waiting in their uTLBs.
    pub replay_due: bool,
    pub backoff: Backoff,
    pub prefetch: PrefetchThrottle,
    /// Session generation that registers nothing more: its registration failed, or a teardown
    /// ended it (a free slot then carries only `gpu_id` and this mark).
    pub failed_generation: u64,
    pub batches: u64,
    pub faults: u64,
    pub cancels: u64,
}

impl ReplayableSlot {
    /// Back to [`ReplayableSlot::empty`] in place (the slot is far too large for a stack copy).
    pub fn clear(&mut self) {
        self.gpu_id = 0;
        self.state = SlotState::Free;
        self.generation = 0;
        self.handle = 0;
        self.dma = 0;
        self.cpu = 0;
        self.geometry.size = 0;
        self.geometry.entries = 0;
        self.geometry.pages = 0;
        self.ring.entries = 0;
        self.ring.cached_get = 0;
        self.ring.cached_put = 0;
        self.ring.overflows = 0;
        self.ring.corrupted = 0;
        self.ring.stall_get = 0;
        self.ring.stall_polls = 0;
        self.ring.skipped = 0;
        self.reports.clear();
        self.replay_due = false;
        self.backoff.succeed();
        self.prefetch.enabled = true;
        self.prefetch.disabled_at_ns = 0;
        self.failed_generation = 0;
        self.batches = 0;
        self.faults = 0;
        self.cancels = 0;
    }

    pub const fn empty() -> Self {
        Self {
            gpu_id: 0,
            state: SlotState::Free,
            generation: 0,
            handle: 0,
            dma: 0,
            cpu: 0,
            geometry: RingGeometry {
                size: 0,
                entries: 0,
                pages: 0,
            },
            ring: Ga100Ring::new(0),
            reports: PendingReports::new(),
            replay_due: false,
            backoff: Backoff::new(),
            prefetch: PrefetchThrottle::new(),
            failed_generation: 0,
            batches: 0,
            faults: 0,
            cancels: 0,
        }
    }
}

/// A ring allocated in the session's DMA set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingAlloc {
    pub handle: u64,
    pub dma: u64,
    pub cpu: usize,
}

/// Log events (the kernel prints them; see `nv_rs_gsp_fault_log`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum LogEvent {
    Registered = 1,
    RegisterFailed = 2,
    Unregistered = 3,
    UnregisterFailedLeaked = 4,
    SessionGoneLeaked = 5,
    Cancel = 6,
    Batch = 7,
    Report = 8,
    ReportFailed = 9,
    Stalled = 10,
    Stale = 11,
    CommitFailed = 12,
    HwState = 13,
    /// An entry that never became valid was passed over ([`STALL_SKIP_POLLS`]).
    SkippedUnwritten = 14,
    /// Register work of a slot paused after a failure ([`Backoff`]).
    Backoff = 15,
    /// The prefetch throttle changed `PRF_FILTER` ([`PrefetchThrottle`]).
    Prefetch = 16,
    /// The ring was flushed because a channel's instance block is about to be freed.
    ChannelFlush = 17,
}

/// `d` of [`LogEvent::RegisterFailed`] and the disposition of a ring after an unconfirmed
/// registration: freed (0), or left to the session's DMA set with the unregister status.
pub const fn ring_disposition(unregister: Option<NvStatus>) -> u64 {
    match unregister {
        Some(st) if st.0 == 0 => 0,
        Some(st) => (1u64 << 32) | st.0 as u64,
        None => (1u64 << 32) | 0xffff_ffff,
    }
}

/// Everything the registry asks of the kernel: RPCs, the session's DMA set and the poller.
pub trait ReplayableOps {
    /// Generation of the live, non-fatal session of `gpu_id`.
    fn session_generation(&mut self, gpu_id: u32) -> Option<u64>;
    /// `0x2080_0a59` on the internal client.
    fn static_info(&mut self, gpu_id: u32) -> Result<GmmuStaticInfo, NvStatus>;
    /// Zeroed coherent memory in the DMA set of session `generation`.
    fn alloc_ring(&mut self, gpu_id: u32, generation: u64, bytes: u64) -> Option<RingAlloc>;
    /// `0x2080_0a9b` on the internal client.
    fn register(&mut self, gpu_id: u32, geometry: &RingGeometry, dma: u64) -> NvStatus;
    /// [`read_buffer_state`] on the live session `generation`.
    fn buffer_state(&mut self, gpu_id: u32, generation: u64) -> Option<VfBufferState>;
    /// [`write_get`] of `get` on the live session `generation`.
    fn write_get(&mut self, gpu_id: u32, generation: u64, get: u32) -> bool;
    /// [`set_prefetch_faults`] on the live session `generation` (`None`: not accessible).
    fn set_prefetch(&mut self, gpu_id: u32, generation: u64, enable: bool) -> Option<bool>;
    /// `0x2080_0a9c` on the internal client.
    fn unregister(&mut self, gpu_id: u32) -> NvStatus;
    /// [`force_disable_buffer`] on the live session `generation` (`None`: not accessible).
    fn force_disable(&mut self, gpu_id: u32, generation: u64) -> Option<bool>;
    /// Frees a ring of session `generation`, only while that session is the live one (else its
    /// memory stays with that session's DMA set).
    fn free_ring(&mut self, gpu_id: u32, generation: u64, handle: u64);
    fn start_poller(&mut self);
    /// Stops the poll work and waits for a running instance (`cancel_delayed_work_sync`).
    fn stop_poller_sync(&mut self);
    fn log(&mut self, event: LogEvent, gpu_id: u32, a: u64, b: u64, c: u64, d: u64);
}

pub const MAX_SLOTS: usize = 8;

/// All GPUs' replayable buffers. Every entry point does nothing at all while `enabled` is false
/// (module parameter `gsp_replayable_faults=0`): no RPC, no register access, no allocation.
pub struct Registry {
    pub slots: [ReplayableSlot; MAX_SLOTS],
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    pub const fn new() -> Self {
        Self {
            slots: [ReplayableSlot::empty(); MAX_SLOTS],
        }
    }

    pub fn slot(&self, gpu_id: u32) -> Option<usize> {
        if gpu_id == 0 {
            return None;
        }
        self.slots
            .iter()
            .position(|s| s.state != SlotState::Free && s.gpu_id == gpu_id)
    }

    /// Whether `gpu_id` has a buffer registered with its current session `generation`.
    pub fn is_registered(&self, gpu_id: u32, generation: u64) -> bool {
        self.slot(gpu_id).is_some_and(|i| {
            self.slots[i].state == SlotState::Registered && self.slots[i].generation == generation
        })
    }

    pub fn any_registered(&self) -> bool {
        self.slots.iter().any(|s| s.state == SlotState::Registered)
    }

    /// Whether a VA space sent to GSP-RM keeps `ENABLE_PAGE_FAULTING`. With `enabled` false this
    /// is `vas_replay` (module parameter `gsp_vas_replay`) and nothing else happens. With it, the
    /// GPU's replayable buffer is registered on first use and the flag is kept while it is
    /// registered for the live session (or, as before, whenever `vas_replay` asks for it).
    pub fn forward_page_faulting(
        &mut self,
        ops: &mut impl ReplayableOps,
        enabled: bool,
        vas_replay: bool,
        gpu_id: u32,
    ) -> bool {
        if !enabled {
            return vas_replay;
        }
        let registered = self.ensure_registered(ops, gpu_id);
        registered || vas_replay
    }

    /// Registers `gpu_id`'s replayable buffer with its live session unless done already (or
    /// failed already, or retired by a teardown, for this session). Caller holds
    /// `nv_rs_rmapi_lock`.
    pub fn ensure_registered(&mut self, ops: &mut impl ReplayableOps, gpu_id: u32) -> bool {
        if gpu_id == 0 {
            return false;
        }
        let Some(generation) = ops.session_generation(gpu_id) else {
            return false;
        };
        if let Some(i) = self.slot(gpu_id) {
            let s = &self.slots[i];
            if s.state == SlotState::Registered && s.generation == generation {
                return true;
            }
            // A slot of an older session (its teardown did not run): forget it without touching
            // its memory, which went with that session's DMA set.
            if s.generation != generation {
                ops.log(
                    LogEvent::SessionGoneLeaked,
                    gpu_id,
                    s.generation,
                    s.dma,
                    s.handle,
                    0,
                );
                self.slots[i].clear();
            } else {
                return false;
            }
        }
        if self
            .slots
            .iter()
            .any(|s| s.gpu_id == gpu_id && s.failed_generation == generation)
        {
            return false;
        }
        // A free slot, preferring one that carries no failure marker of another GPU.
        let Some(i) = self
            .slots
            .iter()
            .position(|s| s.state == SlotState::Free && (s.gpu_id == 0 || s.gpu_id == gpu_id))
            .or_else(|| self.slots.iter().position(|s| s.state == SlotState::Free))
        else {
            return false;
        };
        let info = match ops.static_info(gpu_id) {
            Ok(info) => info,
            Err(st) => {
                ops.log(LogEvent::RegisterFailed, gpu_id, 1, u64::from(st.0), 0, 0);
                self.mark_failed(i, gpu_id, generation);
                return false;
            }
        };
        let Some(geometry) = RingGeometry::from_size(info.replayable_size) else {
            ops.log(
                LogEvent::RegisterFailed,
                gpu_id,
                2,
                u64::from(info.replayable_size),
                0,
                0,
            );
            self.mark_failed(i, gpu_id, generation);
            return false;
        };
        let Some(alloc) = ops.alloc_ring(gpu_id, generation, geometry.alloc_bytes()) else {
            ops.log(
                LogEvent::RegisterFailed,
                gpu_id,
                3,
                geometry.alloc_bytes(),
                0,
                0,
            );
            self.mark_failed(i, gpu_id, generation);
            return false;
        };
        let st = ops.register(gpu_id, &geometry, alloc.dma);
        if st != NvStatus::OK {
            // The status is GSP-RM's refusal or a transport failure (an RPC timeout, a fatal
            // session) after which GSP-RM may still apply the registration: it maps the pages and
            // sets SIZE(1).ENABLE (kgmmuFaultBufferReplayableSetup_IMPL, kern_gmmu.c:3084-3128).
            // Free only once GSP-RM confirmed that no buffer is registered, which 0x2080_0a9c
            // returns as NV_OK also when none was (kgmmuFaultBufferReplayableDestroy_IMPL,
            // kern_gmmu.c:1310-1313).
            let disposition = Self::release_unconfirmed(ops, gpu_id, generation, &alloc);
            ops.log(
                LogEvent::RegisterFailed,
                gpu_id,
                4,
                u64::from(st.0),
                alloc.dma,
                disposition,
            );
            self.mark_failed(i, gpu_id, generation);
            return false;
        }
        let hw = ops.buffer_state(gpu_id, generation);
        let Some(hw) = hw.filter(|h| h.enabled()) else {
            // Accepted, but the MMU does not write the buffer: undo it, and keep stripping the
            // flag, rather than send fault-capable spaces into a buffer nobody fills.
            let size = hw.map_or(u64::from(u32::MAX), |h| u64::from(h.size));
            let disposition = Self::release_unconfirmed(ops, gpu_id, generation, &alloc);
            ops.log(
                LogEvent::RegisterFailed,
                gpu_id,
                5,
                size,
                alloc.dma,
                disposition,
            );
            self.mark_failed(i, gpu_id, generation);
            return false;
        };
        // GET/PUT survive the unregister and GSP-RM reboots; entries an earlier registration
        // reserved in [GET, PUT) never become valid in this zeroed ring, and fetch would stall on
        // the first of them forever. No fault-capable space of this session exists yet (the
        // registration comes before the first one is forwarded), so nothing of ours is there.
        let realigned = hw.get != hw.put;
        if realigned && !ops.write_get(gpu_id, generation, hw.put) {
            let disposition = Self::release_unconfirmed(ops, gpu_id, generation, &alloc);
            ops.log(
                LogEvent::RegisterFailed,
                gpu_id,
                6,
                (u64::from(hw.put) << 32) | u64::from(hw.get),
                alloc.dma,
                disposition,
            );
            self.mark_failed(i, gpu_id, generation);
            return false;
        }
        // Prefetch faults on, as stock's init leaves them ("just in case it was disabled in a
        // previous run", uvm_gpu_replayable_faults.c:215-218).
        let prefetch = ops.set_prefetch(gpu_id, generation, true);
        let was_polling = self.any_registered();
        let s = &mut self.slots[i];
        s.clear();
        s.gpu_id = gpu_id;
        s.state = SlotState::Registered;
        s.generation = generation;
        s.handle = alloc.handle;
        s.dma = alloc.dma;
        s.cpu = alloc.cpu;
        s.geometry = geometry;
        s.ring.entries = geometry.entries;
        s.ring.adopt(hw.put);
        ops.log(
            LogEvent::Registered,
            gpu_id,
            u64::from(geometry.size),
            u64::from(geometry.entries),
            alloc.dma,
            generation,
        );
        // d: bit 0 GET moved to PUT, bit 1 PRF_FILTER written, bit 2 PAGE_FAULT_CTRL unreadable.
        ops.log(
            LogEvent::HwState,
            gpu_id,
            (u64::from(hw.put) << 32) | u64::from(hw.get),
            u64::from(hw.size),
            (u64::from(hw.hi) << 32) | u64::from(hw.lo),
            u64::from(realigned)
                | (u64::from(prefetch == Some(true)) << 1)
                | (u64::from(prefetch.is_none()) << 2),
        );
        if !was_polling {
            ops.start_poller();
        }
        true
    }

    /// Undoes a registration that failed or cannot be used: `0x2080_0a9c`, then the ring is freed
    /// only when GSP-RM confirmed it; otherwise it stays in the session's DMA set, which is freed
    /// only once GSP-RM is verified stopped. Returns the [`ring_disposition`].
    fn release_unconfirmed(
        ops: &mut impl ReplayableOps,
        gpu_id: u32,
        generation: u64,
        alloc: &RingAlloc,
    ) -> u64 {
        let st = ops.unregister(gpu_id);
        if st == NvStatus::OK {
            ops.free_ring(gpu_id, generation, alloc.handle);
        } else {
            let _ = ops.force_disable(gpu_id, generation);
        }
        ring_disposition(Some(st))
    }

    fn mark_failed(&mut self, i: usize, gpu_id: u32, generation: u64) {
        let s = &mut self.slots[i];
        s.clear();
        s.gpu_id = gpu_id;
        s.failed_generation = generation;
    }

    /// Clears what `gpu_id` holds and, while a session is live (`live`, the one the caller is
    /// ending), leaves one free slot marked with it, so that [`Registry::ensure_registered`]
    /// registers nothing more with that session. `boot_gsp_rm` over a live session drops
    /// `nv_rs_rmapi_lock` between this teardown and the `install` that frees the old session's DMA
    /// set; a ring registered in between would be freed under the poll work and left registered
    /// with GSP-RM (`ce_scrub::teardown_gpu` retires its slot the same way). A later session has a
    /// new generation and registers again. Without a live session every mark of the GPU goes.
    fn retire(&mut self, gpu_id: u32, live: Option<u64>, own: Option<usize>) {
        let keep = own
            .or_else(|| {
                self.slots
                    .iter()
                    .position(|s| s.state == SlotState::Free && s.gpu_id == gpu_id)
            })
            .or_else(|| {
                if live.is_some() {
                    self.slots
                        .iter()
                        .position(|s| s.state == SlotState::Free && s.gpu_id == 0)
                } else {
                    None
                }
            });
        let mut j = 0usize;
        while j < MAX_SLOTS {
            let s = &mut self.slots[j];
            if Some(j) == keep {
                s.clear();
                if let Some(g) = live {
                    s.gpu_id = gpu_id;
                    s.failed_generation = g;
                }
            } else if s.state == SlotState::Free && s.gpu_id == gpu_id {
                s.clear();
            }
            j += 1;
        }
    }

    /// Teardown of `gpu_id`'s buffer, before its GSP-RM session goes. Caller holds
    /// `nv_rs_rmapi_lock` (the poll work only trylocks it, so the synchronous stop cannot wait on
    /// the caller). Order: the slot is marked stopping (the poller skips it from now on), the poll
    /// work is stopped and waited for, the buffer is unregistered while the session that registered
    /// it is alive, and its memory is freed only when GSP-RM confirmed the unregister. Without that
    /// confirmation the memory is left in the session's DMA set, which frees it only after GSP-RM
    /// is verified stopped (`LiveGspSession::teardown`) and otherwise leaks it: the MMU may still
    /// write a buffer it was never told to stop using. `SIZE(1).ENABLE` is then cleared from the
    /// CPU as `kgmmuDisableFaultBuffer_GV100` would (GSP-RM's normal unload does not disable a
    /// buffer that is still registered, `kgmmuStateUnload_IMPL`, `kern_gmmu.c:462-490`), so that the
    /// MMU does not write the old buffer address into a later session. The live session is then
    /// retired ([`Registry::retire`]). The poller restarts if another GPU still has a buffer.
    pub fn teardown_gpu(&mut self, ops: &mut impl ReplayableOps, enabled: bool, gpu_id: u32) {
        if !enabled || gpu_id == 0 {
            return;
        }
        let Some(i) = self.slot(gpu_id) else {
            let live = ops.session_generation(gpu_id);
            self.retire(gpu_id, live, None);
            return;
        };
        self.slots[i].state = SlotState::Stopping;
        ops.stop_poller_sync();
        let (generation, handle, dma) = (
            self.slots[i].generation,
            self.slots[i].handle,
            self.slots[i].dma,
        );
        let (faults, cancels, batches) = (
            self.slots[i].faults,
            self.slots[i].cancels,
            self.slots[i].batches,
        );
        let live = ops.session_generation(gpu_id);
        if live == Some(generation) {
            let st = ops.unregister(gpu_id);
            if st == NvStatus::OK {
                ops.free_ring(gpu_id, generation, handle);
                ops.log(
                    LogEvent::Unregistered,
                    gpu_id,
                    dma,
                    faults,
                    cancels,
                    batches,
                );
            } else {
                // d: 1 SIZE(1).ENABLE cleared by the CPU, 2 still set, 3 not accessible.
                let disabled = match ops.force_disable(gpu_id, generation) {
                    Some(true) => 1,
                    Some(false) => 2,
                    None => 3,
                };
                ops.log(
                    LogEvent::UnregisterFailedLeaked,
                    gpu_id,
                    u64::from(st.0),
                    dma,
                    handle,
                    disabled,
                );
            }
        } else {
            ops.log(
                LogEvent::SessionGoneLeaked,
                gpu_id,
                generation,
                dma,
                handle,
                1,
            );
        }
        self.retire(gpu_id, live, Some(i));
        if self.any_registered() {
            ops.start_poller();
        }
    }

    /// Teardown of every GPU's buffer (node exit, unregisters the ones whose session is alive).
    pub fn teardown_all(&mut self, ops: &mut impl ReplayableOps, enabled: bool) {
        if !enabled {
            return;
        }
        let mut i = 0usize;
        while i < MAX_SLOTS {
            let gpu = self.slots[i].gpu_id;
            if gpu != 0 {
                self.teardown_gpu(ops, enabled, gpu);
            }
            i += 1;
        }
        ops.stop_poller_sync();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::uvm::replayable_faults::is_fatal_fault_type;
    use std::string::String;
    use std::vec::Vec;

    // ---------------------------------------------------------------- mocks

    /// BAR0 model: the VF fault-buffer, invalidate, page-fault-control and fault-status registers,
    /// recording every write.
    struct MockRegs {
        writes: Vec<(u32, u32)>,
        put: u32,
        get: u32,
        size: u32,
        page_fault_ctrl: u32,
        /// `MMU_FAULT_STATUS` reads BUSY this many more times.
        status_busy: u32,
        /// Invalidate stays busy for this many reads after a trigger.
        busy_reads: u32,
        busy_left: u32,
        fail_invalidate: bool,
        /// Triggers that complete; the invalidate unit reads all-ones after more.
        invalidates_ok: u32,
        triggers: u32,
        delays: u32,
    }

    impl MockRegs {
        fn new() -> Self {
            Self {
                writes: Vec::new(),
                put: 0,
                get: 0,
                size: 0,
                page_fault_ctrl: 0,
                status_busy: 0,
                busy_reads: 0,
                busy_left: 0,
                fail_invalidate: false,
                invalidates_ok: u32::MAX,
                triggers: 0,
                delays: 0,
            }
        }
        fn invalidates(&self) -> Vec<u32> {
            self.writes
                .iter()
                .filter(|(o, _)| *o == VF_MMU_INVALIDATE)
                .map(|(_, v)| *v)
                .collect()
        }
    }

    impl VfRegs for MockRegs {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            Ok(match offset {
                VF_REPLAYABLE_PUT => self.put,
                VF_REPLAYABLE_GET => self.get,
                VF_REPLAYABLE_SIZE => self.size,
                VF_PAGE_FAULT_CTRL => self.page_fault_ctrl,
                VF_MMU_FAULT_STATUS => {
                    if self.status_busy > 0 {
                        self.status_busy -= 1;
                        FAULT_STATUS_BUSY | 1
                    } else {
                        1
                    }
                }
                VF_MMU_INVALIDATE => {
                    if self.fail_invalidate || self.triggers > self.invalidates_ok {
                        u32::MAX
                    } else if self.busy_left > 0 {
                        self.busy_left -= 1;
                        inv::TRIGGER
                    } else {
                        0
                    }
                }
                _ => 0,
            })
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.writes.push((offset, value));
            match offset {
                VF_REPLAYABLE_GET => {
                    self.get = value & PTR_MASK;
                    if value & OVERFLOW != 0 {
                        self.put &= !OVERFLOW;
                    }
                    if value & GETPTR_CORRUPTED != 0 {
                        self.put &= !GETPTR_CORRUPTED;
                    }
                }
                VF_MMU_INVALIDATE => {
                    self.busy_left = self.busy_reads;
                    self.triggers += 1;
                }
                VF_PAGE_FAULT_CTRL => self.page_fault_ctrl = value,
                VF_REPLAYABLE_SIZE => self.size = value,
                _ => {}
            }
            Ok(())
        }
        fn delay_us(&mut self, _us: u32) {
            self.delays += 1;
        }
    }

    struct MockRing {
        e: Vec<[u32; 8]>,
    }

    impl MockRing {
        fn new(n: usize) -> Self {
            Self {
                e: std::vec![[0u32; 8]; n],
            }
        }
    }

    impl RingMem for MockRing {
        fn entries(&self) -> u32 {
            self.e.len() as u32
        }
        fn read_word(&mut self, index: u32, word: u32) -> u32 {
            self.e[index as usize][word as usize]
        }
        fn write_word(&mut self, index: u32, word: u32, value: u32) {
            self.e[index as usize][word as usize] = value;
        }
    }

    /// `NVC369_BUF_ENTRY` (`clc369.h:34-67`) of a GPC fault.
    #[allow(clippy::too_many_arguments)]
    fn pkt(
        inst: u64,
        va: u64,
        fault_type: u32,
        access: u32,
        client: u32,
        gpc: u32,
        hub: bool,
    ) -> [u32; 8] {
        let mut w = [0u32; 8];
        w[0] = (inst as u32) & !0xfff;
        w[1] = (inst >> 32) as u32;
        w[2] = (va as u32) & !0xfff;
        w[3] = (va >> 32) as u32;
        w[4] = 0x1234;
        w[6] = 0;
        w[7] = (fault_type & 0x1f)
            | (1 << 7)
            | ((client & 0x7f) << 8)
            | ((access & 0xf) << 16)
            | (u32::from(hub) << 20)
            | ((gpc & 0x1f) << 24)
            | (1 << 30)
            | (1 << 31);
        w
    }

    struct Handler {
        known: Vec<(u64, FaultOwner)>,
        managed: Vec<u64>,
        resolved: Vec<u64>,
        maps: Vec<u64>,
    }

    impl Handler {
        fn new() -> Self {
            Self {
                known: Vec::new(),
                managed: Vec::new(),
                resolved: Vec::new(),
                maps: Vec::new(),
            }
        }
    }

    impl Ga100FaultHandler for Handler {
        fn resolve(&mut self, fault: &CoalescedFault) -> Option<FaultOwner> {
            self.resolved.push(fault.inst_ptr);
            self.known
                .iter()
                .find(|(i, _)| *i == fault.inst_ptr)
                .map(|(_, o)| *o)
        }
        fn map(&mut self, fault: &CoalescedFault, owner: &FaultOwner) -> FaultMapResult {
            self.maps.push(fault.page_va);
            if self.managed.contains(&fault.page_va) {
                FaultMapResult::Mapped {
                    pdb_phys: owner.pdb.map_or(0, |p| p.0),
                }
            } else {
                FaultMapResult::Cancel
            }
        }
    }

    fn owner(inst: u64, chid: u32, pdb: u64) -> FaultOwner {
        FaultOwner {
            client: 0xc1d0_0001,
            space: 0x5c00_0007,
            key: (0xc1d0_0001u64 << 32) | inst >> 12,
            chid: Some(chid),
            pdb: (pdb != 0).then_some((pdb, false)),
        }
    }

    fn fault_of(p: [u32; 8]) -> Ga100Fault {
        let d = FaultPacket::decode(&p);
        Ga100Fault {
            fault: CoalescedFault::from_packet(&d),
            client_type: d.client_type,
            raw: p,
            disposition: Disposition::Pending,
        }
    }

    // ---------------------------------------------------------------- controls

    #[test]
    fn static_info_and_register_params_match_ctrl2080internal() {
        let mut raw = [0u8; 16];
        raw[0..4].copy_from_slice(&0x0003_0000u32.to_le_bytes());
        raw[8..12].copy_from_slice(&0x0000_2000u32.to_le_bytes());
        let info = GmmuStaticInfo::decode(&raw).unwrap();
        assert_eq!(info.replayable_size, 0x3_0000);
        assert_eq!(info.nonreplayable_size, 0x2000);
        assert_eq!(info.replayable_meta_size, 0);
        assert!(GmmuStaticInfo::decode(&raw[..15]).is_none());

        // sizeof(NV2080_CTRL_INTERNAL_GMMU_REGISTER_FAULT_BUFFER_PARAMS) = 0x810.
        assert_eq!(REGISTER_FAULT_BUFFER_BYTES, 2064);
        let g = RingGeometry::from_size(0x3_0000 + 0x20).unwrap();
        assert_eq!(g.entries, (0x3_0000 + 0x20) / 32);
        assert_eq!(g.pages, 0x31);
        assert_eq!(g.alloc_bytes(), 0x31 * 4096);
        let mut out = [0xaau8; REGISTER_FAULT_BUFFER_BYTES];
        let pages = encode_register_fault_buffer(&mut out, 0, 0, &g, 0x1_2345_6000).unwrap();
        assert_eq!(pages, 0x31);
        assert_eq!(rd32(&out, 0), 0);
        assert_eq!(rd32(&out, 4), 0);
        assert_eq!(rd32(&out, 8), 0x3_0020);
        assert_eq!(
            rd32(&out, 0xc),
            0,
            "padding before the 8-byte aligned array"
        );
        let pte =
            |i: usize| u64::from_le_bytes(out[0x10 + 8 * i..0x18 + 8 * i].try_into().unwrap());
        assert_eq!(pte(0), 0x1_2345_6000);
        assert_eq!(pte(1), 0x1_2345_7000);
        assert_eq!(pte(0x30), 0x1_2345_6000 + 0x30 * 4096);
        assert_eq!(pte(0x31), 0, "entries past the buffer stay zero");
        assert_eq!(pte(255), 0);

        // Refused sizes: zero, not whole packets, more than 256 pages.
        assert!(RingGeometry::from_size(0).is_none());
        assert!(RingGeometry::from_size(0x1001).is_none());
        assert!(RingGeometry::from_size(256 * 4096 + 32).is_none());
        assert_eq!(RingGeometry::from_size(256 * 4096).unwrap().pages, 256);
        // Unaligned DMA base and short buffers are refused.
        assert!(encode_register_fault_buffer(&mut out, 0, 0, &g, 0x1001).is_err());
        assert!(encode_register_fault_buffer(&mut out[..100], 0, 0, &g, 0x1000).is_err());

        assert_eq!(CTRL_GMMU_GET_STATIC_INFO, 0x2080_0a59);
        assert_eq!(CTRL_GMMU_REGISTER_FAULT_BUFFER, 0x2080_0a9b);
        assert_eq!(CTRL_GMMU_UNREGISTER_FAULT_BUFFER, 0x2080_0a9c);
        assert_eq!(CTRL_GPU_REPORT_NON_REPLAYABLE_FAULT, 0x2080_0177);

        let p = pkt(0x7_fdf0_1000, 0x10000, 0, 1, 0, 2, false);
        let mut r = [0u8; 32];
        encode_report_fault(&mut r, &p);
        assert_eq!(rd32(&r, 0), p[0]);
        assert_eq!(rd32(&r, 28), p[7]);
    }

    // ---------------------------------------------------------------- register encodings

    #[test]
    fn invalidate_fields_match_ga100_dev_vm() {
        // ga100/dev_vm.h:63-124 and tu102/dev_vm.h:73-131 offsets and field positions.
        assert_eq!(VF_MMU_INVALIDATE, 0x00b8_30b0);
        assert_eq!(VF_MMU_INVALIDATE_PDB, 0x00b8_30a0);
        assert_eq!(VF_MMU_INVALIDATE_UPPER_PDB, 0x00b8_30a4);
        assert_eq!(VF_REPLAYABLE_GET, 0x00b8_3028);
        assert_eq!(VF_REPLAYABLE_PUT, 0x00b8_302c);
        assert_eq!(VF_REPLAYABLE_SIZE, 0x00b8_3030);
        assert_eq!(VF_PAGE_FAULT_CTRL, 0x00b8_3070);
        assert_eq!(VF_MMU_FAULT_STATUS, 0x00b8_3094);
        assert_eq!(inv::REPLAY_CANCEL_TARGETED << inv::REPLAY_SHIFT, 0x18);
        assert_eq!(inv::REPLAY_CANCEL_GLOBAL << inv::REPLAY_SHIFT, 0x20);
        assert_eq!(inv::REPLAY_CANCEL_VA_GLOBAL << inv::REPLAY_SHIFT, 0x28);
        assert_eq!(inv::ACK_GLOBALLY << inv::ACK_SHIFT, 0x80);
        assert_eq!(
            inv::CANCEL_CLIENT_ID_MASK << inv::CANCEL_CLIENT_ID_SHIFT,
            0x7e00
        );
        assert_eq!(
            inv::CANCEL_GPC_ID_MASK << inv::CANCEL_GPC_ID_SHIFT,
            0xf_8000
        );
        assert_eq!(1 << inv::CANCEL_CLIENT_TYPE_SHIFT, 0x10_0000);
        assert_eq!(7 << inv::CACHE_LEVEL_SHIFT, 0x0700_0000);

        // Default form: the exact word kgmmuFaultCancelIssueInvalidate_GP100 builds for GPC2
        // GPCCLIENT_T1_0 (ALL_VA|ALL_PDB|CANCEL_TARGETED|GPC 2), no directory staged, whatever
        // the space's directory.
        let op = encode_cancel_targeted(
            2,
            0,
            ClientType::Gpc,
            CancelForm::AllPdb,
            Some((0x1_2345_6000, false)),
        )
        .unwrap();
        assert_eq!(op.pdb, None);
        assert_eq!(op.reg, 0x8000_0000 | 0x3 | 0x18 | (2 << 15));
        // The vGPU guest's word: ALL_PDB cleared (kgmmuCommitTlbInvalidate_TU102 under
        // IS_VIRTUAL), directory 0 in VID_MEM staged (zeroed TLB_INVALIDATE_PARAMS).
        let op = encode_cancel_targeted(
            2,
            0,
            ClientType::Gpc,
            CancelForm::VfDummyPdb,
            Some((0x1_2345_6000, false)),
        )
        .unwrap();
        assert_eq!(op.pdb, Some((0, 0)));
        assert_eq!(op.reg, 0x8000_0000 | 0x1 | 0x18 | (2 << 15));
        // Client 0x21 (GPCCLIENT_T1_8), GPC 5, HUB type, with the faulting space's directory.
        let op = encode_cancel_targeted(
            5,
            0x21,
            ClientType::Hub,
            CancelForm::SpacePdb,
            Some((0x1_2345_6000, false)),
        )
        .unwrap();
        assert_eq!(op.reg & inv::ALL_PDB, 0);
        assert_eq!(
            op.reg,
            0x8000_0000 | 0x1 | 0x18 | (0x21 << 9) | (5 << 15) | (1 << 20)
        );
        // PDB: (addr >> 12) at bits 31:4, SYS_MEM aperture bit 1, upper bits in UPPER_PDB.
        assert_eq!(op.pdb, Some(((0x1_2345_6u32 & 0x0fff_ffff) << 4 | 2, 0)));
        let (lo, hi) = pdb_reg_vals(0x7f_f000_0000_0000, true);
        assert_eq!(
            lo,
            (((0x7f_f000_0000_0000u64 >> 12) as u32 & 0x0fff_ffff) << 4)
        );
        assert_eq!(hi, ((0x7f_f000_0000_0000u64 >> 12) >> 28) as u32 & 0xf_ffff);
        // Video-memory directory: aperture bit clear.
        let op = encode_cancel_targeted(
            0,
            1,
            ClientType::Gpc,
            CancelForm::SpacePdb,
            Some((0x20_0000, true)),
        )
        .unwrap();
        assert_eq!(op.pdb, Some(((0x200u32) << 4, 0)));
        // A space-directory cancel without a usable directory goes out as ALL_PDB.
        for pdb in [None, Some((0, true)), Some((0x1800, true))] {
            assert_eq!(
                CancelForm::SpacePdb.effective(pdb),
                (CancelForm::AllPdb, None)
            );
            let op =
                encode_cancel_targeted(0, 1, ClientType::Gpc, CancelForm::SpacePdb, pdb).unwrap();
            assert_ne!(op.reg & inv::ALL_PDB, 0);
            assert_eq!(op.pdb, None);
        }
        assert_eq!(
            CancelForm::VfDummyPdb.effective(Some((0x4000, false))),
            (CancelForm::VfDummyPdb, None)
        );
        // Module parameter values; anything unknown is the default.
        assert_eq!(CancelForm::from_param(0), CancelForm::AllPdb);
        assert_eq!(CancelForm::from_param(1), CancelForm::VfDummyPdb);
        assert_eq!(CancelForm::from_param(2), CancelForm::SpacePdb);
        assert_eq!(CancelForm::from_param(9), CancelForm::AllPdb);
        // Ids that do not fit the 6-bit client / 5-bit GPC fields are refused, never truncated
        // (GA100 GPCCLIENT_T1_39 = 0x60, GPC_ROP_3 = 0x73: ampere/ga100/dev_fault.h).
        let all = CancelForm::AllPdb;
        assert!(encode_cancel_targeted(0, 0x40, ClientType::Gpc, all, None).is_none());
        assert!(encode_cancel_targeted(0, 0x73, ClientType::Gpc, all, None).is_none());
        assert!(encode_cancel_targeted(32, 0, ClientType::Gpc, all, None).is_none());
        assert!(encode_cancel_targeted(31, 0x3f, ClientType::Gpc, all, None).is_some());

        // REPLAY_START: ALL_VA|ALL_PDB|START, PTE_ONLY, no ack, nothing staged.
        let r = encode_replay_start();
        assert_eq!(r.pdb, None);
        assert_eq!(r.reg, 0x8000_0000 | 0x1 | 0x2 | 0x8 | (1 << 24));
    }

    #[test]
    fn vf_invalidate_commit_sequence_matches_tu102() {
        let mut io = MockRegs::new();
        io.busy_reads = 3;
        let op = encode_cancel_targeted(
            1,
            2,
            ClientType::Gpc,
            CancelForm::SpacePdb,
            Some((0x4000, false)),
        )
        .unwrap();
        vf_invalidate(&mut io, &op).unwrap();
        // PDB, UPPER_PDB, then the trigger.
        assert_eq!(
            io.writes,
            std::vec![
                (VF_MMU_INVALIDATE_PDB, (4 << 4) | 2),
                (VF_MMU_INVALIDATE_UPPER_PDB, 0),
                (VF_MMU_INVALIDATE, op.reg),
            ]
        );
        assert_eq!(io.busy_left, 0, "waited until TRIGGER cleared");
        // The vGPU guest's form stages directory 0.
        let mut io = MockRegs::new();
        let op =
            encode_cancel_targeted(1, 2, ClientType::Gpc, CancelForm::VfDummyPdb, None).unwrap();
        vf_invalidate(&mut io, &op).unwrap();
        assert_eq!(
            io.writes,
            std::vec![
                (VF_MMU_INVALIDATE_PDB, 0),
                (VF_MMU_INVALIDATE_UPPER_PDB, 0),
                (VF_MMU_INVALIDATE, op.reg),
            ]
        );
        // ALL_PDB (the default cancel and every REPLAY_START): no directory writes at all.
        let mut io = MockRegs::new();
        let all = encode_cancel_targeted(1, 2, ClientType::Gpc, CancelForm::AllPdb, None).unwrap();
        vf_invalidate(&mut io, &all).unwrap();
        vf_invalidate(&mut io, &encode_replay_start()).unwrap();
        assert_eq!(
            io.writes,
            std::vec![
                (VF_MMU_INVALIDATE, all.reg),
                (VF_MMU_INVALIDATE, encode_replay_start().reg),
            ]
        );
        // Buffer state right after the registration (mock: nothing programmed, so not enabled).
        let mut io = MockRegs::new();
        io.put = 3 | OVERFLOW;
        io.get = 2;
        let st = read_buffer_state(&mut io).unwrap();
        assert_eq!((st.get, st.put, st.size), (2, 3, 0));
        assert!(!st.enabled());
        assert!(VfBufferState {
            size: SIZE_ENABLE | 0x1800,
            ..st
        }
        .enabled());
        assert!(!VfBufferState {
            size: u32::MAX,
            ..st
        }
        .enabled());
        // A lost GPU reads all-ones: refused.
        let mut io = MockRegs::new();
        io.fail_invalidate = true;
        assert!(vf_invalidate(&mut io, &op).is_err());
        assert!(
            io.writes.is_empty(),
            "nothing written while the previous one cannot be seen idle"
        );
    }

    #[test]
    fn get_write_is_two_step_like_kgmmu_write_fault_buffer_get_ptr_tu102() {
        let mut io = MockRegs::new();
        io.put = 5 | OVERFLOW;
        write_get(&mut io, 0x10_0005).unwrap();
        assert_eq!(
            io.writes,
            std::vec![
                (VF_REPLAYABLE_GET, 5),
                (VF_REPLAYABLE_GET, 5 | OVERFLOW | GETPTR_CORRUPTED),
            ]
        );
        assert_eq!(io.put & OVERFLOW, 0);
    }

    #[test]
    fn prefetch_filter_and_forced_disable_touch_only_their_fields() {
        // PRF_FILTER is bits 1:0 (pascal/gp100/dev_fb.h:67-69); the other bits stay.
        let mut io = MockRegs::new();
        io.page_fault_ctrl = 0x1230;
        assert_eq!(set_prefetch_faults(&mut io, true), Ok(false), "SEND_ALL already");
        assert!(io.writes.is_empty());
        assert_eq!(set_prefetch_faults(&mut io, false), Ok(true));
        assert_eq!(io.writes, std::vec![(VF_PAGE_FAULT_CTRL, 0x1233)]);
        assert_eq!(set_prefetch_faults(&mut io, true), Ok(true));
        assert_eq!(io.page_fault_ctrl, 0x1230);
        io.page_fault_ctrl = u32::MAX;
        assert!(set_prefetch_faults(&mut io, true).is_err());

        // CPU-side disable: waits for MMU_FAULT_STATUS.BUSY, then clears SIZE(1).ENABLE only.
        let mut io = MockRegs::new();
        io.size = SIZE_ENABLE | 0x1800;
        io.status_busy = 5;
        assert_eq!(force_disable_buffer(&mut io), Ok(true));
        assert_eq!(io.writes, std::vec![(VF_REPLAYABLE_SIZE, 0x1800)]);
        assert_eq!(io.delays, 5);
        // Already disabled: nothing written.
        let mut io = MockRegs::new();
        io.size = 0x1800;
        assert_eq!(force_disable_buffer(&mut io), Ok(true));
        assert!(io.writes.is_empty());
        // BUSY that never clears: a bounded wait, then the disable all the same, as
        // kgmmuDisableFaultBuffer_GV100 does after its timeout.
        let mut io = MockRegs::new();
        io.size = SIZE_ENABLE;
        io.status_busy = u32::MAX;
        assert_eq!(force_disable_buffer(&mut io), Ok(true));
        assert_eq!(io.delays, FAULT_STATUS_POLLS);
        // Lost GPU.
        let mut io = MockRegs::new();
        io.size = u32::MAX;
        assert!(force_disable_buffer(&mut io).is_err());
        assert!(io.writes.is_empty());
    }

    // ---------------------------------------------------------------- packet parse + coalescing

    #[test]
    fn fetch_parses_clc369_packets_and_coalesces_like_uvm() {
        let mut io = MockRegs::new();
        let mut mem = MockRing::new(4);
        let mut ring = Ga100Ring::new(4);
        // Wrap: GET = 3, PUT = 2 -> entries 3, 0, 1.
        ring.cached_get = 3;
        ring.cached_put = 3;
        io.put = 2 | OVERFLOW;
        // Same (instance, page): read then atomic -> one fault, atomic kept.
        mem.e[3] = pkt(0x7_fdf0_0000, 0x7f00_0000_1000, 2, 0x0, 3, 1, false);
        mem.e[0] = pkt(0x7_fdf0_0000, 0x7f00_0000_1abc, 2, 0x2, 3, 1, false);
        // Fatal type (VA_LIMIT_VIOLATION = 3) on the same page: never merged.
        mem.e[1] = pkt(0x7_fdf0_0000, 0x7f00_0000_1000, 3, 0x1, 0x21, 6, false);
        let mut out = [Ga100Fault::empty(); 8];
        let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
        assert_eq!(st.raw, 3);
        assert_eq!(st.coalesced, 2);
        assert!(!st.stalled);
        assert_eq!(ring.cached_get, 2);
        assert_eq!(ring.cached_put, 2);
        assert_eq!(ring.overflows, 1);
        // VALID cleared on every consumed entry, nothing else touched.
        for i in [3usize, 0, 1] {
            assert_eq!(mem.e[i][7] >> 31, 0);
        }
        assert_eq!(
            mem.e[0][7] & 0x7fff_ffff,
            pkt(0x7_fdf0_0000, 0, 2, 0x2, 3, 1, false)[7] & 0x7fff_ffff
        );
        // Packet fields (clc369.h): instance, page, type, access, client, GPC, client type.
        let a = out[0];
        assert_eq!(a.fault.inst_ptr, 0x7_fdf0_0000);
        assert_eq!(a.fault.page_va, 0x7f00_0000_1000);
        assert_eq!(a.fault.fault_type, 2);
        assert_eq!(a.fault.access_type, AccessType::AtomicStrong);
        assert_eq!(a.fault.num_instances, 2);
        assert_eq!(a.fault.client_id, 3);
        assert_eq!(a.fault.gpc_id, 1);
        assert_eq!(a.client_type, ClientType::Gpc);
        assert_eq!(
            a.raw,
            pkt(0x7_fdf0_0000, 0x7f00_0000_1000, 2, 0x0, 3, 1, false),
            "first packet kept, VALID as written"
        );
        assert!(!a.fault.is_fatal);
        let b = out[1];
        assert!(b.fault.is_fatal && is_fatal_fault_type(3));
        assert_eq!(b.fault.client_id, 0x21);
        assert_eq!(b.fault.gpc_id, 6);
        // PUT read once, GET written twice (index, then the clears).
        assert_eq!(
            io.writes,
            std::vec![
                (VF_REPLAYABLE_GET, 2),
                (VF_REPLAYABLE_GET, 2 | OVERFLOW | GETPTR_CORRUPTED)
            ]
        );
        // Nothing pending afterwards; a second fetch reads PUT and writes nothing.
        assert!(!ring.has_pending(&mut mem));
        io.writes.clear();
        let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
        assert_eq!(st.raw, 0);
        assert!(io.writes.is_empty());
    }

    #[test]
    fn fetch_stops_at_an_unwritten_entry_and_when_out_is_full() {
        let mut io = MockRegs::new();
        let mut mem = MockRing::new(8);
        let mut ring = Ga100Ring::new(8);
        io.put = 3;
        mem.e[0] = pkt(0x1000, 0x10000, 3, 1, 0, 0, false);
        // Entry 1 not written yet (VALID clear), entry 2 already valid: stop after entry 0.
        mem.e[2] = pkt(0x1000, 0x30000, 3, 1, 0, 0, false);
        let mut out = [Ga100Fault::empty(); 8];
        let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
        assert_eq!((st.raw, st.coalesced, st.stalled), (1, 1, false));
        assert_eq!(ring.cached_get, 1);
        assert!(ring.has_pending(&mut mem), "range 1..3 still pending");
        // Nothing fetched yet and the entry never lands: bounded wait, then give up.
        let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
        assert_eq!((st.raw, st.stalled, st.skipped), (0, true, 0));
        assert_eq!(ring.cached_get, 1);
        assert_eq!((ring.stall_get, ring.stall_polls), (1, 1));
        // out full: the remaining entry stays valid for the next batch.
        mem.e[1] = pkt(0x1000, 0x20000, 3, 1, 0, 0, false);
        let mut one = [Ga100Fault::empty(); 1];
        let st = ring.fetch(&mut io, &mut mem, &mut one, 16).unwrap();
        assert_eq!((st.raw, st.coalesced), (1, 1));
        assert_eq!(ring.cached_get, 2);
        assert_eq!(ring.stall_polls, 0, "progress ends the stall count");
        assert_eq!(mem.e[2][7] >> 31, 1);
        // max_raw bound.
        let st = ring.fetch(&mut io, &mut mem, &mut out, 0).unwrap();
        assert_eq!(st.raw, 0);
    }

    #[test]
    fn a_never_written_entry_is_passed_over_after_stall_skip_polls() {
        let mut io = MockRegs::new();
        let mut mem = MockRing::new(16);
        let mut ring = Ga100Ring::new(16);
        // PUT moved to 3; entry 0 never gets written, entries 1 and 2 are valid.
        io.put = 3;
        mem.e[1] = pkt(0x1000, 0x10000, 3, 1, 0, 0, false);
        mem.e[2] = pkt(0x1000, 0x20000, 3, 1, 0, 0, false);
        let mut out = [Ga100Fault::empty(); 8];
        let mut n = 1u32;
        while n < STALL_SKIP_POLLS {
            let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
            assert_eq!((st.raw, st.stalled, st.skipped), (0, true, 0));
            assert_eq!(ring.cached_get, 0);
            n += 1;
        }
        assert!(io.writes.is_empty(), "GET stays while the entry may still land");
        let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
        assert_eq!((st.raw, st.skipped, st.stalled), (2, 1, false));
        assert_eq!(ring.cached_get, 3);
        assert_eq!(ring.skipped, 1);
        assert_eq!(
            io.writes,
            std::vec![
                (VF_REPLAYABLE_GET, 3),
                (VF_REPLAYABLE_GET, 3 | OVERFLOW | GETPTR_CORRUPTED)
            ]
        );
        assert_eq!((out[0].fault.page_va, out[1].fault.page_va), (0x10000, 0x20000));
        // A new stall counts from one again.
        io.put = 5;
        mem.e[4] = pkt(0x1000, 0x40000, 3, 1, 0, 0, false);
        let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
        assert_eq!((st.raw, st.stalled), (0, true));
        assert_eq!((ring.stall_get, ring.stall_polls), (3, 1));
    }

    // ---------------------------------------------------------------- classify + commit

    #[test]
    fn fatal_fault_is_cancelled_on_its_utlb_then_flushed_and_replayed() {
        let mut io = MockRegs::new();
        let mut mem = MockRing::new(16);
        let mut ring = Ga100Ring::new(16);
        // badaddr: GPC2 GPCCLIENT_T1_0 FAULT_PDE VIRT_WRITE at 0x10000, twice from two uTLBs, plus
        // a duplicate from the first uTLB.
        mem.e[0] = pkt(0x7_fdf0_1000, 0x10000, 0, 1, 0, 2, false);
        mem.e[1] = pkt(0x7_fdf0_1000, 0x10000, 0, 1, 1, 2, false);
        mem.e[2] = pkt(0x7_fdf0_1000, 0x10000, 0, 1, 0, 2, false);
        io.put = 3;
        let mut out = [Ga100Fault::empty(); 8];
        let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
        // Non-fatal type (PDE): duplicates merge per uTLB only, so both uTLBs stay visible.
        assert_eq!((st.raw, st.coalesced), (3, 2));
        assert_eq!((out[0].fault.client_id, out[0].fault.num_instances), (0, 2));
        assert_eq!((out[1].fault.client_id, out[1].fault.num_instances), (1, 1));
        let mut h = Handler::new();
        h.known
            .push((0x7_fdf0_1000, owner(0x7_fdf0_1000, 9, 0x2_0000_0000)));
        let mut plan = Plan::new();
        plan.classify(&mut out[..2], &mut h, CancelForm::AllPdb);
        assert_eq!(
            h.maps,
            std::vec![0x10000],
            "the page is tried once, the second uTLB reuses it"
        );
        assert_eq!((plan.fatal, plan.ncancels, plan.nrecords), (2, 2, 1));
        assert_eq!(out[0].disposition, Disposition::Fatal);
        assert_eq!(out[1].disposition, Disposition::Fatal);
        assert_eq!(
            plan.cancels[0],
            CancelTarget {
                gpc_id: 2,
                client_id: 0,
                client_type: ClientType::Gpc,
                form: CancelForm::AllPdb,
                pdb: None,
                issued: false,
            }
        );
        assert_eq!((plan.cancels[1].gpc_id, plan.cancels[1].client_id), (2, 1));
        assert_eq!(plan.records[0].owner.unwrap().chid, Some(9));
        assert_eq!(plan.records[0].cancel_mask, 0b11);
        // Duplicates keep arriving after the cancel.
        mem.e[3] = pkt(0x7_fdf0_1000, 0x10000, 0, 1, 1, 2, false);
        mem.e[4] = pkt(0x7_fdf0_1000, 0x10000, 0, 1, 2, 2, false);
        io.put = 5;
        io.writes.clear();
        let cs = plan.commit(&mut ring, &mut io, &mut mem).unwrap();
        assert_eq!(cs.cancels_issued, 2);
        assert_eq!(cs.flushed, 2, "UPDATE_PUT flush discards the duplicates");
        assert!(cs.replayed);
        assert!(plan.cancels[..2].iter().all(|c| c.issued));
        assert_eq!(plan.issued_count(), 2);
        let cancel =
            encode_cancel_targeted(2, 0, ClientType::Gpc, CancelForm::AllPdb, None).unwrap();
        let cancel1 =
            encode_cancel_targeted(2, 1, ClientType::Gpc, CancelForm::AllPdb, None).unwrap();
        let replay = encode_replay_start();
        // Order: cancels, GET to the new PUT (two writes), replay; no directory is staged.
        assert_eq!(
            io.writes,
            std::vec![
                (VF_MMU_INVALIDATE, cancel.reg),
                (VF_MMU_INVALIDATE, cancel1.reg),
                (VF_REPLAYABLE_GET, 5),
                (VF_REPLAYABLE_GET, 5 | OVERFLOW | GETPTR_CORRUPTED),
                (VF_MMU_INVALIDATE, replay.reg),
            ]
        );
        assert_eq!(ring.cached_get, 5);
        assert!(mem.e[3][7] >> 31 == 0 && mem.e[4][7] >> 31 == 0);
        assert_eq!(
            plan.issued_for(&plan.records[0]),
            (2, CancelForm::AllPdb.log_bit())
        );

        // The same batch with the space-directory lever: each cancel stages the channel's tree
        // root before its trigger.
        let mut faults = [
            fault_of(pkt(0x7_fdf0_1000, 0x10000, 0, 1, 0, 2, false)),
            fault_of(pkt(0x7_fdf0_1000, 0x10000, 0, 1, 1, 2, false)),
        ];
        plan.classify(&mut faults, &mut h, CancelForm::SpacePdb);
        assert_eq!(plan.cancels[0].form, CancelForm::SpacePdb);
        assert_eq!(plan.cancels[0].pdb, Some((0x2_0000_0000, false)));
        let mut io = MockRegs::new();
        let mut ring = Ga100Ring::new(16);
        let mut mem = MockRing::new(16);
        plan.commit(&mut ring, &mut io, &mut mem).unwrap();
        let (plo, phi) = pdb_reg_vals(0x2_0000_0000, false);
        assert_eq!(
            &io.writes[..3],
            &[
                (VF_MMU_INVALIDATE_PDB, plo),
                (VF_MMU_INVALIDATE_UPPER_PDB, phi),
                (VF_MMU_INVALIDATE, plan.cancels[0].encode().unwrap().reg),
            ]
        );
        assert_eq!(
            plan.issued_for(&plan.records[0]),
            (2, CancelForm::SpacePdb.log_bit())
        );
    }

    #[test]
    fn classification_services_managed_drops_prefetch_and_skips_stale() {
        let mut h = Handler::new();
        let own = owner(0xa000, 3, 0x40_0000);
        h.known.push((0xa000, own));
        h.managed.push(0x20_0000);
        let mut faults = [
            fault_of(pkt(0xa000, 0x20_0000, 2, 0, 4, 0, false)), // managed: mapped
            fault_of(pkt(0xa000, 0x30_0000, 2, 3, 4, 0, false)), // prefetch, unserviceable: dropped
            fault_of(pkt(0xb000, 0x30_0000, 2, 1, 4, 0, false)), // no live channel: stale
            fault_of(pkt(0xa000, 0x40_0000, 2, 1, 0x60, 0, false)), // T1_39: cannot be targeted
            fault_of(pkt(0xa000, 0x50_0000, 2, 1, 5, 1, false)), // fatal: cancel GPC1/client 5
            fault_of(pkt(0xa000, 0x60_0000, 2, 1, 5, 1, false)), // same uTLB: one cancel
        ];
        faults[1].fault.num_instances = 3;
        let mut plan = Plan::new();
        plan.classify(&mut faults, &mut h, CancelForm::SpacePdb);
        assert_eq!(plan.mapped, 1);
        assert_eq!(
            faults.map(|f| f.disposition),
            [
                Disposition::Mapped,
                Disposition::Prefetch,
                Disposition::Stale,
                Disposition::Fatal,
                Disposition::Fatal,
                Disposition::Fatal,
            ]
        );
        assert_eq!(plan.dropped_prefetch, 1);
        assert_eq!(plan.invalid_prefetch, 3, "raw instances, as stock counts them");
        assert_eq!(plan.stale, 1);
        assert_eq!(plan.fatal, 3);
        assert_eq!(plan.ncancels, 1);
        assert_eq!((plan.cancels[0].gpc_id, plan.cancels[0].client_id), (1, 5));
        assert_eq!(plan.cancels[0].pdb, Some((0x40_0000, false)));
        // One record per channel; it carries the uncancellable flag and the one cancel.
        assert_eq!(plan.nrecords, 1);
        assert!(plan.records[0].uncancellable);
        assert_eq!(plan.records[0].cancel_mask, 1);
        assert!(!plan.records[0].deferred);
        // The stale fault was resolved but never mapped.
        assert_eq!(h.maps.len(), 5);
        // Default form: no directory.
        plan.classify(&mut faults, &mut h, CancelForm::AllPdb);
        assert_eq!(
            (plan.cancels[0].form, plan.cancels[0].pdb),
            (CancelForm::AllPdb, None)
        );
        // Without cancels: cached flush, still a replay.
        let mut io = MockRegs::new();
        let mut mem = MockRing::new(4);
        let mut ring = Ga100Ring::new(4);
        let mut p2 = Plan::new();
        p2.classify(&mut faults[..1], &mut h, CancelForm::AllPdb);
        assert_eq!(p2.ncancels, 0);
        let cs = p2.commit(&mut ring, &mut io, &mut mem).unwrap();
        assert_eq!(cs.cancels_issued, 0);
        assert!(cs.replayed);
        assert_eq!(io.invalidates(), std::vec![encode_replay_start().reg]);
        assert!(io.writes.iter().all(|(o, _)| *o != VF_REPLAYABLE_GET));
    }

    #[test]
    fn two_spaces_on_one_utlb_cancel_without_a_directory_and_failures_are_counted() {
        let mut h = Handler::new();
        h.known.push((0xa000, owner(0xa000, 1, 0x40_0000)));
        h.known.push((0xb000, owner(0xb000, 2, 0x80_0000)));
        let mut faults = [
            fault_of(pkt(0xa000, 0x10000, 3, 1, 4, 0, false)),
            fault_of(pkt(0xb000, 0x10000, 3, 1, 4, 0, false)),
        ];
        let mut plan = Plan::new();
        plan.classify(&mut faults, &mut h, CancelForm::SpacePdb);
        assert_eq!(plan.ncancels, 1);
        assert_eq!(
            (plan.cancels[0].form, plan.cancels[0].pdb),
            (CancelForm::AllPdb, None)
        );
        assert_eq!(plan.nrecords, 2);
        assert_eq!(
            (plan.records[0].cancel_mask, plan.records[1].cancel_mask),
            (1, 1)
        );
        let mut io = MockRegs::new();
        io.fail_invalidate = true;
        let mut mem = MockRing::new(4);
        let mut ring = Ga100Ring::new(4);
        // The cancel fails: the commit stops there (no GET write, no replay) and reports it.
        assert!(plan.commit(&mut ring, &mut io, &mut mem).is_err());
        assert!(io.writes.is_empty());
        assert!(!plan.cancels[0].issued);
        assert_eq!(plan.issued_for(&plan.records[0]), (0, 0));
    }

    #[test]
    fn cancel_log_names_the_forms_actually_issued() {
        // Three channels under the space-directory lever: 0xa000 and 0xb000 share uTLB GPC0/4,
        // 0xa000 also faults on GPC1/5, 0xc000 has no tree of its own.
        let mut h = Handler::new();
        h.known.push((0xa000, owner(0xa000, 1, 0x40_0000)));
        h.known.push((0xb000, owner(0xb000, 2, 0x80_0000)));
        h.known.push((0xc000, owner(0xc000, 3, 0)));
        let mut faults = [
            fault_of(pkt(0xa000, 0x10000, 3, 1, 4, 0, false)),
            fault_of(pkt(0xb000, 0x10000, 3, 1, 4, 0, false)),
            fault_of(pkt(0xa000, 0x20000, 3, 1, 5, 1, false)),
            fault_of(pkt(0xc000, 0x30000, 3, 1, 6, 2, false)),
        ];
        let mut plan = Plan::new();
        plan.classify(&mut faults, &mut h, CancelForm::SpacePdb);
        assert_eq!(plan.ncancels, 3);
        assert_eq!(
            [
                plan.cancels[0].form,
                plan.cancels[1].form,
                plan.cancels[2].form
            ],
            [
                CancelForm::AllPdb,
                CancelForm::SpacePdb,
                CancelForm::AllPdb
            ],
            "shared uTLB and missing directory go out as ALL_PDB"
        );
        assert_eq!(
            [
                plan.records[0].cancel_mask,
                plan.records[1].cancel_mask,
                plan.records[2].cancel_mask
            ],
            [0b011, 0b001, 0b100]
        );
        let (all, space) = (CancelForm::AllPdb.log_bit(), CancelForm::SpacePdb.log_bit());
        let mut io = MockRegs::new();
        let mut mem = MockRing::new(4);
        let mut ring = Ga100Ring::new(4);
        plan.commit(&mut ring, &mut io, &mut mem).unwrap();
        assert_eq!(plan.issued_for(&plan.records[0]), (2, all | space));
        assert_eq!(plan.issued_for(&plan.records[1]), (1, all));
        assert_eq!(plan.issued_for(&plan.records[2]), (1, all));
        // Only the first invalidate completes: the others are not counted for anyone.
        let mut io = MockRegs::new();
        io.invalidates_ok = 1;
        plan.classify(&mut faults, &mut h, CancelForm::SpacePdb);
        assert!(plan.commit(&mut ring, &mut io, &mut mem).is_err());
        assert_eq!(plan.issued_count(), 1);
        assert_eq!(plan.issued_for(&plan.records[0]), (1, all));
        assert_eq!(plan.issued_for(&plan.records[1]), (1, all));
        assert_eq!(plan.issued_for(&plan.records[2]), (0, 0));
        // More uTLBs than MAX_CANCELS: the channel's record says some wait for a later batch.
        let mut many = [Ga100Fault::empty(); MAX_CANCELS + 1];
        for (i, f) in many.iter_mut().enumerate() {
            *f = fault_of(pkt(0xa000, 0x10000 * (i as u64 + 1), 3, 1, (i % 64) as u32, (i / 64) as u32, false));
        }
        plan.classify(&mut many, &mut h, CancelForm::AllPdb);
        assert_eq!((plan.ncancels, plan.cancels_deferred), (MAX_CANCELS, 1));
        assert!(plan.records[0].deferred);
        assert_eq!(plan.records[0].cancel_mask, u64::MAX);
    }

    // ---------------------------------------------------------------- fallback report

    fn record(inst: u64, chid: Option<u32>) -> FatalRecord {
        FatalRecord {
            fault: CoalescedFault {
                inst_ptr: inst,
                ..CoalescedFault::empty()
            },
            client_type: ClientType::Gpc,
            raw: [inst as u32, 0, 0, 0, 0, 0, 0, 0x8000_0000],
            owner: Some(FaultOwner {
                client: 1,
                space: 2,
                key: inst,
                chid,
                pdb: None,
            }),
            uncancellable: false,
            cancel_mask: 1,
            deferred: false,
        }
    }

    #[test]
    fn report_is_sent_only_when_no_rc_followed_the_cancel() {
        let mut r = PendingReports::new();
        let rec = record;
        assert!(r.arm(&rec(0xa000, Some(7)), 1_000, REPORT_DELAY_NS, 5));
        assert!(
            !r.arm(&rec(0xa000, Some(7)), 2_000, REPORT_DELAY_NS, 5),
            "once per channel"
        );
        assert!(r.arm(&rec(0xb000, None), 1_000, REPORT_DELAY_NS, 5));
        let unknown = FatalRecord {
            owner: None,
            ..rec(0xc000, None)
        };
        assert!(
            !r.arm(&unknown, 1_000, REPORT_DELAY_NS, 5),
            "no channel, no report"
        );
        let mut out = [PendingReport::empty(); 4];
        // Before the deadline: nothing due.
        assert_eq!(r.poll(50_000_000, |_, _| false, &mut out), 0);
        // RC for chid 7 arrived: settled without a report.
        let n = r.poll(200_000_000, |chid, _| chid == Some(7), &mut out);
        assert_eq!(n, 1);
        assert_eq!(out[0].inst_ptr, 0xb000);
        assert_eq!(out[0].raw[0], 0xb000);
        // Nothing twice.
        assert_eq!(r.poll(300_000_000, |_, _| false, &mut out), 0);
        assert!(!r.any_due());
        // Channel gone: can be armed again for a new channel at the same address.
        r.forget_dead(|key, _| key != 0xa000);
        assert!(r.arm(&rec(0xa000, Some(7)), 1, 0, 0));
        assert_eq!(r.poll(1, |_, _| false, &mut out), 1, "delay 0: due at once");
        // A channel being freed drops its entries (low bits of the instance pointer ignored).
        assert!(r.arm(&rec(0xd000, Some(4)), 1, REPORT_DELAY_NS, 0));
        r.forget_instance(0xd123);
        assert!(r.slots.iter().all(|s| !s.active || s.inst_ptr != 0xd000));
        assert!(r.slots.iter().any(|s| s.active && s.inst_ptr == 0xa000));
    }

    /// The RC_TRIGGERED atomics of `gsp_fault.rs`: a ChID set and a count.
    #[derive(Default)]
    struct Ledger {
        seen: Vec<u32>,
        count: u64,
        resets: Vec<u32>,
    }

    impl Ledger {
        fn note_rc(&mut self, chid: u32) {
            self.seen.push(chid);
            self.count += 1;
        }
    }

    impl RcLedger for Ledger {
        fn reset(&mut self, chid: u32) {
            self.seen.retain(|c| *c != chid);
            self.resets.push(chid);
        }
        fn seen(&mut self, chid: Option<u32>, armed_count: u64) -> bool {
            match chid {
                Some(c) => self.seen.contains(&c),
                None => self.count != armed_count,
            }
        }
        fn count(&mut self) -> u64 {
            self.count
        }
    }

    #[test]
    fn a_later_batch_of_an_armed_channel_keeps_its_rc_evidence() {
        let mut r = PendingReports::new();
        let mut l = Ledger::default();
        let mut out = [PendingReport::empty(); 4];
        // An RC of the channel from before its first cancel does not count.
        l.note_rc(7);
        // Batch N: armed (the older RC forgotten), the cancel goes out, GSP-RM RCs the channel.
        assert_eq!(r.arm_records(&[record(0xa000, Some(7))], 1_000, &mut l), 1);
        assert!(!l.seen.contains(&7));
        l.note_rc(7);
        // Batch N+1: a duplicate from another uTLB, or a stale entry, of the same channel.
        assert_eq!(r.arm_records(&[record(0xa000, Some(7))], 2_000, &mut l), 0);
        assert_eq!(l.resets, std::vec![7], "only the arm that armed forgets RCs");
        // Past the deadline: settled by that RC, no report.
        assert_eq!(r.settle(1_000 + REPORT_DELAY_NS + 1, &mut l, &mut out), 0);
        assert!(!r.any_due());

        // No RC within the delay: reported once. A record without a ChID is settled by any RC of
        // the GPU since it was armed.
        assert_eq!(
            r.arm_records(
                &[record(0xb000, Some(8)), record(0xc000, None)],
                3_000,
                &mut l
            ),
            2
        );
        assert_eq!(r.settle(3_000 + REPORT_DELAY_NS - 1, &mut l, &mut out), 0);
        l.count += 1;
        let n = r.settle(3_000 + REPORT_DELAY_NS, &mut l, &mut out);
        assert_eq!(n, 1);
        assert_eq!(out[0].inst_ptr, 0xb000);
        assert_eq!(r.settle(4_000 + REPORT_DELAY_NS, &mut l, &mut out), 0);
        // Uncancellable: due at once.
        let mut u = record(0xd000, Some(9));
        u.uncancellable = true;
        assert_eq!(r.arm_records(&[u], 5_000, &mut l), 1);
        assert_eq!(r.settle(5_000, &mut l, &mut out), 1);
        assert_eq!(out[0].inst_ptr, 0xd000);
    }

    #[test]
    fn backoff_and_prefetch_throttle_follow_their_bounds() {
        let mut b = Backoff::new();
        assert!(b.ready(0));
        assert_eq!(b.fail(1_000), BACKOFF_BASE_NS);
        assert!(!b.ready(1_000 + BACKOFF_BASE_NS - 1));
        assert!(b.ready(1_000 + BACKOFF_BASE_NS));
        assert_eq!(b.fail(0), 2 * BACKOFF_BASE_NS);
        for _ in 0..40 {
            b.fail(0);
        }
        assert_eq!(b.fail(0), BACKOFF_MAX_NS);
        b.succeed();
        assert!(b.ready(0));
        assert_eq!(b.fail(0), BACKOFF_BASE_NS);

        // enable_disable_prefetch_faults: off when invalid * 3 > 256 * 2, back on after 1 s.
        let mut p = PrefetchThrottle::new();
        assert!(p.enabled);
        assert_eq!(p.decide(170, 0), None);
        assert_eq!(p.decide(171, 0), Some(false));
        p.applied(false, 5_000);
        assert_eq!(p.decide(255, 5_000 + PREFETCH_REENABLE_NS), None);
        assert_eq!(p.decide(0, 5_000 + PREFETCH_REENABLE_NS + 1), Some(true));
        p.applied(true, 9_000);
        assert!(p.enabled);
        assert_eq!(p.decide(0, 9_000), None);
    }

    // ---------------------------------------------------------------- registry + teardown

    struct MockOps {
        calls: Vec<String>,
        generation: Option<u64>,
        static_size: u32,
        register_status: u32,
        unregister_status: u32,
        alloc_fails: bool,
        /// SIZE(1) after the registration; 0 = ENABLE with the default entry count.
        hw_size: u32,
        hw_get_put: (u32, u32),
        write_get_fails: bool,
        prefetch: Option<bool>,
        force_disable: Option<bool>,
    }

    impl MockOps {
        fn new(generation: Option<u64>) -> Self {
            Self {
                calls: Vec::new(),
                generation,
                static_size: 0x3_0000,
                register_status: 0,
                unregister_status: 0,
                alloc_fails: false,
                hw_size: 0,
                hw_get_put: (0, 0),
                write_get_fails: false,
                prefetch: Some(false),
                force_disable: Some(true),
            }
        }
        fn live(generation: u64) -> Self {
            Self::new(Some(generation))
        }
        fn names(&self) -> Vec<&str> {
            self.calls
                .iter()
                .map(|s| s.split(':').next().unwrap())
                .collect()
        }
    }

    impl ReplayableOps for MockOps {
        fn session_generation(&mut self, gpu_id: u32) -> Option<u64> {
            self.calls.push(std::format!("generation:{gpu_id:x}"));
            self.generation
        }
        fn static_info(&mut self, gpu_id: u32) -> Result<GmmuStaticInfo, NvStatus> {
            self.calls.push(std::format!("static_info:{gpu_id:x}"));
            Ok(GmmuStaticInfo {
                replayable_size: self.static_size,
                ..GmmuStaticInfo::default()
            })
        }
        fn alloc_ring(&mut self, gpu_id: u32, generation: u64, bytes: u64) -> Option<RingAlloc> {
            self.calls
                .push(std::format!("alloc_ring:{gpu_id:x}:{generation}:{bytes:x}"));
            (!self.alloc_fails).then_some(RingAlloc {
                handle: 42,
                dma: 0x1_0000_0000,
                cpu: 0xffff_8880_0000_0000,
            })
        }
        fn register(&mut self, gpu_id: u32, g: &RingGeometry, dma: u64) -> NvStatus {
            self.calls
                .push(std::format!("register:{gpu_id:x}:{:x}:{dma:x}", g.size));
            NvStatus(self.register_status)
        }
        fn buffer_state(&mut self, gpu_id: u32, generation: u64) -> Option<VfBufferState> {
            self.calls
                .push(std::format!("buffer_state:{gpu_id:x}:{generation}"));
            let size = if self.hw_size == 0 {
                SIZE_ENABLE | (self.static_size / 32)
            } else {
                self.hw_size
            };
            (size != u32::MAX).then_some(VfBufferState {
                get: self.hw_get_put.0,
                put: self.hw_get_put.1,
                size,
                lo: 0x1000,
                hi: 0,
            })
        }
        fn write_get(&mut self, gpu_id: u32, generation: u64, get: u32) -> bool {
            self.calls
                .push(std::format!("write_get:{gpu_id:x}:{generation}:{get}"));
            !self.write_get_fails
        }
        fn set_prefetch(&mut self, gpu_id: u32, generation: u64, enable: bool) -> Option<bool> {
            self.calls
                .push(std::format!("set_prefetch:{gpu_id:x}:{generation}:{enable}"));
            self.prefetch
        }
        fn unregister(&mut self, gpu_id: u32) -> NvStatus {
            self.calls.push(std::format!("unregister:{gpu_id:x}"));
            NvStatus(self.unregister_status)
        }
        fn force_disable(&mut self, gpu_id: u32, generation: u64) -> Option<bool> {
            self.calls
                .push(std::format!("force_disable:{gpu_id:x}:{generation}"));
            self.force_disable
        }
        fn free_ring(&mut self, gpu_id: u32, generation: u64, handle: u64) {
            self.calls
                .push(std::format!("free_ring:{gpu_id:x}:{generation}:{handle}"));
        }
        fn start_poller(&mut self) {
            self.calls.push("start_poller".into());
        }
        fn stop_poller_sync(&mut self) {
            self.calls.push("stop_poller_sync".into());
        }
        fn log(&mut self, event: LogEvent, gpu_id: u32, a: u64, _b: u64, _c: u64, d: u64) {
            self.calls
                .push(std::format!("log:{event:?}:{gpu_id:x}:{a:x}:{d:x}"));
        }
    }

    const GPU: u32 = 0x0002_0000;

    fn marked(reg: &Registry, gpu: u32, generation: u64) -> bool {
        reg.slots.iter().any(|s| {
            s.state == SlotState::Free && s.gpu_id == gpu && s.failed_generation == generation
        })
    }

    #[test]
    fn default_off_makes_no_call_at_all() {
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        // gsp_replayable_faults=0, gsp_vas_replay=0: ENABLE_PAGE_FAULTING stripped as before.
        assert!(!reg.forward_page_faulting(&mut ops, false, false, GPU));
        // gsp_vas_replay=1 alone keeps its old meaning.
        assert!(reg.forward_page_faulting(&mut ops, false, true, GPU));
        reg.teardown_gpu(&mut ops, false, GPU);
        reg.teardown_all(&mut ops, false);
        assert!(
            ops.calls.is_empty(),
            "calls with the parameter off: {:?}",
            ops.calls
        );
        assert!(!reg.any_registered());
        assert_eq!(reg.slots, Registry::new().slots);
        // Both parameters on: the buffer is registered and serviced as well.
        assert!(reg.forward_page_faulting(&mut ops, true, true, GPU));
        assert!(reg.is_registered(GPU, 7));
        // gsp_vas_replay=1 still forwards the flag when the registration fails.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        ops.register_status = 0x56;
        assert!(reg.forward_page_faulting(&mut ops, true, true, GPU));
        assert!(!reg.any_registered());
    }

    #[test]
    fn registration_happens_once_per_session_and_starts_the_poller() {
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert_eq!(
            ops.calls,
            std::vec![
                "generation:20000",
                "static_info:20000",
                "alloc_ring:20000:7:30000",
                "register:20000:30000:100000000",
                "buffer_state:20000:7",
                "set_prefetch:20000:7:true",
                "log:Registered:20000:30000:7",
                "log:HwState:20000:0:0",
                "start_poller",
            ]
        );
        let i = reg.slot(GPU).unwrap();
        assert_eq!(reg.slots[i].ring.entries, 0x3_0000 / 32);
        assert_eq!(
            (reg.slots[i].ring.cached_get, reg.slots[i].ring.cached_put),
            (0, 0)
        );
        assert_eq!(reg.slots[i].geometry.pages, 0x30);
        assert!(reg.slots[i].prefetch.enabled);
        assert!(reg.is_registered(GPU, 7));
        ops.calls.clear();
        // Second VA space: no new RPC.
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert_eq!(ops.calls, std::vec!["generation:20000"]);
        // Second GPU: registered, but the poller already runs.
        ops.calls.clear();
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU + 0x100));
        assert!(!ops.names().contains(&"start_poller"));
        // PRF_FILTER written, or PAGE_FAULT_CTRL unreadable: noted in the HwState line only.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        ops.prefetch = None;
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert!(ops.calls.contains(&"log:HwState:20000:0:4".into()));
    }

    #[test]
    fn stale_get_put_at_registration_is_realigned() {
        // The wedge of the safety review: GET 5, PUT 9 left by an earlier registration, over a
        // freshly zeroed ring.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        ops.hw_get_put = (5, 9);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        let names = ops.names();
        let wg = names.iter().position(|n| *n == "write_get").unwrap();
        assert_eq!(ops.calls[wg], "write_get:20000:7:9");
        assert!(wg > names.iter().position(|n| *n == "buffer_state").unwrap());
        assert!(ops.calls.contains(&"log:HwState:20000:900000005:1".into()));
        let i = reg.slot(GPU).unwrap();
        let mut ring = reg.slots[i].ring;
        assert_eq!((ring.cached_get, ring.cached_put), (9, 9));
        // The next real fault, at 9, is consumed at once instead of stalling at 5 forever.
        let mut mem = MockRing::new(ring.entries as usize);
        let mut io = MockRegs::new();
        io.get = 9;
        io.put = 10;
        mem.e[9] = pkt(0x1000, 0x10000, 3, 1, 0, 0, false);
        assert!(ring.has_pending(&mut mem));
        let mut out = [Ga100Fault::empty(); 4];
        let st = ring.fetch(&mut io, &mut mem, &mut out, 16).unwrap();
        assert_eq!((st.raw, st.stalled), (1, false));
        assert_eq!(out[0].fault.page_va, 0x10000);
        // Pointers that agree are left alone.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        ops.hw_get_put = (4, 4);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert!(!ops.names().contains(&"write_get"));
        let i = reg.slot(GPU).unwrap();
        assert_eq!(
            (reg.slots[i].ring.cached_get, reg.slots[i].ring.cached_put),
            (4, 4)
        );
        // The GET write fails: undone like any unusable registration.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        ops.hw_get_put = (5, 9);
        ops.write_get_fails = true;
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert_eq!(
            ops.names(),
            std::vec![
                "generation",
                "static_info",
                "alloc_ring",
                "register",
                "buffer_state",
                "write_get",
                "unregister",
                "free_ring",
                "log",
            ]
        );
        assert!(!reg.any_registered());
    }

    #[test]
    fn failed_registration_strips_the_flag_and_is_not_retried_in_that_session() {
        // GSP-RM refused: it confirms that nothing is registered, then the ring goes.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        ops.register_status = 0x56;
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert_eq!(
            ops.calls,
            std::vec![
                "generation:20000",
                "static_info:20000",
                "alloc_ring:20000:7:30000",
                "register:20000:30000:100000000",
                "unregister:20000",
                "free_ring:20000:7:42",
                "log:RegisterFailed:20000:4:0",
            ]
        );
        ops.calls.clear();
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert_eq!(ops.names(), std::vec!["generation"]);
        // A new session retries.
        ops.generation = Some(8);
        ops.register_status = 0;
        ops.calls.clear();
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        // A transport failure (RPC timeout, fatal session) on the registration: GSP-RM may still
        // apply it, so without a confirmed unregister the ring stays with the session.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        ops.register_status = 0x65;
        ops.unregister_status = 0x65;
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert!(!ops.names().contains(&"free_ring"));
        assert!(ops.names().contains(&"force_disable"));
        assert_eq!(
            ops.calls.last().unwrap(),
            "log:RegisterFailed:20000:4:100000065"
        );
        // GSP-RM accepted the buffer but SIZE(1).ENABLE stayed clear (or the register cannot be
        // read): unregistered, freed after the confirmation, flag stripped.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(1);
        ops.hw_size = 0x1800;
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert_eq!(
            ops.names(),
            std::vec![
                "generation",
                "static_info",
                "alloc_ring",
                "register",
                "buffer_state",
                "unregister",
                "free_ring",
                "log",
            ]
        );
        let mut reg = Registry::new();
        let mut ops = MockOps::live(1);
        ops.hw_size = u32::MAX;
        ops.unregister_status = 0x65;
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert!(
            !ops.names().contains(&"free_ring"),
            "unconfirmed: leaked to the session"
        );
        // Bad sizes and allocation failures leave nothing allocated.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(1);
        ops.static_size = 257 * 4096;
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert!(!ops.names().contains(&"alloc_ring"));
        let mut reg = Registry::new();
        let mut ops = MockOps::live(1);
        ops.alloc_fails = true;
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert!(!ops.names().contains(&"register"));
        // No live session: nothing at all.
        let mut reg = Registry::new();
        let mut ops = MockOps::new(None);
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert_eq!(ops.names(), std::vec!["generation"]);
    }

    #[test]
    fn teardown_stops_the_poller_before_unregistering_and_frees_only_after_ok() {
        // Unregister confirmed: stop, unregister, free.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        ops.calls.clear();
        reg.teardown_gpu(&mut ops, true, GPU);
        assert_eq!(
            ops.calls,
            std::vec![
                "stop_poller_sync",
                "generation:20000",
                "unregister:20000",
                "free_ring:20000:7:42",
                "log:Unregistered:20000:100000000:0",
            ]
        );
        assert!(reg.slot(GPU).is_none());

        // Unregister refused: the memory is left to the session's DMA set (no free), and the CPU
        // clears SIZE(1).ENABLE so that no later session gets packets at the old address.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        ops.unregister_status = 0x65;
        ops.calls.clear();
        reg.teardown_gpu(&mut ops, true, GPU);
        assert_eq!(
            ops.calls,
            std::vec![
                "stop_poller_sync",
                "generation:20000",
                "unregister:20000",
                "force_disable:20000:7",
                "log:UnregisterFailedLeaked:20000:65:1",
            ]
        );
        assert!(marked(&reg, GPU, 7));
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));

        // Session already gone (or a newer one): no RPC, no free.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        ops.generation = None;
        ops.calls.clear();
        reg.teardown_gpu(&mut ops, true, GPU);
        assert_eq!(
            ops.names(),
            std::vec!["stop_poller_sync", "generation", "log"]
        );
        assert!(ops.calls[2].contains("SessionGoneLeaked"));
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        ops.generation = Some(8);
        ops.calls.clear();
        reg.teardown_gpu(&mut ops, true, GPU);
        assert!(!ops.names().contains(&"unregister") && !ops.names().contains(&"free_ring"));

        // Another GPU keeps its buffer: the poller is restarted after the synchronous stop.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU + 0x100));
        ops.calls.clear();
        reg.teardown_gpu(&mut ops, true, GPU);
        assert_eq!(ops.names().first(), Some(&"stop_poller_sync"));
        assert_eq!(ops.names().last(), Some(&"start_poller"));
        assert!(reg.is_registered(GPU + 0x100, 7));
        // teardown_all: every slot, then a final synchronous stop.
        ops.calls.clear();
        reg.teardown_all(&mut ops, true);
        assert_eq!(ops.names().last(), Some(&"stop_poller_sync"));
        assert!(ops.names().contains(&"unregister"));
        assert!(!reg.any_registered());
    }

    #[test]
    fn teardown_retires_the_ending_session_and_a_new_session_registers_again() {
        // boot_gsp_rm over a live session: the teardown runs while session 7 stays installed
        // until the new one replaces it, without nv_rs_rmapi_lock in between.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        reg.teardown_gpu(&mut ops, true, GPU);
        assert!(marked(&reg, GPU, 7));
        // A fault-capable space allocated in that window registers nothing with session 7.
        ops.calls.clear();
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert_eq!(ops.names(), std::vec!["generation"]);
        // The new session registers.
        ops.generation = Some(8);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        assert!(reg.is_registered(GPU, 8));
        assert!(!marked(&reg, GPU, 7));
        // A teardown with nothing registered marks the live session too, once per GPU.
        let mut reg = Registry::new();
        let mut ops = MockOps::live(3);
        reg.teardown_gpu(&mut ops, true, GPU);
        reg.teardown_gpu(&mut ops, true, GPU);
        assert_eq!(reg.slots.iter().filter(|s| s.gpu_id == GPU).count(), 1);
        assert!(marked(&reg, GPU, 3));
        assert!(!reg.forward_page_faulting(&mut ops, true, false, GPU));
        // Another GPU registers beside the mark, and its own teardown leaves the mark alone.
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU + 0x100));
        reg.teardown_gpu(&mut ops, true, GPU + 0x100);
        assert!(marked(&reg, GPU, 3) && marked(&reg, GPU + 0x100, 3));
        // Without a live session the marks of the GPU go.
        ops.generation = None;
        reg.teardown_gpu(&mut ops, true, GPU);
        assert!(reg.slots.iter().all(|s| s.gpu_id != GPU));
        assert!(marked(&reg, GPU + 0x100, 3));
    }

    #[test]
    fn a_slot_of_an_older_session_is_dropped_without_touching_its_memory() {
        let mut reg = Registry::new();
        let mut ops = MockOps::live(7);
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        // The session was replaced without our teardown: re-register for the new one.
        ops.generation = Some(9);
        ops.calls.clear();
        assert!(reg.forward_page_faulting(&mut ops, true, false, GPU));
        let names = ops.names();
        assert!(!names.contains(&"unregister") && !names.contains(&"free_ring"));
        assert!(ops.calls[1].contains("SessionGoneLeaked"));
        assert!(reg.is_registered(GPU, 9));
    }
}
