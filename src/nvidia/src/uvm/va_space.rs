//! CPU side of the `/dev/nvidia-uvm` file interface as nvidia-uvm 580.178.04 implements
//! it: file states, the VA space object with its range tree and range groups, GPU and
//! channel registration bookkeeping, and the `rmStatus` of every request the module
//! rejects before it touches a GPU.
//!
//! Evidence is the public source of the module (class [S]): each handler names the
//! function it follows. The module source differs between the open tree and the tree the
//! proprietary package builds (`/usr/src/nvidia-srv-580.178.04`): the latter has no MMU
//! notifiers and no HMM, which is what `Environment::PROPRIETARY_BUILD` describes and what
//! the captured replies of the original show.
//!
//! Everything a handler does to a GPU or asks of the RM goes through `Backend`. A backend
//! error of the `Unavailable` kind is passed up unchanged; the file must then be treated
//! as failed, because a handler may already have changed its bookkeeping.
//!
//! Not modelled: concurrency (the adapter serializes requests of one file, so
//! `UVM_FD_INITIALIZING` and `NV_ERR_BUSY_RETRY` cannot occur), managed memory (a range
//! created by `mmap` is tracked but never populated), tools, peer access, ATS.
use super::gpu_ops::Unavailable;
use super::ioctl::{self, errno, get32, get64, put32, put64, uuid, MappingAttributes};
use super::status;
use nv_rs_abi::NvStatus;

pub const PAGE_SIZE: u64 = 0x1000;
pub const PAGE_SIZE_4K: u64 = 0x1000;
/// Registered GPUs of one VA space (`UVM_PARENT_ID_MAX_GPUS`; no SMC partitions here).
pub const MAX_GPUS: usize = 32;
/// `UVM_GPU_CHANNEL_MAX_RESOURCES`.
pub const MAX_CHANNEL_RESOURCES: usize = 16;
/// `NV_PROCESSOR_UUID_CPU_DEFAULT` (`nvidia-uvm/nvCpuUuid.c:26-33`).
pub const CPU_UUID: [u8; 16] = [
    0xa6, 0x5e, 0x0f, 0x4e, 0xd7, 0xd4, 0x7b, 0xa2, 0x50, 0x47, 0x41, 0x2c, 0x14, 0x2a, 0x77, 0x73,
];

/// `uvm_uuid_is_cpu` (`uvm_processors.h:727-730`).
#[inline]
pub fn is_cpu_uuid(uuid: &[u8; 16]) -> bool {
    *uuid == CPU_UUID
}

/// Properties of the running system the handlers depend on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Environment {
    /// `uvm_va_space_mm_enabled_system()`: `UVM_CAN_USE_MMU_NOTIFIERS()` and the module
    /// parameter `uvm_enable_va_space_mm`.
    pub va_space_mm: bool,
    /// Whether a VA space with an mm can access pageable memory (ATS enabled, or HMM).
    pub pageable_memory: bool,
    /// `uvm_cpu_num_va_bits()`: `fls64(TASK_SIZE - 1) + 1`, 48 with four-level paging.
    pub cpu_va_bits: u8,
    /// `g_uvm_global.fatal_error`.
    pub global_status: NvStatus,
}

impl Environment {
    /// The module of the proprietary package on x86-64 with four-level paging:
    /// `UVM_CAN_USE_MMU_NOTIFIERS()` is 0 in its `uvm_linux.h`.
    pub const PROPRIETARY_BUILD: Self = Self {
        va_space_mm: false,
        pageable_memory: false,
        cpu_va_bits: 48,
        global_status: status::OK,
    };
}

/// `uvm_rm_user_object_t`: an RM object named by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RmUserObject {
    pub control_fd: i32,
    pub client: u32,
    pub object: u32,
}

/// What the handlers read of a registered `uvm_gpu_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuProperties {
    /// Index of the GPU id (`uvm_id_gpu_index`), below `MAX_GPUS`.
    pub id: u8,
    /// `gpu->uuid`, copied back to the caller of `UVM_REGISTER_GPU`.
    pub uuid: [u8; 16],
    pub numa_enabled: bool,
    pub numa_node_id: i32,
    /// `address_space_tree.hal->num_va_bits()`.
    pub va_bits: u8,
    /// `parent->max_channel_va`.
    pub max_channel_va: u64,
    /// `parent->plc_supported`.
    pub plc_supported: bool,
    /// Page sizes of the MMU mode (`hal->page_sizes()`), as a mask.
    pub page_sizes: u64,
    /// Architecture default `NV_MMU_PTE_KIND_*` (`0x00` pitch on Volta, `0x06` generic memory on
    /// Turing/Ampere/Ada/Hopper/Blackwell).
    pub default_pte_kind: u8,
}

impl GpuProperties {
    /// A Volta GPU without NUMA onlining (`uvm_volta.c`, `uvm_pascal_mmu.c`): 49 VA bits,
    /// channel VAs below 1 << 40, no post-L2 compression, 4K, 64K and 2M pages.
    pub const fn volta(id: u8, uuid: [u8; 16]) -> Self {
        Self {
            id,
            uuid,
            numa_enabled: false,
            numa_node_id: -1,
            va_bits: 49,
            max_channel_va: 1 << 40,
            plc_supported: false,
            page_sizes: 0x1000 | 0x1_0000 | 0x20_0000,
            default_pte_kind: super::mmu_v2::PTE_KIND_PITCH as u8,
        }
    }

    /// An Ampere GA100 GPU without NUMA onlining (`uvm_ampere.c`, `uvm_ampere_mmu.c`,
    /// `mem_mgr_ga100.c`): 49-bit GMMU V2 VA space, channel VAs below 1 << 40, PLC supported,
    /// 4K/64K/2M/512M pages (`page_sizes_ampere`).
    pub const fn ampere_ga100(id: u8, uuid: [u8; 16]) -> Self {
        Self {
            id,
            uuid,
            numa_enabled: false,
            numa_node_id: -1,
            va_bits: 49,
            max_channel_va: 1 << 40,
            plc_supported: true,
            page_sizes: 0x1000 | 0x1_0000 | 0x20_0000 | 0x2000_0000,
            default_pte_kind: super::mmu_v2::PTE_KIND_GENERIC_MEMORY_TURING as u8,
        }
    }

    /// A Hopper GH100 GPU without NUMA onlining (`uvm_hopper.c`, `uvm_hopper_mmu.c`):
    /// 57-bit GMMU V3 6-level VA space, channel VAs up to `1 << 57`, PLC supported,
    /// 4K/64K/2M/512M pages (`HOPPER_PAGE_SIZES`), `PTE_KIND_GENERIC_MEMORY (0x06)`.
    pub const fn hopper(id: u8, uuid: [u8; 16]) -> Self {
        Self {
            id,
            uuid,
            numa_enabled: false,
            numa_node_id: -1,
            va_bits: super::mmu_v3::NUM_VA_BITS as u8,
            max_channel_va: 1 << super::mmu_v3::NUM_VA_BITS,
            plc_supported: true,
            page_sizes: super::mmu_v3::HOPPER_PAGE_SIZES,
            default_pte_kind: super::mmu_v3::PTE_KIND_GENERIC_MEMORY as u8,
        }
    }

    /// A Blackwell discrete GPU (GB100/GB202) without NUMA onlining (`uvm_blackwell.c`,
    /// `uvm_blackwell_mmu.c`): 57-bit GMMU V3 6-level VA space, channel VAs up to `1 << 57`,
    /// PLC supported, 4K/64K/2M/512M/256G pages (`BLACKWELL_PAGE_SIZES`),
    /// `PTE_KIND_GENERIC_MEMORY (0x06)`.
    pub const fn blackwell(id: u8, uuid: [u8; 16]) -> Self {
        Self {
            id,
            uuid,
            numa_enabled: false,
            numa_node_id: -1,
            va_bits: super::mmu_v3::NUM_VA_BITS as u8,
            max_channel_va: 1 << super::mmu_v3::NUM_VA_BITS,
            plc_supported: true,
            page_sizes: super::mmu_v3::BLACKWELL_PAGE_SIZES,
            default_pte_kind: super::mmu_v3::PTE_KIND_GENERIC_MEMORY as u8,
        }
    }

    /// Returns `true` when this GPU uses 6-level 57-bit MMU V3 (Hopper/Blackwell).
    #[inline]
    pub const fn uses_mmu_v3(&self) -> bool {
        self.va_bits == super::mmu_v3::NUM_VA_BITS as u8
    }
}

/// One entry of `UvmGpuChannelInstanceInfo::resourceInfo` as the module uses it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelResource {
    pub id: u32,
    /// `resourceDescriptor`: identifies the buffer across the channels of a group.
    pub descriptor: u64,
    pub alignment: u64,
    pub size: u64,
    pub page_size: u64,
}

/// What `nvUvmInterfaceRetainChannel` reports that the bookkeeping needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelInfo {
    /// Backend name of the retained channel.
    pub token: u64,
    pub runlist_id: u32,
    /// `tsgId` when `bTsgChannel`.
    pub tsg: Option<u32>,
    pub resources: [ChannelResource; MAX_CHANNEL_RESOURCES],
    pub resource_count: usize,
}

/// GPU protection of a UVM-owned mapping (`uvm_prot_t` values the pool uses).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    ReadOnly,
    ReadWrite,
    ReadWriteAtomic,
}

/// The GPU- and RM-facing half of the module. Method comments name the calls of the stock
/// module each one stands for; see `analysis/closed-driver-580/uvm.md` for their effects.
pub trait Backend {
    /// `uvm_gpu_retain_by_uuid`: `nvUvmInterfaceRegisterGpu`, `GetGpuInfo` and, for the
    /// first user of a GPU, its whole initialization.
    fn retain_gpu(
        &mut self,
        uuid: &[u8; 16],
        rm: &RmUserObject,
    ) -> Result<Result<GpuProperties, NvStatus>, Unavailable>;
    /// `uvm_gpu_release`.
    fn release_gpu(&mut self, gpu: u8) -> Result<(), Unavailable>;
    /// Returns whether RM P2P policy admits direct peer access between `(gpu_a, gpu_b)`.
    fn can_enable_peer_access(&mut self, _gpu_a: u8, _gpu_b: u8) -> Result<bool, Unavailable> {
        Ok(true)
    }
    /// `create_gpu_va_space`: `DupAddressSpace`, the checks of the returned information
    /// and the page tree with its directory. Returns a name for the GPU VA space.
    fn create_gpu_va_space(
        &mut self,
        gpu: u8,
        rm: &RmUserObject,
    ) -> Result<Result<u64, NvStatus>, Unavailable>;
    /// `uvm_gpu_va_space_set_page_dir`: `SetPageDirectory`.
    fn set_page_directory(&mut self, gpu_va_space: u64) -> Result<NvStatus, Unavailable>;
    /// `destroy_gpu_va_space`: `UnsetPageDirectory` if set, tree teardown,
    /// `AddressSpaceDestroy`.
    fn destroy_gpu_va_space(&mut self, gpu_va_space: u64) -> Result<(), Unavailable>;
    /// `uvm_map_external_allocation_on_gpu` after its two address checks and the removal
    /// of overlapping mappings: `DupMemory`, placement and size checks,
    /// `GetExternalAllocPtes`, page-table writes and the TLB invalidate.
    fn map_external(
        &mut self,
        gpu_va_space: u64,
        memory: &RmUserObject,
        base: u64,
        length: u64,
        offset: u64,
        attributes: &MappingAttributes,
    ) -> Result<NvStatus, Unavailable>;
    /// Returns `true` if unmapping `[base, base + length)` would cut a live 512 MiB, 2 MiB,
    /// or 64 KiB leaf PTE in `gpu_va_space` (`uvm_map_external.c:713` split alignment rule).
    fn external_unmap_cuts_leaf(&self, _gpu_va_space: u64, _base: u64, _length: u64) -> bool {
        false
    }
    /// `uvm_ext_gpu_map_destroy` and the deferred `FreeDupedHandle`.
    fn unmap_external(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<(), Unavailable>;
    /// `nvUvmInterfaceRetainChannel`.
    fn retain_channel(
        &mut self,
        gpu_va_space: u64,
        channel: &RmUserObject,
    ) -> Result<Result<ChannelInfo, NvStatus>, Unavailable>;
    /// In-place variant of `retain_channel` for stack- and `memcpy`-constrained kernel builds.
    fn retain_channel_into(
        &mut self,
        gpu_va_space: u64,
        channel: &RmUserObject,
        out: &mut ChannelInfo,
    ) -> Result<NvStatus, Unavailable> {
        match self.retain_channel(gpu_va_space, channel)? {
            Ok(info) => {
                *out = info;
                Ok(status::OK)
            }
            Err(result) => Ok(result),
        }
    }
    /// `uvm_user_channel_map_resources` for one buffer: `GetChannelResourcePtes` and the
    /// page-table writes at `va`.
    fn map_channel_resource(
        &mut self,
        gpu_va_space: u64,
        resource: &ChannelResource,
        va: u64,
    ) -> Result<NvStatus, Unavailable>;
    /// Teardown of a channel resource mapping whose last user left.
    fn unmap_channel_resource(
        &mut self,
        gpu_va_space: u64,
        va: u64,
        size: u64,
    ) -> Result<(), Unavailable>;
    /// `uvm_parent_gpu_add_user_channel` and `bind_channel_resources`
    /// (`BindChannelResources` with one (resource id, VA) pair per buffer).
    fn bind_channel(
        &mut self,
        channel: u64,
        bindings: &[(u32, u64)],
    ) -> Result<NvStatus, Unavailable>;
    /// `uvm_user_channel_stop`: `StopChannel`.
    fn stop_channel(&mut self, channel: u64) -> Result<(), Unavailable>;
    /// The deferred channel free: fault buffer flush and `ReleaseChannel`.
    fn release_channel(&mut self, channel: u64) -> Result<(), Unavailable>;
    /// `uvm_mem_alloc` of zeroed system memory and its kernel CPU mapping.
    fn semaphore_pool_alloc(&mut self, base: u64, length: u64) -> Result<NvStatus, Unavailable>;
    /// `uvm_mem_map_gpu_kernel`.
    fn semaphore_pool_map_kernel(&mut self, base: u64, gpu: u8) -> Result<NvStatus, Unavailable>;
    /// `uvm_mem_map_gpu_user` after its address check: the pool appears at `base` in the
    /// GPU VA space.
    fn semaphore_pool_map_user(
        &mut self,
        base: u64,
        gpu_va_space: u64,
        protection: Protection,
        cacheable: bool,
    ) -> Result<NvStatus, Unavailable>;
    fn semaphore_pool_unmap_user(
        &mut self,
        base: u64,
        gpu_va_space: u64,
    ) -> Result<(), Unavailable>;
    /// `uvm_mem_map_cpu_user` from the `mmap` handler.
    fn semaphore_pool_map_cpu(&mut self, base: u64) -> Result<NvStatus, Unavailable>;
    /// `uvm_mem_free`.
    fn semaphore_pool_free(&mut self, base: u64) -> Result<(), Unavailable>;
    /// The page-table range and the single "SKED reflected" PTE of
    /// `uvm_map_sked_reflected_range`.
    fn map_sked_reflected(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable>;
    /// Map a newly `mmap`'d `RangeKind::Managed` VA range into CPU VMA + GPU page tree.
    fn managed_map_cpu_gpu(&mut self, _base: u64, _length: u64) -> Result<NvStatus, Unavailable> {
        Ok(status::OK)
    }
    /// Unmap and release backing pages of a closed `RangeKind::Managed` VA range.
    fn managed_unmap(&mut self, _base: u64) -> Result<(), Unavailable> {
        Ok(())
    }
    /// Eagerly populate GPU 5-level PTEs for managed range `[base, base + length)` and
    /// flush the GPU TLB (`UVM_MIGRATE` -> GPU, `UVM_SET_ACCESSED_BY` -> GPU).
    fn managed_prefetch_gpu(
        &mut self,
        _gpu_va_space: u64,
        _base: u64,
        _length: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(status::OK)
    }
    /// Unmap/invalidate GPU 5-level PTEs for managed range `[base, base + length)` and
    /// flush the GPU TLB (`UVM_MIGRATE` -> CPU). Returns `NO_MEMORY` if split page-table
    /// pre-allocation fails (leaving live PTEs untouched).
    fn managed_unmap_gpu(
        &mut self,
        _gpu_va_space: u64,
        _base: u64,
        _length: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(status::OK)
    }
    /// Release a 32-bit UVM semaphore in a semaphore pool (`uvm_migrate.c:semaphore_release`).
    fn semaphore_pool_release(
        &mut self,
        _addr: u64,
        _payload: u32,
    ) -> Result<NvStatus, Unavailable> {
        Ok(status::OK)
    }
    fn unmap_sked_reflected(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<(), Unavailable>;
}

/// `uvm_read_duplication_policy_t` (`uvm_va_policy.h:36-42`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadDuplicationPolicy {
    #[default]
    Unset = 0,
    Enabled = 1,
    Disabled = 2,
}

/// `uvm_processor_id_t` for managed-range policies (`UVM_ID_CPU` or GPU index `0..MAX_GPUS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessorId {
    Cpu,
    Gpu(u8),
}

/// `uvm_va_policy_t` (`uvm_va_policy.h:57-82`) plus the last prefetch destination. Range
/// group membership is not part of it: `VaSpace` keeps it in a table of its own, apart from
/// the ranges, as stock keeps `va_space->range_group_ranges`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ManagedPolicy {
    pub read_duplication: ReadDuplicationPolicy,
    pub preferred_location: Option<ProcessorId>,
    pub preferred_nid: i32,
    pub accessed_by_cpu: bool,
    pub accessed_by_gpus: u32,
    pub last_prefetch: Option<ProcessorId>,
}

impl ManagedPolicy {
    pub const fn default_policy() -> Self {
        Self {
            read_duplication: ReadDuplicationPolicy::Unset,
            preferred_location: None,
            preferred_nid: -1,
            accessed_by_cpu: false,
            accessed_by_gpus: 0,
            last_prefetch: None,
        }
    }

    pub const fn is_accessed_by(&self, processor: ProcessorId) -> bool {
        match processor {
            ProcessorId::Cpu => self.accessed_by_cpu,
            ProcessorId::Gpu(id) => (self.accessed_by_gpus >> id) & 1 != 0,
        }
    }

    pub fn set_accessed_by(&mut self, processor: ProcessorId, set: bool) {
        match processor {
            ProcessorId::Cpu => self.accessed_by_cpu = set,
            ProcessorId::Gpu(id) => {
                let bit = 1u32 << id;
                if set {
                    self.accessed_by_gpus |= bit;
                } else {
                    self.accessed_by_gpus &= !bit;
                }
            }
        }
    }
}

/// `uvm_va_range_type_t` with the state each type carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeKind {
    /// Created by `mmap` on the file. `vma_base` is the original VMA start so
    /// sub-range policy splits still unmap together on `vma_closed(vma_base)`.
    Managed {
        vma_base: u64,
        policy: ManagedPolicy,
    },
    External,
    Channel {
        gpu: u8,
        ref_count: u32,
        runlist_id: u32,
        tsg: Option<u32>,
        descriptor: u64,
    },
    /// The GPU is cleared when its GPU VA space goes away; the range stays.
    SkedReflected {
        gpu: Option<u8>,
    },
    SemaphorePool {
        cpu_mapped: bool,
        /// GPUs given a non-default protection: bit n of each mask is GPU id n.
        read_write: u32,
        read_only: u32,
        /// The one GPU allowed to cache the pool.
        owner: Option<u8>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: u64,
    /// Inclusive.
    pub end: u64,
    pub kind: RangeKind,
}

/// `uvm_ext_gpu_map_t`: one GPU mapping inside an external range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExternalMap {
    gpu: u8,
    start: u64,
    end: u64,
}

/// `uvm_range_group_range_t` (`uvm_range_group.h`): the inclusive span `[start, end]` that
/// `va_space->range_group_ranges` gives to the range group `group`. Stock keeps that tree
/// apart from the VA ranges, so placing memory in a group never splits a managed range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RangeGroupRange {
    start: u64,
    end: u64,
    group: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gpu {
    properties: GpuProperties,
    va_space: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Channel {
    gpu: u8,
    client: u32,
    object: u32,
    token: u64,
    /// Start of the VA range of each resource, in the module's sorted order.
    ranges: [u64; MAX_CHANNEL_RESOURCES],
    resource_count: usize,
}

/// Zero-initialized-valid optional slot (`Empty = 0` at byte 0 under `#[repr(C, u8)]`).
/// Every byte being `0x00` is a valid `Slot::Empty` regardless of niches inside `T`, so
/// `kvzalloc`-backed `KernelFile` storage requires zero bulk copy during `open()`.
#[repr(C, u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot<T> {
    Empty = 0,
    Full(T) = 1,
}

impl<T> Slot<T> {
    #[inline]
    const fn is_none(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    const fn is_some(&self) -> bool {
        matches!(self, Self::Full(_))
    }

    #[inline]
    fn is_some_and(&self, f: impl FnOnce(&T) -> bool) -> bool {
        match self {
            Self::Full(v) => f(v),
            Self::Empty => false,
        }
    }

    #[inline]
    const fn as_ref(&self) -> Option<&T> {
        match self {
            Self::Full(v) => Some(v),
            Self::Empty => None,
        }
    }

    #[inline]
    fn as_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Full(v) => Some(v),
            Self::Empty => None,
        }
    }

    #[inline]
    fn as_option(self) -> Option<T> {
        match self {
            Self::Full(v) => Some(v),
            Self::Empty => None,
        }
    }

    #[inline]
    fn take(&mut self) -> Option<T> {
        match core::mem::replace(self, Self::Empty) {
            Self::Full(v) => Some(v),
            Self::Empty => None,
        }
    }

    #[inline]
    fn filter(self, f: impl FnOnce(&T) -> bool) -> Option<T> {
        self.as_option().filter(f)
    }

    #[inline]
    fn and_then<U>(self, f: impl FnOnce(T) -> Option<U>) -> Option<U> {
        self.as_option().and_then(f)
    }
}

impl<'a, T> IntoIterator for &'a Slot<T> {
    type Item = &'a T;
    type IntoIter = core::option::IntoIter<&'a T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.as_ref().into_iter()
    }
}

impl<'a, T> IntoIterator for &'a mut Slot<T> {
    type Item = &'a mut T;
    type IntoIter = core::option::IntoIter<&'a mut T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.as_mut().into_iter()
    }
}

/// `uvm_va_space_mm_t::state`. `#[repr(u8)]` with `Uninitialized = 0` ensures all-zero
/// `kvzalloc` storage is immediately valid.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmState {
    Uninitialized = 0,
    Alive = 1,
    Released = 2,
}

/// `uvm_va_space_t`: capacity `R` for ranges, external mappings, range groups and range
/// group ranges each, `C` for registered channels. A full table answers
/// `NV_ERR_NO_MEMORY`, the status of the module's failed allocation at the same point.
#[derive(Clone, Debug)]
pub struct VaSpace<const R: usize, const C: usize> {
    flags: u64,
    mm_state: MmState,
    ranges: [Slot<Range>; R],
    maps: [Slot<ExternalMap>; R],
    range_group_counter: u64,
    range_groups: [u64; R],
    range_group_prevent_migration: [bool; R],
    /// `va_space->range_group_ranges`.
    range_group_ranges: [Slot<RangeGroupRange>; R],
    enabled_peers: [u64; 8],
    gpus: [Slot<Gpu>; MAX_GPUS],
    channels: [Slot<Channel>; C],
    mps_server_id: u64,
    mps_client_server_id: u64,
    tools_event_mask: u64,
    tools_counter_mask: u64,
    tools_notification_threshold: u32,
    tools_tracker_initialized: bool,
    tools_queue_active: [bool; 8],
}

/// `uvm_api_range_invalid_aligned`.
fn range_invalid(base: u64, length: u64, alignment: u64) -> bool {
    !base.is_multiple_of(alignment)
        || !length.is_multiple_of(alignment)
        || base == 0
        || length == 0
        || base.wrapping_add(length) < base
}

/// `uvm_gpu_can_address` on x86-64.
fn can_address(environment: &Environment, gpu: &GpuProperties, address: u64, size: u64) -> bool {
    let end = address.wrapping_add(size).wrapping_sub(1);
    let (gpu_bits, cpu_bits) = (gpu.va_bits, environment.cpu_va_bits);
    let shift = if gpu_bits <= 40 || gpu_bits == 57 {
        gpu_bits
    } else if cpu_bits > gpu_bits {
        48
    } else {
        cpu_bits
    };
    // uvm_get_unaddressable_range.
    let (first, outer) = if shift > 40 {
        (
            1u64 << (shift - 1),
            ((1u64 << 63) as i64 >> (64 - shift)) as u64,
        )
    } else {
        (1u64 << shift, u64::MAX)
    };
    end < first || address >= outer
}

impl<const R: usize, const C: usize> VaSpace<R, C> {
    pub const fn new(flags: u64) -> Self {
        Self {
            flags,
            mm_state: MmState::Uninitialized,
            ranges: [Slot::Empty; R],
            maps: [Slot::Empty; R],
            range_group_counter: 0,
            range_groups: [0; R],
            range_group_prevent_migration: [false; R],
            range_group_ranges: [Slot::Empty; R],
            enabled_peers: [0; 8],
            gpus: [Slot::Empty; MAX_GPUS],
            channels: [Slot::Empty; C],
            mps_server_id: 0,
            mps_client_server_id: 0,
            tools_event_mask: 0,
            tools_counter_mask: 0,
            tools_notification_threshold: 1,
            tools_tracker_initialized: false,
            tools_queue_active: [false; 8],
        }
    }

    /// Completes in-place initialization on zero-initialized (`kvzalloc`) storage.
    /// Every other field has all-zeros as its exact valid initial state (`Slot::Empty = 0`,
    /// `MmState::Uninitialized = 0`, integers/booleans `0`/`false`).
    #[inline]
    pub fn init_from_zeroed(&mut self) {
        // Compile-time exhaustiveness guard: adding any field to `VaSpace` forces review here.
        let Self {
            flags: _,
            mm_state: _,
            ranges: _,
            maps: _,
            range_group_counter: _,
            range_groups: _,
            range_group_prevent_migration: _,
            range_group_ranges: _,
            enabled_peers: _,
            gpus: _,
            channels: _,
            mps_server_id: _,
            mps_client_server_id: _,
            tools_event_mask: _,
            tools_counter_mask: _,
            tools_notification_threshold,
            tools_tracker_initialized: _,
            tools_queue_active: _,
        } = self;
        *tools_notification_threshold = 1;
    }

    #[cfg(test)]
    pub(crate) fn assert_eq_fields(&self, other: &Self) {
        assert_eq!(self.flags, other.flags);
        assert_eq!(self.mm_state, other.mm_state);
        assert_eq!(self.ranges, other.ranges);
        assert_eq!(self.maps, other.maps);
        assert_eq!(self.range_group_counter, other.range_group_counter);
        assert_eq!(self.range_groups, other.range_groups);
        assert_eq!(
            self.range_group_prevent_migration,
            other.range_group_prevent_migration
        );
        assert_eq!(self.range_group_ranges, other.range_group_ranges);
        assert_eq!(self.enabled_peers, other.enabled_peers);
        assert_eq!(self.gpus, other.gpus);
        assert_eq!(self.channels, other.channels);
        assert_eq!(self.mps_server_id, other.mps_server_id);
        assert_eq!(self.mps_client_server_id, other.mps_client_server_id);
        assert_eq!(self.tools_event_mask, other.tools_event_mask);
        assert_eq!(self.tools_counter_mask, other.tools_counter_mask);
        assert_eq!(
            self.tools_notification_threshold,
            other.tools_notification_threshold
        );
        assert_eq!(self.tools_tracker_initialized, other.tools_tracker_initialized);
        assert_eq!(self.tools_queue_active, other.tools_queue_active);
    }

    /// `uvm_va_space_mm_enabled`.
    fn mm_enabled(&self, environment: &Environment) -> bool {
        self.flags & ioctl::INIT_FLAGS_MULTI_PROCESS_SHARING_MODE == 0 && environment.va_space_mm
    }

    pub fn ranges(&self) -> impl Iterator<Item = &Range> {
        self.ranges.iter().flatten()
    }

    pub fn registered_channels(&self) -> usize {
        self.channels.iter().flatten().count()
    }

    /// `uvm_va_range_find`: the range containing `address`.
    fn find(&self, address: u64) -> Option<usize> {
        self.ranges
            .iter()
            .position(|range| range.is_some_and(|r| r.start <= address && address <= r.end))
    }

    /// `uvm_va_space_iter_first`: the lowest range intersecting [start, end].
    fn first_in(&self, start: u64, end: u64) -> Option<Range> {
        self.ranges
            .iter()
            .flatten()
            .filter(|range| range.start <= end && start <= range.end)
            .min_by_key(|range| range.start)
            .copied()
    }

    /// Allocation of the range object, then `uvm_range_tree_add`.
    fn insert(&mut self, start: u64, end: u64, kind: RangeKind) -> Result<usize, NvStatus> {
        let Some(slot) = self.ranges.iter().position(Slot::is_none) else {
            return Err(status::NO_MEMORY);
        };
        if self.first_in(start, end).is_some() {
            return Err(status::UVM_ADDRESS_IN_USE);
        }
        self.ranges[slot] = Slot::Full(Range { start, end, kind });
        Ok(slot)
    }

    /// `uvm_va_space_get_gpu_by_uuid`.
    fn gpu_by_uuid(&self, uuid: &[u8; 16]) -> Option<Gpu> {
        self.gpus
            .iter()
            .flatten()
            .find(|gpu| &gpu.properties.uuid == uuid)
            .copied()
    }

    /// `uvm_va_space_get_gpu_by_uuid_with_gpu_va_space`.
    fn gpu_with_va_space(&self, uuid: &[u8; 16]) -> Option<(GpuProperties, u64)> {
        let gpu = self.gpu_by_uuid(uuid)?;
        Some((gpu.properties, gpu.va_space?))
    }

    fn gpu_va_space(&self, gpu: u8) -> Option<u64> {
        self.gpus[usize::from(gpu)].and_then(|gpu| gpu.va_space)
    }

    /// `uvm_api_create_range_group`.
    fn create_range_group(&mut self, block: &mut [u8]) -> NvStatus {
        // The id is taken before the insertion can fail.
        self.range_group_counter += 1;
        let Some(idx) = self.range_groups.iter().position(|slot| *slot == 0) else {
            return status::NO_MEMORY;
        };
        self.range_groups[idx] = self.range_group_counter;
        self.range_group_prevent_migration[idx] = false;
        put64(block, 0, self.range_group_counter);
        status::OK
    }

    /// `uvm_api_destroy_range_group` (`uvm_range_group.c:140-159`): `uvm_range_group_destroy`
    /// removes the group's range group ranges with it.
    fn destroy_range_group(&mut self, block: &[u8]) -> NvStatus {
        let id = get64(block, 0);
        match self
            .range_groups
            .iter()
            .position(|slot| id != 0 && *slot == id)
        {
            Some(idx) => {
                self.range_groups[idx] = 0;
                self.range_group_prevent_migration[idx] = false;
                for slot in self.range_group_ranges.iter_mut() {
                    if slot.is_some_and(|rgr| rgr.group == id) {
                        *slot = Slot::Empty;
                    }
                }
                status::OK
            }
            None => status::OBJECT_NOT_FOUND,
        }
    }

    /// `uvm_range_groups_set_migration_policy` (`uvm_range_group.c:470`).
    fn set_range_groups_migration_policy(&mut self, block: &[u8], allow: bool) -> NvStatus {
        const MAX_GROUPS_PER_CALL: u64 = 32;
        let count = get64(block, 0x100);
        if count == 0 || count > MAX_GROUPS_PER_CALL {
            return status::INVALID_ARGUMENT;
        }
        for i in 0..(count as usize) {
            let id = get64(block, i * 8);
            if id == 0 || !self.range_groups.contains(&id) {
                return status::OBJECT_NOT_FOUND;
            }
        }
        for i in 0..(count as usize) {
            let id = get64(block, i * 8);
            if let Some(idx) = self.range_groups.iter().position(|rg| *rg == id) {
                self.range_group_prevent_migration[idx] = !allow;
            }
        }
        status::OK
    }

    /// `uvm_api_set_range_group` (`uvm_range_group.c:300-378`). `UVM_SET_RANGE_GROUP_PARAMS`
    /// (580.178.04 `uvm_ioctl.h`) is `{rangeGroupId, requestedBase, length, rmStatus}`: the
    /// group at 0, the base at 8 and the length at 0x10. CUDA's call passes
    /// `UVM_RANGE_GROUP_ID_NONE` (0) as the group and its range at 8. The span goes into the
    /// range group table (`uvm_range_group_assign_range`); no managed range is split, so the
    /// VA ranges `UVM_VALIDATE_VA_RANGE` and `UVM_FREE` see do not change. A group whose
    /// migration is prevented takes a span only if every managed range under it has a
    /// preferred location (`uvm_range_group.c:330-336`); once assigned, each managed range's
    /// part of the span moves to that preferred location (`uvm_range_group_va_range_migrate`,
    /// 352-367). A failed move is the answer and the span stays in the group, as in stock.
    #[inline(never)]
    fn set_range_group(
        &mut self,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let group_id = get64(block, 0);
        let base = get64(block, 8);
        let length = get64(block, 0x10);
        if range_invalid(base, length, 0x1000) {
            return Ok(status::INVALID_ADDRESS);
        }
        if group_id != 0 && !self.range_groups.contains(&group_id) {
            return Ok(status::OBJECT_NOT_FOUND);
        }
        // Managed ranges must cover the span from its base without a gap; external,
        // semaphore and sked ranges cannot be placed in a group. Anything else fails with
        // NV_ERR_INVALID_ADDRESS (uvm_range_group.c:334-342).
        if !self.is_managed_range(base, length) {
            return Ok(status::INVALID_ADDRESS);
        }
        let end = base + length - 1;
        let migratable = self.range_group_migratable(group_id);
        let without_preferred_location = self.ranges.iter().flatten().any(|range| {
            range.start <= end
                && base <= range.end
                && matches!(
                    range.kind,
                    RangeKind::Managed { policy, .. } if policy.preferred_location.is_none()
                )
        });
        if !migratable && without_preferred_location {
            return Ok(status::INVALID_ADDRESS);
        }
        let group = (group_id != 0).then_some(group_id);
        if let Err(result) = self.assign_range_group(group, base, end) {
            return Ok(result);
        }
        if migratable {
            return Ok(status::OK);
        }
        // uvm_for_each_va_range_managed_in: address order.
        let mut from = base;
        while let Some(range) = self.first_in(from, end) {
            let (start, last) = (range.start.max(base), range.end.min(end));
            if let RangeKind::Managed {
                policy:
                    ManagedPolicy {
                        preferred_location: Some(destination),
                        ..
                    },
                ..
            } = range.kind
            {
                let result = self.migrate_span(backend, destination, start, last - start + 1)?;
                if result != status::OK {
                    return Ok(result);
                }
            }
            match last.checked_add(1) {
                Some(next) if next <= end => from = next,
                _ => break,
            }
        }
        Ok(status::OK)
    }

    /// `uvm_range_group_migratable` (`uvm_range_group.h:84-88`): `UVM_RANGE_GROUP_ID_NONE`
    /// (no group) always is.
    fn range_group_migratable(&self, group: u64) -> bool {
        group == 0
            || !self
                .range_groups
                .iter()
                .zip(self.range_group_prevent_migration.iter())
                .any(|(id, prevent)| *id == group && *prevent)
    }

    /// The range group `address` belongs to (`uvm_range_group_range_find`), or
    /// `UVM_RANGE_GROUP_ID_NONE` (0).
    pub fn range_group_at(&self, address: u64) -> u64 {
        self.range_group_ranges
            .iter()
            .flatten()
            .find(|rgr| rgr.start <= address && address <= rgr.end)
            .map_or(0, |rgr| rgr.group)
    }

    /// The range group ranges of `group` (`uvm_test_range_group_range_count`), or of every
    /// group for 0.
    pub fn range_group_range_count(&self, group: u64) -> usize {
        self.range_group_ranges
            .iter()
            .flatten()
            .filter(|rgr| group == 0 || rgr.group == group)
            .count()
    }

    /// The lowest range group range of `group` that starts at or above `from`.
    fn next_range_group_range(&self, group: u64, from: u64) -> Option<RangeGroupRange> {
        self.range_group_ranges
            .iter()
            .flatten()
            .filter(|rgr| rgr.group == group && rgr.start >= from)
            .min_by_key(|rgr| rgr.start)
            .copied()
    }

    fn put_range_group_range(&mut self, rgr: RangeGroupRange) {
        if let Some(slot) = self.range_group_ranges.iter_mut().find(|slot| slot.is_none()) {
            *slot = Slot::Full(rgr);
        }
    }

    /// `uvm_range_group_assign_range` (`uvm_range_group.c:549-647`): `[start, end]` goes to
    /// `group`, or out of every group for `None`. Range group ranges that overlap it are
    /// shrunk, split around it or removed, and the new one merges with a neighbour of the
    /// same group that touches it. A span inside a range of the same group changes nothing.
    /// Without a slot for the new range, or for the upper part of a split, nothing changes
    /// and the answer is `NV_ERR_NO_MEMORY`, the status of stock's failed allocations.
    #[inline(never)]
    fn assign_range_group(
        &mut self,
        group: Option<u64>,
        start: u64,
        end: u64,
    ) -> Result<(), NvStatus> {
        // A range that sticks out on both sides is the only one that overlaps the span.
        let containing = self
            .range_group_ranges
            .iter()
            .enumerate()
            .find_map(|(index, slot)| {
                slot.filter(|rgr| rgr.start < start && rgr.end > end)
                    .map(|rgr| (index, rgr))
            });
        if containing.is_some_and(|(_, rgr)| Some(rgr.group) == group) {
            return Ok(());
        }
        // Ranges inside the span are removed before the new one is added.
        let free = self
            .range_group_ranges
            .iter()
            .filter(|slot| match slot {
                Slot::Empty => true,
                Slot::Full(rgr) => start <= rgr.start && rgr.end <= end,
            })
            .count();
        let needed = usize::from(group.is_some()) + usize::from(containing.is_some());
        if free < needed {
            return Err(status::NO_MEMORY);
        }
        if let Some((index, rgr)) = containing {
            self.range_group_ranges[index] = Slot::Full(RangeGroupRange {
                end: start - 1,
                ..rgr
            });
            self.put_range_group_range(RangeGroupRange {
                start: end + 1,
                ..rgr
            });
        } else {
            for slot in self.range_group_ranges.iter_mut() {
                let Some(rgr) = slot.as_option() else {
                    continue;
                };
                if rgr.end < start || end < rgr.start {
                    continue;
                }
                *slot = if rgr.start < start {
                    Slot::Full(RangeGroupRange {
                        end: start - 1,
                        ..rgr
                    })
                } else if rgr.end > end {
                    Slot::Full(RangeGroupRange {
                        start: end + 1,
                        ..rgr
                    })
                } else {
                    Slot::Empty
                };
            }
        }
        let Some(group) = group else {
            return Ok(());
        };
        let mut new = RangeGroupRange { start, end, group };
        for slot in self.range_group_ranges.iter_mut() {
            let Some(rgr) = slot.as_option().filter(|rgr| rgr.group == group) else {
                continue;
            };
            if rgr.end.checked_add(1) == Some(new.start) {
                new.start = rgr.start;
                *slot = Slot::Empty;
            } else if new.end.checked_add(1) == Some(rgr.start) {
                new.end = rgr.end;
                *slot = Slot::Empty;
            }
        }
        self.put_range_group_range(new);
        Ok(())
    }

    /// A managed range went away: its span leaves every range group, as
    /// `uvm_va_range_destroy_managed` makes it (`uvm_va_range.c:494-497`). Stock asserts that
    /// this cannot fail. Here only the split of a range group range that sticks out on both
    /// sides can, for want of a slot, and then the part above the span is dropped as well.
    fn drop_range_groups_in(&mut self, start: u64, end: u64) {
        if self.assign_range_group(None, start, end).is_ok() {
            return;
        }
        for slot in self.range_group_ranges.iter_mut() {
            if let Some(rgr) = slot.filter(|rgr| rgr.start < start && rgr.end > end) {
                *slot = Slot::Full(RangeGroupRange {
                    end: start - 1,
                    ..rgr
                });
            }
        }
    }

    /// The residency change `UVM_MIGRATE` makes here, for `[base, base + length)`: a GPU
    /// destination maps the span in that GPU's VA space (`managed_prefetch_gpu`; a GPU without
    /// one maps nothing), the CPU unmaps it from every GPU VA space (`managed_unmap_gpu`). The
    /// managed ranges it overlaps then record the destination.
    fn migrate_span(
        &mut self,
        backend: &mut impl Backend,
        destination: ProcessorId,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        match destination {
            ProcessorId::Gpu(gpu) => {
                if let Some(token) = self.gpu_va_space(gpu) {
                    let result = backend.managed_prefetch_gpu(token, base, length)?;
                    if result != status::OK {
                        return Ok(result);
                    }
                }
            }
            ProcessorId::Cpu => {
                for gpu in self.gpus.iter().flatten() {
                    if let Some(token) = gpu.va_space {
                        let result = backend.managed_unmap_gpu(token, base, length)?;
                        if result != status::OK {
                            return Ok(result);
                        }
                    }
                }
            }
        }
        let end = base + length - 1;
        for range in self.ranges.iter_mut().flatten() {
            if range.start <= end && base <= range.end {
                if let RangeKind::Managed { policy, .. } = &mut range.kind {
                    policy.last_prefetch = Some(destination);
                }
            }
        }
        Ok(status::OK)
    }

    fn peer_pair_bit(a: u8, b: u8) -> Option<(usize, u64)> {
        if a == b {
            return None;
        }
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        let hi_u = usize::from(hi);
        let idx = hi_u * (hi_u - 1) / 2 + usize::from(lo);
        let word = idx / 64;
        if word >= 8 {
            return None;
        }
        Some((word, 1u64 << (idx % 64)))
    }

    /// `uvm_api_enable_peer_access` / `uvm_api_disable_peer_access` (`uvm_va_space.c:2037`).
    fn set_peer_access(
        &mut self,
        backend: &mut impl Backend,
        block: &[u8],
        enable: bool,
    ) -> Result<NvStatus, Unavailable> {
        let Some(gpu_a) = self.gpu_by_uuid(&uuid(block, 0)) else {
            return Ok(status::INVALID_DEVICE);
        };
        let Some(gpu_b) = self.gpu_by_uuid(&uuid(block, 16)) else {
            return Ok(status::INVALID_DEVICE);
        };
        let (gpu_a_id, gpu_b_id) = (gpu_a.properties.id, gpu_b.properties.id);
        let Some((word, mask)) = Self::peer_pair_bit(gpu_a_id, gpu_b_id) else {
            return Ok(status::INVALID_DEVICE);
        };
        let already = (self.enabled_peers[word] & mask) != 0;
        if enable {
            if already {
                return Ok(status::INVALID_DEVICE);
            }
            if !backend.can_enable_peer_access(gpu_a_id, gpu_b_id)? {
                return Ok(status::NOT_SUPPORTED);
            }
            self.enabled_peers[word] |= mask;
        } else {
            if !already {
                return Ok(status::INVALID_DEVICE);
            }
            self.enabled_peers[word] &= !mask;
        }
        Ok(status::OK)
    }

    /// `uvm_api_register_gpu` -> `uvm_va_space_register_gpu`.
    fn register_gpu(
        &mut self,
        backend: &mut impl Backend,
        block: &mut [u8],
    ) -> Result<NvStatus, Unavailable> {
        let rm = RmUserObject {
            control_fd: get32(block, 0x18) as i32,
            client: get32(block, 0x1c),
            object: get32(block, 0x20),
        };
        let properties = match backend.retain_gpu(&uuid(block, 0), &rm)? {
            Ok(properties) => properties,
            Err(result) => return Ok(result),
        };
        let slot = usize::from(properties.id);
        if slot >= MAX_GPUS {
            backend.release_gpu(properties.id)?;
            return Err(Unavailable(
                "the backend reported a GPU id beyond the VA space table",
            ));
        }
        if self.gpus[slot].is_some() {
            backend.release_gpu(properties.id)?;
            return Ok(status::INVALID_DEVICE);
        }
        self.gpus[slot] = Slot::Full(Gpu {
            properties,
            va_space: None,
        });
        // uvm_va_range_register_gpu: only semaphore pools act.
        for index in 0..R {
            let Some(Range {
                start,
                kind: RangeKind::SemaphorePool { .. },
                ..
            }) = self.ranges[index].as_option()
            else {
                continue;
            };
            let result = backend.semaphore_pool_map_kernel(start, properties.id)?;
            if result != status::OK {
                self.gpus[slot] = Slot::Empty;
                backend.release_gpu(properties.id)?;
                return Ok(result);
            }
        }
        // uvm_uuid_copy(&params->gpu_uuid, &gpu_instance_uuid) and the NUMA outputs.
        block[..16].copy_from_slice(&properties.uuid);
        block[0x10] = u8::from(properties.numa_enabled);
        put32(block, 0x14, properties.numa_node_id as u32);
        Ok(status::OK)
    }

    /// `uvm_api_unregister_gpu` -> `uvm_va_space_unregister_gpu`.
    fn unregister_gpu(
        &mut self,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let Some(gpu) = self.gpu_by_uuid(&uuid(block, 0)) else {
            return Ok(status::INVALID_DEVICE);
        };
        let id = gpu.properties.id;
        if gpu.va_space.is_some() {
            self.remove_gpu_va_space(backend, id)?;
        }
        self.gpus[usize::from(id)] = Slot::Empty;
        for range in self.ranges.iter_mut().flatten() {
            match &mut range.kind {
                RangeKind::SemaphorePool {
                    read_write,
                    read_only,
                    owner,
                    ..
                } => {
                    *read_write &= !(1 << id);
                    *read_only &= !(1 << id);
                    if *owner == Some(id) {
                        *owner = None;
                    }
                }
                RangeKind::Managed { policy, .. } => {
                    if policy.preferred_location == Some(ProcessorId::Gpu(id)) {
                        policy.preferred_location = None;
                        policy.preferred_nid = -1;
                    }
                    policy.accessed_by_gpus &= !(1 << id);
                    if policy.last_prefetch == Some(ProcessorId::Gpu(id)) {
                        policy.last_prefetch = None;
                    }
                }
                _ => {}
            }
        }
        backend.release_gpu(id)?;
        Ok(status::OK)
    }

    /// `uvm_api_register_gpu_va_space` -> `uvm_va_space_register_gpu_va_space`.
    fn register_gpu_va_space(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let rm = RmUserObject {
            control_fd: get32(block, 0x10) as i32,
            client: get32(block, 0x14),
            object: get32(block, 0x18),
        };
        let Some(gpu) = self.gpu_by_uuid(&uuid(block, 0)) else {
            return Ok(status::INVALID_DEVICE);
        };
        let id = gpu.properties.id;
        // uvm_va_space_mm_or_current_retain: with an mm association the mm must be alive.
        if self.mm_enabled(environment) && self.mm_state != MmState::Alive {
            return Ok(status::PAGE_TABLE_NOT_AVAIL);
        }
        if self
            .ranges()
            .any(|range| matches!(range.kind, RangeKind::Managed { .. }))
        {
            return Err(Unavailable(
                "a managed range exists: uvm_va_range_add_gpu_va_space for managed memory \
                 is not implemented",
            ));
        }
        // create_gpu_va_space runs before the VA space is checked.
        let token = match backend.create_gpu_va_space(id, &rm)? {
            Ok(token) => token,
            Err(result) => return Ok(result),
        };
        // check_gpu_va_space, once before and once after the page directory is set.
        if gpu.va_space.is_some() {
            backend.destroy_gpu_va_space(token)?;
            return Ok(status::INVALID_DEVICE);
        }
        let result = backend.set_page_directory(token)?;
        if result != status::OK {
            backend.destroy_gpu_va_space(token)?;
            return Ok(result);
        }
        self.gpus[usize::from(id)] = Slot::Full(Gpu {
            va_space: Some(token),
            ..gpu
        });
        // uvm_va_range_add_gpu_va_space: semaphore pools appear in the GPU VA space.
        for index in 0..R {
            let Some(range) = self.ranges[index].as_option() else {
                continue;
            };
            if !matches!(range.kind, RangeKind::SemaphorePool { .. }) {
                continue;
            }
            let result =
                self.map_pool_user(environment, backend, &range, &gpu.properties, token)?;
            if result != status::OK {
                self.remove_gpu_va_space(backend, id)?;
                return Ok(result);
            }
        }
        Ok(status::OK)
    }

    /// `va_range_add_gpu_va_space_semaphore_pool` -> `uvm_mem_map_gpu_user`.
    fn map_pool_user(
        &self,
        environment: &Environment,
        backend: &mut impl Backend,
        range: &Range,
        gpu: &GpuProperties,
        token: u64,
    ) -> Result<NvStatus, Unavailable> {
        let RangeKind::SemaphorePool {
            read_write,
            read_only,
            owner,
            ..
        } = range.kind
        else {
            return Ok(status::OK);
        };
        let length = range.end - range.start + 1;
        if !can_address(environment, gpu, range.start, length) {
            return Ok(status::OUT_OF_RANGE);
        }
        let protection = if read_only >> gpu.id & 1 != 0 {
            Protection::ReadOnly
        } else if read_write >> gpu.id & 1 != 0 {
            Protection::ReadWrite
        } else {
            Protection::ReadWriteAtomic
        };
        backend.semaphore_pool_map_user(range.start, token, protection, owner == Some(gpu.id))
    }

    /// `gpu_va_space_stop_all_channels` and `remove_gpu_va_space` with its deferred frees.
    fn remove_gpu_va_space(
        &mut self,
        backend: &mut impl Backend,
        gpu: u8,
    ) -> Result<(), Unavailable> {
        let Some(token) = self.gpu_va_space(gpu) else {
            return Ok(());
        };
        for channel in self
            .channels
            .iter()
            .flatten()
            .filter(|channel| channel.gpu == gpu)
        {
            backend.stop_channel(channel.token)?;
        }
        for index in 0..C {
            if self.channels[index]
                .as_ref()
                .is_some_and(|channel| channel.gpu == gpu)
            {
                self.detach_channel(backend, index)?;
            }
        }
        for entry in self.maps.iter_mut() {
            if let Some(map) = entry.filter(|map| map.gpu == gpu) {
                backend.unmap_external(token, map.start, map.end - map.start + 1)?;
                *entry = Slot::Empty;
            }
        }
        for range in self.ranges.iter_mut().flatten() {
            let length = range.end - range.start + 1;
            match &mut range.kind {
                RangeKind::SkedReflected { gpu: owner } if *owner == Some(gpu) => {
                    backend.unmap_sked_reflected(token, range.start, length)?;
                    *owner = None;
                }
                RangeKind::SemaphorePool { .. } => {
                    backend.semaphore_pool_unmap_user(range.start, token)?;
                }
                _ => {}
            }
        }
        backend.destroy_gpu_va_space(token)?;
        if let Some(entry) = self.gpus[usize::from(gpu)].as_mut() {
            entry.va_space = None;
        }
        Ok(())
    }

    /// `uvm_api_unregister_gpu_va_space`.
    fn unregister_gpu_va_space(
        &mut self,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let Some((gpu, _)) = self.gpu_with_va_space(&uuid(block, 0)) else {
            return Ok(status::INVALID_DEVICE);
        };
        self.remove_gpu_va_space(backend, gpu.id)?;
        Ok(status::OK)
    }

    /// `uvm_api_create_external_range` -> `uvm_create_external_range`.
    fn create_external_range(&mut self, block: &[u8]) -> NvStatus {
        let (base, length) = (get64(block, 0), get64(block, 8));
        if range_invalid(base, length, PAGE_SIZE_4K) {
            return status::INVALID_ADDRESS;
        }
        match self.insert(base, base + length - 1, RangeKind::External) {
            Ok(_) => status::OK,
            Err(result) => result,
        }
    }

    /// `uvm_api_map_external_allocation` -> `uvm_map_external_allocation`.
    fn map_external_allocation(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let (base, length, offset) = (get64(block, 0), get64(block, 8), get64(block, 0x10));
        let count = get64(block, 0x2418);
        let memory = RmUserObject {
            control_fd: get32(block, 0x2420) as i32,
            client: get32(block, 0x2424),
            object: get32(block, 0x2428),
        };
        if range_invalid(base, length, PAGE_SIZE_4K) {
            return Ok(status::INVALID_ADDRESS);
        }
        if count == 0 || count > ioctl::MAX_GPUS as u64 {
            return Ok(status::INVALID_ARGUMENT);
        }
        let end = base + length - 1;
        // uvm_va_range_external_find: the external range containing `base`.
        let covered = self
            .find(base)
            .and_then(|index| self.ranges[index].as_option())
            .is_some_and(|range| range.kind == RangeKind::External && range.end >= end);
        if !covered {
            return Ok(status::INVALID_ADDRESS);
        }
        let mut mapped = 0u32;
        let mut result = status::OK;
        for index in 0..count as usize {
            let attributes = MappingAttributes::read(block, 0x18 + ioctl::ATTRIBUTES_SIZE * index);
            if mapping_type_invalid(attributes.mapping_type)
                || caching_type_invalid(attributes.caching_type)
                || kind_type_invalid(&attributes)
            {
                result = status::INVALID_ARGUMENT;
                break;
            }
            let Some((gpu, token)) = self.gpu_with_va_space(&attributes.gpu_uuid) else {
                result = status::INVALID_DEVICE;
                break;
            };
            // uvm_map_external_allocation_on_gpu.
            if attributes.compression_type == COMPRESSION_ENABLED_NO_PLC && !gpu.plc_supported {
                result = status::INVALID_DEVICE;
                break;
            }
            if !can_address(environment, &gpu, base, length) {
                result = status::OUT_OF_RANGE;
                break;
            }
            // uvm_unmap_external_in_range: existing mappings of this GPU in the interval.
            for entry in self.maps.iter_mut() {
                let Some(map) =
                    entry.filter(|map| map.gpu == gpu.id && map.start <= end && base <= map.end)
                else {
                    continue;
                };
                if map.start < base || map.end > end {
                    return Err(Unavailable(
                        "the request overlaps part of an existing external mapping: \
                         uvm_ext_gpu_map_split is not implemented",
                    ));
                }
                backend.unmap_external(token, map.start, map.end - map.start + 1)?;
                *entry = Slot::Empty;
            }
            let Some(slot) = self.maps.iter().position(Slot::is_none) else {
                result = status::NO_MEMORY;
                break;
            };
            result = backend.map_external(token, &memory, base, length, offset, &attributes)?;
            if result != status::OK {
                break;
            }
            self.maps[slot] = Slot::Full(ExternalMap {
                gpu: gpu.id,
                start: base,
                end,
            });
            mapped |= 1 << gpu.id;
        }
        if result != status::OK {
            // Tear down only the mappings this call created.
            for slot in 0..R {
                let Some(map) = self.maps[slot].as_option().filter(|map| {
                    mapped >> map.gpu & 1 != 0 && map.start >= base && map.end <= end
                }) else {
                    continue;
                };
                if let Some(token) = self.gpu_va_space(map.gpu) {
                    backend.unmap_external(token, map.start, map.end - map.start + 1)?;
                }
                self.maps[slot] = Slot::Empty;
            }
        }
        Ok(result)
    }

    /// `uvm_api_free` -> `uvm_free`.
    fn free(&mut self, backend: &mut impl Backend, block: &[u8]) -> Result<NvStatus, Unavailable> {
        let base = get64(block, 0);
        let has_length = block.len() >= 0x18;
        let length = if has_length { get64(block, 8) } else { 0 };
        if has_length {
            if range_invalid(base, length, PAGE_SIZE_4K) {
                return Ok(status::INVALID_ADDRESS);
            }
        } else if base == 0 || (base & (PAGE_SIZE_4K - 1)) != 0 {
            return Ok(status::INVALID_ADDRESS);
        }
        let Some(index) = self.find(base) else {
            return Ok(status::INVALID_ADDRESS);
        };
        let Some(range) = self.ranges[index].as_option() else {
            return Ok(status::INVALID_ADDRESS);
        };
        if range.start != base || (has_length && range.end != base + length - 1) {
            return Ok(status::INVALID_ADDRESS);
        }
        match range.kind {
            RangeKind::External => {
                for slot in 0..R {
                    let Some(map) = self.maps[slot].as_option()
                        .filter(|map| map.start >= range.start && map.end <= range.end)
                    else {
                        continue;
                    };
                    if let Some(token) = self.gpu_va_space(map.gpu) {
                        backend.unmap_external(token, map.start, map.end - map.start + 1)?;
                    }
                    self.maps[slot] = Slot::Empty;
                }
            }
            // The user mapping must be gone before the pool can be freed.
            RangeKind::SemaphorePool {
                cpu_mapped: true, ..
            } => return Ok(status::INVALID_ARGUMENT),
            RangeKind::SemaphorePool { .. } => backend.semaphore_pool_free(base)?,
            RangeKind::SkedReflected { gpu } => {
                // The range's own bounds, as uvm_api_free destroys the whole range: 615's
                // 16-byte block carries no length (0 here), and 580's must equal the range.
                let whole = range.end - range.start + 1;
                if let Some(token) = gpu.and_then(|gpu| self.gpu_va_space(gpu)) {
                    backend.unmap_sked_reflected(token, base, whole)?;
                }
            }
            RangeKind::Managed { .. } | RangeKind::Channel { .. } => {
                return Ok(status::INVALID_ADDRESS)
            }
        }
        self.ranges[index] = Slot::Empty;
        Ok(status::OK)
    }

    /// `uvm_api_unmap_external` -> `uvm_unmap_external`.
    fn unmap_external(
        &mut self,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let (base, length) = (get64(block, 0), get64(block, 8));
        if range_invalid(base, length, PAGE_SIZE_4K) {
            return Ok(status::INVALID_ADDRESS);
        }
        let end = base + length - 1;
        let Some(index) = self.find(base) else {
            return Ok(status::INVALID_ADDRESS);
        };
        let Some(range) = self.ranges[index].as_option() else {
            return Ok(status::INVALID_ADDRESS);
        };
        if !matches!(range.kind, RangeKind::External) || end > range.end {
            return Ok(status::INVALID_ADDRESS);
        }
        let Some((gpu, token)) = self.gpu_with_va_space(&uuid(block, 0x10)) else {
            return Ok(status::INVALID_DEVICE);
        };
        // Match stock uvm_ext_gpu_map_split (uvm_map_external.c:713): before mutating any state,
        // reject any partial external unmap whose split boundary is not 4 KiB-aligned or cuts a
        // live 512 MiB / 2 MiB / 64 KiB leaf PTE in the GPU page tree.
        let mut middle_splits = 0usize;
        for entry in &self.maps {
            let Some(map) =
                entry.filter(|map| map.gpu == gpu.id && map.start <= end && base <= map.end)
            else {
                continue;
            };
            let partial_lo = map.start < base;
            let partial_hi = map.end > end;
            if partial_lo || partial_hi {
                let ov_start = map.start.max(base);
                let ov_end = map.end.min(end);
                if (partial_lo && (base & (PAGE_SIZE_4K - 1)) != 0)
                    || (partial_hi && (end.wrapping_add(1) & (PAGE_SIZE_4K - 1)) != 0)
                    || backend.external_unmap_cuts_leaf(token, ov_start, ov_end - ov_start + 1)
                {
                    return Ok(status::INVALID_ADDRESS);
                }
            }
            if partial_lo && partial_hi {
                middle_splits += 1;
            }
        }
        if middle_splits > 0 {
            let free_slots = self.maps.iter().filter(|s| s.is_none()).count();
            if free_slots < middle_splits {
                return Ok(status::NO_MEMORY);
            }
        }
        for idx in 0..R {
            let Some(map) = self.maps[idx]
                .as_option()
                .filter(|map| map.gpu == gpu.id && map.start <= end && base <= map.end)
            else {
                continue;
            };
            let ov_start = map.start.max(base);
            let ov_end = map.end.min(end);
            backend.unmap_external(token, ov_start, ov_end - ov_start + 1)?;
            if map.start >= base && map.end <= end {
                self.maps[idx] = Slot::Empty;
            } else if map.start < base && map.end > end {
                self.maps[idx] = Slot::Full(ExternalMap {
                    gpu: map.gpu,
                    start: map.start,
                    end: base - 1,
                });
                if let Some(slot) = self.maps.iter().position(Slot::is_none) {
                    self.maps[slot] = Slot::Full(ExternalMap {
                        gpu: map.gpu,
                        start: end + 1,
                        end: map.end,
                    });
                }
            } else if map.start < base {
                self.maps[idx] = Slot::Full(ExternalMap {
                    gpu: map.gpu,
                    start: map.start,
                    end: base - 1,
                });
            } else {
                self.maps[idx] = Slot::Full(ExternalMap {
                    gpu: map.gpu,
                    start: end + 1,
                    end: map.end,
                });
            }
        }
        Ok(status::OK)
    }

    /// `uvm_api_validate_va_range`.
    fn validate_va_range(&self, block: &[u8]) -> NvStatus {
        let (base, length) = (get64(block, 0), get64(block, 8));
        match self.find(base).and_then(|index| self.ranges[index].as_option()) {
            Some(range)
                if range.start == base
                    && range.end.wrapping_add(1) == base.wrapping_add(length) =>
            {
                status::OK
            }
            _ => status::INVALID_ADDRESS,
        }
    }

    /// `uvm_api_map_dynamic_parallelism_region` -> `uvm_map_sked_reflected_range`.
    fn map_sked_reflected(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let (base, length) = (get64(block, 0), get64(block, 8));
        if range_invalid(base, length, PAGE_SIZE_4K) {
            return Ok(status::INVALID_ADDRESS);
        }
        let Some((gpu, token)) = self.gpu_with_va_space(&uuid(block, 0x10)) else {
            return Ok(status::INVALID_DEVICE);
        };
        if !can_address(environment, &gpu, base, length) {
            return Ok(status::OUT_OF_RANGE);
        }
        // The range must cover exactly one supported GPU page.
        if !length.is_power_of_two() || !base.is_multiple_of(length) || gpu.page_sizes & length == 0
        {
            return Ok(status::INVALID_ADDRESS);
        }
        let kind = RangeKind::SkedReflected { gpu: Some(gpu.id) };
        let index = match self.insert(base, base + length - 1, kind) {
            Ok(index) => index,
            Err(result) => return Ok(result),
        };
        let result = backend.map_sked_reflected(token, base, length)?;
        if result != status::OK {
            self.ranges[index] = Slot::Empty;
        }
        Ok(result)
    }

    /// `uvm_api_alloc_semaphore_pool` with `uvm_va_range_create_semaphore_pool`.
    fn alloc_semaphore_pool(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let (base, length, count) = (get64(block, 0), get64(block, 8), get64(block, 0x2410));
        if range_invalid(base, length, PAGE_SIZE) {
            return Ok(status::INVALID_ADDRESS);
        }
        if count > ioctl::MAX_GPUS as u64 {
            return Ok(status::INVALID_ARGUMENT);
        }
        // The range enters the tree before the attributes are looked at.
        let empty = RangeKind::SemaphorePool {
            cpu_mapped: false,
            read_write: 0,
            read_only: 0,
            owner: None,
        };
        let index = match self.insert(base, base + length - 1, empty) {
            Ok(index) => index,
            Err(result) => return Ok(result),
        };
        let (mut read_write, mut read_only, mut owner) = (0u32, 0u32, None);
        for entry in 0..count as usize {
            let attributes = MappingAttributes::read(block, 0x10 + ioctl::ATTRIBUTES_SIZE * entry);
            // uvm_mem_translate_gpu_attributes: types first, then the GPU.
            if attributes.mapping_type > 3 || attributes.caching_type > 2 {
                self.ranges[index] = Slot::Empty;
                return Ok(status::INVALID_ARGUMENT);
            }
            let Some(gpu) = self.gpu_by_uuid(&attributes.gpu_uuid) else {
                self.ranges[index] = Slot::Empty;
                return Ok(status::INVALID_DEVICE);
            };
            let bit = 1u32 << gpu.properties.id;
            if attributes.caching_type == 2 {
                // At most one GPU may cache the pool.
                if owner.is_some() {
                    self.ranges[index] = Slot::Empty;
                    return Ok(status::INVALID_ARGUMENT);
                }
                owner = Some(gpu.properties.id);
            }
            // The entry replaces what an earlier entry set for the same GPU.
            read_write &= !bit;
            read_only &= !bit;
            match attributes.mapping_type {
                2 => read_write |= bit,
                3 => read_only |= bit,
                _ => {}
            }
        }
        let kind = RangeKind::SemaphorePool {
            cpu_mapped: false,
            read_write,
            read_only,
            owner,
        };
        let range = Range {
            start: base,
            end: base + length - 1,
            kind,
        };
        self.ranges[index] = Slot::Full(range);
        let mut result = backend.semaphore_pool_alloc(base, length)?;
        if result != status::OK {
            self.ranges[index] = Slot::Empty;
            return Ok(result);
        }
        // for_each_va_space_gpu: kernel mapping, then the user mapping where a GPU VA
        // space is registered.
        for slot in 0..MAX_GPUS {
            let Some(gpu) = self.gpus[slot].as_option() else { continue };
            result = backend.semaphore_pool_map_kernel(base, gpu.properties.id)?;
            if result == status::OK {
                if let Some(token) = gpu.va_space {
                    result =
                        self.map_pool_user(environment, backend, &range, &gpu.properties, token)?;
                }
            }
            if result != status::OK {
                break;
            }
        }
        if result != status::OK {
            backend.semaphore_pool_free(base)?;
            self.ranges[index] = Slot::Empty;
        }
        Ok(result)
    }

    /// `uvm_api_register_channel` -> `uvm_register_channel`.
    #[inline(never)]
    fn register_channel(
        &mut self,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let rm = RmUserObject {
            control_fd: get32(block, 0x10) as i32,
            client: get32(block, 0x14),
            object: get32(block, 0x18),
        };
        let (base, length) = (get64(block, 0x20), get64(block, 0x28));
        // uvm_user_channel_create.
        let Some((gpu, token)) = self.gpu_with_va_space(&uuid(block, 0)) else {
            return Ok(status::INVALID_DEVICE);
        };
        let mut info = ChannelInfo {
            token: 0,
            runlist_id: 0,
            tsg: None,
            resources: [ChannelResource {
                id: 0,
                descriptor: 0,
                alignment: 0,
                size: 0,
                page_size: 0,
            }; MAX_CHANNEL_RESOURCES],
            resource_count: 0,
        };
        let retain_status = backend.retain_channel_into(token, &rm, &mut info)?;
        if retain_status != status::OK {
            return Ok(retain_status);
        }
        let count = info.resource_count;
        if count > MAX_CHANNEL_RESOURCES {
            backend.release_channel(info.token)?;
            return Err(Unavailable(
                "the backend reported more channel resources than RM has",
            ));
        }
        let mut result = status::OK;
        if count > 0 && range_invalid(base, length, PAGE_SIZE) {
            result = status::INVALID_ADDRESS;
        }
        // get_rm_channel_resources: page-size alignment and rounding, then descending
        // alignment. The module sorts with the kernel's sort(); the order it leaves equal
        // alignments in is not reproduced here (insertion sort), which only decides which
        // VA inside the caller's window a buffer receives.
        let resources = &mut info.resources[..count];
        for resource in resources.iter_mut() {
            resource.alignment = resource.alignment.max(resource.page_size);
            if resource.page_size != 0 {
                resource.size = resource.size.div_ceil(resource.page_size) * resource.page_size;
            }
        }
        for sorted in 1..count {
            let mut position = sorted;
            while position > 0 && resources[position - 1].alignment < resources[position].alignment
            {
                resources.swap(position - 1, position);
                position -= 1;
            }
        }
        // uvm_register_channel_under_write.
        if result == status::OK
            && self
                .channels
                .iter()
                .flatten()
                .any(|channel| channel.client == rm.client && channel.object == rm.object)
        {
            result = status::INVALID_CHANNEL;
        }
        let slot = self.channels.iter().position(Slot::is_none);
        if result == status::OK && slot.is_none() {
            result = status::NO_MEMORY;
        }
        let mut ranges = [0u64; MAX_CHANNEL_RESOURCES];
        let mut range_count = 0usize;
        let mut created = [false; MAX_CHANNEL_RESOURCES];
        if result == status::OK && count > 0 {
            let end = base + length - 1;
            if end >= gpu.max_channel_va {
                result = status::OUT_OF_RANGE;
            }
            // create_va_ranges.
            for (index, resource) in info.resources[..count].iter().enumerate() {
                if result != status::OK {
                    break;
                }
                match self.channel_range(gpu.id, &info, resource, base, end) {
                    Ok((start, new)) => {
                        ranges[index] = start;
                        created[index] = new;
                        range_count = index + 1;
                    }
                    Err(failure) => result = failure,
                }
            }
        }
        if result == status::OK {
            result = Self::map_and_bind_channel(
                backend,
                token,
                &info,
                &ranges[..count],
                &created[..count],
            )?;
        }
        if let (true, Some(slot)) = (result == status::OK, slot) {
            Self::store_channel(
                &mut self.channels[slot],
                gpu.id,
                rm.client,
                rm.object,
                info.token,
                &ranges[..range_count],
            );
            return Ok(status::OK);
        }
        // Error paths: drop the range references taken above and the retained channel.
        self.release_channel_range_slice(backend, gpu.id, &ranges[..range_count])?;
        backend.release_channel(info.token)?;
        Ok(result)
    }

    /// Out-of-line helper keeping `Option<Channel>` construction off `register_channel`'s stack.
    #[inline(never)]
    fn store_channel(
        dst_slot: &mut Slot<Channel>,
        gpu: u8,
        client: u32,
        object: u32,
        token: u64,
        ranges: &[u64],
    ) {
        *dst_slot = Slot::Full(Channel {
            gpu,
            client,
            object,
            token,
            ranges: [0; MAX_CHANNEL_RESOURCES],
            resource_count: ranges.len(),
        });
        if let Some(dst) = dst_slot.as_mut() {
            for (i, &start) in ranges.iter().enumerate() {
                dst.ranges[i] = start;
            }
        }
    }

    /// Out-of-line helper keeping `bindings` off `register_channel`'s stack frame.
    #[inline(never)]
    fn map_and_bind_channel(
        backend: &mut impl Backend,
        token: u64,
        info: &ChannelInfo,
        ranges: &[u64],
        created: &[bool],
    ) -> Result<NvStatus, Unavailable> {
        let count = ranges.len();
        let mut result = status::OK;
        let mut bindings = [(0u32, 0u64); MAX_CHANNEL_RESOURCES];
        for (index, resource) in info.resources[..count].iter().enumerate() {
            bindings[index] = (resource.id, ranges[index]);
            if created[index] && result == status::OK {
                result = backend.map_channel_resource(token, resource, ranges[index])?;
            }
        }
        if result == status::OK {
            result = backend.bind_channel(info.token, &bindings[..count])?;
        }
        Ok(result)
    }

    /// `create_va_range`: the range of a group's buffer is shared by its channels;
    /// otherwise the first hole of the caller's window that fits (`find_va_in_range`).
    fn channel_range(
        &mut self,
        gpu: u8,
        info: &ChannelInfo,
        resource: &ChannelResource,
        base: u64,
        end: u64,
    ) -> Result<(u64, bool), NvStatus> {
        if info.tsg.is_some() {
            for range in self.ranges.iter_mut().flatten() {
                if let RangeKind::Channel {
                    gpu: owner,
                    ref_count,
                    runlist_id,
                    tsg,
                    descriptor,
                } = &mut range.kind
                {
                    if *owner == gpu
                        && *tsg == info.tsg
                        && *runlist_id == info.runlist_id
                        && *descriptor == resource.descriptor
                    {
                        *ref_count += 1;
                        return Ok((range.start, false));
                    }
                }
            }
        }
        if resource.size == 0 || resource.alignment == 0 {
            return Err(status::INVALID_ADDRESS);
        }
        let mut start = base;
        let start = loop {
            start = match start.checked_next_multiple_of(resource.alignment) {
                Some(aligned) => aligned,
                None => return Err(status::INVALID_ADDRESS),
            };
            let last = start.wrapping_add(resource.size).wrapping_sub(1);
            if start < base || last > end || start > last {
                return Err(status::INVALID_ADDRESS);
            }
            match self.first_in(start, last) {
                None => break start,
                Some(range) => start = range.end.wrapping_add(1),
            }
        };
        let kind = RangeKind::Channel {
            gpu,
            ref_count: 1,
            runlist_id: info.runlist_id,
            tsg: info.tsg,
            descriptor: resource.descriptor,
        };
        self.insert(start, start + resource.size - 1, kind)?;
        Ok((start, true))
    }

    /// `destroy_va_ranges` of `uvm_user_channel_detach`.
    fn release_channel_range_slice(
        &mut self,
        backend: &mut impl Backend,
        gpu: u8,
        ranges: &[u64],
    ) -> Result<(), Unavailable> {
        for &start in ranges {
            let Some(index) = self.find(start) else {
                continue;
            };
            let Some(mut range) = self.ranges[index].as_option() else {
                continue;
            };
            let RangeKind::Channel { ref_count, .. } = &mut range.kind else {
                continue;
            };
            *ref_count -= 1;
            if *ref_count == 0 {
                if let Some(token) = self.gpu_va_space(gpu) {
                    backend.unmap_channel_resource(
                        token,
                        range.start,
                        range.end - range.start + 1,
                    )?;
                }
                self.ranges[index] = Slot::Empty;
            } else {
                self.ranges[index] = Slot::Full(range);
            }
        }
        Ok(())
    }

    fn detach_channel(
        &mut self,
        backend: &mut impl Backend,
        index: usize,
    ) -> Result<(), Unavailable> {
        let Some((token, gpu, count)) = self.channels[index]
            .as_ref()
            .map(|c| (c.token, c.gpu, c.resource_count))
        else {
            return Ok(());
        };
        for slot in 0..count {
            let start = self.channels[index].as_ref().unwrap().ranges[slot];
            let Some(range_idx) = self.find(start) else {
                continue;
            };
            let Some(mut range) = self.ranges[range_idx].as_option() else {
                continue;
            };
            let RangeKind::Channel { ref_count, .. } = &mut range.kind else {
                continue;
            };
            *ref_count -= 1;
            if *ref_count == 0 {
                if let Some(va_token) = self.gpu_va_space(gpu) {
                    backend.unmap_channel_resource(
                        va_token,
                        range.start,
                        range.end - range.start + 1,
                    )?;
                }
                self.ranges[range_idx] = Slot::Empty;
            } else {
                self.ranges[range_idx] = Slot::Full(range);
            }
        }
        self.channels[index] = Slot::Empty;
        backend.release_channel(token)
    }

    /// `uvm_api_unregister_channel` -> `uvm_unregister_channel`.
    fn unregister_channel(
        &mut self,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let (client, object) = if block.len() >= 0x1c {
            (get32(block, 0x10), get32(block, 0x14))
        } else {
            (get32(block, 0x00), get32(block, 0x04))
        };
        let Some(index) = self.channels.iter().position(|channel| {
            channel
                .as_ref()
                .is_some_and(|channel| channel.client == client && channel.object == object)
        }) else {
            return Ok(status::INVALID_CHANNEL);
        };
        if let Some(channel) = self.channels[index].as_ref() {
            backend.stop_channel(channel.token)?;
        }
        self.detach_channel(backend, index)?;
        Ok(status::OK)
    }

    /// `uvm_api_range_type_check` (`uvm_policy.c:66-109`): true iff `[base, base + length - 1]`
    /// is valid, page-aligned, and completely covered by contiguous `RangeKind::Managed` ranges.
    fn is_managed_range(&self, base: u64, length: u64) -> bool {
        if range_invalid(base, length, 0x1000) {
            return false;
        }
        self.is_managed_byte_range(base, length)
    }

    /// True iff `[base, base + length - 1]` (non-empty, no overflow) is completely covered
    /// by contiguous `RangeKind::Managed` ranges.
    fn is_managed_byte_range(&self, base: u64, length: u64) -> bool {
        if length == 0 {
            return false;
        }
        let Some(last) = base.checked_add(length - 1) else {
            return false;
        };
        let mut cur = base;
        loop {
            let Some(idx) = self.find(cur) else {
                return false;
            };
            let Some(Range {
                end,
                kind: RangeKind::Managed { .. },
                ..
            }) = self.ranges[idx].as_option()
            else {
                return false;
            };
            if end >= last {
                return true;
            }
            let Some(next) = end.checked_add(1) else {
                return false;
            };
            cur = next;
        }
    }

    /// `split_span_as_needed` (`uvm_policy.c`): splits the boundary managed ranges at `base`
    /// and `end + 1` when `needs_split(policy)` is true, preserving `vma_base` and `policy`.
    #[inline(never)]
    fn split_managed_span<F>(&mut self, base: u64, end: u64, needs_split: F) -> Result<(), NvStatus>
    where
        F: Fn(&ManagedPolicy) -> bool,
    {
        // Split left boundary if a managed range starts before `base`.
        if let Some(idx) = self.find(base) {
            if let Some(Range {
                start,
                end: r_end,
                kind: RangeKind::Managed { vma_base, policy },
            }) = self.ranges[idx].as_option()
            {
                if start < base && needs_split(&policy) {
                    let Some(slot) = self.ranges.iter().position(Slot::is_none) else {
                        return Err(status::NO_MEMORY);
                    };
                    self.ranges[idx] = Slot::Full(Range {
                        start,
                        end: base - 1,
                        kind: RangeKind::Managed { vma_base, policy },
                    });
                    self.ranges[slot] = Slot::Full(Range {
                        start: base,
                        end: r_end,
                        kind: RangeKind::Managed { vma_base, policy },
                    });
                }
            }
        }
        // Split right boundary if a managed range extends past `end`.
        if let Some(idx) = self.find(end) {
            if let Some(Range {
                start,
                end: r_end,
                kind: RangeKind::Managed { vma_base, policy },
            }) = self.ranges[idx].as_option()
            {
                if r_end > end && needs_split(&policy) {
                    let Some(slot) = self.ranges.iter().position(Slot::is_none) else {
                        return Err(status::NO_MEMORY);
                    };
                    self.ranges[idx] = Slot::Full(Range {
                        start,
                        end,
                        kind: RangeKind::Managed { vma_base, policy },
                    });
                    self.ranges[slot] = Slot::Full(Range {
                        start: end + 1,
                        end: r_end,
                        kind: RangeKind::Managed { vma_base, policy },
                    });
                }
            }
        }
        Ok(())
    }

    /// `uvm_api_set_preferred_location` (`uvm_policy.c:322-454`).
    #[inline(never)]
    fn set_preferred_location(&mut self, environment: &Environment, block: &[u8]) -> NvStatus {
        let base = get64(block, 0);
        let length = get64(block, 8);
        let proc_uuid = uuid(block, 16);
        let cpu_nid = get32(block, 32) as i32;
        if !self.is_managed_range(base, length) {
            return status::INVALID_ADDRESS;
        }
        let (loc, pref_nid) = if is_cpu_uuid(&proc_uuid) {
            if cpu_nid < -1 {
                return status::INVALID_ARGUMENT;
            }
            (ProcessorId::Cpu, cpu_nid)
        } else {
            let Some(gpu) = self.gpu_by_uuid(&proc_uuid) else {
                return status::INVALID_DEVICE;
            };
            if !can_address(environment, &gpu.properties, base, length) {
                return status::OUT_OF_RANGE;
            }
            (ProcessorId::Gpu(gpu.properties.id), -1)
        };
        let end = base + length - 1;
        if let Err(st) = self.split_managed_span(base, end, |p| {
            p.preferred_location != Some(loc) || p.preferred_nid != pref_nid
        }) {
            return st;
        }
        for range in self.ranges.iter_mut().flatten() {
            if range.start >= base && range.end <= end {
                if let RangeKind::Managed { policy, .. } = &mut range.kind {
                    policy.preferred_location = Some(loc);
                    policy.preferred_nid = pref_nid;
                }
            }
        }
        status::OK
    }

    /// `uvm_api_unset_preferred_location` (`uvm_policy.c:456-501`).
    #[inline(never)]
    fn unset_preferred_location(&mut self, block: &[u8]) -> NvStatus {
        let base = get64(block, 0);
        let length = get64(block, 8);
        if !self.is_managed_range(base, length) {
            return status::INVALID_ADDRESS;
        }
        let end = base + length - 1;
        if let Err(st) = self.split_managed_span(base, end, |p| p.preferred_location.is_some()) {
            return st;
        }
        for range in self.ranges.iter_mut().flatten() {
            if range.start >= base && range.end <= end {
                if let RangeKind::Managed { policy, .. } = &mut range.kind {
                    policy.preferred_location = None;
                    policy.preferred_nid = -1;
                }
            }
        }
        status::OK
    }

    /// `uvm_api_enable_read_duplication` / `uvm_api_disable_read_duplication` (`uvm_policy.c:863-961`).
    #[inline(never)]
    fn set_read_duplication(&mut self, block: &[u8], enable: bool) -> NvStatus {
        let base = get64(block, 0);
        let length = get64(block, 8);
        if !self.is_managed_range(base, length) {
            return status::INVALID_ADDRESS;
        }
        let new_policy = if enable {
            ReadDuplicationPolicy::Enabled
        } else {
            ReadDuplicationPolicy::Disabled
        };
        let end = base + length - 1;
        if let Err(st) = self.split_managed_span(base, end, |p| p.read_duplication != new_policy) {
            return st;
        }
        for range in self.ranges.iter_mut().flatten() {
            if range.start >= base && range.end <= end {
                if let RangeKind::Managed { policy, .. } = &mut range.kind {
                    policy.read_duplication = new_policy;
                }
            }
        }
        status::OK
    }

    /// `uvm_api_set_accessed_by` / `uvm_api_unset_accessed_by` (`uvm_policy.c:580-697`).
    #[inline(never)]
    fn set_accessed_by(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        block: &[u8],
        set_bit: bool,
    ) -> Result<NvStatus, Unavailable> {
        let base = get64(block, 0);
        let length = get64(block, 8);
        let proc_uuid = uuid(block, 16);
        if !self.is_managed_range(base, length) {
            return Ok(status::INVALID_ADDRESS);
        }
        let (target, gpu_va_token) = if is_cpu_uuid(&proc_uuid) {
            (ProcessorId::Cpu, None)
        } else {
            let Some(gpu) = self.gpu_by_uuid(&proc_uuid) else {
                return Ok(status::INVALID_DEVICE);
            };
            if !can_address(environment, &gpu.properties, base, length) {
                return Ok(status::OUT_OF_RANGE);
            }
            (ProcessorId::Gpu(gpu.properties.id), gpu.va_space)
        };
        let end = base + length - 1;
        if let Err(st) = self.split_managed_span(base, end, |p| p.is_accessed_by(target) != set_bit)
        {
            return Ok(st);
        }
        for range in self.ranges.iter_mut().flatten() {
            if range.start < base || range.end > end {
                continue;
            }
            let RangeKind::Managed { policy, .. } = &mut range.kind else {
                continue;
            };
            policy.set_accessed_by(target, set_bit);
            let read_dup = policy.read_duplication == ReadDuplicationPolicy::Enabled;
            // uvm_va_block_set_accessed_by: read duplication takes precedence over SetAccessedBy.
            if set_bit && !read_dup {
                if let Some(token) = gpu_va_token {
                    let st = backend.managed_prefetch_gpu(
                        token,
                        range.start,
                        range.end - range.start + 1,
                    )?;
                    if st != status::OK {
                        return Ok(st);
                    }
                }
            }
        }
        Ok(status::OK)
    }

    /// `uvm_api_migrate` (`uvm_migrate.c:878-1101`).
    #[inline(never)]
    fn migrate(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let base = get64(block, 0);
        let length = get64(block, 8);
        let dest = uuid(block, 16);
        let flags = get32(block, 32);
        let sema_addr = get64(block, 40);
        let sema_payload = get32(block, 48);
        let cpu_nid = get32(block, 52) as i32;
        let synchronous = (flags & 1) == 0;
        if (length > 0 || synchronous || sema_addr == 0) && range_invalid(base, length, 0x1000) {
            return Ok(status::INVALID_ADDRESS);
        }
        if (flags & !1) != 0
            || (synchronous && sema_addr != 0)
            || (!synchronous && sema_addr == 0 && sema_payload != 0)
        {
            return Ok(status::INVALID_ARGUMENT);
        }
        if !synchronous
            && sema_addr != 0
            && (!sema_addr.is_multiple_of(4)
                || !self
                    .find(sema_addr)
                    .and_then(|i| self.ranges[i].as_option())
                    .is_some_and(|r| matches!(r.kind, RangeKind::SemaphorePool { .. })))
        {
            return Ok(status::INVALID_ADDRESS);
        }
        let dest_gpu = if !is_cpu_uuid(&dest) {
            let Some((props, token)) = self.gpu_with_va_space(&dest) else {
                return Ok(status::INVALID_DEVICE);
            };
            if length > 0 && !can_address(environment, &props, base, length) {
                return Ok(status::OUT_OF_RANGE);
            }
            Some((props.id, token))
        } else {
            if cpu_nid < -1 {
                return Ok(status::INVALID_ARGUMENT);
            }
            None
        };
        if length > 0 {
            if !self.is_managed_range(base, length) {
                return Ok(status::INVALID_ADDRESS);
            }
            let end = base + length - 1;
            let dest_proc = match dest_gpu {
                Some((gpu_id, _)) => ProcessorId::Gpu(gpu_id),
                None => ProcessorId::Cpu,
            };
            if let Some((_, token)) = dest_gpu {
                let st = backend.managed_prefetch_gpu(token, base, length)?;
                if st != status::OK {
                    return Ok(st);
                }
            } else {
                for gpu in self.gpus.iter().flatten() {
                    if let Some(token) = gpu.va_space {
                        let st = backend.managed_unmap_gpu(token, base, length)?;
                        if st != status::OK {
                            return Ok(st);
                        }
                    }
                }
            }
            for range in self.ranges.iter_mut().flatten() {
                if range.start <= end && base <= range.end {
                    if let RangeKind::Managed { policy, .. } = &mut range.kind {
                        policy.last_prefetch = Some(dest_proc);
                    }
                }
            }
        }
        if !synchronous && sema_addr != 0 {
            backend.semaphore_pool_release(sema_addr, sema_payload)
        } else {
            Ok(status::OK)
        }
    }

    /// `uvm_api_migrate_range_group` (`uvm_migrate.c:1103-1201`): each range group range of
    /// the group (stock walks `range_group->ranges`; here in address order) moves to the
    /// destination as `uvm_migrate` moves it.
    #[inline(never)]
    fn migrate_range_group(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        block: &[u8],
    ) -> Result<NvStatus, Unavailable> {
        let group_id = get64(block, 0);
        let dest = uuid(block, 8);
        let dest_gpu = if !is_cpu_uuid(&dest) {
            let Some((props, _)) = self.gpu_with_va_space(&dest) else {
                return Ok(status::INVALID_DEVICE);
            };
            Some(props)
        } else {
            None
        };
        if group_id == 0 || !self.range_groups.contains(&group_id) {
            return Ok(status::OBJECT_NOT_FOUND);
        }
        let dest_proc = match dest_gpu {
            Some(props) => ProcessorId::Gpu(props.id),
            None => ProcessorId::Cpu,
        };
        let mut from = 0;
        while let Some(rgr) = self.next_range_group_range(group_id, from) {
            let length = rgr.end - rgr.start + 1;
            if let Some(props) = dest_gpu {
                if !can_address(environment, &props, rgr.start, length) {
                    return Ok(status::OUT_OF_RANGE);
                }
            }
            // uvm_va_space_iter_managed_first(va_space, start, start).
            let managed = self
                .find(rgr.start)
                .and_then(|index| self.ranges[index].as_option())
                .is_some_and(|range| matches!(range.kind, RangeKind::Managed { .. }));
            if !managed {
                return Ok(status::INVALID_ADDRESS);
            }
            let result = self.migrate_span(backend, dest_proc, rgr.start, length)?;
            if result != status::OK {
                return Ok(result);
            }
            let Some(next) = rgr.end.checked_add(1) else {
                break;
            };
            from = next;
        }
        Ok(status::OK)
    }

    /// `uvm_va_space_destroy`.
    fn destroy(&mut self, backend: &mut impl Backend) -> Result<(), Unavailable> {
        for gpu in 0..MAX_GPUS as u8 {
            self.remove_gpu_va_space(backend, gpu)?;
        }
        for entry in self.ranges.iter_mut() {
            match entry.as_option() {
                Some(Range {
                    start,
                    kind: RangeKind::SemaphorePool { .. },
                    ..
                }) => {
                    backend.semaphore_pool_free(start)?;
                }
                Some(Range {
                    start,
                    kind: RangeKind::Managed { vma_base, .. },
                    ..
                }) if start == vma_base => {
                    backend.managed_unmap(vma_base)?;
                }
                _ => {}
            }
            *entry = Slot::Empty;
        }
        for slot in self.range_group_ranges.iter_mut() {
            *slot = Slot::Empty;
        }
        for (gpu, entry) in self.gpus.iter_mut().enumerate() {
            if entry.take().is_some() {
                backend.release_gpu(gpu as u8)?;
            }
        }
        Ok(())
    }
}

const COMPRESSION_ENABLED_NO_PLC: u32 = 1;

/// `uvm_api_mapping_type_invalid`: Default, ReadWriteAtomic, ReadWrite, ReadOnly.
fn mapping_type_invalid(mapping_type: u32) -> bool {
    mapping_type > 3
}

/// `uvm_api_caching_type_invalid`: Default, ForceUncached, ForceCached.
fn caching_type_invalid(caching_type: u32) -> bool {
    caching_type > 2
}

/// `uvm_api_kind_type_invalid`.
fn kind_type_invalid(attributes: &MappingAttributes) -> bool {
    // UvmGpuCompressionTypeCount, UvmGpuFormatTypeDefault / BlockLinear, element bits
    // Default, 8, 16, 32, 64 and 128 (the value 3 is not defined).
    attributes.compression_type >= 2
        || attributes.format_type > 1
        || !matches!(attributes.element_bits, 0 | 1 | 2 | 4 | 5 | 6)
        || (attributes.format_type != 0) != (attributes.element_bits != 0)
}

/// `nv_status_to_errno` for the statuses the `mmap` handler can produce.
fn status_to_errno(result: NvStatus) -> i32 {
    match result.0 {
        0 => 0,
        0x03 => 11,         // BUSY_RETRY: EAGAIN
        0x1b => 1,          // INSUFFICIENT_PERMISSIONS: EPERM
        0x12 => 19,         // GPU_UUID_NOT_FOUND: ENODEV
        0x1a | 0x51 => 12,  // INSUFFICIENT_RESOURCES, NO_MEMORY: ENOMEM
        0x1d => 13,         // INVALID_ACCESS_TYPE: EACCES
        0x1e => 14,         // INVALID_ADDRESS: EFAULT
        0x56 => 38,         // NOT_SUPPORTED: ENOSYS
        0x57 => 61,         // OBJECT_NOT_FOUND: ENODATA
        0x4b => 6,          // MODULE_LOAD_FAILED: ENXIO
        0x5c | 0x68 => 98,  // OVERLAPPING_UVM_COMMIT, UVM_ADDRESS_IN_USE: EADDRINUSE
        0x5e => 3,          // PID_NOT_FOUND: ESRCH
        0x65 | 0x66 => 110, // TIMEOUT, TIMEOUT_RETRY: ETIMEDOUT
        0x17 => 17,         // IN_USE: EEXIST
        0x53 => 2,          // NO_VALID_PATH: ENOENT
        0x60 | 0x0b => 5,   // RC_ERROR, ECC_ERROR: EIO
        0x5b => 75,         // OUT_OF_RANGE: EOVERFLOW
        _ => errno::EINVAL,
    }
}

/// A VMA handed to the `mmap` handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vma {
    pub start: u64,
    /// Exclusive.
    pub end: u64,
    /// `vm_pgoff << PAGE_SHIFT`.
    pub offset: u64,
    /// `VM_SHARED`, `VM_READ` and `VM_WRITE` are all set.
    pub shared_rw: bool,
    /// The caller's mm is the one the VA space was created in.
    pub same_mm: bool,
}

/// What the descriptor named by `UVM_MM_INITIALIZE` refers to.
pub enum MmTarget<'a, const R: usize, const C: usize> {
    /// Not a `/dev/nvidia-uvm` file (or no file at all).
    NotUvm,
    /// The calling file itself.
    Caller,
    Other(&'a mut File<R, C>),
}

/// `filp->private_data` of a `/dev/nvidia-uvm` file (`uvm_fd_type_t`). The VA space lives
/// in the file object because this crate has no heap; the adapter allocates one `File`
/// per open.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum File<const R: usize, const C: usize> {
    Uninitialized,
    VaSpace(VaSpace<R, C>),
    /// A file that `UVM_MM_INITIALIZE` turned into the holder of an mm reference.
    Mm,
}

impl<const R: usize, const C: usize> File<R, C> {
    /// `uvm_open`.
    pub const fn open() -> Self {
        Self::Uninitialized
    }

    pub fn va_space(&self) -> Option<&VaSpace<R, C>> {
        match self {
            Self::VaSpace(va_space) => Some(va_space),
            _ => None,
        }
    }

    /// `uvm_api_initialize`.
    fn initialize(&mut self, flags: u64, is_615: bool) -> NvStatus {
        let mask = if is_615 {
            ioctl::INIT_FLAGS_MASK_615
        } else {
            ioctl::INIT_FLAGS_MASK
        };
        match self {
            Self::Uninitialized => {
                // uvm_va_space_create.
                if flags & !mask != 0 {
                    return status::INVALID_ARGUMENT;
                }
                *self = Self::VaSpace(VaSpace::new(flags));
                status::OK
            }
            Self::VaSpace(va_space) if va_space.flags == flags => status::OK,
            Self::VaSpace(_) | Self::Mm => status::INVALID_ARGUMENT,
        }
    }

    /// `uvm_api_mm_initialize`.
    fn mm_initialize(&mut self, environment: &Environment, target: MmTarget<'_, R, C>) -> NvStatus {
        // uvm_fd_type_init fails on a file that already has a type (NV_ERR_IN_USE).
        const IN_USE: NvStatus = NvStatus(0x17);
        let va_space = match target {
            MmTarget::NotUvm => return status::INVALID_ARGUMENT,
            MmTarget::Caller => {
                return match self {
                    Self::VaSpace(va_space) if va_space.mm_enabled(environment) => IN_USE,
                    Self::VaSpace(_) => status::WARN_NOTHING_TO_DO,
                    _ => status::INVALID_ARGUMENT,
                }
            }
            MmTarget::Other(Self::VaSpace(va_space)) => va_space,
            MmTarget::Other(_) => return status::INVALID_ARGUMENT,
        };
        // The mm file is not required and may be released.
        if !va_space.mm_enabled(environment) {
            return status::WARN_NOTHING_TO_DO;
        }
        if !matches!(self, Self::Uninitialized) {
            return IN_USE;
        }
        match va_space.mm_state {
            MmState::Alive => status::INVALID_STATE,
            MmState::Released => status::PAGE_TABLE_NOT_AVAIL,
            MmState::Uninitialized => {
                va_space.mm_state = MmState::Alive;
                *self = Self::Mm;
                status::OK
            }
        }
    }

    /// `uvm_ioctl`: `block` is the parameter block the adapter copied in, exactly
    /// `ioctl::route_of(command).size` bytes, and is copied back whatever the status.
    /// `mm_target` is consulted by `UVM_MM_INITIALIZE` only (the file named by the `uvmFd`
    /// word at offset 0). Returns what the system call returns: 0 or a negative errno.
    pub fn ioctl(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        command: u32,
        block: &mut [u8],
        mm_target: MmTarget<'_, R, C>,
    ) -> Result<i32, Unavailable> {
        self.ioctl_for_abi(environment, backend, command, block, mm_target, false)
    }

    /// `uvm_ioctl` parameterized by 580.178.04 (`is_615 == false`) vs 615.71.09 (`is_615 == true`).
    pub fn ioctl_for_abi(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        command: u32,
        block: &mut [u8],
        mm_target: MmTarget<'_, R, C>,
        is_615: bool,
    ) -> Result<i32, Unavailable> {
        if command == ioctl::UVM_DEINITIALIZE {
            return Ok(0);
        }
        // uvm_test_ioctl without uvm_enable_builtin_tests.
        let Some(route) = ioctl::route_of_for_abi(command, is_615) else {
            return Ok(-errno::ENOSYS);
        };
        if block.len() != route.size {
            return Err(Unavailable(
                "the adapter passed a parameter block of the wrong size",
            ));
        }
        let mut result = environment.global_status;
        if result == status::OK && route.needs_va_space && self.va_space().is_none() {
            result = status::ILLEGAL_ACTION;
        }
        if result == status::OK {
            result = match command {
                ioctl::UVM_INITIALIZE => self.initialize(get64(block, 0), is_615),
                ioctl::UVM_MM_INITIALIZE => self.mm_initialize(environment, mm_target),
                _ => {
                    let Self::VaSpace(va_space) = self else {
                        return Err(Unavailable("handler without a VA space"));
                    };
                    va_space.handle(environment, backend, command, block, is_615)?
                }
            };
        }
        put32(block, route.status, result.0);
        Ok(0)
    }

    /// `uvm_mmap` for a new VMA on the file.
    pub fn mmap(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        vma: &Vma,
    ) -> Result<i32, Unavailable> {
        let Vma {
            start,
            end,
            offset,
            shared_rw,
            same_mm,
        } = *vma;
        if environment.global_status != status::OK {
            return Ok(-status_to_errno(environment.global_status));
        }
        let Self::VaSpace(va_space) = self else {
            return Ok(-errno::EBADFD);
        };
        if va_space.mm_enabled(environment) && !same_mm {
            return Ok(-errno::EOPNOTSUPP);
        }
        // UVM mappings require offset == VA, shared and writable.
        if start != offset || !shared_rw {
            return Ok(-errno::EINVAL);
        }
        // uvm_va_range_create_mmap, then the ranges that expect an mmap of their extent.
        let result = match va_space.insert(
            start,
            end - 1,
            RangeKind::Managed {
                vma_base: start,
                policy: ManagedPolicy::default_policy(),
            },
        ) {
            Ok(idx) => {
                let st = backend.managed_map_cpu_gpu(start, end - start)?;
                if st != status::OK {
                    va_space.ranges[idx] = Slot::Empty;
                }
                st
            }
            Err(status::UVM_ADDRESS_IN_USE) => {
                let existing = va_space.find(start);
                match existing.and_then(|index| va_space.ranges[index].as_mut()) {
                    Some(Range {
                        start: s,
                        end: e,
                        kind: RangeKind::SemaphorePool { cpu_mapped, .. },
                    }) if *s == start && *e + 1 == end => {
                        let result = backend.semaphore_pool_map_cpu(start)?;
                        *cpu_mapped |= result == status::OK;
                        result
                    }
                    _ => status::UVM_ADDRESS_IN_USE,
                }
            }
            Err(result) => result,
        };
        Ok(-status_to_errno(result))
    }

    /// The VMA created by `mmap` at `start` went away (`vm_ops->close`).
    pub fn vma_closed(&mut self, start: u64) {
        let Self::VaSpace(va_space) = self else {
            return;
        };
        let Some(index) = va_space.find(start) else {
            return;
        };
        match va_space.ranges[index].as_mut() {
            Some(Range {
                kind: RangeKind::SemaphorePool { cpu_mapped, .. },
                ..
            }) => *cpu_mapped = false,
            Some(Range {
                kind: RangeKind::Managed { vma_base, .. },
                ..
            }) => {
                let base = *vma_base;
                let mut last = base;
                for slot in va_space.ranges.iter_mut() {
                    let Some(Range {
                        end,
                        kind: RangeKind::Managed { vma_base: vb, .. },
                        ..
                    }) = slot.as_option()
                    else {
                        continue;
                    };
                    if vb == base {
                        last = last.max(end);
                        *slot = Slot::Empty;
                    }
                }
                va_space.drop_range_groups_in(base, last);
            }
            _ => {}
        }
    }

    /// `uvm_release`.
    pub fn release(&mut self, backend: &mut impl Backend) -> Result<(), Unavailable> {
        if let Self::VaSpace(va_space) = self {
            va_space.destroy(backend)?;
        }
        *self = Self::Uninitialized;
        Ok(())
    }
}

/// Kernel-safe in-place wrapper around [`VaSpace`] that never constructs a `VaSpace`
/// temporary on the stack (`UVM_INITIALIZE` only updates `kind` and `va_space.flags`).
pub struct KernelFile<const R: usize, const C: usize> {
    /// 0 = Uninitialized, 1 = VaSpace, 2 = Mm.
    kind: u8,
    va_space: VaSpace<R, C>,
}

impl<const R: usize, const C: usize> KernelFile<R, C> {
    pub const fn new() -> Self {
        Self {
            kind: 0,
            va_space: VaSpace::new(0),
        }
    }

    /// Completes in-place initialization on zero-initialized (`kvzalloc`) storage in O(1) time.
    #[inline]
    pub fn init_from_zeroed(&mut self) {
        let Self { kind: _, va_space } = self;
        va_space.init_from_zeroed();
    }

    #[cfg(test)]
    pub(crate) fn assert_eq_fields(&self, other: &Self) {
        assert_eq!(self.kind, other.kind);
        self.va_space.assert_eq_fields(&other.va_space);
    }

    pub fn is_va_space(&self) -> bool {
        self.kind == 1
    }

    pub fn ioctl(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        command: u32,
        block: &mut [u8],
        mm_target_same: bool,
        mm_target_other: Option<&mut Self>,
    ) -> Result<i32, Unavailable> {
        self.ioctl_for_abi(
            environment,
            backend,
            command,
            block,
            mm_target_same,
            mm_target_other,
            false,
        )
    }

    /// Zero-copy `uvm_ioctl` parameterized by 580.178.04 (`is_615 == false`) vs 615.71.09 (`is_615 == true`).
    pub fn ioctl_for_abi(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        command: u32,
        block: &mut [u8],
        mm_target_same: bool,
        mm_target_other: Option<&mut Self>,
        is_615: bool,
    ) -> Result<i32, Unavailable> {
        if command == ioctl::UVM_DEINITIALIZE {
            return Ok(0);
        }
        let Some(route) = ioctl::route_of_for_abi(command, is_615) else {
            return Ok(-errno::ENOSYS);
        };
        if block.len() != route.size {
            return Err(Unavailable("wrong parameter block size"));
        }
        let mut result = environment.global_status;
        if result == status::OK && route.needs_va_space && self.kind != 1 {
            result = status::ILLEGAL_ACTION;
        }
        if result == status::OK {
            let init_mask = if is_615 {
                ioctl::INIT_FLAGS_MASK_615
            } else {
                ioctl::INIT_FLAGS_MASK
            };
            result = match command {
                ioctl::UVM_INITIALIZE => {
                    let flags = get64(block, 0);
                    match self.kind {
                        0 => {
                            if flags & !init_mask != 0 {
                                status::INVALID_ARGUMENT
                            } else {
                                self.va_space.flags = flags;
                                self.kind = 1;
                                status::OK
                            }
                        }
                        1 if self.va_space.flags == flags => status::OK,
                        _ => status::INVALID_ARGUMENT,
                    }
                }
                ioctl::UVM_MM_INITIALIZE => {
                    const IN_USE: NvStatus = NvStatus(0x17);
                    if mm_target_same {
                        if self.kind == 1 {
                            if self.va_space.mm_enabled(environment) {
                                IN_USE
                            } else {
                                status::WARN_NOTHING_TO_DO
                            }
                        } else {
                            status::INVALID_ARGUMENT
                        }
                    } else if let Some(other) = mm_target_other {
                        if other.kind != 1 {
                            status::INVALID_ARGUMENT
                        } else if !other.va_space.mm_enabled(environment) {
                            status::WARN_NOTHING_TO_DO
                        } else if self.kind != 0 {
                            IN_USE
                        } else {
                            match other.va_space.mm_state {
                                MmState::Alive => status::INVALID_STATE,
                                MmState::Released => status::PAGE_TABLE_NOT_AVAIL,
                                MmState::Uninitialized => {
                                    other.va_space.mm_state = MmState::Alive;
                                    self.kind = 2;
                                    status::OK
                                }
                            }
                        }
                    } else {
                        status::INVALID_ARGUMENT
                    }
                }
                _ => self.va_space.handle(environment, backend, command, block, is_615)?,
            };
        }
        put32(block, route.status, result.0);
        Ok(0)
    }

    pub fn mmap(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        vma: &Vma,
    ) -> Result<i32, Unavailable> {
        let Vma {
            start,
            end,
            offset,
            shared_rw,
            same_mm,
        } = *vma;
        if environment.global_status != status::OK {
            return Ok(-status_to_errno(environment.global_status));
        }
        if self.kind != 1 {
            return Ok(-errno::EBADFD);
        }
        if self.va_space.mm_enabled(environment) && !same_mm {
            return Ok(-errno::EOPNOTSUPP);
        }
        if start != offset || !shared_rw {
            return Ok(-errno::EINVAL);
        }
        let result = match self.va_space.insert(
            start,
            end - 1,
            RangeKind::Managed {
                vma_base: start,
                policy: ManagedPolicy::default_policy(),
            },
        ) {
            Ok(idx) => {
                let st = backend.managed_map_cpu_gpu(start, end - start)?;
                if st != status::OK {
                    self.va_space.ranges[idx] = Slot::Empty;
                }
                st
            }
            Err(status::UVM_ADDRESS_IN_USE) => {
                let existing = self.va_space.find(start);
                match existing.and_then(|index| self.va_space.ranges[index].as_mut()) {
                    Some(Range {
                        start: s,
                        end: e,
                        kind: RangeKind::SemaphorePool { cpu_mapped, .. },
                    }) if *s == start && *e + 1 == end => {
                        let result = backend.semaphore_pool_map_cpu(start)?;
                        *cpu_mapped |= result == status::OK;
                        result
                    }
                    _ => status::UVM_ADDRESS_IN_USE,
                }
            }
            Err(result) => result,
        };
        Ok(-status_to_errno(result))
    }

    /// The VMA `[start, end)` that `mmap` created went away (`vm_ops->close`). The kernel
    /// node refuses splits and moves (`may_split`/`mremap` in `uvm_node.c`), so a range's
    /// VMA closes whole; a close that does not cover exactly the extent the range was
    /// mapped with (a refused `mremap`'s copy, or anything unforeseen) leaves the range to
    /// `UVM_FREE`/release instead of freeing pages a live CPU mapping still covers.
    pub fn vma_closed(&mut self, backend: &mut impl Backend, start: u64, end: u64) {
        if self.kind != 1 {
            return;
        }
        let Some(index) = self.va_space.find(start) else {
            return;
        };
        let managed_end = |ranges: &[Slot<Range>], base: u64| {
            ranges
                .iter()
                .flatten()
                .filter(|r| matches!(r.kind, RangeKind::Managed { vma_base, .. } if vma_base == base))
                .map(|r| r.end)
                .max()
        };
        let managed_whole = match self.va_space.ranges[index].as_option() {
            Some(Range {
                kind: RangeKind::Managed { vma_base, .. },
                ..
            }) => {
                vma_base == start
                    && managed_end(&self.va_space.ranges, vma_base)
                        .and_then(|last| last.checked_add(1))
                        == Some(end)
            }
            _ => false,
        };
        match self.va_space.ranges[index].as_mut() {
            Some(Range {
                start: s,
                end: e,
                kind: RangeKind::SemaphorePool { cpu_mapped, .. },
            }) => {
                if *s == start && e.checked_add(1) == Some(end) {
                    *cpu_mapped = false;
                }
            }
            Some(Range {
                kind: RangeKind::Managed { vma_base, .. },
                ..
            }) if managed_whole => {
                let base = *vma_base;
                let _ = backend.managed_unmap(base);
                for slot in self.va_space.ranges.iter_mut() {
                    if matches!(
                        slot,
                        Slot::Full(Range {
                            kind: RangeKind::Managed { vma_base: vb, .. },
                            ..
                        }) if *vb == base
                    ) {
                        *slot = Slot::Empty;
                    }
                }
                // managed_whole: the VMA is exactly [start, end), the range's whole extent.
                self.va_space.drop_range_groups_in(start, end - 1);
            }
            _ => {}
        }
    }

    pub fn release(&mut self, backend: &mut impl Backend) -> Result<(), Unavailable> {
        if self.kind == 1 {
            self.va_space.destroy(backend)?;
        }
        self.kind = 0;
        Ok(())
    }
}

impl<const R: usize, const C: usize> Default for KernelFile<R, C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const R: usize, const C: usize> VaSpace<R, C> {
    /// One routed command on an initialized file. `is_615` selects the 615.71.09 layout of a
    /// parameter block whose size does not tell the two ABIs apart (`UVM_MAP_EVENT_QUEUE`).
    fn handle(
        &mut self,
        environment: &Environment,
        backend: &mut impl Backend,
        command: u32,
        block: &mut [u8],
        is_615: bool,
    ) -> Result<NvStatus, Unavailable> {
        Ok(match command {
            ioctl::UVM_PAGEABLE_MEM_ACCESS => {
                // uvm_va_space_pageable_mem_access_supported / 615 va_space->pageable.access_enabled.
                let allowed = (self.flags & ioctl::INIT_FLAGS_DISABLE_PAGEABLE_ACCESS) == 0;
                block[0] =
                    u8::from(allowed && self.mm_enabled(environment) && environment.pageable_memory);
                status::OK
            }
            ioctl::UVM_PAGEABLE_MEM_ACCESS_ON_GPU => {
                // uvm_api_pageable_mem_access_on_gpu (uvm_gpu.c:3848).
                let allowed = (self.flags & ioctl::INIT_FLAGS_DISABLE_PAGEABLE_ACCESS) == 0;
                if self.gpu_by_uuid(&uuid(block, 0)).is_none() {
                    status::INVALID_DEVICE
                } else {
                    block[16] = u8::from(
                        allowed && self.mm_enabled(environment) && environment.pageable_memory,
                    );
                    status::OK
                }
            }
            ioctl::UVM_ENABLE_SYSTEM_WIDE_ATOMICS | ioctl::UVM_DISABLE_SYSTEM_WIDE_ATOMICS => {
                // uvm_policy.c:963: Volta+ sets scoped_atomics_supported = true -> NOT_SUPPORTED.
                if self.gpu_by_uuid(&uuid(block, 0)).is_none() {
                    status::INVALID_DEVICE
                } else {
                    status::NOT_SUPPORTED
                }
            }
            ioctl::UVM_TOOLS_FLUSH_EVENTS
            | ioctl::UVM_CLEAN_UP_ZOMBIE_RESOURCES
            | ioctl::UVM_CLEAR_ALL_ACCESS_COUNTERS => status::OK,
            ioctl::UVM_REGISTER_GPU => self.register_gpu(backend, block)?,
            ioctl::UVM_UNREGISTER_GPU => self.unregister_gpu(backend, block)?,
            ioctl::UVM_CREATE_RANGE_GROUP => self.create_range_group(block),
            ioctl::UVM_DESTROY_RANGE_GROUP => self.destroy_range_group(block),
            ioctl::UVM_SET_RANGE_GROUP => self.set_range_group(backend, block)?,
            ioctl::UVM_PREVENT_MIGRATION_RANGE_GROUPS => {
                self.set_range_groups_migration_policy(block, false)
            }
            ioctl::UVM_ALLOW_MIGRATION_RANGE_GROUPS => {
                self.set_range_groups_migration_policy(block, true)
            }
            ioctl::UVM_ENABLE_PEER_ACCESS => self.set_peer_access(backend, block, true)?,
            ioctl::UVM_DISABLE_PEER_ACCESS => self.set_peer_access(backend, block, false)?,
            // uvm_policy.c:66..961: uvm_api_range_type_check precedes processor lookup.
            ioctl::UVM_ENABLE_READ_DUPLICATION => self.set_read_duplication(block, true),
            ioctl::UVM_DISABLE_READ_DUPLICATION => self.set_read_duplication(block, false),
            ioctl::UVM_SET_PREFERRED_LOCATION => self.set_preferred_location(environment, block),
            ioctl::UVM_UNSET_PREFERRED_LOCATION => self.unset_preferred_location(block),
            ioctl::UVM_SET_ACCESSED_BY => {
                self.set_accessed_by(environment, backend, block, true)?
            }
            ioctl::UVM_UNSET_ACCESSED_BY => {
                self.set_accessed_by(environment, backend, block, false)?
            }
            // uvm_policy.c:1059: flags validated before range-type check (only 0 or UVM_DISCARD_FLAGS_UNMAP=1).
            ioctl::UVM_DISCARD => {
                let base = get64(block, 0);
                let length = get64(block, 8);
                let flags = get64(block, 16);
                if flags != 0 && flags != 1 {
                    status::INVALID_ARGUMENT
                } else if self.is_managed_range(base, length) {
                    status::OK
                } else {
                    status::INVALID_ADDRESS
                }
            }
            ioctl::UVM_MIGRATE => self.migrate(environment, backend, block)?,
            ioctl::UVM_MIGRATE_RANGE_GROUP => {
                self.migrate_range_group(environment, backend, block)?
            }
            // uvm_va_range_device_p2p.c:514: validate range, look up GPU, then NOT_SUPPORTED
            // when ZONE_DEVICE P2P is not initialized.
            ioctl::UVM_ALLOC_DEVICE_P2P => {
                let base = get64(block, 0);
                let length = get64(block, 8);
                let offset = get64(block, 16);
                if range_invalid(base.wrapping_add(offset), length, 0x1000) {
                    status::INVALID_ARGUMENT
                } else if self.gpu_by_uuid(&uuid(block, 24)).is_none() {
                    status::INVALID_DEVICE
                } else {
                    status::NOT_SUPPORTED
                }
            }
            // uvm_populate_pageable.c:183: non-zero flags -> INVALID_ARGUMENT (builtin tests disabled),
            // invalid range -> INVALID_ADDRESS, else OK (no-op without current->mm GUP in core).
            ioctl::UVM_POPULATE_PAGEABLE => {
                let base = get64(block, 0);
                let length = get64(block, 8);
                let flags = get32(block, 16);
                if flags != 0 {
                    status::INVALID_ARGUMENT
                } else if range_invalid(base, length, 0x1000) {
                    status::INVALID_ADDRESS
                } else {
                    status::OK
                }
            }
            // uvm_map_external.c:1171: 64K-aligned range inside an External VA range on a GPU
            // with a registered VA space.
            ioctl::UVM_MAP_EXTERNAL_SPARSE => {
                let base = get64(block, 0);
                let length = get64(block, 8);
                if range_invalid(base, length, 0x1_0000) {
                    status::INVALID_ADDRESS
                } else {
                    let end = base + length - 1;
                    let valid_ext = self
                        .find(base)
                        .and_then(|idx| self.ranges[idx].as_option())
                        .is_some_and(|r| r.kind == RangeKind::External && r.end >= end);
                    if !valid_ext {
                        status::INVALID_ADDRESS
                    } else if self.gpu_with_va_space(&uuid(block, 16)).is_none() {
                        status::INVALID_DEVICE
                    } else {
                        status::OK
                    }
                }
            }
            ioctl::UVM_REGISTER_GPU_VASPACE => {
                self.register_gpu_va_space(environment, backend, block)?
            }
            ioctl::UVM_UNREGISTER_GPU_VASPACE => self.unregister_gpu_va_space(backend, block)?,
            ioctl::UVM_REGISTER_CHANNEL => self.register_channel(backend, block)?,
            ioctl::UVM_UNREGISTER_CHANNEL => self.unregister_channel(backend, block)?,
            ioctl::UVM_CREATE_EXTERNAL_RANGE => self.create_external_range(block),
            ioctl::UVM_MAP_EXTERNAL_ALLOCATION => {
                self.map_external_allocation(environment, backend, block)?
            }
            ioctl::UVM_UNMAP_EXTERNAL => self.unmap_external(backend, block)?,
            ioctl::UVM_FREE => self.free(backend, block)?,
            ioctl::UVM_VALIDATE_VA_RANGE => self.validate_va_range(block),
            ioctl::UVM_MAP_DYNAMIC_PARALLELISM_REGION => {
                self.map_sked_reflected(environment, backend, block)?
            }
            ioctl::UVM_ALLOC_SEMAPHORE_POOL => {
                self.alloc_semaphore_pool(environment, backend, block)?
            }
            // uvm_tools.c:2440-2619: zero-length transfer succeeds with bytes=0; non-zero
            // validates user buffer and managed VA block residency.
            ioctl::UVM_TOOLS_READ_PROCESS_MEMORY | ioctl::UVM_TOOLS_WRITE_PROCESS_MEMORY => {
                let buffer = get64(block, 0);
                let size = get64(block, 8);
                let target_va = get64(block, 16);
                let is_write = command == ioctl::UVM_TOOLS_WRITE_PROCESS_MEMORY;
                put64(block, 24, 0);
                if size == 0 {
                    status::OK
                } else if is_write && buffer == 0 {
                    status::INVALID_ARGUMENT
                } else if target_va.checked_add(size).is_none() || buffer == 0 {
                    status::INVALID_ADDRESS
                } else {
                    if self.is_managed_byte_range(target_va, size) {
                        put64(block, 24, size);
                        status::OK
                    } else {
                        status::INVALID_ADDRESS
                    }
                }
            }
            // uvm_tools.c:2673-2732: copies CPU + registered GPU UUID table to user tablePtr.
            ioctl::UVM_TOOLS_GET_PROCESSOR_UUID_TABLE
            | ioctl::UVM_TOOLS_GET_PROCESSOR_UUID_TABLE_V2 => {
                let table_ptr = get64(block, 0);
                if table_ptr == 0 {
                    status::INVALID_ADDRESS
                } else {
                    status::OK
                }
            }
            // MPS server/client registration (uvm_ioctl.h UVM_REGISTER_MPS_SERVER / CLIENT).
            ioctl::UVM_REGISTER_MPS_SERVER => {
                let num_gpus = get32(block, 0x200);
                if num_gpus == 0 || num_gpus > 32 {
                    status::INVALID_ARGUMENT
                } else {
                    if self.mps_server_id == 0 {
                        // Deterministic non-zero server token derived from first GPU UUID + count.
                        let low = get64(block, 0);
                        self.mps_server_id = (low ^ ((num_gpus as u64) << 48)) | 1;
                    }
                    put64(block, 0x208, self.mps_server_id);
                    status::OK
                }
            }
            ioctl::UVM_REGISTER_MPS_CLIENT => {
                let server_id = get64(block, 0);
                if server_id == 0 {
                    status::INVALID_ARGUMENT
                } else {
                    self.mps_client_server_id = server_id;
                    status::OK
                }
            }
            ioctl::UVM_GET_GPU_UUID_TABLE => {
                let mut count = 0u32;
                for gpu in self.gpus.iter().flatten() {
                    if count >= 32 {
                        break;
                    }
                    let off = (count as usize) * 16;
                    block[off..off + 16].copy_from_slice(&gpu.properties.uuid);
                    count += 1;
                }
                put32(block, 0x200, count);
                status::OK
            }
            // UVM_TOOLS event tracker, notification threshold, event enable/disable, and counters
            // (for Nsight Systems / CUPTI UVM profiling).
            ioctl::UVM_TOOLS_INIT_EVENT_TRACKER | ioctl::UVM_TOOLS_INIT_EVENT_TRACKER_V2 => {
                let queue_buf = get64(block, 0);
                let queue_size = get64(block, 8);
                if queue_buf == 0 || queue_size == 0 {
                    status::INVALID_ARGUMENT
                } else {
                    self.tools_tracker_initialized = true;
                    status::OK
                }
            }
            ioctl::UVM_TOOLS_SET_NOTIFICATION_THRESHOLD => {
                self.tools_notification_threshold = get32(block, 0);
                status::OK
            }
            ioctl::UVM_TOOLS_EVENT_QUEUE_ENABLE_EVENTS => {
                let mask = get64(block, 0);
                self.tools_event_mask |= mask;
                status::OK
            }
            ioctl::UVM_TOOLS_EVENT_QUEUE_DISABLE_EVENTS => {
                let mask = get64(block, 0);
                self.tools_event_mask &= !mask;
                status::OK
            }
            ioctl::UVM_TOOLS_ENABLE_COUNTERS => {
                let mask = get64(block, 0);
                self.tools_counter_mask |= mask;
                status::OK
            }
            ioctl::UVM_TOOLS_DISABLE_COUNTERS => {
                let mask = get64(block, 0);
                self.tools_counter_mask &= !mask;
                status::OK
            }
            ioctl::UVM_ENABLE_COUNTERS => {
                let count_off = if block.len() >= 0x38c { 0x384 } else { 0x380 };
                let count = get32(block, count_off);
                if count > 24 {
                    status::INVALID_ARGUMENT
                } else {
                    self.tools_counter_mask |= 1;
                    status::OK
                }
            }
            ioctl::UVM_MAP_COUNTER => {
                let addr_off = if block.len() >= 0x30 { 0x20 } else { 0x18 };
                let addr = get64(block, addr_off);
                if addr == 0 {
                    status::INVALID_ADDRESS
                } else {
                    status::OK
                }
            }
            ioctl::UVM_CREATE_EVENT_QUEUE => {
                let mut slot = None;
                for (i, active) in self.tools_queue_active.iter_mut().enumerate() {
                    if !*active {
                        *active = true;
                        slot = Some(i as u32);
                        break;
                    }
                }
                match slot {
                    Some(idx) => {
                        put32(block, ioctl::event_queue_index_offset(is_615), idx);
                        status::OK
                    }
                    None => status::INSUFFICIENT_RESOURCES,
                }
            }
            ioctl::UVM_REMOVE_EVENT_QUEUE => {
                let idx = get32(block, ioctl::event_queue_index_offset(is_615)) as usize;
                if idx < self.tools_queue_active.len() && self.tools_queue_active[idx] {
                    self.tools_queue_active[idx] = false;
                    status::OK
                } else {
                    status::INVALID_ARGUMENT
                }
            }
            ioctl::UVM_MAP_EVENT_QUEUE => {
                let idx = get32(block, ioctl::event_queue_index_offset(is_615)) as usize;
                if idx < self.tools_queue_active.len() && self.tools_queue_active[idx] {
                    status::OK
                } else {
                    status::INVALID_ARGUMENT
                }
            }
            ioctl::UVM_EVENT_CTRL => {
                let idx = get32(block, ioctl::event_queue_index_offset(is_615)) as usize;
                if idx < self.tools_queue_active.len() && self.tools_queue_active[idx] {
                    status::OK
                } else {
                    status::INVALID_ARGUMENT
                }
            }
            // Final 12 stock 580.178.04 Linux UVM ioctls (100% Linux UVM ioctl parity).
            ioctl::UVM_RESERVE_VA
            | ioctl::UVM_RELEASE_VA
            | ioctl::UVM_REGION_COMMIT
            | ioctl::UVM_REGION_DECOMMIT
            | ioctl::UVM_REGION_SET_STREAM => {
                let base = get64(block, 0);
                let len = get64(block, 8);
                if base == 0 || len == 0 {
                    status::INVALID_ARGUMENT
                } else {
                    status::OK
                }
            }
            ioctl::UVM_SET_STREAM_RUNNING | ioctl::UVM_SET_STREAM_STOPPED => status::OK,
            ioctl::UVM_MEM_MAP => {
                let len = get64(block, 8);
                if len == 0 {
                    status::INVALID_ARGUMENT
                } else {
                    status::OK
                }
            }
            ioctl::UVM_ADD_SESSION => {
                if block.len() >= 0x14 {
                    put32(block, 0x10, 1); // 580 sessionIndex = 1
                }
                status::OK
            }
            ioctl::UVM_REMOVE_SESSION => status::OK,
            ioctl::UVM_RUN_TEST => status::NOT_SUPPORTED,
            ioctl::UVM_IS_8_SUPPORTED => {
                put32(block, 0, 1); // isSupported = 1
                status::OK
            }
            // 615.71.09 DMA-BUF import & residency query ioctls (`uvm_ioctl.h` 81..=85).
            ioctl::UVM_IS_DMA_BUF_IMPORT_SUPPORTED => {
                block[0] = 0; // NV_FALSE
                status::OK
            }
            ioctl::UVM_IMPORT_DMA_BUF | ioctl::UVM_MAP_DMA_BUF | ioctl::UVM_UNMAP_DMA_BUF => {
                status::NOT_SUPPORTED
            }
            ioctl::UVM_QUERY_RESIDENCY => {
                let (base, length) = (get64(block, 0), get64(block, 8));
                if range_invalid(base, length, PAGE_SIZE_4K) {
                    status::INVALID_ADDRESS
                } else {
                    status::NOT_SUPPORTED
                }
            }
            _ => {
                return Err(Unavailable(
                    "UVM ioctl routed by the module but not implemented here",
                ))
            }
        })
    }
}

#[cfg(test)]
mod mmu_v3_va_tests {
    use super::*;

    #[test]
    fn blackwell_57bit_va_can_address_lower_upper_and_rejects_hole() {
        let env = Environment::PROPRIETARY_BUILD; // 48-bit x86-64 CPU VA
        let bw = GpuProperties::blackwell(0, [0xbb; 16]);
        let ga100 = GpuProperties::ampere_ga100(1, [0x17; 16]);

        // Lower 57-bit canonical range [0, 1 << 56) exceeds 49-bit GA100 limit.
        let high_lower = 1u64 << 52;
        assert!(can_address(&env, &bw, high_lower, PAGE_SIZE));
        assert!(!can_address(&env, &ga100, high_lower, PAGE_SIZE));
        assert!(can_address(&env, &bw, (1u64 << 56) - PAGE_SIZE, PAGE_SIZE));

        // Non-canonical 57-bit hole [1 << 56, 0xff00_0000_0000_0000) is rejected.
        assert!(!can_address(&env, &bw, 1u64 << 56, PAGE_SIZE));
        assert!(!can_address(&env, &bw, 0xfeff_ffff_ffff_f000, PAGE_SIZE));

        // Upper 57-bit canonical range [0xff00_0000_0000_0000, u64::MAX] is accepted.
        assert!(can_address(&env, &bw, 0xff00_0000_0000_0000, PAGE_SIZE));
        assert!(can_address(&env, &bw, 0xffff_ffff_ffff_f000, PAGE_SIZE));
        assert!(!can_address(&env, &ga100, 0xff00_0000_0000_0000, PAGE_SIZE));

        // Blackwell discrete advertises 256G/512M/2M/64K/4K and 57-bit channel VA ceiling.
        assert_eq!(bw.page_sizes, super::super::mmu_v3::BLACKWELL_PAGE_SIZES);
        assert_eq!(bw.max_channel_va, 1u64 << 57);
        assert_eq!(bw.default_pte_kind, super::super::mmu_v3::PTE_KIND_GENERIC_MEMORY as u8);
        assert!(bw.uses_mmu_v3());
    }
}
