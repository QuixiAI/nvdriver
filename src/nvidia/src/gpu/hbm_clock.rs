//! Live GV100 (Tesla V100) HBM2 memory-clock unlocker.
//!
//! Raises GV100 HBM2 memory clock from NVIDIA's driver-locked 877.5 MHz (`NDIV = 65`)
//! to 1053.0 MHz (`NDIV = 78`, +20% bandwidth, default) or 1080.0 MHz (`NDIV = 80`, +23%)
//! via a single write to the write-only multicast HBM PLL coefficient register `0x98BC98`,
//! with full `PMC_BOOT_0` canary, PRI-ring read-guard, 16-partition lock polling, readback
//! verification, and automatic rollback on failure.
//!
//! Hardware register map & safety invariants derived from `FBR-RAM-Downloader` (`v100-unlock`, MIT).
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
pub use crate::gpu::ga100_platform::{
    decode_memsys_static_config_fbpa_ecc, read_ga100_dram_ecc_fuse_enabled,
    resolve_ga100_hbm_ecc_enabled, Ga100DdllRecalReport, Ga100DdllRecalState,
    GA100_FBPA_BCAST_DDLL_CAL, GA100_FBPA_BCAST_DDLL_ST0, GA100_FBPA_BCAST_DDLL_ST1,
    GA100_FBPA_DDLL_CAL_TRIGGER_BIT, GA100_FUSE_FEATURE_READOUT,
    GA100_FUSE_FEATURE_READOUT_ECC_DRAM_BIT, GA100_HBM_NDIV_MAX_NO_DDLL, GA100_HBM_NDIV_MAX_NO_ECC,
};
use crate::gpu::ga100_platform::{
    Ga100HbmRuntimeController, HbmPllError, MmioOps, RollbackStatus, GA100_HBM_NDIV_STOCK,
};
use crate::gpu::registers::RegisterIo;

/// `NV_PMC_BOOT_0` chip-ID canary register (`0x000000`).
pub const PMC_BOOT_0: u32 = 0x0000_0000;
/// Expected `NV_PMC_BOOT_0` value on GV100 (`Tesla V100`).
pub const BOOT0_GV100: u32 = 0x1400_00a1;

/// Write-only multicast HBM PLL coefficient register (`0x98BC98`): one write updates all
/// 16 FBPA memory partitions simultaneously. NEVER read `0x988000..0x98C000` (hangs PRI ring).
pub const HBMPLL_COEFF_MC: u32 = 0x0098_bc98;
pub const NO_READ_START: u32 = 0x0098_8000;
pub const NO_READ_END: u32 = 0x0098_c000;

/// 16 FBPA memory partitions across 4 HBM2 stacks on GV100.
pub const FBPA_COUNT: usize = 16;
pub const FBPA_CFG_BASE: u32 = 0x0090_3c90;
pub const FBPA_COEFF_BASE: u32 = 0x0090_3c98;
pub const FBPA_STRIDE: u32 = 0x4000;
/// `PLL_LOCK` bit in `FBPA_CFG` (`bit 5`).
pub const CFG_PLL_LOCK: u32 = 1 << 5;

/// 8 HBM PLLs (each driving 2 partitions), each with a 36-bit free-running DRAM cycle counter.
pub const HBM_PLL_COUNT: usize = 8;
pub const DRAM_COUNTER_BASE: u32 = 0x0013_0000;
pub const DRAM_COUNTER_STRIDE: u32 = 0x100;

/// Stock GV100 HBM PLL dividers (`MHz = 27.0 * NDIV / MDIV / PLDIV = 13.5 * NDIV`).
pub const STOCK_MDIV: u8 = 2;
pub const STOCK_PLDIV: u8 = 1;
/// Lowest stock NDIV (V100-FHHL: 810.0 MHz).
pub const MIN_STOCK_NDIV: u8 = 60;
/// Default daily target NDIV (`78` = 1053.0 MHz, +20% bandwidth over 877.5 MHz).
pub const DEFAULT_TARGET_NDIV: u8 = 78;
/// Sprint target NDIV (`80` = 1080.0 MHz, +23% bandwidth).
pub const SPRINT_TARGET_NDIV: u8 = 80;
/// Hard safety ceiling (`82` = 1107.0 MHz, V100S factory spec).
pub const MAX_SAFE_NDIV: u8 = 82;

const LOCK_POLL_US: u32 = 20;
const LOCK_TIMEOUT_POLLS: u32 = 25_000; // 500 ms

#[inline]
pub const fn fbpa_cfg(i: usize) -> u32 {
    FBPA_CFG_BASE + (i as u32) * FBPA_STRIDE
}

#[inline]
pub const fn fbpa_coeff(i: usize) -> u32 {
    FBPA_COEFF_BASE + (i as u32) * FBPA_STRIDE
}

#[inline]
pub const fn dram_counter_lo(j: usize) -> u32 {
    DRAM_COUNTER_BASE + (j as u32) * DRAM_COUNTER_STRIDE + 0x34
}

#[inline]
pub const fn dram_counter_hi(j: usize) -> u32 {
    DRAM_COUNTER_BASE + (j as u32) * DRAM_COUNTER_STRIDE + 0x38
}

#[inline]
pub const fn is_bus_error(val: u32) -> bool {
    val == u32::MAX || (val & 0xfff0_0000) == 0xbad0_0000
}

#[inline]
pub const fn is_forbidden_read(off: u32) -> bool {
    off >= NO_READ_START && off < NO_READ_END
}

/// GV100 HBM PLL coefficient: `PLDIV` in `[21:16]`, `NDIV` in `[15:8]`, `MDIV` in `[7:0]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HbmCoeff(pub u32);

impl HbmCoeff {
    #[inline]
    pub const fn mdiv(self) -> u8 {
        self.0 as u8
    }

    #[inline]
    pub const fn ndiv(self) -> u8 {
        (self.0 >> 8) as u8
    }

    #[inline]
    pub const fn pldiv(self) -> u8 {
        ((self.0 >> 16) & 0x3f) as u8
    }

    #[inline]
    pub const fn with_ndiv(self, ndiv: u8) -> Self {
        Self((self.0 & !0xff00) | ((ndiv as u32) << 8))
    }

    /// Frequency in kHz (`27_000 * NDIV / (MDIV * PLDIV)`).
    #[inline]
    pub const fn khz(self) -> u32 {
        let m = if self.mdiv() == 0 {
            1
        } else {
            self.mdiv() as u32
        };
        let p = if self.pldiv() == 0 {
            1
        } else {
            self.pldiv() as u32
        };
        (27_000u32 * (self.ndiv() as u32)) / (m * p)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HbmUnlockStatus {
    /// Disabled (`target_ndiv == 0`) or non-GV100 silicon.
    Skipped,
    /// Card is already at or above `target_ndiv` (e.g. V100S at 1107 MHz).
    AlreadyAtOrAbove { current: HbmCoeff },
    /// Successfully raised HBM2 clock and verified lock + readback on all 16 partitions.
    Unlocked {
        from: HbmCoeff,
        to: HbmCoeff,
        lock_us: u32,
    },
    /// Survey/lock/readback failed; card was left untouched or rolled back to `from`.
    FailedRolledBack,
}

fn safe_read(io: &mut impl RegisterIo, off: u32) -> Option<u32> {
    if is_forbidden_read(off) {
        return None;
    }
    let v = io.read32(off).ok()?;
    if is_bus_error(v) {
        return None;
    }
    Some(v)
}

fn check_canary(io: &mut impl RegisterIo) -> bool {
    safe_read(io, PMC_BOOT_0) == Some(BOOT0_GV100)
}

/// Surveys all 16 GV100 FBPA partitions; returns `Some(coeff)` iff all 16 are locked,
/// agree on the same coefficient, and pass `PMC_BOOT_0` canary before and after.
pub fn survey_gv100_hbm(io: &mut impl RegisterIo) -> Option<HbmCoeff> {
    if !check_canary(io) {
        return None;
    }
    let mut first = 0u32;
    for i in 0..FBPA_COUNT {
        let cfg = safe_read(io, fbpa_cfg(i))?;
        let coeff = safe_read(io, fbpa_coeff(i))?;
        if (cfg & CFG_PLL_LOCK) == 0 {
            return None;
        }
        if i == 0 {
            first = coeff;
        } else if coeff != first {
            return None;
        }
    }
    if !check_canary(io) {
        return None;
    }
    Some(HbmCoeff(first))
}

fn program_coeff(
    io: &mut impl RegisterIo,
    coeff: HbmCoeff,
    mut delay_us: impl FnMut(u32),
) -> Option<u32> {
    if !check_canary(io) {
        return None;
    }
    io.write32(HBMPLL_COEFF_MC, coeff.0).ok()?;
    let _ = safe_read(io, fbpa_coeff(0))?;
    if !check_canary(io) {
        return None;
    }
    let mut elapsed_us = 0u32;
    for _ in 0..LOCK_TIMEOUT_POLLS {
        let mut all_locked = true;
        for i in 0..FBPA_COUNT {
            match safe_read(io, fbpa_cfg(i)) {
                Some(cfg) if (cfg & CFG_PLL_LOCK) != 0 => {}
                _ => {
                    all_locked = false;
                    break;
                }
            }
        }
        if all_locked {
            let confirmed = survey_gv100_hbm(io)?;
            if confirmed == coeff {
                return Some(elapsed_us);
            }
            return None;
        }
        delay_us(LOCK_POLL_US);
        elapsed_us = elapsed_us.saturating_add(LOCK_POLL_US);
    }
    None
}

/// Attempts to raise a GV100 card's HBM2 clock to `target_ndiv` (default `78` = 1053 MHz).
///
/// - Returns `Skipped` if `target_ndiv == 0` or the card is not a GV100.
/// - Clamps `target_ndiv` to `MAX_SAFE_NDIV` (`82` = 1107 MHz).
/// - Never lowers a card already at or above `target_ndiv`.
/// - Automatically rolls back to `from` if lock or readback fails.
pub fn unlock_gv100_hbm(
    io: &mut impl RegisterIo,
    target_ndiv: u8,
    mut delay_us: impl FnMut(u32),
) -> HbmUnlockStatus {
    if target_ndiv == 0 || !check_canary(io) {
        return HbmUnlockStatus::Skipped;
    }
    let target = target_ndiv.min(MAX_SAFE_NDIV);
    let Some(from) = survey_gv100_hbm(io) else {
        return HbmUnlockStatus::FailedRolledBack;
    };
    if from.mdiv() != STOCK_MDIV
        || from.pldiv() != STOCK_PLDIV
        || from.ndiv() < MIN_STOCK_NDIV
        || from.ndiv() > MAX_SAFE_NDIV
    {
        return HbmUnlockStatus::Skipped;
    }
    if from.ndiv() >= target {
        return HbmUnlockStatus::AlreadyAtOrAbove { current: from };
    }
    let to = from.with_ndiv(target);
    match program_coeff(io, to, &mut delay_us) {
        Some(lock_us) => HbmUnlockStatus::Unlocked { from, to, lock_us },
        None => {
            let _ = program_coeff(io, from, &mut delay_us);
            HbmUnlockStatus::FailedRolledBack
        }
    }
}

/// Restores a GV100 card's HBM2 clock back to `original` on driver teardown.
pub fn restore_gv100_hbm(
    io: &mut impl RegisterIo,
    original: HbmCoeff,
    delay_us: impl FnMut(u32),
) -> bool {
    program_coeff(io, original, delay_us).is_some()
}

/// Stock GA100 / CMP 170HX HBM2e NDIV (`45` = 1215 MHz).
pub const STOCK_GA100_NDIV: u8 = GA100_HBM_NDIV_STOCK;
/// Default cooldown between automatic GA100 HBM backoff steps (10 seconds in nanoseconds).
/// Faults arriving inside this cooldown window are absorbed/dropped as part of the same burst.
pub const DEFAULT_HBM_BACKOFF_COOLDOWN_NS: u64 = 10_000_000_000;
/// Deduplication window (500 ms) so one hardware incident emitting both `OS_ERROR_LOG` and
/// one or more `RC_TRIGGERED` events with the same Xid increments the per-GPU fault epoch once.
pub const HBM_INCIDENT_DEDUPE_NS: u64 = 500_000_000;

/// GA100 / CMP 170HX descending HBM2e auto-backoff ladder (`27 MHz * NDIV`):
/// 1539 -> 1512 -> 1485 -> 1431 -> 1377 -> 1323 -> 1215 MHz.
pub const GA100_HBM_BACKOFF_LADDER: [u8; 7] = [57, 56, 55, 53, 51, 49, 45];

/// GSP-RM async event function IDs decoded by [`record_gsp_hbm_event`], sourced directly from
/// `ga100_intr::gsp_event_func::RC_TRIGGERED` (`0x1004`) and `gsp_rpc::event::OS_ERROR_LOG` (`0x1006`).
pub const GSP_EVENT_RC_TRIGGERED: u32 = crate::gpu::ga100_intr::gsp_event_func::RC_TRIGGERED;
pub const GSP_EVENT_OS_ERROR_LOG: u32 = crate::gpu::gsp_rpc::event::OS_ERROR_LOG;

const _: () = assert!(GSP_EVENT_RC_TRIGGERED == 0x1004);
const _: () = assert!(GSP_EVENT_OS_ERROR_LOG == 0x1006);

/// Returns `true` ONLY for NVIDIA Xid codes that indicate HBM/memory-integrity hardware
/// instability (double-bit ECC, FB/memory errors, row remapper, SRAM/contained/uncontained ECC).
/// Application/channel errors (13, 31, 43, 45, 69), PMU errors (61, 62), bus drops (79),
/// GSP faults (119, 120), and undefined codes (56, 57) return `false`.
#[inline]
pub const fn is_hbm_instability_xid(xid: u32) -> bool {
    matches!(xid, 48 | 58 | 63 | 64 | 92 | 94 | 95)
}

/// Per-GPU slot in [`PerGpuHbmFaultTable`].
struct GpuFaultSlot {
    gpu_id: AtomicU32,
    epoch: AtomicU32,
    last_xid: AtomicU32,
    last_record_ns: AtomicU64,
}

impl GpuFaultSlot {
    const fn new() -> Self {
        Self {
            gpu_id: AtomicU32::new(0),
            epoch: AtomicU32::new(0),
            last_xid: AtomicU32::new(0),
            last_record_ns: AtomicU64::new(0),
        }
    }
}

/// Lock-free per-GPU memory-integrity fault epoch table for GA100 / CMP 170HX opt-in
/// auto-backoff. Safe to update from IRQ or process context without acquiring driver mutexes.
/// Faults on one GPU never affect another GPU, and same-Xid events within
/// [`HBM_INCIDENT_DEDUPE_NS`] (e.g. `OS_ERROR_LOG` + `RC_TRIGGERED` for one DBE) are counted once.
pub struct PerGpuHbmFaultTable<const N: usize> {
    lock: AtomicBool,
    slots: [GpuFaultSlot; N],
}

impl<const N: usize> PerGpuHbmFaultTable<N> {
    pub const fn new() -> Self {
        Self {
            lock: AtomicBool::new(false),
            slots: [const { GpuFaultSlot::new() }; N],
        }
    }

    #[inline]
    fn with_lock<R>(&self, f: impl FnOnce(&[GpuFaultSlot; N]) -> R) -> R {
        while self
            .lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        let res = f(&self.slots);
        self.lock.store(false, Ordering::Release);
        res
    }

    fn find_slot_locked(slots: &[GpuFaultSlot; N], gpu_id: u32) -> Option<usize> {
        if gpu_id == 0 {
            return None;
        }
        let mut i = 0usize;
        while i < N {
            if slots[i].gpu_id.load(Ordering::Relaxed) == gpu_id {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    fn find_or_claim_slot_locked(slots: &[GpuFaultSlot; N], gpu_id: u32) -> Option<usize> {
        if gpu_id == 0 {
            return None;
        }
        if let Some(idx) = Self::find_slot_locked(slots, gpu_id) {
            return Some(idx);
        }
        let mut i = 0usize;
        while i < N {
            if slots[i].gpu_id.load(Ordering::Relaxed) == 0 {
                slots[i].gpu_id.store(gpu_id, Ordering::Relaxed);
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// Records a memory-integrity Xid for `gpu_id` at monotonic timestamp `now_ns`.
    /// Returns `Some(new_epoch)` if this starts a new incident, or `None` if `gpu_id == 0`,
    /// `!is_hbm_instability_xid(xid)`, the table is full, or the same `xid` was already
    /// recorded on `gpu_id` within [`HBM_INCIDENT_DEDUPE_NS`].
    pub fn record_xid_at(&self, gpu_id: u32, xid: u32, now_ns: u64) -> Option<u32> {
        if !is_hbm_instability_xid(xid) {
            return None;
        }
        self.with_lock(|slots| {
            let idx = Self::find_or_claim_slot_locked(slots, gpu_id)?;
            let slot = &slots[idx];
            let stamped = now_ns.max(1);
            let prev_ns = slot.last_record_ns.load(Ordering::Relaxed);
            let prev_xid = slot.last_xid.load(Ordering::Relaxed);
            if prev_ns != 0
                && prev_xid == xid
                && stamped.saturating_sub(prev_ns) < HBM_INCIDENT_DEDUPE_NS
            {
                return None;
            }
            slot.last_xid.store(xid, Ordering::Relaxed);
            slot.last_record_ns.store(stamped, Ordering::Relaxed);
            let prev = slot.epoch.load(Ordering::Relaxed);
            let next = prev.wrapping_add(1);
            slot.epoch.store(next, Ordering::Relaxed);
            Some(next)
        })
    }

    /// Returns the current memory-integrity fault epoch for `gpu_id` (0 if unseen).
    pub fn epoch(&self, gpu_id: u32) -> u32 {
        self.with_lock(|slots| match Self::find_slot_locked(slots, gpu_id) {
            Some(idx) => slots[idx].epoch.load(Ordering::Relaxed),
            None => 0,
        })
    }

    /// Returns the most recent memory-integrity Xid recorded for `gpu_id` (0 if none).
    pub fn last_xid(&self, gpu_id: u32) -> u32 {
        self.with_lock(|slots| match Self::find_slot_locked(slots, gpu_id) {
            Some(idx) => slots[idx].last_xid.load(Ordering::Relaxed),
            None => 0,
        })
    }

    /// Resets fault counters and releases the slot for `gpu_id` on teardown/remove so
    /// repeated rebinds or >32 distinct BDFs never exhaust the table.
    pub fn clear_gpu(&self, gpu_id: u32) {
        self.with_lock(|slots| {
            if let Some(idx) = Self::find_slot_locked(slots, gpu_id) {
                slots[idx].last_xid.store(0, Ordering::Relaxed);
                slots[idx].last_record_ns.store(0, Ordering::Relaxed);
                slots[idx].epoch.store(0, Ordering::Relaxed);
                slots[idx].gpu_id.store(0, Ordering::Relaxed);
            }
        });
    }
}

/// Minimum payload lengths for `OS_ERROR_LOG` (`0x1006`, 16-byte header before text) and
/// `RC_TRIGGERED` (`0x1004`, `exceptType` at offset `0x10..0x14` in both 580 and 615 headers).
pub const GSP_OS_ERROR_LOG_MIN_LEN: usize = 0x10;
pub const GSP_RC_TRIGGERED_MIN_LEN: usize = 0x14;

/// Single-source GSP-RM event -> HBM memory-integrity Xid decoder shared by all kernel event
/// call sites (`OS_ERROR_LOG` `0x1006` and `RC_TRIGGERED` `0x1004`) and unit tests.
/// Returns `Some(xid)` only when the event ID, payload length gate, and [`is_hbm_instability_xid`]
/// filter all pass.
#[inline]
pub fn hbm_incident_from_gsp_event(gsp_event_func: u32, payload: &[u8]) -> Option<u32> {
    let xid = match gsp_event_func {
        GSP_EVENT_OS_ERROR_LOG => {
            if payload.len() < GSP_OS_ERROR_LOG_MIN_LEN {
                return None;
            }
            u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
        }
        GSP_EVENT_RC_TRIGGERED => {
            // RcTriggeredHeader: except_type is at byte offset 0x10 (after engine, chid, gfid, except_level).
            if payload.len() < GSP_RC_TRIGGERED_MIN_LEN {
                return None;
            }
            u32::from_le_bytes([payload[0x10], payload[0x11], payload[0x12], payload[0x13]])
        }
        _ => return None,
    };
    if is_hbm_instability_xid(xid) {
        Some(xid)
    } else {
        None
    }
}

/// Decodes an unsolicited GSP-RM event (`OS_ERROR_LOG` `0x1006` or `RC_TRIGGERED` `0x1004`)
/// via [`hbm_incident_from_gsp_event`] and records at most one per-GPU memory-integrity incident
/// within [`HBM_INCIDENT_DEDUPE_NS`].
/// Returns `Some((xid, new_epoch))` when a new incident was recorded.
pub fn record_gsp_hbm_event<const N: usize>(
    table: &PerGpuHbmFaultTable<N>,
    gpu_id: u32,
    gsp_event_func: u32,
    payload: &[u8],
    now_ns: u64,
) -> Option<(u32, u32)> {
    let xid = hbm_incident_from_gsp_event(gsp_event_func, payload)?;
    let epoch = table.record_xid_at(gpu_id, xid, now_ns)?;
    Some((xid, epoch))
}

#[inline]
const fn next_ladder_step(ladder: &[u8], active_ndiv: u8, floor_ndiv: u8) -> u8 {
    let mut i = 0usize;
    while i < ladder.len() {
        let candidate = ladder[i];
        if candidate < active_ndiv && candidate >= floor_ndiv {
            return candidate;
        }
        i += 1;
    }
    floor_ndiv
}

/// Per-GPU GA100 / CMP 170HX opt-in HBM2e auto-backoff state machine.
///
/// Stored inside heap-allocated `GspWorkspace` (keeping `Ga100HbmRuntimeController` at 24 B).
/// Tracks requested vs active NDIV separately, enforces `floor_ndiv` seeded from
/// `Ga100HbmRuntimeController::restore_target_ndiv()` (so non-`0x2082` SKUs never step below
/// their own stock boot clock), updates state/counts/cooldown ONLY on hardware success, drops
/// burst faults arriving during the 10-second cooldown window, and locks out further automatic
/// steps after any hardware drift, live-readback failure, fatal session, post-write error, or
/// closed PLM until root writes a manual target with verified hardware state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ga100HbmAutoBackoff {
    pub floor_ndiv: u8,
    pub requested_ndiv: u8,
    pub active_ndiv: u8,
    pub locked_out: bool,
    pub seen_epoch: u32,
    pub attempts: u32,
    pub successes: u32,
    pub failures: u32,
    pub last_xid: u32,
    pub last_backoff_ns: u64,
    pub cooldown_ns: u64,
}

impl Ga100HbmAutoBackoff {
    /// Initializes per-GPU GA100 auto-backoff state with an explicit `floor_ndiv`
    /// (seeded from `Ga100HbmRuntimeController::backoff_floor_ndiv()` / `restore_target_ndiv()`).
    pub const fn new(
        floor_ndiv: u8,
        requested_ndiv: u8,
        active_ndiv: u8,
        initial_epoch: u32,
    ) -> Self {
        Self {
            floor_ndiv,
            requested_ndiv,
            active_ndiv,
            locked_out: false,
            seen_epoch: initial_epoch,
            attempts: 0,
            successes: 0,
            failures: 0,
            last_xid: 0,
            last_backoff_ns: 0,
            cooldown_ns: DEFAULT_HBM_BACKOFF_COOLDOWN_NS,
        }
    }

    /// Records a verified manual sysfs / module-param apply, clearing any prior lockout
    /// and updating `requested_ndiv` and `active_ndiv` separately.
    pub fn record_manual_apply(&mut self, requested_ndiv: u8, applied_ndiv: u8, cur_epoch: u32) {
        self.requested_ndiv = requested_ndiv;
        self.active_ndiv = applied_ndiv;
        self.seen_epoch = cur_epoch;
        self.locked_out = false;
    }

    /// Syncs `active_ndiv` from a hardware COEFF readback after a failed manual write.
    pub fn sync_active_after_manual_error(&mut self, resynced_ndiv: u8) {
        self.active_ndiv = resynced_ndiv;
    }

    /// Evaluates whether a GA100 automatic backoff step should run without mutating
    /// `active_ndiv`, `attempts`, `successes`, `failures`, or `last_backoff_ns`.
    /// Note: faults arriving within `cooldown_ns` of the last successful step are absorbed
    /// (dropped) so one fault burst produces at most one ladder step.
    pub fn plan_backoff(&mut self, auto_enabled: bool, cur_epoch: u32, now_ns: u64) -> Option<u8> {
        if !auto_enabled {
            self.seen_epoch = cur_epoch;
            return None;
        }
        if self.locked_out || cur_epoch == self.seen_epoch {
            return None;
        }
        if self.active_ndiv <= self.floor_ndiv {
            self.seen_epoch = cur_epoch;
            return None;
        }
        if self.last_backoff_ns != 0
            && now_ns.saturating_sub(self.last_backoff_ns) < self.cooldown_ns
        {
            self.seen_epoch = cur_epoch;
            return None;
        }
        let target = next_ladder_step(&GA100_HBM_BACKOFF_LADDER, self.active_ndiv, self.floor_ndiv);
        if target >= self.active_ndiv {
            self.seen_epoch = cur_epoch;
            return None;
        }
        Some(target)
    }

    /// Commits a completed automatic backoff step AFTER hardware confirmation.
    pub fn record_success(
        &mut self,
        applied_ndiv: u8,
        cur_epoch: u32,
        trigger_xid: u32,
        now_ns: u64,
    ) {
        self.attempts = self.attempts.saturating_add(1);
        self.successes = self.successes.saturating_add(1);
        self.active_ndiv = applied_ndiv;
        self.seen_epoch = cur_epoch;
        self.last_xid = trigger_xid;
        self.last_backoff_ns = now_ns.max(1);
    }

    /// Records a failed automatic backoff step WITHOUT advancing `successes` or cooldown.
    /// When `lock_out` is `true`, blocks all further automatic backoff steps on this GPU
    /// until root writes a manual target against verified hardware.
    pub fn record_failure(
        &mut self,
        resynced_ndiv: u8,
        lock_out: bool,
        cur_epoch: u32,
        trigger_xid: u32,
    ) {
        self.attempts = self.attempts.saturating_add(1);
        self.failures = self.failures.saturating_add(1);
        self.active_ndiv = resynced_ndiv;
        self.seen_epoch = cur_epoch;
        self.last_xid = trigger_xid;
        if lock_out {
            self.locked_out = true;
        }
    }
}

/// Rollback status code for kernel logging (`0 = none`, `1 = ok`, `2 = failed`).
pub const HBM_ROLLBACK_NONE: u32 = 0;
pub const HBM_ROLLBACK_OK: u32 = 1;
pub const HBM_ROLLBACK_FAILED: u32 = 2;

/// Outcome of one GA100 automatic HBM backoff step execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ga100BackoffStepOutcome {
    Noop,
    Stepped {
        from_ndiv: u8,
        to_ndiv: u8,
        from_mhz: u32,
        to_mhz: u32,
        active_channels: u8,
        trigger_xid: u32,
        ddll: Ga100DdllRecalReport,
    },
    Failed {
        target_ndiv: u8,
        actual_ndiv: u8,
        trigger_xid: u32,
        cause_errno: i32,
        rollback_code: u32,
        locked_out: bool,
    },
}

/// Executes at most one opt-in GA100 automatic backoff step using `ctrl` and `io`.
///
/// Before writing any PLL register, re-reads live `COEFF` across ALL active FBPA channels and
/// refuses (locking out) unless live NDIV matches the cached value AND `target < live_ndiv`
/// (guaranteeing an automatic step can never raise clocks from a stale cache).
/// Updates `backoff` state, success count, and cooldown ONLY after hardware programming succeeds.
#[inline(never)]
pub fn execute_ga100_backoff_step<M: MmioOps>(
    ctrl: &mut Ga100HbmRuntimeController,
    backoff: &mut Ga100HbmAutoBackoff,
    io: &mut M,
    auto_enabled: bool,
    cur_epoch: u32,
    trigger_xid: u32,
    now_ns: u64,
) -> Ga100BackoffStepOutcome {
    let Some(raw_target) = backoff.plan_backoff(auto_enabled, cur_epoch, now_ns) else {
        return Ga100BackoffStepOutcome::Noop;
    };
    let max_allowed = ctrl.max_allowed_ndiv();
    let target = if raw_target > max_allowed && backoff.floor_ndiv <= max_allowed {
        max_allowed
    } else {
        raw_target
    };
    // Live hardware guard: verify all active channels agree with cached NDIV and target < live.
    match ctrl.verify_live_coeff_all_channels(io) {
        Ok(live_ndiv) => {
            if live_ndiv != ctrl.current_ndiv()
                || live_ndiv != backoff.active_ndiv
                || target >= live_ndiv
            {
                ctrl.active_coeff =
                    crate::gpu::ga100_platform::Ga100HbmCoeff::stock_ga100(live_ndiv);
                backoff.record_failure(live_ndiv, true, cur_epoch, trigger_xid);
                return Ga100BackoffStepOutcome::Failed {
                    target_ndiv: target,
                    actual_ndiv: live_ndiv,
                    trigger_xid,
                    cause_errno: crate::gpu::ga100_platform::EIO,
                    rollback_code: HBM_ROLLBACK_NONE,
                    locked_out: true,
                };
            }
        }
        Err(err) => {
            let actual_ndiv = ctrl.current_ndiv();
            let lock_out = !matches!(err, HbmPllError::MmioTransport { .. });
            backoff.record_failure(actual_ndiv, lock_out, cur_epoch, trigger_xid);
            return Ga100BackoffStepOutcome::Failed {
                target_ndiv: target,
                actual_ndiv,
                trigger_xid,
                cause_errno: err.to_errno(),
                rollback_code: HBM_ROLLBACK_NONE,
                locked_out: backoff.locked_out,
            };
        }
    }
    match ctrl.apply_runtime_ndiv(io, u32::from(target)) {
        Ok(Some(rep)) => {
            backoff.record_success(rep.applied_ndiv, cur_epoch, trigger_xid, now_ns);
            Ga100BackoffStepOutcome::Stepped {
                from_ndiv: rep.previous_ndiv,
                to_ndiv: rep.applied_ndiv,
                from_mhz: rep.previous_mhz,
                to_mhz: rep.applied_mhz,
                active_channels: rep.active_channels,
                trigger_xid,
                ddll: rep.ddll,
            }
        }
        Ok(None) => {
            backoff.active_ndiv = ctrl.current_ndiv();
            backoff.seen_epoch = cur_epoch;
            Ga100BackoffStepOutcome::Noop
        }
        Err(exec_err) => {
            let (wrote_hw, rollback_code) = match exec_err.rollback {
                RollbackStatus::NotNeeded => (false, HBM_ROLLBACK_NONE),
                RollbackStatus::Succeeded => (true, HBM_ROLLBACK_OK),
                RollbackStatus::Failed(_) => (true, HBM_ROLLBACK_FAILED),
            };
            if wrote_hw {
                let _ = ctrl.resync_from_hardware(io);
            }
            let actual_ndiv = ctrl.current_ndiv();
            let lock_out = wrote_hw || matches!(exec_err.cause, HbmPllError::PlmWriteBlocked { .. });
            backoff.record_failure(actual_ndiv, lock_out, cur_epoch, trigger_xid);
            Ga100BackoffStepOutcome::Failed {
                target_ndiv: target,
                actual_ndiv,
                trigger_xid,
                cause_errno: exec_err.cause.to_errno(),
                rollback_code,
                locked_out: backoff.locked_out,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nv_rs_abi::NvStatus;

    struct MockGv100 {
        boot0: u32,
        coeff: [u32; FBPA_COUNT],
        cfg: [u32; FBPA_COUNT],
        writes: usize,
        read_forbidden: bool,
    }

    impl MockGv100 {
        fn new(ndiv: u8) -> Self {
            let c = HbmCoeff(0x0001_0002 | ((ndiv as u32) << 8)).0;
            Self {
                boot0: BOOT0_GV100,
                coeff: [c; FBPA_COUNT],
                cfg: [CFG_PLL_LOCK; FBPA_COUNT],
                writes: 0,
                read_forbidden: false,
            }
        }
    }

    impl RegisterIo for MockGv100 {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            if is_forbidden_read(offset) {
                self.read_forbidden = true;
                return Err(NvStatus::INVALID_ARGUMENT);
            }
            if offset == PMC_BOOT_0 {
                return Ok(self.boot0);
            }
            for i in 0..FBPA_COUNT {
                if offset == fbpa_cfg(i) {
                    return Ok(self.cfg[i]);
                }
                if offset == fbpa_coeff(i) {
                    return Ok(self.coeff[i]);
                }
            }
            Ok(0)
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.writes += 1;
            if offset == HBMPLL_COEFF_MC {
                self.coeff = [value; FBPA_COUNT];
            }
            Ok(())
        }
    }

    #[test]
    fn gv100_hbm_unlock_877_to_1053_and_restore() {
        let mut gpu = MockGv100::new(65);
        assert_eq!(HbmCoeff(gpu.coeff[0]).khz(), 877_500);
        let st = unlock_gv100_hbm(&mut gpu, DEFAULT_TARGET_NDIV, |_| {});
        assert_eq!(
            st,
            HbmUnlockStatus::Unlocked {
                from: HbmCoeff(0x0001_4102),
                to: HbmCoeff(0x0001_4e02),
                lock_us: 0,
            }
        );
        assert!(!gpu.read_forbidden);
        assert_eq!(HbmCoeff(gpu.coeff[0]).khz(), 1_053_000);
        assert!(restore_gv100_hbm(&mut gpu, HbmCoeff(0x0001_4102), |_| {}));
        assert_eq!(HbmCoeff(gpu.coeff[0]).khz(), 877_500);
    }

    #[test]
    fn gv100_hbm_leaves_v100s_untouched_and_skips_non_gv100() {
        let mut v100s = MockGv100::new(82);
        assert_eq!(
            unlock_gv100_hbm(&mut v100s, DEFAULT_TARGET_NDIV, |_| {}),
            HbmUnlockStatus::AlreadyAtOrAbove {
                current: HbmCoeff(0x0001_5202),
            }
        );
        assert_eq!(v100s.writes, 0);

        let mut other = MockGv100::new(65);
        other.boot0 = 0x1620_00a1; // TU102
        assert_eq!(
            unlock_gv100_hbm(&mut other, DEFAULT_TARGET_NDIV, |_| {}),
            HbmUnlockStatus::Skipped
        );
        assert_eq!(other.writes, 0);
    }

    // === Opt-in per-GPU GA100 HBM auto-backoff & integration unit tests ===

    #[test]
    fn xid_filter_matches_only_memory_integrity_xids() {
        for xid in [48u32, 58, 63, 64, 92, 94, 95] {
            assert!(is_hbm_instability_xid(xid), "Xid {xid} should match");
        }
        for xid in [0u32, 13, 31, 43, 45, 56, 57, 61, 62, 69, 79, 119, 120] {
            assert!(!is_hbm_instability_xid(xid), "Xid {xid} must NOT match");
        }
    }

    struct MockGa100BackoffMmio {
        boot0: u32,
        bcast_plm: u32,
        active_mask: u32,
        coeff: [u32; 24],
        locked: bool,
        lock_succeeds_after_writes: Option<usize>,
        lock_on_write_ge_after_delays: Option<(usize, u32)>,
        delays_since_last_write: u32,
        force_write_ndiv_override: Option<u8>,
        fail_transport_on_plm: bool,
        fail_transport_on_coeff: bool,
        mc_writes: usize,
        delay_calls: u32,
        last_delay_us: u32,
        clock_ns: Option<u64>,
        clock_step_ns: u64,
    }

    impl MockGa100BackoffMmio {
        fn new(boot_ndiv: u8) -> Self {
            use crate::gpu::ga100_platform::{
                Ga100HbmCoeff, GA100_BOOT0_ARCH_VALUE, GA100_FBPA_ALL_CHANNELS_MASK,
                GA100_PLM_WRITE_LEVEL0_EN,
            };
            let c = Ga100HbmCoeff::stock_ga100(boot_ndiv).0;
            Self {
                boot0: GA100_BOOT0_ARCH_VALUE | 0x0000_00a1,
                bcast_plm: 0xffff_ffcf | GA100_PLM_WRITE_LEVEL0_EN,
                active_mask: GA100_FBPA_ALL_CHANNELS_MASK,
                coeff: [c; 24],
                locked: true,
                lock_succeeds_after_writes: None,
                lock_on_write_ge_after_delays: None,
                delays_since_last_write: 0,
                force_write_ndiv_override: None,
                fail_transport_on_plm: false,
                fail_transport_on_coeff: false,
                mc_writes: 0,
                delay_calls: 0,
                last_delay_us: 0,
                clock_ns: None,
                clock_step_ns: 0,
            }
        }

        fn set_all_coeff_ndiv(&mut self, ndiv: u8) {
            let c = crate::gpu::ga100_platform::Ga100HbmCoeff::stock_ga100(ndiv).0;
            self.coeff = [c; 24];
        }
    }

    impl MmioOps for MockGa100BackoffMmio {
        fn read32(&mut self, reg: u32) -> Result<u32, i32> {
            use crate::gpu::ga100_platform::*;
            if self.fail_transport_on_plm && reg == GA100_FBPA_BCAST_PLM0 {
                return Err(EIO);
            }
            if reg == NV_PMC_BOOT_0 {
                return Ok(self.boot0);
            }
            if reg == GA100_FBPA_BCAST_PLM0 {
                return Ok(self.bcast_plm);
            }
            for ch in 0..GA100_FBPA_CHANNEL_COUNT {
                if (self.active_mask & (1u32 << ch)) == 0 {
                    continue;
                }
                if fbpa_plm_reg(ch) == Some(reg) {
                    return Ok(self.bcast_plm);
                }
                if fbpa_coeff_reg(ch) == Some(reg) {
                    if self.fail_transport_on_coeff {
                        return Err(EIO);
                    }
                    return Ok(self.coeff[ch]);
                }
                if fbpa_cfg_reg(ch) == Some(reg) {
                    let is_locked = if let Some((min_w, min_d)) = self.lock_on_write_ge_after_delays {
                        self.mc_writes >= min_w && self.delays_since_last_write >= min_d
                    } else if let Some(n) = self.lock_succeeds_after_writes {
                        self.mc_writes >= n
                    } else {
                        self.locked
                    };
                    return Ok(if is_locked { GA100_PLL_CFG_LOCK_BIT } else { 0 });
                }
            }
            Ok(0)
        }

        fn write32(&mut self, reg: u32, value: u32) -> Result<(), i32> {
            use crate::gpu::ga100_platform::{Ga100HbmCoeff, GA100_FBPA_MC_COEFF};
            if reg == GA100_FBPA_MC_COEFF {
                self.mc_writes += 1;
                self.delays_since_last_write = 0;
                if let Some(forced) = self.force_write_ndiv_override {
                    let c = Ga100HbmCoeff::stock_ga100(forced).0;
                    self.coeff = [c; 24];
                } else {
                    self.coeff = [value; 24];
                }
            }
            Ok(())
        }

        fn delay_us(&mut self, us: u32) {
            self.delay_calls += 1;
            self.delays_since_last_write = self.delays_since_last_write.saturating_add(1);
            self.last_delay_us = us;
            if let Some(t) = self.clock_ns.as_mut() {
                *t = t.saturating_add(self.clock_step_ns);
            }
        }

        fn monotonic_ns(&mut self) -> Option<u64> {
            self.clock_ns
        }
    }

    #[test]
    fn per_gpu_fault_table_isolates_gpus_and_filters_xids() {
        let tbl = PerGpuHbmFaultTable::<8>::new();
        let gpu_a = 0x0000_0401;
        let gpu_b = 0x0000_0500;

        assert_eq!(tbl.record_xid_at(gpu_a, 13, 1_000_000_000), None);
        assert_eq!(tbl.record_xid_at(gpu_a, 31, 1_000_000_000), None);
        assert_eq!(tbl.record_xid_at(gpu_a, 79, 1_000_000_000), None);
        assert_eq!(tbl.epoch(gpu_a), 0);
        assert_eq!(tbl.epoch(gpu_b), 0);

        assert_eq!(tbl.record_xid_at(gpu_a, 94, 1_000_000_000), Some(1));
        assert_eq!(tbl.epoch(gpu_a), 1);
        assert_eq!(tbl.last_xid(gpu_a), 94);
        assert_eq!(tbl.epoch(gpu_b), 0);

        let mut mmio_a = MockGa100BackoffMmio::new(45);
        let (mut ctrl_a, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio_a,
            57,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        let mut bk_a = Ga100HbmAutoBackoff::new(45, 57, ctrl_a.current_ndiv(), 0);

        let mut mmio_b = MockGa100BackoffMmio::new(45);
        let (mut ctrl_b, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio_b,
            57,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        let mut bk_b = Ga100HbmAutoBackoff::new(45, 57, ctrl_b.current_ndiv(), 0);

        let out_a = execute_ga100_backoff_step(
            &mut ctrl_a,
            &mut bk_a,
            &mut mmio_a,
            true,
            tbl.epoch(gpu_a),
            tbl.last_xid(gpu_a),
            1_250_000_000,
        );
        let out_b = execute_ga100_backoff_step(
            &mut ctrl_b,
            &mut bk_b,
            &mut mmio_b,
            true,
            tbl.epoch(gpu_b),
            tbl.last_xid(gpu_b),
            1_250_000_000,
        );
        assert!(matches!(
            out_a,
            Ga100BackoffStepOutcome::Stepped {
                from_ndiv: 57,
                to_ndiv: 56,
                trigger_xid: 94,
                ..
            }
        ));
        assert_eq!(out_b, Ga100BackoffStepOutcome::Noop);
        assert_eq!(ctrl_a.current_ndiv(), 56);
        assert_eq!(ctrl_b.current_ndiv(), 57);
        assert_eq!(bk_b.attempts, 0);
    }

    #[test]
    fn gsp_incident_via_async_event_path_dedupes_0x1006_and_0x1004_and_ignores_0x1008() {
        use crate::gpu::ga100_intr::gsp_event_func;
        use crate::gpu::gsp_rpc::{event, RpcHeader};
        use crate::gpu::gsp_rpc_580::{Gsp580Host, Gsp580RpcClient};
        use crate::gpu::gsp_sequencer::SequencerHost;

        struct MockAsyncHost<'a> {
            tbl: &'a PerGpuHbmFaultTable<8>,
            gpu_id: u32,
            now_ns: u64,
            scheduled_calls: u32,
        }

        impl RegisterIo for MockAsyncHost<'_> {
            fn read32(&mut self, _offset: u32) -> Result<u32, NvStatus> {
                Ok(0)
            }
            fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        impl SequencerHost for MockAsyncHost<'_> {
            fn delay_us(&mut self, _us: u32) {}
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        impl Gsp580Host for MockAsyncHost<'_> {
            fn flush_shared_mq(&mut self) {}
            fn monotonic_ns(&mut self) -> Option<u64> {
                Some(self.now_ns)
            }
            fn sleep_us(&mut self, _min_us: u32, _max_us: u32) {}
            fn on_async_event(&mut self, function: u32, payload: &[u8]) {
                // Routes directly through the single-source hbm_incident_from_gsp_event decoder.
                if record_gsp_hbm_event(self.tbl, self.gpu_id, function, payload, self.now_ns)
                    .is_some()
                {
                    self.scheduled_calls += 1;
                }
            }
        }

        let tbl = PerGpuHbmFaultTable::<8>::new();
        let gpu_id = 0x0000_0200;
        let mut rpc_client = Gsp580RpcClient::new(0, 0, 0, 1_000_000);
        let mut host = MockAsyncHost {
            tbl: &tbl,
            gpu_id,
            now_ns: 1_000_000_000,
            scheduled_calls: 0,
        };

        let mut mmio = MockGa100BackoffMmio::new(45);
        let (mut ctrl, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio,
            57,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        let mut bk = Ga100HbmAutoBackoff::new(45, 57, ctrl.current_ndiv(), 0);

        let make_rpc = |func: u32| RpcHeader {
            signature: 0,
            header_version: 0,
            rpc_result: 0,
            rpc_result_private: 0,
            function: func,
            length: 0,
            sequence: 0,
            cpu_rm_gfid: 0,
        };

        // 1. 0x1008 (GPUACCT_PERFMON_UTIL_SAMPLES) carrying 48 at offset 0 MUST BE IGNORED.
        let mut fake_1008 = [0u8; 24];
        fake_1008[0..4].copy_from_slice(&48u32.to_le_bytes());
        rpc_client
            .handle_async_event(&mut host, &make_rpc(0x1008), &fake_1008)
            .unwrap();
        assert_eq!(tbl.epoch(gpu_id), 0);
        assert_eq!(host.scheduled_calls, 0);
        assert_eq!(rpc_client.os_error_logs_seen, 0);
        assert_eq!(
            record_gsp_hbm_event(&tbl, gpu_id, 0x1008, &fake_1008, host.now_ns),
            None
        );
        // Truncated OS_ERROR_LOG (< 0x10 B) and truncated RC_TRIGGERED (< 0x14 B) MUST be ignored.
        let mut short_os = [0u8; 0x0c];
        short_os[0..4].copy_from_slice(&48u32.to_le_bytes());
        assert_eq!(hbm_incident_from_gsp_event(event::OS_ERROR_LOG, &short_os), None);
        let short_rc = [0u8; 0x10];
        assert_eq!(hbm_incident_from_gsp_event(gsp_event_func::RC_TRIGGERED, &short_rc), None);
        assert_eq!(hbm_incident_from_gsp_event(0x1008, &fake_1008), None);

        // 2. Real hardware DBE (Xid 48): OS_ERROR_LOG (0x1006) + two per-channel RC_TRIGGERED
        //    (0x1004) messages within 500 ms count ONCE and take ONE step (57 -> 56).
        let mut os_err_payload = [0u8; 24];
        os_err_payload[0..4].copy_from_slice(&48u32.to_le_bytes());
        let mut rc_payload = [0u8; 48];
        rc_payload[0x10..0x14].copy_from_slice(&48u32.to_le_bytes());

        rpc_client
            .handle_async_event(&mut host, &make_rpc(event::OS_ERROR_LOG), &os_err_payload)
            .unwrap();
        assert_eq!(rpc_client.os_error_logs_seen, 1);
        assert_eq!(tbl.epoch(gpu_id), 1);
        assert_eq!(host.scheduled_calls, 1);

        host.now_ns = 1_001_000_000;
        rpc_client
            .handle_async_event(&mut host, &make_rpc(gsp_event_func::RC_TRIGGERED), &rc_payload)
            .unwrap();
        host.now_ns = 1_002_000_000;
        rpc_client
            .handle_async_event(&mut host, &make_rpc(gsp_event_func::RC_TRIGGERED), &rc_payload)
            .unwrap();
        assert_eq!(tbl.epoch(gpu_id), 1);
        assert_eq!(host.scheduled_calls, 1);

        let out1 = execute_ga100_backoff_step(
            &mut ctrl,
            &mut bk,
            &mut mmio,
            true,
            tbl.epoch(gpu_id),
            tbl.last_xid(gpu_id),
            1_250_000_000,
        );
        assert!(matches!(
            out1,
            Ga100BackoffStepOutcome::Stepped {
                from_ndiv: 57,
                to_ndiv: 56,
                trigger_xid: 48,
                ..
            }
        ));
        assert_eq!(bk.requested_ndiv, 57);
        assert_eq!(bk.active_ndiv, 56);
        assert_eq!(bk.successes, 1);

        // Quiet poll 20 s later without a new incident takes ZERO steps.
        assert_eq!(
            execute_ga100_backoff_step(
                &mut ctrl,
                &mut bk,
                &mut mmio,
                true,
                tbl.epoch(gpu_id),
                tbl.last_xid(gpu_id),
                21_250_000_000,
            ),
            Ga100BackoffStepOutcome::Noop
        );
        assert_eq!(ctrl.current_ndiv(), 56);

        // 3. OS_ERROR_LOG-only Xids (63, 64, 92) arrive only via 0x1006 and MUST increment
        //    and drive backoff steps cleanly.
        for (idx, &xid) in [63u32, 64, 92].iter().enumerate() {
            let t = 25_000_000_000 + (idx as u64) * 15_000_000_000;
            host.now_ns = t;
            os_err_payload[0..4].copy_from_slice(&xid.to_le_bytes());
            rpc_client
                .handle_async_event(&mut host, &make_rpc(event::OS_ERROR_LOG), &os_err_payload)
                .unwrap();
            let want_epoch = (idx as u32) + 2;
            assert_eq!(tbl.epoch(gpu_id), want_epoch, "OS_ERROR_LOG Xid {xid} missed");
            assert_eq!(tbl.last_xid(gpu_id), xid);
            let stepped = execute_ga100_backoff_step(
                &mut ctrl,
                &mut bk,
                &mut mmio,
                true,
                tbl.epoch(gpu_id),
                tbl.last_xid(gpu_id),
                t + 250_000_000,
            );
            assert!(
                matches!(stepped, Ga100BackoffStepOutcome::Stepped { trigger_xid, .. } if trigger_xid == xid),
                "OS_ERROR_LOG Xid {xid} failed to step: {stepped:?}"
            );
        }
        assert_eq!(ctrl.current_ndiv(), 51); // 56 -> 55 (63) -> 53 (64) -> 51 (92)
    }

    #[test]
    fn ga100_default_path_restore_preserves_boot_coeff_for_all_non_0x2082_skus() {
        // 1. A100-SXM4-80GB (0x20B2) booting at 1593 MHz (NDIV=59) with stock closed PLM
        //    and default params (0): restore_boot_default() and manual 0 MUST return Ok(None)
        //    with zero MMIO writes and no kind-1 warning (`boot > restore_target` is false).
        let mut sxm_80g = MockGa100BackoffMmio::new(59);
        sxm_80g.bcast_plm = 0xffff_ffcf; // Stock closed PLM
        let (ctrl_59, rep) = Ga100HbmRuntimeController::init_from_hardware(
            &mut sxm_80g,
            0,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        assert!(rep.is_none());
        for dev_id in [0x20b2u16, 0x20f3, 0x20b9, 0x20b5, 0x20f5, 0x20b3] {
            let mut ctrl = ctrl_59.with_pci_device_id(dev_id);
            assert_eq!(ctrl.boot_coeff.ndiv(), 59);
            assert_eq!(ctrl.restore_target_ndiv(), 59, "dev 0x{dev_id:04x} must preserve boot_coeff");
            assert!(!(ctrl.boot_coeff.ndiv() > ctrl.restore_target_ndiv()), "no kind-1 warning");
            assert_eq!(ctrl.backoff_floor_ndiv(), 59, "dev 0x{dev_id:04x} floor must equal restore target");
            assert_eq!(ctrl.restore_boot_default(&mut sxm_80g).unwrap(), None);
            assert_eq!(ctrl.apply_runtime_ndiv(&mut sxm_80g, 0).unwrap(), None);
            // Even with hbm_auto_backoff=1 and open PLM, a non-0x2082 card booted at stock 59
            // takes ZERO backoff steps because floor == 59.
            let mut bk = Ga100HbmAutoBackoff::new(
                ctrl.backoff_floor_ndiv(),
                0,
                ctrl.current_ndiv(),
                0,
            );
            assert_eq!(
                execute_ga100_backoff_step(&mut ctrl, &mut bk, &mut sxm_80g, true, 1, 48, 10_000_000_000),
                Ga100BackoffStepOutcome::Noop
            );
        }
        assert_eq!(sxm_80g.mc_writes, 0);

        // 1b. Non-0x2082 A100-SXM4-80GB (0x20b2) booted at NDIV 59 with open PLM: manual tune
        //     59 -> 54 followed by restore_boot_default() restores 54 -> 59 cleanly (no -EINVAL).
        let mut sxm_open = MockGa100BackoffMmio::new(59);
        let (sxm_raw, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut sxm_open,
            0,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        let mut sxm_ctrl = sxm_raw.with_pci_device_id(0x20b2);
        let down = sxm_ctrl.apply_runtime_ndiv(&mut sxm_open, 54).unwrap().unwrap();
        assert_eq!(down.applied_ndiv, 54);
        let restored_59 = sxm_ctrl.restore_boot_default(&mut sxm_open).unwrap().unwrap();
        assert_eq!(restored_59.applied_ndiv, 59);
        assert_eq!(sxm_ctrl.current_ndiv(), 59);

        // 2. Reload-while-overclocked measured lab CMP 170HX (0x2082, stock=45) booting at
        //    NDIV=57: restore_target_ndiv() is 45 and manual 0 / teardown restores 45!
        let mut cmp_mmio = MockGa100BackoffMmio::new(57);
        let (cmp_raw, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut cmp_mmio,
            0,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        let mut cmp_ctrl = cmp_raw.with_pci_device_id(0x2082);
        assert_eq!(cmp_ctrl.restore_target_ndiv(), 45);
        assert!(cmp_ctrl.boot_coeff.ndiv() > cmp_ctrl.restore_target_ndiv());
        let restored = cmp_ctrl.restore_boot_default(&mut cmp_mmio).unwrap().unwrap();
        assert_eq!(restored.applied_ndiv, 45);
        assert_eq!(cmp_ctrl.current_ndiv(), 45);
    }

    #[test]
    fn per_gpu_fault_table_clear_gpu_releases_slots_without_exhaustion() {
        let tbl = PerGpuHbmFaultTable::<4>::new();
        for i in 1u32..=40 {
            let gpu_id = 0x0001_0000 + i;
            assert_eq!(tbl.record_xid_at(gpu_id, 48, u64::from(i) * 1_000_000_000), Some(1));
            assert_eq!(tbl.epoch(gpu_id), 1);
            tbl.clear_gpu(gpu_id);
            assert_eq!(tbl.epoch(gpu_id), 0);
            assert_eq!(tbl.last_xid(gpu_id), 0);
        }
    }

    #[test]
    fn ga100_default_off_is_strict_noop_even_when_overclocked() {
        let mut mmio = MockGa100BackoffMmio::new(45);
        let (mut ctrl, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio,
            57,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        let mut bk = Ga100HbmAutoBackoff::new(45, 57, ctrl.current_ndiv(), 0);
        let writes_before = mmio.mc_writes;

        let out = execute_ga100_backoff_step(
            &mut ctrl,
            &mut bk,
            &mut mmio,
            false,
            1,
            94,
            1_000_000_000,
        );
        assert_eq!(out, Ga100BackoffStepOutcome::Noop);
        assert_eq!(ctrl.current_ndiv(), 57);
        assert_eq!(mmio.mc_writes, writes_before);
        assert_eq!(bk.attempts, 0);

        // Turning opt-in ON later does not fire retroactively on epoch seen while disabled.
        let out2 = execute_ga100_backoff_step(
            &mut ctrl,
            &mut bk,
            &mut mmio,
            true,
            1,
            94,
            2_000_000_000,
        );
        assert_eq!(out2, Ga100BackoffStepOutcome::Noop);
        assert_eq!(ctrl.current_ndiv(), 57);
    }

    #[test]
    fn ga100_boot_while_overclocked_cmp170hx_steps_to_floor_45() {
        let mut mmio = MockGa100BackoffMmio::new(57);
        let (ctrl_raw, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio,
            0,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        let mut ctrl = ctrl_raw.with_pci_device_id(0x2082);
        let mut bk = Ga100HbmAutoBackoff::new(ctrl.backoff_floor_ndiv(), 0, ctrl.current_ndiv(), 0);
        assert_eq!(bk.floor_ndiv, 45);

        let expected = [56u8, 55, 53, 51, 49, 45];
        for (i, &want) in expected.iter().enumerate() {
            let epoch = (i as u32) + 1;
            let now = ((i as u64) + 1) * 15_000_000_000;
            let out = execute_ga100_backoff_step(&mut ctrl, &mut bk, &mut mmio, true, epoch, 95, now);
            assert!(
                matches!(out, Ga100BackoffStepOutcome::Stepped { to_ndiv, .. } if to_ndiv == want),
                "step {i}: expected {want}, got {out:?}"
            );
        }
        assert_eq!(ctrl.current_ndiv(), 45);
        assert_eq!(
            execute_ga100_backoff_step(&mut ctrl, &mut bk, &mut mmio, true, 99, 95, 200_000_000_000),
            Ga100BackoffStepOutcome::Noop
        );
    }

    #[test]
    fn ga100_live_coeff_mismatch_and_locked_out_manual_verify() {
        // 1. Live hardware drifted below cached NDIV (e.g. external tool lowered to 50 while
        //    cache thinks 57): automatic step MUST NOT write 56 (which would raise clocks!),
        //    instead refuses and locks out with zero COEFF writes.
        let mut mmio = MockGa100BackoffMmio::new(45);
        let (mut ctrl, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio,
            57,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
        )
        .unwrap();
        let mut bk = Ga100HbmAutoBackoff::new(45, 57, ctrl.current_ndiv(), 0);
        mmio.set_all_coeff_ndiv(50);
        let writes_before = mmio.mc_writes;
        let out = execute_ga100_backoff_step(&mut ctrl, &mut bk, &mut mmio, true, 1, 48, 10_000_000_000);
        assert!(matches!(
            out,
            Ga100BackoffStepOutcome::Failed {
                target_ndiv: 56,
                actual_ndiv: 50,
                rollback_code: HBM_ROLLBACK_NONE,
                locked_out: true,
                ..
            }
        ));
        assert_eq!(mmio.mc_writes, writes_before);
        assert!(bk.locked_out);
        assert_eq!(ctrl.current_ndiv(), 50);

        // 2. Mixed FBPA channels while locked out: manual same-value write MUST FAIL and NOT
        //    clear lockout.
        mmio.coeff[3] = crate::gpu::ga100_platform::Ga100HbmCoeff::stock_ga100(54).0;
        let err = ctrl.apply_manual_ndiv_verified(&mut mmio, 50, true).unwrap_err();
        assert!(matches!(err.cause, HbmPllError::ReadbackMismatch { .. }));
        assert!(bk.locked_out);

        // 3. Hardware uniform at 52 while cache says 50 and locked out: manual write of 50
        //    detects live != 50, executes a real verified write to 50, and then clears lockout.
        mmio.set_all_coeff_ndiv(52);
        let rep = ctrl.apply_manual_ndiv_verified(&mut mmio, 50, true).unwrap().unwrap();
        assert_eq!(rep.previous_ndiv, 52);
        assert_eq!(rep.applied_ndiv, 50);
        bk.record_manual_apply(50, ctrl.current_ndiv(), 1);
        assert!(!bk.locked_out);

        // 4. Hardware uniform and verified at 50 while locked out: same-value manual write
        //    verifies all active channels and clears lockout cleanly.
        bk.locked_out = true;
        let noop_ok = ctrl.apply_manual_ndiv_verified(&mut mmio, 50, true).unwrap();
        assert!(noop_ok.is_none());
        bk.record_manual_apply(50, ctrl.current_ndiv(), 1);
        assert!(!bk.locked_out);
    }

    #[test]
    fn ga100_backoff_failure_paths_resync_lockout_and_manual_clear() {
        // Case A: Post-write lock timeout where rollback SUCCEEDS -> resynced to 57, locked out,
        // successes=0, failures=1, cooldown untouched; verified manual apply clears lockout.
        let mut mmio = MockGa100BackoffMmio::new(45);
        let (mut ctrl, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio,
            57,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            4,
        )
        .unwrap();
        let mut bk = Ga100HbmAutoBackoff::new(45, 57, ctrl.current_ndiv(), 0);
        mmio.lock_succeeds_after_writes = Some(mmio.mc_writes + 2);
        let out_a = execute_ga100_backoff_step(&mut ctrl, &mut bk, &mut mmio, true, 1, 94, 10_000_000_000);
        assert!(matches!(
            out_a,
            Ga100BackoffStepOutcome::Failed {
                target_ndiv: 56,
                actual_ndiv: 57,
                trigger_xid: 94,
                rollback_code: HBM_ROLLBACK_OK,
                locked_out: true,
                ..
            }
        ));
        assert_eq!(ctrl.current_ndiv(), 57);
        assert_eq!(bk.attempts, 1);
        assert_eq!(bk.successes, 0);
        assert_eq!(bk.failures, 1);
        assert_eq!(bk.last_backoff_ns, 0);
        assert!(bk.locked_out);

        // Locked out blocks subsequent fault with zero MMIO writes.
        mmio.lock_succeeds_after_writes = None;
        mmio.locked = true;
        let writes_while_locked = mmio.mc_writes;
        assert_eq!(
            execute_ga100_backoff_step(&mut ctrl, &mut bk, &mut mmio, true, 2, 94, 30_000_000_000),
            Ga100BackoffStepOutcome::Noop
        );
        assert_eq!(mmio.mc_writes, writes_while_locked);

        // Verified manual apply clears lockout and re-arms automatic backoff.
        let rep = ctrl.apply_manual_ndiv_verified(&mut mmio, 55, true).unwrap().unwrap();
        bk.record_manual_apply(55, rep.applied_ndiv, 2);
        assert!(!bk.locked_out);
        let after_clear = execute_ga100_backoff_step(&mut ctrl, &mut bk, &mut mmio, true, 3, 94, 40_000_000_000);
        assert!(matches!(
            after_clear,
            Ga100BackoffStepOutcome::Stepped { from_ndiv: 55, to_ndiv: 53, .. }
        ));

        // Case B: Post-write failure where rollback ALSO FAILS leaving hardware at NDIV=52 ->
        // resync_from_hardware reads 52 across all channels into ctrl & backoff, locked_out=true.
        let mut mmio_b = MockGa100BackoffMmio::new(45);
        let (mut ctrl_b, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio_b,
            57,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            4,
        )
        .unwrap();
        let mut bk_b = Ga100HbmAutoBackoff::new(45, 57, ctrl_b.current_ndiv(), 0);
        mmio_b.locked = false;
        mmio_b.force_write_ndiv_override = Some(52);
        let out_b = execute_ga100_backoff_step(&mut ctrl_b, &mut bk_b, &mut mmio_b, true, 1, 48, 10_000_000_000);
        assert!(matches!(
            out_b,
            Ga100BackoffStepOutcome::Failed {
                target_ndiv: 56,
                actual_ndiv: 52,
                rollback_code: HBM_ROLLBACK_FAILED,
                locked_out: true,
                ..
            }
        ));
        assert_eq!(ctrl_b.current_ndiv(), 52);
        assert_eq!(bk_b.active_ndiv, 52);
        assert_eq!(bk_b.successes, 0);
        assert_eq!(bk_b.failures, 1);
        assert!(bk_b.locked_out);

        // Case C: Pre-write transport error -> RollbackStatus::NotNeeded, not locked out,
        // active_ndiv and cooldown untouched.
        let mut mmio_c = MockGa100BackoffMmio::new(45);
        let (mut ctrl_c, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio_c,
            57,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            4,
        )
        .unwrap();
        let mut bk_c = Ga100HbmAutoBackoff::new(45, 57, ctrl_c.current_ndiv(), 0);
        mmio_c.fail_transport_on_plm = true;
        let out_c = execute_ga100_backoff_step(&mut ctrl_c, &mut bk_c, &mut mmio_c, true, 1, 63, 10_000_000_000);
        assert!(matches!(
            out_c,
            Ga100BackoffStepOutcome::Failed {
                target_ndiv: 56,
                actual_ndiv: 57,
                rollback_code: HBM_ROLLBACK_NONE,
                locked_out: false,
                ..
            }
        ));
        assert_eq!(bk_c.active_ndiv, 57);
        assert_eq!(bk_c.last_backoff_ns, 0);
        assert_eq!(bk_c.failures, 1);
        assert_eq!(bk_c.successes, 0);
    }

    #[test]
    fn ga100_poll_mask_enforces_wall_clock_timeout_and_delay() {
        use crate::gpu::ga100_platform::{
            GA100_PLL_LOCK_POLL_DELAY_US, GA100_PLL_LOCK_POLL_ITERS,
        };
        let mut mmio = MockGa100BackoffMmio::new(45);
        let (mut ctrl, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio,
            55,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            GA100_PLL_LOCK_POLL_ITERS,
        )
        .unwrap();
        // Separate 500 ms forward + fresh 500 ms rollback deadlines (<= 1 s total):
        // Part A: when both forward and rollback never lock, advancing 100 ms per delay_us call
        // must stop within 6 delays per phase (<= 12 total, <= 1 s), NOT unbounded across 24 ch.
        mmio.locked = false;
        mmio.clock_ns = Some(1_000_000_000);
        mmio.clock_step_ns = 100_000_000;
        mmio.delay_calls = 0;
        let err = ctrl.apply_runtime_ndiv(&mut mmio, 53).unwrap_err();
        assert!(matches!(err.cause, HbmPllError::LockTimeout { .. }));
        assert!(matches!(err.rollback, RollbackStatus::Failed(HbmPllError::LockTimeout { .. })));
        assert_eq!(mmio.last_delay_us, GA100_PLL_LOCK_POLL_DELAY_US);
        assert!(
            mmio.delay_calls >= 10 && mmio.delay_calls <= 12,
            "delay_calls={} expected 5-6 per phase (<= 12 total for 500ms + 500ms)",
            mmio.delay_calls
        );

        // Part B: forward exhausts its entire 500 ms budget, then rollback locks 2 delays (200 ms)
        // after the rollback write -> MUST succeed with RollbackStatus::Succeeded!
        let mut mmio_rb = MockGa100BackoffMmio::new(45);
        let (mut ctrl_rb, _) = Ga100HbmRuntimeController::init_from_hardware(
            &mut mmio_rb,
            55,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            GA100_PLL_LOCK_POLL_ITERS,
        )
        .unwrap();
        let rb_write_ordinal = mmio_rb.mc_writes + 2;
        mmio_rb.locked = false;
        mmio_rb.lock_on_write_ge_after_delays = Some((rb_write_ordinal, 2));
        mmio_rb.clock_ns = Some(1_000_000_000);
        mmio_rb.clock_step_ns = 100_000_000;
        mmio_rb.delay_calls = 0;
        let err_rb = ctrl_rb.apply_runtime_ndiv(&mut mmio_rb, 53).unwrap_err();
        assert!(matches!(err_rb.cause, HbmPllError::LockTimeout { .. }));
        assert_eq!(
            err_rb.rollback,
            RollbackStatus::Succeeded,
            "rollback must get a fresh 500 ms deadline after forward LockTimeout"
        );
        assert!(
            mmio_rb.delay_calls >= 7 && mmio_rb.delay_calls <= 9,
            "delay_calls={} expected ~5 forward + 2 rollback delays",
            mmio_rb.delay_calls
        );
        assert_eq!(ctrl_rb.current_ndiv(), 55);
    }

    #[test]
    fn ga100_backoff_with_ecc_off_steps_reloaded_57_safely_to_54_and_refuses_manual_above_54() {
        let mut mmio = MockGa100BackoffMmio::new(57);
        let (raw, _) = Ga100HbmRuntimeController::init_from_hardware_with_policy(
            &mut mmio,
            0,
            crate::gpu::ga100_platform::Ga100HbmWriteMode::Multicast,
            8,
            true,
            false,
        )
        .unwrap();
        let mut ctrl = raw.with_pci_device_id(0x2082);
        let mut bk = Ga100HbmAutoBackoff::new(ctrl.backoff_floor_ndiv(), 0, ctrl.current_ndiv(), 0);
        // Manual 56 is refused with NdivRequiresEcc (-EINVAL) because ECC is off.
        let err = ctrl.apply_manual_ndiv_verified(&mut mmio, 56, false).unwrap_err();
        assert_eq!(
            err.cause,
            HbmPllError::NdivRequiresEcc { requested: 56 }
        );
        // Auto-backoff on a memory Xid steps safely down to <= 54 instead of failing on 56.
        let out = execute_ga100_backoff_step(&mut ctrl, &mut bk, &mut mmio, true, 1, 94, 10_000_000_000);
        assert!(matches!(
            out,
            Ga100BackoffStepOutcome::Stepped {
                from_ndiv: 57,
                to_ndiv: 54,
                trigger_xid: 94,
                ..
            }
        ));
        assert_eq!(ctrl.current_ndiv(), 54);
    }
}
