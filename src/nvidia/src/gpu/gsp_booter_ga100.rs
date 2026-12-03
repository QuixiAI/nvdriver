/*
 * SPDX-FileCopyrightText: Copyright (c) 2016-2022 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
 * SPDX-License-Identifier: MIT
 *
 * Permission is hereby granted, free of charge, to any person obtaining a
 * copy of this software and associated documentation files (the "Software"),
 * to deal in the Software without restriction, including without limitation
 * the rights to use, copy, modify, merge, publish, distribute, sublicense,
 * and/or sell copies of the Software, and to permit persons to whom the
 * Software is furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in
 * all copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL
 * THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
 * FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
 * DEALINGS IN THE SOFTWARE.
 */

//! GA100 (A100-class Ampere, including CMP 170HX) Booter Load / Booter Unload HS ucode and
//! the GSP-RM boot binary, taken from the 580.178.04 open-gpu-kernel-modules bindata
//! (`g_bindata_kgspGetBinArchive{BooterLoadUcode,BooterUnloadUcode,GspRmBoot}_GA100.c`, MIT)
//! by `tools/gen_gsp_booter_ga100.py`.
//!
//! The images are static data and are never copied. Stock RM copies the image to the heap and
//! patches the HS signature into it (`s_patchBooterUcodeSignature`, `kernel_gsp_booter.c`);
//! here the signature is overlaid while the image is streamed into Falcon IMEM/DMEM
//! ([`BooterUcode::patched_word`]), which produces the same words in the same order.
use nv_rs_abi::NvStatus;

mod data;
pub use data::*;

/// `NV_ERR_INVALID_DATA`.
const INVALID_DATA: NvStatus = NvStatus(0x25);
/// `NV_ERR_OUT_OF_RANGE`.
const OUT_OF_RANGE: NvStatus = NvStatus(0x5b);

/// Falcon block size (`FLCN_BLK_ALIGNMENT`): IMEM is tagged per 256-byte block.
pub const FLCN_BLK_ALIGNMENT: u32 = 256;

/// The 36-byte booter ucode header (`BINDATA_LABEL_HEADER_*`), the anonymous `header` struct
/// in `s_allocateUcodeFromBinArchive`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BooterHeader {
    pub os_code_offset: u32,
    pub os_code_size: u32,
    pub os_data_offset: u32,
    pub os_data_size: u32,
    pub num_apps: u32,
    pub app_code_offset: u32,
    pub app_code_size: u32,
    pub app_data_offset: u32,
    pub app_data_size: u32,
}

/// One Booter HS ucode archive (image + signatures + patch metadata).
#[derive(Debug)]
pub struct BooterUcode {
    /// Whole decompressed ucode image.
    pub image: &'static [u8],
    /// `num_sigs` concatenated signatures.
    pub signatures: &'static [u8],
    pub header: BooterHeader,
    pub num_sigs: u32,
    /// Offset in `image` where the selected signature is patched (`BINDATA_LABEL_PATCH_LOC`).
    pub patch_loc: u32,
    /// `BINDATA_LABEL_PATCH_SIG`; stock requires 0.
    pub patch_sig: u32,
    /// `BINDATA_LABEL_PATCH_META`: `{ fuseVer, engineId, ucodeId }`.
    pub patch_fuse_ver: u32,
    pub patch_engine_id: u32,
    pub patch_ucode_id: u32,
}

/// Load parameters of a `KGSP_FLCN_UCODE_BOOT_DIRECT` ucode
/// (`KernelGspFlcnUcodeBootDirect`, filled as in `s_allocateUcodeFromBinArchive`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootDirect {
    pub imem_ns_pa: u32,
    pub imem_ns_size: u32,
    pub imem_sec_pa: u32,
    pub imem_sec_size: u32,
    pub data_offset: u32,
    pub dmem_pa: u32,
    pub dmem_size: u32,
}

impl BooterUcode {
    /// Size of one signature, with the checks `s_allocateUcodeFromBinArchive` performs.
    pub const fn sig_size(&self) -> Option<u32> {
        let total = self.signatures.len() as u32;
        if self.num_sigs == 0 || total == 0 || total % self.num_sigs != 0 {
            return None;
        }
        Some(total / self.num_sigs)
    }

    /// The `KernelGspFlcnUcodeBootDirect` view of this archive.
    pub const fn boot_direct(&self) -> BootDirect {
        BootDirect {
            imem_ns_pa: self.header.os_code_offset,
            imem_ns_size: self.header.os_code_size,
            imem_sec_pa: self.header.app_code_offset,
            imem_sec_size: self.header.app_code_size,
            data_offset: self.header.os_data_offset,
            dmem_pa: 0,
            dmem_size: self.header.os_data_size,
        }
    }

    /// Checks everything stock asserts while building the ucode, plus that every span the
    /// PIO loader will read lies inside the image with the alignment it requires.
    pub fn validate(&self) -> Result<(), NvStatus> {
        let size = u32::try_from(self.image.len()).map_err(|_| INVALID_DATA)?;
        if self.header.num_apps != 1 || self.patch_sig != 0 {
            return Err(INVALID_DATA);
        }
        let sig_size = self.sig_size().ok_or(INVALID_DATA)?;
        // `imageSize > sigDestOffset` and `imageSize - sigDestOffset > sigSize`.
        if size <= self.patch_loc || size - self.patch_loc <= sig_size {
            return Err(INVALID_DATA);
        }
        let d = self.boot_direct();
        let spans = [
            (d.imem_ns_pa, d.imem_ns_size),
            (d.imem_sec_pa, d.imem_sec_size),
            (d.data_offset, d.dmem_size),
        ];
        for (off, len) in spans {
            let end = off.checked_add(len).ok_or(INVALID_DATA)?;
            if end > size || len & 3 != 0 {
                return Err(INVALID_DATA);
            }
        }
        Ok(())
    }

    /// Signature index for the SEC2 ucode fuse version, as `s_patchBooterUcodeSignature`.
    pub const fn signature_index(&self, fuse_ver: u32) -> Result<u32, NvStatus> {
        if self.num_sigs > 1 {
            if fuse_ver > self.num_sigs - 1 {
                return Err(OUT_OF_RANGE);
            }
            return Ok(self.num_sigs - 1 - fuse_ver);
        }
        Ok(0)
    }

    /// Byte of the signature-patched image at `off`. `off` must be inside the image.
    #[inline]
    fn patched_byte(&self, sig_index: u32, sig_size: u32, off: u32) -> u8 {
        if off >= self.patch_loc && off - self.patch_loc < sig_size {
            self.signatures[(sig_index * sig_size + (off - self.patch_loc)) as usize]
        } else {
            self.image[off as usize]
        }
    }

    /// Little-endian word of the signature-patched image at `off`, or `None` when the word
    /// is not fully inside the image or `sig_index` is not a valid signature.
    #[inline]
    pub fn patched_word(&self, sig_index: u32, off: u32) -> Option<u32> {
        let sig_size = self.sig_size()?;
        let end = off.checked_add(4)?;
        if end as usize > self.image.len() || sig_index >= self.num_sigs {
            return None;
        }
        Some(u32::from_le_bytes([
            self.patched_byte(sig_index, sig_size, off),
            self.patched_byte(sig_index, sig_size, off + 1),
            self.patched_byte(sig_index, sig_size, off + 2),
            self.patched_byte(sig_index, sig_size, off + 3),
        ]))
    }
}

/// `RM_RISCV_UCODE_DESC` (`rmRiscvUcode.h`) as stored for `GspRmBoot_GA100`: the 76-byte blob
/// predates the two trailing fields, which the Turing-class boot path never reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiscvUcodeDesc {
    pub version: u32,
    pub bootloader_offset: u32,
    pub bootloader_size: u32,
    pub bootloader_param_offset: u32,
    pub bootloader_param_size: u32,
    pub riscv_elf_offset: u32,
    pub riscv_elf_size: u32,
    pub app_version: u32,
    pub manifest_offset: u32,
    pub manifest_size: u32,
    pub monitor_data_offset: u32,
    pub monitor_data_size: u32,
    pub monitor_code_offset: u32,
    pub monitor_code_size: u32,
    pub is_monitor_enabled: u32,
    pub swbrom_code_offset: u32,
    pub swbrom_code_size: u32,
    pub swbrom_data_offset: u32,
    pub swbrom_data_size: u32,
}

/// The GSP-RM boot binary Booter Load places at `bootBinOffset` in WPR2.
#[derive(Debug)]
pub struct GspRmBootUcode {
    pub image: &'static [u8],
    pub desc: RiscvUcodeDesc,
}

/// Generic Falcon bootloader ucode (`RM_FLCN_BL_DESC` + image from `ksec2GetBinArchiveBlUcode_TU102`).
#[derive(Debug)]
pub struct GenericBlUcode {
    pub image: &'static [u8],
    pub start_tag: u32,
    pub dmem_desc_load_off: u32,
    pub code_offset: u32,
    pub code_size: u32,
    pub data_offset: u32,
    pub data_size: u32,
}

/// Generic Falcon bootloader archive for Turing..Ampere (`ksec2GetGenericBlUcode_TU102`).
pub fn generic_bl_tu102() -> &'static GenericBlUcode {
    &GENERIC_BL_TU102
}

/// Booter Load archive for the chip's debug state (`kgspIsDebugModeEnabled_GA100`).
pub fn booter_load(debug_mode: bool) -> &'static BooterUcode {
    if debug_mode {
        &BOOTER_LOAD_DBG
    } else {
        &BOOTER_LOAD_PROD
    }
}

/// Booter Unload archive for the chip's debug state.
pub fn booter_unload(debug_mode: bool) -> &'static BooterUcode {
    if debug_mode {
        &BOOTER_UNLOAD_DBG
    } else {
        &BOOTER_UNLOAD_PROD
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    fn fnv1a(data: &[u8]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for b in data {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    fn all() -> [(&'static BooterUcode, u64, u64); 4] {
        [
            (&BOOTER_LOAD_PROD, BOOTER_LOAD_PROD_FNV1A, BOOTER_LOAD_PROD_SIG_FNV1A),
            (&BOOTER_LOAD_DBG, BOOTER_LOAD_DBG_FNV1A, BOOTER_LOAD_DBG_SIG_FNV1A),
            (&BOOTER_UNLOAD_PROD, BOOTER_UNLOAD_PROD_FNV1A, BOOTER_UNLOAD_PROD_SIG_FNV1A),
            (&BOOTER_UNLOAD_DBG, BOOTER_UNLOAD_DBG_FNV1A, BOOTER_UNLOAD_DBG_SIG_FNV1A),
        ]
    }

    // Sizes are the "DATA SIZE (bytes)" values printed in the 580.178.04 bindata sources.
    #[test]
    fn embedded_images_match_580_bindata() {
        assert_eq!(BOOTER_LOAD_PROD.image.len(), 60160);
        assert_eq!(BOOTER_LOAD_DBG.image.len(), 60160);
        assert_eq!(BOOTER_UNLOAD_PROD.image.len(), 39936);
        assert_eq!(BOOTER_UNLOAD_DBG.image.len(), 39936);
        assert_eq!(GSP_RM_BOOT.image.len(), 4096);
        assert_eq!(GSP_RM_BOOT_DESC_BYTES.len(), 76);
        assert_eq!(fnv1a(GSP_RM_BOOT.image), GSP_RM_BOOT_FNV1A);
        assert_eq!(GENERIC_BL_TU102.image.len(), 768);
        assert_eq!(GENERIC_BL_TU102.start_tag, 0xfd);
        assert_eq!(GENERIC_BL_TU102.code_size, 0x200);
        assert_eq!(fnv1a(GENERIC_BL_TU102.image), GENERIC_BL_TU102_FNV1A);
        for (u, image_hash, sig_hash) in all() {
            assert_eq!(fnv1a(u.image), image_hash);
            assert_eq!(fnv1a(u.signatures), sig_hash);
            assert_eq!(u.signatures.len(), 384);
            assert_eq!(u.num_sigs, 1);
            assert_eq!(u.sig_size(), Some(384));
            // PATCH_META = { fuseVer 0, engineId 1 (SEC2), ucodeId 3 }.
            assert_eq!((u.patch_fuse_ver, u.patch_engine_id, u.patch_ucode_id), (0, 1, 3));
            assert_eq!(u.validate(), Ok(()));
        }
    }

    #[test]
    fn boot_direct_parameters_follow_the_header() {
        let d = BOOTER_LOAD_PROD.boot_direct();
        assert_eq!(
            d,
            BootDirect {
                imem_ns_pa: 0,
                imem_ns_size: 0x100,
                imem_sec_pa: 0x100,
                imem_sec_size: 0x8600,
                data_offset: 0x8700,
                dmem_pa: 0,
                dmem_size: 0x6400,
            }
        );
        // Code and data tile the image exactly.
        assert_eq!(d.data_offset + d.dmem_size, BOOTER_LOAD_PROD.image.len() as u32);
        let u = BOOTER_UNLOAD_PROD.boot_direct();
        assert_eq!((u.imem_sec_size, u.data_offset, u.dmem_size), (0x4c00, 0x4d00, 0x4f00));
        assert_eq!(u.data_offset + u.dmem_size, BOOTER_UNLOAD_PROD.image.len() as u32);
        // The signature lands inside the data section, block aligned.
        assert_eq!(BOOTER_LOAD_PROD.patch_loc, 0x8900);
        assert_eq!(BOOTER_UNLOAD_PROD.patch_loc, 0x4f00);
    }

    /// Reference patch exactly as `s_patchBooterUcodeSignature`: copy the image, then copy
    /// the selected signature over `patch_loc`.
    fn reference_patched(u: &BooterUcode, sig_index: u32) -> Vec<u8> {
        let mut image = u.image.to_vec();
        let n = u.sig_size().unwrap() as usize;
        let src = sig_index as usize * n;
        let dst = u.patch_loc as usize;
        image[dst..dst + n].copy_from_slice(&u.signatures[src..src + n]);
        image
    }

    #[test]
    fn patched_word_stream_equals_copy_then_patch() {
        for (u, _, _) in all() {
            let reference = reference_patched(u, 0);
            let mut off = 0u32;
            while (off as usize) < u.image.len() {
                let o = off as usize;
                let want = u32::from_le_bytes([
                    reference[o],
                    reference[o + 1],
                    reference[o + 2],
                    reference[o + 3],
                ]);
                assert_eq!(u.patched_word(0, off), Some(want), "offset {off:#x}");
                off += 4;
            }
            assert_eq!(u.patched_word(0, u.image.len() as u32), None);
            assert_eq!(u.patched_word(0, u.image.len() as u32 - 3), None);
            assert_eq!(u.patched_word(1, 0), None);
        }
    }

    #[test]
    fn patched_word_handles_unaligned_patch_edges_and_multiple_signatures() {
        static IMAGE: [u8; 32] = [0x11; 32];
        static SIGS: [u8; 12] = [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5];
        let u = BooterUcode {
            image: &IMAGE,
            signatures: &SIGS,
            header: BooterHeader {
                os_code_offset: 0,
                os_code_size: 8,
                os_data_offset: 16,
                os_data_size: 16,
                num_apps: 1,
                app_code_offset: 8,
                app_code_size: 8,
                app_data_offset: 0,
                app_data_size: 0,
            },
            num_sigs: 2,
            patch_loc: 18,
            patch_sig: 0,
            patch_fuse_ver: 0,
            patch_engine_id: 1,
            patch_ucode_id: 3,
        };
        assert_eq!(u.validate(), Ok(()));
        // Fuse version 0 selects the last signature, 1 the first, 2 is out of range.
        assert_eq!(u.signature_index(0), Ok(1));
        assert_eq!(u.signature_index(1), Ok(0));
        assert_eq!(u.signature_index(2), Err(NvStatus(0x5b)));
        for sig_index in 0..2 {
            let reference = reference_patched(&u, sig_index);
            for off in (0..32).step_by(4) {
                let o = off as usize;
                let want = u32::from_le_bytes([
                    reference[o],
                    reference[o + 1],
                    reference[o + 2],
                    reference[o + 3],
                ]);
                assert_eq!(u.patched_word(sig_index, off), Some(want));
            }
        }
        assert_eq!(u.patched_word(0, 16), Some(u32::from_le_bytes([0x11, 0x11, 0xa0, 0xa1])));
        assert_eq!(u.patched_word(1, 20), Some(u32::from_le_bytes([0xb2, 0xb3, 0xb4, 0xb5])));
    }

    #[test]
    fn validate_rejects_what_stock_rejects() {
        let base = &BOOTER_LOAD_PROD;
        let mk = |num_apps, patch_sig, num_sigs, patch_loc| BooterUcode {
            image: base.image,
            signatures: base.signatures,
            header: BooterHeader { num_apps, ..base.header },
            num_sigs,
            patch_loc,
            patch_sig,
            patch_fuse_ver: 0,
            patch_engine_id: 1,
            patch_ucode_id: 3,
        };
        assert_eq!(mk(1, 0, 1, base.patch_loc).validate(), Ok(()));
        assert_eq!(mk(2, 0, 1, base.patch_loc).validate(), Err(NvStatus(0x25)));
        assert_eq!(mk(1, 1, 1, base.patch_loc).validate(), Err(NvStatus(0x25)));
        assert_eq!(mk(1, 0, 0, base.patch_loc).validate(), Err(NvStatus(0x25)));
        // 384 % 5 != 0.
        assert_eq!(mk(1, 0, 5, base.patch_loc).validate(), Err(NvStatus(0x25)));
        // Signature must end strictly inside the image.
        let size = base.image.len() as u32;
        assert_eq!(mk(1, 0, 1, size - 384).validate(), Err(NvStatus(0x25)));
        assert_eq!(mk(1, 0, 1, size - 385).validate(), Ok(()));
        assert_eq!(mk(1, 0, 1, size).validate(), Err(NvStatus(0x25)));
    }

    #[test]
    fn gsp_rm_boot_descriptor_matches_the_raw_blob() {
        let w = |i: usize| {
            u32::from_le_bytes([
                GSP_RM_BOOT_DESC_BYTES[i * 4],
                GSP_RM_BOOT_DESC_BYTES[i * 4 + 1],
                GSP_RM_BOOT_DESC_BYTES[i * 4 + 2],
                GSP_RM_BOOT_DESC_BYTES[i * 4 + 3],
            ])
        };
        let d = &GSP_RM_BOOT.desc;
        // Field order of RM_RISCV_UCODE_DESC (rmRiscvUcode.h).
        assert_eq!(d.version, w(0));
        assert_eq!(d.bootloader_offset, w(1));
        assert_eq!(d.bootloader_size, w(2));
        assert_eq!(d.bootloader_param_offset, w(3));
        assert_eq!(d.bootloader_param_size, w(4));
        assert_eq!(d.app_version, w(7));
        assert_eq!(d.manifest_offset, w(8));
        assert_eq!(d.monitor_data_offset, w(10));
        assert_eq!(d.monitor_code_offset, w(12));
        assert_eq!((d.version, d.bootloader_size, d.bootloader_param_offset), (4, 0x488, 0x488));
        assert_eq!((d.app_version, d.manifest_offset, d.monitor_code_offset, d.monitor_data_offset), (0, 0, 0, 0));
    }

    #[test]
    fn debug_state_selects_the_archive() {
        assert!(core::ptr::eq(booter_load(false), &BOOTER_LOAD_PROD));
        assert!(core::ptr::eq(booter_load(true), &BOOTER_LOAD_DBG));
        assert!(core::ptr::eq(booter_unload(false), &BOOTER_UNLOAD_PROD));
        assert!(core::ptr::eq(booter_unload(true), &BOOTER_UNLOAD_DBG));
    }
}
