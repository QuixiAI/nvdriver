//! Zero-allocation ELF64 parser for NVIDIA 580.178.04 GSP-RM firmware containers
//! (`gsp_tu10x.bin` and `gsp_ga10x.bin`).
//!
//! Extracts `.fwimage`, `.fwversion`, and per-chip `.fwsignature_<chip>` /
//! `.fwsignature_cc_<chip>` sections matching `nv-kernel.o_binary` (580.178.04).
use super::chip_arch::{ArchFamily, ChipProfile};
use super::gsp_boot::GspFirmwareChipFamily;
use super::gsp_rpc::GspAbiVersion;

/// Expected `.fwversion` string embedded in NVIDIA 580.178.04 GSP-RM ELF containers.
pub const EXPECTED_FW_VERSION: &str = "580.178.04";
/// Expected `.fwversion` string embedded in NVIDIA 615.71.09 GSP-RM ELF containers.
pub const EXPECTED_FW_VERSION_615: &str = "615.71.09";
/// Expected `.fwversion` string embedded in NVIDIA 620.70.06 GSP-RM ELF containers.
pub const EXPECTED_FW_VERSION_620: &str = "620.70.06";

/// Returns the expected `.fwversion` string for `abi`.
pub const fn expected_fw_version(abi: GspAbiVersion) -> &'static str {
    match abi {
        GspAbiVersion::R580 => EXPECTED_FW_VERSION,
        GspAbiVersion::R615 => EXPECTED_FW_VERSION_615,
        GspAbiVersion::R620 => EXPECTED_FW_VERSION_620,
    }
}

/// Returns the Linux `request_firmware` relative path for `(family, abi)`.
pub const fn firmware_filename_for_abi(
    family: GspFirmwareChipFamily,
    abi: GspAbiVersion,
) -> Option<&'static str> {
    match (family, abi) {
        (
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100,
            GspAbiVersion::R580,
        ) => Some("nvidia/580.178.04/gsp_tu10x.bin"),
        (
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100,
            GspAbiVersion::R615,
        ) => Some("nvidia/615.71.09/gsp_tu10x.bin"),
        (
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100,
            GspAbiVersion::R620,
        ) => Some("nvidia/620.70.06/gsp_tu10x.bin"),
        (
            GspFirmwareChipFamily::Ga10x
            | GspFirmwareChipFamily::Ad10x
            | GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb10y
            | GspFirmwareChipFamily::Gb20y,
            GspAbiVersion::R580,
        ) => Some("nvidia/580.178.04/gsp_ga10x.bin"),
        (
            GspFirmwareChipFamily::Ga10x
            | GspFirmwareChipFamily::Ad10x
            | GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb10y
            | GspFirmwareChipFamily::Gb20y,
            GspAbiVersion::R615,
        ) => Some("nvidia/615.71.09/gsp_ga10x.bin"),
        (
            GspFirmwareChipFamily::Ga10x
            | GspFirmwareChipFamily::Ad10x
            | GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb10y
            | GspFirmwareChipFamily::Gb20y,
            GspAbiVersion::R620,
        ) => Some("nvidia/620.70.06/gsp_ga10x.bin"),
        (GspFirmwareChipFamily::Null, _) => None,
    }
}

/// Returns the NUL-terminated firmware path for direct C `request_firmware` FFI.
pub const fn firmware_filename_cstr_for_abi(
    family: GspFirmwareChipFamily,
    abi: GspAbiVersion,
) -> Option<&'static [u8]> {
    match (family, abi) {
        (
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100,
            GspAbiVersion::R580,
        ) => Some(b"nvidia/580.178.04/gsp_tu10x.bin\0"),
        (
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100,
            GspAbiVersion::R615,
        ) => Some(b"nvidia/615.71.09/gsp_tu10x.bin\0"),
        (
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100,
            GspAbiVersion::R620,
        ) => Some(b"nvidia/620.70.06/gsp_tu10x.bin\0"),
        (
            GspFirmwareChipFamily::Ga10x
            | GspFirmwareChipFamily::Ad10x
            | GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb10y
            | GspFirmwareChipFamily::Gb20y,
            GspAbiVersion::R580,
        ) => Some(b"nvidia/580.178.04/gsp_ga10x.bin\0"),
        (
            GspFirmwareChipFamily::Ga10x
            | GspFirmwareChipFamily::Ad10x
            | GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb10y
            | GspFirmwareChipFamily::Gb20y,
            GspAbiVersion::R615,
        ) => Some(b"nvidia/615.71.09/gsp_ga10x.bin\0"),
        (
            GspFirmwareChipFamily::Ga10x
            | GspFirmwareChipFamily::Ad10x
            | GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb10y
            | GspFirmwareChipFamily::Gb20y,
            GspAbiVersion::R620,
        ) => Some(b"nvidia/620.70.06/gsp_ga10x.bin\0"),
        (GspFirmwareChipFamily::Null, _) => None,
    }
}

/// Returns the Linux `request_firmware` relative path for `family` (580.178.04 compat).
pub const fn firmware_filename(family: GspFirmwareChipFamily) -> Option<&'static str> {
    firmware_filename_for_abi(family, GspAbiVersion::R580)
}

/// Returns the NUL-terminated firmware path for direct C `request_firmware` FFI (580.178.04 compat).
pub const fn firmware_filename_cstr(family: GspFirmwareChipFamily) -> Option<&'static [u8]> {
    firmware_filename_cstr_for_abi(family, GspAbiVersion::R580)
}

/// Returns the Linux `request_firmware` relative path for the companion `ucodes_*.bin`
/// external bindata container required by 615.71.09 (`NV_FIRMWARE_TYPE_UCODES`, `nv-firmware.h`).
/// Returns `None` for 580.178.04 (monolithic `gsp_*.bin`) and GB10Y (`osinit.c:1928`).
pub const fn ucodes_filename_for_abi(
    family: GspFirmwareChipFamily,
    abi: GspAbiVersion,
) -> Option<&'static str> {
    match (family, abi) {
        (
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100,
            GspAbiVersion::R615,
        ) => Some("nvidia/615.71.09/ucodes_tu10x.bin"),
        (
            GspFirmwareChipFamily::Ga10x
            | GspFirmwareChipFamily::Ad10x
            | GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb20y,
            GspAbiVersion::R615,
        ) => Some("nvidia/615.71.09/ucodes_ga10x.bin"),
        _ => None,
    }
}

/// Returns the NUL-terminated `ucodes_*.bin` path for direct C `request_firmware` FFI.
pub const fn ucodes_filename_cstr_for_abi(
    family: GspFirmwareChipFamily,
    abi: GspAbiVersion,
) -> Option<&'static [u8]> {
    match (family, abi) {
        (
            GspFirmwareChipFamily::Tu10x
            | GspFirmwareChipFamily::Tu11x
            | GspFirmwareChipFamily::Ga100,
            GspAbiVersion::R615,
        ) => Some(b"nvidia/615.71.09/ucodes_tu10x.bin\0"),
        (
            GspFirmwareChipFamily::Ga10x
            | GspFirmwareChipFamily::Ad10x
            | GspFirmwareChipFamily::Gh100
            | GspFirmwareChipFamily::Gb10x
            | GspFirmwareChipFamily::Gb20x
            | GspFirmwareChipFamily::Gb20y,
            GspAbiVersion::R615,
        ) => Some(b"nvidia/615.71.09/ucodes_ga10x.bin\0"),
        _ => None,
    }
}

/// `BINDATA_UCODES_BIN_MAGIC` (`"NVUCODES"` in little-endian, `bin_data_pvt.h:88`).
pub const BINDATA_UCODES_BIN_MAGIC: u64 = 0x5345_444f_4355_564e;
/// `BINDATA_UCODES_BIN_VERSION` (`bin_data_pvt.h:96`).
pub const BINDATA_UCODES_BIN_VERSION: u32 = 1;
/// `sizeof(BINDATA_UCODES_BIN_HEADER)` (`bin_data_pvt.h:84-114`, 24 bytes).
pub const BINDATA_UCODES_BIN_HEADER_BYTES: usize = 24;

/// Parsed 24-byte `BINDATA_UCODES_BIN_HEADER` of `ucodes_tu10x.bin` / `ucodes_ga10x.bin` (`615.71.09`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UcodesBinHeader {
    pub magic: u64,
    pub version: u32,
    pub num_entries: u32,
    pub fingerprint: u64,
}

impl UcodesBinHeader {
    /// Parses and validates the `NVUCODES` v1 container header.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < BINDATA_UCODES_BIN_HEADER_BYTES {
            return Err(Error::TooShort);
        }
        let magic = u64_le(bytes, 0);
        if magic != BINDATA_UCODES_BIN_MAGIC {
            return Err(Error::BadMagic);
        }
        let version = u32_le(bytes, 8);
        if version != BINDATA_UCODES_BIN_VERSION {
            return Err(Error::UnsupportedElf);
        }
        let num_entries = u32_le(bytes, 12);
        let fingerprint = u64_le(bytes, 16);
        if num_entries == 0 {
            return Err(Error::BadSectionTable);
        }
        Ok(Self {
            magic,
            version,
            num_entries,
            fingerprint,
        })
    }
}

const ELF_MAGIC: [u8; 4] = *b"\x7fELF";
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ELF64_EHDR_BYTES: usize = 64;
const ELF64_SHDR_BYTES: usize = 64;
const MAX_SECTIONS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    TooShort,
    BadMagic,
    UnsupportedElf,
    BadSectionTable,
    BadSectionBounds,
    MissingShstrtab,
}

fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if core::hint::black_box(a[i]) != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn u16_le(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

fn u32_le(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn u64_le(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ])
}

/// Bounds-checked borrowed view over an ELF64 GSP-RM firmware image.
#[derive(Clone, Copy, Debug)]
pub struct GspFirmware<'a> {
    bytes: &'a [u8],
    shoff: usize,
    shnum: usize,
    shstr_off: usize,
    shstr_size: usize,
}

impl<'a> GspFirmware<'a> {
    /// Validates the ELF64 header, section header table, `.shstrtab`, and every section's bounds.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() < ELF64_EHDR_BYTES {
            return Err(Error::TooShort);
        }
        if bytes[0..4] != ELF_MAGIC {
            return Err(Error::BadMagic);
        }
        if bytes[4] != ELFCLASS64 || bytes[5] != ELFDATA2LSB {
            return Err(Error::UnsupportedElf);
        }
        let shoff = usize::try_from(u64_le(bytes, 40)).map_err(|_| Error::BadSectionTable)?;
        let shentsize = usize::from(u16_le(bytes, 58));
        let shnum = usize::from(u16_le(bytes, 60));
        let shstrndx = usize::from(u16_le(bytes, 62));
        if shentsize != ELF64_SHDR_BYTES || shnum == 0 || shnum > MAX_SECTIONS || shstrndx >= shnum
        {
            return Err(Error::BadSectionTable);
        }
        let table_bytes = shnum
            .checked_mul(ELF64_SHDR_BYTES)
            .ok_or(Error::BadSectionTable)?;
        let table_end = shoff
            .checked_add(table_bytes)
            .ok_or(Error::BadSectionTable)?;
        if table_end > bytes.len() {
            return Err(Error::BadSectionTable);
        }
        for i in 0..shnum {
            let hdr = shoff + i * ELF64_SHDR_BYTES;
            let sh_type = u32_le(bytes, hdr + 4);
            // SHT_NULL (0) and SHT_NOBITS (8) have no file payload.
            if sh_type == 0 || sh_type == 8 {
                continue;
            }
            let off =
                usize::try_from(u64_le(bytes, hdr + 24)).map_err(|_| Error::BadSectionBounds)?;
            let sz =
                usize::try_from(u64_le(bytes, hdr + 32)).map_err(|_| Error::BadSectionBounds)?;
            let end = off.checked_add(sz).ok_or(Error::BadSectionBounds)?;
            if end > bytes.len() {
                return Err(Error::BadSectionBounds);
            }
        }
        let str_hdr = shoff + shstrndx * ELF64_SHDR_BYTES;
        let shstr_off =
            usize::try_from(u64_le(bytes, str_hdr + 24)).map_err(|_| Error::MissingShstrtab)?;
        let shstr_size =
            usize::try_from(u64_le(bytes, str_hdr + 32)).map_err(|_| Error::MissingShstrtab)?;
        if shstr_size == 0 || shstr_off.saturating_add(shstr_size) > bytes.len() {
            return Err(Error::MissingShstrtab);
        }
        Ok(Self {
            bytes,
            shoff,
            shnum,
            shstr_off,
            shstr_size,
        })
    }

    /// Number of ELF sections.
    pub const fn section_count(&self) -> usize {
        self.shnum
    }

    fn section_name(&self, sh_name: u32) -> Option<&'a [u8]> {
        let start = sh_name as usize;
        if start >= self.shstr_size {
            return None;
        }
        let tail = &self.bytes[self.shstr_off + start..self.shstr_off + self.shstr_size];
        let len = tail.iter().position(|&b| b == 0)?;
        Some(&tail[..len])
    }

    /// Looks up a section by exact ASCII name (e.g. `".fwimage"`, `".fwsignature_tu10x"`).
    pub fn section(&self, name: &str) -> Option<&'a [u8]> {
        let target = name.as_bytes();
        for i in 0..self.shnum {
            let hdr = self.shoff + i * ELF64_SHDR_BYTES;
            let sh_type = u32_le(self.bytes, hdr + 4);
            if sh_type == 0 || sh_type == 8 {
                continue;
            }
            let sh_name = u32_le(self.bytes, hdr);
            if let Some(sec_name) = self.section_name(sh_name) {
                if bytes_eq(sec_name, target) {
                    let off = u64_le(self.bytes, hdr + 24) as usize;
                    let sz = u64_le(self.bytes, hdr + 32) as usize;
                    return Some(&self.bytes[off..off + sz]);
                }
            }
        }
        None
    }

    /// Returns the `.fwimage` payload slice.
    pub fn fwimage(&self) -> Option<&'a [u8]> {
        self.section(".fwimage")
    }

    /// Returns the `.fwversion` slice (NUL-terminated ASCII version string, e.g. `580.178.04`).
    pub fn fwversion(&self) -> Option<&'a [u8]> {
        self.section(".fwversion")
    }

    /// Validates that `.fwversion` matches `expected` (ignoring trailing NUL bytes, matching `_nv013972rm`).
    pub fn validate_version(&self, expected: &str) -> bool {
        let Some(raw) = self.fwversion() else {
            return false;
        };
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        bytes_eq(&raw[..end], expected.as_bytes())
    }

    /// Returns the per-chip signature section for `profile` (and optional Confidential Compute mode).
    pub fn signature_for(
        &self,
        profile: &ChipProfile,
        confidential_compute: bool,
    ) -> Option<&'a [u8]> {
        let name = signature_section_name(profile, confidential_compute)?;
        self.section(name)
    }
}

/// Exact `.fwsignature_*` section name in `gsp_tu10x.bin` / `gsp_ga10x.bin` (580.178.04).
pub const fn signature_section_name(
    profile: &ChipProfile,
    confidential_compute: bool,
) -> Option<&'static str> {
    if !profile.gsp_supported {
        return None;
    }
    match (profile.family, profile.boot42_impl, confidential_compute) {
        (ArchFamily::Turing, 7 | 8, false) => Some(".fwsignature_tu11x"),
        (ArchFamily::Turing, _, false) => Some(".fwsignature_tu10x"),
        (ArchFamily::Ampere, 0, false) => Some(".fwsignature_ga100"),
        (ArchFamily::Ampere, _, false) => Some(".fwsignature_ga10x"),
        (ArchFamily::Ada, _, false) => Some(".fwsignature_ad10x"),
        (ArchFamily::Hopper, _, false) => Some(".fwsignature_gh100"),
        (ArchFamily::Hopper, _, true) => Some(".fwsignature_cc_gh100"),
        (ArchFamily::Blackwell1, _, false) => Some(".fwsignature_gb10x"),
        (ArchFamily::Blackwell1, _, true) => Some(".fwsignature_cc_gb10x"),
        (ArchFamily::Blackwell2 | ArchFamily::Rubin, _, false) => Some(".fwsignature_gb20x"),
        (ArchFamily::Blackwell2 | ArchFamily::Rubin, _, true) => Some(".fwsignature_cc_gb20x"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::chip_arch::profile_for;
    use crate::hardware;
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    fn build_fake_gsp_elf() -> Vec<u8> {
        let fwimage = b"GSP_IMAGE_PAYLOAD";
        let fwver = b"580.178.04\0";
        let sig = [0xa5u8; 64];
        let shstrtab = b"\0.fwimage\0.fwversion\0.fwsignature_tu10x\0.shstrtab\0";

        let mut buf = vec![0u8; ELF64_EHDR_BYTES];
        buf[0..4].copy_from_slice(&ELF_MAGIC);
        buf[4] = ELFCLASS64;
        buf[5] = ELFDATA2LSB;
        buf[6] = 1;

        let off_img = buf.len();
        buf.extend_from_slice(fwimage);
        let off_ver = buf.len();
        buf.extend_from_slice(fwver);
        let off_sig = buf.len();
        buf.extend_from_slice(&sig);
        let off_str = buf.len();
        buf.extend_from_slice(shstrtab);

        let shoff = buf.len();
        buf[40..48].copy_from_slice(&(shoff as u64).to_le_bytes());
        buf[58..60].copy_from_slice(&(ELF64_SHDR_BYTES as u16).to_le_bytes());
        buf[60..62].copy_from_slice(&5u16.to_le_bytes()); // NULL + 4 sections
        buf[62..64].copy_from_slice(&4u16.to_le_bytes()); // shstrndx = 4

        let push_shdr = |buf: &mut Vec<u8>, name_off: u32, sh_type: u32, off: usize, sz: usize| {
            let mut h = [0u8; ELF64_SHDR_BYTES];
            h[0..4].copy_from_slice(&name_off.to_le_bytes());
            h[4..8].copy_from_slice(&sh_type.to_le_bytes());
            h[24..32].copy_from_slice(&(off as u64).to_le_bytes());
            h[32..40].copy_from_slice(&(sz as u64).to_le_bytes());
            buf.extend_from_slice(&h);
        };
        push_shdr(&mut buf, 0, 0, 0, 0);
        push_shdr(&mut buf, 1, 1, off_img, fwimage.len());
        push_shdr(&mut buf, 10, 1, off_ver, fwver.len());
        push_shdr(&mut buf, 21, 1, off_sig, sig.len());
        push_shdr(&mut buf, 40, 3, off_str, shstrtab.len());
        buf
    }

    #[test]
    fn parses_gsp_elf_and_extracts_sections() {
        let raw = build_fake_gsp_elf();
        let fw = GspFirmware::parse(&raw).unwrap();
        assert_eq!(fw.section_count(), 5);
        assert_eq!(fw.fwimage().unwrap(), b"GSP_IMAGE_PAYLOAD");
        assert_eq!(fw.fwversion().unwrap(), b"580.178.04\0");
        let tu102 = profile_for(0x16, 0x2).unwrap();
        assert_eq!(fw.signature_for(&tu102, false).unwrap(), &[0xa5u8; 64]);
        assert!(fw.signature_for(&tu102, true).is_none());
    }

    #[test]
    fn rejects_truncated_or_bad_magic_elf() {
        assert_eq!(GspFirmware::parse(&[0; 16]).unwrap_err(), Error::TooShort);
        assert_eq!(GspFirmware::parse(&[0; 64]).unwrap_err(), Error::BadMagic);
    }

    #[test]
    fn every_gsp_capable_chip_has_a_signature_section_name() {
        for chip in &hardware::CHIPS {
            if chip.architecture == 0 || chip.soc != 0 {
                continue;
            }
            let prof = profile_for(chip.architecture, chip.implementation).unwrap();
            assert_eq!(
                signature_section_name(&prof, false).is_some(),
                prof.gsp_supported
            );
        }
        let gh100 = profile_for(0x18, 0x0).unwrap();
        assert_eq!(
            signature_section_name(&gh100, true),
            Some(".fwsignature_cc_gh100")
        );
    }

    #[test]
    fn ucodes_615_paths_and_header_parser() {
        assert_eq!(expected_fw_version(GspAbiVersion::R580), "580.178.04");
        assert_eq!(expected_fw_version(GspAbiVersion::R615), "615.71.09");
        assert_eq!(
            firmware_filename_for_abi(GspFirmwareChipFamily::Ga100, GspAbiVersion::R580),
            Some("nvidia/580.178.04/gsp_tu10x.bin")
        );
        assert_eq!(
            firmware_filename_for_abi(GspFirmwareChipFamily::Ga100, GspAbiVersion::R615),
            Some("nvidia/615.71.09/gsp_tu10x.bin")
        );
        assert_eq!(
            ucodes_filename_for_abi(GspFirmwareChipFamily::Ga100, GspAbiVersion::R580),
            None
        );
        assert_eq!(
            ucodes_filename_for_abi(GspFirmwareChipFamily::Ga100, GspAbiVersion::R615),
            Some("nvidia/615.71.09/ucodes_tu10x.bin")
        );
        assert_eq!(
            ucodes_filename_cstr_for_abi(GspFirmwareChipFamily::Ga100, GspAbiVersion::R615),
            Some(b"nvidia/615.71.09/ucodes_tu10x.bin\0".as_slice())
        );

        let mut hdr_bytes = [0u8; 32];
        hdr_bytes[0..8].copy_from_slice(&BINDATA_UCODES_BIN_MAGIC.to_le_bytes());
        hdr_bytes[8..12].copy_from_slice(&BINDATA_UCODES_BIN_VERSION.to_le_bytes());
        hdr_bytes[12..16].copy_from_slice(&496u32.to_le_bytes());
        hdr_bytes[16..24].copy_from_slice(&0x8d19_90ab_6b98_ae2bu64.to_le_bytes());
        let hdr = UcodesBinHeader::parse(&hdr_bytes).unwrap();
        assert_eq!(hdr.version, 1);
        assert_eq!(hdr.num_entries, 496);
        assert_eq!(hdr.fingerprint, 0x8d19_90ab_6b98_ae2b);

        assert_eq!(UcodesBinHeader::parse(&hdr_bytes[..16]), Err(Error::TooShort));
        hdr_bytes[0] = 0;
        assert_eq!(UcodesBinHeader::parse(&hdr_bytes), Err(Error::BadMagic));
    }

    #[test]
    fn real_615_firmware_blobs_parse_if_present() {
        let gsp_path = "/tmp/fw615-inspect/lib/firmware/nvidia/615.71.09/gsp_tu10x.bin";
        let uc_path = "/tmp/fw615-inspect/lib/firmware/nvidia/615.71.09/ucodes_tu10x.bin";
        let (Ok(gsp_raw), Ok(uc_raw)) = (std::fs::read(gsp_path), std::fs::read(uc_path)) else {
            return;
        };
        let fw = GspFirmware::parse(&gsp_raw).expect("parse real 615 gsp_tu10x.bin");
        assert!(fw.validate_version(EXPECTED_FW_VERSION_615));
        assert!(fw.fwimage().expect(".fwimage").len() > 20_000_000);
        let ga100 = profile_for(0x17, 0x0).unwrap();
        assert_eq!(fw.signature_for(&ga100, false).expect(".fwsignature_ga100").len(), 0x1000);
        let uch = UcodesBinHeader::parse(&uc_raw).expect("parse real 615 ucodes_tu10x.bin");
        assert_eq!(uch.version, 1);
        assert_eq!(uch.num_entries, 496);
    }
}
