//! GP100 (Tesla P100) PMU RTOS, stage 3 step 3.4: the first operating point, as NVIDIA's 580
//! driver sends it to its PMU firmware (stock #128..#131 of the second recording, report 18f),
//! in three sub-steps that each start from step 9 (`gp100_replay`):
//! - a: the prerequisites that move nothing. The firmware's clock counters (CLK function 9,
//!   per domain, as `nvidia-smi -q` reads them), both rails read back (VOLT_RAIL_GET_VOLTAGE),
//!   the frequency controllers off (CLK_LOAD feature 3 action 0, stock #128's bytes), both
//!   rails again;
//! - b: a, then one operating point at today's voltages: VOLT_POLICY_SANITY_CHECK, CLK set,
//!   VOLT_SET_VOLTAGE (stock #129, #130, #131), each rail's target and floor the step 9
//!   read-back (#21, #22), the clocks stock's own first point (`FIRST_POINT_KHZ`); then a
//!   dwell, the 0x1000 and 0x8000 counters once more (information only) and both rails;
//! - c: b, then the same point with both targets one 6.25 mV step up (floors and clocks
//!   unchanged), a dwell, the two counters and both rails, then the point back down in stock's
//!   descending order (sanity check, voltage, clocks; stock #159..#161), a dwell, the two
//!   counters and both rails.
//!
//! The frequency controllers stay off: in the recording every triplet runs between an action
//! 0 and an action 2, and every regulator step the firmware takes on its own comes 100 ms or
//! more after an action 2 (report 18f), so none is expected here.
//!
//! Layouts (from the recording; the 216-byte RPCs match nvgpu's `nv_pmu_volt_policy_voltage_data`
//! and `nv_pmu_clk_vf_change_inject` shapes: a client or count byte, then fixed-size lists):
//! - VOLT functions 5 and 2: +0x10 the client (1), +0x14 the rail count, then eight records of
//!   0x18 bytes from +0x18: rail index (u8), target µV (u32 at +4), floor µV (u32 at +8; nvgpu's
//!   `voltage_min_noise_unaware_uv`); an unused record starts with 0xff;
//! - CLK function 0x0b: +0x10 the domain count, then twelve records of 0xc bytes from +0x14:
//!   domain bit, kHz (twice the clock), flags (0); +0xa4 the rail count, two rail records as
//!   above from +0xa8. Ascending order: 0x1000, 0x4000, 0x2000, 0x8000; descending: reversed;
//! - CLK function 9 (148 bytes): the domain bit at +0x10; the reply holds a u32 per domain bit
//!   from +0x14 (+0x14 + 4 x bit: 0x1000 at +0x44, 0x8000 at +0x50), the measured kHz;
//! - CLK_LOAD (32 bytes): +0x10 feature, +0x14 action, +0x1c 4 (stock #128 and every action 0
//!   before a triplet);
//! - VOLT function 4 (24 bytes): +0x14 the rail; the reply's µV at +0x10.
//!
//! Hard limits (`check`), tested before any voltage request is built: a target at most one
//! step (6250 µV) above the read-back, at most the voltage of the guard window in force on its
//! regulator, at or above the voltage stock used at its first point on that card
//! (`first_point_uv`), never zero, never below its floor; every clock exactly
//! `FIRST_POINT_KHZ`, never above `CLOCK_CEILING_KHZ`; every counter non-zero, not above the
//! ceiling, and near the clock it is about to be given (`counter_fits`).

use super::gp100_guard;

pub const VOLT_UNIT: u8 = 0x0e;
pub const VOLT_SET: u8 = 0x02;
pub const VOLT_RAIL_GET: u8 = 0x04;
pub const VOLT_SANITY: u8 = 0x05;
pub const CLK_UNIT: u8 = 0x0d;
pub const CLK_SAMPLE: u8 = 0x09;
pub const CLK_LOAD: u8 = 0x0a;
pub const CLK_SET: u8 = 0x0b;

/// RPC sizes: the 216-byte operating-point requests, the counter sample, CLK_LOAD, rail get.
pub const POINT_BYTES: usize = 0xd8;
pub const SAMPLE_BYTES: usize = 0x94;
pub const LOAD_BYTES: usize = 0x20;
pub const RAIL_GET_BYTES: usize = 0x18;

/// The clock domains of every stock point, in ascending order.
pub const DOMAINS: [u32; 4] = [0x1000, 0x4000, 0x2000, 0x8000];
/// The highest kHz NVIDIA's driver ever sent per domain (`DOMAINS` order) in a CLK set, over
/// every point of the second stock recording (both cards, all four starts: 0x1000 2657000,
/// 0x4000 2607000, 0x2000 2556000, 0x8000 2379000; report 18g), plus 0.5 % for a counter that
/// reads slightly above its set point (stock measured 2657789 for a set 2657000).
pub const STOCK_MAX_KHZ: [u32; 4] = [2_657_000, 2_607_000, 2_556_000, 2_379_000];
pub const CLOCK_CEILING_KHZ: [u32; 4] = [
    with_headroom(STOCK_MAX_KHZ[0]),
    with_headroom(STOCK_MAX_KHZ[1]),
    with_headroom(STOCK_MAX_KHZ[2]),
    with_headroom(STOCK_MAX_KHZ[3]),
];

const fn with_headroom(khz: u32) -> u32 {
    khz + khz / 200
}

/// Stock's first operating point (#130, both cards, every start's first point): the first value
/// of each clock domain's kHz triple in the PERF P-state member stock uploads at #1 (class 0x1c,
/// one object), in `DOMAINS` order (report 18g). Devinit already leaves 0x4000, 0x2000 and
/// 0x8000 there; 0x1000 is 810000 (the lowest GPC clock stock ever set) where our bring-up
/// leaves about 480..500 000.
pub const FIRST_POINT_KHZ: [u32; 4] = [810_000, 1_544_000, 1_544_000, 1_670_000];

/// The rail voltages stock set at its first point (#129..#131, start 1) on the card at this PCI
/// address, rail 0 then rail 1, µV: card 0a 675.0 / 681.25 mV, card 09 712.5 / 718.75 mV. A
/// point never asks for less, since the clocks of `FIRST_POINT_KHZ` were only ever run at or
/// above these. Any other address gets the higher pair (card 09's).
pub fn first_point_uv(domain: u16, bus: u8, device: u8, function: u8) -> [u32; RAILS] {
    match (domain, bus, device, function) {
        (0, 0x0a, 0, 0) => [675_000, 681_250],
        (0, 0x09, 0, 0) => [712_500, 718_750],
        _ => [712_500, 718_750],
    }
}

/// The counter of domain `index` fits the clock the point gives it: 0x1000 at or below 1.001
/// times the clock (it may be far below, the GPC clock our bring-up leaves), the others within
/// 0.1 % of it on either side.
pub fn counter_fits(index: usize, counter: u32) -> bool {
    let clock = u64::from(FIRST_POINT_KHZ[index]);
    let counter = u64::from(counter);
    if index == 0 {
        counter * 1000 <= clock * 1001
    } else {
        counter.abs_diff(clock) * 1000 <= clock
    }
}

/// Rail 0 is the GPIO-VID regulator (LOGIC), rail 1 the PWM regulator (SRAM).
pub const RAILS: usize = 2;
/// One regulator step on either rail.
pub const STEP_UV: u32 = 6250;

const VOLT_CLIENT: u8 = 1;
const VOLT_LIST: usize = 0x18;
const VOLT_RECORDS: usize = 8;
const RAIL_RECORD: usize = 0x18;
const CLOCK_LIST: usize = 0x14;
const CLOCK_RECORD: usize = 0xc;
const CLOCK_RAIL_COUNT: usize = 0xa4;
const CLOCK_RAIL_LIST: usize = 0xa8;
const SAMPLE_VALUES: usize = 0x14;
const FREQUENCY_CONTROLLERS: u8 = 3;
const CONTROLLERS_OFF: u8 = 0;
const CONTROLLER_WORD: usize = 0x1c;
const CONTROLLER_MASK: u8 = 4;

/// One rail of a point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rail {
    pub target_uv: u32,
    pub floor_uv: u32,
}

/// One operating point: both rails (`RAILS` order) and the four clocks (`DOMAINS` order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub rails: [Rail; RAILS],
    pub clocks: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

/// What a point is checked against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// The step 9 read-back per rail (#21, #22), µV.
    pub readback_uv: [u32; RAILS],
    /// The highest voltage the guard window allows per rail, µV (`window_caps`).
    pub cap_uv: [u32; RAILS],
    /// The counter's kHz per domain (`DOMAINS` order).
    pub reported_khz: [u32; 4],
    /// Stock's first-point voltage per rail on this card (`first_point_uv`), µV.
    pub minimum_uv: [u32; RAILS],
}

/// Why `check` refuses a point (note value: reason << 8 | rail or domain index).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No read-back for the rail (0 µV).
    NoReadback = 1,
    /// A target more than one step above the read-back.
    AboveStep = 2,
    /// A target above the guard window's voltage.
    AboveCap = 3,
    /// A zero target or floor.
    Zero = 4,
    /// A floor above its target.
    FloorAboveTarget = 5,
    /// A counter that did not report (0 kHz).
    ClockNotReported = 6,
    // 7 (a clock not equal to the counter) is retired with the constant clocks.
    /// A clock or a counter above `CLOCK_CEILING_KHZ`.
    AboveCeiling = 8,
    /// A clock not equal to `FIRST_POINT_KHZ`.
    ClockNotFirstPoint = 9,
    /// A counter that does not fit its clock (`counter_fits`).
    CounterOff = 10,
    /// A target below stock's first-point voltage on this card.
    BelowFirstPoint = 11,
}

/// A refusal and the rail (0, 1) or domain (0..3, `DOMAINS` order) it concerns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub reason: Refusal,
    pub index: u8,
}

impl Refused {
    pub const fn code(self) -> u32 {
        (self.reason as u32) << 8 | self.index as u32
    }
}

/// The hard limits of step 3.4. Every voltage request goes through this first; a point that
/// fails is not sent and the step ends.
pub fn check(point: &Point, limits: &Limits) -> Result<(), Refused> {
    for (index, (rail, (&readback, &cap))) in point
        .rails
        .iter()
        .zip(limits.readback_uv.iter().zip(&limits.cap_uv))
        .enumerate()
    {
        let refuse = |reason| {
            Err(Refused {
                reason,
                index: index as u8,
            })
        };
        if readback == 0 {
            return refuse(Refusal::NoReadback);
        }
        if rail.target_uv == 0 || rail.floor_uv == 0 {
            return refuse(Refusal::Zero);
        }
        if rail.target_uv > readback.saturating_add(STEP_UV) {
            return refuse(Refusal::AboveStep);
        }
        if rail.target_uv > cap {
            return refuse(Refusal::AboveCap);
        }
        if rail.floor_uv > rail.target_uv {
            return refuse(Refusal::FloorAboveTarget);
        }
        if rail.target_uv < limits.minimum_uv[index] {
            return refuse(Refusal::BelowFirstPoint);
        }
    }
    for (index, (&clock, &reported)) in point.clocks.iter().zip(&limits.reported_khz).enumerate() {
        let refuse = |reason| {
            Err(Refused {
                reason,
                index: index as u8,
            })
        };
        if reported == 0 || clock == 0 {
            return refuse(Refusal::ClockNotReported);
        }
        if clock > CLOCK_CEILING_KHZ[index] || reported > CLOCK_CEILING_KHZ[index] {
            return refuse(Refusal::AboveCeiling);
        }
        if clock != FIRST_POINT_KHZ[index] {
            return refuse(Refusal::ClockNotFirstPoint);
        }
        if !counter_fits(index, reported) {
            return refuse(Refusal::CounterOff);
        }
    }
    Ok(())
}

/// The highest voltage per rail the guard window allows: rail 0 the GPIO-VID code floor
/// (1.2 V - 6.25 mV x floor), rail 1 the PWM duty cap (0.3 V + cap / period V).
pub fn window_caps(vid_floor: u32, pwm_cap: u32, pwm_period: u32) -> [u32; RAILS] {
    [
        gp100_guard::vid_microvolts(vid_floor),
        gp100_guard::pwm_microvolts(pwm_cap, pwm_period),
    ]
}

/// The point at the read-back voltages (target = floor) and stock's first-point clocks, with
/// both targets `raise_uv` higher (floors unchanged).
pub fn point_at(limits: &Limits, raise_uv: u32) -> Point {
    let mut point = Point {
        clocks: FIRST_POINT_KHZ,
        ..Point::default()
    };
    for (rail, &readback) in point.rails.iter_mut().zip(&limits.readback_uv) {
        rail.target_uv = readback.saturating_add(raise_uv);
        rail.floor_uv = readback;
    }
    point
}

fn put_u32(out: &mut [u8], at: usize, value: u32) {
    for (destination, byte) in out[at..at + 4].iter_mut().zip(value.to_le_bytes()) {
        *destination = core::hint::black_box(byte);
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    let mut value = [0u8; 4];
    for (index, byte) in value.iter_mut().enumerate() {
        *byte = bytes.get(at + index).copied().unwrap_or(0);
    }
    u32::from_le_bytes(value)
}

/// Zeroes `out[..bytes]` (byte loop: the kernel module may not call memset) and writes the
/// unit and function; the transport fills +4 and +0xc..+0x10.
fn start(out: &mut [u8], bytes: usize, unit: u8, function: u8) -> Option<()> {
    let out = out.get_mut(..bytes)?;
    for byte in out.iter_mut() {
        *byte = core::hint::black_box(0);
    }
    out[1] = unit;
    out[2] = function;
    Some(())
}

fn rail_records(point: &Point, out: &mut [u8], list: usize) {
    for (index, rail) in point.rails.iter().enumerate() {
        let at = list + index * RAIL_RECORD;
        out[at] = index as u8;
        put_u32(out, at + 4, rail.target_uv);
        put_u32(out, at + 8, rail.floor_uv);
    }
}

/// VOLT_POLICY_SANITY_CHECK (`VOLT_SANITY`) or VOLT_SET_VOLTAGE (`VOLT_SET`) for `point` into
/// `out`; returns the RPC size. The caller has already passed `check`.
pub fn volt_request(point: &Point, function: u8, out: &mut [u8]) -> Option<usize> {
    if function != VOLT_SANITY && function != VOLT_SET {
        return None;
    }
    start(out, POINT_BYTES, VOLT_UNIT, function)?;
    out[0x10] = VOLT_CLIENT;
    out[0x14] = RAILS as u8;
    rail_records(point, out, VOLT_LIST);
    for index in RAILS..VOLT_RECORDS {
        out[VOLT_LIST + index * RAIL_RECORD] = u8::MAX;
    }
    Some(POINT_BYTES)
}

/// The CLK set for `point`, domains in `direction` order; returns the RPC size.
pub fn clock_request(point: &Point, direction: Direction, out: &mut [u8]) -> Option<usize> {
    start(out, POINT_BYTES, CLK_UNIT, CLK_SET)?;
    out[0x10] = DOMAINS.len() as u8;
    for slot in 0..DOMAINS.len() {
        let index = match direction {
            Direction::Up => slot,
            Direction::Down => DOMAINS.len() - 1 - slot,
        };
        let at = CLOCK_LIST + slot * CLOCK_RECORD;
        put_u32(out, at, DOMAINS[index]);
        put_u32(out, at + 4, point.clocks[index]);
    }
    out[CLOCK_RAIL_COUNT] = RAILS as u8;
    rail_records(point, out, CLOCK_RAIL_LIST);
    Some(POINT_BYTES)
}

/// The counter sample of one domain (CLK function 9); returns the RPC size.
pub fn sample_request(domain: u32, out: &mut [u8]) -> Option<usize> {
    start(out, SAMPLE_BYTES, CLK_UNIT, CLK_SAMPLE)?;
    put_u32(out, 0x10, domain);
    Some(SAMPLE_BYTES)
}

/// The measured kHz of `domain` in a counter reply (0 when the firmware reports none).
pub fn sample_khz(reply: &[u8], domain: u32) -> u32 {
    if domain.count_ones() != 1 || word(reply, 0x10) != domain {
        return 0;
    }
    word(reply, SAMPLE_VALUES + 4 * domain.trailing_zeros() as usize)
}

/// CLK_LOAD feature 3 action 0, the frequency controllers off (stock #128's bytes, body CRC32
/// 4a1168f0); returns the RPC size.
pub fn controllers_off(out: &mut [u8]) -> Option<usize> {
    start(out, LOAD_BYTES, CLK_UNIT, CLK_LOAD)?;
    out[0x10] = FREQUENCY_CONTROLLERS;
    out[0x14] = CONTROLLERS_OFF;
    out[CONTROLLER_WORD] = CONTROLLER_MASK;
    Some(LOAD_BYTES)
}

/// VOLT_RAIL_GET_VOLTAGE for `rail`; returns the RPC size.
pub fn rail_request(rail: u8, out: &mut [u8]) -> Option<usize> {
    start(out, RAIL_GET_BYTES, VOLT_UNIT, VOLT_RAIL_GET)?;
    out[0x14] = rail;
    Some(RAIL_GET_BYTES)
}

/// The µV in a VOLT_RAIL_GET_VOLTAGE reply.
pub fn rail_uv(reply: &[u8]) -> u32 {
    word(reply, 0x10)
}

/// Step 3.4's sub-steps (`gp100_pmu_step` 10, 11, 12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubStep {
    A = 1,
    B = 2,
    C = 3,
}

impl SubStep {
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::A),
            2 => Some(Self::B),
            3 => Some(Self::C),
            _ => None,
        }
    }

    /// The actions in order.
    pub fn actions(self) -> &'static [Action] {
        let end = match self {
            Self::A => 4,
            Self::B => 8,
            Self::C => 16,
        };
        &PLAN[..end]
    }

    /// PWM duty steps the guard allows above the snapshot (the GPIO-VID side follows the
    /// `gp100_pmu_vid_floor` parameter, see report 18f).
    pub const fn duty_rise(self) -> u32 {
        match self {
            Self::A | Self::B => 0,
            Self::C => 1,
        }
    }
}

/// One action of a sub-step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// The counter of every domain, sampled until it reports a value (`SAMPLE_TRIES`).
    Sample,
    /// VOLT_RAIL_GET_VOLTAGE rails 0 and 1, and the regulators read by the host.
    Rails,
    /// CLK_LOAD feature 3 action 0.
    ControllersOff,
    /// The triplet: `raise_uv` above the read-back, in `direction` order.
    Point { raise_uv: u32, direction: Direction },
    /// `DWELL_MS` with the guard checked every pass, nothing sent.
    Dwell,
    /// One sample of each `RESAMPLED` counter, noted only (a status other than 0 still ends the
    /// sub-step).
    Resample,
}

/// The counters sampled again after each point's dwell.
pub const RESAMPLED: [u32; 2] = [0x1000, 0x8000];

/// Counter samples per domain at most, `SAMPLE_GAP_MS` apart; the first non-zero answer ends the
/// loop. Stock's first sample of a start can read 0, and sub-step a on both cards needed 19
/// samples (about 1.8 s) before 0x1000 reported, so the limit leaves three times that.
pub const SAMPLE_TRIES: u32 = 60;
pub const SAMPLE_GAP_MS: u32 = 100;
/// The watch after a point: the firmware's own steps came 100 to 282 ms after an action 2 in
/// the recording.
pub const DWELL_MS: u32 = 400;

const PLAN: [Action; 16] = [
    Action::Sample,
    Action::Rails,
    Action::ControllersOff,
    Action::Rails,
    Action::Point {
        raise_uv: 0,
        direction: Direction::Up,
    },
    Action::Dwell,
    Action::Resample,
    Action::Rails,
    Action::Point {
        raise_uv: STEP_UV,
        direction: Direction::Up,
    },
    Action::Dwell,
    Action::Resample,
    Action::Rails,
    Action::Point {
        raise_uv: 0,
        direction: Direction::Down,
    },
    Action::Dwell,
    Action::Resample,
    Action::Rails,
];

/// The firmware requests of a point, in order: (unit, function) and the stock index noted.
pub const fn triplet(direction: Direction) -> [(u8, u8, u16); 3] {
    match direction {
        Direction::Up => [
            (VOLT_UNIT, VOLT_SANITY, 129),
            (CLK_UNIT, CLK_SET, 130),
            (VOLT_UNIT, VOLT_SET, 131),
        ],
        Direction::Down => [
            (VOLT_UNIT, VOLT_SANITY, 159),
            (VOLT_UNIT, VOLT_SET, 160),
            (CLK_UNIT, CLK_SET, 161),
        ],
    }
}

/// What a read-back after `action_index` must equal, per rail: the target of the last point
/// sent, or the step 9 read-back before any point.
pub fn expected_rails(sub: SubStep, action_index: usize, readback: [u32; RAILS]) -> [u32; RAILS] {
    let mut expected = readback;
    for action in &sub.actions()[..action_index.min(sub.actions().len())] {
        if let Action::Point { raise_uv, .. } = *action {
            expected = [
                readback[0].saturating_add(raise_uv),
                readback[1].saturating_add(raise_uv),
            ];
        }
    }
    expected
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::gpu::gp100_replay::{crc32, HEADER_BYTES};

    /// Card 0a, step 9: rails 687.5 / 693.75 mV, window floor 82 (no VID rise), duty cap 64.
    fn limits_0a() -> Limits {
        Limits {
            readback_uv: [687_500, 693_750],
            cap_uv: window_caps(82, 64, 160),
            // Sub-step a on card 0a.
            reported_khz: [499_573, 1_544_062, 1_544_062, 1_670_624],
            minimum_uv: first_point_uv(0, 0x0a, 0, 0),
        }
    }

    fn body(request: &[u8]) -> u32 {
        crc32(&request[HEADER_BYTES..])
    }

    /// Stock 0a start 1, #129..#131 at 675.0 / 681.25 mV and the idle clocks.
    fn stock_point() -> Point {
        Point {
            rails: [
                Rail {
                    target_uv: 675_000,
                    floor_uv: 675_000,
                },
                Rail {
                    target_uv: 681_250,
                    floor_uv: 681_250,
                },
            ],
            clocks: [810_000, 1_544_000, 1_544_000, 1_670_000],
        }
    }

    #[test]
    fn requests_match_the_stock_layouts() {
        let mut out = [0u8; 0x214];
        let point = stock_point();
        assert_eq!(
            volt_request(&point, VOLT_SANITY, &mut out),
            Some(POINT_BYTES)
        );
        assert_eq!(&out[..3], &[0, 0x0e, 0x05]);
        assert_eq!(body(&out[..POINT_BYTES]), 0x0375_ef53);
        assert_eq!(volt_request(&point, VOLT_SET, &mut out), Some(POINT_BYTES));
        assert_eq!(out[2], 0x02);
        assert_eq!(body(&out[..POINT_BYTES]), 0x0375_ef53);
        assert_eq!(volt_request(&point, 3, &mut out), None);
        assert_eq!(
            clock_request(&point, Direction::Up, &mut out),
            Some(POINT_BYTES)
        );
        assert_eq!(&out[..3], &[0, 0x0d, 0x0b]);
        assert_eq!(body(&out[..POINT_BYTES]), 0x4ec6_bada);
        assert_eq!(controllers_off(&mut out), Some(LOAD_BYTES));
        assert_eq!(body(&out[..LOAD_BYTES]), 0x4a11_68f0);
        // The descending point: domains reversed, rails as before (stock #161 layout).
        // Stock #159..#161 (the teardown point, 681.25 / 687.5 mV, idle clocks).
        let down = Point {
            rails: [
                Rail {
                    target_uv: 681_250,
                    floor_uv: 681_250,
                },
                Rail {
                    target_uv: 687_500,
                    floor_uv: 687_500,
                },
            ],
            ..point
        };
        clock_request(&down, Direction::Down, &mut out).unwrap();
        assert_eq!(body(&out[..POINT_BYTES]), 0x4482_10d9);
        clock_request(&point, Direction::Down, &mut out).unwrap();
        assert_eq!(word(&out, 0x14), 0x8000);
        assert_eq!(word(&out, 0x18), 1_670_000);
        assert_eq!(word(&out, 0x38), 0x1000);
        assert_eq!(word(&out, 0x3c), 810_000);
        assert_eq!(out[0xa4], 2);
        assert_eq!(word(&out, 0xac), 675_000);
        assert_eq!(out[0xc0], 1);
        assert_eq!(word(&out, 0xc8), 681_250);
        // Counter sample and rail get.
        assert_eq!(sample_request(0x1000, &mut out), Some(SAMPLE_BYTES));
        assert_eq!(&out[..3], &[0, 0x0d, 0x09]);
        assert_eq!(word(&out, 0x10), 0x1000);
        assert!(out[0x14..SAMPLE_BYTES].iter().all(|&byte| byte == 0));
        assert_eq!(rail_request(1, &mut out), Some(RAIL_GET_BYTES));
        assert_eq!(&out[..3], &[0, 0x0e, 0x04]);
        assert_eq!(out[0x14], 1);
        // A buffer too short refuses.
        assert_eq!(volt_request(&point, VOLT_SET, &mut out[..0x40]), None);
    }

    #[test]
    fn counter_replies_decode_per_domain_bit() {
        let mut reply = [0u8; SAMPLE_BYTES];
        put_u32(&mut reply, 0x10, 0x1000);
        put_u32(&mut reply, 0x44, 2_657_789);
        assert_eq!(sample_khz(&reply, 0x1000), 2_657_789);
        assert_eq!(sample_khz(&reply, 0x8000), 0);
        put_u32(&mut reply, 0x10, 0x8000);
        put_u32(&mut reply, 0x50, 2_379_351);
        assert_eq!(sample_khz(&reply, 0x8000), 2_379_351);
        assert_eq!(sample_khz(&reply, 0x9000), 0);
        assert_eq!(sample_khz(&reply[..0x20], 0x8000), 0);
    }

    #[test]
    fn identity_point_passes_and_one_step_needs_the_window() {
        let limits = limits_0a();
        assert_eq!(check(&point_at(&limits, 0), &limits), Ok(()));
        // +1 step: the PWM rail fits the duty cap 64 (700 mV); the VID floor 82 allows none.
        let up = point_at(&limits, STEP_UV);
        assert_eq!(up.rails[0].floor_uv, 687_500);
        assert_eq!(
            check(&up, &limits),
            Err(Refused {
                reason: Refusal::AboveCap,
                index: 0
            })
        );
        let wider = Limits {
            cap_uv: window_caps(81, 64, 160),
            ..limits
        };
        assert_eq!(check(&up, &wider), Ok(()));
        // Card 09: 718.75 / 725 mV, floor 76, duty cap 69.
        let card09 = Limits {
            readback_uv: [718_750, 725_000],
            cap_uv: window_caps(76, 69, 160),
            reported_khz: [480_527, 1_544_062, 1_544_062, 1_670_624],
            minimum_uv: first_point_uv(0, 0x09, 0, 0),
        };
        assert_eq!(check(&point_at(&card09, 0), &card09), Ok(()));
        assert_eq!(check(&point_at(&card09, STEP_UV), &card09), Ok(()));
    }

    #[test]
    fn hard_limits_refuse() {
        let wide = Limits {
            cap_uv: [1_000_000, 1_000_000],
            ..limits_0a()
        };
        let refused = |point: &Point| check(point, &wide).map_err(|r| (r.reason, r.index));
        // More than one step above the read-back, even inside the window.
        let mut point = point_at(&wide, STEP_UV + 1);
        assert_eq!(refused(&point), Err((Refusal::AboveStep, 0)));
        point.rails[0] = point_at(&wide, STEP_UV).rails[0];
        assert_eq!(refused(&point), Err((Refusal::AboveStep, 1)));
        assert_eq!(
            refused(&point_at(&wide, 2 * STEP_UV)),
            Err((Refusal::AboveStep, 0))
        );
        // Above the window: exactly at the cap passes, one µV over refuses.
        let tight = Limits {
            cap_uv: [687_500, 693_749],
            ..limits_0a()
        };
        assert_eq!(
            check(&point_at(&tight, 0), &tight).map_err(|r| r.code()),
            Err(0x301)
        );
        // Floors never above targets; zero values refused.
        let mut point = point_at(&wide, 0);
        point.rails[1].floor_uv = point.rails[1].target_uv + 1;
        assert_eq!(refused(&point), Err((Refusal::FloorAboveTarget, 1)));
        let mut point = point_at(&wide, 0);
        point.rails[0].floor_uv = 0;
        assert_eq!(refused(&point), Err((Refusal::Zero, 0)));
        let none = Limits {
            readback_uv: [0, 693_750],
            ..wide
        };
        assert_eq!(
            check(&point_at(&none, 0), &none).map_err(|r| r.reason),
            Err(Refusal::NoReadback)
        );
        // Clocks: exactly stock's first point, and the counter must have reported.
        assert_eq!(point_at(&wide, STEP_UV).clocks, FIRST_POINT_KHZ);
        let mut point = point_at(&wide, 0);
        point.clocks[2] += 1;
        assert_eq!(refused(&point), Err((Refusal::ClockNotFirstPoint, 2)));
        point.clocks[2] -= 2;
        assert_eq!(refused(&point), Err((Refusal::ClockNotFirstPoint, 2)));
        let silent = Limits {
            reported_khz: [810_000, 0, 1_544_000, 1_670_000],
            ..wide
        };
        assert_eq!(
            check(&point_at(&silent, 0), &silent).map_err(|r| (r.reason, r.index)),
            Err((Refusal::ClockNotReported, 1))
        );
    }

    #[test]
    fn clocks_never_above_the_stock_ceiling() {
        assert_eq!(
            CLOCK_CEILING_KHZ,
            [2_670_285, 2_620_035, 2_568_780, 2_390_895]
        );
        for index in 0..4 {
            // A clock at the ceiling is not refused as above it (it is not the first point);
            // one kHz over is.
            let limits = limits_0a();
            let mut point = point_at(&limits, 0);
            point.clocks[index] = CLOCK_CEILING_KHZ[index];
            assert_eq!(
                check(&point, &limits).map_err(|r| r.code()),
                Err(0x900 | index as u32)
            );
            point.clocks[index] += 1;
            assert_eq!(
                check(&point, &limits).map_err(|r| r.code()),
                Err(0x800 | index as u32)
            );
            // The same for a counter.
            let mut over = limits;
            over.reported_khz[index] = CLOCK_CEILING_KHZ[index];
            assert_eq!(
                check(&point_at(&over, 0), &over).map_err(|r| r.code()),
                Err(0xa00 | index as u32)
            );
            over.reported_khz[index] += 1;
            assert_eq!(
                check(&point_at(&over, 0), &over).map_err(|r| r.code()),
                Err(0x800 | index as u32)
            );
        }
        // A garbage counter value is refused as above the ceiling, not sent.
        let mut garbage = limits_0a();
        garbage.reported_khz[3] = u32::MAX;
        assert_eq!(
            check(&point_at(&garbage, 0), &garbage).map_err(|r| r.reason),
            Err(Refusal::AboveCeiling)
        );
    }

    #[test]
    fn counters_must_fit_the_first_point() {
        // 0x1000: anything up to the clock + 0.1 % (810810), however low.
        assert!(counter_fits(0, 1));
        assert!(counter_fits(0, 499_573));
        assert!(counter_fits(0, 810_810));
        assert!(!counter_fits(0, 810_811));
        // The others: within 0.1 % on either side (1544000: 1542456..1545544).
        assert!(counter_fits(1, 1_545_544));
        assert!(!counter_fits(1, 1_545_545));
        assert!(counter_fits(2, 1_542_456));
        assert!(!counter_fits(2, 1_542_455));
        assert!(counter_fits(3, 1_671_670));
        assert!(!counter_fits(3, 1_671_671));
        assert!(!counter_fits(3, 1_668_329));
        let mut off = limits_0a();
        off.reported_khz[2] = 1_542_455;
        assert_eq!(
            check(&point_at(&off, 0), &off).map_err(|r| r.code()),
            Err(0xa02)
        );
    }

    #[test]
    fn targets_never_below_stocks_first_point() {
        assert_eq!(first_point_uv(0, 0x0a, 0, 0), [675_000, 681_250]);
        assert_eq!(first_point_uv(0, 0x09, 0, 0), [712_500, 718_750]);
        assert_eq!(first_point_uv(0, 0x41, 0, 0), [712_500, 718_750]);
        for rail in 0..RAILS {
            let mut at = Limits {
                cap_uv: [1_000_000, 1_000_000],
                ..limits_0a()
            };
            at.readback_uv[rail] = at.minimum_uv[rail];
            assert_eq!(check(&point_at(&at, 0), &at), Ok(()));
            let mut below = at;
            below.readback_uv[rail] -= 1;
            assert_eq!(
                check(&point_at(&below, 0), &below).map_err(|r| r.code()),
                Err(0xb00 | rail as u32)
            );
        }
        // Card 0a's read-backs on an unknown address (card 09's pair) are refused.
        let unknown = Limits {
            minimum_uv: first_point_uv(0, 0x41, 0, 0),
            ..limits_0a()
        };
        assert_eq!(
            check(&point_at(&unknown, 0), &unknown).map_err(|r| r.code()),
            Err(0xb00)
        );
    }

    #[test]
    fn sub_steps_build_on_each_other() {
        let a = SubStep::A.actions();
        let b = SubStep::B.actions();
        let c = SubStep::C.actions();
        assert_eq!(
            a,
            &[
                Action::Sample,
                Action::Rails,
                Action::ControllersOff,
                Action::Rails
            ]
        );
        assert_eq!(&b[..a.len()], a);
        assert_eq!(&c[..b.len()], b);
        assert!(!a
            .iter()
            .any(|action| matches!(action, Action::Point { .. })));
        let points: std::vec::Vec<_> = c
            .iter()
            .filter_map(|action| match *action {
                Action::Point {
                    raise_uv,
                    direction,
                } => Some((raise_uv, direction)),
                _ => None,
            })
            .collect();
        assert_eq!(
            points,
            [
                (0, Direction::Up),
                (STEP_UV, Direction::Up),
                (0, Direction::Down)
            ]
        );
        // Every point is followed by a dwell and both rails.
        for (index, action) in c.iter().enumerate() {
            if matches!(action, Action::Point { .. }) {
                assert_eq!(c[index + 1], Action::Dwell);
                assert_eq!(c[index + 2], Action::Resample);
                assert_eq!(c[index + 3], Action::Rails);
            }
        }
        assert_eq!(SubStep::from_u8(0), None);
        assert_eq!(SubStep::from_u8(3), Some(SubStep::C));
        assert_eq!(SubStep::C.duty_rise(), 1);
        assert_eq!(SubStep::B.duty_rise(), 0);
        // Down order: sanity, voltage, clocks.
        assert_eq!(
            triplet(Direction::Down).map(|(unit, function, _)| (unit, function)),
            [(0x0e, 5), (0x0e, 2), (0x0d, 0x0b)]
        );
        let readback = [687_500, 693_750];
        assert_eq!(expected_rails(SubStep::C, 1, readback), readback);
        assert_eq!(expected_rails(SubStep::C, 11, readback), [693_750, 700_000]);
        assert_eq!(expected_rails(SubStep::C, 15, readback), readback);
        assert_eq!((a.len(), b.len(), c.len()), (4, 8, 16));
    }
}
