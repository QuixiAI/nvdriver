//! GV100 PMU `RM_PMU_UNIT_VOLT` (`0x0e`) Level-3 HS dynamic voltage scaling.
//!
//! All unit IDs, RPC function IDs, super-surface offsets, and packed BOARDOBJGRP layouts
//! are recovered verbatim from proprietary 580.178.04 `nv-kernel.o_binary`:
//! - `RM_PMU_UNIT_VOLT = 0x0e`:
//!   - `BOARDOBJ_GRP_CMD` (`func = 0`, `_nv012207rm` `0x6ab1490`)
//!   - `VOLT_SET_VOLTAGE` (`func = 2`, `_nv060974rm` `0x6b35730`, `rpc_size = 0xd8`)
//!   - `VOLT_LOAD` (`func = 3`, `_nv060702rm` `0x6b46a30`, `rpc_size = 0x10`)
//!   - `VOLT_RAIL_GET_VOLTAGE` (`func = 4`, `_nv060955rm` `0x6b3b340`, `rpc_size = 0x18`)
//!   - `VOLT_SANITY_CHECK` (`func = 5`, `_nv060973rm` `0x6b35870`, `rpc_size = 0xd8`)
//! - Super-surface `CMD_SET` regions (GV100 `0x20_7a00`):
//!   - `VOLT_DEVICE` (`classId = 0x13`, `_nv060941rm` `0x6b3fb50`): `off=0x1e4b50, hdr=0x10, entry=0x40, fb=0x810`
//!   - `VOLT_RAIL` (`classId = 0x12`, `_nv060968rm` `0x6b3a6b0`): `off=0x1e5770, hdr=0x20, entry=0x50, fb=0xa20`
//!   - `VOLT_POLICY` (`classId = 0x14`, `_nv060945rm` `0x6b43c20`): `off=0x1e5360, hdr=0x10, entry=0x20, fb=0x410`
//! - Upload order (`_nv060700rm` `0x6b464a0` -> `_nv060702rm` `0x6b46a30`):
//!   1. `VOLT_DEVICE` (`classId = 0x13`)
//!   2. `VOLT_RAIL` (`classId = 0x12`)
//!   3. `VOLT_POLICY` (`classId = 0x14`)
//!   4. `VOLT_LOAD` (`unit = 0x0e, func = 3`)
use crate::gpu::pmu_pmgr::write_boardobjgrp_e32_header;

/// `RM_PMU_UNIT_VOLT` (`0x0e`).
pub const UNIT_VOLT: u8 = 0x0e;
pub const FUNC_BOARDOBJ_GRP_CMD: u8 = 0x00;
pub const FUNC_VOLT_SET_VOLTAGE: u8 = 0x02;
pub const FUNC_VOLT_LOAD: u8 = 0x03;
pub const FUNC_VOLT_RAIL_GET_VOLTAGE: u8 = 0x04;
pub const FUNC_VOLT_SANITY_CHECK: u8 = 0x05;

/// BOARDOBJGRP class IDs for `RM_PMU_UNIT_VOLT`.
pub const CLASS_VOLT_RAIL: u8 = 0x12;
pub const CLASS_VOLT_DEVICE: u8 = 0x13;
pub const CLASS_VOLT_POLICY: u8 = 0x14;

/// GV100 super-surface offsets & sizes (`CMD_SET`).
pub const SS_OFF_VOLT_DEVICE_SET: u32 = 0x001e_4b50;
pub const SS_SIZE_VOLT_DEVICE_SET: u32 = 0x0810;
pub const VOLT_DEVICE_HDR_BYTES: usize = 0x10;
pub const VOLT_DEVICE_ENTRY_BYTES: usize = 0x40;

pub const SS_OFF_VOLT_POLICY_SET: u32 = 0x001e_5360;
pub const SS_SIZE_VOLT_POLICY_SET: u32 = 0x0410;
pub const VOLT_POLICY_HDR_BYTES: usize = 0x10;
pub const VOLT_POLICY_ENTRY_BYTES: usize = 0x20;

pub const SS_OFF_VOLT_RAIL_SET: u32 = 0x001e_5770;
pub const SS_SIZE_VOLT_RAIL_SET: u32 = 0x0a20;
pub const VOLT_RAIL_HDR_BYTES: usize = 0x20;
pub const VOLT_RAIL_ENTRY_BYTES: usize = 0x50;

/// Exact RPC buffer sizes from 580.178.04.
pub const RPC_SIZE_BOARDOBJGRP_CMD: usize = 0x14;
pub const RPC_SIZE_VOLT_LOAD: usize = 0x10;
pub const RPC_SIZE_VOLT_RAIL_GET_VOLTAGE: usize = 0x18;
pub const RPC_SIZE_VOLT_SET_VOLTAGE: usize = 0xd8;

/// Strict silicon voltage safety limits (microvolts) for Tesla V100 (GV100).
///
/// `NV_THERM_VID0_PWM_1` (`0x20344`) is the only rail truth on a Level-3-locked
/// board. The VOLT_DEVICE entry programs `base = 300 mV`, `scale = 1 V` and the
/// live period, so the duty decodes to `300 mV + duty/period * 1 V`. At the
/// VBIOS boot duty `0x43` (67) and period 160 that is 718 750 uV (0.719 V),
/// which matches the upstream README's "~0.72 V". The old 830 000 constant was
/// a comment-only assumption and disagreed with the driver's own decode.
pub const BOOT_VID_DUTY: u32 = 67; // NV_THERM_VID0_PWM_1 = 0x43 at boot
pub const BOOT_VID_PERIOD: u32 = 160; // 0xa0, stock P0 PWM period

/// Decodes a GV100 VID0 PWM duty to the LOGIC rail voltage in microvolts.
#[inline]
pub const fn vid_duty_to_uv(duty: u32, period: u32) -> u32 {
    if period == 0 {
        return 0;
    }
    300_000 + duty * 1_000_000 / period
}

/// Decoded VBIOS boot voltage (`0x43` at period 160) = 718 750 uV.
pub const BOOT_VOLT_UV: u32 = vid_duty_to_uv(BOOT_VID_DUTY, BOOT_VID_PERIOD);
/// Never request below the boot point: the rail is already there.
pub const MIN_SAFE_VOLT_UV: u32 = BOOT_VOLT_UV;
pub const MAX_SAFE_VOLT_UV: u32 = 1_050_000; // 1.05 V hard compile-time ceiling
pub const MAX_VOLT_STEP_UV: u32 = 25_000; // 25 mV max step per RPC

/// `NV2080_CTRL_VOLT_VOLT_POLICY_CLIENT_PERF_CORE_VF_SEQ` (`0x01`).
pub const VOLT_CLIENT_PERF_CORE_VF_SEQ: u8 = 0x01;

/// Hard-clamps any requested microvolt target to `[MIN_SAFE_VOLT_UV, MAX_SAFE_VOLT_UV]`.
#[inline]
pub const fn clamp_safe_volt_uv(uv: u32) -> u32 {
    if uv < MIN_SAFE_VOLT_UV {
        MIN_SAFE_VOLT_UV
    } else if uv > MAX_SAFE_VOLT_UV {
        MAX_SAFE_VOLT_UV
    } else {
        uv
    }
}

/// Stock GV100 V/F duty for a given GPC NDIV, anchored on live 580.178.04 points:
/// `NDIV 173 -> duty 68 (0x44)`, `NDIV 179 -> duty 72 (0x48)`, slope `+2/3` duty
/// per NDIV. `NDIV 172 -> 67 (0x43)`, `184 -> 75 (0x4b)`, `190 -> 79 (0x4f)`.
#[inline]
pub const fn stock_vid_duty_for_ndiv(ndiv: u16) -> u32 {
    if ndiv <= 172 {
        return BOOT_VID_DUTY;
    }
    BOOT_VID_DUTY + ((ndiv as u32 - 172) * 2 + 1) / 3
}

/// Calibrated GV100 (Tesla V100) target LOGIC rail voltage (uV) for a given GPC NDIV.
///
/// Derived from the stock V/F duty curve above, decoded through the same
/// `vid_duty_to_uv` law the VOLT_DEVICE entry programs:
/// - `NDIV 172 (1290.0 MHz)` -> 718 750 uV (boot)
/// - `NDIV 184 (1380.0 MHz)` -> 768 750 uV
/// - `NDIV 190 (1425.0 MHz)` -> 793 750 uV
/// - `NDIV 204 (1530.0 MHz)` -> 850 000 uV
#[inline]
pub const fn target_volt_uv_for_ndiv(ndiv: u16) -> u32 {
    clamp_safe_volt_uv(vid_duty_to_uv(
        stock_vid_duty_for_ndiv(ndiv),
        BOOT_VID_PERIOD,
    ))
}

/// Computes the next safe voltage step from `current_uv` toward `target_uv` (`<= 25 mV` delta).
#[inline]
pub const fn next_volt_step_uv(current_uv: u32, target_uv: u32) -> u32 {
    let clamped_target = clamp_safe_volt_uv(target_uv);
    if current_uv < clamped_target {
        let next = current_uv.saturating_add(MAX_VOLT_STEP_UV);
        if next > clamped_target {
            clamped_target
        } else {
            next
        }
    } else if current_uv > clamped_target {
        let next = current_uv.saturating_sub(MAX_VOLT_STEP_UV);
        if next < clamped_target {
            clamped_target
        } else {
            next
        }
    } else {
        clamped_target
    }
}

/// Parsed VBIOS `BIT 'P'` `P[20]` `VOLT_DEVICE` entry (v1.0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VbiosVoltDevice {
    pub index: u8,
    pub dev_type: u8,
    pub pwm_period_raw: u32,
    pub volt_step_uv: u32,
    pub min_uv: u32,
    pub max_uv: u32,
}

/// Parses active `VOLT_DEVICE` entries from VBIOS `BIT 'P'` `P[20]` (v1.0, `esz = 28`).
pub fn parse_vbios_volt_devices(table: &[u8], out: &mut [VbiosVoltDevice; 4]) -> usize {
    if table.len() < 4 || (table[0] & 0xf0) != 0x10 {
        return 0;
    }
    let hsz = usize::from(table[1]);
    let esz = usize::from(table[2]);
    let ecnt = usize::from(table[3]);
    if esz < 24 || hsz > table.len() {
        return 0;
    }
    let mut n = 0usize;
    for idx in 0..ecnt.min(32) {
        let Some(off) = idx.checked_mul(esz).and_then(|d| hsz.checked_add(d)) else {
            break;
        };
        let Some(end) = off.checked_add(esz) else {
            break;
        };
        let Some(e) = table.get(off..end) else {
            break;
        };
        let dev_type = e[0];
        if dev_type == 0 || dev_type == 0xff {
            continue;
        }
        if n >= out.len() {
            break;
        }
        // On GV100 P[20] (28-byte entry): step_uv is at +24..+26 (`0x1388` = 5,000 uV).
        let step_uv = if esz >= 26 {
            u32::from(u16::from_le_bytes([e[24], e[25]]))
        } else {
            5_000
        };
        out[n] = VbiosVoltDevice {
            index: idx as u8,
            dev_type,
            pwm_period_raw: 0x00a0,
            volt_step_uv: if step_uv == 0 { 5_000 } else { step_uv },
            min_uv: MIN_SAFE_VOLT_UV,
            max_uv: MAX_SAFE_VOLT_UV,
        };
        n += 1;
    }
    n
}

/// Serializes the minimal GV100 `VOLT_DEVICE` BOARDOBJGRP header (`0x10` bytes) for PWM VID0.
pub fn write_volt_device_grp_hdr(buf: &mut [u8; VOLT_DEVICE_HDR_BYTES], obj_mask: u32) {
    let zero = core::hint::black_box(0u8);
    for b in buf.iter_mut() {
        *b = core::hint::black_box(zero);
    }
    let slots = (32 - obj_mask.leading_zeros()) as u8;
    write_boardobjgrp_e32_header(buf, CLASS_VOLT_DEVICE, slots, obj_mask);
}

/// The active V/F entry (`BIT 'P'` P[27], `2b1w5d`) that fills the VBIOS
/// object fields `+0x872..+0x91c` (`_nv000275rm`, PROM `0x588b` on
/// 88.00.48.00.02). `_nv060673rm`/`_nv016574rm` copy those fields into the
/// PWM device entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VbiosVoltConfig {
    pub min_uv: u32,
    pub max_uv: u32,
    pub delay: u32,
    pub source: u8,
    pub step_uv: u32,
    pub offset_low: u8,
    pub span_uv: u32,
    pub sign: u8,
    pub ramp0: u32,
    pub ramp1: u32,
    pub tail: u8,
}

impl VbiosVoltConfig {
    /// The single active entry of the V100-PCIE-32GB 88.00.48.00.02 V/F table
    /// (PROM `0x588b`: `02 00 80 00 b8 4c 0a ff e0 93 04 00 20 d6 13 00`).
    pub const fn gv100_v100_pcie() -> Self {
        Self {
            min_uv: 300_000,
            max_uv: 1_300_000,
            delay: 128,
            source: 184,
            step_uv: 10_000,
            offset_low: 0xe0,
            span_uv: 1_000_000,
            sign: 1,
            ramp0: 0x0403_0201,
            ramp1: 0x0007_0605,
            tail: 0,
        }
    }

    /// Parse the first active entry of a P[27] table (header
    /// `tag/header_size/entry_size/count`, 24-byte `2b1w5d` entries).
    pub fn parse_vbios(table: &[u8]) -> Option<Self> {
        if table.len() < 4 {
            return None;
        }
        let header = usize::from(table[1]);
        let entry_size = usize::from(table[2]);
        let count = usize::from(table[3]);
        if entry_size < 24 || header > table.len() || count == 0 {
            return None;
        }
        for index in 0..count {
            let offset = header.checked_add(index.checked_mul(entry_size)?)?;
            let entry = table.get(offset..offset.checked_add(entry_size)?)?;
            if !(1..=5).contains(&entry[0]) {
                continue;
            }
            let d0 = u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
            let d1 = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]);
            let d2 = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]);
            let d3 = u32::from_le_bytes([entry[16], entry[17], entry[18], entry[19]]);
            let d4 = u32::from_le_bytes([entry[20], entry[21], entry[22], entry[23]]);
            let base = pack24(d3);
            let span = pack24(d4);
            return Some(Self {
                min_uv: d1 & 0x00ff_ffff,
                max_uv: d2 & 0x00ff_ffff,
                delay: u32::from(u16::from_le_bytes([entry[2], entry[3]])),
                source: (d0 & 0xff) as u8,
                step_uv: 10_000,
                offset_low: (base & 0xff) as u8,
                span_uv: span,
                // `pack24` never sets bit 31, so the OEM's sign is 1 for any
                // non-zero span and 0 for zero.
                sign: if span == 0 { 0 } else { 1 },
                ramp0: 0x0403_0201,
                ramp1: 0x0007_0605,
                tail: 0,
            });
        }
        None
    }
}

/// `_nv000275rm`'s 23-bit field: `(((x << 10) as i32 >> 31) << 22) | (x & 0xffffff)`.
const fn pack24(value: u32) -> u32 {
    let sign = ((value << 10) as i32 >> 31) as u32;
    (sign << 22) | (value & 0x00ff_ffff)
}

/// Serializes GV100 `RM_PMU_VOLT_VOLT_DEVICE_PWM_BOARDOBJ_SET` (`0x40` bytes,
/// `_nv060673rm` + `_nv016574rm`; the offsets are their dword/byte copies).
pub fn write_volt_device_pwm_entry(
    buf: &mut [u8; VOLT_DEVICE_ENTRY_BYTES],
    config: &VbiosVoltConfig,
) {
    let zero = core::hint::black_box(0u8);
    for b in buf.iter_mut() {
        *b = core::hint::black_box(zero);
    }
    // The VBIOS P[27] entry this writer serializes begins `02 00 80 00 ...`
    // and `_nv018078rm` copies the object's super.type from the VBIOS, not a
    // 0x03 constant. The PMU handler at 0x25d80 continues only when this byte
    // is 2 (it executes `exit` otherwise).
    buf[0x00] = 0x02; // super.type = VOLT_DEVICE_TYPE_PWM (VBIOS byte)
    buf[0x01] = 0x01; // VBIOS[0x00]
    buf[0x02] = 0x01; // VBIOS[0x58]
    buf[0x03] = 0xff; // VBIOS[0x59] = d0 >> 24
    buf[0x04] = 0x01; // VBIOS[0x872]
    let fields = [
        (0x08usize, config.min_uv),
        (0x0c, config.max_uv),
        (0x10, config.delay),
        (0x14, u32::from(config.source)),
        (0x18, config.step_uv),
        (0x20, config.span_uv),
        (0x28, config.ramp0),
        (0x2c, config.ramp1),
    ];
    for (offset, value) in fields {
        let bytes = value.to_le_bytes();
        for j in 0..4 {
            buf[offset + j] = core::hint::black_box(bytes[j]);
        }
    }
    buf[0x1c] = config.offset_low; // VBIOS[0x908] byte
    buf[0x24] = config.sign; // VBIOS[0x910]
    buf[0x30] = config.tail; // VBIOS[0x91c]
}

/// Serializes the GV100 `VOLT_RAIL` BOARDOBJGRP header (`0x20` bytes, `_nv060777rm` `0x6b3c750`).
pub fn write_volt_rail_grp_hdr(
    buf: &mut [u8; VOLT_RAIL_HDR_BYTES],
    obj_mask: u32,
    volt_domain_hal: u8,
) {
    let zero = core::hint::black_box(0u8);
    for b in buf.iter_mut() {
        *b = core::hint::black_box(zero);
    }
    let slots = (32 - obj_mask.leading_zeros()) as u8;
    write_boardobjgrp_e32_header(buf, CLASS_VOLT_RAIL, slots, obj_mask);
    buf[0x0c] = volt_domain_hal;
    let m = obj_mask.to_le_bytes();
    for j in 0..4 {
        buf[0x10 + j] = core::hint::black_box(m[j]);
    }
}

/// Serializes GV100 `RM_PMU_VOLT_VOLT_RAIL_BOARDOBJ_SET` (`0x50` bytes,
/// `_nv060766rm` + `_nv060764rm`) for rail 0 (`LOGIC`).
pub fn write_volt_rail_logic_entry(buf: &mut [u8; VOLT_RAIL_ENTRY_BYTES], boot_uv: u32) {
    let zero = core::hint::black_box(0u8);
    for b in buf.iter_mut() {
        *b = core::hint::black_box(zero);
    }
    buf[0x00] = 0x01; // super.type = VOLT_RAIL_3X
    let boot_b = boot_uv.to_le_bytes();
    let mask_b = 1u32.to_le_bytes();
    for j in 0..4 {
        buf[0x04 + j] = core::hint::black_box(boot_b[j]);
        buf[0x1c + j] = core::hint::black_box(mask_b[j]);
        buf[0x28 + j] = core::hint::black_box(boot_b[j]);
    }
    // Unused VFE / PWR equation indices = 0xffff / 0xff (INVALID).
    for off in [0x08usize, 0x0a, 0x0c, 0x12, 0x14, 0x18, 0x40] {
        buf[off] = 0xff;
        buf[off + 1] = 0xff;
    }
    buf[0x0e] = 0x00; // voltDevIdxDefault = 0
    buf[0x0f] = 0xff; // voltDevIdxIpcVmin = INVALID
    buf[0x10] = 0x00; // voltDevIdxBoot = 0
    buf[0x16] = 0xff; // pwrEquIdx = INVALID
    buf[0x1a] = 0xff; // leakagePwrEquIdx = INVALID
    buf[0x32] = 0x01; // voltDomain = LOGIC
    buf[0x33] = 0x00; // voltDevIdx = 0
    buf[0x42] = 0xff; // unused
}

/// Serializes the GV100 `VOLT_POLICY` BOARDOBJGRP header (`0x10` bytes, `_nv016606rm`).
pub fn write_volt_policy_grp_hdr(
    buf: &mut [u8; VOLT_POLICY_HDR_BYTES],
    obj_mask: u32,
    perf_core_vf_seq_policy_idx: u8,
) {
    let zero = core::hint::black_box(0u8);
    for b in buf.iter_mut() {
        *b = core::hint::black_box(zero);
    }
    let slots = (32 - obj_mask.leading_zeros()) as u8;
    write_boardobjgrp_e32_header(buf, CLASS_VOLT_POLICY, slots, obj_mask);
    buf[0x0c] = perf_core_vf_seq_policy_idx;
}

/// Serializes GV100 `RM_PMU_VOLT_VOLT_POLICY_SINGLE_RAIL_BOARDOBJ_SET` (`0x20` bytes,
/// `_nv060720rm` + `_nv060718rm`).
pub fn write_volt_policy_single_rail_entry(buf: &mut [u8; VOLT_POLICY_ENTRY_BYTES], rail_idx: u8) {
    let zero = core::hint::black_box(0u8);
    for b in buf.iter_mut() {
        *b = core::hint::black_box(zero);
    }
    buf[0x00] = 0x01; // super.type = VOLT_POLICY_TYPE_SINGLE_RAIL
    buf[0x01] = 0x01; // type = VOLT_POLICY_TYPE_SINGLE_RAIL
    buf[0x04] = rail_idx;
}

/// Builds a `RM_PMU_UNIT_VOLT` `BOARDOBJ_GRP_CMD` RPC (`_nv012207rm`, `0x14` bytes).
pub fn build_volt_boardobjgrp_set_rpc(class_id: u8) -> [u8; RPC_SIZE_BOARDOBJGRP_CMD] {
    let mut rpc = [0u8; RPC_SIZE_BOARDOBJGRP_CMD];
    rpc[0] = 0x00;
    rpc[1] = UNIT_VOLT;
    rpc[2] = FUNC_BOARDOBJ_GRP_CMD;
    rpc[0x10] = class_id;
    rpc[0x11] = 0x00; // bCopyOut = false (CMD_SET)
    rpc
}

/// Builds a `RM_PMU_RPC_ID_VOLT_LOAD` RPC (`_nv060702rm` `0x6b46a30`, `0x10` bytes).
pub fn build_volt_load_rpc() -> [u8; RPC_SIZE_VOLT_LOAD] {
    let mut rpc = [0u8; RPC_SIZE_VOLT_LOAD];
    rpc[0] = 0x00;
    rpc[1] = UNIT_VOLT;
    rpc[2] = FUNC_VOLT_LOAD;
    rpc
}

/// Builds a `RM_PMU_RPC_ID_VOLT_VOLT_RAIL_GET_VOLTAGE` RPC (`_nv060955rm` `0x6b3b340`, `0x18` bytes).
pub fn build_volt_rail_get_voltage_rpc(rail_idx: u8) -> [u8; RPC_SIZE_VOLT_RAIL_GET_VOLTAGE] {
    let mut rpc = [0u8; RPC_SIZE_VOLT_RAIL_GET_VOLTAGE];
    rpc[0] = 0x00;
    rpc[1] = UNIT_VOLT;
    rpc[2] = FUNC_VOLT_RAIL_GET_VOLTAGE;
    rpc[0x14] = rail_idx;
    rpc
}

/// Extracts `voltageuV` from a completed `VOLT_RAIL_GET_VOLTAGE` RPC reply (`+0x10`).
pub fn parse_volt_rail_get_voltage_reply(rpc: &[u8; RPC_SIZE_VOLT_RAIL_GET_VOLTAGE]) -> u32 {
    u32::from_le_bytes([rpc[0x10], rpc[0x11], rpc[0x12], rpc[0x13]])
}

/// Initializes a `RM_PMU_RPC_ID_VOLT_VOLT_SET_VOLTAGE` RPC (`_nv060974rm` `0x6b35730`, `0xd8` bytes)
/// targeting a single rail (`rail_idx = 0` for `LOGIC`) with strict safety clamping.
pub fn init_volt_set_voltage_rpc(
    rpc: &mut [u8; RPC_SIZE_VOLT_SET_VOLTAGE],
    client_id: u8,
    rail_idx: u8,
    target_uv: u32,
) {
    let zero = core::hint::black_box(0u8);
    for b in rpc.iter_mut() {
        *b = core::hint::black_box(zero);
    }
    let clamped_uv = clamp_safe_volt_uv(target_uv);
    let uv = clamped_uv.to_le_bytes();
    rpc[1] = UNIT_VOLT;
    rpc[2] = FUNC_VOLT_SET_VOLTAGE;
    rpc[0x10] = client_id;
    rpc[0x14] = 1;
    rpc[0x18] = rail_idx;
    for j in 0..4 {
        rpc[0x1c + j] = core::hint::black_box(uv[j]);
        rpc[0x20 + j] = core::hint::black_box(uv[j]);
    }
}

/// VBIOS `BIT 'P'` (`0x50`) Performance Table pointers parsed from a GPU's VBIOS ROM
/// (`_nv060700rm` / `_nv016598rm`, `GPU_PREREQ` 6/7 V/F init).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BitPerfTables {
    pub pstate_ptr: u32,
    pub vfe_var_ptr: u32,
    pub vfe_equ_ptr: u32,
    pub volt_rail_ptr: u32,
    pub volt_device_ptr: u32,
    pub volt_policy_ptr: u32,
    pub clk_domain_ptr: u32,
    pub clk_prog_ptr: u32,
    pub clk_vf_point_ptr: u32,
}

impl BitPerfTables {
    /// Parses a VBIOS `BIT 'P'` (`0x50`) token payload (v2, >= 0x64 bytes) to extract
    /// the ROM offsets of the VOLT, VFE, and CLK BOARDOBJGRP tables.
    pub fn parse_bit_p_token(token: &[u8]) -> Option<Self> {
        if token.len() < 0x5c {
            return None;
        }
        let rd32 = |off: usize| -> u32 {
            if off + 4 <= token.len() {
                u32::from_le_bytes([token[off], token[off + 1], token[off + 2], token[off + 3]])
            } else {
                0
            }
        };
        Some(Self {
            pstate_ptr: rd32(0x00),
            vfe_var_ptr: rd32(0x40),
            vfe_equ_ptr: rd32(0x44),
            volt_rail_ptr: rd32(0x4c),
            volt_device_ptr: rd32(0x50),
            volt_policy_ptr: rd32(0x54),
            clk_domain_ptr: rd32(0x28),
            clk_prog_ptr: rd32(0x2c),
            clk_vf_point_ptr: rd32(0x30),
        })
    }
}

/// Ordered PMU `BOARDOBJGRP` + `LOAD` RPC initialization steps matching 580.178.04
/// `_nv060700rm` & `_nv016598rm` (`GPU_PREREQ` 6/7) for safe all-bin GV100 V/F boost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VfInitStep {
    pub unit_id: u8,
    pub func_id: u8,
    pub class_id: u8,
}

/// Exact 580.178.04 PMU V/F BOARDOBJGRP + LOAD sequence (`VFE -> THERM -> VOLT -> CLK -> PERF`).
pub const GV100_VF_INIT_SEQUENCE: [VfInitStep; 10] = [
    VfInitStep {
        unit_id: 0x0b,
        func_id: 0x00,
        class_id: 0x01,
    }, // PERF VFE_VAR
    VfInitStep {
        unit_id: 0x0b,
        func_id: 0x00,
        class_id: 0x02,
    }, // PERF VFE_EQU
    VfInitStep {
        unit_id: 0x08,
        func_id: 0x00,
        class_id: 0x01,
    }, // THERM_DEVICE
    VfInitStep {
        unit_id: UNIT_VOLT,
        func_id: FUNC_BOARDOBJ_GRP_CMD,
        class_id: CLASS_VOLT_DEVICE,
    },
    VfInitStep {
        unit_id: UNIT_VOLT,
        func_id: FUNC_BOARDOBJ_GRP_CMD,
        class_id: CLASS_VOLT_RAIL,
    },
    VfInitStep {
        unit_id: UNIT_VOLT,
        func_id: FUNC_BOARDOBJ_GRP_CMD,
        class_id: CLASS_VOLT_POLICY,
    },
    VfInitStep {
        unit_id: UNIT_VOLT,
        func_id: FUNC_VOLT_LOAD,
        class_id: 0,
    },
    VfInitStep {
        unit_id: 0x0c,
        func_id: 0x00,
        class_id: 0x01,
    }, // CLK_DOMAIN
    VfInitStep {
        unit_id: 0x0c,
        func_id: 0x00,
        class_id: 0x02,
    }, // CLK_PROG
    VfInitStep {
        unit_id: 0x0c,
        func_id: 0x00,
        class_id: 0x03,
    }, // CLK_VF_POINT
];

/// The frequency at which the PMU evaluates the VFE voltage curve.
///
/// `xmm2333/Tesla-v100-vbios-research/docs/notes.md` §4: the PMU looks the
/// curve up at `target - A0 + |VFE offset|`, where `A0` is the factory
/// clock offset (s32 kHz, 0 on this board) and the VFE offset is the
/// constant-MHz equation linked from GPC root 9. A positive A0 shifts the
/// lookup down (undervolt at the same clock); the offset compensates.
#[inline]
pub const fn vfe_lookup_mhz(target_mhz: u32, a0_mhz: i32, vfe_offset_mhz: i32) -> u32 {
    let shifted = target_mhz as i64 - a0_mhz as i64 + (vfe_offset_mhz as i64).abs();
    if shifted < 0 {
        0
    } else if shifted > u32::MAX as i64 {
        u32::MAX
    } else {
        shifted as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voltage_clamps_and_vf_curve_are_safe() {
        assert_eq!(clamp_safe_volt_uv(500_000), MIN_SAFE_VOLT_UV);
        assert_eq!(clamp_safe_volt_uv(1_500_000), MAX_SAFE_VOLT_UV);
        assert_eq!(MIN_SAFE_VOLT_UV, BOOT_VOLT_UV);
        assert_eq!(vid_duty_to_uv(67, 160), 718_750);
        assert_eq!(stock_vid_duty_for_ndiv(173), 68);
        assert_eq!(stock_vid_duty_for_ndiv(179), 72);
        assert_eq!(target_volt_uv_for_ndiv(172), 718_750);
        assert_eq!(target_volt_uv_for_ndiv(184), 768_750);
        assert_eq!(target_volt_uv_for_ndiv(190), 793_750);
        assert_eq!(target_volt_uv_for_ndiv(204), 850_000);
        assert!(target_volt_uv_for_ndiv(250) <= MAX_SAFE_VOLT_UV);
    }

    #[test]
    fn voltage_stepping_respects_25mv_cap() {
        let mut cur = BOOT_VOLT_UV;
        let target = target_volt_uv_for_ndiv(190);
        let mut steps = 0;
        while cur != target {
            let next = next_volt_step_uv(cur, target);
            assert!(next - cur <= MAX_VOLT_STEP_UV);
            cur = next;
            steps += 1;
        }
        assert_eq!(steps, 3); // 718.75 -> 743.75 -> 768.75 -> 793.75 mV
    }

    #[test]
    fn parses_live_v100_sxm2_volt_device_fixture() {
        // Exact header + 2 active entries from 0000:1a:00.0 PROM 0x348a8 (BIT P[20]).
        let mut tbl = [0u8; 10 + 4 * 28];
        tbl[..10].copy_from_slice(&[0x10, 0x0a, 0x1c, 0x04, 0xff, 0xff, 0x01, 0xe0, 0x01, 0x00]);
        let e0 = 10;
        tbl[e0] = 0x01;
        tbl[e0 + 24..e0 + 26].copy_from_slice(&5_000u16.to_le_bytes());
        let e1 = 10 + 28;
        tbl[e1] = 0x01;
        tbl[e1 + 24..e1 + 26].copy_from_slice(&5_000u16.to_le_bytes());

        let mut out = [VbiosVoltDevice {
            index: 0,
            dev_type: 0,
            pwm_period_raw: 0,
            volt_step_uv: 0,
            min_uv: 0,
            max_uv: 0,
        }; 4];
        let n = parse_vbios_volt_devices(&tbl, &mut out);
        assert_eq!(n, 2);
        assert_eq!(out[0].volt_step_uv, 5_000);
        assert_eq!(out[1].index, 1);
    }

    #[test]
    fn parses_active_volt_devices_past_disabled_leading_slots() {
        // 8 slots: slots 0..4 disabled (0x00/0xff), slots 4 and 6 active.
        let mut tbl = [0u8; 10 + 8 * 28];
        tbl[..10].copy_from_slice(&[0x10, 0x0a, 0x1c, 0x08, 0xff, 0xff, 0x01, 0xe0, 0x01, 0x00]);
        for i in 0..4 {
            tbl[10 + i * 28] = if i % 2 == 0 { 0x00 } else { 0xff };
        }
        let e4 = 10 + 4 * 28;
        tbl[e4] = 0x03;
        tbl[e4 + 24..e4 + 26].copy_from_slice(&6_250u16.to_le_bytes());
        let e6 = 10 + 6 * 28;
        tbl[e6] = 0x01;
        tbl[e6 + 24..e6 + 26].copy_from_slice(&5_000u16.to_le_bytes());

        let mut out = [VbiosVoltDevice {
            index: 0,
            dev_type: 0,
            pwm_period_raw: 0,
            volt_step_uv: 0,
            min_uv: 0,
            max_uv: 0,
        }; 4];
        let n = parse_vbios_volt_devices(&tbl, &mut out);
        assert_eq!(n, 2);
        assert_eq!(out[0].index, 4);
        assert_eq!(out[0].dev_type, 0x03);
        assert_eq!(out[0].volt_step_uv, 6_250);
        assert_eq!(out[1].index, 6);
        assert_eq!(out[1].dev_type, 0x01);
    }

    #[test]
    fn parses_the_board_vf_entry() {
        // PROM 0x588b: header 10 04 18 01, first active entry of the real
        // 88.00.48.00.02 V100-PCIE-32GB P[27] table.
        let mut table = [0u8; 4 + 24];
        table[..4].copy_from_slice(&[0x10, 0x04, 0x18, 0x01]);
        table[4..].copy_from_slice(&[
            0x02, 0x00, 0x80, 0x00, 0xb8, 0x4c, 0x0a, 0xff, 0xe0, 0x93, 0x04, 0x00, 0x20, 0xd6,
            0x13, 0x00, 0xe0, 0x93, 0x04, 0x01, 0x40, 0x42, 0x0f, 0x00,
        ]);
        let config = VbiosVoltConfig::parse_vbios(&table).expect("active entry");
        assert_eq!(config, VbiosVoltConfig::gv100_v100_pcie());
        assert_eq!(config.min_uv, 300_000);
        assert_eq!(config.max_uv, 1_300_000);
        assert_eq!(config.source, 184);
        assert_eq!(config.span_uv, 1_000_000);
        assert_eq!(config.offset_low, 0xe0);
    }

    #[test]
    fn volt_device_entry_matches_the_board_vf_table() {
        let mut entry = [0u8; VOLT_DEVICE_ENTRY_BYTES];
        write_volt_device_pwm_entry(&mut entry, &VbiosVoltConfig::gv100_v100_pcie());
        assert_eq!(entry[0..5], [0x02, 0x01, 0x01, 0xff, 0x01]);
        assert_eq!(
            u32::from_le_bytes(entry[0x08..0x0c].try_into().unwrap()),
            300_000
        );
        assert_eq!(
            u32::from_le_bytes(entry[0x0c..0x10].try_into().unwrap()),
            1_300_000
        );
        assert_eq!(
            u32::from_le_bytes(entry[0x10..0x14].try_into().unwrap()),
            128
        );
        assert_eq!(
            u32::from_le_bytes(entry[0x14..0x18].try_into().unwrap()),
            184
        );
        assert_eq!(
            u32::from_le_bytes(entry[0x18..0x1c].try_into().unwrap()),
            10_000
        );
        assert_eq!(entry[0x1c], 0xe0);
        assert_eq!(
            u32::from_le_bytes(entry[0x20..0x24].try_into().unwrap()),
            1_000_000
        );
        assert_eq!(entry[0x24], 1);
        assert_eq!(
            u32::from_le_bytes(entry[0x28..0x2c].try_into().unwrap()),
            0x0403_0201
        );
        assert_eq!(
            u32::from_le_bytes(entry[0x2c..0x30].try_into().unwrap()),
            0x0007_0605
        );
        assert_eq!(entry[0x30], 0);
    }

    #[test]
    fn volt_set_voltage_rpc_matches_580_178_04_layout() {
        let mut rpc = [0u8; RPC_SIZE_VOLT_SET_VOLTAGE];
        init_volt_set_voltage_rpc(&mut rpc, VOLT_CLIENT_PERF_CORE_VF_SEQ, 0, 793_750);
        assert_eq!(rpc[1], UNIT_VOLT);
        assert_eq!(rpc[2], FUNC_VOLT_SET_VOLTAGE);
        assert_eq!(rpc[0x10], VOLT_CLIENT_PERF_CORE_VF_SEQ);
        assert_eq!(u32::from_le_bytes(rpc[0x14..0x18].try_into().unwrap()), 1);
        assert_eq!(rpc[0x18], 0);
        assert_eq!(
            u32::from_le_bytes(rpc[0x1c..0x20].try_into().unwrap()),
            793_750
        );
        // Verify overvolt request is hard-clamped to 1.05 V.
        init_volt_set_voltage_rpc(&mut rpc, VOLT_CLIENT_PERF_CORE_VF_SEQ, 0, 1_400_000);
        assert_eq!(
            u32::from_le_bytes(rpc[0x1c..0x20].try_into().unwrap()),
            MAX_SAFE_VOLT_UV
        );
    }

    #[test]
    fn bit_p_perf_table_parser_and_vf_init_sequence_match_580_rea() {
        let mut token = [0u8; 0x64];
        token[0x28..0x2c].copy_from_slice(&0x1000u32.to_le_bytes());
        token[0x40..0x44].copy_from_slice(&0x2000u32.to_le_bytes());
        token[0x4c..0x50].copy_from_slice(&0x3000u32.to_le_bytes());
        token[0x50..0x54].copy_from_slice(&0x3100u32.to_le_bytes());
        token[0x54..0x58].copy_from_slice(&0x3200u32.to_le_bytes());
        let parsed = BitPerfTables::parse_bit_p_token(&token).unwrap();
        assert_eq!(parsed.clk_domain_ptr, 0x1000);
        assert_eq!(parsed.vfe_var_ptr, 0x2000);
        assert_eq!(parsed.volt_rail_ptr, 0x3000);
        assert_eq!(parsed.volt_device_ptr, 0x3100);
        assert_eq!(parsed.volt_policy_ptr, 0x3200);
        assert_eq!(GV100_VF_INIT_SEQUENCE.len(), 10);
        assert_eq!(GV100_VF_INIT_SEQUENCE[6].func_id, FUNC_VOLT_LOAD);
    }

    #[test]
    fn vfe_lookup_applies_the_a0_and_offset_formula() {
        // A0 = 0, offset = 0 on this board: lookup = target.
        assert_eq!(vfe_lookup_mhz(1380, 0, 0), 1380);
        // A0 shifts the lookup down; the VFE offset compensates.
        assert_eq!(vfe_lookup_mhz(1380, 100, -150), 1430);
        assert_eq!(vfe_lookup_mhz(1380, 100, 150), 1430);
        assert_eq!(vfe_lookup_mhz(100, 200, 0), 0);
    }
}
