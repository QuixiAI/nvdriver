//! Parsed VBIOS `BIT 'P'` tables used by the PMGR and VOLT board-object groups.
//!
//! The OEM reads these through the VBIOS object (`GPU+0x22e8`); this is the
//! Rust-side container for the same P[10] (power devices), P[15] (power
//! channels), and P[20] (VOLT devices) entries. The PROM offsets are supplied
//! by the caller; the parsers are the same ones the PMU tests use.

use crate::gpu::pmu_pmgr::{
    parse_vbios_pwr_channels, parse_vbios_pwr_devices, VbiosPwrChannel, VbiosPwrDevice,
};
use crate::gpu::pmu_volt::{parse_vbios_volt_devices, VbiosVoltDevice};

/// A board's parsed P[10]/P[15]/P[20] entries. All arrays are fixed-size and
/// the counts say how many entries are live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VbiosTables {
    pub pwr_devices: [VbiosPwrDevice; 8],
    pub pwr_channels: [VbiosPwrChannel; 16],
    pub volt_devices: [VbiosVoltDevice; 4],
    pub pwr_device_count: usize,
    pub pwr_channel_count: usize,
    pub volt_device_count: usize,
}

impl VbiosTables {
    /// Parse the three tables. Missing or malformed tables simply contribute
    /// zero entries; the caller decides whether that is fatal for the group.
    pub fn parse(p10: &[u8], p15: &[u8], p20: &[u8]) -> Self {
        let mut pwr_devices = [VbiosPwrDevice {
            index: 0,
            dev_type: 0,
            i2c_dev_idx: 0,
            param0: 0,
        }; 8];
        let mut pwr_channels = [VbiosPwrChannel {
            index: 0,
            chan_type: 0,
            pwr_rail: 0,
            pwr_dev_idx: 0,
        }; 16];
        let mut volt_devices = [VbiosVoltDevice {
            index: 0,
            dev_type: 0,
            pwm_period_raw: 0,
            volt_step_uv: 0,
            min_uv: 0,
            max_uv: 0,
        }; 4];

        let pwr_device_count = parse_vbios_pwr_devices(p10, &mut pwr_devices);
        let pwr_channel_count = parse_vbios_pwr_channels(p15, &mut pwr_channels);
        let volt_device_count = parse_vbios_volt_devices(p20, &mut volt_devices);

        Self {
            pwr_devices,
            pwr_channels,
            volt_devices,
            pwr_device_count,
            pwr_channel_count,
            volt_device_count,
        }
    }

    /// Locate and parse the P[10]/P[15]/P[20] tables in a PROM image.
    ///
    /// The OEM reaches these through the VBIOS object (`GPU+0x22e8`), whose
    /// P[20] table on this board begins `10 0a 1c 04` at PROM `0x33a40` and
    /// whose P[10] table begins `20 08 15 07` at `0x32f9c` (88.00.48.00.02).
    /// The tables are found by the header validation the parsers already
    /// apply, so a different board layout is accepted only when its entries
    /// decode to plausible device types and voltage steps.
    pub fn from_rom(image: &[u8]) -> Self {
        let p20 = locate_volt_table(image);
        let anchor = p20.map(|table| table.offset);
        let p10 = locate_power_table(image, anchor);
        let p15 = locate_channel_table(image, anchor);
        let slice = |table: Option<Located>| match table {
            Some(table) => image.get(table.offset..table.end()).unwrap_or(&[]),
            None => &[],
        };
        Self::parse(slice(p10), slice(p15), slice(p20))
    }

    /// True when the board declares at least one VOLT device.
    pub const fn has_volt(&self) -> bool {
        self.volt_device_count != 0
    }

    /// True when the board declares at least one power device/channel pair.
    pub const fn has_power(&self) -> bool {
        self.pwr_device_count != 0 && self.pwr_channel_count != 0
    }
}

/// A table header accepted by the parser that will consume it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Located {
    offset: usize,
    header_bytes: usize,
    entry_bytes: usize,
    count: usize,
}

impl Located {
    fn end(self) -> usize {
        self.offset + self.header_bytes + self.entry_bytes * self.count
    }
}

/// `P[20]`: tag `0x1x`, 28-byte entries, a 5..20 mV step (`_nv013044rm`).
fn locate_volt_table(image: &[u8]) -> Option<Located> {
    let mut best: Option<(usize, Located)> = None;
    for offset in 0..image.len().saturating_sub(3) {
        if !(0x10..=0x1f).contains(&image[offset]) {
            continue;
        }
        let Some((active, table)) = validate_volt_table(image, offset) else {
            continue;
        };
        if best.is_none_or(|(current, _)| active > current) {
            best = Some((active, table));
        }
    }
    best.map(|(_, table)| table)
}

fn validate_volt_table(image: &[u8], offset: usize) -> Option<(usize, Located)> {
    let header_bytes = usize::from(*image.get(offset + 1)?);
    let entry_bytes = usize::from(*image.get(offset + 2)?);
    let count = usize::from(*image.get(offset + 3)?);
    if !(4..=64).contains(&header_bytes)
        || !(24..=64).contains(&entry_bytes)
        || !(1..=8).contains(&count)
    {
        return None;
    }
    let table = Located {
        offset,
        header_bytes,
        entry_bytes,
        count,
    };
    if table.end() > image.len() {
        return None;
    }
    let mut active = 0;
    for index in 0..count {
        let entry = offset + header_bytes + index * entry_bytes;
        let dev_type = image[entry];
        if dev_type == 0 || dev_type == 0xff {
            continue;
        }
        if dev_type > 3 {
            return None;
        }
        let step_uv = if entry_bytes >= 26 {
            u32::from(u16::from_le_bytes([image[entry + 24], image[entry + 25]]))
        } else {
            5_000
        };
        if !(500..=20_000).contains(&step_uv) {
            return None;
        }
        active += 1;
    }
    (active != 0).then_some((active, table))
}

/// `P[10]`: tag `0x2x`, 8+ byte entries with a device type and I2C index
/// (`parse_vbios_pwr_devices`). A P[15] table is rejected here because its
/// entry carries the rail at +1 and the device index at +14.
fn locate_power_table(image: &[u8], anchor: Option<usize>) -> Option<Located> {
    let mut best: Option<(usize, usize, Located)> = None; // (near, active, table)
    for offset in 0..image.len().saturating_sub(3) {
        if !(0x20..=0x2f).contains(&image[offset]) {
            continue;
        }
        let Some((active, table)) = validate_power_table(image, offset) else {
            continue;
        };
        let near = usize::from(anchor.is_none_or(|at| offset.abs_diff(at) <= 0x4000));
        if best.is_none_or(|(current_near, current_active, _)| {
            near > current_near || (near == current_near && active > current_active)
        }) {
            best = Some((near, active, table));
        }
    }
    best.map(|(_, _, table)| table)
}

fn validate_power_table(image: &[u8], offset: usize) -> Option<(usize, Located)> {
    let header_bytes = usize::from(*image.get(offset + 1)?);
    let entry_bytes = usize::from(*image.get(offset + 2)?);
    let count = usize::from(*image.get(offset + 3)?);
    if !(4..=64).contains(&header_bytes)
        || !(8..=64).contains(&entry_bytes)
        || !(1..=16).contains(&count)
    {
        return None;
    }
    let table = Located {
        offset,
        header_bytes,
        entry_bytes,
        count,
    };
    if table.end() > image.len() {
        return None;
    }
    let mut active = 0;
    for index in 0..count {
        let entry = offset + header_bytes + index * entry_bytes;
        let dev_type = image[entry];
        if dev_type == 0 || dev_type == 0xff {
            continue;
        }
        if dev_type > 8 || image[entry + 1] > 0x7f {
            return None;
        }
        active += 1;
    }
    (active != 0).then_some((active, table))
}

/// `P[15]`: tag `0x2x`, 16+ byte entries whose rail is at +1 and device index
/// at +14 (`parse_vbios_pwr_channels`). This board's 88.00.48.00.02 VBIOS has
/// no P[15] table, so this scans without mistaking its P[10] table for one.
fn locate_channel_table(image: &[u8], anchor: Option<usize>) -> Option<Located> {
    let mut best: Option<(usize, usize, Located)> = None;
    for offset in 0..image.len().saturating_sub(3) {
        if !(0x20..=0x2f).contains(&image[offset]) {
            continue;
        }
        let Some((active, table)) = validate_channel_table(image, offset) else {
            continue;
        };
        let near = usize::from(anchor.is_none_or(|at| offset.abs_diff(at) <= 0x4000));
        if best.is_none_or(|(current_near, current_active, _)| {
            near > current_near || (near == current_near && active > current_active)
        }) {
            best = Some((near, active, table));
        }
    }
    best.map(|(_, _, table)| table)
}

fn validate_channel_table(image: &[u8], offset: usize) -> Option<(usize, Located)> {
    let header_bytes = usize::from(*image.get(offset + 1)?);
    let entry_bytes = usize::from(*image.get(offset + 2)?);
    let count = usize::from(*image.get(offset + 3)?);
    if !(4..=64).contains(&header_bytes)
        || !(16..=64).contains(&entry_bytes)
        || !(1..=16).contains(&count)
    {
        return None;
    }
    let table = Located {
        offset,
        header_bytes,
        entry_bytes,
        count,
    };
    if table.end() > image.len() {
        return None;
    }
    let mut active = 0;
    for index in 0..count {
        let entry = offset + header_bytes + index * entry_bytes;
        let chan_type = image[entry];
        if chan_type == 0 || chan_type == 0xff {
            continue;
        }
        let rail = image[entry + 1];
        let dev_idx = image[entry + 14];
        if chan_type > 8 || rail > 8 || dev_idx == 0 || dev_idx > 8 {
            return None;
        }
        active += 1;
    }
    (active != 0).then_some((active, table))
}

/// The clock-policy tables the OEM driver reads from VBIOS `P+0x00`
/// (Performance) and `P+0x38` (Base Clock/P-State).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VbiosClocks {
    pub performance_max_mhz: u32,
    pub pstate_gpc_mhz: u32,
    pub pstate_xbar_mhz: u32,
    pub pstate_gpc_r1_mhz: u32,
    pub pstate_sys_mhz: u32,
}

/// Parse the Performance and Base Clock/P-State tables from a PROM image.
/// The Performance table's last row carries the stock maximum in its third
/// `u16` (`MHz / 4`); P-State rows 0..3 carry GPC header, XBAR, GPC R1 and
/// SYS with the frequency in the low 15 bits. Locations are found by their
/// headers and plausibility, not by fixed PROM offsets.
pub fn parse_clocks(image: &[u8]) -> Option<VbiosClocks> {
    for offset in 0..image.len().saturating_sub(6) {
        if image[offset] != 0x50 {
            continue;
        }
        let Some((performance_max_mhz, end)) = validate_performance(image, offset) else {
            continue;
        };
        let Some(pstate) = locate_pstate(image, end) else {
            continue;
        };
        return Some(VbiosClocks {
            performance_max_mhz,
            pstate_gpc_mhz: pstate[0],
            pstate_xbar_mhz: pstate[1],
            pstate_gpc_r1_mhz: pstate[2],
            pstate_sys_mhz: pstate[3],
        });
    }
    None
}

fn validate_performance(image: &[u8], offset: usize) -> Option<(u32, usize)> {
    let header = usize::from(*image.get(offset + 1)?);
    let entry = usize::from(*image.get(offset + 2)?);
    let count = usize::from(*image.get(offset + 3)?);
    let sub_size = usize::from(*image.get(offset + 4)?);
    let sub_count = usize::from(*image.get(offset + 5)?);
    if !(4..=32).contains(&header)
        || !(1..=16).contains(&entry)
        || !(1..=16).contains(&count)
        || !(1..=16).contains(&sub_size)
        || !(1..=16).contains(&sub_count)
    {
        return None;
    }
    let stride = entry.checked_add(sub_size.checked_mul(sub_count)?)?;
    if stride == 0 || stride > 256 {
        return None;
    }
    let last = offset
        .checked_add(header)?
        .checked_add(count.saturating_sub(1).checked_mul(stride)?)?;
    let third = last.checked_add(entry)?.checked_add(4)?;
    let value = u16::from_le_bytes([*image.get(third)?, *image.get(third + 1)?]);
    let max_mhz = u32::from(value) * 4;
    if !(200..=4000).contains(&max_mhz) {
        return None;
    }
    let end = last.checked_add(entry)?.checked_add(6)?;
    (end <= image.len()).then_some((max_mhz, end))
}

fn locate_pstate(image: &[u8], after: usize) -> Option<[u32; 4]> {
    let limit = after
        .saturating_add(0x100)
        .min(image.len().saturating_sub(6));
    for offset in after..limit {
        if image[offset] != 0x20 {
            continue;
        }
        let header = usize::from(*image.get(offset + 1)?);
        let entry = usize::from(*image.get(offset + 2)?);
        let count = usize::from(*image.get(offset + 3)?);
        let sub_size = usize::from(*image.get(offset + 4)?);
        let sub_count = usize::from(*image.get(offset + 5)?);
        if !(4..=64).contains(&header)
            || entry > 16
            || !(4..=16).contains(&count)
            || !(2..=16).contains(&sub_size)
            || !(1..=16).contains(&sub_count)
        {
            continue;
        }
        let stride = entry.checked_add(sub_size.checked_mul(sub_count)?)?;
        if stride == 0 || stride > 256 {
            continue;
        }
        let end = offset
            .checked_add(header)?
            .checked_add(count.checked_mul(stride)?)?;
        if end > image.len() {
            continue;
        }
        let mut clocks = [0u32; 4];
        let mut valid = true;
        for (index, clock) in clocks.iter_mut().enumerate() {
            let Some(row) = offset
                .checked_add(header)
                .and_then(|v| v.checked_add(index.checked_mul(stride)?))
            else {
                valid = false;
                break;
            };
            let Some(sub) = row.checked_add(entry) else {
                valid = false;
                break;
            };
            let Some(bytes) = image.get(sub..sub + 4) else {
                valid = false;
                break;
            };
            let raw = u16::from_le_bytes([bytes[0], bytes[1]]);
            let mhz = u32::from(raw & 0x7fff);
            if !(100..=2500).contains(&mhz) {
                valid = false;
                break;
            }
            *clock = mhz;
        }
        if valid {
            return Some(clocks);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    fn volt_fixture() -> [u8; 10 + 2 * 28] {
        let mut tbl = [0u8; 10 + 2 * 28];
        tbl[..10].copy_from_slice(&[0x10, 0x0a, 0x1c, 0x02, 0xff, 0xff, 0x01, 0xe0, 0x01, 0x00]);
        for (i, step) in [5_000u16, 6_250].into_iter().enumerate() {
            let e = 10 + i * 28;
            tbl[e] = 0x01;
            tbl[e + 24..e + 26].copy_from_slice(&step.to_le_bytes());
        }
        tbl
    }

    #[test]
    fn parses_volt_table_and_ignores_empty_power_tables() {
        let p20 = volt_fixture();
        let tables = VbiosTables::parse(&[], &[], &p20);
        assert_eq!(tables.volt_device_count, 2);
        assert_eq!(tables.pwr_device_count, 0);
        assert_eq!(tables.pwr_channel_count, 0);
        assert!(tables.has_volt());
        assert!(!tables.has_power());
        assert_eq!(tables.volt_devices[1].volt_step_uv, 6_250);
    }

    #[test]
    fn malformed_tables_contribute_nothing() {
        let tables = VbiosTables::parse(&[0u8; 3], &[0xff; 8], &[0u8; 4]);
        assert_eq!(tables.volt_device_count, 0);
        assert_eq!(tables.pwr_device_count, 0);
        assert_eq!(tables.pwr_channel_count, 0);
        assert!(!tables.has_volt());
        assert!(!tables.has_power());
    }

    /// P[10] at PROM `0x32f9c` and P[20] at `0x33a40` of the real
    /// 88.00.48.00.02 V100-PCIE-32GB image (sha256 `df2063e9...`).
    const P10_FIXTURE: [u8; 155] = [
        0x20, 0x08, 0x15, 0x07, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x05,
        0x00, 0x05, 0x00, 0x05, 0x07, 0x74, 0x00, 0x00, 0xcb, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        0x01, 0x01, 0x00, 0x00, 0x00, 0x05, 0x00, 0xff, 0x00, 0xff, 0x07, 0x74, 0x00, 0x00, 0xcb,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x05, 0x00, 0x00,
        0x00, 0x20, 0x4e, 0x00, 0x00, 0x00, 0x00, 0x98, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
        0x09, 0x01, 0x00, 0x00, 0x0f, 0x3f, 0x00, 0x00, 0x00, 0xff, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    const P20_FIXTURE: [u8; 122] = [
        0x10, 0x0a, 0x1c, 0x04, 0xff, 0xff, 0x01, 0xe0, 0x01, 0x00, 0x01, 0x00, 0x60, 0x0a, 0x60,
        0x0a, 0x60, 0x0a, 0xc8, 0x00, 0x13, 0x40, 0xff, 0xff, 0xff, 0x7f, 0x20, 0x00, 0x00, 0x00,
        0xe0, 0xff, 0xa0, 0xff, 0x88, 0x13, 0x00, 0x00, 0x01, 0x1c, 0xa0, 0x0a, 0xa0, 0x0a, 0xa0,
        0x0a, 0x64, 0x00, 0x13, 0x40, 0xff, 0xff, 0xff, 0x7f, 0x20, 0x00, 0x00, 0x00, 0xe0, 0xff,
        0x61, 0xff, 0x88, 0x13, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ];

    fn rom_image() -> [u8; 1024] {
        let mut image = [0u8; 1024];
        image[0x40..0x40 + P10_FIXTURE.len()].copy_from_slice(&P10_FIXTURE);
        image[0x200..0x200 + P20_FIXTURE.len()].copy_from_slice(&P20_FIXTURE);
        image
    }

    #[test]
    fn from_rom_finds_the_real_p10_and_p20_tables() {
        let tables = VbiosTables::from_rom(&rom_image());
        assert_eq!(tables.volt_device_count, 2);
        assert_eq!(tables.pwr_device_count, 4);
        assert_eq!(tables.pwr_channel_count, 0);
        assert!(tables.has_volt());
        assert!(!tables.has_power());
        assert_eq!(tables.volt_devices[0].volt_step_uv, 5_000);
        assert_eq!(tables.volt_devices[1].volt_step_uv, 5_000);
        assert_eq!(tables.pwr_devices[0].dev_type, 1);
        assert_eq!(tables.pwr_devices[3].dev_type, 2);
        assert_eq!(tables.pwr_devices[3].i2c_dev_idx, 9);
        assert_eq!(tables.pwr_devices[3].param0, 0x0f00_0001);
    }

    #[test]
    fn from_rom_without_tables_is_empty() {
        let tables = VbiosTables::from_rom(&[]);
        assert_eq!(tables.volt_device_count, 0);
        assert_eq!(tables.pwr_device_count, 0);
        assert_eq!(tables.pwr_channel_count, 0);
        assert!(!tables.has_volt());
        assert!(!tables.has_power());
    }

    #[test]
    fn from_rom_ignores_an_implausible_volt_table() {
        let mut image = rom_image();
        // A decoy tag 0x10 with a zero step must not beat the real table.
        image[0x300..0x33a].fill(0);
        image[0x300] = 0x10;
        image[0x301] = 10;
        image[0x302] = 28;
        image[0x303] = 1;
        image[0x30a] = 1;
        let tables = VbiosTables::from_rom(&image);
        assert_eq!(tables.volt_device_count, 2);
        assert_eq!(tables.volt_devices[0].volt_step_uv, 5_000);
    }

    fn clocks_fixture() -> [u8; 0x400] {
        // Performance at 0x40 with the real PCIe-32GB header values:
        // hs=10, entry=3, rows=4, sub=6x10, stride=63; last row max 345
        // (1380 MHz). P-State follows after the real 54-byte gap:
        // hs=18, entry=1, rows=10, sub=4x10, stride=41.
        let mut image = [0u8; 0x400];
        let q = 0x40usize;
        image[q..q + 6].copy_from_slice(&[0x50, 10, 3, 4, 6, 10]);
        let last = q + 10 + 3 * 63;
        image[last + 3 + 4..last + 3 + 6].copy_from_slice(&345u16.to_le_bytes());
        let p = last + 3 + 6 + 0x36;
        image[p..p + 6].copy_from_slice(&[0x20, 18, 1, 10, 4, 10]);
        for (index, mhz) in [1230u16, 1380, 1230, 1380].into_iter().enumerate() {
            let row = p + 18 + index * 41;
            let raw = if index % 2 == 0 { mhz | 0x8000 } else { mhz };
            image[row + 1..row + 3].copy_from_slice(&raw.to_le_bytes());
        }
        image
    }

    #[test]
    fn parses_the_real_performance_and_pstate_values() {
        let clocks = parse_clocks(&clocks_fixture()).expect("clocks must parse");
        assert_eq!(clocks.performance_max_mhz, 1380);
        assert_eq!(clocks.pstate_gpc_mhz, 1230);
        assert_eq!(clocks.pstate_xbar_mhz, 1380);
        assert_eq!(clocks.pstate_gpc_r1_mhz, 1230);
        assert_eq!(clocks.pstate_sys_mhz, 1380);
    }

    #[test]
    fn malformed_clocks_contribute_nothing() {
        assert_eq!(parse_clocks(&[]), None);
        assert_eq!(parse_clocks(&[0u8; 64]), None);
        let mut image = clocks_fixture();
        image[0x40 + 1] = 0; // header size 0
        assert_eq!(parse_clocks(&image), None);
    }

    #[test]
    #[ignore]
    fn parses_the_real_rom_when_nv_rs_vbios_rom_is_set() {
        let Ok(path) = std::env::var("NV_RS_VBIOS_ROM") else {
            return;
        };
        let image = std::fs::read(path).expect("rom");
        let clocks = parse_clocks(&image).expect("real ROM clocks");
        assert_eq!(clocks.performance_max_mhz, 1380);
        assert_eq!(clocks.pstate_gpc_mhz, 1230);
        assert_eq!(clocks.pstate_xbar_mhz, 1380);
        assert_eq!(clocks.pstate_gpc_r1_mhz, 1230);
        assert_eq!(clocks.pstate_sys_mhz, 1380);
    }

    #[test]
    fn p0_targets_match_the_pcie_vbios_entries() {
        use crate::gpu::gv100_p0_boost::{ndiv_to_khz, P0_SYS_NDIV, P0_XBAR_NDIV, STOCK_GPC_NDIV};
        let clocks = parse_clocks(&clocks_fixture()).expect("clocks must parse");
        assert_eq!(ndiv_to_khz(P0_XBAR_NDIV) / 1000, clocks.pstate_xbar_mhz);
        assert_eq!(ndiv_to_khz(P0_SYS_NDIV) / 1000, clocks.pstate_sys_mhz);
        assert_eq!(
            ndiv_to_khz(STOCK_GPC_NDIV) / 1000,
            clocks.performance_max_mhz
        );
    }
}
