//! The OBJVOLT object state the OEM builds before it posts the VOLT groups.
//!
//! `_nv060808rm` sets `obj+0x152 = 1` only after the constructors succeed;
//! `_nv060700rm` then posts the groups only when `+0x152` is set.
//!
//! 580.178.04 has **two surfaces per rail/policy group**, and the driver
//! currently writes only the primary one (`analysis/.../volt-init-rea.md`):
//!
//! | group | class | primary | secondary |
//! |---|---|---|---|
//! | DEVICE (`_nv060941rm`) | 0x13 | hdr 0x10, entry 0x40, fb 0x810 | - |
//! | RAIL (`_nv060968rm`) | 0x12 | hdr 0x20, entry 0x50, fb 0xa20 | hdr 0x10, entry 0x60, fb 0xc10 |
//! | POLICY (`_nv060945rm`) | 0x14 | hdr 0x10, entry 0x20, fb 0x410 | hdr 0x10, entry 0x60, fb 0xc10 |
//!
//! The primary constants match `pmu_volt` exactly. The secondary `0xc10`
//! surface has no writer yet; until it exists, the `+0x152` gate is not
//! satisfied and the VOLT path stays fail-closed.

use crate::gpu::pmu_volt::{self, parse_vbios_volt_devices, VbiosVoltDevice};

/// One constructor surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub class_id: u8,
    pub header_bytes: usize,
    pub entry_bytes: usize,
    pub fb_bytes: u32,
}

pub const DEVICE: Descriptor = Descriptor {
    class_id: 0x13,
    header_bytes: 0x10,
    entry_bytes: 0x40,
    fb_bytes: 0x810,
};

pub const RAIL_PRIMARY: Descriptor = Descriptor {
    class_id: 0x12,
    header_bytes: 0x20,
    entry_bytes: 0x50,
    fb_bytes: 0xa20,
};
pub const RAIL_SECONDARY: Descriptor = Descriptor {
    class_id: 0x12,
    header_bytes: 0x10,
    entry_bytes: 0x60,
    fb_bytes: 0xc10,
};

pub const POLICY_PRIMARY: Descriptor = Descriptor {
    class_id: 0x14,
    header_bytes: 0x10,
    entry_bytes: 0x20,
    fb_bytes: 0x410,
};
pub const POLICY_SECONDARY: Descriptor = Descriptor {
    class_id: 0x14,
    header_bytes: 0x10,
    entry_bytes: 0x60,
    fb_bytes: 0xc10,
};

/// The primary surfaces must agree with the existing entry writers.
pub fn primary_layouts_match() -> bool {
    DEVICE.entry_bytes == pmu_volt::VOLT_DEVICE_ENTRY_BYTES
        && RAIL_PRIMARY.header_bytes == pmu_volt::VOLT_RAIL_HDR_BYTES
        && RAIL_PRIMARY.entry_bytes == pmu_volt::VOLT_RAIL_ENTRY_BYTES
        && POLICY_PRIMARY.header_bytes == pmu_volt::VOLT_POLICY_HDR_BYTES
        && POLICY_PRIMARY.entry_bytes == pmu_volt::VOLT_POLICY_ENTRY_BYTES
}

/// The secondary `0x60`/`0xc10` surfaces have no writer yet.
pub fn secondary_implemented() -> bool {
    false
}

/// The constructor result. `constructed` is the `+0x152` gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjVoltState {
    pub vbios_devices: usize,
    pub primary_layouts_match: bool,
    pub secondary_implemented: bool,
    pub constructed: bool,
}

/// Evaluate the OBJVOLT state from a P[20] table. The gate requires at
/// least one active VOLT device, matching primary writers, and the
/// secondary `0xc10` writers.
pub fn evaluate(p20: &[u8]) -> ObjVoltState {
    let mut devices = [VbiosVoltDevice {
        index: 0,
        dev_type: 0,
        pwm_period_raw: 0,
        volt_step_uv: 0,
        min_uv: 0,
        max_uv: 0,
    }; 4];
    let vbios_devices = parse_vbios_volt_devices(p20, &mut devices);
    let primary_layouts_match = primary_layouts_match();
    let secondary_implemented = secondary_implemented();
    ObjVoltState {
        vbios_devices,
        primary_layouts_match,
        secondary_implemented,
        constructed: vbios_devices != 0 && primary_layouts_match && secondary_implemented,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p20_fixture() -> [u8; 10 + 2 * 28] {
        let mut table = [0u8; 10 + 2 * 28];
        table[..10].copy_from_slice(&[0x10, 0x0a, 0x1c, 0x02, 0xff, 0xff, 0x01, 0xe0, 0x01, 0x00]);
        for (index, step) in [5_000u16, 6_250].into_iter().enumerate() {
            let entry = 10 + index * 28;
            table[entry] = 0x01;
            table[entry + 24..entry + 26].copy_from_slice(&step.to_le_bytes());
        }
        table
    }

    #[test]
    fn descriptors_match_the_two_surface_layouts() {
        assert_eq!(
            (DEVICE.class_id, DEVICE.entry_bytes, DEVICE.fb_bytes),
            (0x13, 0x40, 0x810)
        );
        assert_eq!(
            (
                RAIL_PRIMARY.class_id,
                RAIL_PRIMARY.header_bytes,
                RAIL_PRIMARY.entry_bytes,
                RAIL_PRIMARY.fb_bytes
            ),
            (0x12, 0x20, 0x50, 0xa20)
        );
        assert_eq!(
            (
                RAIL_SECONDARY.header_bytes,
                RAIL_SECONDARY.entry_bytes,
                RAIL_SECONDARY.fb_bytes
            ),
            (0x10, 0x60, 0xc10)
        );
        assert_eq!(
            (
                POLICY_PRIMARY.class_id,
                POLICY_PRIMARY.header_bytes,
                POLICY_PRIMARY.entry_bytes,
                POLICY_PRIMARY.fb_bytes
            ),
            (0x14, 0x10, 0x20, 0x410)
        );
        assert_eq!(
            (
                POLICY_SECONDARY.header_bytes,
                POLICY_SECONDARY.entry_bytes,
                POLICY_SECONDARY.fb_bytes
            ),
            (0x10, 0x60, 0xc10)
        );
    }

    #[test]
    fn primaries_match_and_the_secondary_keeps_the_gate_closed() {
        assert!(primary_layouts_match());
        assert!(!secondary_implemented());
        let state = evaluate(&p20_fixture());
        assert_eq!(state.vbios_devices, 2);
        assert!(state.primary_layouts_match);
        assert!(!state.secondary_implemented);
        assert!(!state.constructed);
    }

    #[test]
    fn empty_vbios_is_not_constructed() {
        let state = evaluate(&[]);
        assert_eq!(state.vbios_devices, 0);
        assert!(!state.constructed);
    }
}
