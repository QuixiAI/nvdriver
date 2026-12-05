//! Clean-room `#![no_std]` EDID 1.4 / CEA-861 mode parser and NVKMS timing
//! validator for `NVKMS_IOCTL_VALIDATE_MODE_INDEX` (`cmd = 7`) and
//! `NVKMS_IOCTL_VALIDATE_MODE` (`cmd = 8`).
//!
//! Designed for tiny kernel stack frames (`<= 256` B) with zero heap allocation
//! and zero `memcpy`/`memset` runtime dependencies.

use super::EINVAL;

/// Maximum pixel dimensions matching NVKMS / NvDisplay hardware limits.
pub const MAX_DISPLAY_WIDTH: u32 = 16384;
pub const MAX_DISPLAY_HEIGHT: u32 = 16384;
/// Maximum pixel clock in kHz (2.4 GHz covers 8K@60 / 4K@240 DSC).
pub const MAX_PIXEL_CLOCK_KHZ: u32 = 2_400_000;

/// Sync polarity / scan mode flags matching Linux DRM / NVKMS conventions.
pub const MODE_FLAG_PHSYNC: u32 = 1 << 0;
pub const MODE_FLAG_NHSYNC: u32 = 1 << 1;
pub const MODE_FLAG_PVSYNC: u32 = 1 << 2;
pub const MODE_FLAG_NVSYNC: u32 = 1 << 3;
pub const MODE_FLAG_INTERLACE: u32 = 1 << 4;

/// C-ABI mode timing descriptor shared with `nvidia_rs_modeset.c`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NvkmsModeTiming {
    pub pixel_clock_khz: u32,
    pub hdisplay: u32,
    pub hsync_start: u32,
    pub hsync_end: u32,
    pub htotal: u32,
    pub vdisplay: u32,
    pub vsync_start: u32,
    pub vsync_end: u32,
    pub vtotal: u32,
    pub flags: u32,
    pub width_mm: u32,
    pub height_mm: u32,
    pub refresh_mhz: u32,
    pub preferred: u8,
    pub pad: [u8; 3],
}

/// Fallback VESA modes exposed when an EDID has no parseable timings.
const FALLBACK_MODES: [NvkmsModeTiming; 5] = [
    NvkmsModeTiming {
        pixel_clock_khz: 148_500,
        hdisplay: 1920,
        hsync_start: 2008,
        hsync_end: 2052,
        htotal: 2200,
        vdisplay: 1080,
        vsync_start: 1084,
        vsync_end: 1089,
        vtotal: 1125,
        flags: MODE_FLAG_PHSYNC | MODE_FLAG_PVSYNC,
        width_mm: 530,
        height_mm: 300,
        refresh_mhz: 60_000,
        preferred: 1,
        pad: [0; 3],
    },
    NvkmsModeTiming {
        pixel_clock_khz: 74_250,
        hdisplay: 1280,
        hsync_start: 1390,
        hsync_end: 1430,
        htotal: 1650,
        vdisplay: 720,
        vsync_start: 725,
        vsync_end: 730,
        vtotal: 750,
        flags: MODE_FLAG_PHSYNC | MODE_FLAG_PVSYNC,
        width_mm: 530,
        height_mm: 300,
        refresh_mhz: 60_000,
        preferred: 0,
        pad: [0; 3],
    },
    NvkmsModeTiming {
        pixel_clock_khz: 65_000,
        hdisplay: 1024,
        hsync_start: 1048,
        hsync_end: 1184,
        htotal: 1344,
        vdisplay: 768,
        vsync_start: 771,
        vsync_end: 777,
        vtotal: 806,
        flags: MODE_FLAG_NHSYNC | MODE_FLAG_NVSYNC,
        width_mm: 530,
        height_mm: 300,
        refresh_mhz: 60_004,
        preferred: 0,
        pad: [0; 3],
    },
    NvkmsModeTiming {
        pixel_clock_khz: 40_000,
        hdisplay: 800,
        hsync_start: 840,
        hsync_end: 968,
        htotal: 1056,
        vdisplay: 600,
        vsync_start: 601,
        vsync_end: 605,
        vtotal: 628,
        flags: MODE_FLAG_PHSYNC | MODE_FLAG_PVSYNC,
        width_mm: 530,
        height_mm: 300,
        refresh_mhz: 60_317,
        preferred: 0,
        pad: [0; 3],
    },
    NvkmsModeTiming {
        pixel_clock_khz: 25_175,
        hdisplay: 640,
        hsync_start: 656,
        hsync_end: 752,
        htotal: 800,
        vdisplay: 480,
        vsync_start: 490,
        vsync_end: 492,
        vtotal: 525,
        flags: MODE_FLAG_NHSYNC | MODE_FLAG_NVSYNC,
        width_mm: 530,
        height_mm: 300,
        refresh_mhz: 59_940,
        preferred: 0,
        pad: [0; 3],
    },
];

/// Validates a 128-byte EDID base block header and checksum.
pub fn edid_base_block_valid(edid: &[u8]) -> bool {
    if edid.len() < 128 {
        return false;
    }
    const HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
    let mut i = 0;
    while i < 8 {
        if edid[i] != HEADER[i] {
            return false;
        }
        i += 1;
    }
    let mut sum: u8 = 0;
    i = 0;
    while i < 128 {
        sum = sum.wrapping_add(edid[i]);
        i += 1;
    }
    sum == 0
}

/// Computes refresh rate in milli-Hz from pixel clock (kHz) and raster totals.
pub const fn compute_refresh_mhz(pclk_khz: u32, htotal: u32, vtotal: u32) -> u32 {
    if pclk_khz == 0 || htotal == 0 || vtotal == 0 {
        return 0;
    }
    let denom = (htotal as u64) * (vtotal as u64);
    let num = (pclk_khz as u64) * 1_000_000u64;
    (num / denom) as u32
}

/// Validates mode timings against hardware resolution and pixel-clock limits.
pub const fn validate_mode_timing(
    m: &NvkmsModeTiming,
    max_w: u32,
    max_h: u32,
    max_pclk_khz: u32,
) -> Result<(), i32> {
    if m.pixel_clock_khz == 0 || m.pixel_clock_khz > max_pclk_khz {
        return Err(EINVAL);
    }
    if m.hdisplay == 0 || m.hdisplay > max_w || m.vdisplay == 0 || m.vdisplay > max_h {
        return Err(EINVAL);
    }
    if m.hsync_start <= m.hdisplay || m.hsync_end <= m.hsync_start || m.htotal <= m.hsync_end {
        return Err(EINVAL);
    }
    if m.vsync_start <= m.vdisplay || m.vsync_end <= m.vsync_start || m.vtotal <= m.vsync_end {
        return Err(EINVAL);
    }
    Ok(())
}

/// Decodes an 18-byte EDID Detailed Timing Descriptor (DTD) into `NvkmsModeTiming`.
pub fn parse_dtd(
    dtd: &[u8],
    fallback_w_mm: u32,
    fallback_h_mm: u32,
    preferred: bool,
) -> Option<NvkmsModeTiming> {
    if dtd.len() < 18 {
        return None;
    }
    let pclk_10khz = u16::from_le_bytes([dtd[0], dtd[1]]) as u32;
    if pclk_10khz == 0 {
        return None;
    }
    let pixel_clock_khz = pclk_10khz * 10;
    let hactive = (dtd[2] as u32) | (((dtd[4] as u32) & 0xf0) << 4);
    let hblank = (dtd[3] as u32) | (((dtd[4] as u32) & 0x0f) << 8);
    let vactive = (dtd[5] as u32) | (((dtd[7] as u32) & 0xf0) << 4);
    let vblank = (dtd[6] as u32) | (((dtd[7] as u32) & 0x0f) << 8);
    let hsync_off = (dtd[8] as u32) | (((dtd[11] as u32) & 0xc0) << 2);
    let hsync_width = (dtd[9] as u32) | (((dtd[11] as u32) & 0x30) << 4);
    let vsync_off = (((dtd[10] as u32) & 0xf0) >> 4) | (((dtd[11] as u32) & 0x0c) << 2);
    let vsync_width = ((dtd[10] as u32) & 0x0f) | (((dtd[11] as u32) & 0x03) << 4);
    let w_mm = (dtd[12] as u32) | (((dtd[14] as u32) & 0xf0) << 4);
    let h_mm = (dtd[13] as u32) | (((dtd[14] as u32) & 0x0f) << 8);

    let mut flags = 0u32;
    if (dtd[17] & 0x80) != 0 {
        flags |= MODE_FLAG_INTERLACE;
    }
    if (dtd[17] & 0x18) == 0x18 {
        flags |= if (dtd[17] & 0x02) != 0 {
            MODE_FLAG_PHSYNC
        } else {
            MODE_FLAG_NHSYNC
        };
        flags |= if (dtd[17] & 0x04) != 0 {
            MODE_FLAG_PVSYNC
        } else {
            MODE_FLAG_NVSYNC
        };
    } else {
        flags |= MODE_FLAG_PHSYNC | MODE_FLAG_PVSYNC;
    }

    let hsync_start = hactive.saturating_add(hsync_off);
    let hsync_end = hsync_start.saturating_add(hsync_width);
    let htotal = hactive.saturating_add(hblank);
    let vsync_start = vactive.saturating_add(vsync_off);
    let vsync_end = vsync_start.saturating_add(vsync_width);
    let vtotal = vactive.saturating_add(vblank);

    let timing = NvkmsModeTiming {
        pixel_clock_khz,
        hdisplay: hactive,
        hsync_start,
        hsync_end,
        htotal,
        vdisplay: vactive,
        vsync_start,
        vsync_end,
        vtotal,
        flags,
        width_mm: if w_mm != 0 { w_mm } else { fallback_w_mm },
        height_mm: if h_mm != 0 { h_mm } else { fallback_h_mm },
        refresh_mhz: compute_refresh_mhz(pixel_clock_khz, htotal, vtotal),
        preferred: if preferred { 1 } else { 0 },
        pad: [0; 3],
    };
    if validate_mode_timing(
        &timing,
        MAX_DISPLAY_WIDTH,
        MAX_DISPLAY_HEIGHT,
        MAX_PIXEL_CLOCK_KHZ,
    )
    .is_ok()
    {
        Some(timing)
    } else {
        None
    }
}

/// Synthesizes CVT-reduced-blanking-style VESA timings for EDID Standard Timing entries.
fn synthesize_standard_timing(
    hdisplay: u32,
    vdisplay: u32,
    refresh_hz: u32,
    w_mm: u32,
    h_mm: u32,
) -> Option<NvkmsModeTiming> {
    if hdisplay < 320 || vdisplay < 200 || !(24..=240).contains(&refresh_hz) {
        return None;
    }
    let hsync_start = hdisplay + 48;
    let hsync_end = hsync_start + 32;
    let htotal = hdisplay + 160;
    let vsync_start = vdisplay + 3;
    let vsync_end = vsync_start + 6;
    let vtotal = vdisplay + 32;
    let pclk_khz = (((htotal as u64) * (vtotal as u64) * (refresh_hz as u64)) / 1000) as u32;
    let timing = NvkmsModeTiming {
        pixel_clock_khz: pclk_khz,
        hdisplay,
        hsync_start,
        hsync_end,
        htotal,
        vdisplay,
        vsync_start,
        vsync_end,
        vtotal,
        flags: MODE_FLAG_PHSYNC | MODE_FLAG_NVSYNC,
        width_mm: w_mm,
        height_mm: h_mm,
        refresh_mhz: compute_refresh_mhz(pclk_khz, htotal, vtotal),
        preferred: 0,
        pad: [0; 3],
    };
    if validate_mode_timing(
        &timing,
        MAX_DISPLAY_WIDTH,
        MAX_DISPLAY_HEIGHT,
        MAX_PIXEL_CLOCK_KHZ,
    )
    .is_ok()
    {
        Some(timing)
    } else {
        None
    }
}

/// Compact dedup state (16 * 4 = 64 bytes) so LLVM emits inline zero-stores
/// (never a `memset` call) and keeps kernel stack usage tiny.
struct ModeSelector {
    target_index: u32,
    count: u32,
    seen: [u32; 16],
    seen_len: usize,
    matched: Option<NvkmsModeTiming>,
}

impl ModeSelector {
    fn new(target_index: u32) -> Self {
        Self {
            target_index,
            count: 0,
            seen: [0; 16],
            seen_len: 0,
            matched: None,
        }
    }

    fn offer(&mut self, mode: NvkmsModeTiming) {
        let h = (mode.hdisplay >> 1) & 0x1fff;
        let v = (mode.vdisplay >> 1) & 0x1fff;
        let hz = (mode.refresh_mhz / 5_000) & 0x3f;
        let key = (h << 19) | (v << 6) | hz;
        let mut i = 0;
        while i < self.seen_len {
            if self.seen[i] == key {
                return;
            }
            i += 1;
        }
        if self.seen_len < self.seen.len() {
            self.seen[self.seen_len] = key;
            self.seen_len += 1;
        }
        if self.count == self.target_index {
            self.matched = Some(mode);
        }
        self.count += 1;
    }
}

/// Enumerates EDID modes (base DTDs, CEA-861 extension DTDs, Standard Timings,
/// Established Timings, and VESA fallback) and writes mode `mode_index` into `out`.
///
/// Returns:
/// - `0` when `mode_index` is valid and written into `out`
/// - `1` when `mode_index >= total_modes` (`end = true` in `NVKMS_IOCTL_VALIDATE_MODE_INDEX`)
pub fn validate_mode_index_from_edid(
    edid: &[u8],
    mode_index: u32,
    out: &mut NvkmsModeTiming,
) -> i32 {
    let mut sel = ModeSelector::new(mode_index);

    if edid_base_block_valid(edid) {
        let w_mm = (edid[21] as u32) * 10;
        let h_mm = (edid[22] as u32) * 10;

        // 1. Base-block Detailed Timing Descriptors (4 slots at bytes 54..126).
        let mut slot = 0usize;
        while slot < 4 {
            let off = 54 + slot * 18;
            if let Some(m) = parse_dtd(&edid[off..off + 18], w_mm, h_mm, slot == 0) {
                sel.offer(m);
            }
            slot += 1;
        }

        // 2. CEA-861 extension block DTDs (tag 0x02 at 128-byte boundaries).
        let ext_blocks = (edid[126] as usize).min((edid.len() / 128).saturating_sub(1));
        let mut ext = 0usize;
        while ext < ext_blocks {
            let base = 128 * (ext + 1);
            let blk = &edid[base..base + 128];
            let mut sum: u8 = 0;
            let mut b = 0;
            while b < 128 {
                sum = sum.wrapping_add(blk[b]);
                b += 1;
            }
            if sum == 0 && blk[0] == 0x02 {
                let mut dtd_off = blk[2] as usize;
                while dtd_off >= 4 && dtd_off + 18 <= 127 {
                    if let Some(m) = parse_dtd(&blk[dtd_off..dtd_off + 18], w_mm, h_mm, false) {
                        sel.offer(m);
                    }
                    dtd_off += 18;
                }
            }
            ext += 1;
        }

        // 3. Standard Timings (8 entries at bytes 38..54).
        let mut st = 0usize;
        while st < 8 {
            let b0 = edid[38 + st * 2];
            let b1 = edid[39 + st * 2];
            if !(b0 == 0x01 && b1 == 0x01) && b0 != 0x00 {
                let h = ((b0 as u32) + 31) * 8;
                let v = match (b1 >> 6) & 0x3 {
                    0 => (h * 10) / 16,
                    1 => (h * 3) / 4,
                    2 => (h * 4) / 5,
                    _ => (h * 9) / 16,
                };
                let refresh = ((b1 & 0x3f) as u32) + 60;
                if let Some(m) = synthesize_standard_timing(h, v, refresh, w_mm, h_mm) {
                    sel.offer(m);
                }
            }
            st += 1;
        }

        // 4. Established Timings (bytes 35..37).
        if (edid[36] & 0x08) != 0 {
            sel.offer(FALLBACK_MODES[2]); // 1024x768@60
        }
        if (edid[35] & 0x01) != 0 {
            sel.offer(FALLBACK_MODES[3]); // 800x600@60
        }
        if (edid[35] & 0x20) != 0 {
            sel.offer(FALLBACK_MODES[4]); // 640x480@60
        }
    }

    if sel.count == 0 {
        let mut i = 0;
        while i < FALLBACK_MODES.len() {
            sel.offer(FALLBACK_MODES[i]);
            i += 1;
        }
    }

    if let Some(mode) = sel.matched {
        *out = mode;
        0
    } else {
        1
    }
}

/// Extracts monitor name string (EDID descriptor tag `0xfc`) into `out_name`.
pub fn extract_edid_monitor_name(edid: &[u8], out_name: &mut [u8]) -> usize {
    if !edid_base_block_valid(edid) || out_name.is_empty() {
        return 0;
    }
    let mut slot = 0usize;
    while slot < 4 {
        let off = 54 + slot * 18;
        if edid[off] == 0 && edid[off + 1] == 0 && edid[off + 2] == 0 && edid[off + 3] == 0xfc {
            let src = &edid[off + 5..off + 18];
            let mut len = 0usize;
            while len < src.len() && len + 1 < out_name.len() {
                let ch = src[len];
                if ch == b'\n' || ch == b'\r' || ch == 0 {
                    break;
                }
                out_name[len] = ch;
                len += 1;
            }
            while len > 0 && out_name[len - 1] == b' ' {
                len -= 1;
            }
            out_name[len] = 0;
            return len;
        }
        slot += 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIRTUAL_EDID: [u8; 128] = [
        0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x3a, 0xd6, 0x01, 0x00, 0x01, 0x00, 0x00,
        0x00, 0x01, 0x24, 0x01, 0x04, 0xa5, 0x35, 0x1e, 0x78, 0x02, 0xee, 0x95, 0xa3, 0x54, 0x4c,
        0x99, 0x26, 0x0f, 0x50, 0x54, 0x21, 0x08, 0x00, 0xd1, 0xc0, 0x81, 0xc0, 0x81, 0x80, 0x95,
        0x00, 0xb3, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x3a, 0x80, 0x18, 0x71, 0x38,
        0x2d, 0x40, 0x58, 0x2c, 0x45, 0x00, 0x0f, 0x28, 0x21, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00,
        0xfd, 0x00, 0x30, 0x90, 0x1e, 0xa0, 0x20, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20,
        0x00, 0x00, 0x00, 0xfc, 0x00, 0x4e, 0x56, 0x44, 0x52, 0x49, 0x56, 0x45, 0x52, 0x20, 0x44,
        0x50, 0x0a, 0x20, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xee,
    ];

    #[test]
    fn virtual_edid_parses_1080p_preferred_and_standard_modes() {
        assert!(edid_base_block_valid(&VIRTUAL_EDID));
        let mut mode = NvkmsModeTiming::default();
        assert_eq!(
            validate_mode_index_from_edid(&VIRTUAL_EDID, 0, &mut mode),
            0
        );
        assert_eq!(mode.hdisplay, 1920);
        assert_eq!(mode.vdisplay, 1080);
        assert_eq!(mode.pixel_clock_khz, 148_500);
        assert_eq!(mode.htotal, 2200);
        assert_eq!(mode.vtotal, 1125);
        assert_eq!(mode.preferred, 1);

        let mut count = 0u32;
        while validate_mode_index_from_edid(&VIRTUAL_EDID, count, &mut mode) == 0 {
            assert_eq!(
                validate_mode_timing(
                    &mode,
                    MAX_DISPLAY_WIDTH,
                    MAX_DISPLAY_HEIGHT,
                    MAX_PIXEL_CLOCK_KHZ
                ),
                Ok(())
            );
            count += 1;
            assert!(count < 32);
        }
        assert!(count >= 5);

        let mut name = [0u8; 32];
        let nlen = extract_edid_monitor_name(&VIRTUAL_EDID, &mut name);
        assert_eq!(&name[..nlen], b"NVDRIVER DP");
    }

    #[test]
    fn fallback_modes_activate_when_edid_empty_or_corrupt() {
        let mut mode = NvkmsModeTiming::default();
        assert_eq!(validate_mode_index_from_edid(&[], 0, &mut mode), 0);
        assert_eq!(mode.hdisplay, 1920);
        assert_eq!(mode.vdisplay, 1080);
        assert_eq!(validate_mode_index_from_edid(&[], 5, &mut mode), 1);

        let mut bad = VIRTUAL_EDID;
        bad[127] ^= 0xff;
        assert!(!edid_base_block_valid(&bad));
        assert_eq!(validate_mode_index_from_edid(&bad, 0, &mut mode), 0);
    }

    #[test]
    fn validate_mode_timing_rejects_invalid_rasters() {
        let good = FALLBACK_MODES[0];
        assert_eq!(
            validate_mode_timing(
                &good,
                MAX_DISPLAY_WIDTH,
                MAX_DISPLAY_HEIGHT,
                MAX_PIXEL_CLOCK_KHZ
            ),
            Ok(())
        );
        let mut bad = good;
        bad.pixel_clock_khz = 0;
        assert_eq!(
            validate_mode_timing(
                &bad,
                MAX_DISPLAY_WIDTH,
                MAX_DISPLAY_HEIGHT,
                MAX_PIXEL_CLOCK_KHZ
            ),
            Err(EINVAL)
        );
        let mut bad_h = good;
        bad_h.hsync_start = bad_h.hdisplay;
        assert_eq!(
            validate_mode_timing(
                &bad_h,
                MAX_DISPLAY_WIDTH,
                MAX_DISPLAY_HEIGHT,
                MAX_PIXEL_CLOCK_KHZ
            ),
            Err(EINVAL)
        );
    }
}
