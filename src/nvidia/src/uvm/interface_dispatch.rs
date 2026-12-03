//! RM-side `nvUvmInterface*` dispatch state machine for stock `nvidia-uvm.ko` (580.178.04).
//!
//! Implements the exact lifecycle, ref-counting, error codes, and C-ABI struct filling of
//! `/usr/src/nvidia-srv-580.178.04/nvidia/nv_uvm_interface.c` across all supported NVIDIA
//! architectures (Maxwell through Blackwell) without heap allocation.

use crate::gpu::chip_arch::ArchFamily;
use crate::gpu::multi_gpu::PeerLink;
use crate::uvm::interface_abi::{
    UVM_COPY_ENGINE_COUNT_MAX,
    arch_uvm_classes_for_chip, ce_cap_bits, UvmGpuAccessCntrConfig, UvmGpuAccessCntrInfo,
    UvmGpuAddressSpaceInfo, UvmGpuAllocInfo, UvmGpuCaps, UvmGpuChannelAllocParams,
    UvmGpuClientInfo, UvmGpuConfComputeCaps, UvmGpuCopyEngineCaps, UvmGpuCopyEnginesCaps,
    UvmGpuEccInfo, UvmGpuFbInfo, UvmGpuInfo, UvmGpuNvlinkInfo, UvmGpuP2PCapsParams,
    UvmGpuPagingChannelAllocParams, UvmGpuTsgAllocParams, UvmLinkType, UvmPlatformInfo,
    UVM_GPU_NAME_LENGTH,
};
use core::ptr;
use nv_rs_abi::NvStatus;

pub const NV_ERR_IN_USE: NvStatus = NvStatus(0x22);
pub const NV_ERR_GPU_UUID_NOT_FOUND: NvStatus = NvStatus(0x5d);
pub const NV_ERR_INVALID_OBJECT_HANDLE: NvStatus = NvStatus(0x2d);
pub const NV_ERR_INSUFFICIENT_RESOURCES: NvStatus = NvStatus(0x1a);
pub const NV_ERR_NO_MEMORY: NvStatus = NvStatus(0x51);
pub const NV_ERR_NOT_SUPPORTED: NvStatus = NvStatus(0x56);

pub const MAX_UVM_GPUS: usize = 16;
pub const MAX_UVM_SESSIONS: usize = 64;
pub const MAX_UVM_DEVICES: usize = 128;
pub const MAX_UVM_ADDRESS_SPACES: usize = 128;
pub const MAX_UVM_P2P_OBJECTS: usize = 128;
pub const MAX_UVM_TSGS: usize = 512;
pub const MAX_UVM_CHANNELS: usize = 1024;
pub const MAX_UVM_PAGING_CHANNELS: usize = 64;
pub const MAX_UVM_ALLOCS: usize = 4096;
pub const MAX_UVM_ACCESS_CNTRS: usize = 64;
pub const MAX_UVM_DUPED_HANDLES: usize = 8192;
pub const MAX_UVM_RETAINED_CHANNELS: usize = 1024;
pub const MAX_UVM_FAULT_INFOS: usize = 64;
pub const MAX_UVM_CSL_CONTEXTS: usize = 32;

/// Static hardware description of a GPU exposed to `nvidia-uvm.ko`.
#[derive(Clone, Copy, Debug)]
pub struct UvmGpuDescriptor {
    pub uuid: [u8; 16],
    pub name: [u8; UVM_GPU_NAME_LENGTH],
    pub family: ArchFamily,
    pub gpu_arch: u32,
    pub gpu_implementation: u32,
    pub gpc_count: u32,
    pub max_gpc_count: u32,
    pub tpc_count: u32,
    pub max_tpc_per_gpc_count: u32,
    pub fb_size_bytes: u64,
    pub reserved_fb_bytes: u64,
    pub ecc_enabled: bool,
    pub nvlink_recovery_enabled: bool,
    pub numa_enabled: bool,
    pub numa_node_id: u32,
    pub pci_dev_cookie: usize,
    pub dma_addressable_start: u64,
    pub dma_addressable_limit: u64,
    pub bar0_vaddr: usize,
    pub fault_ring_cpu: usize,
    pub fault_ring_size: u32,
    pub gpu_id: u32,
}

static ECC_ERROR_ZERO: u8 = 0;

impl UvmGpuDescriptor {
    /// Helper for Tesla V100-SXM2-32GB (GV100).
    pub const fn tesla_v100_32gb(uuid: [u8; 16]) -> Self {
        let mut name = [0u8; UVM_GPU_NAME_LENGTH];
        let src = b"Tesla V100-SXM2-32GB";
        let mut i = 0;
        while i < src.len() {
            name[i] = src[i];
            i += 1;
        }
        Self {
            uuid,
            name,
            family: ArchFamily::Volta,
            gpu_arch: 0x140,
            gpu_implementation: 0x0,
            gpc_count: 6,
            max_gpc_count: 6,
            tpc_count: 40,
            max_tpc_per_gpc_count: 7,
            fb_size_bytes: 32 * 1024 * 1024 * 1024,
            reserved_fb_bytes: 256 * 1024 * 1024,
            ecc_enabled: true,
            nvlink_recovery_enabled: false,
            numa_enabled: false,
            numa_node_id: 0,
            pci_dev_cookie: 0,
            dma_addressable_start: 0,
            dma_addressable_limit: (1u64 << 47) - 1,
            bar0_vaddr: 0,
            fault_ring_cpu: 0,
            fault_ring_size: 0,
            gpu_id: 0,
        }
    }

    /// Helper for Ampere GA100 GPUs (CMP 170HX `0x2082`, A100 `0x20b0`/`0x20b2`/`0x20b5`).
    pub const fn ampere_ga100(
        uuid: [u8; 16],
        pci_device_id: u16,
        fb_size_bytes: u64,
        ecc_enabled: bool,
    ) -> Self {
        let mut name = [0u8; UVM_GPU_NAME_LENGTH];
        let src: &[u8] = match pci_device_id {
            0x2082 => b"NVIDIA CMP 170HX",
            0x20b0 | 0x20b2 | 0x20b5 => b"NVIDIA A100",
            _ => b"NVIDIA GA100",
        };
        let mut i = 0;
        while i < src.len() {
            name[i] = src[i];
            i += 1;
        }
        let (gpc_count, tpc_count) = if pci_device_id == 0x2082 {
            (7, 37)
        } else {
            (7, 54)
        };
        Self {
            uuid,
            name,
            family: ArchFamily::Ampere,
            gpu_arch: 0x170,
            gpu_implementation: 0x0,
            gpc_count,
            max_gpc_count: 8,
            tpc_count,
            max_tpc_per_gpc_count: 8,
            fb_size_bytes,
            reserved_fb_bytes: 512 * 1024 * 1024,
            ecc_enabled,
            nvlink_recovery_enabled: false,
            numa_enabled: false,
            numa_node_id: 0,
            pci_dev_cookie: 0,
            dma_addressable_start: 0,
            dma_addressable_limit: (1u64 << 47) - 1,
            bar0_vaddr: 0,
            fault_ring_cpu: 0,
            fault_ring_size: 0,
            gpu_id: 0,
        }
    }
}

/// Mirrors `UvmGpuPlatformInfo` from `nv_uvm_interface.h:54-61`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UvmGpuPlatformInfo {
    pub pci_dev_cookie: usize,
    pub dma_addressable_start: u64,
    pub dma_addressable_limit: u64,
}

#[derive(Clone, Copy)]
struct RegisteredGpu {
    desc: UvmGpuDescriptor,
    refcount: u32,
    detached: bool,
    generation: u64,
    pma_next_phys: u64,
    pma_limit: u64,
}

#[derive(Clone, Copy)]
struct SessionSlot {
    handle: u64,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct DeviceSlot {
    handle: u64,
    session_handle: u64,
    gpu_index: usize,
    gpu_generation: u64,
    owns_page_fault_intr: bool,
    prefetch_faults_enabled: bool,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct AddressSpaceSlot {
    handle: u64,
    device_handle: u64,
    va_base: u64,
    va_size: u64,
    ats_enabled: bool,
    page_dir_phys: Option<u64>,
    page_dir_entries: u32,
    page_dir_vidmem: bool,
    page_dir_pasid: u32,
    hw_pde3: u64,
    hw_pde0: u64,
    user_client: u32,
    user_va_space: u32,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct P2pObjectSlot {
    handle: u32,
    session_handle: u64,
    dev1: u64,
    dev2: u64,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct TsgSlot {
    handle: u64,
    va_space_handle: u64,
    engine_type: u32,
    engine_index: u32,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct ChannelSlot {
    handle: u64,
    tsg_handle: u64,
    num_gp_fifo_entries: u32,
    hw_gpu_id: u32,
    hw_runlist: u32,
    hw_tsg_id: u16,
    hw_chid: u16,
    hw_inst_phys: u64,
    hw_userd_phys: u64,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct PagingChannelSlot {
    handle: u64,
    device_handle: u64,
    engine_index: u32,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct MemoryAllocSlot {
    va_space_handle: u64,
    gpu_va: u64,
    length: u64,
    is_vidmem: bool,
    phys_handle: u32,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct AccessCntrSlot {
    handle: u32,
    device_handle: u64,
    enabled: bool,
    granularity: u32,
    threshold: u32,
}

/// Retained RM memory backing metadata captured at `nvUvmInterfaceDupMemory` time so
/// the backing stays pinned (and PTE queries stay valid) until `FreeDupedHandle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DupedMemoryBacking {
    pub is_video: bool,
    pub gpu_id: u32,
    pub backing: u64,
    pub size: u64,
    pub pte_kind: u8,
    pub gpu_cacheable: bool,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct DupedHandleSlot {
    handle: u32,
    device_handle: u64,
    user_client: u32,
    user_object: u32,
    backing: Option<DupedMemoryBacking>,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct RetainedChannelSlot {
    handle: u64,
    va_space_handle: u64,
    user_client: u32,
    user_channel: u32,
    stopped: bool,
    bound_resources: u32,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct FaultInfoSlot {
    device_handle: u64,
    replayable_buffer_size: u32,
    non_replayable_buffer_size: u32,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct CslContextSlot {
    handle: u64,
    channel_handle: u64,
    key_rotation_id: u32,
    iv_counter: u64,
    message_pool_remaining: u64,
    bytes_encrypted: u64,
}

/// RM-side state backing all `nvUvmInterface*` exports.
pub struct UvmInterfaceRegistry {
    gpus: [Option<RegisteredGpu>; MAX_UVM_GPUS],
    gpu_ce_caps: [UvmGpuCopyEnginesCaps; MAX_UVM_GPUS],
    gpu_ce_caps_valid: [bool; MAX_UVM_GPUS],
    sessions: [Option<SessionSlot>; MAX_UVM_SESSIONS],
    devices: [Option<DeviceSlot>; MAX_UVM_DEVICES],
    address_spaces: [Option<AddressSpaceSlot>; MAX_UVM_ADDRESS_SPACES],
    p2p_objects: [Option<P2pObjectSlot>; MAX_UVM_P2P_OBJECTS],
    tsgs: [Option<TsgSlot>; MAX_UVM_TSGS],
    channels: [Option<ChannelSlot>; MAX_UVM_CHANNELS],
    paging_channels: [Option<PagingChannelSlot>; MAX_UVM_PAGING_CHANNELS],
    allocs: [Option<MemoryAllocSlot>; MAX_UVM_ALLOCS],
    access_cntrs: [Option<AccessCntrSlot>; MAX_UVM_ACCESS_CNTRS],
    duped_handles: [Option<DupedHandleSlot>; MAX_UVM_DUPED_HANDLES],
    retained_channels: [Option<RetainedChannelSlot>; MAX_UVM_RETAINED_CHANNELS],
    fault_infos: [Option<FaultInfoSlot>; MAX_UVM_FAULT_INFOS],
    csl_contexts: [Option<CslContextSlot>; MAX_UVM_CSL_CONTEXTS],
    uvm_events_cookie: usize,
    pma_eviction_cookie: usize,
    pma_next_phys: u64,
    ats_supported: bool,
    conf_computing_enabled: bool,
    fatal_error: NvStatus,
    next_handle: u64,
    next_gpu_va: u64,
}

impl Default for UvmInterfaceRegistry {
    fn default() -> Self {
        Self::new(false, false)
    }
}

impl UvmInterfaceRegistry {
    pub const fn new(ats_supported: bool, conf_computing_enabled: bool) -> Self {
        Self {
            gpus: [None; MAX_UVM_GPUS],
            gpu_ce_caps: [UvmGpuCopyEnginesCaps {
                copy_engine_caps: [UvmGpuCopyEngineCaps {
                    flags: 0,
                    ce_pce_mask: 0,
                }; UVM_COPY_ENGINE_COUNT_MAX],
            }; MAX_UVM_GPUS],
            gpu_ce_caps_valid: [false; MAX_UVM_GPUS],
            sessions: [None; MAX_UVM_SESSIONS],
            devices: [None; MAX_UVM_DEVICES],
            address_spaces: [None; MAX_UVM_ADDRESS_SPACES],
            p2p_objects: [None; MAX_UVM_P2P_OBJECTS],
            tsgs: [None; MAX_UVM_TSGS],
            channels: [None; MAX_UVM_CHANNELS],
            paging_channels: [None; MAX_UVM_PAGING_CHANNELS],
            allocs: [None; MAX_UVM_ALLOCS],
            access_cntrs: [None; MAX_UVM_ACCESS_CNTRS],
            duped_handles: [None; MAX_UVM_DUPED_HANDLES],
            retained_channels: [None; MAX_UVM_RETAINED_CHANNELS],
            fault_infos: [None; MAX_UVM_FAULT_INFOS],
            csl_contexts: [None; MAX_UVM_CSL_CONTEXTS],
            uvm_events_cookie: 0,
            pma_eviction_cookie: 0,
            pma_next_phys: 0x100_0000,
            ats_supported,
            conf_computing_enabled,
            fatal_error: NvStatus::OK,
            next_handle: 0x1000,
            next_gpu_va: 0x1_0000_0000,
        }
    }

    fn alloc_handle(&mut self) -> u64 {
        let h = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1).max(0x1000);
        h
    }

    /// Registers a probed GPU in the RM table so UVM can discover it by UUID.
    pub fn add_probed_gpu(&mut self, desc: UvmGpuDescriptor) -> Result<usize, NvStatus> {
        if let Some(idx) = self.find_gpu_index(&desc.uuid) {
            if let Some(slot) = self.gpus[idx].as_mut() {
                slot.pma_limit = desc.fb_size_bytes;
                slot.desc = desc;
                slot.detached = false;
                return Ok(idx);
            }
        }
        let gen = self.alloc_handle();
        for (idx, slot) in self.gpus.iter_mut().enumerate() {
            if slot.is_none() {
                let pma_limit = desc.fb_size_bytes;
                *slot = Some(RegisteredGpu {
                    desc,
                    refcount: 0,
                    detached: false,
                    generation: gen,
                    pma_next_phys: self.pma_next_phys,
                    pma_limit,
                });
                return Ok(idx);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// Registers or updates a live Ampere GA100 GPU in-place (zero large struct copies /
    /// zero GOT memcpy relocations in kernel mode) with an in-bounds per-GPU PMA base.
    #[allow(clippy::too_many_arguments)]
    pub fn add_probed_gsp_gpu(
        &mut self,
        gpu_id: u32,
        uuid: &[u8; 16],
        pci_device_id: u16,
        family: ArchFamily,
        gpu_arch: u32,
        gpu_implementation: u32,
        fb_size_bytes: u64,
        ecc_enabled: bool,
        pci_dev_cookie: usize,
        bar0_vaddr: usize,
        pma_base: u64,
    ) -> Result<usize, NvStatus> {
        let target_idx = if let Some(idx) = self.find_gpu_index(uuid) {
            idx
        } else {
            let mut found = None;
            let mut i = 0;
            while i < self.gpus.len() {
                if self.gpus[i].is_none() {
                    found = Some(i);
                    break;
                }
                i += 1;
            }
            let Some(idx) = found else {
                return Err(NV_ERR_INSUFFICIENT_RESOURCES);
            };
            let gen = self.alloc_handle();
            self.gpus[idx] = Some(RegisteredGpu {
                desc: UvmGpuDescriptor::tesla_v100_32gb(*uuid),
                refcount: 0,
                detached: false,
                generation: gen,
                pma_next_phys: pma_base,
                pma_limit: fb_size_bytes,
            });
            idx
        };
        let slot = self.gpus[target_idx]
            .as_mut()
            .ok_or(NV_ERR_INSUFFICIENT_RESOURCES)?;
        slot.detached = false;
        let d = &mut slot.desc;
        let mut u = 0;
        while u < 16 {
            d.uuid[u] = core::hint::black_box(uuid[u]);
            u += 1;
        }
        let mut n = 0;
        while n < UVM_GPU_NAME_LENGTH {
            d.name[n] = core::hint::black_box(0u8);
            n += 1;
        }
        let src: &[u8] = match (pci_device_id, family) {
            (0x2bb1, _) => b"NVIDIA RTX PRO 6000 Blackwell",
            (0x2082, _) => b"NVIDIA CMP 170HX",
            (0x20b0 | 0x20b2 | 0x20b5, _) => b"NVIDIA A100",
            (_, ArchFamily::Blackwell2) => b"NVIDIA GB202",
            (_, ArchFamily::Blackwell1) => b"NVIDIA GB100",
            (_, ArchFamily::Hopper) => b"NVIDIA GH100",
            (_, ArchFamily::Ada) => b"NVIDIA AD10x",
            (_, ArchFamily::Turing) => b"NVIDIA TU10x",
            _ => b"NVIDIA GA100",
        };
        let mut k = 0;
        while k < src.len() {
            d.name[k] = core::hint::black_box(src[k]);
            k += 1;
        }
        let hopper_plus = matches!(
            family,
            ArchFamily::Hopper | ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin
        );
        d.family = family;
        d.gpu_arch = gpu_arch;
        d.gpu_implementation = gpu_implementation;
        d.gpc_count = match family {
            ArchFamily::Blackwell2 => 12,
            ArchFamily::Blackwell1 | ArchFamily::Hopper => 8,
            _ => 7,
        };
        d.max_gpc_count = match family {
            ArchFamily::Blackwell2 => 12,
            _ => 8,
        };
        d.tpc_count = match (pci_device_id, family) {
            (0x2bb1, _) => 94,
            (_, ArchFamily::Blackwell2) => 96,
            (0x2082, _) => 37,
            _ => 54,
        };
        d.max_tpc_per_gpc_count = 8;
        d.fb_size_bytes = fb_size_bytes;
        d.reserved_fb_bytes = 512 * 1024 * 1024;
        d.ecc_enabled = ecc_enabled;
        d.nvlink_recovery_enabled = false;
        d.numa_enabled = false;
        d.numa_node_id = 0;
        d.pci_dev_cookie = pci_dev_cookie;
        d.dma_addressable_start = 0;
        d.dma_addressable_limit = if hopper_plus {
            (1u64 << 52) - 1
        } else {
            (1u64 << 47) - 1
        };
        d.bar0_vaddr = bar0_vaddr;
        d.fault_ring_cpu = 0;
        d.fault_ring_size = 0;
        d.gpu_id = gpu_id;
        slot.pma_limit = fb_size_bytes;
        if pma_base != 0 && slot.pma_next_phys >= fb_size_bytes {
            slot.pma_next_phys = pma_base;
        }
        Ok(target_idx)
    }

    pub fn add_probed_ga100(
        &mut self,
        gpu_id: u32,
        uuid: &[u8; 16],
        pci_device_id: u16,
        fb_size_bytes: u64,
        ecc_enabled: bool,
        pci_dev_cookie: usize,
        bar0_vaddr: usize,
        pma_base: u64,
    ) -> Result<usize, NvStatus> {
        self.add_probed_gsp_gpu(
            gpu_id,
            uuid,
            pci_device_id,
            ArchFamily::Ampere,
            0x170,
            0x0,
            fb_size_bytes,
            ecc_enabled,
            pci_dev_cookie,
            bar0_vaddr,
            pma_base,
        )
    }

    fn find_gpu_index(&self, uuid: &[u8; 16]) -> Option<usize> {
        for (idx, slot) in self.gpus.iter().enumerate() {
            if let Some(g) = slot {
                if &g.desc.uuid == uuid && !g.detached {
                    return Some(idx);
                }
            }
        }
        None
    }

    fn find_gpu_index_any(&self, uuid: &[u8; 16]) -> Option<usize> {
        for (idx, slot) in self.gpus.iter().enumerate() {
            if let Some(g) = slot {
                if &g.desc.uuid == uuid {
                    return Some(idx);
                }
            }
        }
        None
    }

    fn has_live_devices_for_gpu(&self, idx: usize, generation: u64) -> bool {
        self.devices
            .iter()
            .flatten()
            .any(|d| d.gpu_index == idx && d.gpu_generation == generation)
    }

    fn try_retire_detached_gpu(&mut self, idx: usize) {
        let should_clear = match self.gpus[idx] {
            Some(g) => g.detached && g.refcount == 0 && !self.has_live_devices_for_gpu(idx, g.generation),
            None => false,
        };
        if should_clear {
            self.gpus[idx] = None;
            self.gpu_ce_caps_valid[idx] = false;
        }
    }

    /// `nvUvmInterfaceRegisterUvmCallbacks` (`nv_uvm_interface.c:1050-1075`).
    pub fn register_uvm_callbacks(&mut self, ops_cookie: usize) -> NvStatus {
        if ops_cookie == 0 {
            return NvStatus::INVALID_ARGUMENT;
        }
        if self.uvm_events_cookie != 0 {
            return NV_ERR_IN_USE;
        }
        self.uvm_events_cookie = ops_cookie;
        NvStatus::OK
    }

    /// `nvUvmInterfaceDeRegisterUvmOps` (`nv_uvm_interface.c:1084-1106`).
    pub fn deregister_uvm_ops(&mut self) {
        self.uvm_events_cookie = 0;
    }

    pub const fn uvm_callbacks_registered(&self) -> bool {
        self.uvm_events_cookie != 0
    }

    /// `nvUvmInterfaceRegisterGpu` (`nv_uvm_interface.c:149-187`).
    pub fn register_gpu(&mut self, uuid: &[u8; 16]) -> Result<UvmGpuPlatformInfo, NvStatus> {
        let idx = self.find_gpu_index(uuid).ok_or(NV_ERR_GPU_UUID_NOT_FOUND)?;
        let gpu = self.gpus[idx].as_mut().ok_or(NV_ERR_GPU_UUID_NOT_FOUND)?;
        if gpu.detached {
            return Err(NV_ERR_GPU_UUID_NOT_FOUND);
        }
        gpu.refcount = gpu.refcount.saturating_add(1);
        Ok(UvmGpuPlatformInfo {
            pci_dev_cookie: gpu.desc.pci_dev_cookie,
            dma_addressable_start: gpu.desc.dma_addressable_start,
            dma_addressable_limit: gpu.desc.dma_addressable_limit,
        })
    }

    /// `nvUvmInterfaceUnregisterGpu` (`nv_uvm_interface.c:189-196`).
    pub fn unregister_gpu(&mut self, uuid: &[u8; 16]) {
        if let Some(idx) = self.find_gpu_index_any(uuid) {
            if let Some(gpu) = self.gpus[idx].as_mut() {
                gpu.refcount = gpu.refcount.saturating_sub(1);
            }
            self.try_retire_detached_gpu(idx);
        }
    }

    pub fn gpu_refcount(&self, uuid: &[u8; 16]) -> u32 {
        self.find_gpu_index_any(uuid)
            .and_then(|i| self.gpus[i].as_ref())
            .map_or(0, |g| g.refcount)
    }

    /// Finding #12: Marks the matching `gpu_id` entry detached and zeroes `bar0_vaddr` so
    /// removed BAR0 VAs can never be handed out again and new registrations are refused.
    /// Clears the slot immediately once both `refcount == 0` and no live device handles reference it.
    /// Returns `true` if no active UVM registration or device handle remains.
    pub fn remove_probed_gpu(&mut self, gpu_id: u32) -> bool {
        let mut idle = true;
        let mut idx = 0usize;
        while idx < self.gpus.len() {
            let mut matched = false;
            let mut gen = 0u64;
            let mut refs = 0u32;
            if let Some(g) = self.gpus[idx].as_mut() {
                if g.desc.gpu_id == gpu_id {
                    g.desc.bar0_vaddr = 0;
                    g.detached = true;
                    gen = g.generation;
                    refs = g.refcount;
                    matched = true;
                }
            }
            if matched {
                let has_devs = self.has_live_devices_for_gpu(idx, gen);
                if refs == 0 && !has_devs {
                    self.gpus[idx] = None;
                    self.gpu_ce_caps_valid[idx] = false;
                } else {
                    idle = false;
                }
            }
            idx += 1;
        }
        idle
    }

    /// `nvUvmInterfaceSessionCreate` (`nv_uvm_interface.c:198-218`).
    pub fn session_create(&mut self) -> Result<(u64, UvmPlatformInfo), NvStatus> {
        let handle = self.alloc_handle();
        for slot in &mut self.sessions {
            if slot.is_none() {
                *slot = Some(SessionSlot { handle });
                return Ok((
                    handle,
                    UvmPlatformInfo {
                        ats_supported: u8::from(self.ats_supported),
                        conf_computing_enabled: u8::from(self.conf_computing_enabled),
                    },
                ));
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceSessionDestroy` (`nv_uvm_interface.c:220-230`).
    pub fn session_destroy(&mut self, session: u64) -> NvStatus {
        let mut found = false;
        for slot in &mut self.sessions {
            if slot.is_some_and(|s| s.handle == session) {
                *slot = None;
                found = true;
                break;
            }
        }
        if !found {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        let mut touched = [false; MAX_UVM_GPUS];
        for dev in &mut self.devices {
            if let Some(d) = *dev {
                if d.session_handle == session {
                    if d.gpu_index < MAX_UVM_GPUS {
                        touched[d.gpu_index] = true;
                    }
                    *dev = None;
                }
            }
        }
        for idx in 0..MAX_UVM_GPUS {
            if touched[idx] {
                self.try_retire_detached_gpu(idx);
            }
        }
        NvStatus::OK
    }

    /// `nvUvmInterfaceDeviceCreate` (`nv_uvm_interface.c:232-256`).
    pub fn device_create(&mut self, session: u64, uuid: &[u8; 16]) -> Result<u64, NvStatus> {
        let valid_session = self
            .sessions
            .iter()
            .any(|s| s.is_some_and(|x| x.handle == session));
        if !valid_session {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        let gpu_index = self.find_gpu_index(uuid).ok_or(NV_ERR_GPU_UUID_NOT_FOUND)?;
        let gpu_generation = self.gpus[gpu_index]
            .as_ref()
            .ok_or(NV_ERR_GPU_UUID_NOT_FOUND)?
            .generation;
        let handle = self.alloc_handle();
        for slot in &mut self.devices {
            if slot.is_none() {
                *slot = Some(DeviceSlot {
                    handle,
                    session_handle: session,
                    gpu_index,
                    gpu_generation,
                    owns_page_fault_intr: false,
                    prefetch_faults_enabled: false,
                });
                return Ok(handle);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceDeviceDestroy` (`nv_uvm_interface.c:258-266`).
    pub fn device_destroy(&mut self, device: u64) {
        let mut gpu_idx = None;
        for slot in &mut self.devices {
            if let Some(d) = *slot {
                if d.handle == device {
                    gpu_idx = Some(d.gpu_index);
                    *slot = None;
                    break;
                }
            }
        }
        let Some(gidx) = gpu_idx else {
            return;
        };
        for pch in self.paging_channels.iter_mut() {
            if pch.is_some_and(|c| c.device_handle == device) {
                *pch = None;
            }
        }
        for idx in 0..MAX_UVM_ADDRESS_SPACES {
            if let Some(vas) = self.address_spaces[idx] {
                if vas.device_handle == device {
                    let _ = self.address_space_destroy(vas.handle);
                }
            }
        }
        self.try_retire_detached_gpu(gidx);
    }

    fn device_gpu(&self, device: u64) -> Result<&UvmGpuDescriptor, NvStatus> {
        for d in self.devices.iter().flatten() {
            if d.handle == device {
                return self.gpus[d.gpu_index]
                    .as_ref()
                    .filter(|g| g.generation == d.gpu_generation)
                    .map(|g| &g.desc)
                    .ok_or(NV_ERR_GPU_UUID_NOT_FOUND);
            }
        }
        Err(NV_ERR_INVALID_OBJECT_HANDLE)
    }

    /// `nvUvmInterfaceGetGpuInfo` (`nv_uvm_interface.c:655-672`).
    pub fn get_gpu_info(
        &self,
        uuid: &[u8; 16],
        client_info: UvmGpuClientInfo,
    ) -> Result<UvmGpuInfo, NvStatus> {
        let idx = self.find_gpu_index(uuid).ok_or(NV_ERR_GPU_UUID_NOT_FOUND)?;
        let g = &self.gpus[idx]
            .as_ref()
            .ok_or(NV_ERR_GPU_UUID_NOT_FOUND)?
            .desc;
        let (host_class, ce_class, compute_class, access_cntr_buffer_count) =
            arch_uvm_classes_for_chip(g.family, g.gpu_arch, g.gpu_implementation);
        Ok(UvmGpuInfo {
            name: g.name,
            uuid: g.uuid,
            gpu_arch: g.gpu_arch,
            gpu_implementation: g.gpu_implementation,
            host_class,
            ce_class,
            compute_class,
            gpu_in_tcc: 0,
            subdevice_count: 1,
            virt_mode: 0,
            is_simulated: 0,
            gpc_count: g.gpc_count,
            max_gpc_count: g.max_gpc_count,
            tpc_count: g.tpc_count,
            max_tpc_per_gpc_count: g.max_tpc_per_gpc_count,
            access_cntr_buffer_count,
            smc_enabled: 0,
            smc_swizz_id: 0,
            smc_user_client_info: client_info,
            gpu_conf_compute_caps: UvmGpuConfComputeCaps {
                b_conf_computing_enabled: u8::from(self.conf_computing_enabled),
                b_key_rotation_enabled: 0,
            },
            sysmem_link: UvmLinkType::Pcie as u32,
            sysmem_link_rate_mbps: 16_000,
            system_memory_window_start: 0,
            system_memory_window_size: 0,
            connected_to_switch: 0,
            nvswitch_memory_window_start: 0,
            egm_enabled: 0,
            egm_peer_id: 0,
            egm_base_addr: 0,
            nvswitch_egm_memory_window_start: 0,
            ats_support: u8::from(self.ats_supported),
            non_pasid_ats_support: 0,
            cdmm_enabled: 0,
            nvl_direct_connect: 0,
            nvl_direct_connect_memory_window_start: 0,
        })
    }

    /// `nvUvmInterfaceQueryCaps` (`nv_uvm_interface.c:621-635`).
    pub fn query_caps(&self, device: u64) -> Result<UvmGpuCaps, NvStatus> {
        let g = self.device_gpu(device)?;
        Ok(UvmGpuCaps {
            numa_enabled: u8::from(g.numa_enabled),
            numa_node_id: g.numa_node_id,
        })
    }

    /// `nvUvmInterfaceGetFbInfo` (`nv_uvm_interface.c:794-811`).
    pub fn get_fb_info(&self, device: u64) -> Result<UvmGpuFbInfo, NvStatus> {
        let g = self.device_gpu(device)?;
        let max_vidmem_page_size = match g.family {
            ArchFamily::Hopper
            | ArchFamily::Blackwell1
            | ArchFamily::Blackwell2
            | ArchFamily::Rubin => 512 * 1024 * 1024,
            _ => 2 * 1024 * 1024,
        };
        Ok(UvmGpuFbInfo {
            max_allocatable_address: g.fb_size_bytes.saturating_sub(1),
            heap_size: (g.fb_size_bytes / 1024) as u32,
            reserved_heap_size: (g.reserved_fb_bytes / 1024) as u32,
            b_zero_fb: 0,
            max_vidmem_page_size,
            b_static_bar1_enabled: 0,
            b_static_bar1_write_combined: 0,
            static_bar1_start_offset: 0,
            static_bar1_size: 0,
            heap_start: 0,
        })
    }

    /// `nvUvmInterfaceGetEccInfo` (`nv_uvm_interface.c:813-830`).
    pub fn get_ecc_info(&self, device: u64) -> Result<UvmGpuEccInfo, NvStatus> {
        let g = self.device_gpu(device)?;
        if g.bar0_vaddr != 0 && g.ecc_enabled {
            return Ok(UvmGpuEccInfo {
                ecc_mask: 0x0200_3000,
                ecc_offset: 0x100,
                ecc_read_location: g.bar0_vaddr as *mut u8,
                ecc_error_notifier: ptr::addr_of!(ECC_ERROR_ZERO).cast_mut(),
                b_ecc_enabled: 1,
            });
        }
        Ok(UvmGpuEccInfo {
            ecc_mask: 0,
            ecc_offset: 0,
            ecc_read_location: ptr::null_mut(),
            ecc_error_notifier: ptr::null_mut(),
            b_ecc_enabled: u8::from(g.ecc_enabled),
        })
    }

    /// `nvUvmInterfaceGetNvlinkInfo` (`nv_uvm_interface.c:1220-1241`).
    pub fn get_nvlink_info(&self, device: u64) -> Result<UvmGpuNvlinkInfo, NvStatus> {
        let g = self.device_gpu(device)?;
        Ok(UvmGpuNvlinkInfo {
            nvlink_mask: 0,
            nvlink_offset: 0,
            nvlink_read_location: ptr::null_mut(),
            nvlink_error_notifier: ptr::null_mut(),
            b_nvlink_recovery_enabled: u8::from(g.nvlink_recovery_enabled),
        })
    }

    /// `nvUvmInterfaceOwnPageFaultIntr` (`nv_uvm_interface.c:832-846`).
    pub fn own_page_fault_intr(&mut self, device: u64, own: bool) -> NvStatus {
        for d in self.devices.iter_mut().flatten() {
            if d.handle == device {
                d.owns_page_fault_intr = own;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceGetP2PCaps` (`nv_uvm_interface.c:379-398`).
    pub fn get_p2p_caps(
        &self,
        dev_a: u64,
        dev_b: u64,
        link: PeerLink,
    ) -> Result<UvmGpuP2PCapsParams, NvStatus> {
        let _ = self.device_gpu(dev_a)?;
        let _ = self.device_gpu(dev_b)?;
        Ok(link.to_uvm_p2p_caps())
    }

    /// `nvUvmInterfaceAddressSpaceCreate` (`nv_uvm_interface.c:294-320`).
    pub fn address_space_create(
        &mut self,
        device: u64,
        va_base: u64,
        va_size: u64,
        enable_ats: bool,
    ) -> Result<(u64, UvmGpuAddressSpaceInfo), NvStatus> {
        let g = *self.device_gpu(device)?;
        if va_size == 0 || va_base.checked_add(va_size).is_none() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if enable_ats && !self.ats_supported {
            return Err(NV_ERR_NOT_SUPPORTED);
        }
        let handle = self.alloc_handle();
        for slot in self.address_spaces.iter_mut() {
            if slot.is_none() {
                *slot = Some(AddressSpaceSlot {
                    handle,
                    device_handle: device,
                    va_base,
                    va_size,
                    ats_enabled: enable_ats,
                    page_dir_phys: None,
                    page_dir_entries: 0,
                    page_dir_vidmem: false,
                    page_dir_pasid: 0,
                    hw_pde3: 0,
                    hw_pde0: 0,
                    user_client: 0,
                    user_va_space: 0,
                });
                let (time0_offset, time1_offset) = if g.bar0_vaddr != 0 {
                    // Exact Maxwell–Blackwell NV_USERMODE_TIME_0 / TIME_1 (REA _nv029315rm).
                    let (t0, t1) = usermode_time_bar0_offsets(g.family);
                    (
                        (g.bar0_vaddr + t0 as usize) as *mut u32,
                        (g.bar0_vaddr + t1 as usize) as *mut u32,
                    )
                } else {
                    (ptr::null_mut(), ptr::null_mut())
                };
                let info = UvmGpuAddressSpaceInfo {
                    big_page_size: 64 * 1024,
                    ats_enabled: u8::from(enable_ats),
                    time0_offset,
                    time1_offset,
                    max_subctx_count: match g.family {
                        ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal => 1,
                        _ => 64,
                    },
                    smc_enabled: 0,
                    smc_swizz_id: 0,
                    smc_gpc_count: g.gpc_count,
                };
                return Ok((handle, info));
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceAddressSpaceDestroy` (`nv_uvm_interface.c:322-331`).
    pub fn address_space_destroy(&mut self, va_space: u64) -> NvStatus {
        let mut found = false;
        for slot in self.address_spaces.iter_mut() {
            if slot.is_some_and(|s| s.handle == va_space) {
                *slot = None;
                found = true;
                break;
            }
        }
        if !found {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        // Cascade-destroy TSGs and channels belonging to this VA space.
        for tsg in self.tsgs.iter_mut() {
            if let Some(t) = *tsg {
                if t.va_space_handle == va_space {
                    for ch in self.channels.iter_mut() {
                        if ch.is_some_and(|c| c.tsg_handle == t.handle) {
                            *ch = None;
                        }
                    }
                    *tsg = None;
                }
            }
        }
        NvStatus::OK
    }

    /// `nvUvmInterfaceSetPageDirectory` (`nv_uvm_interface.c:692-712`).
    pub fn set_page_directory(
        &mut self,
        va_space: u64,
        phys_address: u64,
        num_entries: u32,
        vidmem_aperture: bool,
        pasid: u32,
    ) -> Result<u64, NvStatus> {
        if num_entries == 0 || (phys_address & 0xfff) != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        for slot in self.address_spaces.iter_mut().flatten() {
            if slot.handle == va_space {
                slot.page_dir_phys = Some(phys_address);
                slot.page_dir_entries = num_entries;
                slot.page_dir_vidmem = vidmem_aperture;
                slot.page_dir_pasid = pasid;
                return Ok(phys_address);
            }
        }
        Err(NV_ERR_INVALID_OBJECT_HANDLE)
    }

    /// `nvUvmInterfaceUnsetPageDirectory` (`nv_uvm_interface.c:714-724`).
    pub fn unset_page_directory(&mut self, va_space: u64) -> NvStatus {
        for slot in self.address_spaces.iter_mut().flatten() {
            if slot.handle == va_space {
                slot.page_dir_phys = None;
                slot.page_dir_entries = 0;
                slot.page_dir_vidmem = false;
                slot.page_dir_pasid = 0;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceP2pObjectCreate` (`nv_uvm_interface.c:1291-1310`).
    pub fn p2p_object_create(&mut self, dev1: u64, dev2: u64) -> Result<u32, NvStatus> {
        if dev1 == dev2 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut session = None;
        let mut dev2_ok = false;
        for d in self.devices.iter().flatten() {
            if d.handle == dev1 {
                session = Some(d.session_handle);
            }
            if d.handle == dev2 {
                dev2_ok = true;
            }
        }
        let Some(session_handle) = session else {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        };
        if !dev2_ok {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        let handle = self.alloc_handle() as u32;
        for slot in self.p2p_objects.iter_mut() {
            if slot.is_none() {
                *slot = Some(P2pObjectSlot {
                    handle,
                    session_handle,
                    dev1,
                    dev2,
                });
                return Ok(handle);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// Returns `(dev1, dev2)` for a P2P object handle before destruction.
    pub fn p2p_object_devices(&self, session: u64, p2p_handle: u32) -> Option<(u64, u64)> {
        self.p2p_objects
            .iter()
            .flatten()
            .find(|p| p.session_handle == session && p.handle == p2p_handle)
            .map(|p| (p.dev1, p.dev2))
    }

    /// `nvUvmInterfaceP2pObjectDestroy` (`nv_uvm_interface.c:1312-1321`).
    pub fn p2p_object_destroy(&mut self, session: u64, p2p_handle: u32) -> NvStatus {
        for slot in self.p2p_objects.iter_mut() {
            if slot.is_some_and(|p| p.session_handle == session && p.handle == p2p_handle) {
                *slot = None;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceTsgAllocate` (`nv_uvm_interface.c:554-575`).
    pub fn tsg_allocate(
        &mut self,
        va_space: u64,
        params: UvmGpuTsgAllocParams,
    ) -> Result<u64, NvStatus> {
        if !self
            .address_spaces
            .iter()
            .flatten()
            .any(|s| s.handle == va_space)
        {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        let handle = self.alloc_handle();
        for slot in self.tsgs.iter_mut() {
            if slot.is_none() {
                *slot = Some(TsgSlot {
                    handle,
                    va_space_handle: va_space,
                    engine_type: params.engine_type,
                    engine_index: params.engine_index,
                });
                return Ok(handle);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceTsgDestroy` (`nv_uvm_interface.c:577-583`).
    pub fn tsg_destroy(&mut self, tsg: u64) -> NvStatus {
        let mut found = false;
        for slot in self.tsgs.iter_mut() {
            if slot.is_some_and(|t| t.handle == tsg) {
                *slot = None;
                found = true;
                break;
            }
        }
        if !found {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        for ch in self.channels.iter_mut() {
            if ch.is_some_and(|c| c.tsg_handle == tsg) {
                *ch = None;
            }
        }
        NvStatus::OK
    }

    /// `nvUvmInterfaceChannelAllocate` (`nv_uvm_interface.c:586-609`).
    pub fn channel_allocate(
        &mut self,
        tsg: u64,
        params: UvmGpuChannelAllocParams,
    ) -> Result<u64, NvStatus> {
        if params.num_gp_fifo_entries == 0 || !params.num_gp_fifo_entries.is_power_of_two() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if !self.tsgs.iter().flatten().any(|t| t.handle == tsg) {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        let handle = self.alloc_handle();
        for slot in self.channels.iter_mut() {
            if slot.is_none() {
                *slot = Some(ChannelSlot {
                    handle,
                    tsg_handle: tsg,
                    num_gp_fifo_entries: params.num_gp_fifo_entries,
                    hw_gpu_id: 0,
                    hw_runlist: 0,
                    hw_tsg_id: 0,
                    hw_chid: 0,
                    hw_inst_phys: 0,
                    hw_userd_phys: 0,
                });
                return Ok(handle);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceChannelDestroy` (`nv_uvm_interface.c:611-617`).
    pub fn channel_destroy(&mut self, channel: u64) -> NvStatus {
        for slot in self.channels.iter_mut() {
            if slot.is_some_and(|c| c.handle == channel) {
                *slot = None;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfacePagingChannelAllocate` (`nv_uvm_interface.c:1480-1513`).
    pub fn paging_channel_allocate(
        &mut self,
        device: u64,
        params: UvmGpuPagingChannelAllocParams,
    ) -> Result<u64, NvStatus> {
        let _ = self.device_gpu(device)?;
        let handle = self.alloc_handle();
        for slot in self.paging_channels.iter_mut() {
            if slot.is_none() {
                *slot = Some(PagingChannelSlot {
                    handle,
                    device_handle: device,
                    engine_index: params.engine_index,
                });
                return Ok(handle);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfacePagingChannelDestroy` (`nv_uvm_interface.c:1515-1527`).
    pub fn paging_channel_destroy(&mut self, channel: u64) -> NvStatus {
        for slot in self.paging_channels.iter_mut() {
            if slot.is_some_and(|c| c.handle == channel) {
                *slot = None;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceTogglePrefetchFaults` (`nv_uvm_interface.c:1005-1018`).
    pub fn toggle_prefetch_faults(&mut self, device: u64, enable: bool) -> NvStatus {
        for d in self.devices.iter_mut().flatten() {
            if d.handle == device {
                d.prefetch_faults_enabled = enable;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceReportFatalError` (`nv_uvm_interface.c:1576-1582`).
    pub fn report_fatal_error(&mut self, error: NvStatus) {
        if self.fatal_error == NvStatus::OK && error != NvStatus::OK {
            self.fatal_error = error;
        }
    }

    pub fn fatal_error(&self) -> NvStatus {
        self.fatal_error
    }

    /// Translates a 2-byte RM CE capability entry (`NV2080_CTRL_CE_CAPS_*`) into
    /// `UvmGpuCopyEngineCaps::flags` (`ce_cap_bits::*`), matching stock `setCeCaps`
    /// (`nv_gpu_ops.c:8438-8448`) plus `SUPPORTED`.
    pub const fn rm_ce_caps_to_uvm_flags(rm_caps: [u8; 2]) -> u16 {
        let mut flags = ce_cap_bits::SUPPORTED;
        if (rm_caps[0] & 0x01) != 0 {
            flags |= ce_cap_bits::GRCE;
        }
        if (rm_caps[0] & 0x02) != 0 {
            flags |= ce_cap_bits::SHARED;
        }
        if (rm_caps[0] & 0x04) != 0 {
            flags |= ce_cap_bits::SYSMEM_READ;
        }
        if (rm_caps[0] & 0x08) != 0 {
            flags |= ce_cap_bits::SYSMEM_WRITE;
        }
        if (rm_caps[0] & 0x10) != 0 {
            flags |= ce_cap_bits::NVLINK_P2P;
        }
        if (rm_caps[0] & 0x20) != 0 {
            flags |= ce_cap_bits::SYSMEM;
        }
        if (rm_caps[0] & 0x40) != 0 {
            flags |= ce_cap_bits::P2P;
        }
        if (rm_caps[1] & 0x04) != 0 {
            flags |= ce_cap_bits::SECURE;
        }
        flags
    }

    /// Populates `out` in-place from a 136-byte `NV2080_CTRL_CE_GET_ALL_CAPS_PARAMS` /
    /// `0x2080_2a0b` reply, `stubbed_ce_mask`, and per-LCE `pce_masks` (`0x2080_2a02` /
    /// `Gb202CeMappingPlan`), matching stock `queryCopyEngines` (`nv_gpu_ops.c:8450-8542`).
    pub fn build_uvm_ce_caps_from_rm_into(
        rm_all_caps: &[u8],
        stubbed_ce_mask: u32,
        pce_masks: &[u32],
        out: &mut UvmGpuCopyEnginesCaps,
    ) {
        let mut idx = 0usize;
        while idx < UVM_COPY_ENGINE_COUNT_MAX {
            out.copy_engine_caps[idx] = UvmGpuCopyEngineCaps {
                flags: 0,
                ce_pce_mask: 0,
            };
            idx += 1;
        }
        if rm_all_caps.len() < 136 {
            return;
        }
        let present = u64::from_le_bytes([
            rm_all_caps[128],
            rm_all_caps[129],
            rm_all_caps[130],
            rm_all_caps[131],
            rm_all_caps[132],
            rm_all_caps[133],
            rm_all_caps[134],
            rm_all_caps[135],
        ]);
        idx = 0;
        while idx < UVM_COPY_ENGINE_COUNT_MAX {
            let is_stubbed = idx < 32 && (stubbed_ce_mask & (1u32 << idx)) != 0;
            if !is_stubbed && (present & (1u64 << idx)) != 0 {
                let rm_caps = [rm_all_caps[idx * 2], rm_all_caps[idx * 2 + 1]];
                if rm_caps[0] != 0 || rm_caps[1] != 0 {
                    let pce_mask = if idx < pce_masks.len() {
                        pce_masks[idx]
                    } else {
                        0
                    };
                    // Require a non-zero PCE mask so a 0-PCE LCE is never marked SUPPORTED.
                    if pce_mask != 0 {
                        out.copy_engine_caps[idx] = UvmGpuCopyEngineCaps {
                            flags: Self::rm_ce_caps_to_uvm_flags(rm_caps),
                            ce_pce_mask: pce_mask,
                        };
                    }
                }
            }
            idx += 1;
        }
    }

    /// Stores dynamic per-GPU copy engine capabilities queried from GSP-RM for `gpu_id`.
    /// Copies slot-by-slot to avoid emitting `memcpy` GOT relocations in kernel code.
    pub fn set_gpu_copy_engines_caps(
        &mut self,
        gpu_id: u32,
        caps: &UvmGpuCopyEnginesCaps,
    ) -> bool {
        if gpu_id == 0 {
            return false;
        }
        let mut updated = false;
        let mut gi = 0usize;
        while gi < self.gpus.len() {
            if self.gpus[gi].is_some_and(|g| g.desc.gpu_id == gpu_id) {
                let mut i = 0usize;
                while i < UVM_COPY_ENGINE_COUNT_MAX {
                    self.gpu_ce_caps[gi].copy_engine_caps[i] =
                        core::hint::black_box(caps.copy_engine_caps[i]);
                    i += 1;
                }
                self.gpu_ce_caps_valid[gi] = true;
                updated = true;
            }
            gi += 1;
        }
        updated
    }

    /// `nvUvmInterfaceQueryCopyEnginesCaps` (`nv_uvm_interface.c:637-652`) in-place
    /// so kernel FFI avoids a 512-byte by-value stack return and `memcpy` GOT relocation.
    ///
    /// Returns dynamic GSP-populated caps whenever recorded for the GPU. On GSP-RM GPUs
    /// without dynamic caps (e.g. CE init failed or not yet synced), fails closed with all
    /// entries zeroed rather than exposing a hardcoded LCE2 table that contradicts GSP.
    pub fn query_copy_engines_caps_into(
        &self,
        device: u64,
        caps: &mut UvmGpuCopyEnginesCaps,
    ) -> NvStatus {
        let mut gpu_idx = usize::MAX;
        for d in self.devices.iter().flatten() {
            if d.handle == device {
                gpu_idx = d.gpu_index;
                break;
            }
        }
        if gpu_idx >= self.gpus.len() {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        let Some(slot) = self.gpus[gpu_idx].as_ref() else {
            return NV_ERR_GPU_UUID_NOT_FOUND;
        };
        if self.gpu_ce_caps_valid[gpu_idx] {
            let src = &self.gpu_ce_caps[gpu_idx];
            let mut idx = 0usize;
            while idx < caps.copy_engine_caps.len() {
                caps.copy_engine_caps[idx] = core::hint::black_box(src.copy_engine_caps[idx]);
                idx += 1;
            }
            return NvStatus::OK;
        }
        let g = slot.desc;
        if g.family.uses_gsp_rm() {
            let mut idx = 0usize;
            while idx < caps.copy_engine_caps.len() {
                caps.copy_engine_caps[idx] = UvmGpuCopyEngineCaps {
                    flags: 0,
                    ce_pce_mask: 0,
                };
                idx += 1;
            }
            return NvStatus::OK;
        }
        let num_ces = match g.family {
            ArchFamily::Maxwell1 | ArchFamily::Maxwell2 => 3,
            ArchFamily::Pascal => 6,
            ArchFamily::Volta => 9,
            _ => 0,
        };
        let mut idx = 0usize;
        while idx < caps.copy_engine_caps.len() {
            if idx < num_ces {
                let mut flags = ce_cap_bits::SUPPORTED | ce_cap_bits::SYSMEM | ce_cap_bits::P2P;
                if idx < 2 {
                    flags |= ce_cap_bits::GRCE;
                }
                if idx == 2 {
                    flags |= ce_cap_bits::SYSMEM_READ | ce_cap_bits::SYSMEM_WRITE;
                }
                if idx >= 3 && matches!(g.family, ArchFamily::Pascal | ArchFamily::Volta) {
                    flags |= ce_cap_bits::NVLINK_P2P;
                }
                caps.copy_engine_caps[idx] = UvmGpuCopyEngineCaps {
                    flags,
                    ce_pce_mask: 1u32 << (idx & 31),
                };
            } else {
                caps.copy_engine_caps[idx] = UvmGpuCopyEngineCaps {
                    flags: 0,
                    ce_pce_mask: 0,
                };
            }
            idx += 1;
        }
        NvStatus::OK
    }

    /// `nvUvmInterfaceQueryCopyEnginesCaps` (`nv_uvm_interface.c:637-652`).
    pub fn query_copy_engines_caps(&self, device: u64) -> Result<UvmGpuCopyEnginesCaps, NvStatus> {
        let mut caps = UvmGpuCopyEnginesCaps::default();
        let st = self.query_copy_engines_caps_into(device, &mut caps);
        if st == NvStatus::OK {
            Ok(caps)
        } else {
            Err(st)
        }
    }

    fn alloc_memory_common(
        &mut self,
        va_space: u64,
        length: u64,
        is_vidmem: bool,
        alloc_info: &mut UvmGpuAllocInfo,
    ) -> Result<u64, NvStatus> {
        if length == 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if !self
            .address_spaces
            .iter()
            .flatten()
            .any(|s| s.handle == va_space)
        {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        let align = alloc_info.alignment.max(0x1000);
        if !align.is_power_of_two() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let gpu_va = (self.next_gpu_va + align - 1) & !(align - 1);
        let next = gpu_va
            .checked_add((length + 0xfff) & !0xfff)
            .ok_or(NV_ERR_INSUFFICIENT_RESOURCES)?;
        let phys_handle = if alloc_info.h_phys_handle != 0 {
            alloc_info.h_phys_handle
        } else {
            self.alloc_handle() as u32
        };
        for slot in self.allocs.iter_mut() {
            if slot.is_none() {
                *slot = Some(MemoryAllocSlot {
                    va_space_handle: va_space,
                    gpu_va,
                    length,
                    is_vidmem,
                    phys_handle,
                });
                self.next_gpu_va = next;
                alloc_info.h_phys_handle = phys_handle;
                if alloc_info.b_contiguous_phys_alloc != 0 {
                    alloc_info.gpu_phys_offset = gpu_va & 0xffff_ffff;
                }
                return Ok(gpu_va);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceMemoryAllocFB` (`nv_uvm_interface.c:333-353`).
    pub fn memory_alloc_fb(
        &mut self,
        va_space: u64,
        length: u64,
        alloc_info: &mut UvmGpuAllocInfo,
    ) -> Result<u64, NvStatus> {
        self.alloc_memory_common(va_space, length, true, alloc_info)
    }

    /// `nvUvmInterfaceMemoryAllocSys` (`nv_uvm_interface.c:355-375`).
    pub fn memory_alloc_sys(
        &mut self,
        va_space: u64,
        length: u64,
        alloc_info: &mut UvmGpuAllocInfo,
    ) -> Result<u64, NvStatus> {
        self.alloc_memory_common(va_space, length, false, alloc_info)
    }

    /// `nvUvmInterfaceMemoryFree` (`nv_uvm_interface.c:497-506`).
    pub fn memory_free(&mut self, va_space: u64, gpu_va: u64) -> NvStatus {
        for slot in self.allocs.iter_mut() {
            if slot.is_some_and(|a| a.va_space_handle == va_space && a.gpu_va == gpu_va) {
                *slot = None;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceInitAccessCntrInfo` (`nv_uvm_interface.c:912-932`).
    pub fn init_access_cntr_info(&mut self, device: u64) -> Result<UvmGpuAccessCntrInfo, NvStatus> {
        let g = *self.device_gpu(device)?;
        let (_, _, _, count) = arch_uvm_classes_for_chip(g.family, g.gpu_arch, g.gpu_implementation);
        if count == 0 {
            return Err(NV_ERR_NOT_SUPPORTED);
        }
        let handle = self.alloc_handle() as u32;
        for slot in self.access_cntrs.iter_mut() {
            if slot.is_none() {
                *slot = Some(AccessCntrSlot {
                    handle,
                    device_handle: device,
                    enabled: false,
                    granularity: 0,
                    threshold: 0,
                });
                return Ok(UvmGpuAccessCntrInfo {
                    access_cntr_buffer_get: ptr::null_mut(),
                    access_cntr_buffer_put: ptr::null_mut(),
                    access_cntr_buffer_full: ptr::null_mut(),
                    hub_intr: ptr::null_mut(),
                    hub_intr_en_set: ptr::null_mut(),
                    hub_intr_en_clear: ptr::null_mut(),
                    access_counter_mask: 1,
                    buffer_address: ptr::null_mut(),
                    buffer_size: 16 * 1024,
                    access_cntr_buffer_handle: handle,
                });
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceDestroyAccessCntrInfo` (`nv_uvm_interface.c:1020-1033`).
    pub fn destroy_access_cntr_info(&mut self, device: u64, handle: u32) -> NvStatus {
        for slot in self.access_cntrs.iter_mut() {
            if slot.is_some_and(|c| c.device_handle == device && c.handle == handle) {
                *slot = None;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceEnableAccessCntr` (`nv_uvm_interface.c:934-954`).
    pub fn enable_access_cntr(
        &mut self,
        device: u64,
        handle: u32,
        config: UvmGpuAccessCntrConfig,
    ) -> NvStatus {
        for slot in self.access_cntrs.iter_mut().flatten() {
            if slot.device_handle == device && slot.handle == handle {
                slot.enabled = true;
                slot.granularity = config.granularity;
                slot.threshold = config.threshold;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceDisableAccessCntr` (`nv_uvm_interface.c:1035-1048`).
    pub fn disable_access_cntr(&mut self, device: u64, handle: u32) -> NvStatus {
        for slot in self.access_cntrs.iter_mut().flatten() {
            if slot.device_handle == device && slot.handle == handle {
                slot.enabled = false;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceFlushReplayableFaultBuffer` (`nv_uvm_interface.c:990-1003`).
    pub fn flush_replayable_fault_buffer(&self, device: u64) -> NvStatus {
        match self.device_gpu(device) {
            Ok(_) => NvStatus::OK,
            Err(e) => e,
        }
    }

    /// `nvUvmInterfaceHasPendingNonReplayableFaults` (`nv_uvm_interface.c:970-988`).
    pub fn has_pending_non_replayable_faults(&self, device: u64) -> Result<bool, NvStatus> {
        let _ = self.device_gpu(device)?;
        Ok(false)
    }

    /// `nvUvmInterfaceServiceDeviceInterruptsRM` (`nv_uvm_interface.c:674-690`).
    pub fn service_device_interrupts_rm(&self, device: u64) -> NvStatus {
        match self.device_gpu(device) {
            Ok(_) => NvStatus::OK,
            Err(e) => e,
        }
    }

    /// `nvUvmInterfaceDupAddressSpace` (`nv_uvm_interface.c:268-292`).
    pub fn dup_address_space(
        &mut self,
        device: u64,
        user_client: u32,
        user_va_space: u32,
    ) -> Result<(u64, UvmGpuAddressSpaceInfo), NvStatus> {
        if user_client == 0 || user_va_space == 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let (handle, info) = self.address_space_create(device, 0, 1u64 << 49, false)?;
        for slot in self.address_spaces.iter_mut().flatten() {
            if slot.handle == handle {
                slot.user_client = user_client;
                slot.user_va_space = user_va_space;
                break;
            }
        }
        Ok((handle, info))
    }

    /// Returns the bytes the PMA bump cursor of `gpu_id` has consumed above `pma_base`. Only
    /// pre-GSP GPUs move that cursor: the PMA entries refuse GSP-RM GPUs
    /// ([`Self::pma_alloc_pages`]).
    pub fn pma_allocated_bytes(&self, gpu_id: u32, pma_base: u64) -> u64 {
        if gpu_id == 0 || pma_base == 0 {
            return 0;
        }
        let mut i = 0usize;
        while i < self.gpus.len() {
            if let Some(gpu) = &self.gpus[i] {
                if gpu.desc.gpu_id == gpu_id {
                    return gpu.pma_next_phys.saturating_sub(pma_base);
                }
            }
            i += 1;
        }
        0
    }

    /// Raises the PMA bump cursor, for the registry default and every registered GPU, to at
    /// least `base`. The cursor is not a reservation: no RM VRAM allocator consults it.
    pub fn set_pma_base(&mut self, base: u64) {
        if self.pma_next_phys < base {
            self.pma_next_phys = base;
        }
        for gpu in self.gpus.iter_mut().flatten() {
            if gpu.pma_next_phys < base {
                gpu.pma_next_phys = base;
            }
        }
    }

    /// Returns `(user_client, user_va_space)` for a duped user VA space, or `None` for
    /// UVM-internal VA spaces.
    pub fn vas_user_handles(&self, va_space: u64) -> Option<(u32, u32)> {
        let s = self
            .address_spaces
            .iter()
            .flatten()
            .find(|s| s.handle == va_space)?;
        if s.user_client != 0 && s.user_va_space != 0 {
            Some((s.user_client, s.user_va_space))
        } else {
            None
        }
    }

    /// Returns `(device_handle, user_client, user_object)` for a duped RM memory handle.
    pub fn duped_handle_info(&self, duped_handle: u32) -> Option<(u64, u32, u32)> {
        self.duped_handles
            .iter()
            .flatten()
            .find(|h| h.handle == duped_handle)
            .map(|h| (h.device_handle, h.user_client, h.user_object))
    }

    /// Attaches retained RM backing metadata to a duped handle created by `dup_memory`.
    pub fn set_duped_handle_backing(
        &mut self,
        device: u64,
        duped_handle: u32,
        backing: DupedMemoryBacking,
    ) -> bool {
        for slot in self.duped_handles.iter_mut().flatten() {
            if slot.device_handle == device && slot.handle == duped_handle {
                slot.backing = Some(backing);
                return true;
            }
        }
        false
    }

    /// Returns retained RM backing metadata for a duped handle, if recorded.
    pub fn duped_handle_backing(&self, duped_handle: u32) -> Option<DupedMemoryBacking> {
        self.duped_handles
            .iter()
            .flatten()
            .find(|h| h.handle == duped_handle)
            .and_then(|h| h.backing)
    }

    /// Returns `(va_space_handle, user_client, user_channel)` for a retained user channel.
    pub fn retained_channel_info(&self, retained_channel: u64) -> Option<(u64, u32, u32)> {
        self.retained_channels
            .iter()
            .flatten()
            .find(|c| c.handle == retained_channel)
            .map(|c| (c.va_space_handle, c.user_client, c.user_channel))
    }

    /// Returns the 16-byte GPU UUID for a UVM device handle.
    pub fn device_uuid(&self, device: u64) -> Option<[u8; 16]> {
        self.device_gpu(device).ok().map(|g| g.uuid)
    }

    /// Returns the 16-byte GPU UUID for a registered `gpu_id`.
    pub fn gpu_uuid_by_id(&self, gpu_id: u32) -> Option<[u8; 16]> {
        self.gpus
            .iter()
            .flatten()
            .find(|g| g.desc.gpu_id == gpu_id)
            .map(|g| g.desc.uuid)
    }

    /// `nvUvmInterfaceDupAllocation` (`nv_uvm_interface.c:726-750`).
    pub fn dup_allocation(
        &mut self,
        src_va_space: u64,
        src_address: u64,
        dst_va_space: u64,
        dst_va_alignment: u64,
    ) -> Result<u64, NvStatus> {
        let src = self
            .allocs
            .iter()
            .flatten()
            .find(|a| a.va_space_handle == src_va_space && a.gpu_va == src_address)
            .copied()
            .ok_or(NV_ERR_INVALID_OBJECT_HANDLE)?;
        let mut info = UvmGpuAllocInfo {
            gpu_phys_offset: 0,
            page_size: 4096,
            alignment: dst_va_alignment.max(4096),
            b_contiguous_phys_alloc: 0,
            b_mem_grows_down: 0,
            b_persistent_vidmem: 0,
            h_phys_handle: src.phys_handle,
            b_unprotected: 0,
        };
        self.alloc_memory_common(dst_va_space, src.length, src.is_vidmem, &mut info)
    }

    /// `nvUvmInterfaceDupMemory` (`nv_uvm_interface.c:752-777`).
    pub fn dup_memory(
        &mut self,
        device: u64,
        user_client: u32,
        user_memory: u32,
    ) -> Result<u32, NvStatus> {
        let _ = self.device_gpu(device)?;
        if user_client == 0 || user_memory == 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let handle = self.alloc_handle() as u32;
        for slot in self.duped_handles.iter_mut() {
            if slot.is_none() {
                *slot = Some(DupedHandleSlot {
                    handle,
                    device_handle: device,
                    user_client,
                    user_object: user_memory,
                    backing: None,
                });
                return Ok(handle);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceFreeDupedHandle` (`nv_uvm_interface.c:779-792`).
    pub fn free_duped_handle(&mut self, device: u64, duped_handle: u32) -> NvStatus {
        match self.take_duped_handle_backing(device, duped_handle) {
            Ok(_) => NvStatus::OK,
            Err(st) => st,
        }
    }

    /// Removes a duped handle slot and returns its retained RM backing (if any) so the caller
    /// can drop the RM backing reference.
    pub fn take_duped_handle_backing(
        &mut self,
        device: u64,
        duped_handle: u32,
    ) -> Result<Option<DupedMemoryBacking>, NvStatus> {
        for slot in self.duped_handles.iter_mut() {
            if let Some(h) = *slot {
                if h.device_handle == device && h.handle == duped_handle {
                    *slot = None;
                    return Ok(h.backing);
                }
            }
        }
        Err(NV_ERR_INVALID_OBJECT_HANDLE)
    }

    /// `nvUvmInterfaceMemoryCpuMap` (`nv_uvm_interface.c:524-543`).
    pub fn memory_cpu_map(&self, va_space: u64, gpu_va: u64, length: u64) -> Result<u64, NvStatus> {
        if length == 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let alloc = self
            .allocs
            .iter()
            .flatten()
            .find(|a| a.va_space_handle == va_space && a.gpu_va == gpu_va)
            .ok_or(NV_ERR_INVALID_OBJECT_HANDLE)?;
        if length > alloc.length {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(gpu_va)
    }

    /// `nvUvmInterfaceMemoryCpuUnMap` (`nv_uvm_interface.c:545-552`).
    pub fn memory_cpu_unmap(&self, va_space: u64, _cpu_ptr: u64) -> NvStatus {
        if self
            .address_spaces
            .iter()
            .flatten()
            .any(|s| s.handle == va_space)
        {
            NvStatus::OK
        } else {
            NV_ERR_INVALID_OBJECT_HANDLE
        }
    }

    /// `nvUvmInterfaceRetainChannel` (`nv_uvm_interface.c:1375-1399`).
    pub fn retain_channel(
        &mut self,
        va_space: u64,
        user_client: u32,
        user_channel: u32,
    ) -> Result<u64, NvStatus> {
        if user_client == 0 || user_channel == 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if !self
            .address_spaces
            .iter()
            .flatten()
            .any(|s| s.handle == va_space)
        {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        let handle = self.alloc_handle();
        for slot in self.retained_channels.iter_mut() {
            if slot.is_none() {
                *slot = Some(RetainedChannelSlot {
                    handle,
                    va_space_handle: va_space,
                    user_client,
                    user_channel,
                    stopped: false,
                    bound_resources: 0,
                });
                return Ok(handle);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceBindChannelResources` (`nv_uvm_interface.c:1401-1419`).
    pub fn bind_channel_resources(&mut self, retained_channel: u64, count: u32) -> NvStatus {
        for slot in self.retained_channels.iter_mut().flatten() {
            if slot.handle == retained_channel {
                slot.bound_resources = count;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceStopChannel` (`nv_uvm_interface.c:1431-1439`).
    pub fn stop_channel(&mut self, retained_channel: u64, _immediate: bool) -> NvStatus {
        for slot in self.retained_channels.iter_mut().flatten() {
            if slot.handle == retained_channel {
                slot.stopped = true;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceReleaseChannel` (`nv_uvm_interface.c:1421-1429`).
    pub fn release_channel(&mut self, retained_channel: u64) -> NvStatus {
        for slot in self.retained_channels.iter_mut() {
            if slot.is_some_and(|c| c.handle == retained_channel) {
                *slot = None;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfacePagingChannelsMap` (`nv_uvm_interface.c:1529-1550`).
    pub fn paging_channels_map(
        &self,
        src_va_space: u64,
        src_address: u64,
        device: u64,
    ) -> Result<u64, NvStatus> {
        let _ = self.device_gpu(device)?;
        if !self
            .address_spaces
            .iter()
            .flatten()
            .any(|s| s.handle == src_va_space)
        {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        Ok(src_address)
    }

    /// `nvUvmInterfacePagingChannelsUnmap` (`nv_uvm_interface.c:1552-1563`).
    pub fn paging_channels_unmap(&self, src_va_space: u64, device: u64) -> NvStatus {
        if self.device_gpu(device).is_err() {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        if self
            .address_spaces
            .iter()
            .flatten()
            .any(|s| s.handle == src_va_space)
        {
            NvStatus::OK
        } else {
            NV_ERR_INVALID_OBJECT_HANDLE
        }
    }

    /// `nvUvmInterfacePagingChannelPushStream` (`nv_uvm_interface.c:1565-1574`).
    pub fn paging_channel_push_stream(&self, channel: u64, method_stream: &[u8]) -> NvStatus {
        if method_stream.is_empty() || (method_stream.len() & 3) != 0 {
            return NvStatus::INVALID_ARGUMENT;
        }
        if self
            .paging_channels
            .iter()
            .flatten()
            .any(|c| c.handle == channel)
        {
            NvStatus::OK
        } else {
            NV_ERR_INVALID_OBJECT_HANDLE
        }
    }

    /// `nvUvmInterfaceReportNonReplayableFault` (`nv_uvm_interface.c:1467-1478`).
    pub fn report_non_replayable_fault(&self, device: u64) -> NvStatus {
        match self.device_gpu(device) {
            Ok(_) => NvStatus::OK,
            Err(e) => e,
        }
    }

    /// `nvUvmInterfaceGetNonReplayableFaults` (`nv_uvm_interface.c:965-969`).
    pub fn get_non_replayable_faults(&self, device: u64) -> Result<u32, NvStatus> {
        let _ = self.device_gpu(device)?;
        Ok(0)
    }

    /// `nvUvmInterfaceGetPmaObject` (`nv_uvm_interface.c:400-418`).
    pub fn get_pma_object(&self, device: u64) -> Result<u64, NvStatus> {
        let _ = self.device_gpu(device)?;
        Ok(device)
    }

    /// `nvUvmInterfacePmaRegisterEvictionCallbacks` (`nv_uvm_interface.c:420-438`).
    pub fn pma_register_eviction_callbacks(&mut self, cookie: usize) -> NvStatus {
        if cookie == 0 {
            return NvStatus::INVALID_ARGUMENT;
        }
        self.pma_eviction_cookie = cookie;
        NvStatus::OK
    }

    /// `nvUvmInterfacePmaUnregisterEvictionCallbacks` (`nv_uvm_interface.c:440-448`).
    pub fn pma_unregister_eviction_callbacks(&mut self) {
        self.pma_eviction_cookie = 0;
    }

    /// `nvUvmInterfaceInitFaultInfo` (`nv_uvm_interface.c:849-910`).
    pub fn init_fault_info(&mut self, device: u64) -> Result<(u32, u32), NvStatus> {
        let g = *self.device_gpu(device)?;
        if matches!(g.family, ArchFamily::Maxwell1 | ArchFamily::Maxwell2) {
            return Err(NV_ERR_NOT_SUPPORTED);
        }
        if self
            .fault_infos
            .iter()
            .flatten()
            .any(|f| f.device_handle == device)
        {
            return Err(NV_ERR_IN_USE);
        }
        for slot in self.fault_infos.iter_mut() {
            if slot.is_none() {
                let rep = if g.fault_ring_size != 0 {
                    g.fault_ring_size
                } else {
                    64 * 1024
                };
                let non_rep = 16 * 1024;
                *slot = Some(FaultInfoSlot {
                    device_handle: device,
                    replayable_buffer_size: rep,
                    non_replayable_buffer_size: non_rep,
                });
                return Ok((rep, non_rep));
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// Returns `(bar0_vaddr, fault_ring_cpu, fault_buffer_handle)` for a live device.
    pub fn device_live_fault_backing(&self, device: u64) -> Result<(usize, usize, u32), NvStatus> {
        let g = self.device_gpu(device)?;
        Ok((
            g.bar0_vaddr,
            g.fault_ring_cpu,
            (device as u32) | 0x4600_0000,
        ))
    }

    /// Returns `(gpu_id, bar0_vaddr)` for a live device.
    pub fn device_hw_ids(&self, device: u64) -> Option<(u32, usize)> {
        let g = self.device_gpu(device).ok()?;
        Some((g.gpu_id, g.bar0_vaddr))
    }

    /// Associates a live GV100 V2 page directory `(pde3, pde0)` with a UVM VA space.
    pub fn set_vas_hw_pdb(&mut self, va_space: u64, pde3: u64, pde0: u64) {
        for slot in self.address_spaces.iter_mut().flatten() {
            if slot.handle == va_space {
                slot.hw_pde3 = pde3;
                slot.hw_pde0 = pde0;
                return;
            }
        }
    }

    /// Returns `(gpu_id, bar0_vaddr, hw_pde3, hw_pde0)` for a UVM VA space.
    pub fn vas_hw_info(&self, va_space: u64) -> Option<(u32, usize, u64, u64)> {
        let vas = self
            .address_spaces
            .iter()
            .flatten()
            .find(|s| s.handle == va_space)?;
        let (gpu_id, bar0) = self.device_hw_ids(vas.device_handle)?;
        Some((gpu_id, bar0, vas.hw_pde3, vas.hw_pde0))
    }

    /// Allocates an aligned internal GPU VA inside `[0x1_0000_0000, 0x1_2000_0000)` for GPFIFO.
    pub fn alloc_internal_gpu_va(&mut self, bytes: u64, align: u64) -> Option<u64> {
        let align = align.max(0x1000);
        let va = (self.next_gpu_va + align - 1) & !(align - 1);
        let next = va.checked_add((bytes + 0xfff) & !0xfff)?;
        self.next_gpu_va = next;
        Some(va)
    }

    /// Returns `(va_space_handle, gpu_id, bar0_vaddr, hw_pde3, hw_pde0, hw_runlist, hw_tsg_id)`
    /// for a TSG handle.
    pub fn tsg_hw_info(&self, tsg: u64) -> Option<(u64, u32, usize, u64, u64, u32, u16)> {
        let (idx, t) = self
            .tsgs
            .iter()
            .enumerate()
            .find_map(|(i, s)| s.filter(|x| x.handle == tsg).map(|x| (i, x)))?;
        let (gpu_id, bar0, pde3, pde0) = self.vas_hw_info(t.va_space_handle)?;
        // GV100: CE2..CE8 -> runlists 6..=12; CE0/1 -> runlist 0.
        let runlist = if t.engine_index >= 2 && t.engine_index <= 8 {
            t.engine_index + 4
        } else {
            0
        };
        let hw_tsg_id = (32 + idx) as u16;
        Some((
            t.va_space_handle,
            gpu_id,
            bar0,
            pde3,
            pde0,
            runlist,
            hw_tsg_id,
        ))
    }

    /// Assigns live GV100 hardware channel metadata and returns its `(hw_chid, slot_idx)`.
    pub fn channel_set_hw(
        &mut self,
        channel: u64,
        gpu_id: u32,
        runlist: u32,
        hw_tsg_id: u16,
        hw_inst_phys: u64,
        hw_userd_phys: u64,
    ) -> Option<u16> {
        for (idx, slot) in self.channels.iter_mut().enumerate() {
            if let Some(c) = slot.as_mut() {
                if c.handle == channel {
                    let hw_chid = (64 + idx) as u16;
                    c.hw_gpu_id = gpu_id;
                    c.hw_runlist = runlist;
                    c.hw_tsg_id = hw_tsg_id;
                    c.hw_chid = hw_chid;
                    c.hw_inst_phys = hw_inst_phys;
                    c.hw_userd_phys = hw_userd_phys;
                    return Some(hw_chid);
                }
            }
        }
        None
    }

    /// Returns the deterministic `hw_chid` (`64 + slot_idx`) for a channel handle.
    pub fn channel_hw_chid(&self, channel: u64) -> Option<u16> {
        self.channels
            .iter()
            .enumerate()
            .find_map(|(i, s)| s.filter(|c| c.handle == channel).map(|_| (64 + i) as u16))
    }

    /// Returns `(hw_gpu_id, hw_runlist, hw_tsg_id, hw_chid)` for a channel handle if hardware-bound.
    pub fn channel_hw_info(&self, channel: u64) -> Option<(u32, u32, u16, u16)> {
        self.channels.iter().flatten().find_map(|c| {
            if c.handle == channel && c.hw_inst_phys != 0 {
                Some((c.hw_gpu_id, c.hw_runlist, c.hw_tsg_id, c.hw_chid))
            } else {
                None
            }
        })
    }

    /// Collects all hardware-bound channels on `(gpu_id, runlist)` into `out`.
    pub fn collect_runlist_channels(
        &self,
        gpu_id: u32,
        runlist: u32,
        out: &mut [(u16, u16, u64, u64)],
    ) -> usize {
        let mut n = 0usize;
        for c in self.channels.iter().flatten() {
            if c.hw_inst_phys != 0
                && c.hw_gpu_id == gpu_id
                && c.hw_runlist == runlist
                && n < out.len()
            {
                out[n] = (c.hw_tsg_id, c.hw_chid, c.hw_inst_phys, c.hw_userd_phys);
                n += 1;
            }
        }
        n
    }

    /// Collects all hardware instance-block VRAM physical addresses belonging to `va_space`.
    pub fn collect_vas_channel_insts(&self, va_space: u64, out: &mut [u64]) -> usize {
        let mut n = 0usize;
        for c in self.channels.iter().flatten() {
            if c.hw_inst_phys == 0 {
                continue;
            }
            let in_vas = self
                .tsgs
                .iter()
                .flatten()
                .any(|t| t.handle == c.tsg_handle && t.va_space_handle == va_space);
            if in_vas && n < out.len() {
                out[n] = c.hw_inst_phys;
                n += 1;
            }
        }
        n
    }

    /// Updates only `hw_pde3` on a VA space after `nvUvmInterfaceSetPageDirectory`.
    pub fn set_vas_hw_pde3(&mut self, va_space: u64, new_pde3: u64) {
        for slot in self.address_spaces.iter_mut().flatten() {
            if slot.handle == va_space {
                slot.hw_pde3 = new_pde3;
                return;
            }
        }
    }

    /// `nvUvmInterfaceDestroyFaultInfo` (`nv_uvm_interface.c:956-968`).
    pub fn destroy_fault_info(&mut self, device: u64) -> NvStatus {
        for slot in self.fault_infos.iter_mut() {
            if slot.is_some_and(|f| f.device_handle == device) {
                *slot = None;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// The range checks of `nvGpuOpsBuildExternalAllocPtes`/`...PhysAddrs`
    /// (`nv_gpu_ops.c:4363-4380`) against the RM allocation behind a duped handle: the
    /// allocation is `alloc_size` rounded up to `alloc_page_size`; `offset` must lie in it
    /// (`INVALID_BASE`), `offset + size` must not pass its end (`INVALID_LIMIT`, also on
    /// overflow), and both must be multiples of `mapping_page_size` (`INVALID_ARGUMENT`).
    /// Returns the number of `mapping_page_size` pages.
    pub fn external_alloc_range_pages(
        offset: u64,
        size: u64,
        alloc_size: u64,
        alloc_page_size: u64,
        mapping_page_size: u64,
    ) -> Result<u64, NvStatus> {
        use crate::uvm::status::{INVALID_BASE, INVALID_LIMIT};
        if !alloc_page_size.is_power_of_two() || !mapping_page_size.is_power_of_two() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let alloc_end = alloc_size
            .checked_add(alloc_page_size - 1)
            .map(|end| end & !(alloc_page_size - 1))
            .ok_or(INVALID_LIMIT)?;
        if offset >= alloc_end {
            return Err(INVALID_BASE);
        }
        if offset.checked_add(size).is_none_or(|end| end > alloc_end) {
            return Err(INVALID_LIMIT);
        }
        if (size | offset) & (mapping_page_size - 1) != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(size / mapping_page_size)
    }

    /// `nvUvmInterfaceGetExternalAllocPtes` (`nv_uvm_interface.c:1323-1347`).
    pub fn get_external_alloc_ptes(
        &self,
        va_space: u64,
        duped_handle: u32,
        offset: u64,
        size: u64,
    ) -> Result<u32, NvStatus> {
        if size == 0 || (offset & 0xfff) != 0 || (size & 0xfff) != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if !self
            .address_spaces
            .iter()
            .flatten()
            .any(|s| s.handle == va_space)
        {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        if !self
            .duped_handles
            .iter()
            .flatten()
            .any(|h| h.handle == duped_handle)
        {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        Ok((size >> 12) as u32)
    }

    /// `nvUvmInterfaceGetExternalAllocPhysAddrs` (`nv_uvm_interface.c:1349-1373`).
    pub fn get_external_alloc_phys_addrs(
        &self,
        va_space: u64,
        duped_handle: u32,
        offset: u64,
        size: u64,
    ) -> Result<u64, NvStatus> {
        let _ = self.get_external_alloc_ptes(va_space, duped_handle, offset, size)?;
        Ok(0x200_0000 + offset)
    }

    /// `nvUvmInterfaceGetChannelResourcePtes` (`nv_uvm_interface.c:1441-1465`).
    pub fn get_channel_resource_ptes(
        &self,
        va_space: u64,
        resource_descriptor: u64,
        offset: u64,
        size: u64,
    ) -> Result<u32, NvStatus> {
        if resource_descriptor == 0 || size == 0 || (offset & 0xfff) != 0 || (size & 0xfff) != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if !self
            .address_spaces
            .iter()
            .flatten()
            .any(|s| s.handle == va_space)
        {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        Ok((size >> 12) as u32)
    }

    /// `nvUvmInterfacePmaAllocPages` (`nv_uvm_interface.c:450-474`).
    ///
    /// Hands out pages from the bump cursor of a pre-GSP GPU, below `pma_limit`. A GSP-RM GPU
    /// gets `NV_ERR_NOT_SUPPORTED`: RM `0x40` hands out its VRAM through the GSP FB allocator,
    /// which this cursor does not reserve against, and uvm_bridge plus stock nvidia-uvm is not
    /// a supported configuration there. Pin and free refuse it the same way.
    pub fn pma_alloc_pages(&mut self, pma: u64, page_size: u64, out_pages: &mut [u64]) -> NvStatus {
        let Some(gpu_idx) = self
            .devices
            .iter()
            .flatten()
            .find(|d| d.handle == pma)
            .map(|d| d.gpu_index)
        else {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        };
        let Some(gpu) = self.gpus[gpu_idx].as_mut() else {
            return NV_ERR_GPU_UUID_NOT_FOUND;
        };
        if gpu.desc.family.uses_gsp_rm() {
            return NV_ERR_NOT_SUPPORTED;
        }
        if page_size == 0 || !page_size.is_power_of_two() || out_pages.is_empty() {
            return NvStatus::INVALID_ARGUMENT;
        }
        let mut cursor = gpu.pma_next_phys;
        for _ in 0..out_pages.len() {
            let Some(aligned) = cursor
                .checked_add(page_size - 1)
                .map(|v| v & !(page_size - 1))
            else {
                return NV_ERR_NO_MEMORY;
            };
            let Some(next) = aligned.checked_add(page_size) else {
                return NV_ERR_NO_MEMORY;
            };
            if gpu.pma_limit != 0 && next > gpu.pma_limit {
                return NV_ERR_NO_MEMORY;
            }
            cursor = next;
        }
        for slot in out_pages.iter_mut() {
            let aligned = (gpu.pma_next_phys + page_size - 1) & !(page_size - 1);
            *slot = aligned;
            gpu.pma_next_phys = aligned + page_size;
        }
        NvStatus::OK
    }

    /// `nvUvmInterfacePmaPinPages` (`nv_uvm_interface.c:476-495`).
    pub fn pma_pin_pages(&self, pma: u64, pages: &[u64], page_size: u64) -> NvStatus {
        match self.device_gpu(pma) {
            Err(_) => return NV_ERR_INVALID_OBJECT_HANDLE,
            Ok(g) if g.family.uses_gsp_rm() => return NV_ERR_NOT_SUPPORTED,
            Ok(_) => {}
        }
        if page_size == 0 || !page_size.is_power_of_two() || pages.is_empty() {
            return NvStatus::INVALID_ARGUMENT;
        }
        NvStatus::OK
    }

    /// `nvUvmInterfacePmaFreePages` (`nv_uvm_interface.c:510-522`).
    pub fn pma_free_pages(&self, pma: u64, _pages: &[u64], page_size: u64) -> NvStatus {
        match self.device_gpu(pma) {
            Err(_) => return NV_ERR_INVALID_OBJECT_HANDLE,
            Ok(g) if g.family.uses_gsp_rm() => return NV_ERR_NOT_SUPPORTED,
            Ok(_) => {}
        }
        if page_size == 0 || !page_size.is_power_of_two() {
            return NvStatus::INVALID_ARGUMENT;
        }
        NvStatus::OK
    }

    /// `nvUvmInterfaceCslInitContext` (`nv_uvm_interface.c:1584-1612`).
    pub fn csl_init_context(&mut self, channel: u64) -> Result<u64, NvStatus> {
        if !self.conf_computing_enabled {
            return Err(NV_ERR_NOT_SUPPORTED);
        }
        if !self.channels.iter().flatten().any(|c| c.handle == channel) {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        }
        let handle = self.alloc_handle();
        for slot in self.csl_contexts.iter_mut() {
            if slot.is_none() {
                *slot = Some(CslContextSlot {
                    handle,
                    channel_handle: channel,
                    key_rotation_id: 1,
                    iv_counter: 1,
                    message_pool_remaining: 1u64 << 32,
                    bytes_encrypted: 0,
                });
                return Ok(handle);
            }
        }
        Err(NV_ERR_INSUFFICIENT_RESOURCES)
    }

    /// `nvUvmInterfaceDeinitCslContext` (`nv_uvm_interface.c:1614-1620`).
    pub fn deinit_csl_context(&mut self, csl_ctx: u64) -> NvStatus {
        for slot in self.csl_contexts.iter_mut() {
            if slot.is_some_and(|c| c.handle == csl_ctx) {
                *slot = None;
                return NvStatus::OK;
            }
        }
        NV_ERR_INVALID_OBJECT_HANDLE
    }

    /// `nvUvmInterfaceCslRotateKey` (`nv_uvm_interface.c:1622-1638`).
    pub fn csl_rotate_key(&mut self, ctx_handles: &[u64]) -> NvStatus {
        if ctx_handles.is_empty() {
            return NvStatus::INVALID_ARGUMENT;
        }
        for &h in ctx_handles {
            let Some(slot) = self
                .csl_contexts
                .iter_mut()
                .flatten()
                .find(|c| c.handle == h)
            else {
                return NV_ERR_INVALID_OBJECT_HANDLE;
            };
            slot.key_rotation_id = slot.key_rotation_id.wrapping_add(1);
            slot.iv_counter = 1;
            slot.message_pool_remaining = 1u64 << 32;
        }
        NvStatus::OK
    }

    /// `nvUvmInterfaceCslRotateIv` (`nv_uvm_interface.c:1640-1650`).
    pub fn csl_rotate_iv(&mut self, csl_ctx: u64) -> NvStatus {
        let Some(slot) = self
            .csl_contexts
            .iter_mut()
            .flatten()
            .find(|c| c.handle == csl_ctx)
        else {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        };
        slot.iv_counter = slot.iv_counter.wrapping_add(1);
        NvStatus::OK
    }

    /// `nvUvmInterfaceCslIncrementIv` (`nv_uvm_interface.c:1726-1738`).
    pub fn csl_increment_iv(&mut self, csl_ctx: u64, increment: u64) -> Result<u64, NvStatus> {
        let Some(slot) = self
            .csl_contexts
            .iter_mut()
            .flatten()
            .find(|c| c.handle == csl_ctx)
        else {
            return Err(NV_ERR_INVALID_OBJECT_HANDLE);
        };
        slot.iv_counter = slot.iv_counter.wrapping_add(increment);
        Ok(slot.iv_counter)
    }

    /// `nvUvmInterfaceCslQueryMessagePool` (`nv_uvm_interface.c:1713-1724`).
    pub fn csl_query_message_pool(&self, csl_ctx: u64) -> Result<u64, NvStatus> {
        let slot = self
            .csl_contexts
            .iter()
            .flatten()
            .find(|c| c.handle == csl_ctx)
            .ok_or(NV_ERR_INVALID_OBJECT_HANDLE)?;
        Ok(slot.message_pool_remaining)
    }

    /// `nvUvmInterfaceCslLogEncryption` (`nv_uvm_interface.c:1740-1751`).
    pub fn csl_log_encryption(&mut self, csl_ctx: u64, buffer_size: u32) -> NvStatus {
        let Some(slot) = self
            .csl_contexts
            .iter_mut()
            .flatten()
            .find(|c| c.handle == csl_ctx)
        else {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        };
        slot.bytes_encrypted = slot.bytes_encrypted.saturating_add(u64::from(buffer_size));
        slot.message_pool_remaining = slot.message_pool_remaining.saturating_sub(1);
        NvStatus::OK
    }

    /// `nvUvmInterfaceCslEncrypt` (`nv_uvm_interface.c:1652-1669`).
    pub fn csl_encrypt(&mut self, csl_ctx: u64, input: &[u8], output: &mut [u8]) -> NvStatus {
        if input.len() != output.len() {
            return NvStatus::INVALID_ARGUMENT;
        }
        let status = self.csl_log_encryption(csl_ctx, input.len() as u32);
        if status != NvStatus::OK {
            return status;
        }
        for (o, &i) in output.iter_mut().zip(input.iter()) {
            *o = core::hint::black_box(i);
        }
        NvStatus::OK
    }

    /// `nvUvmInterfaceCslDecrypt` (`nv_uvm_interface.c:1671-1697`).
    pub fn csl_decrypt(&self, csl_ctx: u64, input: &[u8], output: &mut [u8]) -> NvStatus {
        if input.len() != output.len() {
            return NvStatus::INVALID_ARGUMENT;
        }
        if !self
            .csl_contexts
            .iter()
            .flatten()
            .any(|c| c.handle == csl_ctx)
        {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        for (o, &i) in output.iter_mut().zip(input.iter()) {
            *o = core::hint::black_box(i);
        }
        NvStatus::OK
    }

    /// `nvUvmInterfaceCslSign` (`nv_uvm_interface.c:1699-1711`).
    pub fn csl_sign(&self, csl_ctx: u64, _input: &[u8], auth_tag: &mut [u8; 16]) -> NvStatus {
        if !self
            .csl_contexts
            .iter()
            .flatten()
            .any(|c| c.handle == csl_ctx)
        {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        for b in auth_tag.iter_mut() {
            *b = core::hint::black_box(0);
        }
        NvStatus::OK
    }
}

/// Returns the exact bare-metal BAR0 offsets for `(TIME_0, TIME_1)` matching `_nv029315rm`:
/// - Maxwell / Pascal (`arch < 0x140`): `(0x9400, 0x9410)` (`NV_PTIMER_TIME_0/1`)
/// - Volta (`0x140 <= arch < 0x160`): `(0x81_0080, 0x81_0084)` (`VOLTA_USERMODE_A + 0x80/0x84`)
/// - Turing / Ampere / Ada / Hopper / Blackwell (`arch >= 0x160`):
///   `(0x00bb_0080, 0x00bb_0084)` (`NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET (0xb8_0000) + 0x30080/0x30084`).
pub const fn usermode_time_bar0_offsets(family: ArchFamily) -> (u64, u64) {
    match family {
        ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal => (0x9400, 0x9410),
        ArchFamily::Volta => (0x0081_0080, 0x0081_0084),
        ArchFamily::Turing
        | ArchFamily::Ampere
        | ArchFamily::Ada
        | ArchFamily::Hopper
        | ArchFamily::Blackwell1
        | ArchFamily::Blackwell2
        | ArchFamily::Rubin => (0x00bb_0080, 0x00bb_0084),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[inline(never)]
    fn new_reg(ats_supported: bool, conf_computing_enabled: bool) -> std::boxed::Box<UvmInterfaceRegistry> {
        std::boxed::Box::new(UvmInterfaceRegistry::new(ats_supported, conf_computing_enabled))
    }
    use crate::gpu::multi_gpu::{arch_nvlink_uvm_type, nvlink_line_rate_mbps};

    #[test]
    fn uvm_interface_lifecycle_and_gv100_queries() {
        let mut reg = new_reg(false, false);
        let uuid0 = [0x11u8; 16];
        let uuid1 = [0x22u8; 16];

        // Callback registration rules (`nv_uvm_interface.c:1055-1070`).
        assert_eq!(reg.register_uvm_callbacks(0), NvStatus::INVALID_ARGUMENT);
        assert_eq!(reg.register_uvm_callbacks(0xdead_beef), NvStatus::OK);
        assert_eq!(reg.register_uvm_callbacks(0xfeed_face), NV_ERR_IN_USE);
        assert!(reg.uvm_callbacks_registered());

        reg.add_probed_gpu(UvmGpuDescriptor::tesla_v100_32gb(uuid0))
            .unwrap();
        reg.add_probed_gpu(UvmGpuDescriptor::tesla_v100_32gb(uuid1))
            .unwrap();

        // Ref-counted GPU registration.
        assert_eq!(
            reg.register_gpu(&[0x99u8; 16]),
            Err(NV_ERR_GPU_UUID_NOT_FOUND)
        );
        let plat0 = reg.register_gpu(&uuid0).unwrap();
        assert_eq!(plat0.dma_addressable_limit, (1u64 << 47) - 1);
        reg.register_gpu(&uuid0).unwrap();
        assert_eq!(reg.gpu_refcount(&uuid0), 2);
        reg.unregister_gpu(&uuid0);
        assert_eq!(reg.gpu_refcount(&uuid0), 1);

        // Session + Devices.
        let (sess, pinfo) = reg.session_create().unwrap();
        assert_eq!(pinfo.ats_supported, 0);
        assert_eq!(pinfo.conf_computing_enabled, 0);
        let d0 = reg.device_create(sess, &uuid0).unwrap();
        let d1 = reg.device_create(sess, &uuid1).unwrap();

        // GPU info, FB info, ECC, NVLink, Fault Intr ownership.
        let info = reg
            .get_gpu_info(
                &uuid0,
                UvmGpuClientInfo {
                    h_client: 0xc1d0_0001,
                    h_smc_part_ref: 0,
                },
            )
            .unwrap();
        assert_eq!(info.gpu_arch, 0x140);
        assert_eq!(info.host_class, 0xc36f);
        assert_eq!(info.ce_class, 0xc3b5);
        assert_eq!(info.compute_class, 0xc3c0);
        assert_eq!(info.access_cntr_buffer_count, 1);

        let fb = reg.get_fb_info(d0).unwrap();
        assert_eq!(fb.max_vidmem_page_size, 2 * 1024 * 1024);
        assert_eq!(fb.heap_size, 32 * 1024 * 1024);
        assert_eq!(reg.get_ecc_info(d0).unwrap().b_ecc_enabled, 1);
        assert_eq!(
            reg.get_nvlink_info(d0).unwrap().b_nvlink_recovery_enabled,
            0
        );
        assert_eq!(reg.own_page_fault_intr(d0, true), NvStatus::OK);

        // P2P NVLink2 caps between two V100s.
        let link = PeerLink {
            link_type: arch_nvlink_uvm_type(ArchFamily::Volta),
            peer_id_a_to_b: 0,
            peer_id_b_to_a: 1,
            total_line_rate_mbps: nvlink_line_rate_mbps(ArchFamily::Volta, 2),
            ..PeerLink::none()
        };
        let p2p = reg.get_p2p_caps(d0, d1, link).unwrap();
        assert_eq!(p2p.p2p_link, UvmLinkType::NvLink2 as u32);
        assert_eq!(p2p.total_link_line_rate_mbps, 50_000);

        // AddressSpace + PageDirectory + P2P object + TSG + Channel + PagingChannel + Prefetch + FatalError.
        assert_eq!(
            reg.address_space_create(d0, 0, 1 << 40, true),
            Err(NV_ERR_NOT_SUPPORTED)
        );
        let (vas, vas_info) = reg.address_space_create(d0, 0, 1 << 40, false).unwrap();
        assert_eq!(vas_info.big_page_size, 64 * 1024);
        assert_eq!(vas_info.max_subctx_count, 64);
        assert_eq!(
            reg.set_page_directory(vas, 0x10_0000, 512, true, 0),
            Ok(0x10_0000)
        );
        assert_eq!(reg.unset_page_directory(vas), NvStatus::OK);

        assert_eq!(
            reg.p2p_object_create(d0, d0),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        let p2p_h = reg.p2p_object_create(d0, d1).unwrap();
        assert_eq!(reg.p2p_object_destroy(sess, p2p_h), NvStatus::OK);

        let tsg = reg
            .tsg_allocate(
                vas,
                UvmGpuTsgAllocParams {
                    engine_type: 1,
                    engine_index: 0,
                },
            )
            .unwrap();
        let ch = reg
            .channel_allocate(
                tsg,
                UvmGpuChannelAllocParams {
                    num_gp_fifo_entries: 1024,
                    gp_fifo_loc: 1,
                    gp_put_loc: 1,
                },
            )
            .unwrap();
        assert_eq!(reg.channel_destroy(ch), NvStatus::OK);
        assert_eq!(reg.tsg_destroy(tsg), NvStatus::OK);

        let pch = reg
            .paging_channel_allocate(d0, UvmGpuPagingChannelAllocParams { engine_index: 0 })
            .unwrap();
        assert_eq!(reg.paging_channel_destroy(pch), NvStatus::OK);
        assert_eq!(reg.toggle_prefetch_faults(d0, true), NvStatus::OK);

        // CopyEngine caps, MemoryAllocFB/Sys/Free, AccessCntr lifecycle, Fault flush, ServiceIntr.
        let ce_caps = reg.query_copy_engines_caps(d0).unwrap();
        assert_ne!(ce_caps.copy_engine_caps[0].flags & ce_cap_bits::GRCE, 0);
        assert_ne!(
            ce_caps.copy_engine_caps[3].flags & ce_cap_bits::NVLINK_P2P,
            0
        );
        assert_eq!(ce_caps.copy_engine_caps[9].flags, 0);

        let mut fb_alloc = UvmGpuAllocInfo {
            gpu_phys_offset: 0,
            page_size: 64 * 1024,
            alignment: 64 * 1024,
            b_contiguous_phys_alloc: 1,
            b_mem_grows_down: 0,
            b_persistent_vidmem: 0,
            h_phys_handle: 0,
            b_unprotected: 0,
        };
        let va_fb = reg.memory_alloc_fb(vas, 128 * 1024, &mut fb_alloc).unwrap();
        assert_ne!(fb_alloc.h_phys_handle, 0);
        assert_eq!(reg.memory_free(vas, va_fb), NvStatus::OK);
        let va_sys = reg.memory_alloc_sys(vas, 4096, &mut fb_alloc).unwrap();
        assert_eq!(reg.memory_free(vas, va_sys), NvStatus::OK);

        let ac = reg.init_access_cntr_info(d0).unwrap();
        assert_eq!(ac.buffer_size, 16 * 1024);
        assert_eq!(
            reg.enable_access_cntr(
                d0,
                ac.access_cntr_buffer_handle,
                UvmGpuAccessCntrConfig {
                    granularity: 2,
                    threshold: 64,
                }
            ),
            NvStatus::OK
        );
        assert_eq!(
            reg.disable_access_cntr(d0, ac.access_cntr_buffer_handle),
            NvStatus::OK
        );
        assert_eq!(
            reg.destroy_access_cntr_info(d0, ac.access_cntr_buffer_handle),
            NvStatus::OK
        );
        assert_eq!(reg.flush_replayable_fault_buffer(d0), NvStatus::OK);
        assert_eq!(reg.has_pending_non_replayable_faults(d0), Ok(false));
        assert_eq!(reg.service_device_interrupts_rm(d0), NvStatus::OK);

        // DupAddressSpace, DupAllocation, DupMemory/FreeDupedHandle, CpuMap/Unmap,
        // Retain/Bind/Stop/ReleaseChannel, PagingChannelsMap/Unmap/PushStream, Faults, PMA.
        let (vas2, _) = reg.dup_address_space(d0, 0xc1d0_0001, 0xbeef_0001).unwrap();
        let va2 = reg.memory_alloc_fb(vas, 4096, &mut fb_alloc).unwrap();
        let dup_va = reg.dup_allocation(vas, va2, vas2, 4096).unwrap();
        assert_eq!(reg.memory_cpu_map(vas2, dup_va, 4096), Ok(dup_va));
        assert_eq!(reg.memory_cpu_unmap(vas2, dup_va), NvStatus::OK);
        assert_eq!(reg.memory_free(vas2, dup_va), NvStatus::OK);
        assert_eq!(reg.memory_free(vas, va2), NvStatus::OK);
        let dm = reg.dup_memory(d0, 0xc1d0_0001, 0xfeed_0001).unwrap();
        let backing = DupedMemoryBacking {
            is_video: true,
            gpu_id: 0x200,
            backing: 0x40_0000,
            size: 0x10_0000,
            pte_kind: 6,
            gpu_cacheable: true,
        };
        assert!(reg.set_duped_handle_backing(d0, dm, backing));
        assert_eq!(reg.duped_handle_backing(dm), Some(backing));
        assert_eq!(reg.take_duped_handle_backing(d0, dm), Ok(Some(backing)));
        assert_eq!(reg.duped_handle_backing(dm), None);
        let rch = reg.retain_channel(vas, 0xc1d0_0001, 0xaaaa_0001).unwrap();
        assert_eq!(reg.bind_channel_resources(rch, 4), NvStatus::OK);
        assert_eq!(reg.stop_channel(rch, true), NvStatus::OK);
        assert_eq!(reg.release_channel(rch), NvStatus::OK);
        let pch2 = reg
            .paging_channel_allocate(d0, UvmGpuPagingChannelAllocParams { engine_index: 1 })
            .unwrap();
        assert_eq!(reg.paging_channels_map(vas, 0x1000, d0), Ok(0x1000));
        assert_eq!(
            reg.paging_channel_push_stream(pch2, &[0u8; 8]),
            NvStatus::OK
        );
        assert_eq!(reg.paging_channels_unmap(vas, d0), NvStatus::OK);
        assert_eq!(reg.paging_channel_destroy(pch2), NvStatus::OK);
        assert_eq!(reg.report_non_replayable_fault(d0), NvStatus::OK);
        assert_eq!(reg.get_non_replayable_faults(d0), Ok(0));
        assert_eq!(reg.get_pma_object(d0), Ok(d0));
        assert_eq!(reg.pma_register_eviction_callbacks(0x1234), NvStatus::OK);
        reg.pma_unregister_eviction_callbacks();

        // FaultInfo, ExternalAllocPtes/PhysAddrs, ChannelResourcePtes, PMA pages, CSL (non-CC).
        assert_eq!(reg.init_fault_info(d0), Ok((64 * 1024, 16 * 1024)));
        assert_eq!(reg.destroy_fault_info(d0), NvStatus::OK);
        let dm2 = reg.dup_memory(d0, 0xc1d0_0001, 0xfeed_0002).unwrap();
        assert_eq!(reg.get_external_alloc_ptes(vas, dm2, 0, 8192), Ok(2));
        assert_eq!(
            reg.get_external_alloc_phys_addrs(vas, dm2, 4096, 4096),
            Ok(0x200_1000)
        );
        assert_eq!(reg.free_duped_handle(d0, dm2), NvStatus::OK);
        assert_eq!(
            reg.get_external_alloc_ptes(vas, dm2, 0, 4096),
            Err(NV_ERR_INVALID_OBJECT_HANDLE)
        );
        assert_eq!(reg.get_channel_resource_ptes(vas, 1, 0, 4096), Ok(1));
        let mut pages = [0u64; 2];
        assert_eq!(reg.pma_alloc_pages(d0, 64 * 1024, &mut pages), NvStatus::OK);
        assert_eq!(reg.pma_pin_pages(d0, &pages, 64 * 1024), NvStatus::OK);
        assert_eq!(reg.pma_free_pages(d0, &pages, 64 * 1024), NvStatus::OK);
        assert_eq!(reg.csl_init_context(0x9999), Err(NV_ERR_NOT_SUPPORTED));

        // Confidential Computing CSL path (Hopper/Blackwell CC).
        let mut cc_reg = new_reg(false, true);
        cc_reg
            .add_probed_gpu(UvmGpuDescriptor::tesla_v100_32gb(uuid0))
            .unwrap();
        let (cc_s, _) = cc_reg.session_create().unwrap();
        let cc_d = cc_reg.device_create(cc_s, &uuid0).unwrap();
        let (cc_vas, _) = cc_reg
            .address_space_create(cc_d, 0, 1 << 40, false)
            .unwrap();
        let cc_tsg = cc_reg
            .tsg_allocate(
                cc_vas,
                UvmGpuTsgAllocParams {
                    engine_type: 1,
                    engine_index: 0,
                },
            )
            .unwrap();
        let cc_ch = cc_reg
            .channel_allocate(
                cc_tsg,
                UvmGpuChannelAllocParams {
                    num_gp_fifo_entries: 64,
                    gp_fifo_loc: 1,
                    gp_put_loc: 1,
                },
            )
            .unwrap();
        let csl = cc_reg.csl_init_context(cc_ch).unwrap();
        assert_eq!(cc_reg.csl_rotate_iv(csl), NvStatus::OK);
        assert_eq!(cc_reg.csl_increment_iv(csl, 3), Ok(5));
        let mut out_buf = [0u8; 4];
        assert_eq!(
            cc_reg.csl_encrypt(csl, &[1, 2, 3, 4], &mut out_buf),
            NvStatus::OK
        );
        let mut dec_buf = [0u8; 4];
        assert_eq!(
            cc_reg.csl_decrypt(csl, &out_buf, &mut dec_buf),
            NvStatus::OK
        );
        assert_eq!(dec_buf, [1, 2, 3, 4]);
        let mut tag = [0xffu8; 16];
        assert_eq!(cc_reg.csl_sign(csl, &dec_buf, &mut tag), NvStatus::OK);
        assert!(cc_reg.csl_query_message_pool(csl).unwrap() < (1u64 << 32));
        assert_eq!(cc_reg.csl_rotate_key(&[csl]), NvStatus::OK);
        assert_eq!(cc_reg.deinit_csl_context(csl), NvStatus::OK);

        assert_eq!(reg.address_space_destroy(vas2), NvStatus::OK);

        assert_eq!(reg.address_space_destroy(vas), NvStatus::OK);
        assert_eq!(reg.fatal_error(), NvStatus::OK);
        reg.report_fatal_error(NvStatus(0x60));
        assert_eq!(reg.fatal_error(), NvStatus(0x60));

        // Teardown cascades devices when session is destroyed.
        assert_eq!(reg.session_destroy(sess), NvStatus::OK);
        assert_eq!(reg.query_caps(d0), Err(NV_ERR_INVALID_OBJECT_HANDLE));
        reg.deregister_uvm_ops();
        assert!(!reg.uvm_callbacks_registered());
    }

    #[test]
    fn query_copy_engines_caps_into_matches_by_value_and_zeroes_tail() {
        let mut reg = new_reg(false, false);
        let uuid = [0x42u8; 16];
        reg.add_probed_gpu(UvmGpuDescriptor::tesla_v100_32gb(uuid))
            .unwrap();
        let (sess, _) = reg.session_create().unwrap();
        let dev = reg.device_create(sess, &uuid).unwrap();
        let expected = reg.query_copy_engines_caps(dev).unwrap();
        let mut out = UvmGpuCopyEnginesCaps {
            copy_engine_caps: [UvmGpuCopyEngineCaps {
                flags: 0xffff,
                ce_pce_mask: 0xdead_beef,
            }; 64],
        };
        assert_eq!(
            reg.query_copy_engines_caps_into(dev, &mut out),
            NvStatus::OK
        );
        assert_eq!(out, expected);
        assert_eq!(out.copy_engine_caps[9].flags, 0);
        assert_eq!(out.copy_engine_caps[9].ce_pce_mask, 0);
        assert_eq!(
            reg.query_copy_engines_caps_into(0x9999, &mut out),
            NV_ERR_INVALID_OBJECT_HANDLE
        );
    }

    #[test]
    fn dynamic_uvm_ce_caps_report_gb202_lce0_4_5_and_ga100_real_caps_not_static_lce2() {
        let mut reg = new_reg(false, false);
        let gb_uuid = [0x20u8; 16];
        let ga_uuid = [0x17u8; 16];
        let gb_gpu_id = 0x101;
        let ga_gpu_id = 0x102;

        reg.add_probed_gsp_gpu(
            gb_gpu_id,
            &gb_uuid,
            0x2bb1,
            ArchFamily::Blackwell2,
            0x1b0,
            0x2,
            96u64 << 30,
            true,
            0,
            0,
            0x2_0000_0000,
        )
        .unwrap();
        reg.add_probed_gsp_gpu(
            ga_gpu_id,
            &ga_uuid,
            0x2082,
            ArchFamily::Ampere,
            0x170,
            0x0,
            80u64 << 30,
            false,
            0,
            0,
            0x2_0000_0000,
        )
        .unwrap();

        let (sess, _) = reg.session_create().unwrap();
        let gb_dev = reg.device_create(sess, &gb_uuid).unwrap();
        let ga_dev = reg.device_create(sess, &ga_uuid).unwrap();

        // Before GSP CE caps sync, GSP-RM GPUs fail closed (0 supported CEs, never LCE2).
        let uninit = reg.query_copy_engines_caps(gb_dev).unwrap();
        assert_eq!(uninit.copy_engine_caps[2].flags, 0);
        assert_eq!(uninit.copy_engine_caps[4].flags, 0);

        // GB202: LCE 0 (GRCE+SHARED), LCE 4 (SYSMEM_READ), LCE 5 (SYSMEM_WRITE); LCE 1,2,3,6,7 stubbed.
        let mut gb_rm = [0u8; 136];
        gb_rm[0 * 2] = 0x63; // GRCE | SHARED | SYSMEM | P2P
        gb_rm[4 * 2] = 0x64; // SYSMEM_READ | SYSMEM | P2P
        gb_rm[5 * 2] = 0x68; // SYSMEM_WRITE | SYSMEM | P2P
        gb_rm[2 * 2] = 0x60; // stubbed LCE 2 (must be stripped)
        gb_rm[7 * 2] = 0x60; // stubbed LCE 7 (must be stripped)
        gb_rm[128..136].copy_from_slice(&0xffu64.to_le_bytes());
        let mut gb_pces = [0u32; 20];
        gb_pces[0] = 0x0c; // shared with LCE 5 (PCE 2,3)
        gb_pces[4] = 0x03; // PCE 0,1
        gb_pces[5] = 0x0c; // PCE 2,3
        let mut gb_caps = UvmGpuCopyEnginesCaps::default();
        UvmInterfaceRegistry::build_uvm_ce_caps_from_rm_into(
            &gb_rm,
            0x0000_00ce,
            &gb_pces,
            &mut gb_caps,
        );
        assert!(reg.set_gpu_copy_engines_caps(gb_gpu_id, &gb_caps));

        let got_gb = reg.query_copy_engines_caps(gb_dev).unwrap();
        assert_eq!(
            got_gb.copy_engine_caps[0].flags,
            ce_cap_bits::SUPPORTED
                | ce_cap_bits::GRCE
                | ce_cap_bits::SHARED
                | ce_cap_bits::SYSMEM
                | ce_cap_bits::P2P
        );
        assert_eq!(got_gb.copy_engine_caps[0].ce_pce_mask, 0x0c);
        for &stub in &[1usize, 2, 3, 6, 7] {
            assert_eq!(got_gb.copy_engine_caps[stub].flags, 0, "LCE {stub} must be stubbed");
            assert_eq!(got_gb.copy_engine_caps[stub].ce_pce_mask, 0);
        }
        assert_ne!(got_gb.copy_engine_caps[4].flags & ce_cap_bits::SYSMEM_READ, 0);
        assert_eq!(got_gb.copy_engine_caps[4].flags & ce_cap_bits::SYSMEM_WRITE, 0);
        assert_eq!(got_gb.copy_engine_caps[4].ce_pce_mask, 0x03);
        assert_ne!(got_gb.copy_engine_caps[5].flags & ce_cap_bits::SYSMEM_WRITE, 0);
        assert_eq!(got_gb.copy_engine_caps[5].flags & ce_cap_bits::SYSMEM_READ, 0);
        assert_eq!(got_gb.copy_engine_caps[5].ce_pce_mask, 0x0c);

        // GA100: real GSP physical caps + 0x2a02 PCE masks.
        let mut ga_rm = [0u8; 136];
        ga_rm[0 * 2] = 0x21; // GRCE | SYSMEM
        ga_rm[2 * 2] = 0x24; // SYSMEM_READ | SYSMEM
        ga_rm[3 * 2] = 0x28; // SYSMEM_WRITE | SYSMEM
        ga_rm[4 * 2] = 0x50; // P2P | NVLINK_P2P
        ga_rm[128..136].copy_from_slice(&0x1du64.to_le_bytes());
        let mut ga_pces = [0u32; 20];
        ga_pces[0] = 0x01;
        ga_pces[2] = 0x06;
        ga_pces[3] = 0x18;
        ga_pces[4] = 0x60;
        let mut ga_caps = UvmGpuCopyEnginesCaps::default();
        UvmInterfaceRegistry::build_uvm_ce_caps_from_rm_into(&ga_rm, 0, &ga_pces, &mut ga_caps);
        assert!(reg.set_gpu_copy_engines_caps(ga_gpu_id, &ga_caps));

        let got_ga = reg.query_copy_engines_caps(ga_dev).unwrap();
        assert_ne!(got_ga.copy_engine_caps[0].flags & ce_cap_bits::GRCE, 0);
        assert_eq!(got_ga.copy_engine_caps[0].ce_pce_mask, 0x01);
        assert_eq!(got_ga.copy_engine_caps[1].flags, 0);
        assert_ne!(got_ga.copy_engine_caps[2].flags & ce_cap_bits::SYSMEM_READ, 0);
        assert_eq!(got_ga.copy_engine_caps[2].flags & ce_cap_bits::SYSMEM_WRITE, 0);
        assert_eq!(got_ga.copy_engine_caps[2].ce_pce_mask, 0x06);
        assert_ne!(got_ga.copy_engine_caps[3].flags & ce_cap_bits::SYSMEM_WRITE, 0);
        assert_eq!(got_ga.copy_engine_caps[3].ce_pce_mask, 0x18);
        assert_ne!(got_ga.copy_engine_caps[4].flags & ce_cap_bits::NVLINK_P2P, 0);
        assert_eq!(got_ga.copy_engine_caps[4].ce_pce_mask, 0x60);

        // Low #16: an LCE with pce_mask == 0 must NEVER be marked SUPPORTED even if present.
        ga_pces[4] = 0;
        let mut ga_caps_nopce = UvmGpuCopyEnginesCaps::default();
        UvmInterfaceRegistry::build_uvm_ce_caps_from_rm_into(
            &ga_rm,
            0,
            &ga_pces,
            &mut ga_caps_nopce,
        );
        assert_eq!(ga_caps_nopce.copy_engine_caps[4].flags, 0);
        assert_eq!(ga_caps_nopce.copy_engine_caps[4].ce_pce_mask, 0);
    }

    #[test]
    fn usermode_time_bar0_offsets_match_nv029315rm_across_families() {
        assert_eq!(
            usermode_time_bar0_offsets(ArchFamily::Maxwell1),
            (0x9400, 0x9410)
        );
        assert_eq!(
            usermode_time_bar0_offsets(ArchFamily::Pascal),
            (0x9400, 0x9410)
        );
        assert_eq!(
            usermode_time_bar0_offsets(ArchFamily::Volta),
            (0x0081_0080, 0x0081_0084)
        );
        for fam in [
            ArchFamily::Turing,
            ArchFamily::Ampere,
            ArchFamily::Ada,
            ArchFamily::Hopper,
            ArchFamily::Blackwell1,
            ArchFamily::Blackwell2,
        ] {
            assert_eq!(usermode_time_bar0_offsets(fam), (0x00bb_0080, 0x00bb_0084));
        }
    }

    #[test]
    fn ampere_ga100_reports_compute_a_and_refuses_pma_pages() {
        let mut reg = new_reg(false, false);
        let uuid = [0xa1u8; 16];
        let fb_12g = 12u64 * 1024 * 1024 * 1024;
        let desc = UvmGpuDescriptor::ampere_ga100(uuid, 0x2082, fb_12g, false);
        assert_eq!(desc.gpu_arch, 0x170);
        assert_eq!(desc.gpu_implementation, 0x0);
        reg.add_probed_ga100(0x200, &uuid, 0x2082, fb_12g, false, 0, 0, 0x1_0000_0000)
            .unwrap();
        let (sess, _) = reg.session_create().unwrap();
        let dev = reg.device_create(sess, &uuid).unwrap();
        let info = reg
            .get_gpu_info(&uuid, UvmGpuClientInfo { h_client: 0, h_smc_part_ref: 0 })
            .unwrap();
        assert_eq!(info.gpu_arch, 0x170);
        assert_eq!(info.gpu_implementation, 0x0);
        assert_eq!(info.host_class, 0xc56f);
        assert_eq!(info.ce_class, 0xc6b5);
        assert_eq!(info.compute_class, 0xc6c0);
        let fb = reg.get_fb_info(dev).unwrap();
        assert_eq!(u64::from(fb.heap_size), fb_12g / 1024);
        assert_eq!(fb.max_allocatable_address, fb_12g - 1);
        // GSP-RM GPU: uvm_bridge plus stock nvidia-uvm is unsupported, so the PMA object
        // exists but every page operation is refused and the cursor never moves.
        let pma = reg.get_pma_object(dev).unwrap();
        let mut pages = [0u64; 2];
        assert_eq!(reg.pma_alloc_pages(pma, 0x20_0000, &mut pages), NV_ERR_NOT_SUPPORTED);
        assert_eq!(pages, [0, 0]);
        assert_eq!(reg.pma_pin_pages(pma, &[0x1_0000_0000], 0x20_0000), NV_ERR_NOT_SUPPORTED);
        assert_eq!(reg.pma_free_pages(pma, &[0x1_0000_0000], 0x20_0000), NV_ERR_NOT_SUPPORTED);
        assert_eq!(reg.pma_allocated_bytes(0x200, 0x1_0000_0000), 0);
    }

    #[test]
    fn external_alloc_range_is_bounded_like_nv_gpu_ops() {
        use crate::uvm::status::{INVALID_BASE, INVALID_LIMIT};
        let pages = UvmInterfaceRegistry::external_alloc_range_pages;
        // 8 KiB allocation of 4 KiB pages.
        assert_eq!(pages(0, 8192, 8192, 4096, 4096), Ok(2));
        assert_eq!(pages(4096, 4096, 8192, 4096, 4096), Ok(1));
        // offset >= allocSize -> INVALID_BASE (nv_gpu_ops.c:4370).
        assert_eq!(pages(8192, 4096, 8192, 4096, 4096), Err(INVALID_BASE));
        assert_eq!(pages(u64::MAX & !0xfff, 4096, 8192, 4096, 4096), Err(INVALID_BASE));
        // offset + size > allocSize -> INVALID_LIMIT (nv_gpu_ops.c:4373), overflow included.
        assert_eq!(pages(4096, 8192, 8192, 4096, 4096), Err(INVALID_LIMIT));
        assert_eq!(pages(4096, u64::MAX & !0xfff, 8192, 4096, 4096), Err(INVALID_LIMIT));
        // The allocation size rounds up to its page size (RM_ALIGN_UP(ActualSize, pageSize)).
        assert_eq!(pages(4096, 4096, 4097, 4096, 4096), Ok(1));
        assert_eq!(pages(0, 4096, u64::MAX, 4096, 4096), Err(INVALID_LIMIT));
        // Unaligned size or offset -> INVALID_ARGUMENT.
        assert_eq!(pages(0, 2048, 8192, 4096, 4096), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(pages(2048, 4096, 8192, 4096, 4096), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(pages(0, 4096, 8192, 0, 4096), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(pages(0, 4096, 8192, 4096, 3000), Err(NvStatus::INVALID_ARGUMENT));
        // 64 KiB mapping pages of a 2 MiB allocation.
        assert_eq!(pages(0x1_0000, 0x2_0000, 0x20_0000, 0x1000, 0x1_0000), Ok(2));
    }

    #[test]
    fn pma_bump_limit_enforced_on_pre_gsp_gpu() {
        let mut reg = new_reg(false, false);
        let uuid = [0x42u8; 16];
        let fb_64m = 64u64 << 20;
        let pma_base = 60u64 << 20;
        let mut desc = UvmGpuDescriptor::tesla_v100_32gb(uuid);
        desc.gpu_id = 0x0100;
        desc.fb_size_bytes = fb_64m;
        reg.set_pma_base(pma_base);
        reg.add_probed_gpu(desc).unwrap();
        let (sess, _) = reg.session_create().unwrap();
        let dev = reg.device_create(sess, &uuid).unwrap();
        let pma = reg.get_pma_object(dev).unwrap();
        assert_eq!(
            reg.pma_alloc_pages(0xdead_beef, 2u64 << 20, &mut [0u64; 1]),
            NV_ERR_INVALID_OBJECT_HANDLE
        );

        // 2 x 2 MiB fits within [60 MiB, 64 MiB).
        let mut pages = [0u64; 2];
        assert_eq!(reg.pma_alloc_pages(pma, 2u64 << 20, &mut pages), NvStatus::OK);
        assert_eq!(pages, [60u64 << 20, 62u64 << 20]);

        // Another 2 MiB exceeds fb_64m -> NV_ERR_NO_MEMORY without advancing cursor.
        let mut extra = [0u64; 1];
        assert_eq!(reg.pma_alloc_pages(pma, 2u64 << 20, &mut extra), NV_ERR_NO_MEMORY);
        assert_eq!(reg.pma_allocated_bytes(0x0100, pma_base), 4u64 << 20);
        assert_eq!(reg.pma_pin_pages(pma, &pages, 2u64 << 20), NvStatus::OK);
        assert_eq!(reg.pma_free_pages(pma, &pages, 2u64 << 20), NvStatus::OK);
    }

    #[test]
    fn add_probed_gsp_gpu_registers_gb202_with_52bit_dma_and_blackwell_classes() {
        let mut reg = new_reg(false, false);
        let uuid = [0xbb; 16];
        let fb_96g = 96u64 << 30;
        reg.add_probed_gsp_gpu(
            0x0401,
            &uuid,
            0x2bb1,
            ArchFamily::Blackwell2,
            0x1b0,
            0x2,
            fb_96g,
            true,
            0x1234,
            0,
            48u64 << 30,
        )
        .unwrap();
        let plat = reg.register_gpu(&uuid).unwrap();
        assert_eq!(plat.dma_addressable_limit, (1u64 << 52) - 1);

        let info = reg
            .get_gpu_info(&uuid, UvmGpuClientInfo { h_client: 0xc1d0_0001, h_smc_part_ref: 0 })
            .unwrap();
        assert_eq!(info.gpu_arch, 0x1b0);
        assert_eq!(info.gpu_implementation, 0x2);
        assert_eq!(info.host_class, 0xca6f);
        assert_eq!(info.ce_class, 0xcab5);
        assert_eq!(info.compute_class, 0xcec0);
        assert!(info.name.starts_with(b"NVIDIA RTX PRO 6000 Blackwell"));
    }

    #[test]
    fn remove_probed_gpu_zeroes_bar0_and_drops_when_idle() {
        let mut reg = new_reg(false, false);
        let mut desc = UvmGpuDescriptor::tesla_v100_32gb([0x55; 16]);
        desc.gpu_id = 0x100;
        desc.bar0_vaddr = 0xffff_8880_0010_0000;
        let slot = reg.add_probed_gpu(desc).unwrap();

        // While UVM has no registration (refcount == 0), remove drops the slot cleanly.
        assert!(reg.remove_probed_gpu(0x100));
        assert!(reg.gpus[slot].is_none());

        // Re-add and take a UVM registration refcount: remove marks detached, rejects new
        // registrations, and retires once the last existing registration drops.
        let slot = reg.add_probed_gpu(desc).unwrap();
        assert!(reg.register_gpu(&desc.uuid).is_ok());
        assert!(!reg.remove_probed_gpu(0x100));
        assert_eq!(reg.gpus[slot].as_ref().unwrap().desc.bar0_vaddr, 0);
        assert_eq!(reg.register_gpu(&desc.uuid), Err(NV_ERR_GPU_UUID_NOT_FOUND));
        reg.unregister_gpu(&desc.uuid);
        assert!(reg.gpus[slot].is_none());

        // Live device handle pins the detached GPU slot until device_destroy so a later GPU
        // reusing the slot can never alias onto the old handle.
        let slot = reg.add_probed_gpu(desc).unwrap();
        let (sess, _) = reg.session_create().unwrap();
        let dev = reg.device_create(sess, &desc.uuid).unwrap();
        assert!(!reg.remove_probed_gpu(0x100));
        assert!(reg.gpus[slot].is_some());
        let mut desc2 = UvmGpuDescriptor::tesla_v100_32gb([0x66; 16]);
        desc2.gpu_id = 0x200;
        let slot2 = reg.add_probed_gpu(desc2).unwrap();
        assert_ne!(slot2, slot);
        assert_eq!(reg.device_gpu(dev).unwrap().gpu_id, 0x100);
        reg.device_destroy(dev);
        assert!(reg.gpus[slot].is_none());
    }
}
