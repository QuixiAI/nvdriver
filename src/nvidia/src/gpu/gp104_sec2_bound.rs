//! GP104 signed HS image preparation and the already-bound SEC2 leaf.
//!
//! Ported from prepare_gp104_hs and gp104_run_bound_hs used by the archived
//! probe_gp104_sec2_hs. This does not compose WPR, bind RAMIN or map the
//! scratch. Its caller owns those prerequisites and all partial writes.

use super::{
    acr_load::{self, put, Error},
    falcon_imem::{self, bootloader_transfer},
    firmware_pack::Pack,
    firmware_signature,
    firmware_unpack::Workspace,
    gp104_acr_gate::Layout,
    nvdec_hs_run as flcn,
    registers::RegisterIo,
};
use nv_rs_abi::NvStatus;

const HS_BUNDLE: u32 = 0x0114_3150;
const WPR_GRANULE: u64 = 0x2_0000;
const DMEM_BOUNDARY: u32 = 0x268;
const HWCFG: u32 = 0x108;
const INSTANCE: u32 = 0x54;
const MAILBOX1: u32 = 0x44;
const MAILBOX_PENDING: u32 = 0xfe;
const MAX_IMEM_WORDS: u32 = 0x4000;
const MAX_HALT_POLLS: u32 = 100_000;

#[must_use]
pub struct PreparedHs<'a> {
    layout: Layout,
    image: &'a [u8],
    descriptor: [u8; 0x54],
    bootloader: &'a [u8],
    metadata: [u8; 16],
}

impl PreparedHs<'_> {
    pub fn image(&self) -> &[u8] {
        self.image
    }
}

/// Decode the production or debug-signed GP104 bundle selected by the
/// caller's validated fuse read. The region masks belong to the GP104 WPR
/// composer. The caller stages this image alongside the WPR and tables.
pub fn prepare<'a>(
    pack: &Pack<'_>,
    debug: bool,
    layout: Layout,
    masks: [u32; 2],
    workspace: &mut Workspace,
    image_scratch: &'a mut [u8],
    loader_scratch: &'a mut [u8],
) -> Result<PreparedHs<'a>, Error> {
    let primary = layout.wpr;
    let shadow = layout.shadow;
    let bytes = primary
        .end
        .checked_sub(primary.start)
        .ok_or(Error::Layout)?;
    if primary.start == 0
        || shadow.start == 0
        || bytes == 0
        || shadow.end.checked_sub(shadow.start) != Some(bytes)
        || (primary.start | shadow.start | bytes) % WPR_GRANULE != 0
        || primary.start < shadow.end && shadow.start < primary.end
        || (primary.end.max(shadow.end) >> 8) > u64::from(u32::MAX)
    {
        return Err(Error::Layout);
    }
    let record = flcn::image_tags(pack, HS_BUNDLE, debug)
        .and_then(|tags| flcn::tagged(pack, HS_BUNDLE, tags.0))
        .ok_or(Error::Layout)?;
    let image_bytes = (record.header.decoded_size as usize)
        .checked_next_multiple_of(256)
        .ok_or(Error::Layout)?;
    if layout
        .hs_image
        .end
        .checked_sub(layout.hs_image.start)
        .ok_or(Error::Layout)?
        < image_bytes as u64
    {
        return Err(Error::Layout);
    }
    let prepared = flcn::prepare_tagged(
        pack,
        HS_BUNDLE,
        HS_BUNDLE,
        debug,
        acr_load::HS_TAGS,
        workspace,
        image_scratch,
    )?
    .map_err(Error::Provider)?;
    firmware_signature::apply(
        prepared.image,
        &prepared.production_signature[..prepared.signature_bytes as usize],
        &prepared.debug_signature[..prepared.signature_bytes as usize],
        firmware_signature::Policy {
            debug_fuse: debug,
            signature_version: 0,
            maximum_version: prepared.versions[0],
            signature_count: prepared.signature_count,
            signature_bytes: prepared.signature_bytes,
            patch_location: prepared.patch_location,
            patch_index: prepared.patch_index,
        },
    )
    .map_err(Error::Signature)?;

    let fields = prepared.layout.0;
    let image = prepared.image.get_mut(..image_bytes).ok_or(Error::Layout)?;
    let descriptor_at = 0x200usize
        .checked_add(fields[2] as usize)
        .ok_or(Error::Layout)?;
    let region = image
        .get_mut(descriptor_at..)
        .and_then(|rest| rest.get_mut(..0x78))
        .ok_or(Error::Layout)?;
    for (offset, value) in [
        (0x10, 1),
        (0x14, 0),
        (0x1c, acr_load::REGION_COUNT),
        (0x20, (primary.start >> 8) as u32),
        (0x24, (primary.end >> 8) as u32),
        (0x28, 1),
        (0x2c, masks[0]),
        (0x30, masks[1]),
        (0x34, 2), // GP104 composer path in probe_gp104_acr_vram
        (0x38, (shadow.start >> 8) as u32),
        (0x58, 0),
        (0x60, 0),
        (0x64, 0),
    ] {
        put(region, offset, value);
    }
    let va = acr_load::FALCON_VA_START as u32;
    let data_va = va.checked_add(fields[2]).ok_or(Error::Layout)?;
    let mut descriptor = [0; 0x54];
    for (offset, value) in [
        (0x20, 1),
        (0x24, va),
        (0x2c, fields[0]),
        (0x30, fields[1]),
        (0x34, fields[5]),
        (0x38, fields[6]),
        (0x40, data_va),
        (0x48, fields[3]),
    ] {
        put(&mut descriptor, offset, value);
    }

    let record = flcn::tagged(pack, acr_load::BUNDLE_BOOT_LOADER, 0x23).ok_or(Error::Layout)?;
    let metadata = flcn::tagged(pack, acr_load::BUNDLE_BOOT_LOADER, 0x12).ok_or(Error::Layout)?;
    let (bootloader, rest) = loader_scratch
        .split_at_mut_checked(record.header.decoded_size as usize)
        .ok_or(Error::Buffer)?;
    let small = rest
        .get_mut(..flcn::SMALL_RECORD_BYTES)
        .ok_or(Error::Buffer)?;
    let metadata = flcn::small::<16>(&metadata, workspace, small)?;
    flcn::decode(&record, bootloader, bootloader.len(), workspace)?;

    Ok(PreparedHs {
        layout,
        image,
        descriptor,
        bootloader,
        metadata,
    })
}

struct Sec2Registers<'a, R>(&'a mut R);

impl<R: RegisterIo> RegisterIo for Sec2Registers<'_, R> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.0.read32(acr_load::SEC2_BASE + offset)
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.0.write32(acr_load::SEC2_BASE + offset, value)
    }
}

fn sane(value: u32) -> bool {
    value != u32::MAX && value >> 20 != 0xbad
}

/// Run the archived bounded SEC2 leaf. The caller already owns and stages
/// all backing, has flushed the tables, and holds the bound INSTANCE under
/// the same operation lock. There is no unbind, reset or release here.
/// The acceptance gate independently verifies the ensuing WPR state.
pub fn run_bound(
    io: &mut impl RegisterIo,
    preparation: &PreparedHs<'_>,
    mut wait_step: impl FnMut() -> bool,
) -> Result<NvStatus, Error> {
    let mut io = Sec2Registers(io);
    let bind = io.read32(INSTANCE)?;
    let control = io.read32(flcn::CPUCTL)?;
    let instance = preparation.layout.sec2_instance;
    if instance == 0
        || instance >= 1 << 40
        || instance & 0xfff != 0
        || bind != preparation.layout.instance_word()
        || !sane(control)
        || control & flcn::CPUCTL_HALTED == 0
    {
        return Err(Error::Layout);
    }
    let hardware = io.read32(HWCFG)?;
    let boundary_raw = io.read32(DMEM_BOUNDARY)?;
    if !sane(hardware) || !sane(boundary_raw) {
        return Err(Error::Layout);
    }
    let (transfer, entry) =
        bootloader_transfer(&preparation.metadata, preparation.bootloader, hardware)
            .map_err(flcn::Error::Imem)?;
    if transfer.bytes >> 2 > MAX_IMEM_WORDS {
        return Err(Error::Buffer);
    }
    let boundary = boundary_raw.checked_mul(256).ok_or(Error::Layout)?;
    if boundary != 0 && boundary < preparation.descriptor.len() as u32 {
        return Ok(flcn::DMEM_ARGUMENT);
    }
    let checked = boundary == 0;
    io.write32(flcn::DMEMC, if checked { 0x1100_0000 } else { 0x0100_0000 })?;
    for bytes in preparation.descriptor.as_chunks::<4>().0 {
        io.write32(flcn::DMEMD, u32::from_le_bytes(*bytes))?;
        if checked && io.read32(flcn::DMEMC)? & 0xe000_0000 != 0 {
            return Ok(acr_load::DMEM_FAULT);
        }
    }

    falcon_imem::load(&mut io, preparation.bootloader, transfer, MAX_IMEM_WORDS)
        .map_err(flcn::Error::Imem)?;
    io.write32(flcn::MAILBOX0, MAILBOX_PENDING)?;
    io.write32(flcn::BOOTVEC, entry)?;
    let control = io.read32(flcn::CPUCTL)?;
    if !sane(control) {
        return Err(Error::Layout);
    }
    let start = if control & flcn::CPUCTL_ALIAS_EN != 0 {
        flcn::CPUCTL_ALIAS
    } else {
        flcn::CPUCTL
    };
    io.write32(start, flcn::CPUCTL_STARTCPU)?;
    for _ in 0..MAX_HALT_POLLS {
        let control = io.read32(flcn::CPUCTL)?;
        let mailbox = io.read32(flcn::MAILBOX0)?;
        if !sane(control) || !sane(mailbox) {
            return Err(Error::Layout);
        }
        if control & flcn::CPUCTL_HALTED != 0 && mailbox != MAILBOX_PENDING {
            let other = io.read32(MAILBOX1)?;
            return Ok(if mailbox == 0 && other == 0 {
                NvStatus::OK
            } else {
                acr_load::GENERIC
            });
        }
        if !wait_step() {
            break;
        }
    }
    Ok(flcn::TIMEOUT)
}

#[cfg(test)]
#[path = "gp104_sec2_bound_tests.rs"]
pub(super) mod tests;
