//! S13 (ABI audit) host tests across the three S13 packages: every channel and channel group
//! (TSG) block that the module builds for GSP-RM itself, encoded under gsp_abi=580
//! (580.178.04) and gsp_abi=615 (615.71.09) and compared field by field with the stock headers.
//!
//! The tables are the GCC `offsetof` and `sizeof` values of `NV_CHANNEL_ALLOC_PARAMS`
//! (`alloc_channel.h`, `NV_MAX_SUBDEVICES` = 8), `NV_MEMORY_DESC_PARAMS` and
//! `NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS` (`nvos.h`) in both stock trees
//! (open-gpu-kernel-modules 580.178.04 and 615.71.09 headers), written out here apart
//! from `ChannelAllocLayout`, `ChannelNotifier::offsets` and the encoders. Each table covers its
//! structure byte for byte, padding included, so every byte of an encoded block belongs to a
//! named field, and a value written at a wrong offset fails under that field's name.
//!
//! The blocks, with the S13 package that gave each its 615.71.09 layout:
//! - client channels, `gsp_exec_channel_alloc`: the head scrub, the step 5 kernel fields and
//!   the notifier slots of an attempt, with a VRAM, a SYSMEM (forwarded or withdrawn) and an
//!   absent error notifier, and with both notifiers (A, with C's S12 `ProcessID`);
//! - GOLD_CHAN and GOLD_TSG, `gsp_ensure_golden_ctx` steps 8 and 5 (A);
//! - the CE scrubber lanes' channel and TSG, `ce_scrub::create_lane` (B);
//! - a client TSG under 615.71.09, `gsp_exec_tsg_alloc` (the step 7 merge).
//!
//! Across the packages: GOLD_CHAN and the lanes are the module's own channels and agree on
//! every field they have in common, GOLD_TSG and a lane TSG are the same block for the same VA
//! space and engine, and the server takes client TSG and channel blocks of the size the module
//! sends.

extern crate std;
use std::{format, string::String, string::ToString, vec, vec::Vec};

use crate::gpu::ce_scrub_channel::{
    copy_engine_type, encode_channel_alloc as encode_lane_channel,
    encode_tsg_alloc as encode_lane_tsg, h_userd as lane_h_userd, lane_gpfifo_va,
    tsg_alloc_bytes, ScrubChannelAlloc, AMPERE_CHANNEL_GPFIFO_A, H_VASPACE,
    KEPLER_CHANNEL_GROUP_A, SCRUB_CHANNEL_INTERNAL_FLAGS,
};
use crate::gpu::gsp_cuda_mem_580::{
    channel_internal_flags, ChannelNotifier, ChannelNotifiers, NotifierAperture, NotifierSlots,
    SentChannelNotifiers, ADDR_FBMEM, ADDR_SYSMEM, CACHE_CACHED, CACHE_UNCACHED,
    CACHE_WRITECOMBINED, ERROR_NOTIFIER_TYPE_MEMORY, ERROR_NOTIFIER_TYPE_NONE,
    INTERNALFLAGS_PRIVILEGE_ADMIN, INTERNALFLAGS_PRIVILEGE_KERNEL, INTERNALFLAGS_PRIVILEGE_USER,
    NV_RAMIN_ALLOC_SIZE, NV_RAMIN_RAMFC_SIZE, NV_RAMUSERD_SIZE,
};
use crate::rmapi::gsp_route::{
    alloc_param_size_override_for_abi, encode_channel_alloc_kernel_fields,
    encode_golden_channel_alloc, encode_tsg_alloc_for_abi, scrub_channel_alloc_params_for_abi,
    scrub_tsg_alloc_params_615, ChannelAllocKernelFields, ChannelAllocLayout, ChannelMemDesc,
    GOLDEN_CHANNEL_INTERNAL_FLAGS, NV_CHANNEL_ALLOC_PARAMS_BYTES_580,
    NV_CHANNEL_ALLOC_PARAMS_BYTES_615, NV_CHANNEL_ALLOC_PARAMS_BYTES_MAX,
    TSG_ALLOC_PARAMS_BYTES_580, TSG_ALLOC_PARAMS_BYTES_615,
};

/// gsp_abi=580 (`false`) and gsp_abi=615 (`true`).
const ABIS: [bool; 2] = [false, true];

fn abi(is_615: bool) -> u32 {
    if is_615 {
        615
    } else {
        580
    }
}

/// One field of a stock structure: name, offset in 580.178.04 and in 615.71.09 (`None` where
/// that tree does not have it), size, and whether it is an `NV_MEMORY_DESC_PARAMS`.
#[derive(Clone, Copy)]
struct Field {
    name: &'static str,
    at: [Option<usize>; 2],
    bytes: usize,
    memdesc: bool,
}

const fn both(name: &'static str, r580: usize, r615: usize, bytes: usize) -> Field {
    Field { name, at: [Some(r580), Some(r615)], bytes, memdesc: false }
}

const fn only_615(name: &'static str, r615: usize, bytes: usize) -> Field {
    Field { name, at: [None, Some(r615)], bytes, memdesc: false }
}

const fn memdesc(name: &'static str, r580: usize, r615: usize) -> Field {
    Field { name, at: [Some(r580), Some(r615)], bytes: 0x18, memdesc: true }
}

/// `NV_MEMORY_DESC_PARAMS` members (0x18 bytes in both trees).
const MEMDESC_MEMBERS: [(&str, usize, usize); 4] =
    [("base", 0x00, 8), ("size", 0x08, 8), ("addressSpace", 0x10, 4), ("cacheAttrib", 0x14, 4)];

/// `NV_CHANNEL_ALLOC_PARAMS`, in order: 0x170 bytes in 580.178.04, 0x178 in 615.71.09, which
/// inserts `hHandleVASpace` at 0x20. `hUserdMemory[8]` and `userdOffset[8]` are split into
/// element 0, the one the module and its clients set, and elements 1 to 7.
const CHANNEL: &[Field] = &[
    both("hObjectError", 0x00, 0x00, 4),
    both("hObjectBuffer", 0x04, 0x04, 4),
    both("gpFifoOffset", 0x08, 0x08, 8),
    both("gpFifoEntries", 0x10, 0x10, 4),
    both("flags", 0x14, 0x14, 4),
    both("hContextShare", 0x18, 0x18, 4),
    both("hVASpace", 0x1c, 0x1c, 4),
    only_615("hHandleVASpace", 0x20, 4),
    both("hUserdMemory[0]", 0x20, 0x24, 4),
    both("hUserdMemory[1..8]", 0x24, 0x28, 0x1c),
    only_615("padding before userdOffset", 0x44, 4),
    both("userdOffset[0]", 0x40, 0x48, 8),
    both("userdOffset[1..8]", 0x48, 0x50, 0x38),
    both("engineType", 0x80, 0x88, 4),
    both("cid", 0x84, 0x8c, 4),
    both("subDeviceId", 0x88, 0x90, 4),
    both("hObjectEccError", 0x8c, 0x94, 4),
    memdesc("instanceMem", 0x90, 0x98),
    memdesc("userdMem", 0xa8, 0xb0),
    memdesc("ramfcMem", 0xc0, 0xc8),
    memdesc("mthdbufMem", 0xd8, 0xe0),
    both("hPhysChannelGroup", 0xf0, 0xf8, 4),
    both("internalFlags", 0xf4, 0xfc, 4),
    memdesc("errorNotifierMem", 0xf8, 0x100),
    memdesc("eccErrorNotifierMem", 0x110, 0x118),
    both("ProcessID", 0x128, 0x130, 4),
    both("SubProcessID", 0x12c, 0x134, 4),
    both("encryptIv", 0x130, 0x138, 12),
    both("decryptIv", 0x13c, 0x144, 12),
    both("hmacNonce", 0x148, 0x150, 32),
    both("tpcConfigID", 0x168, 0x170, 4),
    both("tail padding", 0x16c, 0x174, 4),
];

/// `NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS`, in order: 0x14 bytes in 580.178.04, 0x1c in
/// 615.71.09, which appends `reserved` and `internalFlags`.
const TSG: &[Field] = &[
    both("hObjectError", 0x00, 0x00, 4),
    both("hObjectEccError", 0x04, 0x04, 4),
    both("hVASpace", 0x08, 0x08, 4),
    both("engineType", 0x0c, 0x0c, 4),
    both("bIsCallingContextVgpuPlugin", 0x10, 0x10, 1),
    both("padding after bIsCallingContextVgpuPlugin", 0x11, 0x11, 3),
    only_615("reserved", 0x14, 4),
    only_615("internalFlags", 0x18, 4),
];

/// Fields in which the module's own channels (GOLD_CHAN, the scrubber lanes) never differ:
/// privilege and notifier types, the notifier handles and memdescs, the handles a channel in a
/// TSG leaves 0, `cid`, `subDeviceId`, the process IDs and the confidential-compute fields.
const KERNEL_CHANNEL_COMMON_FIELDS: [&str; 17] = [
    "hObjectError",
    "hObjectBuffer",
    "hContextShare",
    "hVASpace",
    "cid",
    "subDeviceId",
    "hObjectEccError",
    "hPhysChannelGroup",
    "internalFlags",
    "errorNotifierMem",
    "eccErrorNotifierMem",
    "ProcessID",
    "SubProcessID",
    "encryptIv",
    "decryptIv",
    "hmacNonce",
    "tpcConfigID",
];

/// A structure of `table` under one ABI, as the bytes GSP-RM receives.
struct Block {
    table: &'static [Field],
    is_615: bool,
    bytes: Vec<u8>,
}

impl Block {
    /// The structure's size under the ABI: the end of its last field.
    fn size(table: &[Field], is_615: bool) -> usize {
        table
            .iter()
            .filter_map(|f| f.at[usize::from(is_615)].map(|off| off + f.bytes))
            .max()
            .unwrap_or(0)
    }

    fn new(table: &'static [Field], is_615: bool, fill: u8) -> Self {
        Self { table, is_615, bytes: vec![fill; Self::size(table, is_615)] }
    }

    /// Offset and description of field `name` under the block's ABI.
    fn field(&self, name: &str) -> (usize, Field) {
        let f = *self
            .table
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("no field {name}"));
        let off = f.at[usize::from(self.is_615)]
            .unwrap_or_else(|| panic!("{name} is not in the gsp_abi={} layout", abi(self.is_615)));
        (off, f)
    }

    fn at(&self, name: &str) -> usize {
        self.field(name).0
    }

    /// The bytes of field `name` in `block`, a block of this table and ABI.
    fn of<'a>(&self, block: &'a [u8], name: &str) -> &'a [u8] {
        let (off, f) = self.field(name);
        &block[off..off + f.bytes]
    }

    fn put(&mut self, name: &str, value: &[u8]) {
        let (off, f) = self.field(name);
        assert_eq!(value.len(), f.bytes, "{name} has {} bytes", f.bytes);
        self.bytes[off..off + f.bytes].copy_from_slice(value);
    }

    fn set_u32(&mut self, name: &str, v: u32) {
        self.put(name, &v.to_le_bytes());
    }

    fn set_u64(&mut self, name: &str, v: u64) {
        self.put(name, &v.to_le_bytes());
    }

    fn set_desc(&mut self, name: &str, (base, size, aspace, cache): ChannelMemDesc) {
        assert!(self.field(name).1.memdesc, "{name} is not an NV_MEMORY_DESC_PARAMS");
        let mut d = [0u8; 0x18];
        d[0x00..0x08].copy_from_slice(&base.to_le_bytes());
        d[0x08..0x10].copy_from_slice(&size.to_le_bytes());
        d[0x10..0x14].copy_from_slice(&aspace.to_le_bytes());
        d[0x14..0x18].copy_from_slice(&cache.to_le_bytes());
        self.put(name, &d);
    }

    /// The field, and the `NV_MEMORY_DESC_PARAMS` member, that byte `i` belongs to.
    fn name_of(&self, i: usize) -> String {
        for f in self.table {
            let Some(off) = f.at[usize::from(self.is_615)] else {
                continue;
            };
            if (off..off + f.bytes).contains(&i) {
                if f.memdesc {
                    for (member, m_off, m_bytes) in MEMDESC_MEMBERS {
                        if (off + m_off..off + m_off + m_bytes).contains(&i) {
                            return format!("{}.{member}", f.name);
                        }
                    }
                }
                return f.name.to_string();
            }
        }
        "past the structure".to_string()
    }
}

/// `got` equals `want` byte for byte; a difference names the field it falls in.
fn assert_block(got: &[u8], want: &Block, what: &str) {
    let a = abi(want.is_615);
    assert_eq!(got.len(), want.bytes.len(), "{what} under gsp_abi={a}: block size");
    for (i, (&g, &w)) in got.iter().zip(want.bytes.iter()).enumerate() {
        assert_eq!(
            g,
            w,
            "{what} under gsp_abi={a}: byte {i:#x} ({}) is {g:#04x}, want {w:#04x}",
            want.name_of(i)
        );
    }
}

/// `internalFlags` from the stock bit layout (`g_kernel_channel_nvoc.h`): privilege in 1:0
/// (USER 0, ADMIN 1, KERNEL 2), error notifier type in 3:2, ECC error notifier type in 5:4.
const fn iflags(privilege: u32, err_type: u32, ecc_type: u32) -> u32 {
    privilege | (err_type << 2) | (ecc_type << 4)
}

/// Both tables cover their stock structure byte for byte, and every offset and size the code
/// takes from `ChannelAllocLayout`, `ChannelNotifier::offsets` and the TSG size constants is
/// the table's.
#[test]
fn tables_cover_the_stock_structures_and_match_the_layouts_in_use() {
    for is_615 in ABIS {
        let a = abi(is_615);
        for (table, size, what) in [
            (CHANNEL, if is_615 { 0x178 } else { 0x170 }, "NV_CHANNEL_ALLOC_PARAMS"),
            (TSG, if is_615 { 0x1c } else { 0x14 }, "NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS"),
        ] {
            let mut end = 0usize;
            for f in table {
                if let Some(off) = f.at[usize::from(is_615)] {
                    assert_eq!(off, end, "{what} under gsp_abi={a}: {} does not follow on", f.name);
                    end = off + f.bytes;
                }
            }
            assert_eq!(end, size, "{what} under gsp_abi={a}: size");
        }

        let layout = ChannelAllocLayout::for_abi(is_615);
        assert_eq!(*ChannelAllocLayout::for_abi_ref(is_615), layout);
        let chan = Block::new(CHANNEL, is_615, 0);
        assert_eq!(
            [
                layout.size,
                layout.h_userd_memory,
                layout.userd_offset,
                layout.engine_type,
                layout.cid,
                layout.subdevice_id,
                layout.h_object_ecc_error,
                layout.instance_mem,
                layout.userd_mem,
                layout.ramfc_mem,
                layout.mthdbuf_mem,
                layout.h_phys_channel_group,
                layout.internal_flags,
                layout.error_notifier_mem,
                layout.ecc_error_notifier_mem,
                layout.process_id,
                layout.sub_process_id,
            ],
            [
                chan.bytes.len(),
                chan.at("hUserdMemory[0]"),
                chan.at("userdOffset[0]"),
                chan.at("engineType"),
                chan.at("cid"),
                chan.at("subDeviceId"),
                chan.at("hObjectEccError"),
                chan.at("instanceMem"),
                chan.at("userdMem"),
                chan.at("ramfcMem"),
                chan.at("mthdbufMem"),
                chan.at("hPhysChannelGroup"),
                chan.at("internalFlags"),
                chan.at("errorNotifierMem"),
                chan.at("eccErrorNotifierMem"),
                chan.at("ProcessID"),
                chan.at("SubProcessID"),
            ],
            "ChannelAllocLayout under gsp_abi={a}"
        );
        assert_eq!(
            layout.size,
            [NV_CHANNEL_ALLOC_PARAMS_BYTES_580, NV_CHANNEL_ALLOC_PARAMS_BYTES_615][usize::from(is_615)]
        );
        assert_eq!(
            ChannelNotifier::Error.offsets(&layout),
            (chan.at("hObjectError"), chan.at("errorNotifierMem")),
            "error notifier slot under gsp_abi={a}"
        );
        assert_eq!(
            ChannelNotifier::EccError.offsets(&layout),
            (chan.at("hObjectEccError"), chan.at("eccErrorNotifierMem")),
            "ECC error notifier slot under gsp_abi={a}"
        );

        let tsg_size = Block::size(TSG, is_615);
        assert_eq!(tsg_alloc_bytes(is_615), tsg_size, "lane TSG size under gsp_abi={a}");
        assert_eq!(
            [TSG_ALLOC_PARAMS_BYTES_580, TSG_ALLOC_PARAMS_BYTES_615][usize::from(is_615)],
            tsg_size
        );
    }
    assert_eq!(NV_CHANNEL_ALLOC_PARAMS_BYTES_MAX, Block::size(CHANNEL, true));
    assert_eq!(
        (INTERNALFLAGS_PRIVILEGE_USER, INTERNALFLAGS_PRIVILEGE_ADMIN, INTERNALFLAGS_PRIVILEGE_KERNEL),
        (0, 1, 2)
    );
}

/// The client channel block `gsp_exec_channel_alloc` sends under each ABI: the caller-owned
/// head as the caller set it (minus `hObjectBuffer`, `cid` and, under 615.71.09,
/// `hHandleVASpace` and the padding), the step 5 kernel fields, and the notifier slots of the
/// attempt, with every other kernel-owned field 0. The caller's block holds 0xa5 in every byte
/// it does not name, so a kernel-owned byte that survives the scrub, or a field written at its
/// other ABI's offset, shows up under its field name.
#[test]
fn client_channel_blocks_carry_every_field_at_the_abi_offset() {
    const H_ERR: u32 = 0x5c00_0010;
    const H_ECC: u32 = 0x5c00_0011;
    const PID: u32 = 4242;
    let vram: ChannelMemDesc = (0x8000_0000, 0x1000, ADDR_FBMEM, CACHE_WRITECOMBINED);
    let sysmem: ChannelMemDesc = (0x1_2345_6000, 0x1000, ADDR_SYSMEM, CACHE_CACHED);
    let none: ChannelMemDesc = (0, 0, 0, 0);
    // Steps 1-3: instance block and RAMFC in VRAM, the caller's VRAM USERD, a sysmem method
    // buffer.
    let inst: ChannelMemDesc = (0x1_0000_1000, NV_RAMIN_ALLOC_SIZE, ADDR_FBMEM, CACHE_UNCACHED);
    let userd: ChannelMemDesc = (0x1_0000_2200, NV_RAMUSERD_SIZE, ADDR_FBMEM, CACHE_WRITECOMBINED);
    let ramfc: ChannelMemDesc = (0x1_0000_1000, NV_RAMIN_RAMFC_SIZE, ADDR_FBMEM, CACHE_UNCACHED);
    let mthdbuf: ChannelMemDesc = (0x1_0000_4000, 0x2000, ADDR_SYSMEM, CACHE_CACHED);
    // (case, error notifier, ECC notifier, the attempt carries a CPU-owned ChID, admin caller,
    //  slots the attempt must send)
    let cases = [
        ("VRAM error notifier", Some(vram), None, false, false, (true, false)),
        ("SYSMEM error notifier with a CPU-owned ChID", Some(sysmem), None, true, true, (true, false)),
        ("SYSMEM error notifier, GSP-RM picks the ChID", Some(sysmem), None, false, false, (false, false)),
        ("no notifiers", None, None, true, false, (false, false)),
        ("SYSMEM error and VRAM ECC notifiers", Some(sysmem), Some(vram), true, true, (true, true)),
    ];
    let planned = |d: Option<ChannelMemDesc>| {
        if d.is_some() {
            ERROR_NOTIFIER_TYPE_MEMORY
        } else {
            ERROR_NOTIFIER_TYPE_NONE
        }
    };
    for is_615 in ABIS {
        let layout = ChannelAllocLayout::for_abi_ref(is_615);
        for (case, err, ecc, cpu_chid, admin, (send_err, send_ecc)) in cases {
            let what = format!("client channel ({case})");
            let mut caller = Block::new(CHANNEL, is_615, 0xa5);
            caller.set_u32("hObjectError", H_ERR);
            caller.set_u32("hObjectBuffer", 0x5c00_0012);
            caller.set_u64("gpFifoOffset", 0x0000_7f00_0010_0000);
            caller.set_u32("gpFifoEntries", 0x400);
            caller.set_u32("flags", 0x10);
            caller.set_u32("hContextShare", 0x5c00_0030);
            caller.set_u32("hVASpace", 0x5c00_0031);
            if is_615 {
                caller.set_u32("hHandleVASpace", 0x5c00_0032);
            }
            caller.set_u32("hUserdMemory[0]", 0x5c00_0020);
            caller.set_u64("userdOffset[0]", 0x200);
            caller.set_u32("engineType", 1);
            caller.set_u32("cid", 0x77);
            caller.set_u32("hObjectEccError", H_ECC);
            // UVM_OWNED and PRIVILEGE_KERNEL, which no RM API caller gets.
            caller.set_u32("internalFlags", 0x80 | 0x2);
            caller.set_u32("ProcessID", 1);

            // What gsp_exec_channel_alloc does: scrub, step 5, then the attempt's slots.
            let n = layout.size;
            let mut buf = [0x5au8; NV_CHANNEL_ALLOC_PARAMS_BYTES_MAX];
            assert!(scrub_channel_alloc_params_for_abi(&mut buf[..n], &caller.bytes, is_615));
            let privilege =
                if admin { INTERNALFLAGS_PRIVILEGE_ADMIN } else { INTERNALFLAGS_PRIVILEGE_USER };
            encode_channel_alloc_kernel_fields(
                &mut buf[..n],
                layout,
                &ChannelAllocKernelFields {
                    instance_mem: inst,
                    userd_mem: userd,
                    ramfc_mem: ramfc,
                    mthdbuf_mem: mthdbuf,
                    internal_flags: channel_internal_flags(privilege, planned(err), planned(ecc)),
                    process_id: PID,
                },
            );
            let slots = NotifierSlots::plan(
                NotifierAperture::of(err),
                NotifierAperture::of(ecc),
                cpu_chid,
                cpu_chid,
            );
            assert_eq!(
                (slots.err, slots.ecc),
                (send_err, send_ecc),
                "{what} under gsp_abi={}: slots",
                abi(is_615)
            );
            let h_err = u32::from_le_bytes(buf[0..4].try_into().unwrap());
            let h_ecc = u32::from_le_bytes(
                buf[layout.h_object_ecc_error..layout.h_object_ecc_error + 4].try_into().unwrap(),
            );
            ChannelNotifiers { h_err, err, h_ecc, ecc }.apply(&mut buf[..n], layout, slots);
            let sent = SentChannelNotifiers::read(&buf[..n], layout);

            let mut want = Block::new(CHANNEL, is_615, 0);
            for name in [
                "gpFifoOffset",
                "gpFifoEntries",
                "flags",
                "hContextShare",
                "hVASpace",
                "hUserdMemory[0]",
                "hUserdMemory[1..8]",
                "userdOffset[0]",
                "userdOffset[1..8]",
                "engineType",
                "subDeviceId",
            ] {
                let v = caller.of(&caller.bytes, name).to_vec();
                want.put(name, &v);
            }
            want.set_desc("instanceMem", inst);
            want.set_desc("userdMem", userd);
            want.set_desc("ramfcMem", ramfc);
            want.set_desc("mthdbufMem", mthdbuf);
            want.set_u32("ProcessID", PID);
            let (w_h_err, w_err, err_type) = match (send_err, err) {
                (true, Some(d)) => (H_ERR, d, ERROR_NOTIFIER_TYPE_MEMORY),
                _ => (0, none, ERROR_NOTIFIER_TYPE_NONE),
            };
            let (w_h_ecc, w_ecc, ecc_type) = match (send_ecc, ecc) {
                (true, Some(d)) => (H_ECC, d, ERROR_NOTIFIER_TYPE_MEMORY),
                _ => (0, none, ERROR_NOTIFIER_TYPE_NONE),
            };
            want.set_u32("hObjectError", w_h_err);
            want.set_desc("errorNotifierMem", w_err);
            want.set_u32("hObjectEccError", w_h_ecc);
            want.set_desc("eccErrorNotifierMem", w_ecc);
            let sent_iflags = iflags(u32::from(admin), err_type, ecc_type);
            want.set_u32("internalFlags", sent_iflags);
            assert_block(&buf[..n], &want, &what);
            assert!(
                buf[n..].iter().all(|&b| b == 0x5a),
                "{what} under gsp_abi={}: written past the block",
                abi(is_615)
            );

            // The snapshot behind diag 0x0f36/0x0f37 and the notifier pins.
            assert_eq!(
                sent,
                SentChannelNotifiers {
                    internal_flags: sent_iflags,
                    err_base: w_err.0,
                    err_size: w_err.1,
                    err_aspace: w_err.2,
                },
                "{what} under gsp_abi={}: sent snapshot",
                abi(is_615)
            );
        }
    }
}

/// The module's own channels under each ABI: GOLD_CHAN (`gsp_ensure_golden_ctx` step 8,
/// package A) and two CE scrubber lanes (`ce_scrub::create_lane`, package B), every field at
/// its stock offset. Both are kernel-privileged channels without notifiers in a TSG, so they
/// agree on every kernel-owned field: `internalFlags` 0x16 (PRIVILEGE_KERNEL, both notifier
/// types NONE) at 0xf4 or 0xfc, no notifier handle or memdesc, no `hHandleVASpace`, ProcessID 0.
#[test]
fn gold_chan_and_scrubber_lane_channels_carry_every_field_at_the_abi_offset() {
    const INST: u64 = 0x1_0000_1000;
    const USERD: u64 = 0x1_0000_2000;
    const MTHD: u64 = 0x1_0000_4000;
    let kernel_iflags = iflags(2, ERROR_NOTIFIER_TYPE_NONE, ERROR_NOTIFIER_TYPE_NONE);
    assert_eq!(kernel_iflags, 0x16);
    assert_eq!(
        channel_internal_flags(
            INTERNALFLAGS_PRIVILEGE_KERNEL,
            ERROR_NOTIFIER_TYPE_NONE,
            ERROR_NOTIFIER_TYPE_NONE
        ),
        kernel_iflags
    );
    assert_eq!(GOLDEN_CHANNEL_INTERNAL_FLAGS, kernel_iflags);
    assert_eq!(SCRUB_CHANNEL_INTERNAL_FLAGS, kernel_iflags);
    for is_615 in ABIS {
        let a = abi(is_615);
        let layout = ChannelAllocLayout::for_abi_ref(is_615);

        // GSP_GOLDEN_BUF (512 bytes) still holds the bytes of the previous golden step.
        let mut gold = [0xeeu8; 0x200];
        let gold_n =
            encode_golden_channel_alloc(&mut gold, layout, 0xbaba_0049, INST, USERD, MTHD, 0x2000);
        let mut want = Block::new(CHANNEL, is_615, 0);
        want.set_u32("gpFifoEntries", 32);
        want.set_u32("flags", 0x20); // NVOS04_FLAGS_PRIVILEGED_CHANNEL_TRUE
        want.set_u32("hUserdMemory[0]", 0xbaba_0049);
        want.set_u32("engineType", 1); // NV2080_ENGINE_TYPE_GR0
        want.set_desc("instanceMem", (INST, 0x1000, ADDR_SYSMEM, CACHE_CACHED));
        want.set_desc("userdMem", (USERD, 0x200, ADDR_SYSMEM, CACHE_CACHED));
        want.set_desc("ramfcMem", (INST, 0x200, ADDR_SYSMEM, CACHE_CACHED));
        want.set_desc("mthdbufMem", (MTHD, 0x2000, ADDR_SYSMEM, CACHE_CACHED));
        want.set_u32("internalFlags", kernel_iflags);
        assert_block(&gold[..gold_n], &want, "GOLD_CHAN");
        assert!(
            gold[gold_n..].iter().all(|&b| b == 0xee),
            "GOLD_CHAN under gsp_abi={a}: past the block"
        );

        // Lanes 0 and 7 on COPY2 and COPY9 (NV2080_ENGINE_TYPE_COPY0 = 9).
        for (lane, ce) in [(0usize, 2u32), (7, 9)] {
            let what = format!("scrubber lane {lane} channel");
            let p = ScrubChannelAlloc {
                h_userd: lane_h_userd(lane),
                engine_type: copy_engine_type(ce),
                gpfifo_va: lane_gpfifo_va(lane),
                inst_phys: 0x2_0000_0000 + 0x1000 * lane as u64,
                userd_phys: 0x2_0001_0000 + 0x1000 * lane as u64,
                mthd_phys: 0x2_0002_0000 + 0x4000 * lane as u64,
                mthd_bytes: 0x2000,
            };
            assert_eq!(p.engine_type, 9 + ce);
            let mut out = [0xeeu8; 0x200];
            let n = encode_lane_channel(&mut out, &p, is_615)
                .unwrap_or_else(|| panic!("{what} under gsp_abi={a}: refused"));
            let mut want = Block::new(CHANNEL, is_615, 0);
            want.set_u64("gpFifoOffset", p.gpfifo_va);
            want.set_u32("gpFifoEntries", 128);
            want.set_u32("flags", 0x20);
            want.set_u32("hUserdMemory[0]", p.h_userd);
            want.set_u32("engineType", p.engine_type);
            want.set_desc("instanceMem", (p.inst_phys, 0x1000, ADDR_SYSMEM, CACHE_CACHED));
            want.set_desc("userdMem", (p.userd_phys, 0x200, ADDR_SYSMEM, CACHE_CACHED));
            want.set_desc("ramfcMem", (p.inst_phys, 0x200, ADDR_SYSMEM, CACHE_CACHED));
            want.set_desc("mthdbufMem", (p.mthd_phys, p.mthd_bytes, ADDR_SYSMEM, CACHE_CACHED));
            want.set_u32("internalFlags", kernel_iflags);
            assert_block(&out[..n], &want, &what);
            assert!(out[n..].iter().all(|&b| b == 0xee), "{what} under gsp_abi={a}: past the block");

            // GOLD_CHAN and the lane agree on every field they have in common.
            assert_eq!(n, gold_n, "{what} and GOLD_CHAN under gsp_abi={a}: block size");
            for name in KERNEL_CHANNEL_COMMON_FIELDS {
                assert_eq!(
                    want.of(&out[..n], name),
                    want.of(&gold[..gold_n], name),
                    "{what} and GOLD_CHAN under gsp_abi={a}: {name}"
                );
            }
            if is_615 {
                assert_eq!(want.of(&out[..n], "hHandleVASpace"), &[0u8; 4]);
                assert_eq!(want.of(&gold[..gold_n], "hHandleVASpace"), &[0u8; 4]);
            }
        }
    }
}

/// Every TSG block under each ABI: GOLD_TSG (`gsp_ensure_golden_ctx` step 5, package A), a
/// scrubber lane's TSG (package B) and a client TSG under 615.71.09 (`gsp_exec_tsg_alloc`):
/// 0x14 bytes on 580.178.04, 0x1c on 615.71.09, `hVASpace` and `engineType` at their stock
/// offsets and the kernel-owned tail (`bIsCallingContextVgpuPlugin`, on 615 `reserved` and
/// `internalFlags`: TSG_ID_VALID clear, GSP-RM picks the TSG ID) 0. GOLD_TSG's and the lanes'
/// encoders build the same block from the same VA space and engine.
#[test]
fn gold_tsg_scrubber_lane_and_client_tsg_blocks_carry_every_field_at_the_abi_offset() {
    for is_615 in ABIS {
        let a = abi(is_615);

        let mut gold = [0xeeu8; 0x40];
        let n = encode_tsg_alloc_for_abi(&mut gold, is_615, 0xbaba_0042, 1);
        let mut want = Block::new(TSG, is_615, 0);
        want.set_u32("hVASpace", 0xbaba_0042);
        want.set_u32("engineType", 1); // NV2080_ENGINE_TYPE_GR0
        assert_block(&gold[..n], &want, "GOLD_TSG");
        assert!(gold[n..].iter().all(|&b| b == 0xee), "GOLD_TSG under gsp_abi={a}: past the block");

        for ce in [2u32, 9] {
            let what = format!("scrubber lane TSG on COPY{ce}");
            let mut out = [0xeeu8; 0x40];
            let n = encode_lane_tsg(&mut out, H_VASPACE, copy_engine_type(ce), is_615)
                .unwrap_or_else(|| panic!("{what} under gsp_abi={a}: refused"));
            let mut want = Block::new(TSG, is_615, 0);
            want.set_u32("hVASpace", H_VASPACE);
            want.set_u32("engineType", 9 + ce);
            assert_block(&out[..n], &want, &what);
            assert!(out[n..].iter().all(|&b| b == 0xee), "{what} under gsp_abi={a}: past the block");

            // GOLD_TSG's encoder builds the same block for the lane's VA space and engine.
            let mut gold_form = [0xeeu8; 0x40];
            let m = encode_tsg_alloc_for_abi(&mut gold_form, is_615, H_VASPACE, copy_engine_type(ce));
            assert_eq!(&gold_form[..m], &out[..n], "{what} vs GOLD_TSG's encoder under gsp_abi={a}");
        }

        if is_615 {
            // A client TSG under 615.71.09: the caller-owned head is forwarded, the kernel-owned
            // tail is cleared, whatever the caller put there.
            let mut caller = Block::new(TSG, true, 0xa5);
            caller.set_u32("hObjectError", 0x5c00_0010);
            caller.set_u32("hObjectEccError", 0x5c00_0011);
            caller.set_u32("hVASpace", 0x5c00_0031);
            caller.set_u32("engineType", 1);
            let mut dst = [0xeeu8; TSG_ALLOC_PARAMS_BYTES_615];
            assert!(scrub_tsg_alloc_params_615(&mut dst, &caller.bytes));
            let mut want = Block::new(TSG, true, 0);
            for name in ["hObjectError", "hObjectEccError", "hVASpace", "engineType"] {
                let v = caller.of(&caller.bytes, name).to_vec();
                want.put(name, &v);
            }
            assert_block(&dst, &want, "client TSG");
            assert!(!scrub_tsg_alloc_params_615(&mut dst, &caller.bytes[..0x1b]));
        }
    }
}

/// The server takes a client's TSG and channel blocks at the size the module sends GSP-RM under
/// the same ABI (`resources.rs` sizes, `alloc_param_size_override_for_abi` under 615.71.09), for
/// the TSG class and the channel classes the module allocates itself: `AMPERE_CHANNEL_GPFIFO_A`
/// (GA100 GOLD_CHAN and the scrubber lanes) and `0xca6f` (GB202 GOLD_CHAN).
#[test]
fn client_tsg_and_channel_blocks_have_the_size_the_module_sends() {
    for is_615 in ABIS {
        let server = |class: u32| {
            alloc_param_size_override_for_abi(class, true, is_615).unwrap_or_else(|| {
                crate::resources::parameter_size(class, true).expect("known class") as usize
            })
        };
        assert_eq!(server(KEPLER_CHANNEL_GROUP_A), Block::size(TSG, is_615), "gsp_abi={}", abi(is_615));
        for class in [AMPERE_CHANNEL_GPFIFO_A, 0xca6f] {
            assert_eq!(
                server(class),
                Block::size(CHANNEL, is_615),
                "class {class:#x} under gsp_abi={}",
                abi(is_615)
            );
        }
    }
}
