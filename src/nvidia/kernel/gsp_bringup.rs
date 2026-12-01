//! Live Turing–Blackwell GSP-RM firmware loader, GA102 SEC2/FWSEC boot driver,
//! sysmem `MSGQ_FLAGS_SWAP_RX` shared queue transport, and persistent RPC bridge.
//!
//! Pre-GSP architectures (Maxwell, Pascal, Volta) remain on the pre-GSP first-open
//! path in `adapter_start.rs`. Turing (`TU10x`/`TU11x`), Ampere (`GA10x`),
//! Ada (`AD10x`), Hopper (`GH100`), and Blackwell (`GB10x`/`GB20x`) route here via
//! `BootId::from_pmc_boot(pmc_boot_0, pmc_boot_42)`.
//!
//! 580.178.04 `nv-kernel.o_binary` parity wired here:
//! - `GspMsgQueuesInit` / `GspStatusQueueInit` / `msgqTxCreate` (`SWAP_RX = 1`)
//! - `kgspCreateRadix3_IMPL` (via `nv_rs_gsp_radix3_alloc`)
//! - `kgspPopulateWprMeta_TU102` / `kgspSetupLibosInitArgs_IMPL` / `kgspPopulateGspRmInitArgs_IMPL`
//! - `kgspExecuteFwsec_TU102` / `kgspParseFwsecUcodeFromVbiosImg_IMPL` (VBIOS FRTS -> WPR2)
//! - `kgspExecuteBooterLoad_TU102` / `kgspExecuteBooterUnloadIfNeeded_TU102` / `kgspExecuteHsFalcon_GA102`
//! - `kgspQueueAsyncInitRpcs_IMPL` (`rpcGspSetSystemInfo_v17_00` `0x3a8` + `SET_REGISTRY`)
//! - `kgspWaitForRmInitDone_IMPL` / `kgspExecuteSequencerBuffer_IMPL` (with live GSP `CORE_*` ops)
//! - `GET_GSP_STATIC_INFO` (`0x41`, `rpcGetGspStaticInfo_v14_00`)
//! - Live RPC forwarding (`ALLOC`, `CONTROL`, `FREE`, `DUP_OBJECT`, `MAP_MEMORY_DMA`, `UNMAP_MEMORY_DMA`)
//! - Clean teardown (`UNLOADING_GUEST_DRIVER` `0x2f` + wait halt + SEC2 `BooterUnload`)

use crate::{
    dma::LinuxDma,
    gpu::{GpuLease, LockedGpuRegisters},
};
use core::{ffi::c_void, mem, ptr, ptr::NonNull};
use nv_rs_abi::NvStatus;
use nv_rs_core::{
    dma::{Backend, Backing, DeviceMapping},
    gpu::{
        chip_arch::{ArchFamily, BootId},
        gsp_boot::{
            calculate_wpr_heap_size, init_wpr_meta_tu102, program_libos_boot_args_addr, riscv_reg,
            verify_frts_wpr2, GspFirmwareChipFamily, GspFwWprMeta, Tu102WprInputs,
        },
        gsp_hs_falcon::{
            decode_usable_fb_size_gp102, execute_hs_falcon_ga102, flcn_off, is_debug_mode_ga100,
            is_riscv_active_ga102, pack_kind, parse_fwsec_from_vbios, patch_booter_signature,
            patch_fwsec_frts_image, patch_fwsec_sb_image, read_gsp_ucode_fuse_version_ga100,
            read_sec2_ucode_fuse_version_ga100, reset_falcon_ga102, reset_into_riscv_ga102,
            BooterHeader, BooterPatchMeta, FalconRegs, GspBootPack, HsFalconExecParams,
            RiscvBootDesc, NV_PGC6_BSI_SECURE_SCRATCH_15,
            NV_PGC6_BSI_SECURE_SCRATCH_15_SCRUBBER_DONE_MIN,
        },
        gsp_image::{self, GspFirmware},
        gsp_msgq::{
            execute_gsp_sequencer_core_op, init_libos_log_page_table, write_gsp_rm_init_args,
            write_libos_init_args_v3, GspStaticInfo, GspSystemInfoParams, SysmemGspQueue,
            GSP_CMDQ_BYTES, GSP_CMDQ_OFFSET, GSP_SHARED_QUEUE_BYTES, GSP_STATIC_INFO_BYTES,
            GSP_STATQ_BYTES, GSP_STATQ_OFFSET, LIBOS3_LOGINIT_BYTES, LIBOS_LOG_BUFFER_BYTES,
            MSG_580_PAYLOAD_OFFSET,
        },
        gsp_rpc::{
            event, func, ContinuationAssembler, DupObjectPayload, FreePayload, GspAbiVersion,
            GspPostNocatRecord, GspUnlockRegistryConfig, MapMemoryDmaPayload, RmAllocHeader,
            RmControlHeader, UnloadingGuestDriverPayload, ALLOC_ROOT_PAYLOAD_BYTES,
            DEFAULT_GSP_ABI, DUP_OBJECT_PAYLOAD_BYTES, FREE_PAYLOAD_BYTES,
            MAP_MEMORY_DMA_PAYLOAD_BYTES, MSG_ELEM_HEADER_BYTES, MSG_ELEM_HDR_620_NO_ENC,
            MSG_PAGE_BYTES, NV_PGSP_QUEUE_HEAD_0, RM_ALLOC_HEADER_BYTES, RM_CONTROL_HEADER_BYTES,
            RPC_HEADER_BYTES, RPC_MAX_LENGTH, UNLOADING_GUEST_DRIVER_V1_BYTES,
        },
        gsp_sequencer::{execute_rpc_sequencer, SequencerHost},
        gsp_transport::{self, RingIndices, PRIMARY_QUEUE_ID},
        registers::RegisterIo,
    },
};

#[allow(dead_code)]
const GSP_RING_PAGES: u32 = 4;
const GSP_SCRATCH_BYTES: usize = 16 * MSG_PAGE_BYTES;
/// Maximum payload bytes buffered in the heap-allocated `GspWorkspace` per RPC call
/// (covers `rmapi::node::MAX_PARAMS = 0x2_0000` + RPC headers for `nvidia-smi` & CUDA).
pub const GSP_MAX_RPC_PAYLOAD: usize = 0x2_0000 + MSG_PAGE_BYTES;
/// Maximum tracked live client handles per `LiveGspSession` for lazy `ALLOC_ROOT` + teardown.
const MAX_GSP_CLIENTS: usize = 64;
/// Maximum tracked non-mirrored `(client, handle)` objects per `LiveGspSession` for multi-GPU routing.
const MAX_GSP_OBJECTS: usize = 256;
/// Per-packet RPC chunk cap (`MSG_PAGE_BYTES - MSG_ELEM_HEADER_BYTES = 0xfd0`) so
/// every packet fits in one 4 KiB ring slot and larger payloads exercise `CONTINUATION_RECORD`.
#[allow(dead_code)]
pub const GSP_PACKET_MAX_RPC_BYTES: usize = MSG_PAGE_BYTES - MSG_ELEM_HEADER_BYTES;
const GSP_WPR_META_DMA_BYTES: u64 = 0x1000;
const GSP_BOOT_POLL_ITERS: u32 = 1_500_000;
const GSP_RPC_POLL_ITERS: u32 = 200_000;
const REG_PFB_CSTATUS: u32 = 0x0010_0ce0;
const REG_PDISP_VGA_WORKSPACE_BASE: u32 = 0x0062_5f04;
const MAX_GSP_SESSIONS: usize = 8;
const VBIOS_MAX_BYTES: usize = 0x10_0000; // 1 MiB

const NOTE_GSP_STAGE: u32 = 0x4753_0001;
const NOTE_GSP_FAMILY: u32 = 0x4753_0002;
const NOTE_GSP_FW_STATUS: u32 = 0x4753_0003;
const NOTE_GSP_SEQ_CMDS: u32 = 0x4753_0004;
const NOTE_GSP_UNLOAD: u32 = 0x4753_0005;

static mut GSP_ABI: GspAbiVersion = DEFAULT_GSP_ABI;
static mut NEXT_GSP_CLIENT_HANDLE: u32 = 0xc1d0_0001;

/// Sets the active GSP-RM wire protocol ABI (`620` -> `R620` MCTP+NVDM, `580` -> `R580` legacy).
pub fn set_gsp_abi(abi: GspAbiVersion) {
    unsafe {
        *ptr::addr_of_mut!(GSP_ABI) = abi;
    }
}

/// Returns the active GSP-RM wire protocol ABI.
/// Returns the active GSP-RM ABI version (used by unit tests and future R620 dispatch).
#[allow(dead_code)]
pub fn gsp_abi() -> GspAbiVersion {
    unsafe { *ptr::addr_of!(GSP_ABI) }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvRsGspPciInfo {
    bar0_phys: u64,
    bar1_phys: u64,
    bar2_phys: u64,
    max_user_va: u64,
    host_page_size: u64,
    domain: u32,
    vendor_id: u16,
    device_id: u16,
    subvendor_id: u16,
    subdevice_id: u16,
    bus: u8,
    device: u8,
    function: u8,
    revision_id: u8,
    is_primary: u8,
    pad: [u8; 3],
}

extern "C" {
    fn nv_rs_firmware_request(
        pci: *mut c_void,
        name: *const u8,
        data: *mut *const u8,
        size: *mut usize,
        handle: *mut *mut c_void,
    ) -> i32;
    fn nv_rs_firmware_release(handle: *mut c_void);
    fn nv_rs_clock_store_alloc(bytes: usize) -> *mut c_void;
    fn nv_rs_clock_store_free(pointer: *mut c_void) -> i32;
    fn nv_rs_bringup_note(pci: *mut c_void, code: u32, value: u32);
    fn nv_rs_os_busy_us(microseconds: u32);
    fn nv_rs_pci_gpu_id(pci: *mut c_void) -> u32;
    fn nv_rs_pci_bus_master(pci: *mut c_void, enabled: bool) -> i32;
    fn nv_rs_pci_read32(pci: *mut c_void, offset: u64, value: *mut u32) -> i32;
    fn nv_rs_pci_write32(pci: *mut c_void, offset: u64, value: u32) -> i32;
    fn nv_rs_unlock_ada_tensor() -> bool;
    fn nv_rs_ada_tensor_unlock_log(gpu_id: u32, status: u8, plm: u32, ss0: u32, ss1: u32);
    fn nv_rs_dyn_bar1_p2p() -> bool;
    fn nv_rs_unpriv_profiling() -> bool;
    fn nv_rs_disable_ecc() -> bool;

    fn nv_rs_gsp_radix3_alloc(
        pci: *mut c_void,
        fw_bytes: *const u8,
        fw_len: usize,
        out_lvl0_dma: *mut u64,
        out_handle: *mut *mut c_void,
    ) -> i32;
    fn nv_rs_gsp_radix3_free(handle: *mut c_void);

    fn nv_rs_gsp_queue_alloc(
        pci: *mut c_void,
        cmdq_bytes: u32,
        statq_bytes: u32,
        out_pt_dma: *mut u64,
        out_vmap: *mut *mut u8,
        out_total_bytes: *mut usize,
        out_pt_entries: *mut u32,
        out_handle: *mut *mut c_void,
    ) -> i32;
    fn nv_rs_gsp_queue_sync_write(handle: *mut c_void);
    fn nv_rs_gsp_queue_sync_read(handle: *mut c_void);
    fn nv_rs_gsp_queue_free(handle: *mut c_void);

    fn nv_rs_gsp_pci_info(pci: *mut c_void, out: *mut NvRsGspPciInfo) -> i32;
    fn nv_rs_gsp_read_vbios(
        pci: *mut c_void,
        dst: *mut u8,
        max_bytes: usize,
        out_bytes: *mut usize,
    ) -> i32;
    fn nv_rs_gsp_log(pci: *mut c_void, stage: u32, a: u32, b: u32);
    fn nv_rs_gsp_sample_host_clock(source: u32, out_value: *mut u64) -> i32;
    #[cfg(not(nv_rs_edu_guest))]
    fn nv_rs_runtime_park(pci: *mut c_void);
    #[cfg(not(nv_rs_edu_guest))]
    fn nv_rs_rm_api_lock();
    #[cfg(not(nv_rs_edu_guest))]
    fn nv_rs_rm_api_unlock();
}

#[inline]
fn zero_bytes_novec(dst: &mut [u8]) {
    let mut i = 0usize;
    while i < dst.len() {
        dst[i] = core::hint::black_box(0);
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
    let mut i = 0usize;
    while i < 8 {
        buf[off + i] = b[i];
        i += 1;
    }
}

/// Returns `(filename_cstr, expected_pack_chip_id)` for families supported by this
/// GA102/AD102 SEC2-BooterLoad + FWSEC-FRTS R580 boot pipeline. Families that require a
/// different boot layout (Turing 76-byte desc, GA100 non-FRTS, Hopper/Blackwell FSP) are
/// rejected explicitly before touching hardware.
fn boot_pack_spec(family: GspFirmwareChipFamily) -> Option<(&'static [u8], u32)> {
    match family {
        GspFirmwareChipFamily::Ga10x => Some((b"nvidia-rs/580.178.04/ga102_boot.fw\0", 4)),
        GspFirmwareChipFamily::Ad10x => Some((b"nvidia-rs/580.178.04/ad102_boot.fw\0", 5)),
        _ => None,
    }
}

struct LoadedFirmware {
    handle: NonNull<c_void>,
    data: NonNull<u8>,
    size: usize,
}

impl LoadedFirmware {
    unsafe fn request_name(pci: *mut c_void, name: &[u8]) -> Result<Self, i32> {
        let mut data = ptr::null();
        let mut size = 0usize;
        let mut handle = ptr::null_mut();
        let err = nv_rs_firmware_request(pci, name.as_ptr(), &mut data, &mut size, &mut handle);
        if err != 0 {
            return Err(err);
        }
        let (Some(handle), Some(data)) = (NonNull::new(handle), NonNull::new(data.cast_mut()))
        else {
            if !handle.is_null() {
                nv_rs_firmware_release(handle);
            }
            return Err(-5);
        };
        Ok(Self { handle, data, size })
    }

    /// Requests the R580 (`580.178.04`) GSP firmware matching this live transport's wire format.
    /// Never loads an R620 ELF into the R580 `send_*_580`/`recv_one_580` queue transport.
    unsafe fn request_gsp_580(
        pci: *mut c_void,
        family: GspFirmwareChipFamily,
    ) -> Result<(Self, GspAbiVersion), i32> {
        let name = gsp_image::firmware_filename_cstr_for_abi(family, GspAbiVersion::R580)
            .ok_or(-95)?;
        let fw = Self::request_name(pci, name)?;
        Ok((fw, GspAbiVersion::R580))
    }

    fn bytes(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.data.as_ptr(), self.size) }
    }
}

impl Drop for LoadedFirmware {
    fn drop(&mut self) {
        unsafe { nv_rs_firmware_release(self.handle.as_ptr()) };
    }
}

struct Radix3Owned {
    handle: *mut c_void,
    lvl0_dma: u64,
}

impl Radix3Owned {
    fn allocate(pci: *mut c_void, fwimage: &[u8]) -> Result<Self, i32> {
        let mut lvl0_dma = 0u64;
        let mut handle = ptr::null_mut();
        let err = unsafe {
            nv_rs_gsp_radix3_alloc(
                pci,
                fwimage.as_ptr(),
                fwimage.len(),
                &mut lvl0_dma,
                &mut handle,
            )
        };
        if err != 0 || handle.is_null() {
            return Err(if err != 0 { err } else { -12 });
        }
        Ok(Self { handle, lvl0_dma })
    }
}

impl Drop for Radix3Owned {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let h = self.handle;
            self.handle = ptr::null_mut();
            unsafe { nv_rs_gsp_radix3_free(h) };
        }
    }
}

struct SharedQueueOwned {
    handle: *mut c_void,
    pt_dma: u64,
    vmap: *mut u8,
    total_bytes: usize,
    pt_entries: u32,
}

impl SharedQueueOwned {
    const fn empty() -> Self {
        Self {
            handle: ptr::null_mut(),
            pt_dma: 0,
            vmap: ptr::null_mut(),
            total_bytes: 0,
            pt_entries: 0,
        }
    }

    fn allocate(pci: *mut c_void) -> Result<Self, i32> {
        let mut q = Self::empty();
        let err = unsafe {
            nv_rs_gsp_queue_alloc(
                pci,
                GSP_CMDQ_BYTES as u32,
                GSP_STATQ_BYTES as u32,
                &mut q.pt_dma,
                &mut q.vmap,
                &mut q.total_bytes,
                &mut q.pt_entries,
                &mut q.handle,
            )
        };
        if err != 0 || q.handle.is_null() || q.vmap.is_null() || q.total_bytes < GSP_SHARED_QUEUE_BYTES
        {
            q.free_now();
            return Err(if err != 0 { err } else { -12 });
        }
        Ok(q)
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.vmap, self.total_bytes) }
    }

    fn sync_write(&self) {
        if !self.handle.is_null() {
            unsafe { nv_rs_gsp_queue_sync_write(self.handle) };
        }
    }

    fn sync_read(&self) {
        if !self.handle.is_null() {
            unsafe { nv_rs_gsp_queue_sync_read(self.handle) };
        }
    }

    fn free_now(&mut self) {
        if !self.handle.is_null() {
            let h = self.handle;
            self.handle = ptr::null_mut();
            self.vmap = ptr::null_mut();
            self.total_bytes = 0;
            unsafe { nv_rs_gsp_queue_free(h) };
        }
    }
}

/// Heap-allocated workspace keeping kernel stack frames well below 1,024 bytes.
pub(crate) struct GspWorkspace {
    pci_info: NvRsGspPciInfo,
    booter_load_params: Option<HsFalconExecParams>,
    wpr_meta: GspFwWprMeta,
    wpr_bytes: [u8; 256],
    page_tmp: [u8; MSG_PAGE_BYTES],
    scratch: [u8; GSP_SCRATCH_BYTES],
    tx_payload: [u8; GSP_MAX_RPC_PAYLOAD],
    rx_payload: [u8; GSP_MAX_RPC_PAYLOAD],
}

struct HeapWorkspace(NonNull<GspWorkspace>);

impl HeapWorkspace {
    fn allocate() -> Result<Self, i32> {
        let raw = unsafe { nv_rs_clock_store_alloc(mem::size_of::<GspWorkspace>()) }
            .cast::<GspWorkspace>();
        NonNull::new(raw).map(Self).ok_or(-12)
    }

    fn as_mut(&mut self) -> &mut GspWorkspace {
        unsafe { self.0.as_mut() }
    }

    fn into_raw(self) -> *mut GspWorkspace {
        let ptr = self.0.as_ptr();
        mem::forget(self);
        ptr
    }
}

impl Drop for HeapWorkspace {
    fn drop(&mut self) {
        let _ = unsafe { nv_rs_clock_store_free(self.0.as_ptr().cast()) };
    }
}

struct HeapBuf {
    ptr: NonNull<u8>,
    len: usize,
}

impl HeapBuf {
    fn allocate(len: usize) -> Result<Self, i32> {
        let raw = unsafe { nv_rs_clock_store_alloc(len) }.cast::<u8>();
        NonNull::new(raw).map(|ptr| Self { ptr, len }).ok_or(-12)
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for HeapBuf {
    fn drop(&mut self) {
        let _ = unsafe { nv_rs_clock_store_free(self.ptr.as_ptr().cast()) };
    }
}

struct DmaBuffer {
    backing: Backing,
    mapping: DeviceMapping,
}

impl DmaBuffer {
    fn allocate(dma: &mut LinuxDma, bytes: u64) -> Result<Self, i32> {
        let aligned = (bytes.max(0x1000) + 0xfff) & !0xfff;
        let backing = dma.allocate(aligned, 0x1000).map_err(|e| e.0)?;
        let mapping = match dma.map(&backing) {
            Ok(m) => m,
            Err(e) => {
                let _ = dma.release(&backing);
                return Err(e.0);
            }
        };
        Ok(Self { backing, mapping })
    }

    fn write_all(&self, dma: &mut LinuxDma, data: &[u8]) -> Result<(), i32> {
        unsafe { dma.write_backing(&self.backing, 0, data).map_err(|e| e.0)? };
        dma.flush_backing(&self.backing).map_err(|e| e.0)
    }

    fn read_u32(&self, dma: &LinuxDma, offset: u64) -> u32 {
        unsafe { dma.read_shared_word(&self.backing, &self.mapping, offset) }.unwrap_or(0)
    }

    fn release(self, dma: &mut LinuxDma) {
        let _ = dma.unmap(&self.backing, &self.mapping);
        let _ = dma.release(&self.backing);
    }
}

/// BAR0 + sequencer host operating over `LockedGpuRegisters` during boot.
struct BootBar0Host<'a> {
    regs: &'a mut LockedGpuRegisters,
    reg_save_area: [u32; 8],
    libos_args_dma: u64,
    boot_app_version: u32,
}

impl RegisterIo for BootBar0Host<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.regs.read32(offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.regs.write32(offset, value)
    }
}

impl SequencerHost for BootBar0Host<'_> {
    fn delay_us(&mut self, us: u32) {
        unsafe { nv_rs_os_busy_us(us) };
    }
    fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
        let slot = self
            .reg_save_area
            .get_mut(index as usize)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        *slot = value;
        Ok(())
    }
    fn core_op(&mut self, op: u32) -> Result<(), NvStatus> {
        execute_gsp_sequencer_core_op(
            self.regs,
            op,
            self.libos_args_dma,
            self.boot_app_version,
            |us| unsafe { nv_rs_os_busy_us(us) },
        )
    }
}

/// Live PCI BAR0 + sequencer host used by `LiveGspSession` under `nv_rs_rmapi_lock`.
struct GspPciHost {
    pci: *mut c_void,
    reg_save_area: [u32; 8],
    libos_args_dma: u64,
    boot_app_version: u32,
}

impl RegisterIo for GspPciHost {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        if self.pci.is_null() {
            return Err(NvStatus(0x40));
        }
        let mut val = 0u32;
        let rc = unsafe { nv_rs_pci_read32(self.pci, u64::from(offset), &mut val) };
        if rc == 0 {
            Ok(val)
        } else {
            Err(NvStatus(0x40))
        }
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        if self.pci.is_null() {
            return Err(NvStatus(0x40));
        }
        let rc = unsafe { nv_rs_pci_write32(self.pci, u64::from(offset), value) };
        if rc == 0 {
            Ok(())
        } else {
            Err(NvStatus(0x40))
        }
    }
}

impl SequencerHost for GspPciHost {
    fn delay_us(&mut self, us: u32) {
        unsafe { nv_rs_os_busy_us(us) };
    }

    fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
        let slot = self
            .reg_save_area
            .get_mut(index as usize)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        *slot = value;
        Ok(())
    }

    fn core_op(&mut self, op: u32) -> Result<(), NvStatus> {
        if op == nv_rs_core::gpu::gsp_sequencer::opcode::CORE_RESUME && self.libos_args_dma == 0 {
            return Err(nv_rs_core::rmapi::status::INVALID_STATE);
        }
        let pci = self.pci;
        let libos_args_dma = self.libos_args_dma;
        let boot_app_version = self.boot_app_version;
        let mut raw_io = GspPciHost {
            pci,
            reg_save_area: [0; 8],
            libos_args_dma,
            boot_app_version,
        };
        execute_gsp_sequencer_core_op(
            &mut raw_io,
            op,
            libos_args_dma,
            boot_app_version,
            |us| unsafe { nv_rs_os_busy_us(us) },
        )
    }
}

/// Pure, transport-agnostic GSP-RM RPC client engine operating on any `SequencerHost`
/// (retained for existing unit tests and offline verification).
#[allow(dead_code)]
pub struct GspRpcEngine {
    pub indices: RingIndices,
    pub max_poll_iters: u32,
    pub sequencer_cmds_executed: u32,
    pub nocat_records_seen: u32,
    pub last_nocat: Option<GspPostNocatRecord>,
}

#[allow(dead_code)]
impl GspRpcEngine {
    pub const fn new(indices: RingIndices, max_poll_iters: u32) -> Self {
        Self {
            indices,
            max_poll_iters,
            sequencer_cmds_executed: 0,
            nocat_records_seen: 0,
            last_nocat: None,
        }
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        function: u32,
        tx_payload: &[u8],
        rx_out: &mut [u8],
        expected_rx_len: usize,
    ) -> Result<(NvStatus, usize), NvStatus> {
        self.rpc_call_with_abi(
            host,
            cmdq,
            msgq,
            scratch,
            function,
            tx_payload,
            rx_out,
            expected_rx_len,
            GspAbiVersion::R580,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call_with_abi<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        function: u32,
        tx_payload: &[u8],
        rx_out: &mut [u8],
        expected_rx_len: usize,
        abi: GspAbiVersion,
    ) -> Result<(NvStatus, usize), NvStatus> {
        let (start_seq, _packets) = match abi {
            GspAbiVersion::R620 => gsp_transport::send_rpc_fragmented_620(
                host,
                &mut self.indices,
                PRIMARY_QUEUE_ID,
                cmdq,
                scratch,
                function,
                tx_payload,
                0,
                MSG_PAGE_BYTES - MSG_ELEM_HDR_620_NO_ENC,
            )?,
            GspAbiVersion::R580 => gsp_transport::send_rpc_fragmented(
                host,
                &mut self.indices,
                PRIMARY_QUEUE_ID,
                cmdq,
                scratch,
                function,
                tx_payload,
                0,
                GSP_PACKET_MAX_RPC_BYTES,
            )?,
        };
        let cap = expected_rx_len.min(rx_out.len());
        let mut asm = ContinuationAssembler::new(function, start_seq, cap);
        let polls = self.max_poll_iters.max(1);
        let pstart = match abi {
            GspAbiVersion::R620 => MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES,
            GspAbiVersion::R580 => MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES,
        };
        for _ in 0..polls {
            let received = match abi {
                GspAbiVersion::R620 => gsp_transport::recv_rpc_620(
                    host,
                    &mut self.indices,
                    PRIMARY_QUEUE_ID,
                    msgq,
                    scratch,
                )?
                .map(|(_, rpc, plen)| (rpc, plen)),
                GspAbiVersion::R580 => gsp_transport::recv_rpc(
                    host,
                    &mut self.indices,
                    PRIMARY_QUEUE_ID,
                    msgq,
                    scratch,
                )?
                .map(|(_, rpc, plen)| (rpc, plen)),
            };
            match received {
                Some((rpc, plen)) => {
                    if rpc.function == event::GSP_RUN_CPU_SEQUENCER {
                        let ran = gsp_transport::dispatch_sequencer_event(
                            host,
                            &rpc,
                            &scratch[pstart..pstart + plen],
                        )?;
                        self.sequencer_cmds_executed =
                            self.sequencer_cmds_executed.saturating_add(ran);
                        continue;
                    }
                    if rpc.function == event::GSP_POST_NOCAT_RECORD {
                        if let Ok(rec) =
                            GspPostNocatRecord::decode(&scratch[pstart..pstart + plen])
                        {
                            self.last_nocat = Some(rec);
                        }
                        self.nocat_records_seen = self.nocat_records_seen.saturating_add(1);
                        continue;
                    }
                    if rpc.function >= event::FIRST_EVENT {
                        continue;
                    }
                    let done = asm
                        .push(&rpc, &scratch[pstart..pstart + plen], &mut rx_out[..cap])
                        .map_err(|_| NvStatus(0x25))?;
                    if done {
                        return Ok((asm.primary_status(), asm.received_bytes()));
                    }
                }
                None => host.delay_us(10),
            }
        }
        Err(NvStatus(0x65))
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn alloc_root<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        client: u32,
        process_id: u32,
        name: &[u8],
    ) -> Result<NvStatus, NvStatus> {
        if tx_buf.len() < ALLOC_ROOT_PAYLOAD_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut tx_buf[..ALLOC_ROOT_PAYLOAD_BYTES]);
        wr_u32_le(tx_buf, 0x00, client);
        wr_u32_le(tx_buf, 0x04, process_id);
        let copy_len = name.len().min(99);
        copy_bytes_novec(&mut tx_buf[0x08..0x08 + copy_len], &name[..copy_len]);
        let (st, _) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::ALLOC_ROOT,
            &tx_buf[..ALLOC_ROOT_PAYLOAD_BYTES],
            rx_buf,
            ALLOC_ROOT_PAYLOAD_BYTES,
        )?;
        Ok(st)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rm_control<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        let total = RM_CONTROL_HEADER_BYTES
            .checked_add(params.len())
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if total > tx_buf.len() || total > rx_buf.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut tx_buf[..RM_CONTROL_HEADER_BYTES]);
        wr_u32_le(tx_buf, 0x00, client);
        wr_u32_le(tx_buf, 0x04, object);
        wr_u32_le(tx_buf, 0x08, cmd);
        wr_u32_le(tx_buf, 0x0c, 0);
        wr_u32_le(tx_buf, 0x10, params.len() as u32);
        copy_bytes_novec(&mut tx_buf[RM_CONTROL_HEADER_BYTES..total], params);
        let (st, rx_len) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::GSP_RM_CONTROL,
            &tx_buf[..total],
            rx_buf,
            total,
        )?;
        if rx_len >= RM_CONTROL_HEADER_BYTES {
            if let Ok((_out_hdr, out_params)) = RmControlHeader::decode(&rx_buf[..rx_len]) {
                copy_bytes_novec(params, out_params);
            }
        }
        Ok(st)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rm_alloc<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        client: u32,
        parent: u32,
        object: u32,
        class: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        let total = RM_ALLOC_HEADER_BYTES
            .checked_add(params.len())
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if total > tx_buf.len() || total > rx_buf.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut tx_buf[..RM_ALLOC_HEADER_BYTES]);
        wr_u32_le(tx_buf, 0x00, client);
        wr_u32_le(tx_buf, 0x04, parent);
        wr_u32_le(tx_buf, 0x08, object);
        wr_u32_le(tx_buf, 0x0c, class);
        wr_u32_le(tx_buf, 0x10, 0);
        wr_u32_le(tx_buf, 0x14, params.len() as u32);
        copy_bytes_novec(&mut tx_buf[RM_ALLOC_HEADER_BYTES..total], params);
        let (st, rx_len) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::GSP_RM_ALLOC,
            &tx_buf[..total],
            rx_buf,
            total,
        )?;
        if rx_len >= RM_ALLOC_HEADER_BYTES {
            if let Ok((_out_hdr, out_params)) = RmAllocHeader::decode(&rx_buf[..rx_len]) {
                copy_bytes_novec(params, out_params);
            }
        }
        Ok(st)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rm_free<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        client: u32,
        object: u32,
    ) -> Result<NvStatus, NvStatus> {
        let payload = FreePayload {
            client,
            parent: 0,
            object,
            status: 0,
        };
        let n = payload
            .encode(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let (st, _) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::FREE,
            &tx_buf[..n],
            rx_buf,
            FREE_PAYLOAD_BYTES,
        )?;
        Ok(st)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rm_dup_object<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        payload: DupObjectPayload,
    ) -> Result<NvStatus, NvStatus> {
        let n = payload
            .encode(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let (st, _) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::DUP_OBJECT,
            &tx_buf[..n],
            rx_buf,
            DUP_OBJECT_PAYLOAD_BYTES,
        )?;
        Ok(st)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn map_memory_dma<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        payload: &mut MapMemoryDmaPayload,
    ) -> Result<NvStatus, NvStatus> {
        let n = payload
            .encode(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let (st, rx_len) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::MAP_MEMORY_DMA,
            &tx_buf[..n],
            rx_buf,
            MAP_MEMORY_DMA_PAYLOAD_BYTES,
        )?;
        if st == NvStatus::OK && rx_len >= MAP_MEMORY_DMA_PAYLOAD_BYTES {
            if let Ok(decoded) = MapMemoryDmaPayload::decode(&rx_buf[..rx_len]) {
                payload.dma_offset = decoded.dma_offset;
            }
        }
        Ok(st)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn unloading_guest_driver<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        in_pm_transition: bool,
        gc6_entering: bool,
        new_level: u32,
    ) -> Result<NvStatus, NvStatus> {
        let payload = UnloadingGuestDriverPayload {
            in_pm_transition,
            gc6_entering,
            new_level,
        };
        let n = payload
            .encode_v1(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let (st, _) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::UNLOADING_GUEST_DRIVER,
            &tx_buf[..n],
            rx_buf,
            UNLOADING_GUEST_DRIVER_V1_BYTES,
        )?;
        Ok(st)
    }
}

/// Sends one synchronous 580.178.04 RPC over a live `SysmemGspQueue` (with automatic
/// `CONTINUATION_RECORD` fragmentation/reassembly and intervening async event servicing).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn sysmem_rpc_call<H: SequencerHost>(
    queue: &mut SysmemGspQueue,
    shared: &mut SharedQueueOwned,
    host: &mut H,
    scratch: &mut [u8],
    function: u32,
    tx_payload: &[u8],
    rx_out: &mut [u8],
    expected_rx_len: usize,
    max_polls: u32,
) -> Result<(NvStatus, usize), NvStatus> {
    let q_handle = shared.handle;
    let shared_mem = shared.as_mut_slice();
    let (start_seq, _packets) = queue.send_fragmented_580(
        shared_mem,
        scratch,
        function,
        tx_payload,
        0,
        RPC_MAX_LENGTH,
        || host.write32(NV_PGSP_QUEUE_HEAD_0, 0),
        || unsafe {
            if !q_handle.is_null() {
                nv_rs_gsp_queue_sync_write(q_handle);
            }
        },
    )?;

    let cap = expected_rx_len.min(rx_out.len());
    let mut asm = ContinuationAssembler::new(function, start_seq, cap);
    let polls = max_polls.max(1);
    for _ in 0..polls {
        let shared_mem = shared.as_mut_slice();
        let recv = queue.recv_one_580(
            shared_mem,
            scratch,
            || unsafe {
                if !q_handle.is_null() {
                    nv_rs_gsp_queue_sync_read(q_handle);
                }
            },
            || unsafe {
                if !q_handle.is_null() {
                    nv_rs_gsp_queue_sync_write(q_handle);
                }
            },
        )?;
        match recv {
            Some((_seq, rpc, plen)) => {
                if rpc.function == event::GSP_RUN_CPU_SEQUENCER {
                    let _ = execute_rpc_sequencer(
                        host,
                        &scratch[MSG_580_PAYLOAD_OFFSET..MSG_580_PAYLOAD_OFFSET + plen],
                    )?;
                    continue;
                }
                if rpc.function >= event::FIRST_EVENT {
                    continue;
                }
                let done = asm
                    .push(
                        &rpc,
                        &scratch[MSG_580_PAYLOAD_OFFSET..MSG_580_PAYLOAD_OFFSET + plen],
                        &mut rx_out[..cap],
                    )
                    .map_err(|_| NvStatus(0x25))?;
                if done {
                    return Ok((asm.primary_status(), asm.received_bytes()));
                }
            }
            None => host.delay_us(10),
        }
    }
    Err(NvStatus(0x65))
}

/// Persistent live GSP-RM RPC session for one Turing–Blackwell GPU.
struct LiveGspSession {
    active: bool,
    gpu_id: u32,
    pci: *mut c_void,
    family: ArchFamily,
    queue: SysmemGspQueue,
    shared: SharedQueueOwned,
    workspace: *mut GspWorkspace,
    dma: Option<LinuxDma>,
    wpr_dma: Option<DmaBuffer>,
    rmargs_dma: Option<DmaBuffer>,
    libos_args_dma: Option<DmaBuffer>,
    loginit_dma: Option<DmaBuffer>,
    logintr_dma: Option<DmaBuffer>,
    logrm_dma: Option<DmaBuffer>,
    logmnoc_dma: Option<DmaBuffer>,
    logdbg_dma: Option<DmaBuffer>,
    logroot_dma: Option<DmaBuffer>,
    logkrnl_dma: Option<DmaBuffer>,
    notify_op_dma: Option<DmaBuffer>,
    sysmem_flush_dma: Option<DmaBuffer>,
    booter_unload_dma: Option<DmaBuffer>,
    booter_unload_params: Option<HsFalconExecParams>,
    hw_launched: bool,
    gsp_ready: bool,
    libos_args_addr: u64,
    boot_app_version: u32,
    has_static_info: bool,
    static_info: GspStaticInfo,
    registered_clients: [u32; MAX_GSP_CLIENTS],
    gsp_objects: [(u32, u32); MAX_GSP_OBJECTS],
}

impl LiveGspSession {
    const fn empty() -> Self {
        Self {
            active: false,
            gpu_id: 0,
            pci: ptr::null_mut(),
            family: ArchFamily::Ampere,
            queue: SysmemGspQueue::new(),
            shared: SharedQueueOwned::empty(),
            workspace: ptr::null_mut(),
            dma: None,
            wpr_dma: None,
            rmargs_dma: None,
            libos_args_dma: None,
            loginit_dma: None,
            logintr_dma: None,
            logrm_dma: None,
            logmnoc_dma: None,
            logdbg_dma: None,
            logroot_dma: None,
            logkrnl_dma: None,
            notify_op_dma: None,
            sysmem_flush_dma: None,
            booter_unload_dma: None,
            booter_unload_params: None,
            hw_launched: false,
            gsp_ready: false,
            libos_args_addr: 0,
            boot_app_version: 0,
            has_static_info: false,
            static_info: GspStaticInfo::empty(),
            registered_clients: [0; MAX_GSP_CLIENTS],
            gsp_objects: [(0, 0); MAX_GSP_OBJECTS],
        }
    }

    fn make_host(&self) -> GspPciHost {
        GspPciHost {
            pci: self.pci,
            reg_save_area: [0; 8],
            libos_args_dma: self.libos_args_addr,
            boot_app_version: self.boot_app_version,
        }
    }

    fn record_object(&mut self, client: u32, handle: u32) {
        if client == 0 || handle == 0 {
            return;
        }
        let mut free_idx = None;
        for (i, slot) in self.gsp_objects.iter().enumerate() {
            if *slot == (client, handle) {
                return;
            }
            if *slot == (0, 0) && free_idx.is_none() {
                free_idx = Some(i);
            }
        }
        if let Some(i) = free_idx {
            self.gsp_objects[i] = (client, handle);
        }
    }

    fn remove_object(&mut self, client: u32, handle: u32) {
        if client == 0 || handle == 0 {
            return;
        }
        for slot in self.gsp_objects.iter_mut() {
            if *slot == (client, handle) {
                *slot = (0, 0);
            }
        }
    }

    fn remove_client_objects(&mut self, client: u32) {
        if client == 0 {
            return;
        }
        for slot in self.gsp_objects.iter_mut() {
            if slot.0 == client {
                *slot = (0, 0);
            }
        }
    }

    fn has_object(&self, client: u32, handle: u32) -> bool {
        client != 0
            && handle != 0
            && self
                .gsp_objects
                .iter()
                .any(|&(c, h)| c == client && h == handle)
    }

    fn has_client(&self, client: u32) -> bool {
        client != 0 && self.registered_clients.contains(&client)
    }

    fn record_client(&mut self, client: u32) {
        if client == 0 || self.has_client(client) {
            return;
        }
        for slot in self.registered_clients.iter_mut() {
            if *slot == 0 {
                *slot = client;
                return;
            }
        }
    }

    fn remove_client(&mut self, client: u32) -> bool {
        if client == 0 {
            return false;
        }
        let mut found = false;
        for slot in self.registered_clients.iter_mut() {
            if *slot == client {
                *slot = 0;
                found = true;
            }
        }
        found
    }

    /// Lazily registers `client` on GSP-RM via `GSP_RM_ALLOC` (`0x67`, `hClass = 0x0000`
    /// `NV01_ROOT`, `0x78`-byte `NV0000_ALLOC_PARAMETERS`), matching `deviceConstruct_IMPL`
    /// (`0x1a05f0..0x1a0650`) and `rpcRmApiAlloc_GSP` (`0x35e07b..0x35e2a8`) in 580.178.04
    /// `nv-kernel.o_binary`.
    #[inline(never)]
    fn ensure_client_registered(
        &mut self,
        client: u32,
        host: &mut GspPciHost,
        ws: &mut GspWorkspace,
    ) -> Result<(), NvStatus> {
        const NV0000_ALLOC_PARAMS_BYTES: usize = 0x78;
        const TOTAL_BYTES: usize = RM_ALLOC_HEADER_BYTES + NV0000_ALLOC_PARAMS_BYTES;
        if client == 0 || self.has_client(client) {
            return Ok(());
        }
        if TOTAL_BYTES > ws.tx_payload.len() || TOTAL_BYTES > ws.rx_payload.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut ws.tx_payload[..TOTAL_BYTES]);
        // `rpc_gsp_rm_alloc_v03_00` header (`0x20` bytes):
        // hClient = client, hParent = 0, hObject = 0, hClass = NV01_ROOT (0), paramsSize = 0x78.
        wr_u32_le(&mut ws.tx_payload, 0x00, client);
        wr_u32_le(&mut ws.tx_payload, 0x04, 0);
        wr_u32_le(&mut ws.tx_payload, 0x08, 0);
        wr_u32_le(&mut ws.tx_payload, 0x0c, 0);
        wr_u32_le(&mut ws.tx_payload, 0x10, 0);
        wr_u32_le(&mut ws.tx_payload, 0x14, NV0000_ALLOC_PARAMS_BYTES as u32);
        // `NV0000_ALLOC_PARAMETERS` (`0x78` bytes, `deviceConstruct_IMPL` `0x1a0604` + `0x1a0764`):
        // +0x00 = hClient, +0x04 = processID (0xffff_ffff for kernel/root proxy).
        wr_u32_le(&mut ws.tx_payload, RM_ALLOC_HEADER_BYTES, client);
        wr_u32_le(&mut ws.tx_payload, RM_ALLOC_HEADER_BYTES + 0x04, 0xffff_ffff);
        let (rpc_st, rx_len) = sysmem_rpc_call(
            &mut self.queue,
            &mut self.shared,
            host,
            &mut ws.scratch,
            func::GSP_RM_ALLOC,
            &ws.tx_payload[..TOTAL_BYTES],
            &mut ws.rx_payload,
            TOTAL_BYTES,
            GSP_RPC_POLL_ITERS,
        )?;
        if rpc_st != NvStatus::OK {
            return Err(rpc_st);
        }
        if rx_len >= RM_ALLOC_HEADER_BYTES {
            let hdr_st = NvStatus(rd_u32_le(&ws.rx_payload, 0x10));
            if hdr_st != NvStatus::OK {
                return Err(hdr_st);
            }
        }
        self.record_client(client);
        Ok(())
    }

    /// Frees `client` on GSP-RM if it was previously registered on this session.
    /// Keeps `client` tracked until GSP confirms the root was freed (or reports it
    /// already absent), so a transient enqueue failure or timeout can be retried later.
    #[inline(never)]
    fn free_client_if_registered(&mut self, client: u32) {
        if !self.active
            || self.pci.is_null()
            || self.workspace.is_null()
            || !self.has_client(client)
        {
            return;
        }
        let mut host = self.make_host();
        let ws = unsafe { &mut *self.workspace };
        let payload = FreePayload {
            client,
            parent: 0,
            object: client,
            status: 0,
        };
        let Ok(n) = payload.encode(&mut ws.tx_payload) else {
            return;
        };
        match sysmem_rpc_call(
            &mut self.queue,
            &mut self.shared,
            &mut host,
            &mut ws.scratch,
            func::FREE,
            &ws.tx_payload[..n],
            &mut ws.rx_payload,
            FREE_PAYLOAD_BYTES,
            GSP_RPC_POLL_ITERS,
        ) {
            Ok((st, _))
                if st == NvStatus::OK
                    || st == NvStatus(0x26) // NV_ERR_INVALID_CLIENT
                    || st == NvStatus(0x28) // NV_ERR_INVALID_OBJECT_HANDLE
                    || st == NvStatus(0x39) => // NV_ERR_OBJECT_NOT_FOUND
            {
                self.remove_client(client);
                self.remove_client_objects(client);
            }
            _ => {
                // Leave client tracked so subsequent cleanup/retry can reconcile it.
            }
        }
    }

    /// Frees a single object `(client, parent, object)` on GSP-RM (used to roll back
    /// mirrored allocations on local failure and to clean up detached device objects).
    #[inline(never)]
    fn free_object(&mut self, client: u32, parent: u32, object: u32) {
        if !self.active
            || self.pci.is_null()
            || self.workspace.is_null()
            || !self.has_client(client)
        {
            return;
        }
        let mut host = self.make_host();
        let ws = unsafe { &mut *self.workspace };
        let payload = FreePayload {
            client,
            parent,
            object,
            status: 0,
        };
        if let Ok(n) = payload.encode(&mut ws.tx_payload) {
            if let Ok((st, _)) = sysmem_rpc_call(
                &mut self.queue,
                &mut self.shared,
                &mut host,
                &mut ws.scratch,
                func::FREE,
                &ws.tx_payload[..n],
                &mut ws.rx_payload,
                FREE_PAYLOAD_BYTES,
                GSP_RPC_POLL_ITERS,
            ) {
                if st == NvStatus::OK
                    || st == NvStatus(0x26)
                    || st == NvStatus(0x28)
                    || st == NvStatus(0x39)
                {
                    self.remove_object(client, object);
                }
            }
        }
    }

    #[inline(never)]
    fn teardown(&mut self) {
        let mut gsp_quiesced = !self.hw_launched && !self.active;
        let mut sec2_quiesced = true;
        if (self.hw_launched || self.active) && !self.pci.is_null() {
            let mut host = self.make_host();
            let mut gsp_halted = false;
            if (self.gsp_ready || self.queue.statq_linked) && !self.workspace.is_null() {
                let ws = unsafe { &mut *self.workspace };
                // Drain any pending async events or stale late replies before sending
                // `UNLOADING_GUEST_DRIVER` so `statq` stays synchronized.
                let q_handle = self.shared.handle;
                for _ in 0..64u32 {
                    let popped = self.queue.recv_one_580(
                        self.shared.as_mut_slice(),
                        &mut ws.scratch,
                        || unsafe { nv_rs_gsp_queue_sync_read(q_handle) },
                        || unsafe { nv_rs_gsp_queue_sync_write(q_handle) },
                    );
                    if !matches!(popped, Ok(Some(_))) {
                        break;
                    }
                }
                let unload = UnloadingGuestDriverPayload {
                    in_pm_transition: false,
                    gc6_entering: false,
                    new_level: 0,
                };
                // Exact 580.178.04 `rpcUnloadingGuestDriver_v1F_07` (`0x35afd0`) +
                // `_kgspRpcDrainEvents` (`0x21c2c5`): `UNLOADING_GUEST_DRIVER` (`0x2f`) carries an
                // 8-byte request payload and completes on the primary reply header (`expected_rx_len = 0`).
                let note_val = if let Ok(n) = unload.encode_v1(&mut ws.tx_payload) {
                    match sysmem_rpc_call(
                        &mut self.queue,
                        &mut self.shared,
                        &mut host,
                        &mut ws.scratch,
                        func::UNLOADING_GUEST_DRIVER,
                        &ws.tx_payload[..n],
                        &mut ws.rx_payload,
                        0,
                        GSP_RPC_POLL_ITERS,
                    ) {
                        Ok((st, _)) => st.0,
                        Err(st) => 0x8000_0000 | st.0,
                    }
                } else {
                    0x8000_001f
                };
                let post_unload_mb0 = host
                    .read32(FalconRegs::GA102_GSP.reg_base + flcn_off::MAILBOX0)
                    .unwrap_or(0);
                unsafe {
                    nv_rs_bringup_note(self.pci, NOTE_GSP_UNLOAD, note_val);
                    nv_rs_gsp_log(self.pci, 90, note_val, post_unload_mb0);
                }
                // Wait for GSP processor suspend (`_kgspIsProcessorSuspended` `0x213780`:
                // `NV_PGSP_FALCON_MAILBOX0 == 0x8000_0000`) or RISC-V halt.
                for _ in 0..200_000u32 {
                    let mb0 = host
                        .read32(FalconRegs::GA102_GSP.reg_base + flcn_off::MAILBOX0)
                        .unwrap_or(0);
                    let riscv_stopped = matches!(
                        is_riscv_active_ga102(&mut host, FalconRegs::GA102_GSP),
                        Ok(false)
                    );
                    if mb0 == 0x8000_0000 || riscv_stopped {
                        gsp_halted = true;
                        break;
                    }
                    unsafe { nv_rs_os_busy_us(10) };
                }
            }
            if let Some(params) = self.booter_unload_params {
                // Exact `kgspTeardown_TU102` (`0x2145c0`): reset GSP Falcon first so GSP is
                // quiescent even if `UNLOADING_GUEST_DRIVER` timed out or boot failed after
                // `BooterLoad`, then run `FWSEC-SB` + SEC2 `BooterUnload`.
                let reset_ok = reset_falcon_ga102(
                    &mut host,
                    FalconRegs::GA102_GSP,
                    200_000,
                    |us| unsafe { nv_rs_os_busy_us(us) },
                )
                .is_ok();
                if reset_ok
                    && matches!(
                        is_riscv_active_ga102(&mut host, FalconRegs::GA102_GSP),
                        Ok(false)
                    )
                {
                    gsp_halted = true;
                }
                let fwsec_ok = if let Some(dma) = self.dma.as_mut() {
                    run_fwsec_sb_ga102(self.pci, dma, &mut host).is_ok()
                } else {
                    false
                };
                if !fwsec_ok {
                    // Best-effort GSP reset if FWSEC-SB failed before running BooterUnload.
                    let _ = reset_falcon_ga102(
                        &mut host,
                        FalconRegs::GA102_GSP,
                        200_000,
                        |us| unsafe { nv_rs_os_busy_us(us) },
                    );
                }
                let res = execute_hs_falcon_ga102(
                    &mut host,
                    FalconRegs::GA102_SEC2,
                    &params,
                    |us| unsafe { nv_rs_os_busy_us(us) },
                );
                let (mb0, mb1) = match res {
                    Ok(o) => {
                        sec2_quiesced = true;
                        (o.mailbox0, o.mailbox1)
                    }
                    Err(e) => {
                        sec2_quiesced = reset_falcon_ga102(
                            &mut host,
                            FalconRegs::GA102_SEC2,
                            200_000,
                            |us| unsafe { nv_rs_os_busy_us(us) },
                        )
                        .is_ok();
                        (0x8000_0000 | e.0, 0)
                    }
                };
                let post_cpuctl = host
                    .read32(FalconRegs::GA102_GSP.reg_base + flcn_off::CPUCTL)
                    .unwrap_or(0);
                let post_wpr2_hi = host
                    .read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI)
                    .unwrap_or(0);
                unsafe {
                    nv_rs_gsp_log(self.pci, 91, mb0, mb1);
                    nv_rs_gsp_log(self.pci, 92, post_cpuctl, post_wpr2_hi);
                }
            } else {
                let reset_ok = reset_falcon_ga102(
                    &mut host,
                    FalconRegs::GA102_GSP,
                    200_000,
                    |us| unsafe { nv_rs_os_busy_us(us) },
                )
                .is_ok();
                if reset_ok
                    && matches!(
                        is_riscv_active_ga102(&mut host, FalconRegs::GA102_GSP),
                        Ok(false)
                    )
                {
                    gsp_halted = true;
                }
            }
            gsp_quiesced = gsp_halted && sec2_quiesced;
        }
        // Disable PCI bus mastering BEFORE releasing any DMA-mapped queue or buffer so the
        // device cannot access freed system memory even if GSP/SEC2 failed to quiesce.
        let bus_master_disabled = if !self.pci.is_null() {
            unsafe { nv_rs_pci_bus_master(self.pci, false) == 0 }
        } else {
            true
        };
        if bus_master_disabled || gsp_quiesced {
            self.shared.free_now();
            if let Some(mut dma) = self.dma.take() {
                if let Some(b) = self.booter_unload_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.notify_op_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.sysmem_flush_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.logkrnl_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.logroot_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.logdbg_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.logmnoc_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.logrm_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.logintr_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.loginit_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.libos_args_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.rmargs_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.wpr_dma.take() {
                    b.release(&mut dma);
                }
                let _ = dma.close_in_place();
            }
        } else {
            // Neither bus-master disable nor Falcon quiescence could be confirmed; retain DMA
            // allocations pinned rather than freeing memory a live engine could still access.
            self.shared.handle = ptr::null_mut();
            self.shared.vmap = ptr::null_mut();
            self.shared.total_bytes = 0;
            let _ = self.dma.take();
            let _ = self.booter_unload_dma.take();
            let _ = self.notify_op_dma.take();
            let _ = self.sysmem_flush_dma.take();
            let _ = self.logkrnl_dma.take();
            let _ = self.logroot_dma.take();
            let _ = self.logdbg_dma.take();
            let _ = self.logmnoc_dma.take();
            let _ = self.logrm_dma.take();
            let _ = self.logintr_dma.take();
            let _ = self.loginit_dma.take();
            let _ = self.libos_args_dma.take();
            let _ = self.rmargs_dma.take();
            let _ = self.wpr_dma.take();
        }
        if !self.workspace.is_null() {
            let raw = self.workspace;
            self.workspace = ptr::null_mut();
            let _ = unsafe { nv_rs_clock_store_free(raw.cast()) };
        }
        self.booter_unload_params = None;
        self.hw_launched = false;
        self.gsp_ready = false;
        self.libos_args_addr = 0;
        self.boot_app_version = 0;
        self.has_static_info = false;
        let mut i = 0;
        while i < self.registered_clients.len() {
            self.registered_clients[i] = core::hint::black_box(0);
            i += 1;
        }
        let mut j = 0;
        while j < self.gsp_objects.len() {
            self.gsp_objects[j] = (core::hint::black_box(0), core::hint::black_box(0));
            j += 1;
        }
        self.active = false;
        self.gpu_id = 0;
        self.pci = ptr::null_mut();
    }
}

struct GspSessionPool {
    sessions: [LiveGspSession; MAX_GSP_SESSIONS],
}

impl GspSessionPool {
    const fn new() -> Self {
        Self {
            sessions: [const { LiveGspSession::empty() }; MAX_GSP_SESSIONS],
        }
    }

    fn by_gpu_mut(&mut self, gpu_id: u32) -> Option<&mut LiveGspSession> {
        if gpu_id == 0 {
            return None;
        }
        self.sessions
            .iter_mut()
            .find(|s| s.active && s.gpu_id == gpu_id)
    }

    fn any_active(&self) -> bool {
        self.sessions.iter().any(|s| s.active)
    }

    fn has_active(&self, gpu_id: u32) -> bool {
        gpu_id != 0
            && self
                .sessions
                .iter()
                .any(|s| s.active && s.gpu_id == gpu_id)
    }

    fn has_session_for(&self, gpu_id: u32) -> bool {
        gpu_id != 0
            && self
                .sessions
                .iter()
                .any(|s| (s.active || s.hw_launched) && s.gpu_id == gpu_id)
    }

    fn lookup_object_gpu(&self, client: u32, handle: u32) -> Option<u32> {
        self.sessions
            .iter()
            .find(|s| s.active && s.gpu_id != 0 && s.has_object(client, handle))
            .map(|s| s.gpu_id)
    }

    #[inline(never)]
    fn acquire_slot(&mut self, gpu_id: u32) -> Result<usize, i32> {
        let mut idx = None;
        for (i, s) in self.sessions.iter_mut().enumerate() {
            if (s.active || s.hw_launched) && s.gpu_id == gpu_id {
                s.teardown();
                idx = Some(i);
                break;
            }
        }
        if idx.is_none() {
            for (i, s) in self.sessions.iter().enumerate() {
                if !s.active && !s.hw_launched {
                    idx = Some(i);
                    break;
                }
            }
        }
        let i = idx.ok_or(-12)?;
        self.sessions[i].teardown();
        Ok(i)
    }
}

static mut GSP_SESSIONS: GspSessionPool = GspSessionPool::new();

pub fn has_active_session(gpu_id: u32) -> bool {
    unsafe { (*ptr::addr_of!(GSP_SESSIONS)).has_active(gpu_id) }
}

pub fn has_session_for(gpu_id: u32) -> bool {
    unsafe { (*ptr::addr_of!(GSP_SESSIONS)).has_session_for(gpu_id) }
}

pub fn any_active_session() -> bool {
    unsafe { (*ptr::addr_of!(GSP_SESSIONS)).any_active() }
}

/// Resolves the `gpu_id` of a GSP-only `(client, handle)` object across active sessions.
pub fn lookup_object_gpu(client: u32, handle: u32) -> Option<u32> {
    unsafe { (*ptr::addr_of!(GSP_SESSIONS)).lookup_object_gpu(client, handle) }
}

/// Returns the 16-byte GPU UUID reported by GSP-RM `GET_GSP_STATIC_INFO` (`0x41`), if available.
pub fn static_info_uuid(gpu_id: u32) -> Option<[u8; 16]> {
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    pool.by_gpu_mut(gpu_id)
        .filter(|s| s.has_static_info)
        .map(|s| s.static_info.gpu_uuid)
}

/// Frees a single object `(client, parent, object)` on the active GSP-RM session for `gpu_id`.
#[inline(never)]
pub fn free_object_on_session(gpu_id: u32, client: u32, parent: u32, object: u32) {
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    if let Some(session) = pool.by_gpu_mut(gpu_id) {
        session.free_object(client, parent, object);
    }
}

/// Frees `client` on every active GSP-RM session where it was registered (used on `NV_ESC_RM_FREE`
/// of a root handle and on file descriptor `release()`).
#[inline(never)]
pub fn free_client_on_all_sessions(client: u32) {
    if client == 0 {
        return;
    }
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    for session in pool.sessions.iter_mut() {
        if session.active {
            session.free_client_if_registered(client);
        }
    }
}

#[inline(never)]
pub fn teardown_gsp_rm(gpu_id: u32) {
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    if let Some(session) = pool.by_gpu_mut(gpu_id) {
        session.teardown();
    }
}

#[inline(never)]
pub fn teardown_all_gsp_sessions() {
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    for session in pool.sessions.iter_mut() {
        if session.active || session.hw_launched {
            session.teardown();
        }
    }
}

fn next_client_handle() -> u32 {
    unsafe {
        let h = *ptr::addr_of!(NEXT_GSP_CLIENT_HANDLE);
        *ptr::addr_of_mut!(NEXT_GSP_CLIENT_HANDLE) = h.wrapping_add(1).max(0xc1d0_0001);
        h
    }
}

/// Returns true if `cmd` carries an embedded host userspace pointer (`NvP64`) in its parameter
/// struct according to 580.178.04 `nv-kernel.o_binary` `embeddedParamCopyIn` (`0x323d00`).
/// Such commands must NEVER be forwarded raw to GSP-RM (GSP RISC-V cannot dereference host VAs).
const fn has_embedded_user_ptr(cmd: u32) -> bool {
    matches!(
        cmd,
        0x0041_0110
            | 0x0073_0120
            | 0x0080_0201
            | 0x0080_1102
            | 0x0080_1104
            | 0x0080_1301
            | 0x0080_1401
            | 0x0080_1701
            | 0x0080_170d
            | 0x0080_180f
            | 0x2080_0122
            | 0x2080_0123
            | 0x2080_0124
            | 0x2080_016e
            | 0x2080_01e8
            | 0x2080_0610
            | 0x2080_0802
            | 0x2080_0803
            | 0x2080_0806
            | 0x2080_1201
            | 0x2080_1802
            | 0x2080_2204
            | 0x2080_2402
            | 0x2080_2a01
            | 0x402c_0102
            | 0x402c_0105
            | 0x83de_0315
            | 0x83de_0316
            | 0x83de_0326
            | 0x83de_0327
            | 0xa0bc_0101
            | 0xb06f_010c
            | 0xb06f_010d
    )
}

#[inline(never)]
fn read_ptimer_ns(host: &mut GspPciHost) -> Result<u64, NvStatus> {
    // NV_PTIMER_TIME_1 (`0x9410`), NV_PTIMER_TIME_0 (`0x9400`) double-read loop.
    for _ in 0..8u32 {
        let hi1 = host.read32(0x9410)?;
        let lo = host.read32(0x9400)?;
        let hi2 = host.read32(0x9410)?;
        if hi1 == hi2 {
            return Ok((u64::from(hi1) << 32) | u64::from(lo));
        }
    }
    Err(NvStatus(0x65))
}

#[inline(never)]
fn sample_host_clock(source: u8) -> Result<u64, NvStatus> {
    let mut val = 0u64;
    let rc = unsafe { nv_rs_gsp_sample_host_clock(u32::from(source), &mut val) };
    if rc == 0 {
        Ok(val)
    } else if rc == -95 {
        Err(NvStatus::NOT_SUPPORTED)
    } else if rc == -22 {
        Err(NvStatus::INVALID_ARGUMENT)
    } else {
        Err(NvStatus(0x40))
    }
}

/// Executes a single flat `GSP_RM_CONTROL` (`0x4c`) whose payload parameters have already been
/// written into `ws.tx_payload[RM_CONTROL_HEADER_BYTES .. RM_CONTROL_HEADER_BYTES + params_len]`.
#[inline(never)]
fn send_gsp_rm_control_in_ws(
    session: &mut LiveGspSession,
    host: &mut GspPciHost,
    ws: &mut GspWorkspace,
    client: u32,
    object: u32,
    cmd: u32,
    params_len: usize,
) -> Result<(NvStatus, usize), NvStatus> {
    let total = RM_CONTROL_HEADER_BYTES.saturating_add(params_len);
    if total > ws.tx_payload.len() || total > ws.rx_payload.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    zero_bytes_novec(&mut ws.tx_payload[..RM_CONTROL_HEADER_BYTES]);
    wr_u32_le(&mut ws.tx_payload, 0x00, client);
    wr_u32_le(&mut ws.tx_payload, 0x04, object);
    wr_u32_le(&mut ws.tx_payload, 0x08, cmd);
    wr_u32_le(&mut ws.tx_payload, 0x0c, 0);
    wr_u32_le(&mut ws.tx_payload, 0x10, params_len as u32);
    // `rpcRmApiControl_GSP` (`0x35d80c..0x35d819`):
    // +0x14 (`0x34(%r13)`): bit 1 (`0x2`) is `NV_RM_RPC_CONTROL_FLAGS_SERIALIZED`
    // (FINN-serialized params), NOT `bPrivileged`. Raw unserialized params must pass `0`.
    wr_u32_le(&mut ws.tx_payload, 0x14, 0);
    let (rpc_st, rx_len) = sysmem_rpc_call(
        &mut session.queue,
        &mut session.shared,
        host,
        &mut ws.scratch,
        func::GSP_RM_CONTROL,
        &ws.tx_payload[..total],
        &mut ws.rx_payload,
        total,
        GSP_RPC_POLL_ITERS,
    )?;
    let mut ctrl_st = rpc_st;
    if rx_len >= RM_CONTROL_HEADER_BYTES {
        let hdr_st = NvStatus(rd_u32_le(&ws.rx_payload, 0x0c));
        if ctrl_st == NvStatus::OK {
            ctrl_st = hdr_st;
        }
    }
    Ok((ctrl_st, rx_len))
}

/// Handles CPU-RM-only controls (`0x2080_0406`) and translates pointer-carrying V1 info controls
/// (`0x2080_1201`, `0x2080_1801`, `0x2080_0802`, `0x0080_0201`) to their flat V2 GSP-RM RPCs.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn dispatch_gsp_rm_control(
    session: &mut LiveGspSession,
    host: &mut GspPciHost,
    ws: &mut GspWorkspace,
    client: u32,
    object: u32,
    cmd: u32,
    params: &mut [u8],
    nested: &mut [u8],
) -> NvStatus {
    // 1. CPU-RM-only control: 0x2080_0406 `NV2080_CTRL_CMD_TIMER_GET_GPU_CPU_TIME_CORRELATION_INFO`
    // (`subdeviceCtrlCmdTimerGetGpuCpuTimeCorrelationInfo_IMPL` `0x2c90a0`).
    if cmd == 0x2080_0406 {
        if params.len() < 264 {
            return nv_rs_core::rmapi::status::INVALID_PARAM_STRUCT;
        }
        let source = params[0];
        let count = params[1];
        if count > 16 {
            return NvStatus::INVALID_ARGUMENT;
        }
        if (source >> 4) == 1 {
            return NvStatus::NOT_SUPPORTED;
        }
        if (source >> 4) != 0 {
            return NvStatus::INVALID_ARGUMENT;
        }
        match source {
            1 | 2 => {
                // SOURCE_CPU_OSTIME (1, host us) / SOURCE_CPU_TSC (2, host rdtsc)
                for i in 0..usize::from(count) {
                    let host_ts = match sample_host_clock(source) {
                        Ok(t) => t,
                        Err(st) => return st,
                    };
                    let gpu_ns = match read_ptimer_ns(host) {
                        Ok(t) => t,
                        Err(st) => return st,
                    };
                    let off = 8 + i * 16;
                    wr_u64_le(params, off, host_ts);
                    wr_u64_le(params, off + 8, gpu_ns);
                }
            }
            3 => {
                // SOURCE_CPU_OSPERFCOUNTER (3, host monotonic raw ns bracketed around PTIMER)
                let mut host_ts = [0u64; 4];
                let mut gpu_lo = [0u32; 3];
                let mut hi = match host.read32(0x9410) {
                    Ok(v) => v,
                    Err(st) => return st,
                };
                for _ in 0..8u32 {
                    for k in 0..3usize {
                        host_ts[k] = match sample_host_clock(3) {
                            Ok(t) => t,
                            Err(st) => return st,
                        };
                        gpu_lo[k] = match host.read32(0x9400) {
                            Ok(v) => v,
                            Err(st) => return st,
                        };
                    }
                    host_ts[3] = match sample_host_clock(3) {
                        Ok(t) => t,
                        Err(st) => return st,
                    };
                    let hi2 = match host.read32(0x9410) {
                        Ok(v) => v,
                        Err(st) => return st,
                    };
                    if hi == hi2 {
                        let d0 = host_ts[1].saturating_sub(host_ts[0]);
                        let d1 = host_ts[2].saturating_sub(host_ts[1]);
                        let d2 = host_ts[3].saturating_sub(host_ts[2]);
                        let best = if d0 <= d1 && d0 <= d2 {
                            0
                        } else if d1 <= d2 {
                            1
                        } else {
                            2
                        };
                        let cpu_mid = host_ts[best].wrapping_add(host_ts[best + 1]) >> 1;
                        let gpu_ns = (u64::from(hi) << 32) | u64::from(gpu_lo[best]);
                        wr_u64_le(params, 8, cpu_mid);
                        wr_u64_le(params, 16, gpu_ns);
                        return NvStatus::OK;
                    }
                    hi = hi2;
                }
                return NvStatus(0x65);
            }
            _ => return NvStatus::NOT_SUPPORTED,
        }
        return NvStatus::OK;
    }

    if let Err(e) = session.ensure_client_registered(client, host, ws) {
        return e;
    }

    // 2. V1 embedded-pointer -> V2 flat GSP-RM translations matching `nv-kernel.o_binary`:
    match cmd {
        // `0x2080_1201` (`GR_GET_INFO`, 32 B) -> `0x2080_1228` (`GR_GET_INFO_V2`, 0x1e8 = 488 B)
        // Verified in `subdeviceCtrlCmdKGrGetInfo_IMPL` (`0x200a50..0x200b78`).
        0x2080_1201 if params.len() >= 32 => {
            const V2_BYTES: usize = 0x1e8;
            let count = rd_u32_le(params, 0) as usize;
            let list_ptr = rd_u64_le(params, 8);
            if list_ptr == 0 || count == 0 || count > 0x3a || nested.len() < count * 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let base = RM_CONTROL_HEADER_BYTES;
            zero_bytes_novec(&mut ws.tx_payload[base..base + V2_BYTES]);
            wr_u32_le(&mut ws.tx_payload, base, count as u32);
            copy_bytes_novec(&mut ws.tx_payload[base + 4..base + 4 + count * 8], &nested[..count * 8]);
            copy_bytes_novec(&mut ws.tx_payload[base + 0x1d8..base + 0x1e8], &params[0x10..0x20]);
            match send_gsp_rm_control_in_ws(session, host, ws, client, object, 0x2080_1228, V2_BYTES) {
                Ok((st, rx_len)) => {
                    if st == NvStatus::OK && rx_len >= base + 4 + count * 8 {
                        copy_bytes_novec(&mut nested[..count * 8], &ws.rx_payload[base + 4..base + 4 + count * 8]);
                    }
                    st
                }
                Err(e) => e,
            }
        }
        // 0x2080_121b (GR_GET_GLOBAL_SM_ORDER, 9240 B) is handled on CPU-RM in stock 580.178.04
        // from static GR data fetched via 0x2080_0a22 (0x8720 B, 8 * 0x10e4 B per engine).
        0x2080_121b if params.len() >= 0x2404 => {
            const STATIC_BYTES: usize = 0x8720;
            const ENGINE0_SM_BYTES: usize = 0x10e0; // 240 * 18 B
            const ENGINE0_BYTES: usize = 0x10e4;
            let base = RM_CONTROL_HEADER_BYTES;
            zero_bytes_novec(&mut ws.tx_payload[base..base + STATIC_BYTES]);
            match send_gsp_rm_control_in_ws(
                session,
                host,
                ws,
                client,
                object,
                0x2080_0a22,
                STATIC_BYTES,
            ) {
                Ok((st, rx_len)) => {
                    if st == NvStatus::OK && rx_len >= base + ENGINE0_BYTES {
                        let raw_sm = u16::from_le_bytes([
                            ws.rx_payload[base + ENGINE0_SM_BYTES],
                            ws.rx_payload[base + ENGINE0_SM_BYTES + 1],
                        ]);
                        let num_tpc = u16::from_le_bytes([
                            ws.rx_payload[base + ENGINE0_SM_BYTES + 2],
                            ws.rx_payload[base + ENGINE0_SM_BYTES + 3],
                        ]);
                        let num_sm = raw_sm.min(240);
                        let copy_len = usize::from(num_sm) * 18;
                        zero_bytes_novec(&mut params[..0x2404]);
                        copy_bytes_novec(
                            &mut params[..copy_len],
                            &ws.rx_payload[base..base + copy_len],
                        );
                        params[0x2400] = (num_sm & 0xff) as u8;
                        params[0x2401] = (num_sm >> 8) as u8;
                        params[0x2402] = (num_tpc & 0xff) as u8;
                        params[0x2403] = (num_tpc >> 8) as u8;
                    }
                    st
                }
                Err(e) => e,
            }
        }
        // `0x2080_1802` (`BUS_GET_INFO`, 16 B) -> `0x2080_1823` (`BUS_GET_INFO_V2`, 420 B).
        0x2080_1802 if params.len() >= 16 => {
            const V2_BYTES: usize = 420;
            let count = rd_u32_le(params, 0) as usize;
            let list_ptr = rd_u64_le(params, 8);
            if list_ptr == 0 || count == 0 || count > 52 || nested.len() < count * 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let base = RM_CONTROL_HEADER_BYTES;
            zero_bytes_novec(&mut ws.tx_payload[base..base + V2_BYTES]);
            wr_u32_le(&mut ws.tx_payload, base, count as u32);
            copy_bytes_novec(&mut ws.tx_payload[base + 4..base + 4 + count * 8], &nested[..count * 8]);
            match send_gsp_rm_control_in_ws(session, host, ws, client, object, 0x2080_1823, V2_BYTES) {
                Ok((st, rx_len)) => {
                    if st == NvStatus::OK && rx_len >= base + 4 + count * 8 {
                        copy_bytes_novec(&mut nested[..count * 8], &ws.rx_payload[base + 4..base + 4 + count * 8]);
                    }
                    st
                }
                Err(e) => e,
            }
        }
        // `0x2080_0802` (`BIOS_GET_INFO`, 16 B) -> `0x2080_0810` (`BIOS_GET_INFO_V2`, 124 B).
        0x2080_0802 if params.len() >= 16 => {
            const V2_BYTES: usize = 124;
            let count = rd_u32_le(params, 0) as usize;
            let list_ptr = rd_u64_le(params, 8);
            if list_ptr == 0 || count == 0 || count > 15 || nested.len() < count * 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let base = RM_CONTROL_HEADER_BYTES;
            zero_bytes_novec(&mut ws.tx_payload[base..base + V2_BYTES]);
            wr_u32_le(&mut ws.tx_payload, base, count as u32);
            copy_bytes_novec(&mut ws.tx_payload[base + 4..base + 4 + count * 8], &nested[..count * 8]);
            match send_gsp_rm_control_in_ws(session, host, ws, client, object, 0x2080_0810, V2_BYTES) {
                Ok((st, rx_len)) => {
                    if st == NvStatus::OK && rx_len >= base + 4 + count * 8 {
                        copy_bytes_novec(&mut nested[..count * 8], &ws.rx_payload[base + 4..base + 4 + count * 8]);
                    }
                    st
                }
                Err(e) => e,
            }
        }
        // `0x0080_0201` (`GPU_GET_CLASSLIST`, 16 B) -> `0x0080_0292` (`GPU_GET_CLASSLIST_V2`, 804 B).
        0x0080_0201 if params.len() >= 16 => {
            const V2_BYTES: usize = 804;
            let req_count = rd_u32_le(params, 0) as usize;
            let list_ptr = rd_u64_le(params, 8);
            if list_ptr != 0 && req_count > 200 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let base = RM_CONTROL_HEADER_BYTES;
            zero_bytes_novec(&mut ws.tx_payload[base..base + V2_BYTES]);
            match send_gsp_rm_control_in_ws(session, host, ws, client, object, 0x0080_0292, V2_BYTES) {
                Ok((st, rx_len)) => {
                    if st == NvStatus::OK && rx_len >= base + 4 {
                        let avail = (rd_u32_le(&ws.rx_payload, base) as usize).min(200);
                        if list_ptr == 0 {
                            wr_u32_le(params, 0, avail as u32);
                        } else {
                            let n = req_count.min(avail).min(nested.len() / 4);
                            if rx_len >= base + 4 + n * 4 {
                                copy_bytes_novec(&mut nested[..n * 4], &ws.rx_payload[base + 4..base + 4 + n * 4]);
                            }
                            wr_u32_le(params, 0, n as u32);
                        }
                    }
                    st
                }
                Err(e) => e,
            }
        }
        _ => {
            // Never forward raw embedded host userspace pointers to GSP-RM!
            if has_embedded_user_ptr(cmd) || !nested.is_empty() {
                return NvStatus::NOT_SUPPORTED;
            }
            let total = RM_CONTROL_HEADER_BYTES.saturating_add(params.len());
            if total > ws.tx_payload.len() || total > ws.rx_payload.len() {
                return NvStatus::INVALID_ARGUMENT;
            }
            copy_bytes_novec(&mut ws.tx_payload[RM_CONTROL_HEADER_BYTES..total], params);
            match send_gsp_rm_control_in_ws(session, host, ws, client, object, cmd, params.len()) {
                Ok((st, rx_len)) => {
                    if rx_len >= RM_CONTROL_HEADER_BYTES {
                        if let Ok((_hdr, out_p)) = RmControlHeader::decode(&ws.rx_payload[..rx_len]) {
                            copy_bytes_novec(params, out_p);
                        }
                    }
                    // On GSP-Client, CPU-RM owns the user VRAM heap while GSP-RM only reports
                    // its own internal heap free for index 0x16 (HEAP_FREE).
                    #[cfg(not(nv_rs_edu_guest))]
                    if cmd == 0x2080_1303 && st == NvStatus::OK && params.len() >= 12 {
                        if let Some(free_kib) =
                            unsafe { crate::rmapi_node::gsp_video_free_kib(session.gpu_id) }
                        {
                            let count = (rd_u32_le(params, 0) as usize).min((params.len() - 4) / 8);
                            let mut heap_kib = None;
                            for i in 0..count {
                                if rd_u32_le(params, 4 + i * 8) == 0x09 {
                                    heap_kib = Some(rd_u32_le(params, 8 + i * 8));
                                }
                            }
                            let capped = match heap_kib {
                                Some(h) => free_kib.min(h),
                                None => free_kib,
                            };
                            for i in 0..count {
                                if rd_u32_le(params, 4 + i * 8) == 0x16 {
                                    wr_u32_le(params, 8 + i * 8, capped);
                                }
                            }
                        }
                    }
                    st
                }
                Err(e) => e,
            }
        }
    }
}

/// Forwards an RM ioctl escape (`ALLOC` `0x2b`, `CONTROL` `0x2a`, `FREE` `0x29`,
/// `DUP_OBJECT` `0x34`, `MAP_MEMORY_DMA` `0x57`, `UNMAP_MEMORY_DMA` `0x58`) over
/// the live GSP-RM sysmem command queue for `gpu_id`.
#[inline(never)]
pub fn forward_escape(
    gpu_id: u32,
    escape: u32,
    admin: bool,
    top: &mut [u8],
    params: &mut [u8],
    nested: &mut [u8],
) -> Option<NvStatus> {
    let _ = admin;
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    let session = pool.by_gpu_mut(gpu_id)?;
    if !session.active || session.pci.is_null() || session.workspace.is_null() {
        return None;
    }
    let mut host = session.make_host();
    let ws = unsafe { &mut *session.workspace };
    match escape {
        // NV_ESC_RM_FREE (0x29, 0x10 bytes: hRoot, hObjectParent, hObjectOld, status)
        0x29 if top.len() >= 0x10 => {
            let client = rd_u32_le(top, 0);
            let parent = rd_u32_le(top, 4);
            let object = rd_u32_le(top, 8);
            if client != 0 && object == client {
                session.free_client_if_registered(client);
                return None;
            }
            if !session.has_client(client) {
                return None;
            }
            let payload = FreePayload {
                client,
                parent,
                object,
                status: 0,
            };
            let st = match payload.encode(&mut ws.tx_payload) {
                Ok(n) => sysmem_rpc_call(
                    &mut session.queue,
                    &mut session.shared,
                    &mut host,
                    &mut ws.scratch,
                    func::FREE,
                    &ws.tx_payload[..n],
                    &mut ws.rx_payload,
                    FREE_PAYLOAD_BYTES,
                    GSP_RPC_POLL_ITERS,
                )
                .map(|(s, _)| s)
                .unwrap_or_else(|e| e),
                Err(_) => NvStatus::INVALID_ARGUMENT,
            };
            if st == NvStatus::OK
                || st == NvStatus(0x28)
                || st == NvStatus(0x39)
            {
                session.remove_object(client, object);
            }
            wr_u32_le(top, 12, st.0);
            Some(st)
        }
        // NV_ESC_RM_CONTROL (0x2a, 0x20 bytes)
        0x2a if top.len() >= 0x20 => {
            let client = rd_u32_le(top, 0);
            let object = rd_u32_le(top, 4);
            let cmd = rd_u32_le(top, 8);
            let st = dispatch_gsp_rm_control(
                session,
                &mut host,
                ws,
                client,
                object,
                cmd,
                params,
                nested,
            );
            wr_u32_le(top, 28, st.0);
            Some(st)
        }
        // NV_ESC_RM_ALLOC (0x2b, 0x20 or 0x30 bytes)
        0x2b if top.len() >= 0x20 => {
            let mut client = rd_u32_le(top, 0);
            let parent = rd_u32_le(top, 4);
            let mut object = rd_u32_le(top, 8);
            let class = rd_u32_le(top, 12);
            let status_off = if top.len() >= 0x30 { 40 } else { 28 };
            let st = if class == 0x0000 || class == 0x0041 {
                if client == 0 {
                    client = if object != 0 {
                        object
                    } else {
                        next_client_handle()
                    };
                }
                if object == 0 {
                    object = client;
                }
                match session.ensure_client_registered(client, &mut host, ws) {
                    Ok(()) => {
                        wr_u32_le(top, 0, client);
                        wr_u32_le(top, 8, object);
                        NvStatus::OK
                    }
                    Err(e) => e,
                }
            } else if let Err(e) = session.ensure_client_registered(client, &mut host, ws) {
                e
            } else {
                let total = RM_ALLOC_HEADER_BYTES.saturating_add(params.len());
                if total <= ws.tx_payload.len() && total <= ws.rx_payload.len() {
                    zero_bytes_novec(&mut ws.tx_payload[..RM_ALLOC_HEADER_BYTES]);
                    wr_u32_le(&mut ws.tx_payload, 0x00, client);
                    wr_u32_le(&mut ws.tx_payload, 0x04, parent);
                    wr_u32_le(&mut ws.tx_payload, 0x08, object);
                    wr_u32_le(&mut ws.tx_payload, 0x0c, class);
                    wr_u32_le(&mut ws.tx_payload, 0x10, 0);
                    wr_u32_le(&mut ws.tx_payload, 0x14, params.len() as u32);
                    copy_bytes_novec(&mut ws.tx_payload[RM_ALLOC_HEADER_BYTES..total], params);
                    match sysmem_rpc_call(
                        &mut session.queue,
                        &mut session.shared,
                        &mut host,
                        &mut ws.scratch,
                        func::GSP_RM_ALLOC,
                        &ws.tx_payload[..total],
                        &mut ws.rx_payload,
                        total,
                        GSP_RPC_POLL_ITERS,
                    ) {
                        Ok((rpc_st, rx_len)) => {
                            let mut alloc_st = rpc_st;
                            if rx_len >= RM_ALLOC_HEADER_BYTES {
                                if let Ok((hdr, out_p)) =
                                    RmAllocHeader::decode(&ws.rx_payload[..rx_len])
                                {
                                    copy_bytes_novec(params, out_p);
                                    if alloc_st == NvStatus::OK {
                                        alloc_st = NvStatus(hdr.status);
                                    }
                                }
                            }
                            if alloc_st == NvStatus::OK {
                                session.record_object(client, object);
                            }
                            alloc_st
                        }
                        Err(e) => e,
                    }
                } else {
                    NvStatus::INVALID_ARGUMENT
                }
            };
            wr_u32_le(top, status_off, st.0);
            Some(st)
        }
        // NV_ESC_RM_DUP_OBJECT (0x34, 0x1c bytes)
        0x34 if top.len() >= 0x1c => {
            let client = rd_u32_le(top, 0);
            let dst_obj = rd_u32_le(top, 8);
            let client_src = rd_u32_le(top, 12);
            let st = if let Err(e) = session.ensure_client_registered(client, &mut host, ws) {
                e
            } else if let Err(e) = session.ensure_client_registered(client_src, &mut host, ws) {
                e
            } else {
                let payload = DupObjectPayload {
                    client,
                    parent: rd_u32_le(top, 4),
                    object: dst_obj,
                    client_src,
                    object_src: rd_u32_le(top, 16),
                    flags: rd_u32_le(top, 20),
                    status: 0,
                };
                match payload.encode(&mut ws.tx_payload) {
                    Ok(n) => sysmem_rpc_call(
                        &mut session.queue,
                        &mut session.shared,
                        &mut host,
                        &mut ws.scratch,
                        func::DUP_OBJECT,
                        &ws.tx_payload[..n],
                        &mut ws.rx_payload,
                        DUP_OBJECT_PAYLOAD_BYTES,
                        GSP_RPC_POLL_ITERS,
                    )
                    .map(|(s, _)| s)
                    .unwrap_or_else(|e| e),
                    Err(_) => NvStatus::INVALID_ARGUMENT,
                }
            };
            if st == NvStatus::OK {
                session.record_object(client, dst_obj);
            }
            wr_u32_le(top, 24, st.0);
            Some(st)
        }
        // NV_ESC_RM_MAP_MEMORY_DMA (0x57, 0x40 bytes)
        0x57 if top.len() >= 0x40 => {
            let client = rd_u32_le(top, 0x00);
            let st = if let Err(e) = session.ensure_client_registered(client, &mut host, ws) {
                e
            } else {
                let payload = MapMemoryDmaPayload {
                    client,
                    device: rd_u32_le(top, 0x04),
                    dma: rd_u32_le(top, 0x08),
                    memory: rd_u32_le(top, 0x0c),
                    offset: rd_u64_le(top, 0x10),
                    length: rd_u64_le(top, 0x18),
                    flags: rd_u32_le(top, 0x20),
                    dma_offset: rd_u64_le(top, 0x28),
                };
                match payload.encode(&mut ws.tx_payload) {
                    Ok(n) => match sysmem_rpc_call(
                        &mut session.queue,
                        &mut session.shared,
                        &mut host,
                        &mut ws.scratch,
                        func::MAP_MEMORY_DMA,
                        &ws.tx_payload[..n],
                        &mut ws.rx_payload,
                        MAP_MEMORY_DMA_PAYLOAD_BYTES,
                        GSP_RPC_POLL_ITERS,
                    ) {
                        Ok((s, rx_len)) => {
                            if s == NvStatus::OK && rx_len >= MAP_MEMORY_DMA_PAYLOAD_BYTES {
                                if let Ok(decoded) =
                                    MapMemoryDmaPayload::decode(&ws.rx_payload[..rx_len])
                                {
                                    wr_u64_le(top, 0x28, decoded.dma_offset);
                                }
                            }
                            s
                        }
                        Err(e) => e,
                    },
                    Err(_) => NvStatus::INVALID_ARGUMENT,
                }
            };
            wr_u32_le(top, 0x38, st.0);
            Some(st)
        }
        // NV_ESC_RM_UNMAP_MEMORY_DMA (0x58, 0x30 bytes)
        0x58 if top.len() >= 0x30 => {
            let client = rd_u32_le(top, 0x00);
            let st = if let Err(e) = session.ensure_client_registered(client, &mut host, ws) {
                e
            } else {
                zero_bytes_novec(&mut ws.tx_payload[..0x28]);
                copy_bytes_novec(&mut ws.tx_payload[..0x28], &top[..0x28]);
                sysmem_rpc_call(
                    &mut session.queue,
                    &mut session.shared,
                    &mut host,
                    &mut ws.scratch,
                    func::UNMAP_MEMORY_DMA,
                    &ws.tx_payload[..0x28],
                    &mut ws.rx_payload,
                    0x28,
                    GSP_RPC_POLL_ITERS,
                )
                .map(|(s, _)| s)
                .unwrap_or_else(|e| e)
            };
            wr_u32_le(top, 0x28, st.0);
            Some(st)
        }
        _ => None,
    }
}

fn status_errno(status: NvStatus) -> i32 {
    match status {
        NvStatus::OK => 0,
        NvStatus::NOT_SUPPORTED => -95,
        NvStatus::INVALID_ARGUMENT => -22,
        NvStatus(0x65) => -110, // ETIMEDOUT
        _ => -5,
    }
}

/// Returns `true` when `boot_id` identifies a Turing–Blackwell GSP-RM architecture.
pub const fn is_gsp_rm_arch(boot_id: &BootId) -> bool {
    match boot_id.arch_family() {
        Some(family) => family.uses_gsp_rm(),
        None => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BooterPackRole {
    Load,
    Unload,
    Scrubber,
}

/// Prepares a SEC2 HS Falcon ucode (`BooterLoad`, `BooterUnload`, or AD10x `SecurescrubUcode`)
/// from an `NVRSGB01` boot pack, patching the fuse-selected RSA-3K signature and copying to DMA,
/// writing outputs in-place to avoid large stack return moves (`memcpy`).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn prepare_booter_dma_into(
    dma: &mut LinuxDma,
    pack: &GspBootPack<'_>,
    debug_mode: bool,
    fuse_ver: u32,
    role: BooterPackRole,
    wpr_meta_dma: u64,
    out_buf: &mut Option<DmaBuffer>,
    out_params: &mut Option<HsFalconExecParams>,
) -> Result<(), i32> {
    let (k_hdr, k_img, k_sig, k_loc, k_meta, k_num) = match (role, debug_mode) {
        (BooterPackRole::Load, false) => (
            pack_kind::LOAD_HDR_PROD,
            pack_kind::LOAD_IMG_PROD,
            pack_kind::LOAD_SIG_PROD,
            pack_kind::LOAD_PATCH_LOC,
            pack_kind::LOAD_PATCH_META,
            pack_kind::LOAD_NUM_SIGS,
        ),
        (BooterPackRole::Load, true) => (
            pack_kind::LOAD_HDR_DBG,
            pack_kind::LOAD_IMG_DBG,
            pack_kind::LOAD_SIG_DBG,
            pack_kind::LOAD_PATCH_LOC,
            pack_kind::LOAD_PATCH_META,
            pack_kind::LOAD_NUM_SIGS,
        ),
        (BooterPackRole::Unload, false) => (
            pack_kind::UNLOAD_HDR_PROD,
            pack_kind::UNLOAD_IMG_PROD,
            pack_kind::UNLOAD_SIG_PROD,
            pack_kind::UNLOAD_PATCH_LOC,
            pack_kind::UNLOAD_PATCH_META,
            pack_kind::UNLOAD_NUM_SIGS,
        ),
        (BooterPackRole::Unload, true) => (
            pack_kind::UNLOAD_HDR_DBG,
            pack_kind::UNLOAD_IMG_DBG,
            pack_kind::UNLOAD_SIG_DBG,
            pack_kind::UNLOAD_PATCH_LOC,
            pack_kind::UNLOAD_PATCH_META,
            pack_kind::UNLOAD_NUM_SIGS,
        ),
        (BooterPackRole::Scrubber, false) => (
            pack_kind::SCRUBBER_HDR_PROD,
            pack_kind::SCRUBBER_IMG_PROD,
            pack_kind::SCRUBBER_SIG_PROD,
            pack_kind::SCRUBBER_PATCH_LOC,
            pack_kind::SCRUBBER_PATCH_META,
            pack_kind::SCRUBBER_NUM_SIGS,
        ),
        (BooterPackRole::Scrubber, true) => (
            pack_kind::SCRUBBER_HDR_DBG,
            pack_kind::SCRUBBER_IMG_DBG,
            pack_kind::SCRUBBER_SIG_DBG,
            pack_kind::SCRUBBER_PATCH_LOC,
            pack_kind::SCRUBBER_PATCH_META,
            pack_kind::SCRUBBER_NUM_SIGS,
        ),
    };
    let hdr_b = pack.section(k_hdr).ok_or(-22)?;
    let img_b = pack.section(k_img).ok_or(-22)?;
    let sig_b = pack.section(k_sig).ok_or(-22)?;
    let loc_b = pack.section(k_loc).ok_or(-22)?;
    let meta_b = pack.section(k_meta).ok_or(-22)?;
    let num_b = pack.section(k_num).ok_or(-22)?;
    if loc_b.len() < 4 || num_b.len() < 4 {
        return Err(-22);
    }
    let hdr = BooterHeader::parse(hdr_b).map_err(status_errno)?;
    let meta = BooterPatchMeta::parse(meta_b).map_err(status_errno)?;
    let patch_loc = rd_u32_le(loc_b, 0);
    let num_sigs = rd_u32_le(num_b, 0);
    if num_sigs == 0 || sig_b.is_empty() || (sig_b.len() % (num_sigs as usize)) != 0 {
        return Err(-22);
    }
    let sig_len = (sig_b.len() / (num_sigs as usize)) as u32;
    let (mb0_in, mb1_in) = match role {
        BooterPackRole::Load => (wpr_meta_dma as u32, (wpr_meta_dma >> 32) as u32),
        // Exact `kgspExecuteBooterUnloadIfNeeded_TU102` (`212075..212157`):
        // normal unload passes `mailbox0 = 0xff, mailbox1 = 0xff`.
        BooterPackRole::Unload => (0xff, 0xff),
        // Exact `kgspExecuteScrubberIfNeeded_AD102` (`20e94d..20e967`): `mailbox0 = 0, mailbox1 = 0`.
        BooterPackRole::Scrubber => (0, 0),
    };
    // Validate 256-byte-rounded IMEM/DMEM DMA windows and signature DMEM bounds BEFORE allocating DMA.
    let mut exec_params = HsFalconExecParams::from_booter(
        0,
        img_b.len(),
        &hdr,
        &meta,
        patch_loc,
        sig_len,
        mb0_in,
        mb1_in,
    )
    .map_err(status_errno)?;

    let mut tmp = HeapBuf::allocate(img_b.len())?;
    copy_bytes_novec(tmp.as_mut_slice(), img_b);
    patch_booter_signature(tmp.as_mut_slice(), sig_b, num_sigs, patch_loc, fuse_ver)
        .map_err(status_errno)?;

    let buf = DmaBuffer::allocate(dma, img_b.len() as u64)?;
    if let Err(e) = buf.write_all(dma, tmp.as_mut_slice()) {
        buf.release(dma);
        return Err(e);
    }
    exec_params.image_dma = buf.mapping.address;
    *out_buf = Some(buf);
    *out_params = Some(exec_params);
    Ok(())
}

/// Runs AD10x SEC2 `SecurescrubUcode` when `NV_PGC6_BSI_SECURE_SCRATCH_15` (`0x1180fc`)
/// is `<= 0x5fff_ffff`, matching 580.178.04 `kgspExecuteScrubberIfNeeded_AD102` (`0x20e8a0`).
#[inline(never)]
fn execute_scrubber_if_needed_ad102(
    pci: *mut c_void,
    dma: &mut LinuxDma,
    regs: &mut LockedGpuRegisters,
    pack: &GspBootPack<'_>,
    debug_mode: bool,
) -> Result<(), i32> {
    let Some(meta_b) = pack.section(pack_kind::SCRUBBER_PATCH_META) else {
        return Ok(());
    };
    let pre_s15 = regs
        .read32(NV_PGC6_BSI_SECURE_SCRATCH_15)
        .map_err(status_errno)?;
    if pre_s15 > NV_PGC6_BSI_SECURE_SCRATCH_15_SCRUBBER_DONE_MIN {
        unsafe { nv_rs_gsp_log(pci, 48, pre_s15, 0) };
        return Ok(());
    }
    let meta = BooterPatchMeta::parse(meta_b).map_err(status_errno)?;
    let fuse_ver =
        read_sec2_ucode_fuse_version_ga100(regs, meta.ucode_id).map_err(status_errno)?;
    unsafe { nv_rs_gsp_log(pci, 48, pre_s15, fuse_ver) };

    let mut scrub_buf: Option<DmaBuffer> = None;
    let mut scrub_params: Option<HsFalconExecParams> = None;
    prepare_booter_dma_into(
        dma,
        pack,
        debug_mode,
        fuse_ver,
        BooterPackRole::Scrubber,
        0,
        &mut scrub_buf,
        &mut scrub_params,
    )?;
    let Some(params) = scrub_params else {
        if let Some(b) = scrub_buf.take() {
            b.release(dma);
        }
        return Err(-22);
    };
    let exec_res = execute_hs_falcon_ga102(regs, FalconRegs::GA102_SEC2, &params, |us| unsafe {
        nv_rs_os_busy_us(us);
    });
    match exec_res {
        Ok(out) => {
            if let Some(b) = scrub_buf.take() {
                b.release(dma);
            }
            let post_s15 = regs
                .read32(NV_PGC6_BSI_SECURE_SCRATCH_15)
                .map_err(status_errno)?;
            unsafe { nv_rs_gsp_log(pci, 49, post_s15, out.mailbox0) };
            if post_s15 <= NV_PGC6_BSI_SECURE_SCRATCH_15_SCRUBBER_DONE_MIN {
                return Err(-5);
            }
            Ok(())
        }
        Err(st) => {
            unsafe { nv_rs_gsp_log(pci, 49, 0x8000_0000 | st.0, 0) };
            if reset_falcon_ga102(regs, FalconRegs::GA102_SEC2, 200_000, |us| unsafe {
                nv_rs_os_busy_us(us);
            })
            .is_ok()
            {
                if let Some(b) = scrub_buf.take() {
                    b.release(dma);
                }
            }
            Err(status_errno(st))
        }
    }
}

/// Runs VBIOS FWSEC-FRTS on GA102 GSP Falcon when WPR2 is not yet active (`0x1fa828 >> 4 == 0`).
#[inline(never)]
fn ensure_wpr2_frts_ga102(
    pci: *mut c_void,
    dma: &mut LinuxDma,
    regs: &mut LockedGpuRegisters,
    frts_offset: u64,
    frts_size: u64,
) -> Result<(), i32> {
    let wpr2_hi = regs
        .read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI)
        .map_err(status_errno)?;
    if (wpr2_hi >> 4) != 0 {
        unsafe { nv_rs_gsp_log(pci, 50, wpr2_hi, 0) };
        return Ok(());
    }
    let mut vbios_buf = HeapBuf::allocate(VBIOS_MAX_BYTES)?;
    let mut vbios_len = 0usize;
    let rc = unsafe {
        nv_rs_gsp_read_vbios(
            pci,
            vbios_buf.as_mut_slice().as_mut_ptr(),
            VBIOS_MAX_BYTES,
            &mut vbios_len,
        )
    };
    if rc != 0 || vbios_len < 512 {
        unsafe { nv_rs_gsp_log(pci, 51, rc as u32, vbios_len as u32) };
        return Err(if rc != 0 { rc } else { -5 });
    }
    let vbios = &vbios_buf.as_mut_slice()[..vbios_len];
    unsafe { nv_rs_gsp_log(pci, 51, vbios_len as u32, rd_u32_le(vbios, 0)) };
    let desc = match parse_fwsec_from_vbios(vbios) {
        Ok(d) => {
            unsafe { nv_rs_gsp_log(pci, 53, d.image_offset as u32, d.image_size as u32) };
            d
        }
        Err(st) => {
            unsafe { nv_rs_gsp_log(pci, 53, 0x8000_0000 | st.0, vbios_len as u32) };
            return Err(status_errno(st));
        }
    };
    let fuse_ver =
        read_gsp_ucode_fuse_version_ga100(regs, u32::from(desc.ucode_id)).map_err(status_errno)?;

    let mut fwsec_tmp = HeapBuf::allocate(desc.image_size)?;
    copy_bytes_novec(
        fwsec_tmp.as_mut_slice(),
        &vbios[desc.image_offset..desc.image_offset + desc.image_size],
    );
    if let Err(st) = patch_fwsec_frts_image(
        fwsec_tmp.as_mut_slice(),
        vbios,
        &desc,
        fuse_ver,
        frts_offset,
        frts_size,
    ) {
        unsafe { nv_rs_gsp_log(pci, 54, 0x8000_0000 | st.0, (fuse_ver << 16) | u32::from(desc.sig_versions)) };
        return Err(status_errno(st));
    }
    unsafe { nv_rs_gsp_log(pci, 54, fuse_ver, u32::from(desc.sig_versions)) };

    let fwsec_dma = DmaBuffer::allocate(dma, desc.image_size as u64)?;
    if let Err(e) = fwsec_dma.write_all(dma, fwsec_tmp.as_mut_slice()) {
        fwsec_dma.release(dma);
        return Err(e);
    }
    let exec = HsFalconExecParams {
        image_dma: fwsec_dma.mapping.address,
        imem_off: 0,
        imem_size: desc.imem_load_size,
        imem_pa: desc.imem_phys_base,
        imem_va: desc.imem_virt_base,
        dmem_off: desc.imem_load_size,
        dmem_size: desc.dmem_load_size,
        dmem_pa: desc.dmem_phys_base,
        dmem_va: u32::MAX,
        pkc_data_offset: desc.pkc_data_offset,
        engine_id_mask: u32::from(desc.engine_id_mask),
        ucode_id: desc.ucode_id,
        mailbox0_in: 0,
        mailbox1_in: 0,
        max_poll_iters: 200_000,
    };
    let out = execute_hs_falcon_ga102(regs, FalconRegs::GA102_GSP, &exec, |us| unsafe {
        nv_rs_os_busy_us(us);
    });
    let out = match out {
        Ok(o) => {
            fwsec_dma.release(dma);
            o
        }
        Err(st) => {
            let dmatrf = regs
                .read32(FalconRegs::GA102_GSP.reg_base + flcn_off::DMATRFCMD)
                .unwrap_or(0);
            let cpuctl = regs
                .read32(FalconRegs::GA102_GSP.reg_base + flcn_off::CPUCTL)
                .unwrap_or(0);
            let hwcfg2 = regs
                .read32(FalconRegs::GA102_GSP.reg_base + flcn_off::HWCFG2)
                .unwrap_or(0);
            let mb0 = regs
                .read32(FalconRegs::GA102_GSP.reg_base + flcn_off::MAILBOX0)
                .unwrap_or(0);
            unsafe {
                nv_rs_gsp_log(pci, 52, 0x8000_0000 | st.0, (cpuctl << 16) | (dmatrf & 0xffff));
                nv_rs_gsp_log(pci, 56, hwcfg2, mb0);
            }
            // Only release `fwsec_dma` if resetting the GSP Falcon confirms it stopped.
            if reset_falcon_ga102(regs, FalconRegs::GA102_GSP, 200_000, |us| unsafe {
                nv_rs_os_busy_us(us);
            })
            .is_ok()
            {
                fwsec_dma.release(dma);
            }
            return Err(status_errno(st));
        }
    };
    let scratch_e = regs.read32(0x0000_1438).unwrap_or(0);
    unsafe { nv_rs_gsp_log(pci, 52, out.mailbox0, scratch_e) };
    if (scratch_e >> 16) != 0 {
        return Err(-5);
    }
    if let Err(st) = verify_frts_wpr2(regs, frts_offset, true) {
        let wlo = regs.read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO).unwrap_or(0);
        let whi = regs.read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI).unwrap_or(0);
        unsafe { nv_rs_gsp_log(pci, 55, wlo, whi) };
        return Err(status_errno(st));
    }
    let wlo = regs.read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO).unwrap_or(0);
    let whi = regs.read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI).unwrap_or(0);
    unsafe { nv_rs_gsp_log(pci, 55, wlo, whi) };
    Ok(())
}

/// Runs VBIOS `FWSEC-SB` (`init_cmd = 0x19`) on GA102 GSP Falcon before `BooterUnload`,
/// matching `kgspTeardown_TU102` (`2145c0..21465e`) + `kgspExecuteFwsec_TU102` (`213439..213691`).
#[inline(never)]
fn run_fwsec_sb_ga102(
    pci: *mut c_void,
    dma: &mut LinuxDma,
    regs: &mut impl RegisterIo,
) -> Result<(), i32> {
    let mut vbios_buf = HeapBuf::allocate(VBIOS_MAX_BYTES)?;
    let mut vbios_len = 0usize;
    let rc = unsafe {
        nv_rs_gsp_read_vbios(
            pci,
            vbios_buf.as_mut_slice().as_mut_ptr(),
            VBIOS_MAX_BYTES,
            &mut vbios_len,
        )
    };
    if rc != 0 || vbios_len < 512 {
        return Err(if rc != 0 { rc } else { -5 });
    }
    let vbios = &vbios_buf.as_mut_slice()[..vbios_len];
    let desc = parse_fwsec_from_vbios(vbios).map_err(status_errno)?;
    let fuse_ver =
        read_gsp_ucode_fuse_version_ga100(regs, u32::from(desc.ucode_id)).map_err(status_errno)?;

    let mut fwsec_tmp = HeapBuf::allocate(desc.image_size)?;
    copy_bytes_novec(
        fwsec_tmp.as_mut_slice(),
        &vbios[desc.image_offset..desc.image_offset + desc.image_size],
    );
    patch_fwsec_sb_image(fwsec_tmp.as_mut_slice(), vbios, &desc, fuse_ver)
        .map_err(status_errno)?;

    let fwsec_dma = DmaBuffer::allocate(dma, desc.image_size as u64)?;
    if let Err(e) = fwsec_dma.write_all(dma, fwsec_tmp.as_mut_slice()) {
        fwsec_dma.release(dma);
        return Err(e);
    }
    let exec = HsFalconExecParams {
        image_dma: fwsec_dma.mapping.address,
        imem_off: 0,
        imem_size: desc.imem_load_size,
        imem_pa: desc.imem_phys_base,
        imem_va: desc.imem_virt_base,
        dmem_off: desc.imem_load_size,
        dmem_size: desc.dmem_load_size,
        dmem_pa: desc.dmem_phys_base,
        dmem_va: u32::MAX,
        pkc_data_offset: desc.pkc_data_offset,
        engine_id_mask: u32::from(desc.engine_id_mask),
        ucode_id: desc.ucode_id,
        mailbox0_in: 0,
        mailbox1_in: 0,
        max_poll_iters: 200_000,
    };
    let out = execute_hs_falcon_ga102(regs, FalconRegs::GA102_GSP, &exec, |us| unsafe {
        nv_rs_os_busy_us(us);
    });
    let out = match out {
        Ok(o) => {
            fwsec_dma.release(dma);
            o
        }
        Err(st) => {
            if reset_falcon_ga102(regs, FalconRegs::GA102_GSP, 200_000, |us| unsafe {
                nv_rs_os_busy_us(us);
            })
            .is_ok()
            {
                fwsec_dma.release(dma);
            }
            return Err(status_errno(st));
        }
    };
    let s128 = regs.read32(0x0011_8128).unwrap_or(0);
    let s234 = regs.read32(0x0011_8234).unwrap_or(0);
    let s1454 = regs.read32(0x0000_1454).unwrap_or(0);
    unsafe {
        nv_rs_gsp_log(pci, 56, out.mailbox0, (s1454 << 16) | (s234 & 0xff) | ((s128 & 1) << 8));
    }
    Ok(())
}

/// Polls `statq` for GSP `GSP_INIT_DONE` (`0x1001`) while executing intervening
/// `GSP_RUN_CPU_SEQUENCER` (`0x1002`) events.
#[inline(never)]
fn wait_gsp_init_done_live(
    pci: *mut c_void,
    queue: &mut SysmemGspQueue,
    shared: &mut SharedQueueOwned,
    host: &mut BootBar0Host<'_>,
    scratch: &mut [u8],
) -> Result<u32, i32> {
    let q_handle = shared.handle;
    // 1. Wait for GSP to initialize `statq` header (`GspStatusQueueInit` / `msgqRxLink`).
    let mut linked = false;
    for _ in 0..GSP_BOOT_POLL_ITERS {
        shared.sync_read();
        match queue.try_link_statq(shared.as_mut_slice()) {
            Ok(true) => {
                linked = true;
                break;
            }
            Ok(false) => unsafe { nv_rs_os_busy_us(10) },
            Err(e) => return Err(status_errno(e)),
        }
    }
    if !linked {
        let mb0 = host.read32(FalconRegs::GA102_GSP.reg_base + 0x040).unwrap_or(0);
        let mb1 = host.read32(FalconRegs::GA102_GSP.reg_base + 0x044).unwrap_or(0);
        let rctl = host
            .read32(FalconRegs::GA102_GSP.reg_base2 + flcn_off::RISCV_CPUCTL)
            .unwrap_or(0);
        let br_ret = host.read32(0x0011_165c).unwrap_or(0);
        shared.sync_read();
        let sh = shared.as_mut_slice();
        let stat_sz = rd_u32_le(sh, GSP_STATQ_OFFSET + 0x04);
        let cmd_rptr = rd_u32_le(sh, GSP_STATQ_OFFSET + 0x20);
        let stat_wptr = rd_u32_le(sh, GSP_STATQ_OFFSET + 0x10);
        let cmd_wptr = rd_u32_le(sh, GSP_CMDQ_OFFSET + 0x10);
        unsafe {
            nv_rs_gsp_log(pci, 70, mb0, mb1);
            nv_rs_gsp_log(pci, 75, rctl, br_ret);
            nv_rs_gsp_log(pci, 77, stat_sz, cmd_rptr);
            nv_rs_gsp_log(pci, 78, stat_wptr, cmd_wptr);
        }
        return Err(-110);
    }
    unsafe { nv_rs_gsp_log(pci, 71, queue.statq_count, 0) };

    // 2. Drain `statq` until `GSP_INIT_DONE` (`0x1001`).
    let mut seq_cmds = 0u32;
    for _ in 0..GSP_BOOT_POLL_ITERS {
        let recv = queue
            .recv_one_580(
                shared.as_mut_slice(),
                scratch,
                || unsafe { nv_rs_gsp_queue_sync_read(q_handle) },
                || unsafe { nv_rs_gsp_queue_sync_write(q_handle) },
            )
            .map_err(status_errno)?;
        match recv {
            Some((_seq, rpc, plen)) => {
                if rpc.function == event::GSP_RUN_CPU_SEQUENCER {
                    let ran = match execute_rpc_sequencer(
                        host,
                        &scratch[MSG_580_PAYLOAD_OFFSET..MSG_580_PAYLOAD_OFFSET + plen],
                    ) {
                        Ok(n) => n,
                        Err(st) => {
                            let s14 = host.read32(0x0011_80f8).unwrap_or(0);
                            let sec2_mb0 = host
                                .read32(FalconRegs::GA102_SEC2.reg_base + flcn_off::MAILBOX0)
                                .unwrap_or(0);
                            unsafe {
                                nv_rs_gsp_log(pci, 74, (plen as u32) << 16 | (st.0 & 0xffff), seq_cmds);
                                nv_rs_gsp_log(pci, 75, sec2_mb0, s14);
                            }
                            return Err(status_errno(st));
                        }
                    };
                    seq_cmds = seq_cmds.saturating_add(ran);
                    unsafe { nv_rs_gsp_log(pci, 72, ran, seq_cmds) };
                } else if rpc.function == event::GSP_INIT_DONE {
                    unsafe { nv_rs_gsp_log(pci, 73, rpc.rpc_result, seq_cmds) };
                    if rpc.rpc_result != 0 {
                        return Err(status_errno(NvStatus(rpc.rpc_result)));
                    }
                    return Ok(seq_cmds);
                }
            }
            None => unsafe { nv_rs_os_busy_us(10) },
        }
    }
    let mb0 = host.read32(FalconRegs::GA102_GSP.reg_base + 0x040).unwrap_or(0);
    let mb1 = host.read32(FalconRegs::GA102_GSP.reg_base + 0x044).unwrap_or(0);
    unsafe {
        nv_rs_gsp_log(pci, 74, seq_cmds, mb0);
        nv_rs_gsp_log(pci, 76, mb1, 0);
    }
    Err(-110)
}

/// Allocates the persistent DMA buffers owned by `LiveGspSession` in-place.
#[inline(never)]
fn allocate_session_dma_buffers(
    session: &mut LiveGspSession,
    dma: &mut LinuxDma,
) -> Result<(), i32> {
    session.wpr_dma = Some(DmaBuffer::allocate(dma, GSP_WPR_META_DMA_BYTES)?);
    session.rmargs_dma = Some(DmaBuffer::allocate(dma, MSG_PAGE_BYTES as u64)?);
    session.libos_args_dma = Some(DmaBuffer::allocate(dma, MSG_PAGE_BYTES as u64)?);
    session.loginit_dma = Some(DmaBuffer::allocate(dma, LIBOS3_LOGINIT_BYTES as u64)?);
    session.logintr_dma = Some(DmaBuffer::allocate(dma, LIBOS_LOG_BUFFER_BYTES as u64)?);
    session.logrm_dma = Some(DmaBuffer::allocate(dma, LIBOS_LOG_BUFFER_BYTES as u64)?);
    session.logmnoc_dma = Some(DmaBuffer::allocate(dma, LIBOS_LOG_BUFFER_BYTES as u64)?);
    session.logdbg_dma = Some(DmaBuffer::allocate(dma, LIBOS_LOG_BUFFER_BYTES as u64)?);
    session.logroot_dma = Some(DmaBuffer::allocate(dma, LIBOS_LOG_BUFFER_BYTES as u64)?);
    session.logkrnl_dma = Some(DmaBuffer::allocate(dma, LIBOS_LOG_BUFFER_BYTES as u64)?);
    session.notify_op_dma = Some(DmaBuffer::allocate(dma, MSG_PAGE_BYTES as u64)?);
    session.sysmem_flush_dma = Some(DmaBuffer::allocate(dma, MSG_PAGE_BYTES as u64)?);
    Ok(())
}

/// Optional Ada Lovelace SM Speed-Select Tensor unlock before GSP starts.
#[inline(never)]
fn maybe_unlock_ada_tensor(guard: &mut LockedGpuRegisters, gpu_id: u32) {
    if !unsafe { nv_rs_unlock_ada_tensor() } {
        return;
    }
    use nv_rs_core::gpu::ada_tensor_unlock::{try_unlock_ada_tensor, AdaUnlockStatus};
    match try_unlock_ada_tensor(guard) {
        AdaUnlockStatus::Unlocked {
            ss0_after,
            ss1_after,
            ..
        } => unsafe {
            nv_rs_ada_tensor_unlock_log(gpu_id, 1, 0, ss0_after, ss1_after);
        },
        AdaUnlockStatus::AlreadyUnlocked => unsafe {
            nv_rs_ada_tensor_unlock_log(gpu_id, 2, 0, 0, 0);
        },
        AdaUnlockStatus::PlmLocked { plm } => unsafe {
            nv_rs_ada_tensor_unlock_log(gpu_id, 3, plm, 0, 0);
        },
        AdaUnlockStatus::UnsupportedArch { arch } => unsafe {
            nv_rs_ada_tensor_unlock_log(gpu_id, 4, arch, 0, 0);
        },
        AdaUnlockStatus::BusError => unsafe {
            nv_rs_ada_tensor_unlock_log(gpu_id, 5, 0, 0, 0);
        },
    }
}

/// Populates `GspFwWprMeta`, `RMARGS`, `LIBOS_ARGS`, and pre-queues `GSP_SET_SYSTEM_INFO` +
/// `SET_REGISTRY` into `cmdq` before launching SEC2 BooterLoad.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn stage_wpr_and_init_rpcs(
    pci: *mut c_void,
    guard: &mut LockedGpuRegisters,
    dma: &mut LinuxDma,
    session: &mut LiveGspSession,
    state: &mut GspWorkspace,
    radix3_lvl0_dma: u64,
    fwimage_len: u64,
    boot_dma_addr: u64,
    boot_img_len: u64,
    boot_desc: &RiscvBootDesc,
    sig_dma_addr: u64,
    sig_len: u64,
) -> Result<(), i32> {
    // Exact 580.178.04 `kmemsysProgramSysmemFlushBuffer_GA100` (`0x26ea30`):
    // program a live 4 KiB DMA-mapped sysmem flush page into `NV_PFB_NISO_FLUSH_SYSMEM_ADDR`
    // (`0x100c40` high bits `[6:0]`, `0x100c10` low bits `[31:0]`, shifted right by 8) BEFORE
    // launching GSP so `SYS_MEMBAR` / `NV_UFLUSH_FB_FLUSH` never faults on a stale IOVA under
    // strict AMD-Vi / Intel VT-d IOMMU.
    if let Some(flush_dma) = session.sysmem_flush_dma.as_ref() {
        let shifted = flush_dma.mapping.address >> 8;
        let hi = ((shifted >> 32) & 0x7f) as u32;
        let lo = shifted as u32;
        if let Ok(cur_hi) = guard.read(0x0010_0c40) {
            let _ = guard.write(0x0010_0c40, (cur_hi & 0xff00_0000) | hi);
        }
        let _ = guard.read(0x0010_0c10);
        let _ = guard.write(0x0010_0c10, lo);
    }

    // Exact 580.178.04 `kmemsysReadUsableFbSize_GA102` (`NV_USABLE_FB_SIZE_IN_MB` `0x1183a4`
    // for GA10x/AD10x/GH100/GB10x/GB20x, `val << 20`), falling back to `kmemsysReadUsableFbSize_GP102`
    // (`NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE` `0x100ce0`) on Turing/GA100 or when `0x1183a4 == 0`.
    let usable_mb_reg = guard.read(0x0011_83a4).unwrap_or(0);
    let fb_size = if usable_mb_reg >= 64 && usable_mb_reg != 0xffff_ffff {
        u64::from(usable_mb_reg) << 20
    } else {
        let local_mem_range = guard.read(REG_PFB_CSTATUS)?;
        decode_usable_fb_size_gp102(local_mem_range)
    };
    if fb_size < (64u64 << 20) {
        return Err(-5);
    }
    let fb_mb = (fb_size >> 20) as u32;
    let vga_reg = guard.read(REG_PDISP_VGA_WORKSPACE_BASE).unwrap_or(0);
    let vga_workspace_offset = if (vga_reg & (1 << 3)) != 0 {
        Some(u64::from(vga_reg & !0xff) << 8)
    } else {
        None
    };
    // Exact 580.178.04 GA102 `kgspGetFwHeapSize_IMPL`:
    // `kgspGetMinWprHeapSizeMB_647ce6` = 88 MiB, `kgspGetMaxWprHeapSizeMB_ad4e6a` = 256 MiB,
    // `kgspGetFwHeapParamOsCarveoutSize_4b5307` = 0x0160_0000 (22 MiB) -> 120 MiB on 12 GiB RTX 3080 Ti.
    let gsp_fw_heap_size =
        calculate_wpr_heap_size(fb_size, 0, 88, 256, u32::MAX, 0x0160_0000, 0);
    // Exact 580.178.04 GA102 `kgspPopulateWprMeta_TU102` + `gsp_ga10x.bin` `Libos-Root`:
    // On GA10x (`arch=0x17`) and AD10x (`arch=0x19`), `Libos-Root` (`0x1f3a..0x1f90`) leaves
    // vtable slot `s0+0x4c8` (`0x244c8`) NULL (`kcrashcatEngineGetQueueMemDesc_IMPL == NULL`).
    // Leaving `sysmemAddrOfCrashReportQueue = 0` and `sizeOfCrashReportQueue = 0` matches stock
    // 580.178.04 and ensures `Libos-Root` (`0x26c0..0x26cc`) skips the NULL `jalr` at `0x26e0`.
    let wpr_inp = Tu102WprInputs {
        fb_size,
        vga_workspace_offset,
        fb_cap_offset: None,
        top_reserved_size: 0,
        frts_size: 0x10_0000,
        sysmem_addr_of_radix3_elf: radix3_lvl0_dma,
        size_of_radix3_elf: fwimage_len,
        sysmem_addr_of_bootloader: boot_dma_addr,
        size_of_bootloader: boot_img_len,
        bootloader_code_offset: u64::from(boot_desc.code_offset),
        bootloader_data_offset: u64::from(boot_desc.data_offset),
        bootloader_manifest_offset: u64::from(boot_desc.manifest_offset),
        sysmem_addr_of_signature: sig_dma_addr,
        size_of_signature: sig_len,
        non_wpr_heap_size: 0x10_0000,
        gsp_fw_heap_size,
        sysmem_addr_of_crash_report: 0,
        size_of_crash_report: 0,
        vgpu_host: false,
        boost_clocks: true,
    };
    state.wpr_meta = init_wpr_meta_tu102(&wpr_inp).ok_or(-22)?;
    state.wpr_meta.write_le_bytes(&mut state.wpr_bytes).ok_or(-22)?;
    session
        .wpr_dma
        .as_ref()
        .ok_or(-12)?
        .write_all(dma, &state.wpr_bytes)?;

    session
        .queue
        .init_cmdq(session.shared.as_mut_slice())
        .map_err(status_errno)?;
    write_gsp_rm_init_args(
        &mut state.page_tmp,
        session.shared.pt_dma,
        session.shared.pt_entries,
        GSP_CMDQ_OFFSET as u64,
        GSP_STATQ_OFFSET as u64,
    )
    .map_err(status_errno)?;
    session
        .rmargs_dma
        .as_ref()
        .ok_or(-12)?
        .write_all(dma, &state.page_tmp)?;

    // Populate page 0 of all 7 LIBOS3 log buffers matching `_setupLogBufferBaremetal`
    // (`0x21768b..0x2176bd`) + `kgspInitRm_IMPL` (`0x21a580..0x21a884`).
    let init_log = |buf: &Option<DmaBuffer>, bytes: usize, dma: &mut LinuxDma, tmp: &mut [u8]| -> Result<u64, i32> {
        let b = buf.as_ref().ok_or(-12)?;
        let addr = b.mapping.address;
        init_libos_log_page_table(tmp, addr, bytes).map_err(status_errno)?;
        b.write_all(dma, tmp)?;
        Ok(addr)
    };
    let logintr_addr = init_log(&session.logintr_dma, LIBOS_LOG_BUFFER_BYTES, dma, &mut state.page_tmp)?;
    let logrm_addr = init_log(&session.logrm_dma, LIBOS_LOG_BUFFER_BYTES, dma, &mut state.page_tmp)?;
    let logmnoc_addr = init_log(&session.logmnoc_dma, LIBOS_LOG_BUFFER_BYTES, dma, &mut state.page_tmp)?;
    let logdbg_addr = init_log(&session.logdbg_dma, LIBOS_LOG_BUFFER_BYTES, dma, &mut state.page_tmp)?;
    let logroot_addr = init_log(&session.logroot_dma, LIBOS_LOG_BUFFER_BYTES, dma, &mut state.page_tmp)?;
    let loginit_addr = init_log(&session.loginit_dma, LIBOS3_LOGINIT_BYTES, dma, &mut state.page_tmp)?;
    let logkrnl_addr = init_log(&session.logkrnl_dma, LIBOS_LOG_BUFFER_BYTES, dma, &mut state.page_tmp)?;

    let rmargs_addr = session.rmargs_dma.as_ref().ok_or(-12)?.mapping.address;
    write_libos_init_args_v3(
        &mut state.page_tmp,
        logintr_addr,
        logrm_addr,
        logmnoc_addr,
        logdbg_addr,
        logroot_addr,
        loginit_addr,
        logkrnl_addr,
        rmargs_addr,
    )
    .map_err(status_errno)?;
    session
        .libos_args_dma
        .as_ref()
        .ok_or(-12)?
        .write_all(dma, &state.page_tmp)?;

    let notify_op_addr = session.notify_op_dma.as_ref().ok_or(-12)?.mapping.address;
    let p = state.pci_info;
    let sys_params = GspSystemInfoParams {
        gpu_phys_addr: p.bar0_phys,
        gpu_phys_fb_addr: p.bar1_phys,
        gpu_phys_inst_addr: p.bar2_phys,
        domain: p.domain,
        bus: p.bus,
        device: p.device,
        function: p.function,
        vendor_id: p.vendor_id,
        device_id: p.device_id,
        subvendor_id: p.subvendor_id,
        subdevice_id: p.subdevice_id,
        revision_id: p.revision_id,
        is_primary: p.is_primary != 0,
        max_user_va: p.max_user_va,
        host_page_size: p.host_page_size,
        notify_op_shared_surface_phys_addr: notify_op_addr,
    };
    let sys_len = sys_params
        .encode(&mut state.tx_payload)
        .map_err(status_errno)?;
    let q_handle = session.shared.handle;
    let _ = session
        .queue
        .send_one_580(
            session.shared.as_mut_slice(),
            &mut state.scratch,
            func::GSP_SET_SYSTEM_INFO,
            &state.tx_payload[..sys_len],
            0,
            || Ok(()),
            || unsafe { nv_rs_gsp_queue_sync_write(q_handle) },
        )
        .map_err(status_errno)?;

    let reg_cfg = GspUnlockRegistryConfig {
        enable_resizable_bar: true,
        enable_dyn_bar1_p2p: unsafe { nv_rs_dyn_bar1_p2p() },
        unpriv_profiling: unsafe { nv_rs_unpriv_profiling() },
        disable_ecc: unsafe { nv_rs_disable_ecc() },
    };
    let reg_len =
        nv_rs_core::gpu::gsp_rpc::pack_unlock_registry(reg_cfg, &mut state.tx_payload)
            .map_err(|_| -22)?;
    let _ = session
        .queue
        .send_one_580(
            session.shared.as_mut_slice(),
            &mut state.scratch,
            func::SET_REGISTRY,
            &state.tx_payload[..reg_len],
            0,
            || Ok(()),
            || unsafe { nv_rs_gsp_queue_sync_write(q_handle) },
        )
        .map_err(status_errno)?;
    session.shared.sync_write();

    unsafe {
        nv_rs_bringup_note(pci, NOTE_GSP_STAGE, 2);
        nv_rs_gsp_log(pci, 20, fb_mb, (state.wpr_meta.frts_offset >> 20) as u32);
    }
    Ok(())
}

/// Runs FWSEC-FRTS (if WPR2 is down), launches SEC2 BooterLoad, waits for `GSP_INIT_DONE`,
/// and executes post-init `GET_GSP_STATIC_INFO` (`0x41`, matching 580.178.04 `kgspInitRm_IMPL`).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn stage_execute_and_wait_gsp(
    pci: *mut c_void,
    guard: &mut LockedGpuRegisters,
    dma: &mut LinuxDma,
    session: &mut LiveGspSession,
    state: &mut GspWorkspace,
    boot_app_version: u32,
) -> Result<u32, i32> {
    // If a full GSP WPR2 (wider than FRTS-only) was left up by a prior interrupted run,
    // tear it down first via exact `kgspTeardown_TU102` (`kflcnResetHw(GSP)` + `FWSEC-SB` + `BooterUnload`).
    let pre_wlo = guard
        .read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO)
        .unwrap_or(0)
        >> 4;
    let pre_whi = guard
        .read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI)
        .unwrap_or(0)
        >> 4;
    let frts_lo_4k = (state.wpr_meta.frts_offset >> 12) as u32;
    if pre_whi != 0 && pre_wlo < frts_lo_4k {
        if let Some(ul_params) = session.booter_unload_params {
            let _ = reset_falcon_ga102(guard, FalconRegs::GA102_GSP, 200_000, |us| unsafe {
                nv_rs_os_busy_us(us);
            });
            let _ = run_fwsec_sb_ga102(pci, dma, guard);
            let ul_res = execute_hs_falcon_ga102(
                guard,
                FalconRegs::GA102_SEC2,
                &ul_params,
                |us| unsafe { nv_rs_os_busy_us(us) },
            );
            let (umb0, umb1) = match ul_res {
                Ok(o) => (o.mailbox0, o.mailbox1),
                Err(st) => (0x8000_0000 | st.0, 0),
            };
            unsafe { nv_rs_gsp_log(pci, 57, umb0, umb1) };
        }
    }

    ensure_wpr2_frts_ga102(
        pci,
        dma,
        guard,
        state.wpr_meta.frts_offset,
        state.wpr_meta.frts_size,
    )?;

    // Exact `kgspBootstrap_TU102` (`214414..214269`):
    // 1. Reset GSP into RISC-V BootROM mode (`kflcnResetIntoRiscv_GA102`, `BCR_CTRL = 0x111`).
    reset_into_riscv_ga102(guard, FalconRegs::GA102_GSP, 200_000, |us| unsafe {
        nv_rs_os_busy_us(us);
    })
    .map_err(status_errno)?;
    // 2. Program LIBOS boot args physical address into GSP MAILBOX0/1 (`kgspProgramLibosBootArgsAddr`).
    let libos_addr = session.libos_args_dma.as_ref().ok_or(-12)?.mapping.address;
    program_libos_boot_args_addr(guard, libos_addr).map_err(status_errno)?;
    session.libos_args_addr = libos_addr;
    session.boot_app_version = boot_app_version;

    // 3. Execute SEC2 BooterLoad HS ucode (`kgspExecuteBooterLoad_TU102`).
    session.hw_launched = true;
    let bl_params = *state.booter_load_params.as_ref().ok_or(-22)?;
    let mut bl_out = match execute_hs_falcon_ga102(
        guard,
        FalconRegs::GA102_SEC2,
        &bl_params,
        |us| unsafe { nv_rs_os_busy_us(us) },
    ) {
        Ok(o) => o,
        Err(st) => {
            let dmatrf = guard
                .read32(FalconRegs::GA102_SEC2.reg_base + flcn_off::DMATRFCMD)
                .unwrap_or(0);
            let cpuctl = guard
                .read32(FalconRegs::GA102_SEC2.reg_base + flcn_off::CPUCTL)
                .unwrap_or(0);
            let hwcfg2 = guard
                .read32(FalconRegs::GA102_SEC2.reg_base + flcn_off::HWCFG2)
                .unwrap_or(0);
            let mb0 = guard
                .read32(FalconRegs::GA102_SEC2.reg_base + flcn_off::MAILBOX0)
                .unwrap_or(0);
            unsafe {
                nv_rs_gsp_log(pci, 60, 0x8000_0000 | st.0, cpuctl);
                nv_rs_gsp_log(pci, 62, dmatrf, hwcfg2);
                nv_rs_gsp_log(pci, 63, mb0, bl_params.imem_size);
            }
            let _ = reset_falcon_ga102(guard, FalconRegs::GA102_SEC2, 200_000, |us| unsafe {
                nv_rs_os_busy_us(us);
            });
            return Err(status_errno(st));
        }
    };
    unsafe { nv_rs_gsp_log(pci, 60, bl_out.mailbox0, bl_out.mailbox1) };
    // If WPR2 was left up from a prior interrupted boot (`0x29`), tear it down cleanly via
    // exact `kgspTeardown_TU102` (`FWSEC-SB` 0x19 -> `BooterUnload` 0xff/0xff), re-run
    // `FWSEC-FRTS`, and retry `BooterLoad` once.
    if bl_out.mailbox0 == 0x29 {
        if let Some(ul_params) = session.booter_unload_params {
            let _ = reset_falcon_ga102(guard, FalconRegs::GA102_GSP, 200_000, |us| unsafe {
                nv_rs_os_busy_us(us);
            });
            let _ = run_fwsec_sb_ga102(pci, dma, guard);
            let ul_res = execute_hs_falcon_ga102(
                guard,
                FalconRegs::GA102_SEC2,
                &ul_params,
                |us| unsafe { nv_rs_os_busy_us(us) },
            );
            let (umb0, umb1) = match ul_res {
                Ok(o) => (o.mailbox0, o.mailbox1),
                Err(st) => (0x8000_0000 | st.0, 0),
            };
            unsafe { nv_rs_gsp_log(pci, 57, umb0, umb1) };
            if umb0 == 0 {
                ensure_wpr2_frts_ga102(
                    pci,
                    dma,
                    guard,
                    state.wpr_meta.frts_offset,
                    state.wpr_meta.frts_size,
                )?;
                reset_into_riscv_ga102(guard, FalconRegs::GA102_GSP, 200_000, |us| unsafe {
                    nv_rs_os_busy_us(us);
                })
                .map_err(status_errno)?;
                program_libos_boot_args_addr(guard, libos_addr).map_err(status_errno)?;
                bl_out = execute_hs_falcon_ga102(
                    guard,
                    FalconRegs::GA102_SEC2,
                    &bl_params,
                    |us| unsafe { nv_rs_os_busy_us(us) },
                )
                .map_err(status_errno)?;
                unsafe { nv_rs_gsp_log(pci, 60, bl_out.mailbox0, bl_out.mailbox1) };
            }
        }
    }
    if bl_out.mailbox0 != 0 {
        return Err(-5);
    }

    // 4. Write `boot_app_version` to `NV_PGSP_FALCON_OS` (`2141d9`) and verify RISC-V active (`2141fb`).
    guard
        .write32(riscv_reg::NV_PGSP_FALCON_OS, boot_app_version)
        .map_err(status_errno)?;
    let riscv_active = is_riscv_active_ga102(guard, FalconRegs::GA102_GSP).unwrap_or(false);
    let br_ret = guard.read32(0x0011_165c).unwrap_or(0);
    let wlo_post = guard.read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO).unwrap_or(0);
    let whi_post = guard.read32(riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI).unwrap_or(0);
    let mb0_post = guard.read32(FalconRegs::GA102_GSP.reg_base + 0x040).unwrap_or(0);
    let mb1_post = guard.read32(FalconRegs::GA102_GSP.reg_base + 0x044).unwrap_or(0);
    unsafe {
        nv_rs_gsp_log(pci, 61, u32::from(riscv_active), br_ret);
        nv_rs_gsp_log(pci, 64, wlo_post, whi_post);
        nv_rs_gsp_log(pci, 65, mb0_post, mb1_post);
    }

    let mut host = BootBar0Host {
        regs: guard,
        reg_save_area: [0; 8],
        libos_args_dma: libos_addr,
        boot_app_version,
    };
    let seq_cmds = match wait_gsp_init_done_live(
        pci,
        &mut session.queue,
        &mut session.shared,
        &mut host,
        &mut state.scratch,
    ) {
        Ok(n) => n,
        Err(e) => {
            let pc1 = host.read32(0x0011_13ec).unwrap_or(0);
            unsafe { nv_rs_os_busy_us(5_000) };
            let pc2 = host.read32(0x0011_13ec).unwrap_or(0);
            let priv_st = host.read32(0x0011_1500).unwrap_or(0);
            let priv_ad = host.read32(0x0011_1504).unwrap_or(0);
            let hub_st = host.read32(0x0011_1510).unwrap_or(0);
            let irq_st = host.read32(0x0011_1528).unwrap_or(0);
            let lroot = session
                .logroot_dma
                .as_ref()
                .map(|b| b.read_u32(dma, 0))
                .unwrap_or(0);
            let lkrnl = session
                .logkrnl_dma
                .as_ref()
                .map(|b| b.read_u32(dma, 0))
                .unwrap_or(0);
            let li = session
                .loginit_dma
                .as_ref()
                .map(|b| b.read_u32(dma, 0))
                .unwrap_or(0);
            let lr = session
                .logrm_dma
                .as_ref()
                .map(|b| b.read_u32(dma, 0))
                .unwrap_or(0);
            let lt = session
                .logintr_dma
                .as_ref()
                .map(|b| b.read_u32(dma, 0))
                .unwrap_or(0);
            let cr = session
                .notify_op_dma
                .as_ref()
                .map(|b| b.read_u32(dma, 0))
                .unwrap_or(0);
            unsafe {
                nv_rs_gsp_log(pci, 66, pc1, pc2);
                nv_rs_gsp_log(pci, 67, priv_st, priv_ad);
                nv_rs_gsp_log(pci, 68, hub_st, irq_st);
                nv_rs_gsp_log(pci, 69, lroot, lkrnl);
                nv_rs_gsp_log(pci, 79, li, lr);
                nv_rs_gsp_log(pci, 76, lt, cr);
            }
            // Hardware teardown (GSP reset + FWSEC-SB + BooterUnload) runs in `session.teardown()`
            // because `session.hw_launched` is set.
            return Err(e);
        }
    };
    session.gsp_ready = true;

    // 580.178.04 `rpcGetGspStaticInfo_v14_00` sends a `0x700`-byte zeroed buffer to
    // `GET_GSP_STATIC_INFO` (`0x41`) and receives the `0x700`-byte `GspStaticConfigInfo`.
    zero_bytes_novec(&mut state.tx_payload[..GSP_STATIC_INFO_BYTES]);
    let (st_info, info_len) = sysmem_rpc_call(
        &mut session.queue,
        &mut session.shared,
        &mut host,
        &mut state.scratch,
        func::GET_GSP_STATIC_INFO,
        &state.tx_payload[..GSP_STATIC_INFO_BYTES],
        &mut state.rx_payload,
        GSP_STATIC_INFO_BYTES,
        GSP_RPC_POLL_ITERS,
    )
    .map_err(status_errno)?;
    let mut uuid_w0 = 0u32;
    if st_info == NvStatus::OK
        && GspStaticInfo::parse_into(&state.rx_payload[..info_len], &mut session.static_info)
    {
        session.has_static_info = true;
        uuid_w0 = rd_u32_le(&session.static_info.gpu_uuid, 0);
    }
    unsafe {
        nv_rs_gsp_log(pci, 80, st_info.0, uuid_w0);
        nv_rs_bringup_note(pci, NOTE_GSP_SEQ_CMDS, seq_cmds);
        nv_rs_bringup_note(pci, NOTE_GSP_STAGE, 3);
    }
    if st_info != NvStatus::OK {
        return Err(status_errno(st_info));
    }
    Ok(seq_cmds)
}

/// Loads boot-only DMA images (`signature`, `GspRmBoot`, `BooterLoad`, `BooterUnload`),
/// runs the full GA102 GSP boot sequence, and always frees boot-only DMA buffers before returning.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn run_ga102_boot_sequence(
    lease: &GpuLease,
    pci: *mut c_void,
    dma: &mut LinuxDma,
    session: &mut LiveGspSession,
    state: &mut GspWorkspace,
    pack: &GspBootPack<'_>,
    signature: &[u8],
    radix3_lvl0_dma: u64,
    fwimage_len: u64,
) -> Result<u32, i32> {
    let mut sig_dma: Option<DmaBuffer> = None;
    let mut boot_dma: Option<DmaBuffer> = None;
    let mut booter_load_dma: Option<DmaBuffer> = None;

    let res = (|| -> Result<u32, i32> {
        allocate_session_dma_buffers(session, dma)?;

        let s_dma = DmaBuffer::allocate(dma, signature.len() as u64)?;
        let s_addr = s_dma.mapping.address;
        let s_ref = sig_dma.insert(s_dma);
        s_ref.write_all(dma, signature)?;

        let mut guard = unsafe { lease.lock_register_io() }?;
        maybe_unlock_ada_tensor(&mut guard, session.gpu_id);

        let debug_mode = is_debug_mode_ga100(&mut guard).map_err(status_errno)?;
        let (k_bdesc, k_bimg) = if debug_mode {
            (pack_kind::BOOT_DESC_DBG, pack_kind::BOOT_IMG_DBG)
        } else {
            (pack_kind::BOOT_DESC_PROD, pack_kind::BOOT_IMG_PROD)
        };
        let boot_desc =
            RiscvBootDesc::parse(pack.section(k_bdesc).ok_or(-22)?).map_err(status_errno)?;
        let boot_img = pack.section(k_bimg).ok_or(-22)?;
        let b_dma = DmaBuffer::allocate(dma, boot_img.len() as u64)?;
        let b_addr = b_dma.mapping.address;
        let b_ref = boot_dma.insert(b_dma);
        b_ref.write_all(dma, boot_img)?;

        let meta_load =
            BooterPatchMeta::parse(pack.section(pack_kind::LOAD_PATCH_META).ok_or(-22)?)
                .map_err(status_errno)?;
        let sec2_fuse_load = read_sec2_ucode_fuse_version_ga100(&mut guard, meta_load.ucode_id)
            .map_err(status_errno)?;
        let meta_unload =
            BooterPatchMeta::parse(pack.section(pack_kind::UNLOAD_PATCH_META).ok_or(-22)?)
                .map_err(status_errno)?;
        let sec2_fuse_unload =
            read_sec2_ucode_fuse_version_ga100(&mut guard, meta_unload.ucode_id)
                .map_err(status_errno)?;
        unsafe {
            nv_rs_gsp_log(
                pci,
                10,
                u32::from(debug_mode),
                (sec2_fuse_unload << 16) | (sec2_fuse_load & 0xffff),
            );
        }

        let wpr_meta_addr = session.wpr_dma.as_ref().ok_or(-12)?.mapping.address;
        prepare_booter_dma_into(
            dma,
            pack,
            debug_mode,
            sec2_fuse_load,
            BooterPackRole::Load,
            wpr_meta_addr,
            &mut booter_load_dma,
            &mut state.booter_load_params,
        )?;
        prepare_booter_dma_into(
            dma,
            pack,
            debug_mode,
            sec2_fuse_unload,
            BooterPackRole::Unload,
            wpr_meta_addr,
            &mut session.booter_unload_dma,
            &mut session.booter_unload_params,
        )?;

        execute_scrubber_if_needed_ad102(pci, dma, &mut guard, pack, debug_mode)?;

        stage_wpr_and_init_rpcs(
            pci,
            &mut guard,
            dma,
            session,
            state,
            radix3_lvl0_dma,
            fwimage_len,
            b_addr,
            boot_img.len() as u64,
            &boot_desc,
            s_addr,
            signature.len() as u64,
        )?;

        stage_execute_and_wait_gsp(
            pci,
            &mut guard,
            dma,
            session,
            state,
            boot_desc.app_version,
        )
    })();

    if let Some(b) = booter_load_dma {
        b.release(dma);
    }
    if let Some(b) = boot_dma {
        b.release(dma);
    }
    if let Some(b) = sig_dma {
        b.release(dma);
    }
    res
}

/// Executes the real 580.178.04 GA102/Turing/Ampere/Ada GSP-RM boot pipeline and
/// installs a persistent `LiveGspSession` when `level >= 9` (`runtime_engines=1`).
#[inline(never)]
pub fn boot_gsp_rm(lease: &GpuLease, boot_id: BootId, level: u32) -> Result<(), i32> {
    let family = boot_id.arch_family().ok_or(-95)?;
    if !family.uses_gsp_rm() {
        return Err(-95);
    }
    let fw_family = GspFirmwareChipFamily::from_boot_id(&boot_id);
    if fw_family == GspFirmwareChipFamily::Null {
        return Err(-95);
    }
    let profile = boot_id.profile().ok_or(-95)?;
    let pci = lease.pci_token();
    let gpu_id = unsafe { nv_rs_pci_gpu_id(pci) };
    if level >= 9 && has_session_for(gpu_id) {
        return Ok(());
    }
    unsafe {
        nv_rs_bringup_note(pci, NOTE_GSP_FAMILY, fw_family as u32);
        nv_rs_bringup_note(pci, NOTE_GSP_STAGE, 1);
        nv_rs_gsp_log(pci, 1, fw_family as u32, level);
    }
    if level == 0 {
        return Err(-95);
    }
    let (boot_pack_name, expected_chip_id) = boot_pack_spec(fw_family).ok_or(-95)?;

    // 1. Request R580 GSP ELF firmware (`580.178.04/gsp_ga10x.bin`) and `NVRSGB01` boot pack.
    let (loaded_gsp, resolved_abi) =
        match unsafe { LoadedFirmware::request_gsp_580(pci, fw_family) } {
            Ok(ok) => {
                unsafe {
                    nv_rs_bringup_note(pci, NOTE_GSP_FW_STATUS, ok.0.size as u32);
                    nv_rs_gsp_log(pci, 2, ok.0.size as u32, resolved_abi_tag(ok.1));
                }
                ok
            }
            Err(err) => {
                unsafe {
                    nv_rs_bringup_note(pci, NOTE_GSP_FW_STATUS, err as u32);
                    nv_rs_gsp_log(pci, 2, err as u32, 0xffff);
                }
                return Err(err);
            }
        };
    let loaded_pack = match unsafe { LoadedFirmware::request_name(pci, boot_pack_name) } {
        Ok(p) => {
            unsafe { nv_rs_gsp_log(pci, 3, p.size as u32, 0) };
            p
        }
        Err(err) => {
            unsafe { nv_rs_gsp_log(pci, 3, err as u32, 0xffff) };
            return Err(err);
        }
    };

    // 2. Parse ELF64 GSP firmware & `NVRSGB01` boot pack and validate pack chip ID before hardware setup.
    let gsp_elf = GspFirmware::parse(loaded_gsp.bytes()).map_err(|_| -22)?;
    let expected_ver = gsp_image::expected_fw_version(resolved_abi);
    if !gsp_elf.validate_version(expected_ver) {
        unsafe { nv_rs_gsp_log(pci, 4, 0xbad0_0001, 0) };
        return Err(-22);
    }
    let fwimage = gsp_elf.fwimage().ok_or(-22)?;
    let signature = gsp_elf.signature_for(&profile, false).ok_or(-22)?;
    let pack = GspBootPack::parse(loaded_pack.bytes()).map_err(status_errno)?;
    if pack.chip_id != expected_chip_id {
        unsafe { nv_rs_gsp_log(pci, 4, 0xbad0_0002, pack.chip_id) };
        return Err(-22);
    }

    // 3. Allocate heap workspace and gather host PCI info inside it.
    let mut ws = HeapWorkspace::allocate()?;
    let pci_rc = unsafe { nv_rs_gsp_pci_info(pci, &mut ws.as_mut().pci_info) };
    if pci_rc != 0 {
        return Err(pci_rc);
    }

    // 4. Acquire session slot FIRST (tearing down any stale slot before enabling bus mastering),
    //    then acquire 40-bit (fallback 32-bit) DMA mask, enable PCIe bus mastering, and allocate
    //    the Radix3 ELF DMA & 516 KiB shared queue.
    let slot_idx = {
        let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
        pool.acquire_slot(gpu_id)?
    };
    let mut dma = match unsafe { LinuxDma::from_owned_pci(pci, 40) } {
        Ok(d) => d,
        Err(_) => unsafe { LinuxDma::from_owned_pci(pci, 32) }.map_err(|e| e.0)?,
    };
    let bm_rc = unsafe { nv_rs_pci_bus_master(pci, true) };
    if bm_rc != 0 {
        let _ = dma.close_in_place();
        return Err(bm_rc);
    }
    let radix3 = match Radix3Owned::allocate(pci, fwimage) {
        Ok(r) => r,
        Err(e) => {
            let _ = unsafe { nv_rs_pci_bus_master(pci, false) };
            let _ = dma.close_in_place();
            return Err(e);
        }
    };
    let shared = match SharedQueueOwned::allocate(pci) {
        Ok(s) => s,
        Err(e) => {
            drop(radix3);
            let _ = unsafe { nv_rs_pci_bus_master(pci, false) };
            let _ = dma.close_in_place();
            return Err(e);
        }
    };

    let boot_res = {
        let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
        let session = &mut pool.sessions[slot_idx];
        session.gpu_id = gpu_id;
        session.pci = pci;
        session.family = family;
        session.shared = shared;

        let res = run_ga102_boot_sequence(
            lease,
            pci,
            &mut dma,
            session,
            ws.as_mut(),
            &pack,
            signature,
            radix3.lvl0_dma,
            fwimage.len() as u64,
        );

        // Free boot-only ~150 MiB host firmware/Radix3 buffers before parking runtime.
        drop(radix3);
        drop(loaded_pack);
        drop(loaded_gsp);
        session.dma = Some(dma);
        res
    };

    match boot_res {
        Ok(_seq_cmds) => {
            let non_wpr = ws.as_mut().wpr_meta.non_wpr_heap_offset;
            let video_end = non_wpr.saturating_sub(0x100_0000) & !0x1f_ffff;
            {
                let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
                let session = &mut pool.sessions[slot_idx];
                session.active = true;
                session.workspace = ws.into_raw();
            }
            // Drop the `GSP_SESSIONS` borrow BEFORE parking (which releases `nv_rs_rm_api_lock`),
            // then re-acquire the slot after `nv_rs_runtime_park` returns.
            if level >= 9 {
                #[cfg(not(nv_rs_edu_guest))]
                unsafe {
                    nv_rs_rm_api_lock();
                    if video_end > 0x20_0000 {
                        crate::rmapi_node::set_gsp_video_region(gpu_id, 0, video_end - 1);
                    }
                    nv_rs_runtime_park(pci);
                    nv_rs_rm_api_unlock();
                }
            }
            let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
            pool.sessions[slot_idx].teardown();
            Ok(())
        }
        Err(e) => {
            let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
            let session = &mut pool.sessions[slot_idx];
            session.active = false;
            session.workspace = ws.into_raw();
            session.teardown();
            Err(e)
        }
    }
}

const fn resolved_abi_tag(abi: GspAbiVersion) -> u32 {
    match abi {
        GspAbiVersion::R580 => 580,
        GspAbiVersion::R620 => 620,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nv_rs_core::gpu::gsp_rpc::{
        cmdq_head_reg, msgq_head_reg, pack_message, unpack_message, AllocRootPayload,
        ContinuationSplitter, NV_PGSP_CMDQ_TAIL_0, NV_PGSP_MSGQ_TAIL_0,
    };

    const TEST_RING_BYTES: usize = (GSP_RING_PAGES as usize) * MSG_PAGE_BYTES;

    struct MockGspHost {
        regs: [u32; 64],
    }

    impl MockGspHost {
        fn new() -> Self {
            Self { regs: [0; 64] }
        }
        fn idx(offset: u32) -> usize {
            ((offset >> 2) & 63) as usize
        }
        fn set_reg(&mut self, offset: u32, val: u32) {
            self.regs[Self::idx(offset)] = val;
        }
    }

    impl RegisterIo for MockGspHost {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            Ok(self.regs[Self::idx(offset)])
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.regs[Self::idx(offset)] = value;
            Ok(())
        }
    }

    impl SequencerHost for MockGspHost {
        fn delay_us(&mut self, _us: u32) {}
        fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
            Ok(())
        }
        fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
            Ok(())
        }
    }

    fn push_gsp_reply(
        host: &mut MockGspHost,
        msgq: &mut [u8],
        msgq_head: &mut u32,
        func_id: u32,
        start_seq: u32,
        status: u32,
        payload: &[u8],
    ) {
        let mut split = ContinuationSplitter::new(
            func_id,
            payload,
            start_seq,
            0,
            GSP_PACKET_MAX_RPC_BYTES,
        )
        .unwrap();
        let mut frame = [0u8; MSG_PAGE_BYTES];
        let mut first = true;
        while let Some((mut hdr, chunk)) = split.next_chunk() {
            hdr.rpc_result = if first { status } else { 0 };
            hdr.rpc_result_private = 0;
            first = false;
            let (len, _) = pack_message(&mut frame, hdr.sequence, &hdr, chunk).unwrap();
            *msgq_head = gsp_transport::write_ring_pages(
                msgq,
                GSP_RING_PAGES,
                *msgq_head,
                &frame[..len],
            )
            .unwrap();
            host.set_reg(msgq_head_reg(0).unwrap(), *msgq_head);
        }
    }

    #[test]
    fn gsp_rpc_engine_end_to_end_and_continuation_roundtrip() {
        let mut host = MockGspHost::new();
        let mut eng = GspRpcEngine::new(RingIndices::new(GSP_RING_PAGES), 16);
        let mut cmdq = [0u8; TEST_RING_BYTES];
        let mut msgq = [0u8; TEST_RING_BYTES];
        let mut scratch = [0u8; GSP_SCRATCH_BYTES];
        let mut tx_buf = [0u8; GSP_MAX_RPC_PAYLOAD];
        let mut rx_buf = [0u8; GSP_MAX_RPC_PAYLOAD];
        let mut msgq_head = 0u32;

        let root_reply = [0u8; ALLOC_ROOT_PAYLOAD_BYTES];
        push_gsp_reply(
            &mut host,
            &mut msgq,
            &mut msgq_head,
            func::ALLOC_ROOT,
            0,
            0,
            &root_reply,
        );
        let st = eng
            .alloc_root(
                &mut host,
                &mut cmdq,
                &mut msgq,
                &mut scratch,
                &mut tx_buf,
                &mut rx_buf,
                0xc1d0_0001,
                4242,
                b"cuda",
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        assert_eq!(host.regs[MockGspHost::idx(cmdq_head_reg(0).unwrap())], 1);
        host.set_reg(NV_PGSP_CMDQ_TAIL_0, 1);

        let (_seq, tx_rpc, tx_body) = unpack_message(&cmdq[..MSG_PAGE_BYTES]).unwrap();
        assert_eq!(tx_rpc.function, func::ALLOC_ROOT);
        assert_eq!(AllocRootPayload::decode(tx_body).unwrap().client, 0xc1d0_0001);

        let mut mdma = MapMemoryDmaPayload {
            client: 0xc1d0_0001,
            device: 0x0001_0001,
            dma: 0x0002_0001,
            memory: 0x0003_0001,
            offset: 0,
            length: 0x10000,
            flags: 0,
            dma_offset: 0,
        };
        let mut mdma_reply = [0u8; MAP_MEMORY_DMA_PAYLOAD_BYTES];
        let mut mdma_out = mdma;
        mdma_out.dma_offset = 0x0000_7f00_1000_0000;
        mdma_out.encode(&mut mdma_reply).unwrap();
        push_gsp_reply(
            &mut host,
            &mut msgq,
            &mut msgq_head,
            func::MAP_MEMORY_DMA,
            1,
            0,
            &mdma_reply,
        );
        let st = eng
            .map_memory_dma(
                &mut host,
                &mut cmdq,
                &mut msgq,
                &mut scratch,
                &mut tx_buf,
                &mut rx_buf,
                &mut mdma,
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        assert_eq!(mdma.dma_offset, 0x0000_7f00_1000_0000);
        host.set_reg(NV_PGSP_CMDQ_TAIL_0, 2);

        let mut big_params = [0u8; 6000];
        for (i, b) in big_params.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(13).wrapping_add(5);
        }
        let mut reply_params = big_params;
        reply_params[0] ^= 0xff;
        let hdr = RmControlHeader {
            client: 0xc1d0_0001,
            object: 0x0002_0001,
            cmd: 0x2080_0102,
            status: 0,
            params_size: big_params.len() as u32,
        };
        let mut ctrl_reply = [0u8; RM_CONTROL_HEADER_BYTES + 6000];
        let total = hdr.encode(&reply_params, &mut ctrl_reply).unwrap();
        push_gsp_reply(
            &mut host,
            &mut msgq,
            &mut msgq_head,
            func::GSP_RM_CONTROL,
            2,
            0,
            &ctrl_reply[..total],
        );
        let st = eng
            .rm_control(
                &mut host,
                &mut cmdq,
                &mut msgq,
                &mut scratch,
                &mut tx_buf,
                &mut rx_buf,
                0xc1d0_0001,
                0x0002_0001,
                0x2080_0102,
                &mut big_params,
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        assert_eq!(big_params, reply_params);
        host.set_reg(NV_PGSP_CMDQ_TAIL_0, eng.indices.tx_head);

        let unload_reply = [0u8; UNLOADING_GUEST_DRIVER_V1_BYTES];
        let unload_seq = eng.indices.next_seq;
        push_gsp_reply(
            &mut host,
            &mut msgq,
            &mut msgq_head,
            func::UNLOADING_GUEST_DRIVER,
            unload_seq,
            0,
            &unload_reply,
        );
        let st = eng
            .unloading_guest_driver(
                &mut host,
                &mut cmdq,
                &mut msgq,
                &mut scratch,
                &mut tx_buf,
                &mut rx_buf,
                false,
                false,
                0,
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        let _ = NV_PGSP_MSGQ_TAIL_0;
    }
}
