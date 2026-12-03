//! Background VRAM scrubbing of `GSP_FB_ALLOC` (scrub v2): frees are zeroed after the fact by
//! the copy-engine lanes (`ce_scrub`), so hand-outs normally find CLEAN memory and pay no scrub.
//!
//! A submodule of `rmapi_node.rs`: its state lives in `FbScrubGpu` (`FbBg`), next to the scrub
//! counters, and everything here is guarded by `nv_rs_rmapi_lock`.
//!
//! - Kicks. A free that adds DIRTY bytes sets its region's kick bit in the allocator;
//!   [`fb_bg_poke`] (at the exits of `nv_rs_rmapi_execute`, the end of `nv_rs_rmapi_close`, the
//!   UVM unpin path and the pool frees) turns the bits into [`fb_bg_kick`]s with a 1 ms delay,
//!   so a burst of frees becomes one pass. A hand-out that missed CLEAN memory kicks with no
//!   delay, so a missed poke only delays scrubbing. A kick queues the GPU's work item
//!   (`rmapi_node.c` `nv_rs_fb_bg_queue`, `vram_scrub_bg_cpu`) only when background scrubbing
//!   is on, the session is live and not ending, a lane is ready and there is DIRTY memory.
//! - Passes. The work item takes `nv_rs_rmapi_lock` for one [`nv_rs_fb_bg_pass`] at a time
//!   and sleeps only with no lock held. A pass reaps (`ce_scrub::lane_progress`, then
//!   `GspFbAllocator::complete_scrubs` resolves every SCRUB extent by its lane: CLEAN once the
//!   lane's semaphore reached its ticket, FOREIGN or QUARANTINE after a lane failure), then
//!   fills: on the `vram_scrub_bg_lanes` highest ready lanes (every ready lane after a CLEAN
//!   miss, until CLEAN memory is back above max(1 GiB, region / 8); with
//!   `vram_scrub_bg_hold_ms`, until no DIRTY memory is left, or no hand-out has missed for the
//!   hold and CLEAN memory is back above that watermark), it claims FOREIGN memory
//!   bottom up in rounds of up to 128 MiB and 8 ranges, at most two per lane (one 64 MiB round
//!   with a single ready lane), and submits each with 64 MiB launches without waiting. It
//!   returns the sleep until the next pass, or 0 when nothing is in flight.
//! - Seed sweep. At session start ([`fb_bg_start`]) the seeded region is all FOREIGN; the
//!   worker turns it CLEAN bottom up while hand-outs run (first-fit placement takes the bottom
//!   first), on the lanes above, or with `vram_scrub_bg_seed_all` on every ready lane until a
//!   pass has claimed all of it, frees since the session start included
//!   ([`fb_bg_note_seed_claimed`]). The time until DIRTY memory first reaches 0 with no round
//!   in flight is counted (SWEEP_NS) and logged.
//! - Hand-outs (`fb_alloc_handout`) reap first, take CLEAN memory first, scrub DIRTY memory
//!   synchronously, merge lossily, and only when nothing fits but SCRUB memory wait once for
//!   the background rounds ([`fb_bg_wait`]) and retry.
//! - Session end, step 0 ([`fb_bg_stop`], before the quiesce and the unload walk): no more
//!   kicks or passes, and no SCRUB tag is left: while the session is live, not fatal and the
//!   GPU answers, every round in flight is waited for and reaped; otherwise the rounds are
//!   abandoned and their ranges become QUARANTINE. A boot over a live session does the same
//!   ([`fb_bg_stop_unlocked`]); module exit stops every GPU ([`nv_rs_fb_bg_shutdown`]) and then
//!   cancels the work items with no lock held.
//! - PCI `.shutdown` of a GPU (`nv_rs_gsp_mark_shutdown`, then [`nv_rs_fb_bg_stop_gpu`]): no
//!   more kicks or passes for it, the C side cancels its work item with no lock held, and
//!   `nv_rs_ce_scrub_shutdown_gpu` boundedly quiesces any in-flight CE scrub rounds by polling
//!   sysmem semaphores (no BAR0 or GSP RPC) before `pci_clear_master`. From
//!   the mark on, a kick or pass already finds the GPU shut down, without the lock.
//! - Sessions: the free list's CLEAN, SCRUB and QUARANTINE tags describe one GSP session. A
//!   region that outlives its session without a reseed has them all forgotten (FOREIGN) before
//!   the next session first uses it (`fb_session_tags`: every hand-out, prescrub plan, unload
//!   walk and [`fb_bg_start`] calls it first).
//!
//! BAR1-only sessions keep v1 behaviour (synchronous scrubs and prescrub): background work
//! needs a ready copy-engine lane.

use core::ptr;
use nv_rs_core::gpu::ce_scrub_channel as plan;
use nv_rs_core::rmapi::gsp_route::{FbScrubFate, MAX_CLIENT_GPUS};

use super::{fbs, fbn, FB_SCRUB_GPUS, GSP_FB_ALLOC};
use crate::ce_scrub::{LaneView, SubmitError};

extern "C" {
    /// Module parameter `vram_scrub_bg` (rmapi_node.c).
    fn nv_rs_vram_scrub_bg() -> bool;
    /// Module parameter `vram_scrub_bg_lanes`, clamped to 1..8 (rmapi_node.c).
    fn nv_rs_vram_scrub_bg_lanes() -> u32;
    /// Module parameter `vram_scrub_bg_hold_ms` (rmapi_node.c; `plan::bg_window_ends`).
    fn nv_rs_vram_scrub_bg_hold_ms() -> u32;
    /// Module parameter `vram_scrub_bg_seed_all` (rmapi_node.c).
    fn nv_rs_vram_scrub_bg_seed_all() -> bool;
    /// Queues the work item of scrub slot `slot` after `delay_us` (0: now, also when it is
    /// already queued with a delay). Caller holds `nv_rs_rmapi_lock` (rmapi_node.c).
    fn nv_rs_fb_bg_queue(slot: u32, delay_us: u32);
}

/// Work items on the C side (`nv_rs_fb_bg_work`), one per scrub slot.
const FB_BG_WORKERS: usize = 8;
const _: () = assert!(MAX_CLIENT_GPUS <= FB_BG_WORKERS);
/// Rounds in flight per GPU: two per lane.
const MAX_BG_ROUNDS: usize = plan::SCRUB_MAX_LANES * plan::SCRUB_BG_ROUNDS_PER_LANE;
const MAX_LANES: usize = plan::SCRUB_MAX_LANES;
/// Delay of the kick a free causes: a burst of frees becomes one pass.
const POKE_DELAY_US: u32 = 1_000;
/// Tickets as SCRUB tags carry them (low 40 bits).
const TICKET_MASK: u64 = (1 << 40) - 1;

/// One background round in flight.
#[derive(Clone, Copy)]
pub(super) struct FbBgRound {
    lane: u8,
    ticket: u64,
    bytes: u64,
}

/// Background scrub state of one GPU (`FbScrubGpu::bg`).
pub(super) struct FbBg {
    /// Session generation it belongs to (0: never started).
    gen: u64,
    /// The session is ending (or the module is leaving): no kicks, no passes.
    stop: bool,
    /// The work item is queued or running.
    active: bool,
    /// A hand-out missed CLEAN memory: every ready lane works until CLEAN memory is back
    /// above the low watermark (with `vram_scrub_bg_hold_ms`, `plan::bg_window_ends`).
    missed_clean: bool,
    /// When the latest hand-out missed CLEAN memory (`ktime` ns; kept only with
    /// `vram_scrub_bg_hold_ms`).
    last_miss_ns: u64,
    /// When the open all-lane window opened (`vram_scrub_stats` only; 0: none open).
    window_t0: u64,
    rounds: [FbBgRound; MAX_BG_ROUNDS],
    n: u8,
    /// Start of the session's seed sweep, its DIRTY bytes then, and whether DIRTY memory
    /// reached 0 since.
    sweep_t0: u64,
    sweep_bytes: u64,
    swept: bool,
    /// With `vram_scrub_bg_seed_all`: a pass of the session left no DIRTY memory unclaimed
    /// ([`fb_bg_note_seed_claimed`]).
    seed_claimed: bool,
}

impl FbBg {
    pub(super) const EMPTY: Self = Self {
        gen: 0,
        stop: false,
        active: false,
        missed_clean: false,
        last_miss_ns: 0,
        window_t0: 0,
        rounds: [FbBgRound {
            lane: 0,
            ticket: 0,
            bytes: 0,
        }; MAX_BG_ROUNDS],
        n: 0,
        sweep_t0: 0,
        sweep_bytes: 0,
        swept: false,
        seed_claimed: false,
    };

    /// [`Self::EMPTY`] in place: only the bookkeeping is reset (rounds past `n` are never
    /// read), so no large store is emitted.
    pub(super) fn reset(&mut self) {
        self.gen = 0;
        self.stop = false;
        self.active = false;
        self.missed_clean = false;
        self.last_miss_ns = 0;
        self.window_t0 = 0;
        self.n = 0;
        self.sweep_t0 = 0;
        self.sweep_bytes = 0;
        self.swept = false;
        self.seed_claimed = false;
    }

    /// Rounds in flight on `lane`.
    fn rounds_on(&self, lane: usize) -> usize {
        let mut c = 0usize;
        let mut j = 0usize;
        while j < self.n as usize {
            c += usize::from(usize::from(self.rounds[j].lane) == lane);
            j += 1;
        }
        c
    }
}

/// Module exit stopped every GPU (guarded by `nv_rs_rmapi_lock`; never reset).
static mut FB_BG_SHUTDOWN: bool = false;
/// What `ce_scrub::lane_progress` reported in the latest reap (scratch).
static mut FB_BG_VIEWS: [LaneView; MAX_LANES] = [LaneView {
    ready: false,
    failed: false,
    confirmed: false,
    done: 0,
    queued: 0,
    max_launch: 0,
    rate: 0,
}; MAX_LANES];
/// Ranges of the round being claimed (scratch).
static mut FB_BG_CLAIM: [(u64, u64); 8] = [(0, 0); 8];

#[inline]
unsafe fn now_ns() -> u64 {
    super::nv_rs_clock_ktime_ns()
}

#[inline]
unsafe fn bg_slot(i: usize) -> &'static mut super::FbScrubGpu {
    &mut (*ptr::addr_of_mut!(FB_SCRUB_GPUS))[i]
}

#[inline]
unsafe fn fb() -> &'static mut nv_rs_core::rmapi::gsp_route::GspFbAllocator {
    &mut *ptr::addr_of_mut!(GSP_FB_ALLOC)
}

/// Adds `value` to counter `counter` of scrub slot `i`.
#[inline]
unsafe fn count(i: usize, counter: usize, value: u64) {
    let c = &mut bg_slot(i).counters[counter];
    *c = c.saturating_add(value);
}

/// Background scrubbing may run at all: `vram_scrub`, `vram_scrub_bg`, and no module exit.
#[inline]
unsafe fn enabled() -> bool {
    !*ptr::addr_of!(FB_BG_SHUTDOWN) && super::nv_rs_vram_scrub() && nv_rs_vram_scrub_bg()
}

/// Kicks the background worker of `gpu_id` after `delay_us`: queues its work item when
/// background scrubbing may run for the GPU's live session (started, not ending), a lane is
/// ready and there is DIRTY memory or a round in flight. When the item is already active, a
/// kick with no delay still runs it now. Never blocks. Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(super) unsafe fn fb_bg_kick(gpu_id: u32, delay_us: u32) {
    if gpu_id == 0 || !enabled() || crate::gsp_bringup::is_gpu_shutdown(gpu_id) {
        return;
    }
    let Some(i) = super::fbs_find(gpu_id) else {
        return;
    };
    if i >= FB_BG_WORKERS {
        return;
    }
    let bg = &mut bg_slot(i).bg;
    if bg.stop
        || bg.gen == 0
        || crate::gsp_bringup::live_session_generation(gpu_id) != Some(bg.gen)
        || crate::ce_scrub::ready_lanes(gpu_id) == 0
    {
        return;
    }
    if !bg.active {
        if bg.n == 0 && fb().class_bytes(gpu_id).dirty == 0 {
            return;
        }
        bg.active = true;
        nv_rs_fb_bg_queue(i as u32, delay_us);
    } else if delay_us == 0 {
        nv_rs_fb_bg_queue(i as u32, 0);
    }
}

/// Kicks, 1 ms later, the worker of every GPU whose region gained DIRTY bytes since the last
/// poke (`GspFbAllocator::take_kick_mask`). Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(super) unsafe fn fb_bg_poke() {
    let mut mask = fb().take_kick_mask();
    while mask != 0 {
        let slot = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        let gpu_id = fb().region_gpu_at(slot);
        if gpu_id != 0 {
            fb_bg_kick(gpu_id, POKE_DELAY_US);
            fb_bg_note_dirty(gpu_id);
        }
    }
}

/// `gpu_id`'s GSP session started (after `ce_scrub::init_gpu`): its background state is
/// reset for the new generation (the same generation only kicks again) and the worker starts
/// the seed sweep. Every session tag an earlier session left in the free list (a region that
/// lived on without a reseed: runtime deactivation, a boot over a live session) was forgotten
/// first ([`super::fb_session_tags`]): its CLEAN memory is not trusted in this session, and its
/// SCRUB tags would name tickets this session's lanes reuse, as they number their rounds from 1
/// again. Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(super) unsafe fn fb_bg_start(gpu_id: u32) {
    if !super::nv_rs_vram_scrub() {
        return;
    }
    let Some(gen) = super::fb_session_tags(gpu_id) else {
        return;
    };
    let Some(i) = super::fbs_slot(gpu_id) else {
        return;
    };
    if bg_slot(i).bg.gen != gen {
        let st = bg_slot(i);
        st.bg.reset();
        st.bg.gen = gen;
        st.bg.sweep_t0 = now_ns();
        st.bg.sweep_bytes = fb().class_bytes(gpu_id).dirty;
        st.counters[fbs::LANES] = u64::from(crate::ce_scrub::ready_lanes(gpu_id).count_ones());
    }
    fb_bg_note_dirty(gpu_id);
    fb_bg_kick(gpu_id, 0);
}

/// A hand-out of `gpu_id` found no CLEAN memory that fits: every ready lane goes to
/// background work until CLEAN memory is back above the low watermark, starting now. With
/// `vram_scrub_bg_hold_ms` the window ends as [`fb_bg_window`] says instead, so the time of the
/// miss is kept; with `vram_scrub_stats` a window that opens here is counted and timed.
#[inline(never)]
pub(super) unsafe fn fb_bg_missed_clean(gpu_id: u32) {
    if let Some(i) = super::fbs_find(gpu_id) {
        let hold = nv_rs_vram_scrub_bg_hold_ms() != 0;
        let stats = super::nv_rs_vram_scrub_stats();
        let bg = &mut bg_slot(i).bg;
        let opens = !bg.missed_clean;
        bg.missed_clean = true;
        if hold || stats {
            let now = now_ns();
            if hold {
                bg.last_miss_ns = now;
            }
            if stats && opens {
                bg.window_t0 = now.max(1);
                count(i, fbs::ALL_LANE_WINDOWS, 1);
            }
        }
    }
    fb_bg_kick(gpu_id, 0);
}

/// With `vram_scrub_stats`: the all-lane window of scrub slot `i`, open since `window_t0`, closed
/// at `now`; its time is counted.
#[inline(never)]
unsafe fn fb_bg_window_closed(i: usize, now: u64) {
    let t0 = bg_slot(i).bg.window_t0;
    if t0 != 0 {
        bg_slot(i).bg.window_t0 = 0;
        count(i, fbs::ALL_LANE_NS, now.saturating_sub(t0));
    }
}

/// Whether the all-lane window of scrub slot `i` (`gpu_id`) stays open at `now`: it ends, for
/// good until the next miss, when [`plan::bg_window_ends`] says so for the region's CLEAN and
/// DIRTY bytes, the latest miss and the hold `hold_ns` (0: CLEAN back at the low watermark, the
/// rule of every build before the hold; `now` is then used only by `vram_scrub_stats`).
#[inline(never)]
unsafe fn fb_bg_window(i: usize, gpu_id: u32, hold_ns: u64, now: u64) -> bool {
    let bg = &mut bg_slot(i).bg;
    if !bg.missed_clean {
        return false;
    }
    let c = fb().class_bytes(gpu_id);
    let region = fb().total_bytes(gpu_id);
    if !plan::bg_window_ends(c.clean, c.dirty, region, now, bg.last_miss_ns, hold_ns) {
        return true;
    }
    bg.missed_clean = false;
    fb_bg_window_closed(i, now);
    false
}

/// Lanes the background fills now, out of the `ready` ones ([`plan::bg_lane_mask`]): every
/// ready lane while the all-lane window is open ([`fb_bg_window`]) or, with
/// `vram_scrub_bg_seed_all`, until a pass of the session first claimed all of its DIRTY memory
/// ([`fb_bg_note_seed_claimed`]); else the `vram_scrub_bg_lanes` highest ones.
#[inline(never)]
unsafe fn fb_bg_lanes(i: usize, gpu_id: u32, ready: u8) -> u8 {
    let hold = plan::bg_hold_ns(nv_rs_vram_scrub_bg_hold_ms());
    let now = if hold != 0 || bg_slot(i).bg.window_t0 != 0 {
        now_ns()
    } else {
        0
    };
    let all = fb_bg_window(i, gpu_id, hold, now)
        || (nv_rs_vram_scrub_bg_seed_all() && !bg_slot(i).bg.seed_claimed);
    plan::bg_lane_mask(ready, nv_rs_vram_scrub_bg_lanes(), all)
}

/// With `vram_scrub_stats`: tells the copy-engine scrubber whether DIRTY memory of `gpu_id`
/// waits now, for the idle-while-DIRTY time of its lanes (`ce_scrub::note_dirty`). Called where
/// DIRTY memory comes and goes: a poke after frees, the end of a pass, a hand-out, the session
/// start and end.
#[inline(never)]
pub(super) unsafe fn fb_bg_note_dirty(gpu_id: u32) {
    if super::nv_rs_vram_scrub_stats() {
        crate::ce_scrub::note_dirty(gpu_id, fb().class_bytes(gpu_id).dirty != 0);
    }
}

/// [`plan::BgLane`] of lane `lane` in the latest reap's view.
#[inline]
fn bg_lane(views: &[LaneView; MAX_LANES], lane: u8) -> plan::BgLane {
    let Some(v) = views.get(usize::from(lane)) else {
        return plan::BgLane::default();
    };
    plan::BgLane {
        known: v.ready || v.failed,
        failed: v.failed,
        confirmed: v.confirmed,
        done: v.done,
    }
}

/// Resolves the background rounds of scrub slot `i` (`gpu_id`): retires what the lanes
/// completed, checks them (`ce_scrub::lane_progress`), retags every SCRUB extent by its lane's
/// state ([`plan::bg_round_fate`]), counts the completed rounds and drops the resolved ones.
/// Returns the ready lanes.
#[inline(never)]
unsafe fn fb_bg_reap(i: usize, gpu_id: u32) -> u8 {
    let gen = bg_slot(i).bg.gen;
    let views = &mut *ptr::addr_of_mut!(FB_BG_VIEWS);
    let ready = crate::ce_scrub::lane_progress(gpu_id, gen, views);
    let views = &*ptr::addr_of!(FB_BG_VIEWS);
    if fb().class_bytes(gpu_id).scrub != 0 {
        fb().complete_scrubs(gpu_id, |lane, ticket| {
            plan::bg_round_fate(ticket, bg_lane(views, lane), gen)
        });
    }
    let bg = &mut bg_slot(i).bg;
    let (mut rounds, mut bytes) = (0u64, 0u64);
    let mut j = 0usize;
    while j < bg.n as usize {
        let r = bg.rounds[j];
        let v = &views[usize::from(r.lane) % MAX_LANES];
        let complete = v.done >= r.ticket;
        if complete || !v.ready {
            if complete {
                rounds += 1;
                bytes = bytes.saturating_add(r.bytes);
            }
            bg.n -= 1;
            bg.rounds[j] = bg.rounds[bg.n as usize];
        } else {
            j += 1;
        }
    }
    count(i, fbs::BG_ROUNDS, rounds);
    count(i, fbs::BG_BYTES, bytes);
    ready
}

/// Fills the lanes [`fb_bg_lanes`] chooses for scrub slot `i` (`gpu_id`) with background rounds:
/// claims FOREIGN memory bottom up and submits it without waiting. A refused submission writes
/// nothing: its claim goes back FOREIGN and that lane is left for this pass. Returns the lanes
/// it chose (for the host tests).
#[inline(never)]
unsafe fn fb_bg_fill(i: usize, gpu_id: u32, ready: u8) -> u8 {
    let lanes = fb_bg_lanes(i, gpu_id, ready);
    let (round, per_lane) = plan::bg_round_plan(ready);
    let views = &*ptr::addr_of!(FB_BG_VIEWS);
    let out = &mut *ptr::addr_of_mut!(FB_BG_CLAIM);
    let mut k = 0usize;
    while k < MAX_LANES {
        if lanes & (1u8 << k) == 0 {
            k += 1;
            continue;
        }
        // Launches of at most the lane's verified size, and few enough per round.
        let launch = views[k].max_launch.min(plan::SCRUB_BG_LAUNCH_BYTES);
        let budget = round.min(launch.saturating_mul(
            plan::SCRUB_MAX_LAUNCHES_PER_ROUND - plan::SCRUB_BG_ROUND_RANGES as u64,
        ));
        while bg_slot(i).bg.rounds_on(k) < per_lane
            && (bg_slot(i).bg.n as usize) < MAX_BG_ROUNDS
            && fb().class_bytes(gpu_id).dirty != 0
        {
            let Some(ticket) = crate::ce_scrub::next_ticket(gpu_id, k) else {
                break;
            };
            let n = fb().claim_for_scrub(
                gpu_id,
                k as u8,
                ticket,
                budget,
                plan::SCRUB_BG_ROUND_RANGES,
                out,
            );
            if n == 0 {
                // Nothing claimable (only owner-tagged bytes, or the SCRUB extent cap).
                return lanes;
            }
            let mut bytes = 0u64;
            let mut r = 0usize;
            while r < n {
                bytes = bytes.saturating_add(out[r].1);
                r += 1;
            }
            match crate::ce_scrub::submit_ranges(gpu_id, k, &out[..n], launch) {
                Ok(t) => {
                    let bg = &mut bg_slot(i).bg;
                    bg.rounds[bg.n as usize] = FbBgRound {
                        lane: k as u8,
                        ticket: t,
                        bytes,
                    };
                    bg.n += 1;
                }
                Err(SubmitError::Refused) => {
                    let (lane, mine) = (k as u8, ticket & TICKET_MASK);
                    fb().complete_scrubs(gpu_id, |l, t| {
                        if l == lane && t == mine {
                            FbScrubFate::Foreign
                        } else {
                            FbScrubFate::Pending
                        }
                    });
                    break;
                }
                Err(SubmitError::Failed) => {
                    // The lane failed at the doorbell: the round may run or not, and the
                    // lane's failure state resolves it at the next reap.
                    let bg = &mut bg_slot(i).bg;
                    bg.rounds[bg.n as usize] = FbBgRound {
                        lane: k as u8,
                        ticket,
                        bytes,
                    };
                    bg.n += 1;
                    break;
                }
            }
        }
        k += 1;
    }
    lanes
}

/// Sleep until the next pass of scrub slot `i`: half the time its quickest round in flight
/// should still take, 200 us to 2 ms.
#[inline(never)]
unsafe fn fb_bg_sleep_us(i: usize) -> u32 {
    let views = &*ptr::addr_of!(FB_BG_VIEWS);
    let bg = &bg_slot(i).bg;
    let mut eta = u64::MAX;
    let mut j = 0usize;
    while j < bg.n as usize {
        let r = bg.rounds[j];
        let v = &views[usize::from(r.lane) % MAX_LANES];
        let bytes = if v.queued != 0 { v.queued.min(r.bytes) } else { r.bytes };
        eta = eta.min(plan::scrub_eta_ns(bytes, v.rate));
        j += 1;
    }
    plan::bg_sleep_us(eta)
}

/// One pass of scrub slot `i` (`gpu_id`); see the module doc. Returns the sleep before the
/// next pass, 0 when the worker stops.
#[inline(never)]
unsafe fn fb_bg_pass(i: usize, gpu_id: u32) -> u32 {
    if gpu_id == 0 || !enabled() || crate::gsp_bringup::is_gpu_shutdown(gpu_id) {
        return 0;
    }
    let gen = bg_slot(i).bg.gen;
    if bg_slot(i).bg.stop
        || gen == 0
        || crate::gsp_bringup::session_generation(gpu_id) != Some(gen)
    {
        // The session end resolved this session's rounds (fb_bg_stop); a later session forgets
        // whatever tags are left before it uses the free list (fb_session_tags).
        return 0;
    }
    let ready = fb_bg_reap(i, gpu_id);
    if ready == 0 {
        // No lane: the synchronous v1 path serves hand-outs.
        return 0;
    }
    fb_bg_fill(i, gpu_id, ready);
    fb_bg_note_dirty(gpu_id);
    fb_bg_note_seed_claimed(i, gpu_id);
    if bg_slot(i).bg.n == 0 {
        fb_bg_note_swept(i, gpu_id);
        return 0;
    }
    fb_bg_sleep_us(i)
}

/// With `vram_scrub_bg_seed_all`: the first pass whose fill left no DIRTY memory unclaimed,
/// rounds still in flight or not, ends the seed sweep's hold on every ready lane
/// ([`fb_bg_lanes`]), so frees after it go to the `vram_scrub_bg_lanes` highest lanes again.
/// Claims go bottom up, so by then every byte of the seeded VRAM was claimed (or handed out),
/// the frees that came in meanwhile with it. SWEEP_NS and the "seed sweep done" line keep
/// their meaning ([`fb_bg_note_swept`]).
#[inline(never)]
unsafe fn fb_bg_note_seed_claimed(i: usize, gpu_id: u32) {
    if nv_rs_vram_scrub_bg_seed_all()
        && !bg_slot(i).bg.seed_claimed
        && fb().class_bytes(gpu_id).dirty == 0
    {
        bg_slot(i).bg.seed_claimed = true;
    }
}

/// The worker found nothing more to do: the first time in a session that DIRTY memory reached
/// 0, the seed sweep is complete (SWEEP_NS, logged once).
#[inline(never)]
unsafe fn fb_bg_note_swept(i: usize, gpu_id: u32) {
    let st = bg_slot(i);
    if st.bg.swept || fb().class_bytes(gpu_id).dirty != 0 {
        return;
    }
    st.bg.swept = true;
    let ns = now_ns().saturating_sub(st.bg.sweep_t0);
    st.counters[fbs::SWEEP_NS] = ns;
    super::nv_rs_fb_scrub_notice(
        fbn::SWEPT,
        gpu_id,
        st.bg.sweep_bytes,
        ns,
        st.counters[fbs::LANES],
        fb().class_bytes(gpu_id).clean,
    );
}

/// One pass of the background worker of scrub slot `slot` (rmapi_node.c `nv_rs_fb_bg_work`,
/// with `nv_rs_rmapi_lock` held): see the module doc. Returns the microseconds the worker
/// sleeps, unlocked, before the next pass; 0 stops it until the next kick.
///
/// # Safety
/// The caller holds `nv_rs_rmapi_lock`.
#[no_mangle]
#[inline(never)]
pub unsafe extern "C" fn nv_rs_fb_bg_pass(slot: u32) -> u32 {
    let i = slot as usize;
    if i >= MAX_CLIENT_GPUS {
        return 0;
    }
    let gpu_id = bg_slot(i).gpu_id;
    let t0 = now_ns();
    let us = fb_bg_pass(i, gpu_id);
    let st = bg_slot(i);
    if us == 0 {
        st.bg.active = false;
    }
    if gpu_id != 0 && st.gpu_id == gpu_id {
        count(i, fbs::BG_NS, now_ns().saturating_sub(t0));
    }
    us
}

/// Module exit: stops the background scrubbing of every GPU for good, before the C side
/// cancels the work items with no lock held.
///
/// # Safety
/// The caller holds `nv_rs_rmapi_lock`.
#[no_mangle]
#[inline(never)]
pub unsafe extern "C" fn nv_rs_fb_bg_shutdown() {
    *ptr::addr_of_mut!(FB_BG_SHUTDOWN) = true;
    let mut i = 0usize;
    while i < MAX_CLIENT_GPUS {
        bg_slot(i).bg.stop = true;
        i += 1;
    }
}

/// PCI `.shutdown` of `gpu_id` (`rmapi_node.c` `nv_rs_rmapi_node_gpu_shutdown`, after
/// `nv_rs_gsp_mark_shutdown`): no more kicks or passes for the GPU. The C side then cancels the
/// work item with no lock held and runs `nv_rs_ce_scrub_shutdown_gpu` to boundedly quiesce
/// in-flight CE rounds before `pci_clear_master`; a session end that still runs resolves any
/// remaining software accounting as usual ([`fb_bg_stop`]). Returns the scrub slot
/// whose work item the caller cancels once it dropped the lock, or -1 when the GPU has none.
///
/// # Safety
/// The caller holds `nv_rs_rmapi_lock`.
#[no_mangle]
#[inline(never)]
pub unsafe extern "C" fn nv_rs_fb_bg_stop_gpu(gpu_id: u32) -> i32 {
    let Some(i) = super::fbs_find(gpu_id) else {
        return -1;
    };
    if i >= FB_BG_WORKERS {
        return -1;
    }
    bg_slot(i).bg.stop = true;
    i as i32
}

/// Waits for every background round of scrub slot `i` (`gpu_id`) in its live session (each
/// lane's newest, bounded by the lane watchdog of `ce_scrub`; a lane whose round times out
/// fails) and reaps.
#[inline(never)]
unsafe fn fb_bg_drain(i: usize, gpu_id: u32) {
    let gen = bg_slot(i).bg.gen;
    if gen == 0 || crate::gsp_bringup::session_generation(gpu_id) != Some(gen) {
        return;
    }
    let mut newest = [0u64; MAX_LANES];
    {
        let bg = &bg_slot(i).bg;
        let mut j = 0usize;
        while j < bg.n as usize {
            let r = bg.rounds[j];
            let k = usize::from(r.lane) % MAX_LANES;
            newest[k] = newest[k].max(r.ticket);
            j += 1;
        }
    }
    let mut k = 0usize;
    while k < MAX_LANES {
        if newest[k] != 0 {
            crate::ce_scrub::wait_ticket(gpu_id, k, newest[k]);
        }
        k += 1;
    }
    fb_bg_reap(i, gpu_id);
}

/// Hand-out entry: resolves what the background rounds of `gpu_id` completed, so CLEAN memory
/// they made is seen (only when rounds are in flight).
#[inline(never)]
pub(super) unsafe fn fb_bg_reap_entry(gpu_id: u32) {
    let Some(i) = super::fbs_find(gpu_id) else {
        return;
    };
    let bg = &bg_slot(i).bg;
    if bg.n == 0
        || bg.gen == 0
        || crate::gsp_bringup::live_session_generation(gpu_id) != Some(bg.gen)
    {
        return;
    }
    fb_bg_reap(i, gpu_id);
}

/// A hand-out of `gpu_id` fits only over memory background rounds are zeroing: waits once for
/// all of them (WAITS, WAIT_NS) so the retry finds it CLEAN.
#[inline(never)]
pub(super) unsafe fn fb_bg_wait(gpu_id: u32) {
    let Some(i) = super::fbs_find(gpu_id) else {
        return;
    };
    let t0 = now_ns();
    fb_bg_drain(i, gpu_id);
    count(i, fbs::WAITS, 1);
    count(i, fbs::WAIT_NS, now_ns().saturating_sub(t0));
}

/// The background rounds of scrub slot `i` (`gpu_id`) are not waited for: they are dropped, and
/// every SCRUB extent becomes QUARANTINE of their session (a copy engine may still write it):
/// counted as used, never handed out, zeroed by an unload walk, and forgotten when a later
/// session first uses the free list (`fb_session_tags`).
#[inline(never)]
unsafe fn fb_bg_abandon(i: usize, gpu_id: u32) {
    let gen = bg_slot(i).bg.gen;
    if fb().class_bytes(gpu_id).scrub != 0 {
        fb().complete_scrubs(gpu_id, |_, _| FbScrubFate::Quarantine(gen));
    }
    bg_slot(i).bg.n = 0;
}

/// Session end, step 0 (`fb_session_end_begin`, before its early return): no more kicks or
/// passes for `gpu_id`, and no SCRUB tag is left for the quiesce and the unload walk. While
/// the rounds' session is live, not fatal and the GPU still answers, every round in flight is
/// waited for and reaped. Otherwise nothing is waited for (each wait would run until its round
/// times out, under `nv_rs_rmapi_lock`, and a lane failure would send RPCs to a GSP-RM that
/// cannot answer) and the rounds are abandoned ([`fb_bg_abandon`]), as is whatever a drain
/// left. Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(super) unsafe fn fb_bg_stop(gpu_id: u32) {
    let Some(i) = super::fbs_find(gpu_id) else {
        return;
    };
    bg_slot(i).bg.stop = true;
    // vram_scrub_stats: the session's counters end here.
    if bg_slot(i).bg.window_t0 != 0 {
        fb_bg_window_closed(i, now_ns());
    }
    crate::ce_scrub::note_dirty(gpu_id, false);
    if bg_slot(i).bg.n == 0 && fb().class_bytes(gpu_id).scrub == 0 {
        return;
    }
    let gen = bg_slot(i).bg.gen;
    if gen != 0
        && crate::gsp_bringup::session_generation(gpu_id) == Some(gen)
        && !crate::gsp_bringup::session_is_fatal(gpu_id)
        && crate::gsp_bringup::gpu_responds(gpu_id)
    {
        fb_bg_drain(i, gpu_id);
    }
    if bg_slot(i).bg.n != 0 || fb().class_bytes(gpu_id).scrub != 0 {
        fb_bg_abandon(i, gpu_id);
    }
}

/// [`fb_bg_stop`] for a caller holding no driver lock (`boot_gsp_rm` over a live session,
/// before the scrubber lanes are torn down).
pub(crate) fn fb_bg_stop_unlocked(gpu_id: u32) {
    unsafe {
        super::nv_rs_rmapi_node_lock();
        fb_bg_stop(gpu_id);
        super::nv_rs_rmapi_node_unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PCI `.shutdown` stops the GPU's background scrubber without waiting for or reaping its
    /// rounds in flight, and names the slot whose work item the C side then cancels; a GPU
    /// without a scrub slot names none (merge-train S10). `fb_bg_pass` and `fb_bg_kick` end on
    /// `stop`.
    #[test]
    fn a_shut_down_gpu_stops_its_background_scrubber() {
        // GPU ids no other test uses: the scrub slots are global.
        const GPU: u32 = 0x00fe_5e00;
        const OTHER: u32 = 0x00fe_5f00;
        unsafe {
            let i = super::super::fbs_slot(GPU).expect("a free scrub slot");
            {
                let bg = &mut bg_slot(i).bg;
                bg.gen = 9;
                bg.active = true;
                bg.n = 1;
            }
            assert_eq!(nv_rs_fb_bg_stop_gpu(GPU), i as i32);
            let bg = &bg_slot(i).bg;
            assert!(bg.stop);
            assert_eq!((bg.gen, bg.n), (9, 1), "nothing reaped or reset");
            assert_eq!(nv_rs_fb_bg_stop_gpu(OTHER), -1);
            assert_eq!(nv_rs_fb_bg_stop_gpu(0), -1);
            super::super::fbs_reset_slot(i, 0);
        }
    }

    /// Sets the stand-in of `vram_scrub_bg_hold_ms`.
    fn set_hold_ms(ms: u32) {
        super::super::two_session_gr_tests::MOCK_BG_HOLD_MS
            .store(ms, core::sync::atomic::Ordering::Relaxed);
    }

    /// Sets the stand-in of `vram_scrub_bg_seed_all`.
    fn set_seed_all(on: bool) {
        super::super::two_session_gr_tests::MOCK_BG_SEED_ALL
            .store(on, core::sync::atomic::Ordering::Relaxed);
    }

    /// Seeds `[0, bytes)` as `gpu`'s region and takes its scrub slot. The guard gives both back
    /// and resets every scrub stand-in and the test clock, also when the test fails.
    unsafe fn test_region(
        gpu: u32,
        bytes: u64,
    ) -> (usize, crate::rmapi_node::OnDrop<impl FnMut()>) {
        fb().purge_gpu(gpu);
        assert!(fb().seed_gpu(gpu, 0, bytes - 1));
        let i = super::super::fbs_slot(gpu).expect("a free scrub slot");
        let restore = crate::rmapi_node::OnDrop(move || unsafe {
            crate::rmapi_node::test_reset_scrub_params();
            super::super::fbs_reset_slot(i, 0);
            fb().purge_gpu(gpu);
        });
        (i, restore)
    }

    /// Plan item 4.4: with `vram_scrub_bg_seed_all` a session's seed sweep fills every ready
    /// lane until a pass leaves no DIRTY memory unclaimed; without it (the default) the sweep
    /// fills the `vram_scrub_bg_lanes` highest lanes, as in every build before the switch.
    #[test]
    fn the_seed_sweep_takes_every_lane_only_when_asked() {
        const GPU: u32 = 0x00fe_6100;
        let _serial = crate::test_lock::lock();
        unsafe {
            let (i, _restore) = test_region(GPU, 4u64 << 30);
            {
                // A new session: nothing swept or claimed yet, no window.
                let bg = &mut bg_slot(i).bg;
                bg.gen = 5;
                bg.swept = false;
                bg.seed_claimed = false;
                bg.missed_clean = false;
            }
            set_hold_ms(0);
            set_seed_all(false);
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xc0);
            assert_eq!(fb_bg_lanes(i, GPU, 0x0f), 0x0c);
            set_seed_all(true);
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xff);
            assert_eq!(fb_bg_lanes(i, GPU, 0x0f), 0x0f);
            assert_eq!(fb_bg_lanes(i, GPU, 0x01), 0x01);
            // Rounds claimed all DIRTY memory (still in flight): the seed sweep gives the lanes
            // back, the background goes back to the 2 highest, and a later miss still opens the
            // all-lane window. Without the parameter nothing is noted.
            let mut claimed = [(0u64, 0u64); 8];
            assert!(fb().claim_for_scrub(GPU, 7, 1, 4 << 30, 8, &mut claimed) != 0);
            assert_eq!(fb().class_bytes(GPU).dirty, 0);
            set_seed_all(false);
            fb_bg_note_seed_claimed(i, GPU);
            assert!(!bg_slot(i).bg.seed_claimed);
            set_seed_all(true);
            fb_bg_note_seed_claimed(i, GPU);
            assert!(bg_slot(i).bg.seed_claimed);
            assert!(!bg_slot(i).bg.swept);
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xc0);
            open_window(i, 0);
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xff);
            // No round of the slot in flight and no DIRTY memory: the sweep is done by the
            // SWEEP_NS rule too.
            fb_bg_note_swept(i, GPU);
            assert!(bg_slot(i).bg.swept);
        }
    }

    /// Plan item 4.2: with `vram_scrub_stats` each all-lane window counts once and is timed from
    /// the miss that opened it to the pass that ended it, or to the session end; without it
    /// nothing is counted and no clock is read.
    #[test]
    fn scrub_stats_time_the_all_lane_windows() {
        use core::sync::atomic::Ordering::Relaxed;
        use nv_rs_core::rmapi::gsp_route::{FB_TAG_CLEAN, FB_TAG_FOREIGN};
        const GPU: u32 = 0x00fe_6200;
        const GIB: u64 = 1 << 30;
        let _serial = crate::test_lock::lock();
        let stats = &super::super::two_session_gr_tests::MOCK_SCRUB_STATS;
        unsafe {
            let (i, _restore) = test_region(GPU, 16 * GIB);
            // 3 GiB CLEAN, above the 2 GiB watermark: the next pass ends a window (hold 0).
            let (a, _, _) = fb().alloc(GPU, 3 * GIB, 0x1_0000, FB_TAG_FOREIGN).unwrap();
            assert!(fb().free_with_tag(GPU, a, FB_TAG_CLEAN));
            set_hold_ms(0);
            stats.store(false, Relaxed);
            crate::rmapi_node::test_trace::set_clock_step_ns(100);
            fb_bg_missed_clean(GPU);
            assert_eq!(bg_slot(i).bg.window_t0, 0);
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xc0);
            assert_eq!(now_ns(), 0, "the clock was read");
            assert_eq!(bg_slot(i).counters[fbs::ALL_LANE_WINDOWS], 0);
            assert_eq!(bg_slot(i).counters[fbs::ALL_LANE_NS], 0);
            // On, clock step 100 ns: a miss at 100 opens a window, a second miss while it is
            // open is the same window, and the pass at 300 ends it after 200 ns.
            stats.store(true, Relaxed);
            crate::rmapi_node::test_trace::set_clock_step_ns(100);
            assert_eq!(now_ns(), 0);
            fb_bg_missed_clean(GPU);
            fb_bg_missed_clean(GPU);
            assert_eq!(bg_slot(i).counters[fbs::ALL_LANE_WINDOWS], 1);
            assert_eq!(bg_slot(i).bg.window_t0, 100);
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xc0);
            assert_eq!(bg_slot(i).counters[fbs::ALL_LANE_NS], 200);
            assert_eq!(bg_slot(i).bg.window_t0, 0);
            // A window still open when the session ends is closed there (400 to 500).
            fb_bg_missed_clean(GPU);
            fb_bg_stop(GPU);
            assert_eq!(bg_slot(i).counters[fbs::ALL_LANE_WINDOWS], 2);
            assert_eq!(bg_slot(i).counters[fbs::ALL_LANE_NS], 300);
            assert_eq!(bg_slot(i).bg.window_t0, 0);
        }
    }

    /// Opens the all-lane window of slot `i` as a hand-out's miss at `miss_ns` would.
    unsafe fn open_window(i: usize, miss_ns: u64) {
        let bg = &mut bg_slot(i).bg;
        bg.missed_clean = true;
        bg.last_miss_ns = miss_ns;
    }

    /// Plan item 4.1 (2), the fill test: which lanes a background pass fills while hand-outs
    /// miss, on a 16 GiB region (low watermark 2 GiB), with no hold (the rule of every build
    /// before it) and with a 20 ms hold.
    #[test]
    fn the_hold_keeps_every_lane_filling_while_hand_outs_miss() {
        use nv_rs_core::rmapi::gsp_route::{FB_TAG_CLEAN, FB_TAG_FOREIGN};
        const GPU: u32 = 0x00fe_6000;
        const GIB: u64 = 1 << 30;
        const MS: u64 = 1_000_000;
        let _serial = crate::test_lock::lock();
        unsafe {
            let (i, _restore) = test_region(GPU, 16 * GIB);
            let fb = fb();
            let low = plan::clean_low_watermark(fb.total_bytes(GPU));
            assert_eq!(low, (16 * GIB - (2 << 20)) / 8);
            // 1 GiB CLEAN (below the watermark), the rest DIRTY.
            let (a, _, _) = fb.alloc(GPU, GIB, 0x1_0000, FB_TAG_FOREIGN).unwrap();
            assert!(fb.free_with_tag(GPU, a, FB_TAG_CLEAN));
            assert_eq!(fb.class_bytes(GPU).clean, GIB);
            assert!(fb.class_bytes(GPU).dirty != 0);
            let (t0, hold) = (1_000 * MS, plan::bg_hold_ns(20));
            // No window: the vram_scrub_bg_lanes (2) highest lanes, never the lowest.
            assert!(!fb_bg_window(i, GPU, 0, t0));
            assert!(!fb_bg_window(i, GPU, hold, t0));
            set_hold_ms(0);
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xc0);
            // Below the watermark, with DIRTY memory left, the window stays open under both
            // rules, however long ago the miss was.
            open_window(i, t0);
            assert!(fb_bg_window(i, GPU, 0, t0 + 500 * MS));
            assert!(fb_bg_window(i, GPU, hold, t0 + 500 * MS));
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xff);
            // 3 GiB CLEAN: today's rule ends the window at the next pass; the hold keeps it
            // until 20 ms after the latest miss (a later miss, as open_window sets it here;
            // a_later_miss_restarts_the_hold takes the miss path).
            let (b, _, _) = fb.alloc(GPU, 2 * GIB, 0x1_0000, FB_TAG_FOREIGN).unwrap();
            assert!(fb.free_with_tag(GPU, b, FB_TAG_CLEAN));
            assert!(fb.class_bytes(GPU).clean >= low);
            open_window(i, t0);
            assert!(!fb_bg_window(i, GPU, 0, t0 + MS));
            open_window(i, t0);
            assert!(fb_bg_window(i, GPU, hold, t0 + 5 * MS));
            assert!(fb_bg_window(i, GPU, hold, t0 + 20 * MS - 1));
            open_window(i, t0 + 15 * MS);
            assert!(fb_bg_window(i, GPU, hold, t0 + 30 * MS));
            assert!(!fb_bg_window(i, GPU, hold, t0 + 35 * MS));
            // Once ended it stays ended until the next miss.
            assert!(!fb_bg_window(i, GPU, hold, t0 + 36 * MS));
            // Through a pass's fill with the module parameter and the clock: a miss at the
            // clock's 7 ns keeps every lane until 20 ms after it.
            set_hold_ms(20);
            crate::rmapi_node::test_trace::set_clock_step_ns(7);
            assert_eq!(now_ns(), 0);
            fb_bg_missed_clean(GPU);
            assert_eq!(bg_slot(i).bg.last_miss_ns, 7);
            assert_eq!(fb_bg_fill(i, GPU, 0xff), 0xff);
            crate::rmapi_node::test_trace::set_clock_step_ns(30 * MS);
            assert_eq!(now_ns(), 0);
            assert_eq!(fb_bg_fill(i, GPU, 0xff), 0xc0);
            // With no hold a miss does not read the clock (the path of every build before the
            // hold) and leaves the time of the latest miss alone.
            set_hold_ms(0);
            crate::rmapi_node::test_trace::set_clock_step_ns(3);
            fb_bg_missed_clean(GPU);
            assert!(bg_slot(i).bg.missed_clean);
            assert_eq!(bg_slot(i).bg.last_miss_ns, 7);
            assert_eq!(now_ns(), 0, "the clock was read");
            crate::rmapi_node::test_trace::set_clock_step_ns(0);
            // No DIRTY memory left (background rounds claimed all of it) and CLEAN back below
            // the watermark (a 2 GiB allocation took it): today's rule keeps the window open,
            // and with it every later free on every lane; the hold ends it at once.
            let mut claimed = [(0u64, 0u64); 8];
            assert!(fb.claim_for_scrub(GPU, 1, 1, 16 * GIB, 8, &mut claimed) != 0);
            let (c, _, src) = fb.alloc(GPU, 2 * GIB, 0x1_0000, 0x5c5c_0001).unwrap();
            assert_eq!(src, FB_TAG_CLEAN);
            let cb = fb.class_bytes(GPU);
            assert_eq!((cb.dirty, cb.clean), (0, GIB));
            open_window(i, t0);
            assert!(fb_bg_window(i, GPU, 0, t0 + 500 * MS));
            assert!(fb_bg_window(i, GPU, 0, t0 + 5_000 * MS));
            assert!(!fb_bg_window(i, GPU, hold, t0));
            assert!(fb.free(GPU, c));
        }
    }

    /// Plan item 4.1 (2) through the miss path: every miss records its time, also one while the
    /// all-lane window is already open, so the window holds until 20 ms after the latest miss
    /// (not the first), and every pass's fill takes every ready lane until then. CLEAN memory is
    /// above the low watermark throughout, so only the hold keeps the window open.
    #[test]
    fn a_later_miss_restarts_the_hold() {
        use crate::rmapi_node::test_trace::set_clock_step_ns;
        use nv_rs_core::rmapi::gsp_route::{FB_TAG_CLEAN, FB_TAG_FOREIGN};
        const GPU: u32 = 0x00fe_6300;
        const GIB: u64 = 1 << 30;
        const MS: u64 = 1_000_000;
        let _serial = crate::test_lock::lock();
        unsafe {
            let (i, _restore) = test_region(GPU, 16 * GIB);
            let (a, _, _) = fb().alloc(GPU, 3 * GIB, 0x1_0000, FB_TAG_FOREIGN).unwrap();
            assert!(fb().free_with_tag(GPU, a, FB_TAG_CLEAN));
            let c = fb().class_bytes(GPU);
            assert!(c.clean >= plan::clean_low_watermark(fb().total_bytes(GPU)) && c.dirty != 0);
            set_hold_ms(20);
            // Each clock read moves 1 ms on: a miss and a pass read it once each.
            set_clock_step_ns(MS);
            fb_bg_missed_clean(GPU);
            assert_eq!(bg_slot(i).bg.last_miss_ns, 0);
            for t in 1..15 {
                assert_eq!(fb_bg_fill(i, GPU, 0xff), 0xff, "pass at {t} ms");
            }
            // A second miss at 15 ms, while the window is open.
            assert!(bg_slot(i).bg.missed_clean);
            fb_bg_missed_clean(GPU);
            assert_eq!(bg_slot(i).bg.last_miss_ns, 15 * MS);
            // The first miss alone would end the window at 20 ms; the second keeps every lane
            // filling until 35 ms.
            for t in 16..35 {
                assert_eq!(fb_bg_fill(i, GPU, 0xff), 0xff, "pass at {t} ms");
            }
            assert_eq!(fb_bg_fill(i, GPU, 0xff), 0xc0, "pass at 35 ms");
            assert!(!bg_slot(i).bg.missed_clean);
            assert_eq!(fb_bg_fill(i, GPU, 0xff), 0xc0, "ended until the next miss");
        }
    }

    /// A GPU whose background scrubber runs real passes in the host tests: a live GA100 session
    /// of generation 0x6d6d, the region `[2 MiB, bytes)` (all FOREIGN) with its scrub slot
    /// (returned), scrub bounds over it, a ready copy-engine scrubber of `lanes` lanes in
    /// scrubber slot `ce_slot` (returned; its rounds complete when the test says so), and
    /// `vram_scrub` and `vram_scrub_bg` on. The guard undoes the rest, every scrub stand-in and
    /// the test clock included, also when the test fails.
    unsafe fn test_worker(
        gpu: u32,
        bytes: u64,
        ce_slot: usize,
        lanes: usize,
    ) -> (
        usize,
        crate::ce_scrub::TestScrubber,
        crate::rmapi_node::OnDrop<Box<dyn FnMut()>>,
    ) {
        use core::sync::atomic::Ordering::Relaxed;
        let (sess, pci) = crate::gsp_bringup::tests::test_install_fake_ga100_session(gpu, &[]);
        let (i, region) = test_region(gpu, bytes);
        let bounds = crate::rmapi_node::test_scrub_bounds(gpu, bytes, false);
        let scrubber = crate::ce_scrub::TestScrubber::new(ce_slot, gpu, 0x6d6d, lanes);
        super::super::two_session_gr_tests::MOCK_VRAM_SCRUB.store(true, Relaxed);
        super::super::two_session_gr_tests::MOCK_SCRUB_BG.store(true, Relaxed);
        let mut guards = Some((region, bounds));
        let restore: Box<dyn FnMut()> = Box::new(move || {
            drop(guards.take());
            crate::gsp_bringup::tests::test_retire_fake_ga100_session(sess, pci);
        });
        (i, scrubber, crate::rmapi_node::OnDrop(restore))
    }

    /// Plan item 4.2 wiring, the DIRTY notes: with `vram_scrub_stats` the copy-engine scrubber
    /// learns whether DIRTY memory waits (`ce_scrub::note_dirty`, for its lanes' time idle
    /// while DIRTY memory waits) at the session start, after each pass's fill, at the poke
    /// after frees, after each hand-out and at the session end; without it nothing is noted.
    #[test]
    fn scrub_stats_note_dirty_memory_where_it_comes_and_goes() {
        use core::sync::atomic::Ordering::Relaxed;
        use nv_rs_core::rmapi::gsp_route::{FbAllocClass, FB_TAG_FOREIGN};
        // A GPU id and scrubber slot no other test uses.
        const GPU: u32 = 0x00fe_6400;
        const MIB: u64 = 1 << 20;
        // Long after anything here: a span still open grows between two looks this late.
        const LATER: u64 = 1 << 40;
        let _serial = crate::test_lock::lock();
        let stats = &super::super::two_session_gr_tests::MOCK_SCRUB_STATS;
        unsafe {
            // Two ready lanes: the background fills lane 1 (vram_scrub_bg_lanes 2 leaves the
            // lowest lane to hand-outs), so lane 0 stays idle throughout.
            let (i, t, _restore) = test_worker(GPU, 64 * MIB, 1, 2);
            let idle_open = || t.lane_use(0, LATER + 1000).1 > t.lane_use(0, LATER).1;
            crate::rmapi_node::test_trace::set_clock_step_ns(10);
            // Off: the session start notes nothing.
            stats.store(false, Relaxed);
            fb_bg_start(GPU);
            assert!(!t.dirty() && !idle_open());
            // On: [2 MiB, 64 MiB) is all DIRTY at the session start.
            stats.store(true, Relaxed);
            fb_bg_start(GPU);
            assert!(t.dirty() && idle_open(), "fb_bg_start");
            // A pass claims all of it for one round on lane 1: no DIRTY memory left.
            assert_ne!(fb_bg_pass(i, GPU), 0);
            assert_eq!((fb().class_bytes(GPU).dirty, bg_slot(i).bg.n), (0, 1));
            assert!(!t.dirty() && !idle_open(), "fb_bg_pass");
            // The round completes and the next pass reaps it: all of it CLEAN.
            t.complete(1);
            assert_eq!(fb_bg_pass(i, GPU), 0);
            assert_eq!(fb().class_bytes(GPU).clean, 62 * MIB);
            // A free: DIRTY memory again, noted at the poke after it.
            let (a, _, _) = fb().alloc(GPU, 16 * MIB, 2 * MIB, FB_TAG_FOREIGN).unwrap();
            assert!(fb().free(GPU, a));
            assert!(!t.dirty());
            fb_bg_poke();
            assert!(t.dirty() && idle_open(), "fb_bg_poke");
            // A hand-out of CLEAN memory while DIRTY memory waits: noted after it.
            crate::ce_scrub::note_dirty(GPU, false);
            assert!(!t.dirty() && !idle_open());
            let (b, _, zeroed) =
                super::super::fb_alloc_handout(GPU, 2 * MIB, 0, 0x5c5c_0002, FbAllocClass::User)
                    .unwrap();
            assert!(zeroed);
            assert!(t.dirty() && idle_open(), "fb_alloc_handout");
            assert!(fb().free(GPU, b));
            // The session end: nothing waits for the lanes any more.
            fb_bg_stop(GPU);
            assert!(!t.dirty() && !idle_open(), "fb_bg_stop");
        }
    }

    /// Plan item 4.4 through the passes: with `vram_scrub_bg_seed_all` the seed sweep fills
    /// every ready lane until the first pass whose fill left no DIRTY memory unclaimed, rounds
    /// still in flight. A free that comes in meanwhile, below what the sweep has claimed, is
    /// claimed on the way; a free after that pass goes to the `vram_scrub_bg_lanes` highest
    /// lanes, though rounds are still in flight and the sweep is not done yet by the SWEEP_NS
    /// rule (no DIRTY memory and nothing in flight), which keeps its meaning.
    #[test]
    fn the_seed_sweep_gives_the_lanes_back_once_the_seed_is_claimed() {
        use nv_rs_core::rmapi::gsp_route::FB_TAG_FOREIGN;
        // A GPU id and scrubber slot no other test uses.
        const GPU: u32 = 0x00fe_6500;
        const MIB: u64 = 1 << 20;
        let _serial = crate::test_lock::lock();
        unsafe {
            let (i, t, _restore) = test_worker(GPU, 4096 * MIB, 0, 8);
            let complete_all = || (0..8).for_each(|k| t.complete(k));
            let lanes_in_flight = || {
                let bg = &bg_slot(i).bg;
                bg.rounds[..usize::from(bg.n)].iter().fold(0u8, |m, r| m | 1 << r.lane)
            };
            set_seed_all(true);
            crate::rmapi_node::test_trace::set_clock_step_ns(1000);
            // A hand-out the sweep has not reached: 256 MiB at the bottom.
            let (a, _, _) = fb().alloc(GPU, 256 * MIB, 2 * MIB, FB_TAG_FOREIGN).unwrap();
            assert_eq!(a, 2 * MIB);
            fb_bg_start(GPU);
            assert_eq!(fb().class_bytes(GPU).dirty, 3838 * MIB);
            // Pass 1: two 128 MiB rounds on every lane, bottom up from 258 MiB.
            assert_ne!(fb_bg_pass(i, GPU), 0);
            assert_eq!((bg_slot(i).bg.n, lanes_in_flight()), (16, 0xff));
            assert_eq!(fb().class_bytes(GPU).dirty, 1790 * MIB);
            assert!(!bg_slot(i).bg.seed_claimed);
            assert_eq!(fb_bg_lanes(i, GPU, 0xff), 0xff);
            // The hand-out is freed below the sweep, and the rounds complete. Pass 2 reaps them
            // and claims the rest, the free first: 2046 MiB in 16 rounds.
            assert!(fb().free(GPU, a));
            complete_all();
            assert_ne!(fb_bg_pass(i, GPU), 0);
            assert_eq!((bg_slot(i).bg.n, lanes_in_flight()), (16, 0xff));
            assert_eq!(fb().class_bytes(GPU).dirty, 0);
            assert!(bg_slot(i).bg.seed_claimed && !bg_slot(i).bg.swept);
            // A free while those rounds run (128 MiB of the CLEAN memory) goes to lanes 6 and
            // 7, not to every lane.
            let (b, _, _) = fb().alloc(GPU, 128 * MIB, 2 * MIB, FB_TAG_FOREIGN).unwrap();
            assert!(fb().free(GPU, b));
            assert_eq!(fb().class_bytes(GPU).dirty, 128 * MIB);
            assert_eq!(fb_bg_fill(i, GPU, 0xff), 0xc0);
            complete_all();
            assert_ne!(fb_bg_pass(i, GPU), 0);
            assert_eq!((bg_slot(i).bg.n, lanes_in_flight()), (1, 0x40));
            assert_eq!(fb().class_bytes(GPU).dirty, 0);
            assert!(!bg_slot(i).bg.swept);
            // Once nothing is in flight either, the sweep is done (SWEEP_NS, logged once).
            complete_all();
            assert_eq!(fb_bg_pass(i, GPU), 0);
            assert!(bg_slot(i).bg.swept);
            assert!(bg_slot(i).counters[fbs::SWEEP_NS] != 0);
            assert_eq!(fb().class_bytes(GPU).clean, 4094 * MIB);
        }
    }

    /// The queue calls the C side places (rmapi_node.c `nv_rs_fb_bg_queue`, `vram_scrub_bg_cpu`,
    /// rmapi_fb_bg_cpu.h): each names the GPU's scrub slot, which picks the work item and, at -1,
    /// its CPU (slot % class size), and a delay of 0 or 1 ms. A session start queues the slot
    /// now; while its item is queued or running a poke queues nothing and a kick with no delay
    /// queues it now again; once a pass stops the worker, a kick with nothing to scrub queues
    /// nothing and a poke after a free queues it after 1 ms; after the session end, nothing.
    #[test]
    fn kicks_queue_the_scrub_slot_now_or_after_1_ms() {
        use nv_rs_core::rmapi::gsp_route::FB_TAG_FOREIGN;
        // A GPU id no other test uses; scrubber slot 1, as the DIRTY notes test (the tests run
        // one at a time).
        const GPU: u32 = 0x00fe_6700;
        const MIB: u64 = 1 << 20;
        const NONE: [(u32, u32); 0] = [];
        let _serial = crate::test_lock::lock();
        unsafe {
            let (i, t, _restore) = test_worker(GPU, 64 * MIB, 1, 2);
            let _calls = super::super::two_session_gr_tests::record_bg_queue();
            let take = super::super::two_session_gr_tests::take_bg_queue_calls;
            let slot = i as u32;
            assert!(slot < FB_BG_WORKERS as u32);
            // The session start: all of [2 MiB, 64 MiB) is DIRTY, the item is queued now.
            fb_bg_start(GPU);
            assert_eq!(take(), [(slot, 0)]);
            assert!(bg_slot(i).bg.active);
            // Queued: a poke after a free queues nothing; a kick with no delay (a hand-out's
            // miss) queues it now again.
            let (a, _, _) = fb().alloc(GPU, 16 * MIB, 2 * MIB, FB_TAG_FOREIGN).unwrap();
            assert!(fb().free(GPU, a));
            fb_bg_poke();
            assert_eq!(take(), NONE);
            fb_bg_kick(GPU, 0);
            assert_eq!(take(), [(slot, 0)]);
            // The worker's passes: the first claims all of it for one round on lane 1, the
            // second reaps it and stops the worker.
            assert_ne!(nv_rs_fb_bg_pass(slot), 0);
            t.complete(1);
            assert_eq!(nv_rs_fb_bg_pass(slot), 0);
            assert!(!bg_slot(i).bg.active);
            assert_eq!(fb().class_bytes(GPU).dirty, 0);
            assert_eq!(take(), NONE);
            // Nothing to scrub: a kick queues nothing.
            fb_bg_kick(GPU, 0);
            assert_eq!(take(), NONE);
            // A free: the poke after it queues the item after 1 ms.
            let (b, _, _) = fb().alloc(GPU, 16 * MIB, 2 * MIB, FB_TAG_FOREIGN).unwrap();
            assert!(fb().free(GPU, b));
            fb_bg_poke();
            assert_eq!(POKE_DELAY_US, 1_000);
            assert_eq!(take(), [(slot, POKE_DELAY_US)]);
            // The session end: no more kicks.
            fb_bg_stop(GPU);
            fb_bg_kick(GPU, 0);
            assert_eq!(take(), NONE);
        }
    }
}
