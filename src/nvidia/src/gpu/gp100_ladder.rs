//! GP100 (Tesla P100) PMU RTOS, stage 3.6: the ladder (`gp100_pmu_step` 15, report 18k).
//!
//! Each card's ladder is made only of the operating points NVIDIA's 580 driver sent to that
//! card's PMU in the second recording (all four starts), one rung per distinct GPC clock
//! (0x1000), ascending. Where two recorded points share the GPC clock (card 09 at 1695000 and
//! 1847000), the one recorded more often is kept, then the one with the lower other clocks.
//!
//! Per rung:
//! - `clocks`: a recorded point's four kHz values verbatim (`DOMAINS` order: 0x1000, 0x4000,
//!   0x2000, 0x8000);
//! - `stock_uv`: the highest target stock gave each rail with these clocks on this card;
//! - `target_uv`: what the ladder asks for, the running maximum of `stock_uv` up the ladder, so
//!   the targets never fall while the clocks rise. It is at or above `stock_uv` and at most one
//!   6.25 mV step above it (checked again before every move); the floor equals the target;
//! - `recorded`: how many of stock's points had these clocks.
//!
//! Each move's three requests go in `gp100_operating_point::order`: the sanity check, then the
//! voltage before the clocks when a target rises (or the GPC clock rises at equal voltages), the
//! clocks before the voltage when a target falls; a move that raises one rail and lowers the
//! other is refused. A move exists only as the `(Point, Order)` that `check_move` returns.
//!
//! The GPC clock is open loop at or below `FFR_LIMIT_KHZ` (the fixed-frequency regime limit of
//! all nine FLLs in stock's CLK SET class 4, 810 MHz): at the first rung it stays at the boot
//! value, so arrival there only means "at or below the rung"; above it the counter must reach
//! the rung within 0.2 % for `ARRIVAL_STABLE_MS` (`Arrival`).

//!
//! Stage 3.7 (`gp100_pmu_perf`, report 18m): each card's built-in `Plan` uses the same table:
//! rung 0, then `PLAN_TOP_KHZ` (stock's under-load point) in one move and back in one move
//! (`check_jump`: every limit of a ladder move except adjacency), with `PLAN_MARGIN_STEPS` on
//! every target, the guard window computed from the top target (`plan_window`), and the card's
//! outer limit (`outer_limit_uv`, NVIDIA's own regulator maximum) above everything.

use super::gp100_operating_point::{order, Order, Point, Rail, CLOCK_CEILING_KHZ, RAILS, STEP_UV};

/// The fixed-frequency regime limit of every FLL in stock's CLK SET class 4 (810 MHz, both
/// cards), in the clock request's kHz.
pub const FFR_LIMIT_KHZ: u32 = 810_000;

/// One rung (see the module documentation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rung {
    pub clocks: [u32; 4],
    pub stock_uv: [u32; RAILS],
    pub target_uv: [u32; RAILS],
    pub recorded: u16,
}

const fn rung(
    clocks: [u32; 4],
    stock_uv: [u32; RAILS],
    target_uv: [u32; RAILS],
    recorded: u16,
) -> Rung {
    Rung {
        clocks,
        stock_uv,
        target_uv,
        recorded,
    }
}

impl Rung {
    /// The point of this rung: the targets, floors equal to them, the clocks.
    pub fn point(&self) -> Point {
        self.point_with(0)
    }

    /// `point` with `margin_uv` (`gp100_pmu_margin` steps) added to both targets and floors.
    pub fn point_with(&self, margin_uv: u32) -> Point {
        Point {
            rails: self.target_uv.map(|uv| Rail {
                target_uv: uv.saturating_add(margin_uv),
                floor_uv: uv.saturating_add(margin_uv),
            }),
            clocks: self.clocks,
        }
    }
}

/// The ladder of the card at this PCI address; None (nothing sent) for any other card.
pub fn ladder(domain: u16, bus: u8, device: u8, function: u8) -> Option<&'static [Rung]> {
    match (domain, bus, device, function) {
        (0, 0x0a, 0, 0) => Some(&LADDER_0A),
        (0, 0x09, 0, 0) => Some(&LADDER_09),
        _ => None,
    }
}

/// Why a move is refused (note value: reason << 8 | rail, domain or 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The card has no ladder.
    NoLadder = 1,
    /// The rung is past the end of the ladder.
    BeyondLadder = 2,
    /// Not the next rung up or down (the first move must go to rung 0).
    NotAdjacent = 3,
    /// A clock above `CLOCK_CEILING_KHZ`.
    AboveCeiling = 4,
    /// A target below stock's highest voltage for these clocks on this card.
    BelowStock = 5,
    /// A target more than one step above stock's highest voltage for these clocks.
    AboveStockStep = 6,
    /// A target above the guard window's voltage.
    AboveCap = 7,
    /// A move up that lowers a target, or a move down that raises one.
    WrongDirection = 8,
    /// One rail up and the other down.
    Mixed = 9,
    /// A zero target.
    Zero = 10,
    /// A margin of more than `MARGIN_MAX_STEPS` steps, or not a whole number of steps.
    Margin = 11,
    /// `gp100_pmu_perf` asked for, but the card has no plan, the value is unknown, or the step is
    /// not the ladder's.
    NoPlan = 12,
}

/// The most steps of 6.25 mV `gp100_pmu_margin` may add to every rung's targets. Stock's
/// regulators were seen one step (card 0a) and three steps (card 09) above the highest target
/// its host asked for, and card 0a's clock does not pass 2151000 kHz at the table's voltage. The
/// guard window (NVIDIA's own regulator maximum per card at most) still bounds every target.
pub const MARGIN_MAX_STEPS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub reason: Reason,
    pub index: u8,
}

impl Refused {
    pub const fn code(self) -> u32 {
        (self.reason as u32) << 8 | self.index as u32
    }
}

fn refuse<T>(reason: Reason, index: usize) -> Result<T, Refused> {
    Err(Refused {
        reason,
        index: index as u8,
    })
}

/// The hard limits of one move, checked before anything of it is built: from rung `from` (None:
/// the state step 9 left, `current`) to rung `to` of `ladder`, with the guard window's voltage
/// `cap_uv` per rail. Returns the point and its order.
pub fn check_move(
    ladder: &[Rung],
    from: Option<usize>,
    to: usize,
    current: &Point,
    cap_uv: [u32; RAILS],
) -> Result<(Point, Order), Refused> {
    check_move_with(ladder, from, to, current, cap_uv, 0)
}

/// `check_move` with `margin_uv` added to every target of the ladder (at most
/// `MARGIN_MAX_STEPS` whole steps; the table itself is checked against stock as before, and the
/// raised target against the guard window).
pub fn check_move_with(
    ladder: &[Rung],
    from: Option<usize>,
    to: usize,
    current: &Point,
    cap_uv: [u32; RAILS],
    margin_uv: u32,
) -> Result<(Point, Order), Refused> {
    if !margin_uv.is_multiple_of(STEP_UV) || margin_uv / STEP_UV > MARGIN_MAX_STEPS {
        return refuse(Reason::Margin, 0);
    }
    let Some(rung) = ladder.get(to) else {
        return refuse(Reason::BeyondLadder, 0);
    };
    let up = match from {
        None if to == 0 => None,
        Some(from) if to == from + 1 => Some(true),
        Some(from) if from == to + 1 => Some(false),
        _ => return refuse(Reason::NotAdjacent, 0),
    };
    check_to(rung, up, current, cap_uv, margin_uv)
}

/// The limits of a move to `rung` once its direction is known (`up`: None into rung 0 from the
/// state step 9 left, which may go either way per rail but not mixed).
fn check_to(
    rung: &Rung,
    up: Option<bool>,
    current: &Point,
    cap_uv: [u32; RAILS],
    margin_uv: u32,
) -> Result<(Point, Order), Refused> {
    for (index, (&clock, &ceiling)) in rung.clocks.iter().zip(&CLOCK_CEILING_KHZ).enumerate() {
        if clock == 0 || clock > ceiling {
            return refuse(Reason::AboveCeiling, index);
        }
    }
    for rail in 0..RAILS {
        let table = rung.target_uv[rail];
        if table == 0 {
            return refuse(Reason::Zero, rail);
        }
        if table < rung.stock_uv[rail] {
            return refuse(Reason::BelowStock, rail);
        }
        if table > rung.stock_uv[rail].saturating_add(STEP_UV) {
            return refuse(Reason::AboveStockStep, rail);
        }
        let target = table.saturating_add(margin_uv);
        if target > cap_uv[rail] {
            return refuse(Reason::AboveCap, rail);
        }
        let now = current.rails[rail].target_uv;
        match up {
            Some(true) if target < now => return refuse(Reason::WrongDirection, rail),
            Some(false) if target > now => return refuse(Reason::WrongDirection, rail),
            _ => {}
        }
    }
    let point = rung.point_with(margin_uv);
    match order(current, &point) {
        Some(order) => Ok((point, order)),
        None => refuse(Reason::Mixed, 0),
    }
}

/// Every move of a climb to rung `top` and back, checked before anything is sent: the rung
/// exists, and each move up from the state step 9 left (`current`) through rung `top`, and each
/// move back down to rung 0, passes `check_move`. Returns the first refusal.
pub fn check_plan(
    ladder: &[Rung],
    top: usize,
    current: &Point,
    cap_uv: [u32; RAILS],
) -> Result<(), Refused> {
    check_plan_with(ladder, top, current, cap_uv, 0)
}

/// `check_plan` with `margin_uv` added to every target (`check_move_with`).
pub fn check_plan_with(
    ladder: &[Rung],
    top: usize,
    current: &Point,
    cap_uv: [u32; RAILS],
    margin_uv: u32,
) -> Result<(), Refused> {
    if top >= ladder.len() {
        return refuse(Reason::BeyondLadder, 0);
    }
    let (mut at, mut from) = (*current, None);
    for to in 0..=top {
        at = check_move_with(ladder, from, to, &at, cap_uv, margin_uv)?.0;
        from = Some(to);
    }
    for to in (0..top).rev() {
        at = check_move_with(ladder, from, to, &at, cap_uv, margin_uv)?.0;
        from = Some(to);
    }
    Ok(())
}

/// The plan's one move (`gp100_pmu_perf`): into rung 0 from the state step 9 left (`from`
/// None), from rung 0 straight to rung `to`, or from any rung straight back to rung 0. Every
/// limit of `check_move_with` applies to the rung moved to (ceiling, stock, the step above it,
/// the guard window, the direction of both rails, not mixed); only adjacency is replaced.
pub fn check_jump(
    ladder: &[Rung],
    from: Option<usize>,
    to: usize,
    current: &Point,
    cap_uv: [u32; RAILS],
    margin_uv: u32,
) -> Result<(Point, Order), Refused> {
    if !margin_uv.is_multiple_of(STEP_UV) || margin_uv / STEP_UV > MARGIN_MAX_STEPS {
        return refuse(Reason::Margin, 0);
    }
    let Some(rung) = ladder.get(to) else {
        return refuse(Reason::BeyondLadder, 0);
    };
    let up = match from {
        None if to == 0 => None,
        Some(0) if to > 0 => Some(true),
        Some(from) if from > 0 && to == 0 && from < ladder.len() => Some(false),
        _ => return refuse(Reason::NotAdjacent, 0),
    };
    check_to(rung, up, current, cap_uv, margin_uv)
}

/// The plan's three moves, checked before anything is sent: into rung 0, straight up to rung
/// `top`, straight back down to rung 0 (`check_jump`). Returns the first refusal.
pub fn check_jump_plan(
    ladder: &[Rung],
    top: usize,
    current: &Point,
    cap_uv: [u32; RAILS],
    margin_uv: u32,
) -> Result<(), Refused> {
    if top >= ladder.len() {
        return refuse(Reason::BeyondLadder, 0);
    }
    let at = check_jump(ladder, None, 0, current, cap_uv, margin_uv)?.0;
    if top > 0 {
        let at = check_jump(ladder, Some(0), top, &at, cap_uv, margin_uv)?.0;
        check_jump(ladder, Some(top), 0, &at, cap_uv, margin_uv)?;
    }
    Ok(())
}

/// `gp100_pmu_perf`: what the built-in plan does at bring-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Perf {
    /// 0: no plan (the ladder of `gp100_pmu_point`, as before).
    Off,
    /// 1: the plan, held until teardown (unbind, remove, suspend, shutdown).
    UntilTeardown,
    /// 2: the plan, held for `gp100_pmu_hold_s` (tests of the plan itself).
    TimeLimit,
}

impl Perf {
    /// None for any other value (refused: nothing is sent).
    pub const fn from_parameter(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::UntilTeardown),
            2 => Some(Self::TimeLimit),
            _ => None,
        }
    }

    /// The hold limit in force (s): `HOLD_UNTIL_TEARDOWN` for `UntilTeardown`, otherwise
    /// `hold_limit_s` of `gp100_pmu_hold_s`.
    pub const fn hold_limit_s(self, parameter: u32) -> u32 {
        match self {
            Self::UntilTeardown => HOLD_UNTIL_TEARDOWN,
            Self::Off | Self::TimeLimit => hold_limit_s(parameter),
        }
    }
}

/// A hold limit that never passes: the hold ends at teardown, a guard trip or a failed read.
pub const HOLD_UNTIL_TEARDOWN: u32 = u32::MAX;

/// The plan's top: stock's under-load point (the point its host held most under the compute
/// load in the recordings, 24 times on 0a and 14 times on 09).
pub const PLAN_TOP_KHZ: u32 = 2_531_000;
/// The plan's margin, steps of 6.25 mV on every target (both cards reached `PLAN_TOP_KHZ` with
/// it, report 18m).
pub const PLAN_MARGIN_STEPS: u32 = 2;

/// The voltage nothing may exceed on a card, µV, whatever the parameters: NVIDIA's own regulator
/// maximum on that card in the recordings (0a 800 mV, 09 850 mV). None for any other card.
pub fn outer_limit_uv(domain: u16, bus: u8, device: u8, function: u8) -> Option<u32> {
    match (domain, bus, device, function) {
        (0, 0x0a, 0, 0) => Some(800_000),
        (0, 0x09, 0, 0) => Some(850_000),
        _ => None,
    }
}

/// The built-in plan of one card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub rungs: &'static [Rung],
    /// The rung of `PLAN_TOP_KHZ`.
    pub top: usize,
    pub margin_uv: u32,
    pub outer_uv: u32,
}

/// The plan of the card at this PCI address (None for any other card).
pub fn plan(domain: u16, bus: u8, device: u8, function: u8) -> Option<Plan> {
    let rungs = ladder(domain, bus, device, function)?;
    let outer_uv = outer_limit_uv(domain, bus, device, function)?;
    let top = rungs
        .iter()
        .position(|rung| rung.clocks[0] == PLAN_TOP_KHZ)?;
    Some(Plan {
        rungs,
        top,
        margin_uv: PLAN_MARGIN_STEPS * STEP_UV,
        outer_uv,
    })
}

/// The guard window in PWM duty and GPIO-VID code for a card whose voltage may never pass
/// `outer_uv`: (the highest duty, the lowest code) at or below it (PWM period `period`).
pub fn outer_bounds(outer_uv: u32, period: u32) -> (u32, u32) {
    let duty = u64::from(outer_uv.saturating_sub(300_000)) * u64::from(period) / 1_000_000;
    let code = 1_200_000u32.saturating_sub(outer_uv).div_ceil(6250);
    (duty as u32, code)
}

/// The guard window of a plan, computed in the driver: (PWM duty cap, GPIO-VID code floor) for
/// the top rung's targets plus the margin, or the boot voltages where higher (`boot_uv`, the
/// regulators at arm), never past the card's outer limit; then `pwm_parameter` and
/// `vid_parameter` (`gp100_pmu_pwm_cap`, `gp100_pmu_vid_floor`; 0 not given) can only tighten
/// it.
pub fn plan_window(
    plan: &Plan,
    boot_uv: [u32; RAILS],
    period: u32,
    pwm_parameter: u32,
    vid_parameter: u32,
) -> (u32, u32) {
    let top = plan.rungs[plan.top].point_with(plan.margin_uv);
    let rail0 = top.rails[0].target_uv.max(boot_uv[0]);
    let rail1 = top.rails[1].target_uv.max(boot_uv[1]);
    let duty = (u64::from(rail1.saturating_sub(300_000)) * u64::from(period)).div_ceil(1_000_000);
    let code = 1_200_000u32.saturating_sub(rail0) / 6250;
    within_outer(
        duty as u32,
        code,
        plan.outer_uv,
        period,
        pwm_parameter,
        vid_parameter,
    )
}

/// (`cap`, `floor`) bounded by the outer limit, then tightened (never loosened) by the
/// parameters (0: not given).
pub fn within_outer(
    cap: u32,
    floor: u32,
    outer_uv: u32,
    period: u32,
    pwm_parameter: u32,
    vid_parameter: u32,
) -> (u32, u32) {
    let (outer_duty, outer_code) = outer_bounds(outer_uv, period);
    let mut cap = cap.min(outer_duty);
    let mut floor = floor.max(outer_code);
    if pwm_parameter != 0 {
        cap = cap.min(pwm_parameter);
    }
    if vid_parameter != 0 {
        floor = floor.max(vid_parameter);
    }
    (cap, floor)
}

/// The guard parameters for holding at `rung` from a card whose regulators read `boot_uv` at
/// arm: (`gp100_pmu_pwm_cap`, `gp100_pmu_vid_floor`). The PWM duty (period 160) of the higher of
/// the rung's and the boot rail 1 voltage, the GPIO-VID code of the higher of the rung's and the
/// boot rail 0 voltage.
pub fn guard_parameters(rung: &Rung, boot_uv: [u32; RAILS]) -> (u32, u32) {
    let rail0 = rung.target_uv[0].max(boot_uv[0]);
    let rail1 = rung.target_uv[1].max(boot_uv[1]);
    let duty = (rail1.saturating_sub(300_000) as u64 * 160).div_ceil(1_000_000) as u32;
    let code = 1_200_000u32.saturating_sub(rail0) / 6250;
    (duty, code)
}

/// The 0x1000 counter is within 0.2 % of `clock`. The counter reads up to 0.1 % above the clock
/// asked for (card 0a at 987000 wandered between 987890 and above 987987, the 0.1 % edge); the
/// nearest rungs are 0.99 % apart.
pub fn within(clock: u32, khz: u32) -> bool {
    u64::from(khz.abs_diff(clock)) * 500 <= u64::from(clock)
}

/// Waits for the 0x1000 counter to show a rung's GPC clock. At or below `FFR_LIMIT_KHZ` any
/// sample at or below 1.001 times the clock arrives (open loop there). Above it every sample
/// must stay within 0.2 % of the clock for `ARRIVAL_STABLE_MS`: the counter updates about once
/// a second, so that spans a whole counting window at the clock. New values are not required,
/// because a steady clock repeats one value (card 09 at 1037000 read 1037810 for 7 s). A sample
/// outside 0.2 % starts the wait again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arrival {
    since_ms: Option<u32>,
}

impl Arrival {
    /// `ms`: the time of this sample on any steady clock.
    pub fn feed(&mut self, clock: u32, khz: u32, ms: u32) -> bool {
        if clock <= FFR_LIMIT_KHZ {
            return u64::from(khz) * 1000 <= u64::from(clock) * 1001;
        }
        if !within(clock, khz) {
            self.since_ms = None;
            return false;
        }
        let since = *self.since_ms.get_or_insert(ms);
        ms.saturating_sub(since) >= ARRIVAL_STABLE_MS
    }
}

/// How long the counter must stay within 0.2 % of a rung's clock, ms (more than one counter
/// update, which come about 1020 ms apart).
pub const ARRIVAL_STABLE_MS: u32 = 1300;
/// Longest wait for `Arrival`, ms: the counter reached 1037000 about 1.9 s after the point in
/// step 14 and updates about once a second.
pub const ARRIVAL_MS: u32 = 8000;
/// Counter samples during the wait, ms apart.
pub const ARRIVAL_GAP_MS: u32 = 100;
/// `gp100_pmu_hold_s` when not given (the module parameter's default), and the most it may be,
/// s. 0 walks back down at once, without a hold.
pub const HOLD_DEFAULT_S: u32 = 90;
pub const HOLD_MAX_S: u32 = 3600;

/// The hold time limit in force for a `gp100_pmu_hold_s` value.
pub const fn hold_limit_s(parameter: u32) -> u32 {
    if parameter > HOLD_MAX_S {
        HOLD_MAX_S
    } else {
        parameter
    }
}

/// Why a hold ended (`HOLD_END`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldEnd {
    /// Unbind or remove: walked down before the firmware stopped.
    Teardown = 1,
    /// `gp100_pmu_hold_s` passed.
    TimeLimit = 2,
    /// The guard latched (it already stopped the PMU and restored both regulators).
    Trip = 3,
    /// The climb did not reach the rung asked for: walked down at once.
    Failure = 4,
    /// `gp100_pmu_hold_s` 0: walked down at once.
    NoHold = 5,
}

/// CRC32 of every value of `LADDER_0A` then `LADDER_09` (clocks, stock, target, recorded; u32
/// little endian), pinned by the tests.
pub const LADDERS_CRC: u32 = 0x66c6_013a;

/// Card 0a (PCI 0000:0a:00.0).
#[rustfmt::skip]
// Stock's 987000 kHz point (recorded once, at 681.25 / 681.25 mV) is left out: it sits at the
// bottom of the clock generator's range. At 681.25 / 687.5 mV the counter wanders around 987.9
// MHz, and one step higher (687.5 / 693.75 mV, `gp100_pmu_margin=1`) the clock does not go
// below 998.9 MHz, so the rung never arrives there.
pub const LADDER_0A: [Rung; 50] = [
    rung([810_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 8),
    rung([1_037_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_063_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_088_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_139_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_164_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_189_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 3),
    rung([1_215_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([1_240_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 3),
    rung([1_265_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_316_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([1_341_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_392_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_442_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_518_000, 1_544_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([1_569_000, 1_569_000, 1_544_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([1_645_000, 1_620_000, 1_594_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_670_000, 1_695_000, 1_645_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 2),
    rung([1_695_000, 1_670_000, 1_620_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_721_000, 1_695_000, 1_645_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_746_000, 1_746_000, 1_695_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_797_000, 1_797_000, 1_746_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_822_000, 1_797_000, 1_746_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_847_000, 1_847_000, 1_797_000, 1_670_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_873_000, 1_847_000, 1_797_000, 1_670_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([1_898_000, 1_898_000, 1_847_000, 1_721_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([1_923_000, 1_898_000, 1_847_000, 1_721_000], [681_250, 681_250], [681_250, 687_500], 2),
    rung([1_949_000, 1_949_000, 1_898_000, 1_771_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([1_974_000, 1_949_000, 1_898_000, 1_771_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([1_999_000, 2_050_000, 1_999_000, 1_847_000], [681_250, 687_500], [681_250, 687_500], 1),
    rung([2_050_000, 2_050_000, 1_999_000, 1_847_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([2_075_000, 2_050_000, 1_999_000, 1_847_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([2_100_000, 2_126_000, 2_075_000, 1_923_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([2_126_000, 2_126_000, 2_075_000, 1_923_000], [681_250, 681_250], [681_250, 687_500], 1),
    rung([2_151_000, 2_126_000, 2_075_000, 1_923_000], [681_250, 687_500], [681_250, 687_500], 3),
    rung([2_176_000, 2_176_000, 2_126_000, 1_974_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([2_202_000, 2_176_000, 2_126_000, 1_974_000], [681_250, 687_500], [681_250, 687_500], 2),
    rung([2_227_000, 2_227_000, 2_176_000, 2_025_000], [693_750, 693_750], [693_750, 693_750], 3),
    rung([2_252_000, 2_227_000, 2_176_000, 2_025_000], [693_750, 693_750], [693_750, 693_750], 3),
    rung([2_278_000, 2_278_000, 2_227_000, 2_050_000], [700_000, 700_000], [700_000, 700_000], 3),
    rung([2_328_000, 2_328_000, 2_278_000, 2_100_000], [712_500, 712_500], [712_500, 712_500], 2),
    rung([2_354_000, 2_328_000, 2_278_000, 2_100_000], [712_500, 712_500], [712_500, 712_500], 2),
    rung([2_379_000, 2_379_000, 2_328_000, 2_151_000], [725_000, 725_000], [725_000, 725_000], 8),
    rung([2_430_000, 2_404_000, 2_354_000, 2_176_000], [731_250, 731_250], [731_250, 731_250], 1),
    rung([2_455_000, 2_455_000, 2_404_000, 2_227_000], [743_750, 743_750], [743_750, 743_750], 1),
    rung([2_505_000, 2_505_000, 2_455_000, 2_252_000], [750_000, 750_000], [750_000, 750_000], 24),
    rung([2_531_000, 2_505_000, 2_455_000, 2_252_000], [750_000, 750_000], [750_000, 750_000], 24),
    rung([2_556_000, 2_505_000, 2_455_000, 2_278_000], [762_500, 762_500], [762_500, 762_500], 4),
    rung([2_581_000, 2_556_000, 2_505_000, 2_328_000], [775_000, 775_000], [775_000, 775_000], 1),
    rung([2_657_000, 2_607_000, 2_556_000, 2_379_000], [793_750, 793_750], [793_750, 793_750], 6),
];

/// Card 09 (PCI 0000:09:00.0).
#[rustfmt::skip]
pub const LADDER_09: [Rung; 47] = [
    rung([810_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 8),
    rung([1_037_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([1_063_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([1_113_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_164_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 3),
    rung([1_189_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_215_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([1_240_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_265_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_316_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 3),
    rung([1_366_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([1_392_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_417_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_442_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_468_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_493_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_518_000, 1_544_000, 1_544_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_620_000, 1_620_000, 1_594_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([1_645_000, 1_620_000, 1_594_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([1_695_000, 1_670_000, 1_620_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_797_000, 1_847_000, 1_797_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_822_000, 1_822_000, 1_771_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_847_000, 1_822_000, 1_771_000, 1_670_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_898_000, 1_923_000, 1_873_000, 1_746_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([1_949_000, 1_923_000, 1_873_000, 1_746_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_974_000, 1_974_000, 1_923_000, 1_797_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([1_999_000, 1_974_000, 1_923_000, 1_797_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([2_025_000, 2_025_000, 1_974_000, 1_822_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([2_050_000, 2_025_000, 1_974_000, 1_822_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([2_075_000, 2_075_000, 2_025_000, 1_873_000], [712_500, 718_750], [712_500, 718_750], 1),
    rung([2_100_000, 2_075_000, 2_025_000, 1_873_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([2_126_000, 2_126_000, 2_075_000, 1_923_000], [712_500, 718_750], [712_500, 718_750], 3),
    rung([2_151_000, 2_126_000, 2_075_000, 1_923_000], [712_500, 718_750], [712_500, 718_750], 2),
    rung([2_176_000, 2_176_000, 2_126_000, 1_974_000], [725_000, 725_000], [725_000, 725_000], 3),
    rung([2_252_000, 2_227_000, 2_176_000, 2_025_000], [731_250, 731_250], [731_250, 731_250], 1),
    rung([2_278_000, 2_278_000, 2_227_000, 2_050_000], [743_750, 743_750], [743_750, 743_750], 3),
    rung([2_303_000, 2_278_000, 2_227_000, 2_050_000], [743_750, 743_750], [743_750, 743_750], 2),
    rung([2_328_000, 2_328_000, 2_278_000, 2_100_000], [750_000, 750_000], [750_000, 750_000], 2),
    rung([2_354_000, 2_328_000, 2_278_000, 2_100_000], [750_000, 750_000], [750_000, 750_000], 2),
    rung([2_379_000, 2_379_000, 2_328_000, 2_151_000], [762_500, 762_500], [762_500, 762_500], 8),
    rung([2_455_000, 2_455_000, 2_404_000, 2_227_000], [781_250, 781_250], [781_250, 781_250], 2),
    rung([2_480_000, 2_455_000, 2_404_000, 2_227_000], [781_250, 781_250], [781_250, 781_250], 9),
    rung([2_505_000, 2_505_000, 2_455_000, 2_252_000], [793_750, 793_750], [793_750, 793_750], 8),
    rung([2_531_000, 2_505_000, 2_455_000, 2_252_000], [793_750, 793_750], [793_750, 793_750], 14),
    rung([2_556_000, 2_505_000, 2_455_000, 2_278_000], [800_000, 800_000], [800_000, 800_000], 4),
    rung([2_581_000, 2_556_000, 2_505_000, 2_328_000], [812_500, 812_500], [812_500, 812_500], 1),
    rung([2_657_000, 2_607_000, 2_556_000, 2_379_000], [831_250, 831_250], [831_250, 831_250], 6),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::gp100_operating_point::{
        window_caps, Direction, FIRST_POINT_KHZ, SECOND_POINT_KHZ, STOCK_MAX_KHZ,
    };

    const BOOT_0A: [u32; RAILS] = [687_500, 693_750];
    const BOOT_09: [u32; RAILS] = [718_750, 725_000];

    /// The state step 9 left on a card: the read-backs, the boot clocks.
    fn boot(uv: [u32; RAILS]) -> Point {
        Point {
            rails: uv.map(|uv| Rail {
                target_uv: uv,
                floor_uv: uv,
            }),
            clocks: [499_573, 1_544_062, 1_544_062, 1_670_624],
        }
    }

    /// The guard window's voltages for holding at `rung` (`guard_parameters`, period 160).
    fn caps(rung: &Rung, boot_uv: [u32; RAILS]) -> [u32; RAILS] {
        let (duty, code) = guard_parameters(rung, boot_uv);
        window_caps(code, duty, 160)
    }

    fn cards() -> [(&'static [Rung], [u32; RAILS]); 2] {
        [(&LADDER_0A, BOOT_0A), (&LADDER_09, BOOT_09)]
    }

    #[test]
    fn ladders_are_stock_points_in_ascending_order() {
        assert_eq!((LADDER_0A.len(), LADDER_09.len()), (50, 47));
        assert_eq!(ladder(0, 0x0a, 0, 0).map(<[Rung]>::len), Some(50));
        assert_eq!(ladder(0, 0x09, 0, 0).map(<[Rung]>::len), Some(47));
        assert_eq!(ladder(0, 0x0b, 0, 0), None);
        assert_eq!(ladder(1, 0x0a, 0, 0), None);
        assert_eq!(ladder(0, 0x0a, 0, 1), None);
        for (ladder, _) in cards() {
            assert_eq!(ladder[0].clocks, FIRST_POINT_KHZ);
            assert_eq!(ladder[ladder.len() - 1].clocks[0], STOCK_MAX_KHZ[0]);
            for pair in ladder.windows(2) {
                assert!(pair[0].clocks[0] < pair[1].clocks[0]);
                for rail in 0..RAILS {
                    assert!(pair[0].target_uv[rail] <= pair[1].target_uv[rail]);
                }
            }
            for rung in ladder {
                assert!(rung.recorded >= 1);
                for (clock, max) in rung.clocks.iter().zip(STOCK_MAX_KHZ) {
                    assert!(*clock > 0 && *clock <= max);
                }
                for rail in 0..RAILS {
                    let (target, stock) = (rung.target_uv[rail], rung.stock_uv[rail]);
                    assert_eq!(target % STEP_UV, 0);
                    assert!(target >= stock && target <= stock + STEP_UV);
                }
            }
        }
        // The second point (step 14) is rung 1 on both cards.
        assert_eq!(LADDER_0A[1].clocks, SECOND_POINT_KHZ);
        assert_eq!(LADDER_09[1].clocks, SECOND_POINT_KHZ);
        // The top rungs: stock's highest point, 793.75 mV on 0a and 831.25 mV on 09.
        assert_eq!(LADDER_0A[49].target_uv, [793_750, 793_750]);
        assert_eq!(LADDER_09[46].target_uv, [831_250, 831_250]);
        assert_eq!(LADDER_0A[49].clocks, STOCK_MAX_KHZ);
        // Rung 0 is one step below the read-backs on both rails of both cards.
        assert_eq!(LADDER_0A[0].target_uv, BOOT_0A.map(|uv| uv - STEP_UV));
        assert_eq!(LADDER_09[0].target_uv, BOOT_09.map(|uv| uv - STEP_UV));
        // Every value of both tables, pinned.
        let mut crc = crate::gpu::gp100_replay::Crc32::new();
        for (ladder, _) in cards() {
            for rung in ladder {
                let words = rung
                    .clocks
                    .iter()
                    .chain(&rung.stock_uv)
                    .chain(&rung.target_uv);
                for word in words.chain(core::iter::once(&u32::from(rung.recorded))) {
                    crc.update(&word.to_le_bytes());
                }
            }
        }
        assert_eq!(crc.finish(), LADDERS_CRC);
    }

    #[test]
    fn every_climb_passes_and_follows_the_order_rule() {
        for (ladder, boot_uv) in cards() {
            for top in 0..ladder.len() {
                let cap = caps(&ladder[top], boot_uv);
                assert_eq!(check_plan(ladder, top, &boot(boot_uv), cap), Ok(()));
            }
            let cap = caps(&ladder[ladder.len() - 1], boot_uv);
            // Into rung 0 both targets fall: the clocks first.
            let (mut at, order) = check_move(ladder, None, 0, &boot(boot_uv), cap).unwrap();
            assert_eq!(order, Order::ClockFirst);
            // Up: always the voltage first; down: always the clocks first.
            for to in 1..ladder.len() {
                let (next, order) = check_move(ladder, Some(to - 1), to, &at, cap).unwrap();
                assert_eq!(order, Order::VoltageFirst);
                assert_eq!(order.domains(), Direction::Up);
                at = next;
            }
            for to in (0..ladder.len() - 1).rev() {
                let (next, order) = check_move(ladder, Some(to + 1), to, &at, cap).unwrap();
                assert_eq!(order, Order::ClockFirst);
                at = next;
            }
            assert_eq!(at, ladder[0].point());
        }
    }

    #[test]
    fn guard_parameters_per_card() {
        // (pwm_cap, vid_floor): the higher of the rung and boot per rail.
        assert_eq!(guard_parameters(&LADDER_0A[0], BOOT_0A), (63, 82));
        assert_eq!(guard_parameters(&LADDER_0A[1], BOOT_0A), (63, 82));
        assert_eq!(guard_parameters(&LADDER_0A[49], BOOT_0A), (79, 65));
        assert_eq!(guard_parameters(&LADDER_09[1], BOOT_09), (68, 77));
        assert_eq!(guard_parameters(&LADDER_09[46], BOOT_09), (85, 59));
        // Within the caps the coordinator gave: 0a duty 80 / code 64, 09 duty 88 / code 56.
        for (ladder, boot_uv, duty_cap, code_floor) in [
            (&LADDER_0A[..], BOOT_0A, 80, 64),
            (&LADDER_09[..], BOOT_09, 88, 56),
        ] {
            for rung in ladder {
                let (duty, code) = guard_parameters(rung, boot_uv);
                assert!(duty <= duty_cap && code >= code_floor);
                let cap = window_caps(code, duty, 160);
                assert!(rung.target_uv[0] <= cap[0] && rung.target_uv[1] <= cap[1]);
            }
        }
    }

    fn code(result: Result<(Point, Order), Refused>) -> u32 {
        result.map_or_else(Refused::code, |_| 0)
    }

    #[test]
    fn every_refusal() {
        let start = boot(BOOT_0A);
        let cap = caps(&LADDER_0A[49], BOOT_0A);
        let at = |rung: usize| LADDER_0A[rung].point();
        let check =
            |from, to, current: &Point, cap| code(check_move(&LADDER_0A, from, to, current, cap));
        assert_eq!(check(None, 0, &start, cap), 0);
        // Past the end.
        assert_eq!(check(Some(49), 50, &at(49), cap), 0x200);
        assert_eq!(
            check_plan(&LADDER_0A, 50, &start, cap).unwrap_err().code(),
            0x200
        );
        // Not the next rung: the first move must go to rung 0, then one rung at a time.
        assert_eq!(check(None, 1, &start, cap), 0x300);
        assert_eq!(check(Some(0), 2, &at(0), cap), 0x300);
        assert_eq!(check(Some(3), 1, &at(3), cap), 0x300);
        assert_eq!(check(Some(2), 2, &at(2), cap), 0x300);
        // A rail above the guard window: the top rung needs duty 79 and code 65.
        let low_cap = caps(&LADDER_0A[48], BOOT_0A);
        assert_eq!(check(Some(48), 49, &at(48), low_cap), 0x700);
        assert_eq!(
            check_plan(&LADDER_0A, 49, &start, low_cap)
                .unwrap_err()
                .code(),
            0x700
        );
        let rail1_cap = [cap[0], low_cap[1]];
        assert_eq!(check(Some(48), 49, &at(48), rail1_cap), 0x701);
        // Wrong direction: a move up that would lower a target, a move down that would raise one.
        assert_eq!(check(Some(1), 2, &at(49), cap), 0x800);
        assert_eq!(check(Some(3), 2, &at(0), cap), 0);
        let mut below = at(0);
        below.rails[1].target_uv -= STEP_UV;
        assert_eq!(check(Some(3), 2, &below, cap), 0x801);
        // Mixed: one rail up, the other down.
        let mut mixed = start;
        mixed.rails[0].target_uv = 650_000;
        mixed.rails[1].target_uv = 750_000;
        assert_eq!(check(None, 0, &mixed, cap), 0x900);
        // Tables that break the rules (never built: the real ones are constants).
        let good = LADDER_0A[1];
        let bad = |change: fn(&mut Rung)| {
            let mut rung = good;
            change(&mut rung);
            let ladder = [LADDER_0A[0], rung];
            code(check_move(&ladder, Some(0), 1, &at(0), cap))
        };
        assert_eq!(bad(|_| {}), 0);
        assert_eq!(bad(|r| r.clocks[0] = CLOCK_CEILING_KHZ[0] + 1), 0x400);
        assert_eq!(bad(|r| r.clocks[3] = CLOCK_CEILING_KHZ[3] + 1), 0x403);
        assert_eq!(bad(|r| r.clocks[2] = 0), 0x402);
        assert_eq!(bad(|r| r.target_uv[1] = r.stock_uv[1] - STEP_UV), 0x501);
        assert_eq!(bad(|r| r.target_uv[0] = r.stock_uv[0] + 2 * STEP_UV), 0x600);
        assert_eq!(bad(|r| r.target_uv[1] = 0), 0xa01);
        assert_eq!(
            Refused {
                reason: Reason::NoLadder,
                index: 0
            }
            .code(),
            0x100
        );
    }

    #[test]
    fn arrival() {
        // At or below the fixed-frequency limit: the counter only has to stay at or below.
        let mut first = Arrival::default();
        assert!(first.feed(810_000, 499_600, 0));
        assert!(!first.feed(810_000, 811_000, 100));
        assert!(first.feed(810_000, 810_810, 200));
        // Step 14 on card 0a: 961710 at 863 ms (no), 1037811 from 1880 ms on, arrived once it
        // has stayed for ARRIVAL_STABLE_MS.
        let mut second = Arrival::default();
        assert!(!second.feed(1_037_000, 597_553, 0));
        assert!(!second.feed(1_037_000, 961_710, 863));
        assert!(!second.feed(1_037_000, 1_037_811, 1880));
        assert!(!second.feed(1_037_000, 1_037_810, 2904));
        assert!(second.feed(1_037_000, 1_037_810, 3180));
        // A steady clock that repeats one value arrives too.
        let mut steady = Arrival::default();
        assert!(!steady.feed(1_037_000, 1_037_810, 100));
        assert!(!steady.feed(1_037_000, 1_037_810, 1399));
        assert!(steady.feed(1_037_000, 1_037_810, 1400));
        // A value outside 0.2 % starts the wait again.
        let mut again = Arrival::default();
        for (khz, ms, arrived) in [
            (1_037_811, 0, false),
            (1_030_000, 1000, false),
            (1_037_100, 2000, false),
            (1_036_990, 3299, false),
            (1_036_990, 3300, true),
        ] {
            assert_eq!(again.feed(1_037_000, khz, ms), arrived, "{khz} at {ms}");
        }
        assert!(within(2_657_000, 2_657_789));
        assert!(within(987_000, 988_010));
        assert!(!within(2_657_000, 2_662_315));
        assert!(!within(1_037_000, 1_063_000));
    }

    #[test]
    fn margin() {
        // Card 0a with one step: rung 0 is the boot voltage, rung 36 one step above the table,
        // the top rung 800 mV (NVIDIA's own regulator maximum on that card, duty 80 / code 64).
        let (rungs, boot_uv) = cards()[0];
        let current = boot(boot_uv);
        let top = rungs.len() - 1;
        assert_eq!(
            rungs[0].point_with(STEP_UV).rails.map(|r| r.target_uv),
            boot_uv
        );
        assert_eq!(
            rungs[top].point_with(STEP_UV).rails.map(|r| r.target_uv),
            [800_000; RAILS]
        );
        assert_eq!(
            check_plan_with(rungs, top, &current, [800_000; RAILS], STEP_UV),
            Ok(())
        );
        // The guard window still bounds it: one step short of the top rung's raised target.
        assert_eq!(
            check_plan_with(rungs, top, &current, [793_750; RAILS], STEP_UV).map_err(|r| r.reason),
            Err(Reason::AboveCap)
        );
        // No more than MARGIN_MAX_STEPS whole steps.
        for margin_uv in [4 * STEP_UV, STEP_UV + 1] {
            assert_eq!(
                check_plan_with(rungs, 0, &current, [900_000; RAILS], margin_uv)
                    .map_err(|r| r.reason),
                Err(Reason::Margin)
            );
        }
        // Card 09 with three steps: the top rung is 850 mV (duty 88 / code 56).
        let (rungs, boot_uv) = cards()[1];
        let top = rungs.len() - 1;
        assert_eq!(
            rungs[top]
                .point_with(3 * STEP_UV)
                .rails
                .map(|r| r.target_uv),
            [850_000; RAILS]
        );
        assert_eq!(
            check_plan_with(rungs, top, &boot(boot_uv), [850_000; RAILS], 3 * STEP_UV),
            Ok(())
        );
        // Without a margin nothing changes.
        assert_eq!(rungs[top].point_with(0), rungs[top].point());
    }

    /// The plan of a card in the tests (as `plan` gives it for its address).
    fn card_plan(bus: u8) -> Plan {
        plan(0, bus, 0, 0).unwrap()
    }

    #[test]
    fn plans_per_card() {
        let (a, b) = (card_plan(0x0a), card_plan(0x09));
        assert_eq!((a.top, b.top), (46, 43));
        assert_eq!(a.rungs[a.top].clocks[0], PLAN_TOP_KHZ);
        assert_eq!(b.rungs[b.top].clocks[0], PLAN_TOP_KHZ);
        assert_eq!((a.margin_uv, b.margin_uv), (12_500, 12_500));
        assert_eq!((a.outer_uv, b.outer_uv), (800_000, 850_000));
        assert_eq!(plan(0, 0x0b, 0, 0), None);
        assert_eq!(outer_limit_uv(0, 0x0a, 0, 1), None);
        // The top targets: what both cards reached (762.5 mV on 0a, 806.25 mV on 09).
        let top = |plan: Plan| plan.rungs[plan.top].point_with(plan.margin_uv);
        assert_eq!(top(a).rails.map(|r| r.target_uv), [762_500; RAILS]);
        assert_eq!(top(b).rails.map(|r| r.target_uv), [806_250; RAILS]);
        // Stock's clocks there, unchanged.
        assert_eq!(top(a).clocks, [2_531_000, 2_505_000, 2_455_000, 2_252_000]);
        assert_eq!(top(b).clocks, top(a).clocks);
    }

    #[test]
    fn plan_window_per_card() {
        // The outer limits as duty / code: 800 mV = duty 80 / code 64, 850 mV = 88 / 56.
        assert_eq!(outer_bounds(800_000, 160), (80, 64));
        assert_eq!(outer_bounds(850_000, 160), (88, 56));
        // Between steps: the duty rounds down and the code up (never above the limit).
        assert_eq!(outer_bounds(803_000, 160), (80, 64));
        let (a, b) = (card_plan(0x0a), card_plan(0x09));
        // The window is the top target with the margin: 762.5 mV (duty 74 / code 70) on 0a,
        // 806.25 mV (duty 81 / code 63) on 09.
        assert_eq!(plan_window(&a, BOOT_0A, 160, 0, 0), (74, 70));
        assert_eq!(plan_window(&b, BOOT_09, 160, 0, 0), (81, 63));
        assert_eq!(window_caps(70, 74, 160), [762_500; RAILS]);
        assert_eq!(window_caps(63, 81, 160), [806_250; RAILS]);
        // The parameters only tighten.
        assert_eq!(plan_window(&a, BOOT_0A, 160, 70, 0), (70, 70));
        assert_eq!(plan_window(&a, BOOT_0A, 160, 100, 0), (74, 70));
        assert_eq!(plan_window(&a, BOOT_0A, 160, 0, 75), (74, 75));
        assert_eq!(plan_window(&a, BOOT_0A, 160, 0, 40), (74, 70));
        // Boot above the top target (never seen): the window keeps the boot voltage, but never
        // past the outer limit.
        assert_eq!(plan_window(&a, [900_000; RAILS], 160, 0, 0), (80, 64));
        let high = Plan {
            outer_uv: 750_000,
            ..a
        };
        assert_eq!(plan_window(&high, BOOT_0A, 160, 0, 0), (72, 72));
        // The outer limit applies to the ladder's own parameters too.
        assert_eq!(within_outer(100, 40, 800_000, 160, 0, 0), (80, 64));
        assert_eq!(within_outer(70, 75, 800_000, 160, 0, 0), (70, 75));
    }

    #[test]
    fn every_plan_jumps_up_and_back() {
        for (plan, boot_uv) in [(card_plan(0x0a), BOOT_0A), (card_plan(0x09), BOOT_09)] {
            let (duty, code) = plan_window(&plan, boot_uv, 160, 0, 0);
            let cap = window_caps(code, duty, 160);
            let (rungs, top, margin) = (plan.rungs, plan.top, plan.margin_uv);
            let start = boot(boot_uv);
            assert_eq!(check_jump_plan(rungs, top, &start, cap, margin), Ok(()));
            // Into rung 0, which is one step above boot with the margin: the voltage first.
            let (zero, order) = check_jump(rungs, None, 0, &start, cap, margin).unwrap();
            assert_eq!(zero, rungs[0].point_with(margin));
            assert_eq!(order, Order::VoltageFirst);
            // Up in one move: the voltage first; down in one move: the clocks first.
            let (high, order) = check_jump(rungs, Some(0), top, &zero, cap, margin).unwrap();
            assert_eq!(high, rungs[top].point_with(margin));
            assert_eq!(order, Order::VoltageFirst);
            assert_eq!(order.domains(), Direction::Up);
            let (back, order) = check_jump(rungs, Some(top), 0, &high, cap, margin).unwrap();
            assert_eq!(back, zero);
            assert_eq!(order, Order::ClockFirst);
            // Every voltage of the plan within the card's outer limit.
            assert!(high
                .rails
                .iter()
                .all(|rail| rail.target_uv <= plan.outer_uv));
            // One step less of window refuses the plan before anything is sent.
            let short = cap.map(|uv| uv - STEP_UV);
            assert_eq!(
                check_jump_plan(rungs, top, &start, short, margin).map_err(|r| r.reason),
                Err(Reason::AboveCap)
            );
        }
    }

    #[test]
    fn jump_refusals() {
        let plan = card_plan(0x0a);
        let (rungs, top, margin) = (plan.rungs, plan.top, plan.margin_uv);
        let cap = [800_000; RAILS];
        let at = |rung: usize| rungs[rung].point_with(margin);
        let jump =
            |from, to, current: &Point| code(check_jump(rungs, from, to, current, cap, margin));
        // Only into rung 0, from rung 0 up, or down to rung 0.
        assert_eq!(jump(None, top, &boot(BOOT_0A)), 0x300);
        assert_eq!(jump(Some(0), 0, &at(0)), 0x300);
        assert_eq!(jump(Some(3), 5, &at(3)), 0x300);
        assert_eq!(jump(Some(top), 1, &at(top)), 0x300);
        assert_eq!(jump(Some(0), rungs.len(), &at(0)), 0x200);
        assert_eq!(jump(Some(rungs.len()), 0, &at(0)), 0x300);
        // Direction: up must not lower a target, down must not raise one.
        assert_eq!(jump(Some(0), top, &at(top + 1)), 0x800);
        assert_eq!(jump(Some(top), 0, &boot([650_000; RAILS])), 0x800);
        // The margin rules as for the ladder.
        assert_eq!(
            code(check_jump(rungs, Some(0), top, &at(0), cap, 4 * STEP_UV)),
            0xb00
        );
        assert_eq!(
            check_jump_plan(rungs, rungs.len(), &boot(BOOT_0A), cap, margin)
                .unwrap_err()
                .code(),
            0x200
        );
        assert_eq!(
            check_jump_plan(rungs, 0, &boot(BOOT_0A), cap, margin),
            Ok(())
        );
        assert_eq!(
            Refused {
                reason: Reason::NoPlan,
                index: 0
            }
            .code(),
            0xc00
        );
    }

    #[test]
    fn perf_parameter() {
        assert_eq!(Perf::from_parameter(0), Some(Perf::Off));
        assert_eq!(Perf::from_parameter(1), Some(Perf::UntilTeardown));
        assert_eq!(Perf::from_parameter(2), Some(Perf::TimeLimit));
        assert_eq!(Perf::from_parameter(3), None);
        assert_eq!(Perf::UntilTeardown.hold_limit_s(90), HOLD_UNTIL_TEARDOWN);
        assert_eq!(Perf::UntilTeardown.hold_limit_s(0), HOLD_UNTIL_TEARDOWN);
        assert_eq!(Perf::TimeLimit.hold_limit_s(30), 30);
        assert_eq!(Perf::TimeLimit.hold_limit_s(100_000), HOLD_MAX_S);
        assert_eq!(Perf::Off.hold_limit_s(0), 0);
    }

    #[test]
    fn hold_limit() {
        assert_eq!(hold_limit_s(HOLD_DEFAULT_S), 90);
        assert_eq!(hold_limit_s(0), 0);
        assert_eq!(hold_limit_s(100_000), HOLD_MAX_S);
    }
}
