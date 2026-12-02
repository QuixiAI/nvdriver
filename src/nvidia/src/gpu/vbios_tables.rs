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

    /// True when the board declares at least one VOLT device.
    pub const fn has_volt(&self) -> bool {
        self.volt_device_count != 0
    }

    /// True when the board declares at least one power device/channel pair.
    pub const fn has_power(&self) -> bool {
        self.pwr_device_count != 0 && self.pwr_channel_count != 0
    }
}

#[cfg(test)]
mod tests {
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
}
