//! Tests of the CPU side of the UVM file interface.
//!
//! * Unit cases transcribed from the public source of nvidia-uvm 580.178.04 (class [S]):
//!   each names the function whose rule it checks. They are not an oracle of the loaded
//!   module; the capture replay below is the only comparison with observed behaviour.
//! * `ioctl_layout_matches_the_public_headers` (ignored): the routing table and the field
//!   offsets the handlers use against `target/uvm/ioctl-layout.txt`.
//! * `captured_uvm_requests_are_answered_as_by_the_original` (ignored): the 192 UVM ioctls
//!   of a captured libcuda run on the original driver, replied byte for byte.
use super::gpu_ops::Unavailable;
use super::ioctl::{self, put32, put64, MappingAttributes};
use super::status;
use super::va_space::*;
use nv_rs_abi::NvStatus;
extern crate std;
use std::{format, string::String, vec, vec::Vec};

type TestFile = File<64, 40>;
const ENV: Environment = Environment::PROPRIETARY_BUILD;
const MM_ENV: Environment = Environment {
    va_space_mm: true,
    pageable_memory: true,
    ..Environment::PROPRIETARY_BUILD
};
const UUID_A: [u8; 16] = [0xa1; 16];
const UUID_B: [u8; 16] = [0xb2; 16];
const UUID_C: [u8; 16] = [0xc3; 16];

/// A backend that accepts everything, records what it was asked and fails one operation
/// on request.
#[derive(Default)]
struct Mock {
    log: Vec<String>,
    fail: Option<(&'static str, NvStatus)>,
    known: Vec<[u8; 16]>,
    next_token: u64,
    /// Resources `retain_channel` reports, by channel object handle.
    channels: Vec<(u32, Option<u32>, Vec<ChannelResource>)>,
    /// Bases `managed_unmap` was called with (kept out of `log`).
    managed_unmaps: Vec<u64>,
    /// Live external GPU leaves `(token, leaf_start, leaf_size)` simulated for split checks.
    ext_leaves: Vec<(u64, u64, u64)>,
    /// When true, `can_enable_peer_access` denies `UVM_ENABLE_PEER_ACCESS` (`0x1d`).
    deny_peer_access: bool,
}

impl Mock {
    fn step(&mut self, name: &'static str, text: String) -> NvStatus {
        self.log.push(text);
        match self.fail {
            Some((failing, result)) if failing == name => result,
            _ => status::OK,
        }
    }
    fn taken(&mut self) -> Vec<String> {
        core::mem::take(&mut self.log)
    }
}

impl Backend for Mock {
    fn can_enable_peer_access(&mut self, _: u8, _: u8) -> Result<bool, Unavailable> {
        Ok(!self.deny_peer_access)
    }
    fn retain_gpu(
        &mut self,
        uuid: &[u8; 16],
        rm: &RmUserObject,
    ) -> Result<Result<GpuProperties, NvStatus>, Unavailable> {
        let result = self.step(
            "retain_gpu",
            format!("retain_gpu {:x} {:x}", uuid[0], rm.client),
        );
        if result != status::OK {
            return Ok(Err(result));
        }
        let id = match self.known.iter().position(|known| known == uuid) {
            Some(id) => id,
            None => {
                self.known.push(*uuid);
                self.known.len() - 1
            }
        };
        Ok(Ok(GpuProperties::volta(id as u8, *uuid)))
    }
    fn release_gpu(&mut self, gpu: u8) -> Result<(), Unavailable> {
        self.log.push(format!("release_gpu {gpu}"));
        Ok(())
    }
    fn create_gpu_va_space(
        &mut self,
        gpu: u8,
        rm: &RmUserObject,
    ) -> Result<Result<u64, NvStatus>, Unavailable> {
        self.next_token += 1;
        let token = 0x100 + self.next_token;
        let result = self.step(
            "create_gpu_va_space",
            format!(
                "create_gpu_va_space {gpu} {:x} {:x} -> {token:x}",
                rm.client, rm.object
            ),
        );
        Ok(if result == status::OK {
            Ok(token)
        } else {
            Err(result)
        })
    }
    fn set_page_directory(&mut self, token: u64) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "set_page_directory",
            format!("set_page_directory {token:x}"),
        ))
    }
    fn destroy_gpu_va_space(&mut self, token: u64) -> Result<(), Unavailable> {
        self.log.push(format!("destroy_gpu_va_space {token:x}"));
        Ok(())
    }
    fn map_external(
        &mut self,
        token: u64,
        memory: &RmUserObject,
        base: u64,
        length: u64,
        offset: u64,
        attributes: &MappingAttributes,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "map_external",
            format!(
                "map_external {token:x} {:x} {base:x} {length:x} {offset:x} {}",
                memory.object, attributes.mapping_type
            ),
        ))
    }
    fn external_unmap_cuts_leaf(&self, token: u64, base: u64, length: u64) -> bool {
        let Some(end_excl) = base.checked_add(length) else {
            return true;
        };
        self.ext_leaves.iter().any(|&(t, ls, sz)| {
            if t != token || sz <= 0x1000 {
                return false;
            }
            let le = ls.saturating_add(sz);
            (ls < base && base < le) || (ls < end_excl && end_excl < le)
        })
    }
    fn unmap_external(&mut self, token: u64, base: u64, length: u64) -> Result<(), Unavailable> {
        let end_excl = base.saturating_add(length);
        self.ext_leaves
            .retain(|&(t, ls, sz)| !(t == token && ls >= base && ls.saturating_add(sz) <= end_excl));
        self.log
            .push(format!("unmap_external {token:x} {base:x} {length:x}"));
        Ok(())
    }
    fn retain_channel(
        &mut self,
        token: u64,
        channel: &RmUserObject,
    ) -> Result<Result<ChannelInfo, NvStatus>, Unavailable> {
        let result = self.step(
            "retain_channel",
            format!("retain_channel {token:x} {:x}", channel.object),
        );
        if result != status::OK {
            return Ok(Err(result));
        }
        let mut info = ChannelInfo {
            token: 0x9000 + u64::from(channel.object),
            runlist_id: 0,
            tsg: None,
            resources: [ChannelResource::default(); MAX_CHANNEL_RESOURCES],
            resource_count: 0,
        };
        if let Some((_, tsg, resources)) =
            self.channels.iter().find(|entry| entry.0 == channel.object)
        {
            info.tsg = *tsg;
            info.resource_count = resources.len();
            info.resources[..resources.len()].copy_from_slice(resources);
        }
        Ok(Ok(info))
    }
    fn map_channel_resource(
        &mut self,
        token: u64,
        resource: &ChannelResource,
        va: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "map_channel_resource",
            format!("map_channel_resource {token:x} {} {va:x}", resource.id),
        ))
    }
    fn unmap_channel_resource(
        &mut self,
        token: u64,
        va: u64,
        size: u64,
    ) -> Result<(), Unavailable> {
        self.log
            .push(format!("unmap_channel_resource {token:x} {va:x} {size:x}"));
        Ok(())
    }
    fn bind_channel(
        &mut self,
        channel: u64,
        bindings: &[(u32, u64)],
    ) -> Result<NvStatus, Unavailable> {
        let pairs: Vec<String> = bindings
            .iter()
            .map(|(id, va)| format!("{id}@{va:x}"))
            .collect();
        Ok(self.step(
            "bind_channel",
            format!("bind_channel {channel:x} {}", pairs.join(",")),
        ))
    }
    fn stop_channel(&mut self, channel: u64) -> Result<(), Unavailable> {
        self.log.push(format!("stop_channel {channel:x}"));
        Ok(())
    }
    fn release_channel(&mut self, channel: u64) -> Result<(), Unavailable> {
        self.log.push(format!("release_channel {channel:x}"));
        Ok(())
    }
    fn semaphore_pool_alloc(&mut self, base: u64, length: u64) -> Result<NvStatus, Unavailable> {
        Ok(self.step("pool_alloc", format!("pool_alloc {base:x} {length:x}")))
    }
    fn semaphore_pool_map_kernel(&mut self, base: u64, gpu: u8) -> Result<NvStatus, Unavailable> {
        Ok(self.step("pool_map_kernel", format!("pool_map_kernel {base:x} {gpu}")))
    }
    fn semaphore_pool_map_user(
        &mut self,
        base: u64,
        token: u64,
        protection: Protection,
        cacheable: bool,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "pool_map_user",
            format!("pool_map_user {base:x} {token:x} {protection:?} {cacheable}"),
        ))
    }
    fn semaphore_pool_unmap_user(&mut self, base: u64, token: u64) -> Result<(), Unavailable> {
        self.log.push(format!("pool_unmap_user {base:x} {token:x}"));
        Ok(())
    }
    fn semaphore_pool_map_cpu(&mut self, base: u64) -> Result<NvStatus, Unavailable> {
        Ok(self.step("pool_map_cpu", format!("pool_map_cpu {base:x}")))
    }
    fn semaphore_pool_free(&mut self, base: u64) -> Result<(), Unavailable> {
        self.log.push(format!("pool_free {base:x}"));
        Ok(())
    }
    fn map_sked_reflected(
        &mut self,
        token: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "map_sked",
            format!("map_sked {token:x} {base:x} {length:x}"),
        ))
    }
    fn managed_prefetch_gpu(
        &mut self,
        token: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "managed_prefetch_gpu",
            format!("managed_prefetch_gpu {token:x} {base:x} {length:x}"),
        ))
    }
    fn managed_unmap(&mut self, base: u64) -> Result<(), Unavailable> {
        self.managed_unmaps.push(base);
        Ok(())
    }
    fn managed_unmap_gpu(
        &mut self,
        token: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        self.log
            .push(format!("managed_unmap_gpu {token:x} {base:x} {length:x}"));
        Ok(status::OK)
    }
    fn semaphore_pool_release(&mut self, addr: u64, payload: u32) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "semaphore_pool_release",
            format!("semaphore_pool_release {addr:x} {payload:#x}"),
        ))
    }
    fn unmap_sked_reflected(
        &mut self,
        token: u64,
        base: u64,
        length: u64,
    ) -> Result<(), Unavailable> {
        self.log
            .push(format!("unmap_sked {token:x} {base:x} {length:x}"));
        Ok(())
    }
}

/// Issue one request; returns `rmStatus` and the block as copied back.
fn call(
    file: &mut TestFile,
    mock: &mut Mock,
    command: u32,
    fill: &[(usize, &[u8])],
) -> (u32, Vec<u8>) {
    call_in(&ENV, file, mock, command, fill)
}

fn call_in(
    environment: &Environment,
    file: &mut TestFile,
    mock: &mut Mock,
    command: u32,
    fill: &[(usize, &[u8])],
) -> (u32, Vec<u8>) {
    let route = ioctl::route_of(command).unwrap();
    let mut block = vec![0u8; route.size];
    // A stale status must be overwritten.
    put32(&mut block, route.status, 0xdead_beef);
    for (offset, bytes) in fill {
        block[*offset..*offset + bytes.len()].copy_from_slice(bytes);
    }
    let returned = file
        .ioctl(environment, mock, command, &mut block, MmTarget::NotUvm)
        .unwrap();
    assert_eq!(returned, 0);
    (ioctl::get32(&block, route.status), block)
}

fn range(file: &mut TestFile, mock: &mut Mock, command: u32, base: u64, length: u64) -> u32 {
    call(
        file,
        mock,
        command,
        &[(0, &base.to_le_bytes()), (8, &length.to_le_bytes())],
    )
    .0
}

fn attributes(uuid: &[u8; 16], types: [u32; 5]) -> Vec<u8> {
    let mut entry = uuid.to_vec();
    for value in types {
        entry.extend_from_slice(&value.to_le_bytes());
    }
    entry
}

/// UVM_MAP_EXTERNAL_ALLOCATION with the given attribute entries.
fn map(
    file: &mut TestFile,
    mock: &mut Mock,
    base: u64,
    length: u64,
    entries: &[Vec<u8>],
    count: u64,
) -> u32 {
    let route = ioctl::route_of(ioctl::UVM_MAP_EXTERNAL_ALLOCATION).unwrap();
    let mut block = vec![0u8; route.size];
    put64(&mut block, 0, base);
    put64(&mut block, 8, length);
    for (index, entry) in entries.iter().enumerate() {
        block[0x18 + 0x24 * index..0x18 + 0x24 * (index + 1)].copy_from_slice(entry);
    }
    put64(&mut block, 0x2418, count);
    put32(&mut block, 0x2420, 8);
    put32(&mut block, 0x2424, 0xc1d0_0001);
    put32(&mut block, 0x2428, 0x5c00_0052);
    assert_eq!(
        file.ioctl(&ENV, mock, route.command, &mut block, MmTarget::NotUvm),
        Ok(0)
    );
    ioctl::get32(&block, route.status)
}

fn pool(
    file: &mut TestFile,
    mock: &mut Mock,
    base: u64,
    length: u64,
    entries: &[Vec<u8>],
    count: u64,
) -> u32 {
    let route = ioctl::route_of(ioctl::UVM_ALLOC_SEMAPHORE_POOL).unwrap();
    let mut block = vec![0u8; route.size];
    put64(&mut block, 0, base);
    put64(&mut block, 8, length);
    for (index, entry) in entries.iter().enumerate() {
        block[0x10 + 0x24 * index..0x10 + 0x24 * (index + 1)].copy_from_slice(entry);
    }
    put64(&mut block, 0x2410, count);
    assert_eq!(
        file.ioctl(&ENV, mock, route.command, &mut block, MmTarget::NotUvm),
        Ok(0)
    );
    ioctl::get32(&block, route.status)
}

fn register_gpu(file: &mut TestFile, mock: &mut Mock, uuid: &[u8; 16]) -> (u32, Vec<u8>) {
    let fd = (-1i32).to_le_bytes();
    call(
        file,
        mock,
        ioctl::UVM_REGISTER_GPU,
        &[(0, uuid), (0x18, &fd)],
    )
}

fn register_va_space(file: &mut TestFile, mock: &mut Mock, uuid: &[u8; 16]) -> u32 {
    let handles = [
        8u32.to_le_bytes(),
        0xc1d0_0001u32.to_le_bytes(),
        0x5c00_0038u32.to_le_bytes(),
    ];
    call(
        file,
        mock,
        ioctl::UVM_REGISTER_GPU_VASPACE,
        &[
            (0, uuid),
            (0x10, &handles[0]),
            (0x14, &handles[1]),
            (0x18, &handles[2]),
        ],
    )
    .0
}

fn register_channel(
    file: &mut TestFile,
    mock: &mut Mock,
    uuid: &[u8; 16],
    channel: u32,
    base: u64,
    length: u64,
) -> u32 {
    call(
        file,
        mock,
        ioctl::UVM_REGISTER_CHANNEL,
        &[
            (0, uuid),
            (0x14, &0xc1d0_0001u32.to_le_bytes()),
            (0x18, &channel.to_le_bytes()),
            (0x20, &base.to_le_bytes()),
            (0x28, &length.to_le_bytes()),
        ],
    )
    .0
}

fn unregister_channel(file: &mut TestFile, mock: &mut Mock, channel: u32) -> u32 {
    call(
        file,
        mock,
        ioctl::UVM_UNREGISTER_CHANNEL,
        &[
            (0x10, &0xc1d0_0001u32.to_le_bytes()),
            (0x14, &channel.to_le_bytes()),
        ],
    )
    .0
}

/// An initialized file with GPU A registered together with its GPU VA space.
fn ready() -> (TestFile, Mock) {
    let (mut file, mut mock) = (TestFile::open(), Mock::default());
    assert_eq!(call(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0, 0);
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_A).0, 0);
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_A), 0);
    mock.taken();
    (file, mock)
}

const ADDRESS: u32 = status::INVALID_ADDRESS.0;
const ARGUMENT: u32 = status::INVALID_ARGUMENT.0;
const DEVICE: u32 = status::INVALID_DEVICE.0;
const IN_USE: u32 = status::UVM_ADDRESS_IN_USE.0;

#[test]
fn file_states_follow_uvm_ioctl_and_uvm_api_initialize() {
    let (mut file, mut mock) = (TestFile::open(), Mock::default());
    // __UVM_ROUTE_CMD_STACK (uvm_api.h): every handler with the init check answers
    // NV_ERR_ILLEGAL_ACTION on a file without a VA space, and the block is copied back.
    for route in ioctl::ROUTES.iter().filter(|route| route.needs_va_space) {
        let (result, block) = call(&mut file, &mut mock, route.command, &[]);
        assert_eq!(result, status::ILLEGAL_ACTION.0, "{}", route.name);
        assert!(block
            .iter()
            .enumerate()
            .all(|(at, byte)| { *byte == 0 || (route.status..route.status + 4).contains(&at) }));
    }
    // uvm_ioctl: UVM_DEINITIALIZE returns 0; an unrouted number reaches uvm_test_ioctl,
    // which returns -ENOSYS when the built-in tests are disabled (uvm_test.c).
    let mut none = [0u8; 0];
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_DEINITIALIZE,
            &mut none,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    for command in [0u32, 0x20, 0x51, 0x52, 0x53, 0x7fe, 0x3000_0003] {
        assert_eq!(
            file.ioctl(&ENV, &mut mock, command, &mut none, MmTarget::NotUvm),
            Ok(-38)
        );
    }
    // uvm_va_space_create: flags outside UVM_INIT_FLAGS_MASK; the file stays untyped.
    let bad = call(
        &mut file,
        &mut mock,
        ioctl::UVM_INITIALIZE,
        &[(0, &4u64.to_le_bytes())],
    );
    assert_eq!(bad.0, ARGUMENT);
    assert!(file.va_space().is_none());
    assert_eq!(
        call(
            &mut file,
            &mut mock,
            ioctl::UVM_INITIALIZE,
            &[(0, &1u64.to_le_bytes())]
        )
        .0,
        0
    );
    // uvm_api_initialize on a VA space file: success iff the flags match.
    assert_eq!(
        call(
            &mut file,
            &mut mock,
            ioctl::UVM_INITIALIZE,
            &[(0, &1u64.to_le_bytes())]
        )
        .0,
        0
    );
    assert_eq!(
        call(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0,
        ARGUMENT
    );
    // The global fatal error replaces every handler (uvm_global_get_status).
    let broken = Environment {
        global_status: NvStatus(0x71),
        ..ENV
    };
    assert_eq!(
        call_in(
            &broken,
            &mut file,
            &mut mock,
            ioctl::UVM_PAGEABLE_MEM_ACCESS,
            &[]
        )
        .0,
        0x71
    );
    assert_eq!(
        call_in(&broken, &mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0,
        0x71
    );
    // Tools ioctls (0x3e, 0x3f, 0x40, 0x4d) are all routed and follow uvm_tools.c (45/45 routes).
    let mut tools_read = [0u8; 0x28];
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_TOOLS_READ_PROCESS_MEMORY,
            &mut tools_read,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&tools_read, 0x20), status::OK.0);
    ioctl::put64(&mut tools_read, 8, 64);
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_TOOLS_WRITE_PROCESS_MEMORY,
            &mut tools_read,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&tools_read, 0x20), status::INVALID_ARGUMENT.0);
    let mut uuid_tbl = [0u8; 0x10];
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_TOOLS_GET_PROCESSOR_UUID_TABLE,
            &mut uuid_tbl,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&uuid_tbl, 0x8), status::INVALID_ADDRESS.0);
    ioctl::put64(&mut uuid_tbl, 0, 0x7fff_0000);
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_TOOLS_GET_PROCESSOR_UUID_TABLE_V2,
            &mut uuid_tbl,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&uuid_tbl, 0x8), status::OK.0);
    // The adapter must pass the routed size.
    let mut block = [0u8; 0x14];
    assert!(file
        .ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_FREE,
            &mut block,
            MmTarget::NotUvm
        )
        .is_err());
    assert!(mock.log.is_empty());
}

#[test]
fn mm_initialize_follows_uvm_api_mm_initialize() {
    let mut mock = Mock::default();
    let mm = |caller: &mut TestFile, environment: &Environment, target: MmTarget<'_, 64, 40>| {
        let mut block = [9u8, 0, 0, 0, 0xee, 0xee, 0xee, 0xee];
        let mut mock = Mock::default();
        assert_eq!(
            caller.ioctl(
                environment,
                &mut mock,
                ioctl::UVM_MM_INITIALIZE,
                &mut block,
                target
            ),
            Ok(0)
        );
        ioctl::get32(&block, 4)
    };
    let mut target = TestFile::open();
    let mut caller = TestFile::open();
    // Not a UVM file, or a UVM file that is not a VA space: NV_ERR_INVALID_ARGUMENT.
    assert_eq!(mm(&mut caller, &ENV, MmTarget::NotUvm), ARGUMENT);
    assert_eq!(
        mm(&mut caller, &ENV, MmTarget::Other(&mut target)),
        ARGUMENT
    );
    assert_eq!(mm(&mut caller, &ENV, MmTarget::Caller), ARGUMENT);
    assert_eq!(
        call(&mut target, &mut mock, ioctl::UVM_INITIALIZE, &[]).0,
        0
    );
    // Without an mm association the mm file is not needed: NV_WARN_NOTHING_TO_DO, the
    // reply the original gave libcuda.
    assert_eq!(
        mm(&mut caller, &ENV, MmTarget::Other(&mut target)),
        0x1_0006
    );
    assert!(matches!(caller, File::Uninitialized));
    // With MMU notifiers: the caller becomes the mm file; a second one is refused
    // (UVM_VA_SPACE_MM_STATE_ALIVE), and a typed caller fails uvm_fd_type_init.
    assert_eq!(mm(&mut caller, &MM_ENV, MmTarget::Other(&mut target)), 0);
    assert!(matches!(caller, File::Mm));
    let mut second = TestFile::open();
    assert_eq!(
        mm(&mut second, &MM_ENV, MmTarget::Other(&mut target)),
        status::INVALID_STATE.0
    );
    assert!(matches!(second, File::Uninitialized));
    assert_eq!(mm(&mut caller, &MM_ENV, MmTarget::Other(&mut target)), 0x17);
    assert_eq!(mm(&mut target, &MM_ENV, MmTarget::Caller), 0x17);
    assert_eq!(mm(&mut target, &ENV, MmTarget::Caller), 0x1_0006);
    // Multi-process sharing mode has no mm association either.
    let mut shared = TestFile::open();
    assert_eq!(
        call(
            &mut shared,
            &mut mock,
            ioctl::UVM_INITIALIZE,
            &[(0, &2u64.to_le_bytes())]
        )
        .0,
        0
    );
    assert_eq!(
        mm(&mut second, &MM_ENV, MmTarget::Other(&mut shared)),
        0x1_0006
    );
    // An mm file is not a VA space file.
    assert_eq!(
        call(&mut caller, &mut mock, ioctl::UVM_INITIALIZE, &[]).0,
        ARGUMENT
    );
    assert_eq!(
        call(&mut caller, &mut mock, ioctl::UVM_FREE, &[]).0,
        status::ILLEGAL_ACTION.0
    );
    // uvm_api_pageable_mem_access.
    let (result, block) = call_in(
        &MM_ENV,
        &mut target,
        &mut mock,
        ioctl::UVM_PAGEABLE_MEM_ACCESS,
        &[(0, &[0xff; 4])],
    );
    assert_eq!((result, &block[..4]), (0, &[1u8, 0xff, 0xff, 0xff][..]));
    let (result, block) = call(
        &mut target,
        &mut mock,
        ioctl::UVM_PAGEABLE_MEM_ACCESS,
        &[(0, &[0xff; 4])],
    );
    assert_eq!((result, block[0]), (0, 0));
}

#[test]
fn range_groups_follow_uvm_range_group_c() {
    let (mut file, mut mock) = ready();
    let create = |file: &mut TestFile, mock: &mut Mock| {
        let (result, block) = call(
            file,
            mock,
            ioctl::UVM_CREATE_RANGE_GROUP,
            &[(0, &[0x77; 8])],
        );
        (result, ioctl::get64(&block, 0))
    };
    // atomic64_inc_return on a counter that starts at 0.
    assert_eq!(create(&mut file, &mut mock), (0, 1));
    assert_eq!(create(&mut file, &mut mock), (0, 2));
    let destroy = |file: &mut TestFile, mock: &mut Mock, id: u64| {
        call(
            file,
            mock,
            ioctl::UVM_DESTROY_RANGE_GROUP,
            &[(0, &id.to_le_bytes())],
        )
        .0
    };
    assert_eq!(destroy(&mut file, &mut mock, 1), 0);
    // radix_tree_delete finds nothing: NV_ERR_OBJECT_NOT_FOUND.
    assert_eq!(destroy(&mut file, &mut mock, 1), status::OBJECT_NOT_FOUND.0);
    assert_eq!(destroy(&mut file, &mut mock, 0), status::OBJECT_NOT_FOUND.0);
    assert_eq!(destroy(&mut file, &mut mock, 7), status::OBJECT_NOT_FOUND.0);
    // Ids are not reused.
    assert_eq!(create(&mut file, &mut mock), (0, 3));
    assert!(mock.log.is_empty());
}

#[test]
fn external_ranges_follow_uvm_create_external_range_and_uvm_free() {
    let (mut file, mut mock) = ready();
    let create = ioctl::UVM_CREATE_EXTERNAL_RANGE;
    // uvm_api_range_invalid_4k: alignment, zero base, zero length, wrap-around.
    for (base, length) in [
        (0, 0x1000),
        (0x1000, 0),
        (0x1001, 0x1000),
        (0x1000, 0x1001),
        (0xffff_ffff_ffff_f000, 0x1000),
        (0xffff_ffff_ffff_f000, 0x2000),
    ] {
        assert_eq!(
            range(&mut file, &mut mock, create, base, length),
            ADDRESS,
            "{base:x}"
        );
        assert_eq!(
            range(&mut file, &mut mock, ioctl::UVM_FREE, base, length),
            ADDRESS
        );
    }
    assert_eq!(range(&mut file, &mut mock, create, 0x20_0000, 0x40_0000), 0);
    // uvm_range_tree_add: any overlap is NV_ERR_UVM_ADDRESS_IN_USE; neighbours are fine.
    for (base, length) in [
        (0x20_0000, 0x40_0000),
        (0x10_0000, 0x10_1000),
        (0x5f_f000, 0x1000),
        (0x30_0000, 0x1000),
        (0x1000, 0x1_0000_0000),
    ] {
        assert_eq!(
            range(&mut file, &mut mock, create, base, length),
            IN_USE,
            "{base:x}"
        );
    }
    assert_eq!(range(&mut file, &mut mock, create, 0x60_0000, 0x1000), 0);
    assert_eq!(range(&mut file, &mut mock, create, 0x1f_f000, 0x1000), 0);
    // uvm_api_validate_va_range: exact extent only, no alignment rule of its own.
    let validate = ioctl::UVM_VALIDATE_VA_RANGE;
    assert_eq!(
        range(&mut file, &mut mock, validate, 0x20_0000, 0x40_0000),
        0
    );
    for (base, length) in [
        (0x20_0000, 0x3f_f000),
        (0x20_1000, 0x3f_f000),
        (0x20_0000, 0x40_1000),
        (0x80_0000, 0x1000),
        (0, 0),
    ] {
        assert_eq!(range(&mut file, &mut mock, validate, base, length), ADDRESS);
    }
    // uvm_free: the range must match exactly (no partial free of a non-managed range).
    for (base, length) in [
        (0x20_0000, 0x20_0000),
        (0x30_0000, 0x30_0000),
        (0x20_0000, 0x40_1000),
        (0x80_0000, 0x1000),
    ] {
        assert_eq!(
            range(&mut file, &mut mock, ioctl::UVM_FREE, base, length),
            ADDRESS
        );
    }
    assert!(mock.log.is_empty());
    assert_eq!(
        range(&mut file, &mut mock, ioctl::UVM_FREE, 0x20_0000, 0x40_0000),
        0
    );
    assert_eq!(
        range(&mut file, &mut mock, ioctl::UVM_FREE, 0x20_0000, 0x40_0000),
        ADDRESS
    );
    assert_eq!(
        range(&mut file, &mut mock, validate, 0x20_0000, 0x40_0000),
        ADDRESS
    );
    // A range without mappings is freed without GPU work.
    assert!(mock.log.is_empty());
    assert_eq!(file.va_space().unwrap().ranges().count(), 2);
}

#[test]
fn external_mappings_follow_uvm_map_external_allocation() {
    let (mut file, mut mock) = ready();
    let default = attributes(&UUID_A, [1, 0, 0, 0, 0]);
    let one = core::slice::from_ref(&default);
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x2_0000_0000,
            0x40_0000
        ),
        0
    );
    // Order of the checks: range form, attribute count, covering external range.
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0800, 0x1000, one, 1),
        ADDRESS
    );
    assert_eq!(map(&mut file, &mut mock, 0, 0x1000, one, 0), ADDRESS);
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0000, 0x1000, one, 0),
        ARGUMENT
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0000, 0x1000, one, 0x101),
        ARGUMENT
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x3_0000_0000, 0x1000, one, 0x101),
        ARGUMENT
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x3_0000_0000, 0x1000, one, 1),
        ADDRESS
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0000, 0x40_1000, one, 1),
        ADDRESS
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x2_003f_f000, 0x2000, one, 1),
        ADDRESS
    );
    // uvm_api_mapping_type_invalid, uvm_api_caching_type_invalid, uvm_api_kind_type_invalid.
    for types in [
        [4, 0, 0, 0, 0],
        [0, 3, 0, 0, 0],
        [0, 0, 0, 0, 2],
        [0, 0, 2, 1, 0],
        [0, 0, 1, 3, 0],
        [0, 0, 1, 7, 0],
        [0, 0, 1, 0, 0],
        [0, 0, 0, 1, 0],
    ] {
        let entry = attributes(&UUID_A, types);
        assert_eq!(
            map(&mut file, &mut mock, 0x2_0000_0000, 0x1000, &[entry], 1),
            ARGUMENT,
            "{types:?}"
        );
    }
    // The type checks precede the GPU lookup; an unknown GPU and a GPU without a GPU VA
    // space are NV_ERR_INVALID_DEVICE.
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0000_0000,
            0x1000,
            &[attributes(&UUID_B, [4, 0, 0, 0, 0])],
            1
        ),
        ARGUMENT
    );
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0000_0000,
            0x1000,
            &[attributes(&UUID_B, [0; 5])],
            1
        ),
        DEVICE
    );
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_B).0, 0);
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0000_0000,
            0x1000,
            &[attributes(&UUID_B, [0; 5])],
            1
        ),
        DEVICE
    );
    // uvm_map_external_allocation_on_gpu: no post-L2 compression on Volta.
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0000_0000,
            0x1000,
            &[attributes(&UUID_A, [0, 0, 0, 0, 1])],
            1
        ),
        DEVICE
    );
    mock.taken();
    // Valid kinds reach the backend with every parameter.
    for types in [[0, 0, 0, 0, 0], [3, 2, 1, 6, 0], [2, 1, 1, 1, 0]] {
        assert_eq!(
            map(
                &mut file,
                &mut mock,
                0x2_0000_0000,
                0x1000,
                &[attributes(&UUID_A, types)],
                1
            ),
            0
        );
    }
    assert_eq!(
        mock.taken(),
        [
            "map_external 101 5c000052 200000000 1000 0 0",
            "unmap_external 101 200000000 1000",
            "map_external 101 5c000052 200000000 1000 0 3",
            "unmap_external 101 200000000 1000",
            "map_external 101 5c000052 200000000 1000 0 2",
        ]
    );
    // A backend status (DupMemory, placement, size, PTE errors) is returned as is and
    // leaves no mapping behind.
    mock.fail = Some(("map_external", NvStatus(0x37)));
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0010_0000, 0x1000, one, 1),
        0x37
    );
    mock.fail = None;
    assert_eq!(
        mock.taken(),
        ["map_external 101 5c000052 200100000 1000 0 1"]
    );
    // Two entries: when the second fails, the first mapping of this call is torn down.
    let unknown = attributes(&UUID_C, [0; 5]);
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0020_0000,
            0x1000,
            &[default.clone(), unknown],
            2
        ),
        DEVICE
    );
    assert_eq!(
        mock.taken(),
        [
            "map_external 101 5c000052 200200000 1000 0 1",
            "unmap_external 101 200200000 1000"
        ]
    );
    // A larger request swallows the mappings inside it; a partial overlap needs a split.
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0000, 0x40_0000, one, 1),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "unmap_external 101 200000000 1000",
            "map_external 101 5c000052 200000000 400000 0 1"
        ]
    );
    let mut block = vec![0u8; 0x2430];
    put64(&mut block, 0, 0x2_0000_0000);
    put64(&mut block, 8, 0x1000);
    block[0x18..0x18 + 0x24].copy_from_slice(&default);
    put64(&mut block, 0x2418, 1);
    assert!(file
        .ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_MAP_EXTERNAL_ALLOCATION,
            &mut block,
            MmTarget::NotUvm
        )
        .is_err());
    mock.taken();
    // UVM_FREE destroys the mappings of the range.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x2_0000_0000,
            0x40_0000
        ),
        0
    );
    assert_eq!(mock.taken(), ["unmap_external 101 200000000 400000"]);
}

#[test]
fn addressable_range_follows_uvm_gpu_can_address() {
    let (mut file, mut mock) = ready();
    let default = [attributes(&UUID_A, [0; 5])];
    // A 49-bit GPU on a 48-bit CPU address space: canonical 48-bit addresses only, so the
    // range must end below 1 << 47 or start at 0xffff_8000_0000_0000.
    for (base, expected) in [
        (0x7fff_ffff_f000u64, 0),
        (0x8000_0000_0000, status::OUT_OF_RANGE.0),
        (0x1_0000_0000_0000, status::OUT_OF_RANGE.0),
        (0xffff_7fff_ffff_f000, status::OUT_OF_RANGE.0),
        (0xffff_8000_0000_0000, 0),
    ] {
        assert_eq!(
            range(
                &mut file,
                &mut mock,
                ioctl::UVM_CREATE_EXTERNAL_RANGE,
                base,
                0x1000
            ),
            0
        );
        assert_eq!(
            map(&mut file, &mut mock, base, 0x1000, &default, 1),
            expected,
            "{base:x}"
        );
    }
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x7fff_ffff_e000,
            0x1000
        ),
        0
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x7fff_ffff_f000,
            0x1000
        ),
        0
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x8000_0000_0000,
            0x1000
        ),
        0
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x7fff_ffff_e000,
            0x1000
        ),
        0
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x7fff_ffff_e000,
            0x3000
        ),
        0
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x7fff_ffff_e000, 0x3000, &default, 1),
        status::OUT_OF_RANGE.0
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x7fff_ffff_e000, 0x2000, &default, 1),
        0
    );
}

#[test]
fn sked_reflected_ranges_follow_uvm_map_sked_reflected_range() {
    let (mut file, mut mock) = ready();
    let sked = |file: &mut TestFile, mock: &mut Mock, base: u64, length: u64, uuid: &[u8; 16]| {
        call(
            file,
            mock,
            ioctl::UVM_MAP_DYNAMIC_PARALLELISM_REGION,
            &[
                (0, &base.to_le_bytes()),
                (8, &length.to_le_bytes()),
                (0x10, uuid),
            ],
        )
        .0
    };
    assert_eq!(sked(&mut file, &mut mock, 0x1800, 0x1000, &UUID_A), ADDRESS);
    // The GPU lookup precedes the page-size rule.
    assert_eq!(sked(&mut file, &mut mock, 0x4000, 0x3000, &UUID_B), DEVICE);
    assert_eq!(
        sked(&mut file, &mut mock, 0x8000_0000_0000, 0x1000, &UUID_A),
        status::OUT_OF_RANGE.0
    );
    // One supported GPU page (4K, 64K, 2M), aligned to its own size.
    for (base, length) in [
        (0x4000, 0x3000),
        (0x4000, 0x2000),
        (0x1000, 0x1_0000),
        (0x1_0000, 0x10_0000),
        (0x40_0000, 0x40_0000),
    ] {
        assert_eq!(
            sked(&mut file, &mut mock, base, length, &UUID_A),
            ADDRESS,
            "{base:x} {length:x}"
        );
    }
    assert!(mock.log.is_empty());
    assert_eq!(
        sked(&mut file, &mut mock, 0x7f8d_fac0_0000, 0x1000, &UUID_A),
        0
    );
    assert_eq!(sked(&mut file, &mut mock, 0x1_0000, 0x1_0000, &UUID_A), 0);
    assert_eq!(sked(&mut file, &mut mock, 0x20_0000, 0x20_0000, &UUID_A), 0);
    assert_eq!(
        sked(&mut file, &mut mock, 0x1_0000, 0x1_0000, &UUID_A),
        IN_USE
    );
    mock.taken();
    // A failed PTE write removes the range again.
    mock.fail = Some(("map_sked", status::NO_MEMORY));
    assert_eq!(
        sked(&mut file, &mut mock, 0x40_0000, 0x1000, &UUID_A),
        status::NO_MEMORY.0
    );
    mock.fail = None;
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x40_0000,
            0x1000
        ),
        ADDRESS
    );
    mock.taken();
    // UVM_FREE of the range libcuda creates (one 4K page) clears the PTE.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x7f8d_fac0_0000,
            0x1000
        ),
        0
    );
    assert_eq!(mock.taken(), ["unmap_sked 101 7f8dfac00000 1000"]);
}

#[test]
fn semaphore_pools_follow_uvm_va_range_create_semaphore_pool() {
    let (mut file, mut mock) = ready();
    let entry = |uuid: &[u8; 16], mapping, caching| attributes(uuid, [mapping, caching, 0, 0, 0]);
    // uvm_api_range_invalid (PAGE_SIZE), then the attribute count.
    assert_eq!(pool(&mut file, &mut mock, 0x800, 0x1000, &[], 0), ADDRESS);
    assert_eq!(
        pool(&mut file, &mut mock, 0x800, 0x1000, &[], 0x101),
        ADDRESS
    );
    assert_eq!(
        pool(&mut file, &mut mock, 0x1000, 0x1000, &[], 0x101),
        ARGUMENT
    );
    // The range enters the tree first, so a collision wins over a bad attribute.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x10_0000,
            0x1000
        ),
        0
    );
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x10_0000,
            0x1000,
            &[entry(&UUID_A, 9, 0)],
            1
        ),
        IN_USE
    );
    // uvm_mem_translate_gpu_attributes: mapping type, caching type, then the GPU.
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x20_0000,
            0x1000,
            &[entry(&UUID_B, 4, 0)],
            1
        ),
        ARGUMENT
    );
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x20_0000,
            0x1000,
            &[entry(&UUID_B, 0, 3)],
            1
        ),
        ARGUMENT
    );
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x20_0000,
            0x1000,
            &[entry(&UUID_B, 0, 0)],
            1
        ),
        DEVICE
    );
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_B).0, 0);
    // At most one GPU may cache the pool, even when it is named twice.
    let cached = [entry(&UUID_A, 0, 2), entry(&UUID_B, 0, 2)];
    assert_eq!(
        pool(&mut file, &mut mock, 0x20_0000, 0x1000, &cached, 2),
        ARGUMENT
    );
    let twice = [entry(&UUID_A, 0, 2), entry(&UUID_A, 0, 2)];
    assert_eq!(
        pool(&mut file, &mut mock, 0x20_0000, 0x1000, &twice, 2),
        ARGUMENT
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x20_0000,
            0x1000
        ),
        ADDRESS
    );
    mock.taken();
    // What libcuda sends: one entry, ReadWriteAtomic, ForceUncached. The pool is mapped
    // in every registered GPU's kernel space and at its own address where a GPU VA space
    // exists.
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x2_06a0_0000,
            0x20_0000,
            &[entry(&UUID_A, 1, 1)],
            1
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "pool_alloc 206a00000 200000",
            "pool_map_kernel 206a00000 0",
            "pool_map_user 206a00000 101 ReadWriteAtomic false",
            "pool_map_kernel 206a00000 1",
        ]
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x2_06a0_0000,
            0x20_0000
        ),
        0
    );
    // mmap of exactly the pool maps it for the CPU; then UVM_FREE is refused until the
    // VMA is gone (uvm_free_semaphore_pool).
    let vma = Vma {
        start: 0x2_06a0_0000,
        end: 0x2_06c0_0000,
        offset: 0x2_06a0_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(0));
    assert_eq!(mock.taken(), ["pool_map_cpu 206a00000"]);
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x2_06a0_0000,
            0x20_0000
        ),
        ARGUMENT
    );
    file.vma_closed(0x2_06a0_0000);
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x2_06a0_0000,
            0x20_0000
        ),
        0
    );
    assert_eq!(mock.taken(), ["pool_free 206a00000"]);
    // Protections and the caching owner reach the user mapping; a GPU VA space registered
    // later maps existing pools.
    let mixed = [entry(&UUID_A, 3, 2), entry(&UUID_B, 2, 0)];
    assert_eq!(pool(&mut file, &mut mock, 0x30_0000, 0x1000, &mixed, 2), 0);
    assert_eq!(mock.taken()[2], "pool_map_user 300000 101 ReadOnly true");
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_B), 0);
    assert_eq!(mock.taken()[2], "pool_map_user 300000 102 ReadWrite false");
    // A failing step frees the pool again.
    mock.fail = Some(("pool_map_user", status::NO_MEMORY));
    assert_eq!(
        pool(&mut file, &mut mock, 0x40_0000, 0x1000, &[], 0),
        status::NO_MEMORY.0
    );
    mock.fail = None;
    assert_eq!(mock.taken().last().unwrap(), "pool_free 400000");
    // uvm_mem_map_gpu_user: the pool address must be addressable by the GPU.
    assert_eq!(
        pool(&mut file, &mut mock, 0x8000_0000_0000, 0x1000, &[], 0),
        status::OUT_OF_RANGE.0
    );
}

#[test]
fn gpu_registration_follows_uvm_va_space_register_gpu() {
    let (mut file, mut mock) = (TestFile::open(), Mock::default());
    assert_eq!(call(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0, 0);
    // A status of uvm_gpu_retain_by_uuid is returned and the block keeps its inputs.
    mock.fail = Some(("retain_gpu", status::GPU_UUID_NOT_FOUND));
    let (result, block) = register_gpu(&mut file, &mut mock, &UUID_A);
    assert_eq!(
        (result, &block[..0x24]),
        (
            0x12,
            &[[0xa1u8; 16].as_slice(), &[0; 8], &[0xff; 4], &[0; 8]].concat()[..]
        )
    );
    mock.fail = None;
    // Success: the GPU's UUID, numaEnabled 0 and numaNodeId -1 as in the capture.
    let (result, block) = register_gpu(&mut file, &mut mock, &UUID_A);
    assert_eq!(result, 0);
    assert_eq!(
        &block[..0x18],
        &[[0xa1u8; 16].as_slice(), &[0; 4], &[0xff; 4]].concat()[..]
    );
    mock.taken();
    // Registered twice: NV_ERR_INVALID_DEVICE after the GPU was retained, then released.
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_A).0, DEVICE);
    assert_eq!(mock.taken(), ["retain_gpu a1 0", "release_gpu 0"]);
    // uvm_va_space_register_gpu_va_space: the GPU must be registered in this VA space.
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_B), DEVICE);
    assert!(mock.log.is_empty());
    // A failed SetPageDirectory destroys the GPU VA space that was just created.
    mock.fail = Some(("set_page_directory", status::NOT_SUPPORTED));
    assert_eq!(
        register_va_space(&mut file, &mut mock, &UUID_A),
        status::NOT_SUPPORTED.0
    );
    mock.fail = None;
    assert_eq!(
        mock.taken(),
        [
            "create_gpu_va_space 0 c1d00001 5c000038 -> 101",
            "set_page_directory 101",
            "destroy_gpu_va_space 101"
        ]
    );
    mock.fail = Some(("create_gpu_va_space", status::INVALID_FLAGS));
    assert_eq!(
        register_va_space(&mut file, &mut mock, &UUID_A),
        status::INVALID_FLAGS.0
    );
    mock.fail = None;
    mock.taken();
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_A), 0);
    // A second registration duplicates the address space before check_gpu_va_space
    // rejects it.
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_A), DEVICE);
    assert_eq!(
        mock.taken(),
        [
            "create_gpu_va_space 0 c1d00001 5c000038 -> 103",
            "set_page_directory 103",
            "create_gpu_va_space 0 c1d00001 5c000038 -> 104",
            "destroy_gpu_va_space 104",
        ]
    );
    // With an mm association the mm file must have been initialized.
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_B).0, 0);
    let (result, _) = call_in(
        &MM_ENV,
        &mut file,
        &mut mock,
        ioctl::UVM_REGISTER_GPU_VASPACE,
        &[(0, &UUID_B)],
    );
    assert_eq!(result, status::PAGE_TABLE_NOT_AVAIL.0);
    // Unregistering.
    let unregister = |file: &mut TestFile, mock: &mut Mock, command, uuid: &[u8; 16]| {
        call(file, mock, command, &[(0, uuid)]).0
    };
    assert_eq!(
        unregister(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &UUID_B
        ),
        DEVICE
    );
    assert_eq!(
        unregister(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &UUID_C
        ),
        DEVICE
    );
    mock.taken();
    assert_eq!(
        unregister(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &UUID_A
        ),
        0
    );
    assert_eq!(mock.taken(), ["destroy_gpu_va_space 103"]);
    assert_eq!(
        unregister(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &UUID_A
        ),
        DEVICE
    );
    assert_eq!(
        unregister(&mut file, &mut mock, ioctl::UVM_UNREGISTER_GPU, &UUID_C),
        DEVICE
    );
    assert_eq!(
        unregister(&mut file, &mut mock, ioctl::UVM_UNREGISTER_GPU, &UUID_A),
        0
    );
    assert_eq!(
        unregister(&mut file, &mut mock, ioctl::UVM_UNREGISTER_GPU, &UUID_A),
        DEVICE
    );
    assert_eq!(mock.taken(), ["release_gpu 0"]);
}

fn resource(id: u32, alignment: u64, size: u64, page_size: u64) -> ChannelResource {
    ChannelResource {
        id,
        descriptor: 0x7700 + u64::from(id),
        alignment,
        size,
        page_size,
    }
}

/// A retain the backend fails with NO_MEMORY, as the kernel backend does when a GSP context
/// buffer of the channel cannot be recorded: no buffer of the channel is mapped
/// or bound, no range is left, and there is no retained channel to release. Once the retain
/// succeeds, the same registration maps and binds the buffer.
#[test]
fn a_failed_retain_maps_and_binds_nothing() {
    let (mut file, mut mock) = ready();
    mock.channels = vec![(0x60, Some(5), vec![resource(0, 0x1000, 0x1000, 0x1000)])];
    mock.fail = Some(("retain_channel", status::NO_MEMORY));
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x60, 0x2_0560_0000, 0x10_0000),
        status::NO_MEMORY.0
    );
    assert_eq!(mock.taken(), ["retain_channel 101 60"]);
    assert_eq!(file.va_space().unwrap().ranges().count(), 0);
    mock.fail = None;
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x60, 0x2_0560_0000, 0x10_0000),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "retain_channel 101 60",
            "map_channel_resource 101 0 205600000",
            "bind_channel 9060 0@205600000",
        ]
    );
}

#[test]
fn channels_follow_uvm_register_channel() {
    let (mut file, mut mock) = ready();
    // A copy-engine channel has no resources: base and length are not looked at.
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_B, 0x84, 0, 0),
        DEVICE
    );
    assert!(mock.log.is_empty());
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x84, 0, 0),
        0
    );
    assert_eq!(
        mock.taken(),
        ["retain_channel 101 84", "bind_channel 9084 "]
    );
    // find_user_channel: the same (client, channel) pair again is NV_ERR_INVALID_CHANNEL.
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x84, 0, 0),
        status::INVALID_CHANNEL.0
    );
    assert_eq!(
        mock.taken(),
        ["retain_channel 101 84", "release_channel 9084"]
    );
    mock.fail = Some(("retain_channel", status::INVALID_CHANNEL));
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x85, 0, 0),
        status::INVALID_CHANNEL.0
    );
    mock.fail = None;
    mock.taken();
    // A group of two graphics channels sharing three buffers. Sizes are rounded up to the
    // page size and the alignment is at least the page size (get_rm_channel_resources).
    let buffers = vec![
        resource(0, 0x1000, 0x2345, 0x1000),
        resource(2, 0x1_0000, 0x1000, 0x1000),
        resource(4, 0x1000, 0x1_0001, 0x1_0000),
    ];
    mock.channels = vec![
        (0x60, Some(5), buffers.clone()),
        (0x66, Some(5), buffers.clone()),
        (0x70, None, buffers.clone()),
        (0x72, Some(6), buffers),
    ];
    // uvm_api_range_invalid on the window, only when there are resources.
    for (base, length) in [
        (0, 0x10_0000),
        (0x2_0560_0800, 0x10_0000),
        (0x2_0560_0000, 0),
        (0x2_0560_0000, 0x800),
    ] {
        assert_eq!(
            register_channel(&mut file, &mut mock, &UUID_A, 0x60, base, length),
            ADDRESS
        );
    }
    // The window must end below max_channel_va (1 << 40 on Volta).
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x60,
            0xff_ffff_0000,
            0x2_0000
        ),
        status::OUT_OF_RANGE.0
    );
    // find_va_in_range fails when a buffer does not fit: NV_ERR_INVALID_ADDRESS, and the
    // ranges created so far are destroyed.
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x60, 0x2_0560_0000, 0x2_2000),
        ADDRESS
    );
    assert_eq!(file.va_space().unwrap().ranges().count(), 0);
    mock.taken();
    // Placement: descending alignment, first fit inside the window, skipping existing
    // ranges.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x2_0561_0000,
            0x1000
        ),
        0
    );
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x60,
            0x2_0560_1000,
            0x10_0000
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "retain_channel 101 60",
            "map_channel_resource 101 2 205620000",
            "map_channel_resource 101 4 205630000",
            "map_channel_resource 101 0 205601000",
            "bind_channel 9060 2@205620000,4@205630000,0@205601000",
        ]
    );
    let extents: Vec<(u64, u64)> = file
        .va_space()
        .unwrap()
        .ranges()
        .filter(|range| matches!(range.kind, RangeKind::Channel { .. }))
        .map(|range| (range.start, range.end))
        .collect();
    assert_eq!(
        extents,
        [
            (0x2_0562_0000, 0x2_0562_0fff),
            (0x2_0563_0000, 0x2_0564_ffff),
            (0x2_0560_1000, 0x2_0560_3fff)
        ]
    );
    // The second channel of the group reuses the ranges: nothing is mapped again, and its
    // own window is not consulted, but the buffers are bound for it too.
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x66,
            0x2_0560_1000,
            0x10_0000
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "retain_channel 101 66",
            "bind_channel 9066 2@205620000,4@205630000,0@205601000"
        ]
    );
    // Another group, or a channel outside a group, gets ranges of its own.
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x72,
            0x2_0560_1000,
            0x10_0000
        ),
        0
    );
    assert_eq!(
        mock.taken()[4],
        "bind_channel 9072 2@205650000,4@205660000,0@205604000"
    );
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x70,
            0x2_0560_1000,
            0x10_0000
        ),
        0
    );
    assert_eq!(
        mock.taken()[4],
        "bind_channel 9070 2@205680000,4@205690000,0@205607000"
    );
    // Channel ranges cannot be freed or mapped over by the caller.
    assert_eq!(
        range(&mut file, &mut mock, ioctl::UVM_FREE, 0x2_0562_0000, 0x1000),
        ADDRESS
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x2_0562_0000,
            0x1000
        ),
        IN_USE
    );
    // uvm_unregister_channel: stop, then drop the range references; the mappings go with
    // the last channel of the group.
    assert_eq!(
        unregister_channel(&mut file, &mut mock, 0x61),
        status::INVALID_CHANNEL.0
    );
    assert_eq!(unregister_channel(&mut file, &mut mock, 0x60), 0);
    assert_eq!(mock.taken(), ["stop_channel 9060", "release_channel 9060"]);
    assert_eq!(
        unregister_channel(&mut file, &mut mock, 0x60),
        status::INVALID_CHANNEL.0
    );
    assert_eq!(unregister_channel(&mut file, &mut mock, 0x66), 0);
    assert_eq!(
        mock.taken(),
        [
            "stop_channel 9066",
            "unmap_channel_resource 101 205620000 1000",
            "unmap_channel_resource 101 205630000 20000",
            "unmap_channel_resource 101 205601000 3000",
            "release_channel 9066",
        ]
    );
    // A failed mapping or bind undoes the registration.
    mock.fail = Some(("bind_channel", status::NOT_SUPPORTED));
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x60,
            0x2_0570_0000,
            0x10_0000
        ),
        status::NOT_SUPPORTED.0
    );
    mock.fail = None;
    let log = mock.taken();
    assert_eq!(log.len(), 9);
    assert_eq!(log[8], "release_channel 9060");
    assert_eq!(file.va_space().unwrap().registered_channels(), 3);
    // Unregistering the GPU VA space stops and releases what is left, then destroys it.
    assert_eq!(
        call(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &[(0, &UUID_A)]
        )
        .0,
        0
    );
    let log = mock.taken();
    assert_eq!(
        &log[..3],
        [
            "stop_channel 9084",
            "stop_channel 9072",
            "stop_channel 9070"
        ]
    );
    assert_eq!(log.last().unwrap(), "destroy_gpu_va_space 101");
    assert_eq!(file.va_space().unwrap().registered_channels(), 0);
    assert_eq!(file.va_space().unwrap().ranges().count(), 1);
}

#[test]
fn mmap_and_release_follow_uvm_mmap_and_uvm_release() {
    let (mut file, mut mock) = (TestFile::open(), Mock::default());
    let vma = Vma {
        start: 0x7f00_0000_0000,
        end: 0x7f00_0020_0000,
        offset: 0x7f00_0000_0000,
        shared_rw: true,
        same_mm: true,
    };
    // Before UVM_INITIALIZE: -EBADFD.
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(-77));
    assert_eq!(call(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0, 0);
    // offset must equal the address; the mapping must be shared and writable: -EINVAL.
    assert_eq!(
        file.mmap(&ENV, &mut mock, &Vma { offset: 0, ..vma }),
        Ok(-22)
    );
    assert_eq!(
        file.mmap(
            &ENV,
            &mut mock,
            &Vma {
                shared_rw: false,
                ..vma
            }
        ),
        Ok(-22)
    );
    // With an mm association, only the creating mm may map: -EOPNOTSUPP.
    assert_eq!(
        file.mmap(
            &MM_ENV,
            &mut mock,
            &Vma {
                same_mm: false,
                ..vma
            }
        ),
        Ok(-95)
    );
    assert_eq!(
        file.mmap(
            &ENV,
            &mut mock,
            &Vma {
                same_mm: false,
                ..vma
            }
        ),
        Ok(0)
    );
    // The VMA became a managed range: a collision is -EADDRINUSE, and UVM_FREE refuses it.
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(-98));
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x7f00_0010_0000,
            0x1000
        ),
        IN_USE
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x7f00_0000_0000,
            0x20_0000
        ),
        ADDRESS
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x7f00_0000_0000,
            0x20_0000
        ),
        0
    );
    // An external range is not one that expects an mmap.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x1000,
            0x1000
        ),
        0
    );
    assert_eq!(
        file.mmap(
            &ENV,
            &mut mock,
            &Vma {
                start: 0x1000,
                end: 0x2000,
                offset: 0x1000,
                ..vma
            }
        ),
        Ok(-98)
    );
    // Managed memory cannot be handed to a GPU VA space here.
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_A).0, 0);
    let mut block = [0u8; 0x20];
    block[..16].copy_from_slice(&UUID_A);
    assert!(file
        .ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_REGISTER_GPU_VASPACE,
            &mut block,
            MmTarget::NotUvm
        )
        .is_err());
    file.vma_closed(0x7f00_0000_0000);
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x7f00_0000_0000,
            0x20_0000
        ),
        ADDRESS
    );
    // Closing the file tears everything down: channels, mappings, pools, the GPU VA
    // space, and the GPU reference (libcuda never issues UVM_UNREGISTER_GPU).
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_A), 0);
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x84, 0, 0),
        0
    );
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x1000,
            0x1000,
            &[attributes(&UUID_A, [0; 5])],
            1
        ),
        0
    );
    assert_eq!(pool(&mut file, &mut mock, 0x2000, 0x1000, &[], 0), 0);
    mock.taken();
    file.release(&mut mock).unwrap();
    assert_eq!(
        mock.taken(),
        [
            "stop_channel 9084",
            "release_channel 9084",
            "unmap_external 101 1000 1000",
            "pool_unmap_user 2000 101",
            "destroy_gpu_va_space 101",
            "pool_free 2000",
            "release_gpu 0",
        ]
    );
    assert!(matches!(file, File::Uninitialized));
}

#[test]
fn a_full_table_answers_no_memory() {
    let (mut file, mut mock) = (File::<2, 1>::open(), Mock::default());
    let request = |file: &mut File<2, 1>, mock: &mut Mock, command: u32, base: u64| {
        let route = ioctl::route_of(command).unwrap();
        let mut block = vec![0u8; route.size];
        put64(&mut block, 0, base);
        put64(&mut block, 8, 0x1000);
        file.ioctl(&ENV, mock, command, &mut block, MmTarget::NotUvm)
            .unwrap();
        ioctl::get32(&block, route.status)
    };
    assert_eq!(request(&mut file, &mut mock, ioctl::UVM_INITIALIZE, 0), 0);
    for base in [0x1000, 0x2000] {
        assert_eq!(
            request(&mut file, &mut mock, ioctl::UVM_CREATE_EXTERNAL_RANGE, base),
            0
        );
    }
    // The module allocates the range object before it looks for collisions.
    for base in [0x3000, 0x1000] {
        assert_eq!(
            request(&mut file, &mut mock, ioctl::UVM_CREATE_EXTERNAL_RANGE, base),
            status::NO_MEMORY.0
        );
    }
    for expected in [0, 0, status::NO_MEMORY.0] {
        assert_eq!(
            request(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, 0),
            expected
        );
    }
}

#[test]
#[ignore = "needs NV_RS_UVM_IOCTL_LAYOUT (target/uvm/ioctl-layout.txt)"]
fn ioctl_layout_matches_the_public_headers() {
    let text = std::fs::read_to_string(std::env::var("NV_RS_UVM_IOCTL_LAYOUT").unwrap()).unwrap();
    let hex = |text: &str| usize::from_str_radix(text, 16).unwrap();
    // Offsets the handlers of `va_space` read and write.
    let used: &[(&str, &str, usize, usize)] = &[
        ("UVM_INITIALIZE", "flags", 0, 8),
        ("UVM_MM_INITIALIZE", "uvmFd", 0, 4),
        ("UVM_PAGEABLE_MEM_ACCESS", "pageableMemAccess", 0, 1),
        ("UVM_REGISTER_GPU", "gpu_uuid", 0, 16),
        ("UVM_REGISTER_GPU", "numaEnabled", 0x10, 1),
        ("UVM_REGISTER_GPU", "numaNodeId", 0x14, 4),
        ("UVM_REGISTER_GPU", "rmCtrlFd", 0x18, 4),
        ("UVM_REGISTER_GPU", "hClient", 0x1c, 4),
        ("UVM_REGISTER_GPU", "hSmcPartRef", 0x20, 4),
        ("UVM_UNREGISTER_GPU", "gpu_uuid", 0, 16),
        ("UVM_CREATE_RANGE_GROUP", "rangeGroupId", 0, 8),
        ("UVM_DESTROY_RANGE_GROUP", "rangeGroupId", 0, 8),
        ("UVM_SET_RANGE_GROUP", "rangeGroupId", 0, 8),
        ("UVM_SET_RANGE_GROUP", "requestedBase", 8, 8),
        ("UVM_SET_RANGE_GROUP", "length", 0x10, 8),
        ("UVM_REGISTER_GPU_VASPACE", "gpuUuid", 0, 16),
        ("UVM_REGISTER_GPU_VASPACE", "rmCtrlFd", 0x10, 4),
        ("UVM_REGISTER_GPU_VASPACE", "hClient", 0x14, 4),
        ("UVM_REGISTER_GPU_VASPACE", "hVaSpace", 0x18, 4),
        ("UVM_UNREGISTER_GPU_VASPACE", "gpuUuid", 0, 16),
        ("UVM_REGISTER_CHANNEL", "gpuUuid", 0, 16),
        ("UVM_REGISTER_CHANNEL", "rmCtrlFd", 0x10, 4),
        ("UVM_REGISTER_CHANNEL", "hClient", 0x14, 4),
        ("UVM_REGISTER_CHANNEL", "hChannel", 0x18, 4),
        ("UVM_REGISTER_CHANNEL", "base", 0x20, 8),
        ("UVM_REGISTER_CHANNEL", "length", 0x28, 8),
        // Present in the block but not read by uvm_api_unregister_channel.
        ("UVM_UNREGISTER_CHANNEL", "gpuUuid", 0, 16),
        ("UVM_UNREGISTER_CHANNEL", "hClient", 0x10, 4),
        ("UVM_UNREGISTER_CHANNEL", "hChannel", 0x14, 4),
        ("UVM_CREATE_EXTERNAL_RANGE", "base", 0, 8),
        ("UVM_CREATE_EXTERNAL_RANGE", "length", 8, 8),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "base", 0, 8),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "length", 8, 8),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "offset", 0x10, 8),
        (
            "UVM_MAP_EXTERNAL_ALLOCATION",
            "perGpuAttributes",
            0x18,
            0x2400,
        ),
        (
            "UVM_MAP_EXTERNAL_ALLOCATION",
            "gpuAttributesCount",
            0x2418,
            8,
        ),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "rmCtrlFd", 0x2420, 4),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "hClient", 0x2424, 4),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "hMemory", 0x2428, 4),
        ("UVM_FREE", "base", 0, 8),
        ("UVM_FREE", "length", 8, 8),
        ("UVM_MAP_DYNAMIC_PARALLELISM_REGION", "base", 0, 8),
        ("UVM_MAP_DYNAMIC_PARALLELISM_REGION", "length", 8, 8),
        ("UVM_MAP_DYNAMIC_PARALLELISM_REGION", "gpuUuid", 0x10, 16),
        ("UVM_ALLOC_SEMAPHORE_POOL", "base", 0, 8),
        ("UVM_ALLOC_SEMAPHORE_POOL", "length", 8, 8),
        ("UVM_ALLOC_SEMAPHORE_POOL", "perGpuAttributes", 0x10, 0x2400),
        ("UVM_ALLOC_SEMAPHORE_POOL", "gpuAttributesCount", 0x2410, 8),
        ("UVM_VALIDATE_VA_RANGE", "base", 0, 8),
        ("UVM_VALIDATE_VA_RANGE", "length", 8, 8),
    ];
    let (mut routes, mut fields, mut attribute_fields) = (0, 0, 0);
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let field: Vec<&str> = line.split(' ').collect();
        match field[0] {
            "ioctl" => {
                let route = ioctl::ROUTES[routes];
                assert_eq!(
                    (
                        hex(field[1]) as u32,
                        field[2],
                        hex(field[3]),
                        hex(field[4]),
                        field[5] == "1",
                        field[6] == "1"
                    ),
                    (
                        route.command,
                        route.name,
                        route.size,
                        route.status,
                        route.needs_va_space,
                        route.heap
                    )
                );
                routes += 1;
            }
            "field" if field[2] == "rmStatus" => {
                let route = ioctl::ROUTES
                    .iter()
                    .find(|route| route.name == field[1])
                    .unwrap();
                assert_eq!((hex(field[3]), hex(field[4])), (route.status, 4));
            }
            "field" => {
                let expected = used
                    .iter()
                    .find(|entry| entry.0 == field[1] && entry.1 == field[2]);
                let expected = expected.unwrap_or_else(|| panic!("{line} is not used"));
                assert_eq!(
                    (hex(field[3]), hex(field[4])),
                    (expected.2, expected.3),
                    "{line}"
                );
                fields += 1;
            }
            "attributes" => assert_eq!(hex(field[1]), ioctl::ATTRIBUTES_SIZE),
            "attribute" => {
                let offsets = [
                    ("gpuUuid", 0, 16),
                    ("gpuMappingType", 0x10, 4),
                    ("gpuCachingType", 0x14, 4),
                    ("gpuFormatType", 0x18, 4),
                    ("gpuElementBits", 0x1c, 4),
                    ("gpuCompressionType", 0x20, 4),
                ];
                assert!(
                    offsets.contains(&(field[1], hex(field[2]), hex(field[3]))),
                    "{line}"
                );
                attribute_fields += 1;
            }
            "constant" => {
                let value = u64::from_str_radix(field[2], 16).unwrap();
                let expected = match field[1] {
                    "UVM_DEINITIALIZE" => u64::from(ioctl::UVM_DEINITIALIZE),
                    "UVM_MAX_GPUS" => ioctl::MAX_GPUS as u64,
                    "UVM_INIT_FLAGS_MASK" => ioctl::INIT_FLAGS_MASK,
                    other => panic!("constant {other}"),
                };
                assert_eq!(value, expected, "{line}");
            }
            other => panic!("record {other}"),
        }
    }
    assert_eq!(
        (routes, fields, attribute_fields),
        (ioctl::ROUTES.len(), used.len(), 6)
    );
}

/// Value of `"key":` in one flat JSON object line (a string without escapes, or a number).
fn json<'a>(line: &'a str, key: &str) -> &'a str {
    let start = line.find(&format!("\"{key}\":")).unwrap() + key.len() + 3;
    let rest = &line[start..];
    match rest.strip_prefix('"') {
        Some(text) => &text[..text.find('"').unwrap()],
        None => &rest[..rest.find([',', '}']).unwrap()],
    }
}

#[test]
#[ignore = "needs NV_RS_UVM_CAPTURE (captured ioctl payloads of the original)"]
fn captured_uvm_requests_are_answered_as_by_the_original() {
    // analysis-580.178.04/reports/cuda-compute-exact-allocation-ioctl-payloads.jsonl: a
    // libcuda context on the original driver with eight V100s visible. Each line has the
    // parameter block before and after the ioctl.
    //
    // The environment is the loaded module's (no MMU notifiers). The backend accepts every
    // request, reports each GPU as a Volta GPU without NUMA onlining under the UUID it was
    // asked for, and reports no context buffers for any channel: which buffers the eight
    // graphics channels have is RM state (nvUvmInterfaceRetainChannel) that the capture
    // does not contain, and no reply byte depends on it.
    //
    // Masks: none. Every byte of every reply is compared.
    let text = std::fs::read_to_string(std::env::var("NV_RS_UVM_CAPTURE").unwrap()).unwrap();
    let mut va_file = File::<128, 40>::open();
    let mut mm_file = File::<128, 40>::open();
    let mut mock = Mock::default();
    let mut counts = std::collections::BTreeMap::<u32, usize>::new();
    let mut mapped_pool = false;
    for line in text
        .lines()
        .filter(|line| json(line, "device") == "/dev/nvidia-uvm")
    {
        let command =
            u32::from_str_radix(json(line, "request").trim_start_matches("0x"), 16).unwrap();
        let parse = |key| -> Vec<u8> {
            let text = json(line, key);
            (0..text.len() / 2)
                .map(|at| u8::from_str_radix(&text[2 * at..2 * at + 2], 16).unwrap())
                .collect()
        };
        let (mut block, after) = (parse("before"), parse("after"));
        let route = ioctl::route_of(command).unwrap();
        assert_eq!(block.len(), route.size, "captured size of {}", route.name);
        assert_eq!(
            (json(line, "return"), json(line, "size_requested")),
            ("0", &*format!("{}", route.size))
        );
        // Descriptor 9 is the VA space file, 10 the mm file (it names 9).
        let returned = match json(line, "fd") {
            "9" => {
                if command == ioctl::UVM_FREE && ioctl::get64(&block, 0) == 0x2_06a0_0000 {
                    // libcuda replaced the pool's mapping by an anonymous one first.
                    assert!(mapped_pool);
                    va_file.vma_closed(0x2_06a0_0000);
                }
                va_file.ioctl(&ENV, &mut mock, command, &mut block, MmTarget::NotUvm)
            }
            "10" => {
                assert_eq!(
                    (command, ioctl::get32(&block, 0)),
                    (ioctl::UVM_MM_INITIALIZE, 9)
                );
                mm_file.ioctl(
                    &ENV,
                    &mut mock,
                    command,
                    &mut block,
                    MmTarget::Other(&mut va_file),
                )
            }
            other => panic!("descriptor {other}"),
        };
        assert_eq!(returned, Ok(0));
        assert_eq!(
            block,
            after,
            "reply of {} (request {})",
            route.name,
            counts.values().sum::<usize>() + 1
        );
        *counts.entry(command).or_default() += 1;
        if command == ioctl::UVM_ALLOC_SEMAPHORE_POOL {
            // The strace of the same sequence shows the pool mapped right after this
            // ioctl: mmap(0x206a00000, 2 MiB, MAP_SHARED | MAP_FIXED, offset = address).
            let vma = Vma {
                start: 0x2_06a0_0000,
                end: 0x2_06c0_0000,
                offset: 0x2_06a0_0000,
                shared_rw: true,
                same_mm: true,
            };
            assert_eq!(va_file.mmap(&ENV, &mut mock, &vma), Ok(0));
            mapped_pool = true;
        }
    }
    let seen: Vec<(u32, usize)> = counts.into_iter().collect();
    assert_eq!(
        seen,
        [
            (0x17, 15),
            (0x18, 14),
            (0x19, 1),
            (0x1a, 1),
            (0x1b, 32),
            (0x1c, 32),
            (0x21, 27),
            (0x22, 29),
            (0x25, 8),
            (0x27, 1),
            (0x41, 1),
            (0x44, 1),
            (0x48, 1),
            (0x49, 27),
            (0x4b, 1),
            (0x3000_0001, 1)
        ]
    );
    // What is left when libcuda is done: nothing but the eight registered GPUs.
    let va_space = va_file.va_space().unwrap();
    assert_eq!(
        (va_space.ranges().count(), va_space.registered_channels()),
        (0, 0)
    );
    assert_eq!(
        mock.log
            .iter()
            .filter(|line| line.starts_with("map_external"))
            .count(),
        27
    );
    assert_eq!(
        mock.log
            .iter()
            .filter(|line| line.starts_with("unmap_external"))
            .count(),
        27
    );
    mock.taken();
    va_file.release(&mut mock).unwrap();
    assert_eq!(mock.log.len(), 8);
    assert!(mock.log.iter().all(|line| line.starts_with("release_gpu")));
    std::println!("192 captured UVM ioctls replied identically, no mask");
}

/// Keep the helper types in use where a test does not need them.
#[test]
fn environment_of_the_proprietary_build() {
    assert_eq!(
        (ENV.va_space_mm, ENV.pageable_memory, ENV.cpu_va_bits),
        (false, false, 48)
    );
    assert_eq!(GpuProperties::volta(3, UUID_C).max_channel_va, 1 << 40);
    let _: Option<String> = None;
}

#[test]
fn pageable_on_gpu_atomics_and_maintenance_ioctls_match_580() {
    let (mut file, mut mock) = (File::<8, 4>::open(), Mock::default());
    let run = |file: &mut File<8, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]| -> u32 {
        file.ioctl(&ENV, mock, cmd, block, MmTarget::NotUvm)
            .unwrap();
        let route = ioctl::route_of(cmd).unwrap();
        ioctl::get32(block, route.status)
    };
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init),
        0
    );

    // Unregistered GPU -> INVALID_DEVICE (0x1b) for pageable_on_gpu & system_wide_atomics.
    let mut pg_gpu = vec![0u8; 0x18];
    pg_gpu[0..16].copy_from_slice(&UUID_A);
    pg_gpu[16] = 0xff;
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PAGEABLE_MEM_ACCESS_ON_GPU,
            &mut pg_gpu
        ),
        status::INVALID_DEVICE.0
    );
    let mut atomics = vec![0u8; 0x14];
    atomics[0..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_SYSTEM_WIDE_ATOMICS,
            &mut atomics
        ),
        status::INVALID_DEVICE.0
    );

    // Register GPU A.
    let mut reg = vec![0u8; 0x28];
    reg[0..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg),
        0
    );

    // Registered GPU A -> pageable_on_gpu succeeds (0 on non-HMM ENV), atomics -> NOT_SUPPORTED on Volta+.
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PAGEABLE_MEM_ACCESS_ON_GPU,
            &mut pg_gpu
        ),
        0
    );
    assert_eq!(pg_gpu[16], 0);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_SYSTEM_WIDE_ATOMICS,
            &mut atomics
        ),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_DISABLE_SYSTEM_WIDE_ATOMICS,
            &mut atomics
        ),
        status::NOT_SUPPORTED.0
    );

    // Maintenance ioctls: flush events, clean up zombie resources, clear access counters.
    for cmd in [
        ioctl::UVM_TOOLS_FLUSH_EVENTS,
        ioctl::UVM_CLEAN_UP_ZOMBIE_RESOURCES,
        ioctl::UVM_CLEAR_ALL_ACCESS_COUNTERS,
    ] {
        let mut blk = vec![0u8; 4];
        assert_eq!(run(&mut file, &mut mock, cmd, &mut blk), 0);
    }

    // Range group migration policy & set_range_group.
    let mut create_rg = vec![0u8; 0x10];
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_RANGE_GROUP,
            &mut create_rg
        ),
        0
    );
    let rg_id = ioctl::get64(&create_rg, 0);
    let mut mig_rg = vec![0u8; 0x110];
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PREVENT_MIGRATION_RANGE_GROUPS,
            &mut mig_rg
        ),
        status::INVALID_ARGUMENT.0
    );
    put64(&mut mig_rg, 0, rg_id);
    put64(&mut mig_rg, 0x100, 1);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PREVENT_MIGRATION_RANGE_GROUPS,
            &mut mig_rg
        ),
        0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOW_MIGRATION_RANGE_GROUPS,
            &mut mig_rg
        ),
        0
    );
    // UVM_SET_RANGE_GROUP_PARAMS: rangeGroupId@0, requestedBase@8, length@0x10.
    let mut set_rg = vec![0u8; 0x20];
    put64(&mut set_rg, 0, 999);
    put64(&mut set_rg, 8, 0x10000);
    put64(&mut set_rg, 0x10, 0x1000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        status::OBJECT_NOT_FOUND.0
    );
    put64(&mut set_rg, 0, rg_id);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        status::INVALID_ADDRESS.0
    );

    // Peer access: register GPU B, enable A<->B, duplicate enable fails, disable succeeds, double disable fails.
    let mut reg_b = vec![0u8; 0x28];
    reg_b[0..16].copy_from_slice(&UUID_B);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_b),
        0
    );
    let mut peer = vec![0u8; 0x24];
    peer[0..16].copy_from_slice(&UUID_A);
    peer[16..32].copy_from_slice(&UUID_B);
    mock.deny_peer_access = true;
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_ENABLE_PEER_ACCESS, &mut peer),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_DISABLE_PEER_ACCESS, &mut peer),
        status::INVALID_DEVICE.0
    );
    mock.deny_peer_access = false;
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_PEER_ACCESS,
            &mut peer
        ),
        0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_PEER_ACCESS,
            &mut peer
        ),
        status::INVALID_DEVICE.0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_DISABLE_PEER_ACCESS,
            &mut peer
        ),
        0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_DISABLE_PEER_ACCESS,
            &mut peer
        ),
        status::INVALID_DEVICE.0
    );

    // Memory policy & discard ioctls (uvm_policy.c error ordering).
    for cmd in [
        ioctl::UVM_SET_PREFERRED_LOCATION,
        ioctl::UVM_UNSET_PREFERRED_LOCATION,
        ioctl::UVM_ENABLE_READ_DUPLICATION,
        ioctl::UVM_DISABLE_READ_DUPLICATION,
        ioctl::UVM_SET_ACCESSED_BY,
        ioctl::UVM_UNSET_ACCESSED_BY,
    ] {
        let route = ioctl::route_of(cmd).unwrap();
        let mut blk = vec![0u8; route.size];
        assert_eq!(
            run(&mut file, &mut mock, cmd, &mut blk),
            status::INVALID_ADDRESS.0
        );
    }
    let mut discard = vec![0u8; 0x20];
    put64(&mut discard, 16, 2); // invalid flags -> INVALID_ARGUMENT before range check
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_DISCARD, &mut discard),
        status::INVALID_ARGUMENT.0
    );
    put64(&mut discard, 16, 1); // UVM_DISCARD_FLAGS_UNMAP -> INVALID_ADDRESS on non-managed range
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_DISCARD, &mut discard),
        status::INVALID_ADDRESS.0
    );

    // UVM_MIGRATE_RANGE_GROUP (0x35): rangeGroupId @ 0, destinationUuid @ 8.
    let mut mig_rg_io = vec![0u8; 0x20];
    put64(&mut mig_rg_io, 0, 999);
    mig_rg_io[8..24].copy_from_slice(&CPU_UUID); // CPU UUID
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MIGRATE_RANGE_GROUP,
            &mut mig_rg_io
        ),
        status::OBJECT_NOT_FOUND.0
    );
    put64(&mut mig_rg_io, 0, rg_id);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MIGRATE_RANGE_GROUP,
            &mut mig_rg_io
        ),
        0
    );

    // UVM_MIGRATE (0x33): invalid range -> INVALID_ADDRESS, invalid flags -> INVALID_ARGUMENT,
    // missing GPU VA space -> INVALID_DEVICE.
    let mut mig = vec![0u8; 0x50];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig),
        status::INVALID_ADDRESS.0
    );
    put64(&mut mig, 0, 0x10000);
    put64(&mut mig, 8, 0x1000);
    put32(&mut mig, 32, 4); // test-only flag -> INVALID_ARGUMENT
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig),
        status::INVALID_ARGUMENT.0
    );
    put32(&mut mig, 32, 0);
    mig[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig),
        status::INVALID_DEVICE.0
    );

    // UVM_ALLOC_DEVICE_P2P (0x4e): invalid range -> INVALID_ARGUMENT, unregistered -> INVALID_DEVICE, registered -> NOT_SUPPORTED.
    let mut p2p_alloc = vec![0u8; 0x38];
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOC_DEVICE_P2P,
            &mut p2p_alloc
        ),
        status::INVALID_ARGUMENT.0
    );
    put64(&mut p2p_alloc, 0, 0x10000);
    put64(&mut p2p_alloc, 8, 0x1000);
    p2p_alloc[24..40].copy_from_slice(&UUID_C);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOC_DEVICE_P2P,
            &mut p2p_alloc
        ),
        status::INVALID_DEVICE.0
    );
    p2p_alloc[24..40].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOC_DEVICE_P2P,
            &mut p2p_alloc
        ),
        status::NOT_SUPPORTED.0
    );

    // UVM_POPULATE_PAGEABLE (0x47): non-zero flags -> INVALID_ARGUMENT, invalid range -> INVALID_ADDRESS, valid -> OK.
    let mut pop = vec![0u8; 0x18];
    put32(&mut pop, 16, 1);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_POPULATE_PAGEABLE, &mut pop),
        status::INVALID_ARGUMENT.0
    );
    put32(&mut pop, 16, 0);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_POPULATE_PAGEABLE, &mut pop),
        status::INVALID_ADDRESS.0
    );
    put64(&mut pop, 0, 0x10000);
    put64(&mut pop, 8, 0x2000);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_POPULATE_PAGEABLE, &mut pop),
        0
    );

    // UVM_MAP_EXTERNAL_SPARSE (0x4a): unaligned/missing range -> INVALID_ADDRESS, missing VA space -> INVALID_DEVICE.
    let mut sparse = vec![0u8; 0x28];
    put64(&mut sparse, 0, 0x1000);
    put64(&mut sparse, 8, 0x1000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MAP_EXTERNAL_SPARSE,
            &mut sparse
        ),
        status::INVALID_ADDRESS.0
    );
    let mut ext = vec![0u8; 0x18];
    put64(&mut ext, 0, 0x10_0000);
    put64(&mut ext, 8, 0x20_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            &mut ext
        ),
        0
    );
    put64(&mut sparse, 0, 0x10_0000);
    put64(&mut sparse, 8, 0x10_0000);
    sparse[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MAP_EXTERNAL_SPARSE,
            &mut sparse
        ),
        status::INVALID_DEVICE.0
    );
}

#[test]
fn managed_range_policy_and_migrate_match_uvm_policy_c() {
    fn run(file: &mut File<16, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]) -> u32 {
        assert_eq!(
            file.ioctl(
                &Environment::PROPRIETARY_BUILD,
                mock,
                cmd,
                block,
                MmTarget::NotUvm,
            )
            .unwrap(),
            0
        );
        let off = ioctl::route_of(cmd).unwrap().status;
        u32::from_le_bytes(block[off..off + 4].try_into().unwrap())
    }
    let mut mock = Mock::default();
    let mut file = File::<16, 4>::open();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init),
        0
    );

    // mmap creates a RangeKind::Managed range [0x4000_0000, 0x4020_0000).
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4020_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(
        file.mmap(&Environment::PROPRIETARY_BUILD, &mut mock, &vma)
            .unwrap(),
        0
    );

    // UVM_DISABLE_READ_DUPLICATION / UVM_ENABLE_READ_DUPLICATION succeed on managed subrange.
    for cmd in [
        ioctl::UVM_DISABLE_READ_DUPLICATION,
        ioctl::UVM_ENABLE_READ_DUPLICATION,
        ioctl::UVM_UNSET_PREFERRED_LOCATION,
    ] {
        let route = ioctl::route_of(cmd).unwrap();
        let mut blk = vec![0u8; route.size];
        put64(&mut blk, 0, 0x4000_0000);
        put64(&mut blk, 8, 0x20_0000);
        assert_eq!(run(&mut file, &mut mock, cmd, &mut blk), 0);
    }

    // UVM_SET_PREFERRED_LOCATION with CPU UUID succeeds; unknown GPU -> INVALID_DEVICE.
    let mut pref = vec![
        0u8;
        ioctl::route_of(ioctl::UVM_SET_PREFERRED_LOCATION)
            .unwrap()
            .size
    ];
    put64(&mut pref, 0, 0x4000_0000);
    put64(&mut pref, 8, 0x1_0000);
    pref[16..32].copy_from_slice(&CPU_UUID);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref
        ),
        0
    );
    pref[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref
        ),
        status::INVALID_DEVICE.0
    );

    // UVM_DISCARD and UVM_MIGRATE to CPU succeed on managed range.
    let mut discard = vec![0u8; 0x20];
    put64(&mut discard, 0, 0x4000_0000);
    put64(&mut discard, 8, 0x1_0000);
    put64(&mut discard, 16, 0);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_DISCARD, &mut discard),
        0
    );

    let mut mig = vec![0u8; 0x50];
    put64(&mut mig, 0, 0x4000_0000);
    put64(&mut mig, 8, 0x1_0000);
    mig[16..32].copy_from_slice(&CPU_UUID);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig), 0);
}

#[test]
fn managed_policy_tracking_prefetch_and_range_group_migration() {
    fn run(file: &mut File<32, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]) -> u32 {
        assert_eq!(
            file.ioctl(&ENV, mock, cmd, block, MmTarget::NotUvm)
                .unwrap(),
            0
        );
        let off = ioctl::route_of(cmd).unwrap().status;
        u32::from_le_bytes(block[off..off + 4].try_into().unwrap())
    }

    let mut mock = Mock::default();
    let mut file = File::<32, 4>::open();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init),
        0
    );

    // Register GPU A and its GPU VA space BEFORE mmap (matching libcuda order).
    let mut reg_gpu = vec![0u8; 0x28];
    reg_gpu[..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_gpu),
        0
    );

    let mut reg_va = vec![0u8; 0x20];
    reg_va[..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_REGISTER_GPU_VASPACE,
            &mut reg_va
        ),
        0
    );

    // Allocate a semaphore pool for async UVM_MIGRATE semaphore release testing.
    let mut sem = vec![0u8; 0x2420];
    put64(&mut sem, 0, 0x2000_0000);
    put64(&mut sem, 8, 0x1000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOC_SEMAPHORE_POOL,
            &mut sem
        ),
        0
    );

    // mmap creates a 256 KiB managed range [0x4000_0000, 0x4004_0000).
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4004_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma).unwrap(), 0);
    let _ = mock.taken();

    // 1. Set preferred location to GPU A on first 128 KiB, CPU on second 128 KiB -> splits range.
    let mut pref = vec![0u8; 0x28];
    put64(&mut pref, 0, 0x4000_0000);
    put64(&mut pref, 8, 0x2_0000);
    pref[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref
        ),
        0
    );
    put64(&mut pref, 0, 0x4002_0000);
    put64(&mut pref, 8, 0x2_0000);
    pref[16..32].copy_from_slice(&CPU_UUID);
    put32(&mut pref, 32, (-1i32) as u32);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref
        ),
        0
    );
    let managed: Vec<Range> = file
        .va_space()
        .unwrap()
        .ranges()
        .copied()
        .filter(|r| matches!(r.kind, RangeKind::Managed { .. }))
        .collect();
    assert_eq!(managed.len(), 2);
    for r in &managed {
        let RangeKind::Managed { vma_base, policy } = r.kind else {
            unreachable!()
        };
        assert_eq!(vma_base, 0x4000_0000);
        if r.start == 0x4000_0000 {
            assert_eq!(r.end, 0x4001_ffff);
            assert_eq!(policy.preferred_location, Some(ProcessorId::Gpu(0)));
        } else {
            assert_eq!(r.start, 0x4002_0000);
            assert_eq!(r.end, 0x4003_ffff);
            assert_eq!(policy.preferred_location, Some(ProcessorId::Cpu));
            assert_eq!(policy.preferred_nid, -1);
        }
    }

    // 2. SET_ACCESSED_BY on GPU A eagerly maps GPU PTEs when read duplication is not enabled.
    let mut acc = vec![0u8; 0x28];
    put64(&mut acc, 0, 0x4000_0000);
    put64(&mut acc, 8, 0x2_0000);
    acc[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_SET_ACCESSED_BY, &mut acc),
        0
    );
    assert_eq!(
        mock.taken(),
        vec!["managed_prefetch_gpu 101 40000000 20000"]
    );

    // 3. Enable read duplication on second half, then SET_ACCESSED_BY -> read dup takes precedence (no eager map).
    let mut rd = vec![0u8; 0x18];
    put64(&mut rd, 0, 0x4002_0000);
    put64(&mut rd, 8, 0x2_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_READ_DUPLICATION,
            &mut rd
        ),
        0
    );
    put64(&mut acc, 0, 0x4002_0000);
    put64(&mut acc, 8, 0x2_0000);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_SET_ACCESSED_BY, &mut acc),
        0
    );
    assert!(mock.taken().is_empty());

    // 4. Async UVM_MIGRATE to GPU A eagerly populates PTEs and releases semaphore.
    let mut mig = vec![0u8; 0x50];
    put64(&mut mig, 0, 0x4000_0000);
    put64(&mut mig, 8, 0x4_0000);
    mig[16..32].copy_from_slice(&UUID_A);
    put32(&mut mig, 32, 1); // UVM_MIGRATE_FLAG_ASYNC
    put64(&mut mig, 40, 0x2000_0000);
    put32(&mut mig, 48, 0x42);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig), 0);
    assert_eq!(
        mock.taken(),
        vec![
            "managed_prefetch_gpu 101 40000000 40000",
            "semaphore_pool_release 20000000 0x42",
        ]
    );

    // 5. Async UVM_MIGRATE to CPU unmaps GPU PTEs and releases semaphore.
    mig[16..32].copy_from_slice(&CPU_UUID);
    put32(&mut mig, 48, 0x43);
    put32(&mut mig, 52, (-1i32) as u32);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig), 0);
    assert_eq!(
        mock.taken(),
        vec![
            "managed_unmap_gpu 101 40000000 40000",
            "semaphore_pool_release 20000000 0x43",
        ]
    );

    // 6. UVM_SET_RANGE_GROUP + UVM_MIGRATE_RANGE_GROUP migrates member ranges.
    let mut rg = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut rg),
        0
    );
    let rg_id = u64::from_le_bytes(rg[0..8].try_into().unwrap());
    // UVM_SET_RANGE_GROUP_PARAMS: rangeGroupId@0, requestedBase@8, length@0x10.
    let mut set_rg = vec![0u8; 0x20];
    put64(&mut set_rg, 0, rg_id);
    put64(&mut set_rg, 8, 0x4000_0000);
    put64(&mut set_rg, 0x10, 0x2_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        0
    );
    let mut mig_rg = vec![0u8; 0x20];
    put64(&mut mig_rg, 0, rg_id);
    mig_rg[8..24].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MIGRATE_RANGE_GROUP,
            &mut mig_rg
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        vec!["managed_prefetch_gpu 101 40000000 20000"]
    );

    // 7. vma_closed removes all split managed sub-ranges for that VMA.
    file.vma_closed(0x4000_0000);
    assert!(file
        .va_space()
        .unwrap()
        .ranges()
        .all(|r| !matches!(r.kind, RangeKind::Managed { .. })));
}

/// `vm_ops->close` of the kernel node frees a managed range only for the VMA that covers
/// exactly the extent `mmap` mapped (splits and moves are refused in `uvm_node.c`).
#[test]
fn kernel_file_vma_close_frees_a_managed_range_only_when_whole() {
    const START: u64 = 0x4000_0000;
    const END: u64 = 0x4020_0000;
    const EADDRINUSE: i32 = 98;
    let vma = Vma {
        start: START,
        end: END,
        offset: START,
        shared_rw: true,
        same_mm: true,
    };
    let mut mock = Mock::default();
    let mut file = KernelFile::<64, 40>::new();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_INITIALIZE, &mut init, false, None),
        Ok(0)
    );
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(0));

    // A piece of a split VMA, or a VMA of another extent at the same base: nothing is freed.
    file.vma_closed(&mut mock, START + 0x1000, END);
    file.vma_closed(&mut mock, START, END - 0x1000);
    file.vma_closed(&mut mock, START, END + 0x1000);
    assert!(mock.managed_unmaps.is_empty());
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(-EADDRINUSE));

    // The whole VMA: the range goes and its base is free again.
    file.vma_closed(&mut mock, START, END);
    assert_eq!(mock.managed_unmaps, [START]);
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(0));
}

/// `KernelFile::init_from_zeroed` reproduces `KernelFile::new()` field-for-field and
/// `MmState::Uninitialized` has discriminant 0 so zero-backed `kvzalloc` storage is valid
/// immediately without a 571 KiB `.rodata` copy.
#[test]
fn kernel_file_init_from_zeroed_matches_new_field_for_field() {
    assert_eq!(MmState::Uninitialized as u8, 0);
    let reference = KernelFile::<64, 40>::new();
    let mut in_place = KernelFile::<64, 40>::new();
    in_place.init_from_zeroed();
    in_place.assert_eq_fields(&reference);
    assert!(!in_place.is_va_space());

    let mut mock = Mock::default();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        in_place.ioctl(&ENV, &mut mock, ioctl::UVM_INITIALIZE, &mut init, false, None),
        Ok(0)
    );
    assert!(in_place.is_va_space());
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4020_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(in_place.mmap(&ENV, &mut mock, &vma), Ok(0));
    in_place.vma_closed(&mut mock, 0x4000_0000, 0x4020_0000);
    assert_eq!(mock.managed_unmaps, [0x4000_0000]);
}

#[test]
fn partial_managed_2m_migrate_to_cpu_unmaps_only_subrange() {
    let mut mock = Mock::default();
    let mut file = KernelFile::<64, 40>::new();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_INITIALIZE, &mut init, false, None),
        Ok(0)
    );
    let mut reg_gpu = vec![0u8; 0x28];
    reg_gpu[..16].copy_from_slice(&UUID_A);
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_gpu, false, None),
        Ok(0)
    );
    let mut reg_vas = vec![0u8; 0x20];
    reg_vas[..16].copy_from_slice(&UUID_A);
    put32(&mut reg_vas, 16, 0xc1d0_0001);
    put32(&mut reg_vas, 20, 0xbeef_0001);
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_REGISTER_GPU_VASPACE, &mut reg_vas, false, None),
        Ok(0)
    );

    // Map a 2 MiB-aligned managed allocation [0x4000_0000, 0x4020_0000).
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4020_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(0));
    let _ = mock.taken();

    // Migrate sub-range [4 KiB .. 1 MiB) to CPU.
    let mut mig = vec![0u8; 0x50];
    put64(&mut mig, 0, 0x4000_1000);
    put64(&mut mig, 8, 0x000f_f000); // 1 MiB - 4 KiB
    mig[16..32].copy_from_slice(&CPU_UUID);
    put32(&mut mig, 52, (-1i32) as u32);
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_MIGRATE, &mut mig, false, None),
        Ok(0)
    );
    assert_eq!(mock.taken(), vec!["managed_unmap_gpu 101 40001000 ff000"]);
    // Whole 2 MiB backing range remains live (not torn down).
    assert!(mock.managed_unmaps.is_empty());

    // Subsequent partial prefetch back to GPU covers only the requested sub-range.
    mig[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_MIGRATE, &mut mig, false, None),
        Ok(0)
    );
    assert_eq!(mock.taken(), vec!["managed_prefetch_gpu 101 40001000 ff000"]);

    // Full VMA close unmaps the 2 MiB managed range cleanly.
    file.vma_closed(&mut mock, 0x4000_0000, 0x4020_0000);
    assert_eq!(mock.managed_unmaps, [0x4000_0000]);
}

#[test]
fn external_unmap_rejects_live_leaf_cuts_and_allows_sysmem_4k_splits() {
    let mut mock = Mock::default();
    let mut file = KernelFile::<64, 40>::new();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_INITIALIZE, &mut init, false, None),
        Ok(0)
    );
    let mut reg_gpu = vec![0u8; 0x28];
    reg_gpu[..16].copy_from_slice(&UUID_A);
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_gpu, false, None),
        Ok(0)
    );
    let mut reg_vas = vec![0u8; 0x20];
    reg_vas[..16].copy_from_slice(&UUID_A);
    assert_eq!(
        file.ioctl(&ENV, &mut mock, ioctl::UVM_REGISTER_GPU_VASPACE, &mut reg_vas, false, None),
        Ok(0)
    );
    let _ = mock.taken();

    let map_ext = |file: &mut KernelFile<64, 40>, mock: &mut Mock, base: u64, len: u64| {
        let mut cr = vec![0u8; 0x18];
        put64(&mut cr, 0, base);
        put64(&mut cr, 8, len);
        assert_eq!(
            file.ioctl(&ENV, mock, ioctl::UVM_CREATE_EXTERNAL_RANGE, &mut cr, false, None),
            Ok(0)
        );
        let mut map_blk = vec![0u8; 0x2430];
        put64(&mut map_blk, 0, base);
        put64(&mut map_blk, 8, len);
        map_blk[0x18..0x28].copy_from_slice(&UUID_A);
        put64(&mut map_blk, 0x2418, 1);
        put32(&mut map_blk, 0x2420, 3);
        put32(&mut map_blk, 0x2424, 0xc1d0_0001);
        put32(&mut map_blk, 0x2428, 0x5c00_0052);
        assert_eq!(
            file.ioctl(&ENV, mock, ioctl::UVM_MAP_EXTERNAL_ALLOCATION, &mut map_blk, false, None),
            Ok(0)
        );
        assert_eq!(u32::from_le_bytes(map_blk[0x242c..0x2430].try_into().unwrap()), status::OK.0);
        let _ = mock.taken();
    };
    let unmap_ext = |file: &mut KernelFile<64, 40>, mock: &mut Mock, base: u64, len: u64| -> u32 {
        let mut unmap = vec![0u8; 0x28];
        put64(&mut unmap, 0, base);
        put64(&mut unmap, 8, len);
        unmap[0x10..0x20].copy_from_slice(&UUID_A);
        assert_eq!(
            file.ioctl(&ENV, mock, ioctl::UVM_UNMAP_EXTERNAL, &mut unmap, false, None),
            Ok(0)
        );
        u32::from_le_bytes(unmap[0x20..0x24].try_into().unwrap())
    };

    // 1) 68 KiB vidmem map (64K leaf + 4K leaf at 64K alignment):
    //    cutting the 64K leaf at 4K returns INVALID_ADDRESS with zero unmap calls;
    //    exact [base, base+64K) and [base+64K, base+68K) succeed.
    let b68k = 0x1_0000_0000u64;
    map_ext(&mut file, &mut mock, b68k, 0x1_1000);
    mock.ext_leaves.push((0x101, b68k, 0x1_0000));
    mock.ext_leaves.push((0x101, b68k + 0x1_0000, 0x1000));
    assert_eq!(unmap_ext(&mut file, &mut mock, b68k, 0x1000), status::INVALID_ADDRESS.0);
    assert!(mock.taken().is_empty());
    assert_eq!(unmap_ext(&mut file, &mut mock, b68k, 0x1_0000), status::OK.0);
    assert_eq!(mock.taken(), vec!["unmap_external 101 100000000 10000"]);
    assert_eq!(unmap_ext(&mut file, &mut mock, b68k + 0x1_0000, 0x1000), status::OK.0);
    assert_eq!(mock.taken(), vec!["unmap_external 101 100010000 1000"]);

    // 2) 3 MiB vidmem map (2M leaf + 16 x 64K leaves at 2M alignment):
    //    cutting the 2M leaf at 64K returns INVALID_ADDRESS; [base, +2M) and [base+2M, +1M) succeed.
    let b3m = 0x2_0000_0000u64;
    map_ext(&mut file, &mut mock, b3m, 0x30_0000);
    mock.ext_leaves.push((0x101, b3m, 0x20_0000));
    for i in 0..16u64 {
        mock.ext_leaves.push((0x101, b3m + 0x20_0000 + i * 0x1_0000, 0x1_0000));
    }
    assert_eq!(unmap_ext(&mut file, &mut mock, b3m, 0x1_0000), status::INVALID_ADDRESS.0);
    assert!(mock.taken().is_empty());
    assert_eq!(unmap_ext(&mut file, &mut mock, b3m, 0x20_0000), status::OK.0);
    assert_eq!(mock.taken(), vec!["unmap_external 101 200000000 200000"]);
    assert_eq!(unmap_ext(&mut file, &mut mock, b3m + 0x20_0000, 0x10_0000), status::OK.0);
    assert_eq!(mock.taken(), vec!["unmap_external 101 200200000 100000"]);

    // 3) 512 MiB + 2 MiB vidmem map (512M leaf + 2M leaf at 512M alignment):
    //    cutting the 512M leaf at 2M returns INVALID_ADDRESS; [base+512M, +2M) and [base, +512M) succeed.
    let b514m = 0x4_0000_0000u64;
    map_ext(&mut file, &mut mock, b514m, 0x2020_0000);
    mock.ext_leaves.push((0x101, b514m, 0x2000_0000));
    mock.ext_leaves.push((0x101, b514m + 0x2000_0000, 0x20_0000));
    assert_eq!(unmap_ext(&mut file, &mut mock, b514m, 0x20_0000), status::INVALID_ADDRESS.0);
    assert!(mock.taken().is_empty());
    assert_eq!(unmap_ext(&mut file, &mut mock, b514m + 0x2000_0000, 0x20_0000), status::OK.0);
    assert_eq!(mock.taken(), vec!["unmap_external 101 420000000 200000"]);
    assert_eq!(unmap_ext(&mut file, &mut mock, b514m, 0x2000_0000), status::OK.0);
    assert_eq!(mock.taken(), vec!["unmap_external 101 400000000 20000000"]);

    // 4) 2 MiB-aligned sysmem map (all 4K PTEs): 4K partial unmap succeeds (P2 fix).
    let bsys = 0x6_0000_0000u64;
    map_ext(&mut file, &mut mock, bsys, 0x20_0000);
    for k in 0..512u64 {
        mock.ext_leaves.push((0x101, bsys + k * 0x1000, 0x1000));
    }
    assert_eq!(unmap_ext(&mut file, &mut mock, bsys, 0x1000), status::OK.0);
    assert_eq!(mock.taken(), vec!["unmap_external 101 600000000 1000"]);
    assert_eq!(unmap_ext(&mut file, &mut mock, bsys + 0x1000, 0x1f_f000), status::OK.0);
    assert_eq!(mock.taken(), vec!["unmap_external 101 600001000 1ff000"]);
}

/// GCC-verified 615.71.09 UVM userspace ioctl ABI compatibility (`uvm_ioctl.h` / `uvm.c`),
/// while keeping 580.178.04 routes and handlers 100% intact.
#[test]
fn abi_615_uvm_ioctl_routes_and_handlers() {
    // 1. Verify route size / rmStatus offset switching between 580 and 615.
    let changed: &[(u32, (usize, usize), (usize, usize))] = &[
        (ioctl::UVM_FREE, (0x18, 0x10), (0x10, 0x08)),
        (ioctl::UVM_UNREGISTER_CHANNEL, (0x1c, 0x18), (0x0c, 0x08)),
        (ioctl::UVM_ADD_SESSION, (0x18, 0x14), (0x08, 0x04)),
        (ioctl::UVM_ENABLE_COUNTERS, (0x38c, 0x388), (0x388, 0x384)),
        (ioctl::UVM_MAP_COUNTER, (0x30, 0x28), (0x28, 0x20)),
        (ioctl::UVM_CREATE_EVENT_QUEUE, (0x20, 0x1c), (0x28, 0x24)),
        (ioctl::UVM_REMOVE_EVENT_QUEUE, (0x0c, 0x08), (0x08, 0x04)),
        (ioctl::UVM_EVENT_CTRL, (0x14, 0x10), (0x10, 0x0c)),
    ];
    for &(cmd, (s5, o5), (s6, o6)) in changed {
        let r5 = ioctl::route_of_for_abi(cmd, false).expect("580 route");
        let r6 = ioctl::route_of_for_abi(cmd, true).expect("615 route");
        assert_eq!((r5.size, r5.status), (s5, o5), "580 mismatch for {cmd:#x}");
        assert_eq!((r6.size, r6.status), (s6, o6), "615 mismatch for {cmd:#x}");
    }

    // 2. New 615 ioctls exist only on 615; removed 580 ioctls return None (-ENOSYS) on 615.
    let added: &[(u32, usize, usize)] = &[
        (ioctl::UVM_QUERY_RESIDENCY, 0x50, 0x4c),
        (ioctl::UVM_IS_DMA_BUF_IMPORT_SUPPORTED, 0x08, 0x04),
        (ioctl::UVM_IMPORT_DMA_BUF, 0x18, 0x14),
        (ioctl::UVM_MAP_DMA_BUF, 0x28, 0x20),
        (ioctl::UVM_UNMAP_DMA_BUF, 0x28, 0x20),
    ];
    for &(cmd, sz, st) in added {
        assert!(ioctl::route_of_for_abi(cmd, false).is_none());
        let r6 = ioctl::route_of_for_abi(cmd, true).expect("615 added route");
        assert_eq!((r6.size, r6.status), (sz, st));
    }
    for &removed in &[
        ioctl::UVM_CREATE_RANGE_GROUP,
        ioctl::UVM_DESTROY_RANGE_GROUP,
        ioctl::UVM_SET_RANGE_GROUP,
        ioctl::UVM_PREVENT_MIGRATION_RANGE_GROUPS,
        ioctl::UVM_ALLOW_MIGRATION_RANGE_GROUPS,
        ioctl::UVM_MIGRATE_RANGE_GROUP,
        ioctl::UVM_ENABLE_SYSTEM_WIDE_ATOMICS,
        ioctl::UVM_DISABLE_SYSTEM_WIDE_ATOMICS,
        ioctl::UVM_REGISTER_MPS_SERVER,
        ioctl::UVM_REGISTER_MPS_CLIENT,
        ioctl::UVM_REMOVE_SESSION,
        ioctl::UVM_RUN_TEST,
    ] {
        assert!(ioctl::route_of_for_abi(removed, false).is_some());
        assert!(ioctl::route_of_for_abi(removed, true).is_none());
    }

    // 3. UVM_INITIALIZE flags: bit 2 (DISABLE_PAGEABLE_ACCESS = 0x4) rejected on 580, accepted on 615.
    let mut mock = Mock::default();
    let mut f580 = File::<64, 40>::open();
    let mut init_f = [0u8; 0x10];
    ioctl::put64(&mut init_f, 0, ioctl::INIT_FLAGS_DISABLE_PAGEABLE_ACCESS);
    assert_eq!(
        f580.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_INITIALIZE, &mut init_f, MmTarget::NotUvm, false),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&init_f, 8), status::INVALID_ARGUMENT.0);

    let mut kf = KernelFile::<64, 40>::new();
    kf.init_from_zeroed();
    let mut init615 = [0u8; 0x10];
    ioctl::put64(&mut init615, 0, ioctl::INIT_FLAGS_MASK_615);
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_INITIALIZE, &mut init615, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&init615, 8), status::OK.0);
    assert!(kf.is_va_space());

    // Pageable mem access reports 0 when DISABLE_PAGEABLE_ACCESS is set (even on pageable env).
    let pageable_env = Environment {
        pageable_memory: true,
        va_space_mm: true,
        ..ENV
    };
    let mut pma = [0xffu8; 0x08];
    assert_eq!(
        kf.ioctl_for_abi(&pageable_env, &mut mock, ioctl::UVM_PAGEABLE_MEM_ACCESS, &mut pma, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&pma, 4), status::OK.0);
    assert_eq!(pma[0], 0);

    // 4. 615 16-byte UVM_FREE frees external range by base alone and writes rmStatus@8.
    let mut ext = [0u8; 0x18];
    ioctl::put64(&mut ext, 0, 0x2_0000_0000);
    ioctl::put64(&mut ext, 8, 0x20_0000);
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_CREATE_EXTERNAL_RANGE, &mut ext, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&ext, 0x10), status::OK.0);

    let mut free615 = [0u8; 0x10];
    ioctl::put64(&mut free615, 0, 0x2_0000_0000);
    ioctl::put32(&mut free615, 8, 0xdead_beef);
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_FREE, &mut free615, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&free615, 8), status::OK.0);

    // Re-freeing the same base fails with INVALID_ADDRESS at offset 8.
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_FREE, &mut free615, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&free615, 8), status::INVALID_ADDRESS.0);

    // 5. 615 12-byte UVM_UNREGISTER_CHANNEL reads hClient@0, hChannel@4, writes rmStatus@8.
    let mut unreg615 = [0u8; 0x0c];
    ioctl::put32(&mut unreg615, 0, 0xc1d0_0001);
    ioctl::put32(&mut unreg615, 4, 0x5c00_0001);
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_UNREGISTER_CHANNEL, &mut unreg615, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&unreg615, 8), status::INVALID_CHANNEL.0);

    // 6. 615 DMA-BUF & residency ioctls.
    let mut dmabuf_sup = [0xffu8; 0x08];
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_IS_DMA_BUF_IMPORT_SUPPORTED, &mut dmabuf_sup, false, None, true),
        Ok(0)
    );
    assert_eq!(dmabuf_sup[0], 0);
    assert_eq!(ioctl::get32(&dmabuf_sup, 4), status::OK.0);

    let mut dmabuf_imp = [0u8; 0x18];
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_IMPORT_DMA_BUF, &mut dmabuf_imp, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&dmabuf_imp, 0x14), status::NOT_SUPPORTED.0);

    let mut res_bad = [0u8; 0x50];
    ioctl::put64(&mut res_bad, 0, 0x123); // unaligned
    ioctl::put64(&mut res_bad, 8, 0x1000);
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_QUERY_RESIDENCY, &mut res_bad, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&res_bad, 0x4c), status::INVALID_ADDRESS.0);

    let mut res_ok = [0u8; 0x50];
    ioctl::put64(&mut res_ok, 0, 0x1000_0000);
    ioctl::put64(&mut res_ok, 8, 0x1000);
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_QUERY_RESIDENCY, &mut res_ok, false, None, true),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&res_ok, 0x4c), status::NOT_SUPPORTED.0);

    // Removed range-group ioctl returns -ENOSYS on 615.
    let mut rg = [0u8; 0x10];
    assert_eq!(
        kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut rg, false, None, true),
        Ok(-ioctl::errno::ENOSYS)
    );
}

/// UVM_FREE of a dynamic-parallelism (SKED reflected) range unmaps the whole range under both
/// ABIs. 615's 16-byte UVM_FREE frees by base alone (`uvm_api_free` destroys the range found at
/// `base`), so the unmap takes the range's own length, which under 580 is the length asked.
/// The ranges are the 4 KiB one libcuda creates and a 2 MiB one; the map ioctl is the same
/// under both ABIs.
#[test]
fn free_unmaps_a_whole_sked_reflected_range_under_580_and_615() {
    let ranges: [(u64, u64); 2] = [(0x7f8d_fac0_0000, 0x1000), (0x20_0000, 0x20_0000)];
    for is_615 in [false, true] {
        let (mut file, mut mock) = ready();
        let run = |file: &mut TestFile, mock: &mut Mock, command: u32, fill: &[(usize, u64)]| {
            let route = ioctl::route_of_for_abi(command, is_615).unwrap();
            let mut block = vec![0u8; route.size];
            put32(&mut block, route.status, 0xdead_beef);
            for &(offset, value) in fill {
                put64(&mut block, offset, value);
            }
            if command == ioctl::UVM_MAP_DYNAMIC_PARALLELISM_REGION {
                block[0x10..0x20].copy_from_slice(&UUID_A);
            }
            assert_eq!(
                file.ioctl_for_abi(&ENV, mock, command, &mut block, MmTarget::NotUvm, is_615),
                Ok(0)
            );
            (block.len(), ioctl::get32(&block, route.status))
        };
        for &(base, length) in &ranges {
            let map = run(&mut file, &mut mock, ioctl::UVM_MAP_DYNAMIC_PARALLELISM_REGION, &[(0, base), (8, length)]);
            assert_eq!(map, (0x28, 0), "615 {is_615}: map {base:x} {length:x}");
        }
        assert_eq!(
            mock.taken(),
            ["map_sked 101 7f8dfac00000 1000", "map_sked 101 200000 200000"]
        );
        for &(base, length) in &ranges {
            // 580: base and length (24 bytes); 615: base only (16 bytes), status at 8.
            let fill: &[(usize, u64)] = if is_615 { &[(0, base)] } else { &[(0, base), (8, length)] };
            let free = run(&mut file, &mut mock, ioctl::UVM_FREE, fill);
            assert_eq!(free, (if is_615 { 0x10 } else { 0x18 }, 0), "615 {is_615}: free {base:x}");
            assert_eq!(
                mock.taken(),
                [format!("unmap_sked 101 {base:x} {length:x}")],
                "615 {is_615}: the free unmaps the whole range"
            );
            // The range is gone: a second free finds nothing and unmaps nothing.
            let again = run(&mut file, &mut mock, ioctl::UVM_FREE, fill);
            assert_eq!(again.1, ADDRESS, "615 {is_615}: free {base:x} again");
            assert!(mock.taken().is_empty());
        }
    }
}

/// `UVM_SET_RANGE_GROUP_PARAMS` as 580.178.04 `uvm_ioctl.h` lays it out (gcc on the stock
/// tree): `rangeGroupId` at 0, `requestedBase` at 8, `length` at 0x10, `rmStatus` at 0x18,
/// 0x20 bytes. 615.71.09 no longer has the ioctl.
fn set_range_group_block(range_group_id: u64, requested_base: u64, length: u64) -> Vec<u8> {
    let mut block = vec![0u8; 0x20];
    put64(&mut block, 0x00, range_group_id);
    put64(&mut block, 0x08, requested_base);
    put64(&mut block, 0x10, length);
    put32(&mut block, 0x18, 0xdead_beef);
    block
}

/// `uvm_api_set_range_group` (`uvm_range_group.c:300`) on a block built from the stock 580
/// layout: the range check, then the group lookup, then the managed coverage. CUDA's call
/// (group `UVM_RANGE_GROUP_ID_NONE` at 0, its range at 8) is answered, and a block in the
/// port's old order {requestedBase, length, rangeGroupId} no longer places a range.
#[test]
fn set_range_group_reads_the_stock_580_params_layout() {
    fn run(file: &mut File<32, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]) -> u32 {
        assert_eq!(file.ioctl(&ENV, mock, cmd, block, MmTarget::NotUvm).unwrap(), 0);
        ioctl::get32(block, ioctl::route_of(cmd).unwrap().status)
    }
    fn group_at(file: &File<32, 4>, address: u64) -> u64 {
        file.va_space().unwrap().range_group_at(address)
    }
    let route = ioctl::route_of(ioctl::UVM_SET_RANGE_GROUP).unwrap();
    assert_eq!((route.size, route.status), (0x20, 0x18));

    let mut mock = Mock::default();
    let mut file = File::<32, 4>::open();
    let mut init = vec![0u8; 0x10];
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init), 0);
    let mut reg_gpu = vec![0u8; 0x28];
    reg_gpu[..16].copy_from_slice(&UUID_A);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_gpu), 0);
    let mut reg_va = vec![0u8; 0x20];
    reg_va[..16].copy_from_slice(&UUID_A);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU_VASPACE, &mut reg_va), 0);
    // A 256 KiB managed range [0x4000_0000, 0x4004_0000).
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4004_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma).unwrap(), 0);
    let mut create = vec![0u8; 0x10];
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut create), 0);
    let rg = ioctl::get64(&create, 0);
    assert_eq!(rg, 1);

    // The first 128 KiB into the group; the block comes back with only rmStatus changed.
    let mut set = set_range_group_block(rg, 0x4000_0000, 0x2_0000);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_SET_RANGE_GROUP, &mut set), 0);
    assert_eq!(&set[..0x18], &set_range_group_block(rg, 0x4000_0000, 0x2_0000)[..0x18]);
    assert_eq!(group_at(&file, 0x4000_0000), rg);
    assert_eq!(group_at(&file, 0x4001_f000), rg);
    assert_eq!(group_at(&file, 0x4002_0000), 0);

    // CUDA's call: UVM_RANGE_GROUP_ID_NONE with the whole range takes it out of the group.
    let mut none = set_range_group_block(0, 0x4000_0000, 0x4_0000);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_SET_RANGE_GROUP, &mut none), 0);
    assert_eq!(group_at(&file, 0x4000_0000), 0);
    assert_eq!(group_at(&file, 0x4003_f000), 0);

    // An unknown group over a valid managed range: NV_ERR_OBJECT_NOT_FOUND.
    let mut unknown = set_range_group_block(rg + 100, 0x4000_0000, 0x2_0000);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_SET_RANGE_GROUP, &mut unknown),
        status::OBJECT_NOT_FOUND.0
    );
    // uvm_api_range_invalid comes before the group lookup.
    let mut unaligned = set_range_group_block(rg + 100, 0x4000_0800, 0x2_0000);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_SET_RANGE_GROUP, &mut unaligned), ADDRESS);
    // A range no managed range covers: NV_ERR_INVALID_ADDRESS.
    let mut outside = set_range_group_block(rg, 0x5000_0000, 0x1000);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_SET_RANGE_GROUP, &mut outside), ADDRESS);

    // The port's old order {requestedBase, length, rangeGroupId} no longer passes: read as
    // stock lays it out, it is group 0x4000_0000 over base 0x2_0000 with length 1.
    let mut old = vec![0u8; 0x20];
    put64(&mut old, 0, 0x4000_0000);
    put64(&mut old, 8, 0x2_0000);
    put64(&mut old, 16, rg);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_SET_RANGE_GROUP, &mut old), ADDRESS);
    assert_eq!(group_at(&file, 0x4000_0000), 0);
    assert_eq!(file.va_space().unwrap().range_group_range_count(0), 0);
}

/// A managed range, its GPU VA space token and two range groups for the range group tests.
fn range_group_file() -> (File<32, 4>, Mock, u64, u64) {
    let mut mock = Mock::default();
    let mut file = File::<32, 4>::open();
    let mut init = vec![0u8; 0x10];
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init), 0);
    let mut reg_gpu = vec![0u8; 0x28];
    reg_gpu[..16].copy_from_slice(&UUID_A);
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_gpu), 0);
    let mut reg_va = vec![0u8; 0x20];
    reg_va[..16].copy_from_slice(&UUID_A);
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU_VASPACE, &mut reg_va), 0);
    // A 256 KiB managed range [0x4000_0000, 0x4004_0000).
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4004_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma).unwrap(), 0);
    let mut create = vec![0u8; 0x10];
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut create), 0);
    let first = ioctl::get64(&create, 0);
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut create), 0);
    let second = ioctl::get64(&create, 0);
    mock.taken();
    (file, mock, first, second)
}

fn rg_run<const R: usize>(file: &mut File<R, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]) -> u32 {
    assert_eq!(file.ioctl(&ENV, mock, cmd, block, MmTarget::NotUvm).unwrap(), 0);
    ioctl::get32(block, ioctl::route_of(cmd).unwrap().status)
}

fn rg_set<const R: usize>(file: &mut File<R, 4>, mock: &mut Mock, group: u64, base: u64, length: u64) -> u32 {
    let mut block = set_range_group_block(group, base, length);
    rg_run(file, mock, ioctl::UVM_SET_RANGE_GROUP, &mut block)
}

fn rg_validate(file: &mut File<32, 4>, mock: &mut Mock, base: u64, length: u64) -> u32 {
    let mut block = vec![0u8; 0x18];
    put64(&mut block, 0, base);
    put64(&mut block, 8, length);
    rg_run(file, mock, ioctl::UVM_VALIDATE_VA_RANGE, &mut block)
}

fn rg_migrate(file: &mut File<32, 4>, mock: &mut Mock, group: u64, destination: &[u8; 16]) -> u32 {
    let mut block = vec![0u8; 0x20];
    put64(&mut block, 0, group);
    block[8..24].copy_from_slice(destination);
    rg_run(file, mock, ioctl::UVM_MIGRATE_RANGE_GROUP, &mut block)
}

fn managed_ranges<const R: usize>(file: &File<R, 4>) -> Vec<(u64, u64)> {
    let mut spans: Vec<(u64, u64)> = file
        .va_space()
        .unwrap()
        .ranges()
        .filter(|r| matches!(r.kind, RangeKind::Managed { .. }))
        .map(|r| (r.start, r.end))
        .collect();
    spans.sort();
    spans
}

/// Stock keeps range group membership in `va_space->range_group_ranges`, a tree of its own
/// (`uvm_range_group_assign_range`, `uvm_range_group.c:549-647`), and never splits a managed
/// range for it: `UVM_VALIDATE_VA_RANGE` over the whole allocation still answers NV_OK after
/// a partial `UVM_SET_RANGE_GROUP` and after the group is reset to NONE. Range group ranges
/// shrink, split and merge as stock's do, leave with their group and with the managed range,
/// and `UVM_MIGRATE_RANGE_GROUP` moves each one.
#[test]
fn range_groups_live_apart_from_the_va_ranges() {
    let (mut file, mut mock, rg, other) = range_group_file();
    let whole: [(u64, u64); 1] = [(0x4000_0000, 0x4003_ffff)];
    let at = |file: &File<32, 4>, address: u64| file.va_space().unwrap().range_group_at(address);
    let count = |file: &File<32, 4>, group: u64| file.va_space().unwrap().range_group_range_count(group);

    // The first 128 KiB into the group: the managed range stays whole.
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4000_0000, 0x2_0000), 0);
    assert_eq!(managed_ranges(&file), whole);
    assert_eq!(rg_validate(&mut file, &mut mock, 0x4000_0000, 0x4_0000), 0);
    assert_eq!(rg_validate(&mut file, &mut mock, 0x4000_0000, 0x2_0000), ADDRESS);
    assert_eq!((at(&file, 0x4000_0000), at(&file, 0x4001_f000), at(&file, 0x4002_0000)), (rg, rg, 0));
    assert_eq!(count(&file, rg), 1);

    // A touching span of the same group merges into one range group range.
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4002_0000, 0x1_0000), 0);
    assert_eq!(count(&file, rg), 1);
    assert_eq!((at(&file, 0x4002_f000), at(&file, 0x4003_0000)), (rg, 0));
    // Again inside it: nothing changes.
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4001_0000, 0x1000), 0);
    assert_eq!(count(&file, rg), 1);

    // Another group in the middle splits it in two.
    assert_eq!(rg_set(&mut file, &mut mock, other, 0x4001_0000, 0x1_0000), 0);
    assert_eq!((count(&file, rg), count(&file, other)), (2, 1));
    assert_eq!(
        [0x4000_f000, 0x4001_0000, 0x4001_f000, 0x4002_0000, 0x4002_f000].map(|a| at(&file, a)),
        [rg, other, other, rg, rg]
    );
    assert_eq!(managed_ranges(&file), whole);
    assert_eq!(rg_validate(&mut file, &mut mock, 0x4000_0000, 0x4_0000), 0);
    assert!(mock.taken().is_empty());

    // UVM_MIGRATE_RANGE_GROUP moves each range group range of the group, and only those.
    assert_eq!(rg_migrate(&mut file, &mut mock, rg, &UUID_A), 0);
    assert_eq!(
        mock.taken(),
        vec![
            "managed_prefetch_gpu 101 40000000 10000",
            "managed_prefetch_gpu 101 40020000 10000",
        ]
    );
    assert_eq!(rg_migrate(&mut file, &mut mock, other, &CPU_UUID), 0);
    assert_eq!(mock.taken(), vec!["managed_unmap_gpu 101 40010000 10000"]);

    // Destroying a group takes its range group ranges with it.
    let mut destroy = vec![0u8; 0x10];
    put64(&mut destroy, 0, other);
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_DESTROY_RANGE_GROUP, &mut destroy), 0);
    assert_eq!((count(&file, rg), count(&file, other)), (2, 0));
    assert_eq!(at(&file, 0x4001_0000), 0);

    // CUDA's call: NONE over the whole allocation. The VA range is the one mmap made.
    assert_eq!(rg_set(&mut file, &mut mock, 0, 0x4000_0000, 0x4_0000), 0);
    assert_eq!(count(&file, 0), 0);
    assert_eq!(managed_ranges(&file), whole);
    assert_eq!(rg_validate(&mut file, &mut mock, 0x4000_0000, 0x4_0000), 0);
    assert_eq!(rg_migrate(&mut file, &mut mock, rg, &UUID_A), 0);
    assert!(mock.taken().is_empty());

    // Closing the VMA takes its span out of every group; a new mmap there starts outside.
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4001_0000, 0x1_0000), 0);
    file.vma_closed(0x4000_0000);
    assert_eq!(count(&file, 0), 0);
    assert_eq!(rg_migrate(&mut file, &mut mock, rg, &UUID_A), 0);
    assert!(mock.taken().is_empty());
}

/// `uvm_api_set_range_group` for a group whose migration is prevented
/// (`uvm_range_group.c:330-336` and 352-367). Every managed range the span covers needs a
/// preferred location, else NV_ERR_INVALID_ADDRESS and nothing changes. Once the span is in
/// the group, each managed range's part of it moves to that range's preferred location
/// (`uvm_range_group_va_range_migrate`); a failed move is the answer and the span stays in
/// the group. A migratable group and NONE move nothing.
#[test]
fn set_range_group_moves_a_non_migratable_span_to_its_preferred_location() {
    let (mut file, mut mock, rg, _) = range_group_file();
    let at = |file: &File<32, 4>, address: u64| file.va_space().unwrap().range_group_at(address);
    let mut policy = vec![0u8; 0x110];
    put64(&mut policy, 0, rg);
    put64(&mut policy, 0x100, 1);
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_PREVENT_MIGRATION_RANGE_GROUPS, &mut policy), 0);

    // No preferred location anywhere: NV_ERR_INVALID_ADDRESS, nothing is placed.
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4000_0000, 0x4_0000), ADDRESS);
    // GPU A preferred on the first half only: the whole span still fails.
    let mut pref = vec![0u8; 0x28];
    put64(&mut pref, 0, 0x4000_0000);
    put64(&mut pref, 8, 0x2_0000);
    pref[16..32].copy_from_slice(&UUID_A);
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_SET_PREFERRED_LOCATION, &mut pref), 0);
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4000_0000, 0x4_0000), ADDRESS);
    assert_eq!(file.va_space().unwrap().range_group_range_count(0), 0);
    assert!(mock.taken().is_empty());

    // The first half: assigned, then mapped on GPU A, its preferred location.
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4000_0000, 0x2_0000), 0);
    assert_eq!(mock.taken(), vec!["managed_prefetch_gpu 101 40000000 20000"]);
    assert_eq!((at(&file, 0x4000_0000), at(&file, 0x4002_0000)), (rg, 0));

    // CPU preferred on the second half. A span across both halves moves each part to the
    // preferred location of its own managed range.
    put64(&mut pref, 0, 0x4002_0000);
    pref[16..32].copy_from_slice(&CPU_UUID);
    put32(&mut pref, 32, (-1i32) as u32);
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_SET_PREFERRED_LOCATION, &mut pref), 0);
    assert!(mock.taken().is_empty());
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4001_0000, 0x2_0000), 0);
    assert_eq!(
        mock.taken(),
        vec![
            "managed_prefetch_gpu 101 40010000 10000",
            "managed_unmap_gpu 101 40020000 10000",
        ]
    );
    assert_eq!(file.va_space().unwrap().range_group_range_count(rg), 1);
    assert_eq!((at(&file, 0x4002_f000), at(&file, 0x4003_0000)), (rg, 0));
    let mut moved: Vec<(u64, Option<ProcessorId>)> = file
        .va_space()
        .unwrap()
        .ranges()
        .filter_map(|r| match r.kind {
            RangeKind::Managed { policy, .. } => Some((r.start, policy.last_prefetch)),
            _ => None,
        })
        .collect();
    moved.sort_by_key(|m| m.0);
    assert_eq!(
        moved,
        [
            (0x4000_0000, Some(ProcessorId::Gpu(0))),
            (0x4002_0000, Some(ProcessorId::Cpu)),
        ]
    );

    // A failed move is the answer; the span stays in the group.
    mock.fail = Some(("managed_prefetch_gpu", status::NO_MEMORY));
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4000_0000, 0x1000), status::NO_MEMORY.0);
    mock.fail = None;
    assert_eq!(at(&file, 0x4000_0000), rg);
    mock.taken();

    // Migratable again: nothing moves, and nothing moves for NONE.
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_ALLOW_MIGRATION_RANGE_GROUPS, &mut policy), 0);
    assert_eq!(rg_set(&mut file, &mut mock, rg, 0x4003_0000, 0x1_0000), 0);
    assert_eq!(rg_set(&mut file, &mut mock, 0, 0x4000_0000, 0x4_0000), 0);
    assert!(mock.taken().is_empty());
    assert_eq!(file.va_space().unwrap().range_group_range_count(0), 0);
}

/// The range group range table holds `R` entries. A request that needs one more slot than
/// is free answers NV_ERR_NO_MEMORY and changes nothing; one whose span swallows a range
/// reuses its slot.
#[test]
fn a_full_range_group_table_answers_no_memory_and_changes_nothing() {
    let mut mock = Mock::default();
    let mut file = File::<4, 4>::open();
    let mut init = vec![0u8; 0x10];
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init), 0);
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4004_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma).unwrap(), 0);
    let mut create = vec![0u8; 0x10];
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut create), 0);
    let first = ioctl::get64(&create, 0);
    assert_eq!(rg_run(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut create), 0);
    let second = ioctl::get64(&create, 0);
    for (group, base) in [(first, 0x4000_0000), (second, 0x4000_2000), (first, 0x4000_4000), (second, 0x4000_6000)] {
        assert_eq!(rg_set(&mut file, &mut mock, group, base, 0x1000), 0);
    }
    let snapshot = |file: &File<4, 4>| {
        [0x4000_0000, 0x4000_2000, 0x4000_4000, 0x4000_6000, 0x4000_7000, 0x4000_8000]
            .map(|a| file.va_space().unwrap().range_group_at(a))
    };
    let before = snapshot(&file);
    assert_eq!(before, [first, second, first, second, 0, 0]);
    assert_eq!(rg_set(&mut file, &mut mock, first, 0x4000_8000, 0x1000), status::NO_MEMORY.0);
    assert_eq!(snapshot(&file), before);
    assert_eq!(file.va_space().unwrap().range_group_range_count(0), 4);
    // [0x4000_6000, 0x4000_8000) swallows the second group's range there and takes its slot.
    assert_eq!(rg_set(&mut file, &mut mock, first, 0x4000_6000, 0x2000), 0);
    assert_eq!(snapshot(&file), [first, second, first, first, first, 0]);
    assert_eq!(file.va_space().unwrap().range_group_range_count(0), 4);
    assert_eq!(managed_ranges(&file), [(0x4000_0000u64, 0x4003_ffffu64)]);
}

/// The module's `vm_ops->close` (`KernelFile::vma_closed`) also takes the span out of its
/// range groups: `UVM_MIGRATE_RANGE_GROUP` then finds nothing to move.
#[test]
fn kernel_vma_close_takes_the_span_out_of_its_range_groups() {
    let mut mock = Mock::default();
    let mut kf = KernelFile::<64, 40>::new();
    kf.init_from_zeroed();
    let run = |kf: &mut KernelFile<64, 40>, mock: &mut Mock, command: u32, block: &mut [u8]| {
        assert_eq!(kf.ioctl(&ENV, mock, command, block, false, None), Ok(0));
        ioctl::get32(block, ioctl::route_of(command).unwrap().status)
    };
    let mut init = [0u8; 0x10];
    assert_eq!(run(&mut kf, &mut mock, ioctl::UVM_INITIALIZE, &mut init), 0);
    let mut reg_gpu = vec![0u8; 0x28];
    reg_gpu[..16].copy_from_slice(&UUID_A);
    assert_eq!(run(&mut kf, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_gpu), 0);
    let mut reg_va = vec![0u8; 0x20];
    reg_va[..16].copy_from_slice(&UUID_A);
    assert_eq!(run(&mut kf, &mut mock, ioctl::UVM_REGISTER_GPU_VASPACE, &mut reg_va), 0);
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4004_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(kf.mmap(&ENV, &mut mock, &vma).unwrap(), 0);
    let mut create = vec![0u8; 0x10];
    assert_eq!(run(&mut kf, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut create), 0);
    let rg = ioctl::get64(&create, 0);
    let mut set = set_range_group_block(rg, 0x4001_0000, 0x1_0000);
    assert_eq!(run(&mut kf, &mut mock, ioctl::UVM_SET_RANGE_GROUP, &mut set), 0);
    let mut migrate = vec![0u8; 0x20];
    put64(&mut migrate, 0, rg);
    migrate[8..24].copy_from_slice(&UUID_A);
    mock.taken();
    assert_eq!(run(&mut kf, &mut mock, ioctl::UVM_MIGRATE_RANGE_GROUP, &mut migrate), 0);
    assert_eq!(mock.taken(), vec!["managed_prefetch_gpu 101 40010000 10000"]);
    kf.vma_closed(&mut mock, 0x4000_0000, 0x4004_0000);
    assert_eq!(run(&mut kf, &mut mock, ioctl::UVM_MIGRATE_RANGE_GROUP, &mut migrate), 0);
    assert!(mock.taken().is_empty());
}

/// The event-queue ioctls on blocks built from the stock layouts (gcc on the 580.178.04 and
/// 615.71.09 `uvm_ioctl.h`). 580 puts the Linux-only `NvS32 sessionIndex` at 0 and
/// `eventQueueIndex` at 4; 615 dropped `sessionIndex`, so `eventQueueIndex` is at 0.
///
/// | ioctl                        | 580 size / index / rmStatus | 615 size / index / rmStatus |
/// | UVM_CREATE_EVENT_QUEUE (OUT) | 0x20 / 0x04 / 0x1c          | 0x28 / 0x00 / 0x24          |
/// | UVM_REMOVE_EVENT_QUEUE       | 0x0c / 0x04 / 0x08          | 0x08 / 0x00 / 0x04          |
/// | UVM_MAP_EVENT_QUEUE          | 0x38 / 0x04 / 0x30          | 0x38 / 0x00 / 0x30          |
/// | UVM_EVENT_CTRL               | 0x14 / 0x04 / 0x10          | 0x10 / 0x00 / 0x0c          |
///
/// `timeStampType` (IN) of UVM_CREATE_EVENT_QUEUE is at 0x18 on 580 and 0x20 on 615. The old
/// handlers read the index at 0 (580's sessionIndex) and wrote it at 0x18 (580's
/// timeStampType); the 580 cases below fail that way.
#[test]
fn event_queue_ioctls_read_the_stock_580_and_615_layouts() {
    for is_615 in [false, true] {
        let index = if is_615 { 0x00 } else { 0x04 };
        let (create, time_stamp_type) = if is_615 { ((0x28, 0x24), 0x20) } else { ((0x20, 0x1c), 0x18) };
        let remove = if is_615 { (0x08, 0x04) } else { (0x0c, 0x08) };
        let map = (0x38, 0x30);
        let ctrl = if is_615 { (0x10, 0x0c) } else { (0x14, 0x10) };
        let (mut file, mut mock) = ready();
        let mut run = |command: u32, layout: (usize, usize), fill: &[(usize, u32)]| {
            let route = ioctl::route_of_for_abi(command, is_615).unwrap();
            assert_eq!((route.size, route.status), layout, "615 {is_615}: {command:#x}");
            let mut block = vec![0u8; layout.0];
            put32(&mut block, layout.1, 0xdead_beef);
            for &(offset, value) in fill {
                put32(&mut block, offset, value);
            }
            assert_eq!(
                file.ioctl_for_abi(&ENV, &mut mock, command, &mut block, MmTarget::NotUvm, is_615),
                Ok(0)
            );
            (ioctl::get32(&block, layout.1), block)
        };
        // 580's sessionIndex, where the port does not read the queue index.
        let session = |value: u32| -> Vec<(usize, u32)> {
            if is_615 {
                Vec::new()
            } else {
                vec![(0, value)]
            }
        };

        // Two queues, slots 0 and 1: the index lands at the stock offset and timeStampType
        // (IN) and sessionIndex come back unchanged.
        for expected in 0..2u32 {
            let mut fill = session(7);
            fill.push((index, 0xffff_ffff));
            fill.push((time_stamp_type, 0x5a5a_0001));
            let (result, block) = run(ioctl::UVM_CREATE_EVENT_QUEUE, create, &fill);
            assert_eq!(result, 0, "615 {is_615}");
            assert_eq!(ioctl::get32(&block, index), expected, "615 {is_615}: eventQueueIndex");
            assert_eq!(ioctl::get32(&block, time_stamp_type), 0x5a5a_0001, "615 {is_615}");
            if !is_615 {
                assert_eq!(ioctl::get32(&block, 0), 7, "580 sessionIndex");
            }
        }

        // UVM_MAP_EVENT_QUEUE and UVM_EVENT_CTRL find a live queue by eventQueueIndex alone:
        // a live index with a sessionIndex that names no queue is accepted, a dead index with
        // a sessionIndex that names a live queue is not.
        for (command, layout) in [(ioctl::UVM_MAP_EVENT_QUEUE, map), (ioctl::UVM_EVENT_CTRL, ctrl)] {
            let mut live = session(5);
            live.push((index, 1));
            assert_eq!(run(command, layout, &live).0, 0, "615 {is_615}: {command:#x} live");
            let mut dead = session(0);
            dead.push((index, 6));
            assert_eq!(run(command, layout, &dead).0, ARGUMENT, "615 {is_615}: {command:#x} dead");
        }

        // UVM_REMOVE_EVENT_QUEUE frees the queue eventQueueIndex names, once.
        let mut one = session(0);
        one.push((index, 1));
        assert_eq!(run(ioctl::UVM_REMOVE_EVENT_QUEUE, remove, &one).0, 0, "615 {is_615}");
        assert_eq!(run(ioctl::UVM_REMOVE_EVENT_QUEUE, remove, &one).0, ARGUMENT, "615 {is_615}");
        let mut zero = session(1);
        zero.push((index, 0));
        assert_eq!(run(ioctl::UVM_MAP_EVENT_QUEUE, map, &zero).0, 0, "615 {is_615}: queue 0 lives");
        assert!(mock.taken().is_empty());
    }

    // The module's path (KernelFile) hands the ABI to the same handlers.
    for is_615 in [false, true] {
        let index = if is_615 { 0x00 } else { 0x04 };
        let mut mock = Mock::default();
        let mut kf = KernelFile::<64, 40>::new();
        kf.init_from_zeroed();
        let mut init = [0u8; 0x10];
        assert_eq!(
            kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_INITIALIZE, &mut init, false, None, is_615),
            Ok(0)
        );
        let mut create = vec![0u8; if is_615 { 0x28 } else { 0x20 }];
        put32(&mut create, index, 0xffff_ffff);
        assert_eq!(
            kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_CREATE_EVENT_QUEUE, &mut create, false, None, is_615),
            Ok(0)
        );
        assert_eq!(ioctl::get32(&create, index), 0, "615 {is_615}");
        let mut map_queue = [0u8; 0x38];
        if !is_615 {
            put32(&mut map_queue, 0, 3);
        }
        put32(&mut map_queue, index, 0);
        assert_eq!(
            kf.ioctl_for_abi(&ENV, &mut mock, ioctl::UVM_MAP_EVENT_QUEUE, &mut map_queue, false, None, is_615),
            Ok(0)
        );
        assert_eq!(ioctl::get32(&map_queue, 0x30), 0, "615 {is_615}");
    }
}
