//! Replayable MMU fault buffers of GA100 GSP-RM GPUs (module parameter `gsp_replayable_faults`,
//! default off): registration, the poll work's service pass, the flush before a freed channel's
//! instance block can be reused, and teardown. The logic lives in
//! `nv_rs_core::uvm::gsp_replayable`; this file binds it to the GSP session (RPCs, DMA set, BAR0),
//! the RM routes (instance pointer to channel) and the UVM page trees.
//!
//! With the parameter off every entry point returns before touching anything: no RPC, no
//! register access, no allocation, and the poll work is never queued.
//!
//! Locks. Every slot is read and written under `nv_rs_rmapi_lock`: registration from the RM
//! alloc path, the channel-free flush from the RM free paths, teardown from the session-end
//! paths, the poll work after a trylock. The ring memory is freed only under that lock, after the
//! poll work was stopped synchronously, so the poll work reads it without the GSP RPC mutex; a
//! teardown retires the ending session so that no ring is registered into a DMA set that
//! `boot_gsp_rm`'s `install` frees without that lock. Register access takes the RPC mutex
//! (`gsp_bringup::with_ga100_regs`), RPCs go through `forward_escape`, both after the UVM lock
//! (order `nv_rs_rmapi_lock -> nv_rs_uvm_lock -> GSP RPC mutex`). The IRQ path only touches the
//! atomics of [`note_rc`].

use core::ptr;
use core::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};
use nv_rs_abi::NvStatus;
use nv_rs_core::uvm::fault_packet::InstAperture;
use nv_rs_core::uvm::gsp_replayable::{
    encode_register_fault_buffer, encode_report_fault, force_disable_buffer, read_buffer_state,
    set_prefetch_faults, CancelForm, FaultOwner, Ga100Fault, Ga100FaultHandler, GmmuStaticInfo,
    LogEvent, PendingReport, Plan, RcLedger, Registry, ReplayableOps, ReplayableSlot, RingAlloc,
    RingGeometry, RingMem, SlotState, VfBufferState, CTRL_GMMU_GET_STATIC_INFO,
    CTRL_GMMU_REGISTER_FAULT_BUFFER, CTRL_GMMU_UNREGISTER_FAULT_BUFFER,
    CTRL_GPU_REPORT_NON_REPLAYABLE_FAULT, GMMU_STATIC_INFO_BYTES, MAX_SLOTS,
    REGISTER_FAULT_BUFFER_BYTES, REPORT_NON_REPLAYABLE_FAULT_BYTES,
};
use nv_rs_core::uvm::replayable_faults::{CoalescedFault, FaultMapResult};

extern "C" {
    /// Module parameters (`rmapi_node.c`).
    fn nv_rs_gsp_replayable_faults() -> bool;
    fn nv_rs_gsp_replay_report_fatal() -> bool;
    fn nv_rs_gsp_replay_cancel_form() -> u32;
    fn nv_rs_gsp_vas_replay() -> bool;
    /// The poll work (`uvm_node.c`).
    fn nv_rs_gsp_fault_poll_start();
    fn nv_rs_gsp_fault_poll_stop();
    /// dmesg lines of the servicer (`uvm_node.c`).
    fn nv_rs_gsp_fault_log(event: u32, gpu_id: u32, a: u64, b: u64, c: u64, d: u64);
    fn nv_rs_gsp_diag(tag: u32, a: u64, b: u64, c: u64, d: u64);
    fn nv_rs_clock_monotonic_ns() -> u64;
    fn nv_rs_rmapi_node_lock();
    fn nv_rs_rmapi_node_unlock();
}

/// Raw entries per batch (`UVM_PERF_FAULT_BATCH_COUNT_DEFAULT`, `uvm_gpu_replayable_faults.c:73`).
const BATCH_RAW: u32 = 256;
/// Batches per GPU per poll (stock allows 20 per service, `...:103`; the poll comes back a tick later).
const MAX_BATCHES_PER_RUN: u32 = 4;
/// Fallback reports sent per GPU per poll.
const MAX_REPORTS_PER_RUN: usize = 4;
/// ChIDs tracked by the RC_TRIGGERED bitmap (GA100 keeps one ChID space per GPU, below 4096).
const RC_CHID_WORDS: usize = 64;

static mut REGISTRY: Registry = Registry::new();
static mut SCRATCH: [Ga100Fault; BATCH_RAW as usize] = [Ga100Fault::empty(); BATCH_RAW as usize];
static mut PLAN: Plan = Plan::new();
static mut REGISTER_PARAMS: [u8; REGISTER_FAULT_BUFFER_BYTES] = [0; REGISTER_FAULT_BUFFER_BYTES];
static mut DUE: [PendingReport; MAX_REPORTS_PER_RUN] =
    [PendingReport::empty(); MAX_REPORTS_PER_RUN];

/// RC_TRIGGERED records seen per registered slot, written from the GSP event paths ([`note_rc`]).
static RC_GPU: [AtomicU32; MAX_SLOTS] = [const { AtomicU32::new(0) }; MAX_SLOTS];
static RC_COUNT: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];
static RC_CHIDS: [[AtomicU64; RC_CHID_WORDS]; MAX_SLOTS] =
    [const { [const { AtomicU64::new(0) }; RC_CHID_WORDS] }; MAX_SLOTS];

#[inline]
fn enabled() -> bool {
    unsafe { nv_rs_gsp_replayable_faults() }
}

#[inline]
fn wr32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

/// `NVOS54_PARAMETERS` head of a control on the internal client and subdevice.
fn ctrl_top(h_client: u32, h_object: u32, cmd: u32, params_size: u32) -> [u8; 0x20] {
    let mut top = [0u8; 0x20];
    wr32(&mut top, 0x00, h_client);
    wr32(&mut top, 0x04, h_object);
    wr32(&mut top, 0x08, cmd);
    wr32(&mut top, 0x18, params_size);
    top
}

/// Sends `cmd` on `gpu_id`'s internal client/subdevice (what stock uses for these controls:
/// `pGpu->hInternalClient`/`hInternalSubdevice`, `kern_gmmu.c:1257-1261`, `:1321-1325`). The status
/// is GSP-RM's reply or a transport failure (an RPC timeout, a fatal session): callers that free
/// memory on it treat anything but `NV_OK` as unconfirmed.
fn internal_control(gpu_id: u32, cmd: u32, params: &mut [u8]) -> NvStatus {
    let Some((h_client, h_subdevice)) =
        (unsafe { crate::rmapi_node::gsp_internal_handles(gpu_id) })
    else {
        return NvStatus(0x40);
    };
    let mut top = ctrl_top(h_client, h_subdevice, cmd, params.len() as u32);
    crate::gsp_bringup::forward_escape(gpu_id, 0x2a, &mut top, params).unwrap_or(NvStatus(0x40))
}

struct KernelOps;

impl ReplayableOps for KernelOps {
    fn session_generation(&mut self, gpu_id: u32) -> Option<u64> {
        crate::gsp_bringup::ga100_session_generation(gpu_id)
    }

    fn static_info(&mut self, gpu_id: u32) -> Result<GmmuStaticInfo, NvStatus> {
        let mut buf = [0u8; GMMU_STATIC_INFO_BYTES];
        let st = internal_control(gpu_id, CTRL_GMMU_GET_STATIC_INFO, &mut buf);
        if st != NvStatus::OK {
            return Err(st);
        }
        GmmuStaticInfo::decode(&buf).ok_or(NvStatus::INVALID_ARGUMENT)
    }

    fn alloc_ring(&mut self, gpu_id: u32, generation: u64, bytes: u64) -> Option<RingAlloc> {
        let size = usize::try_from(bytes).ok()?;
        let (handle, dma) = crate::gsp_bringup::alloc_session_dma_in(gpu_id, generation, size)?;
        match crate::gsp_bringup::session_dma_cpu_ptr(gpu_id, handle) {
            Some((cpu, len)) if !cpu.is_null() && len >= size && dma & 0xfff == 0 => {
                Some(RingAlloc {
                    handle,
                    dma,
                    cpu: cpu as usize,
                })
            }
            _ => {
                crate::gsp_bringup::free_session_dma_in(gpu_id, generation, handle);
                None
            }
        }
    }

    fn register(&mut self, gpu_id: u32, geometry: &RingGeometry, dma: u64) -> NvStatus {
        let params = unsafe { &mut *ptr::addr_of_mut!(REGISTER_PARAMS) };
        // hClient/hObject name the object whose events GSP-RM raises for this buffer
        // (CliGetEventNotificationList, kern_gmmu_gv100.c:488-489, :1955-1957, :2588-2589;
        // kern_gmmu_tu102.c:274-279). Stock passes UVM's MMU_FAULT_BUFFER object; nvidia_rs has
        // none and wants none of those events, so both stay 0, the value GSP-RM holds while no
        // buffer is registered (kern_gmmu.c:1315-1316).
        if encode_register_fault_buffer(params, 0, 0, geometry, dma).is_err() {
            return NvStatus::INVALID_ARGUMENT;
        }
        internal_control(gpu_id, CTRL_GMMU_REGISTER_FAULT_BUFFER, &mut params[..])
    }

    fn buffer_state(&mut self, gpu_id: u32, generation: u64) -> Option<VfBufferState> {
        crate::gsp_bringup::with_ga100_regs(gpu_id, generation, |io| read_buffer_state(io))
            .and_then(|r| r.ok())
    }

    fn write_get(&mut self, gpu_id: u32, generation: u64, get: u32) -> bool {
        matches!(
            crate::gsp_bringup::with_ga100_regs(gpu_id, generation, |io| {
                nv_rs_core::uvm::gsp_replayable::write_get(io, get)
            }),
            Some(Ok(()))
        )
    }

    fn set_prefetch(&mut self, gpu_id: u32, generation: u64, enable: bool) -> Option<bool> {
        crate::gsp_bringup::with_ga100_regs(gpu_id, generation, |io| {
            set_prefetch_faults(io, enable)
        })
        .and_then(|r| r.ok())
    }

    fn unregister(&mut self, gpu_id: u32) -> NvStatus {
        internal_control(gpu_id, CTRL_GMMU_UNREGISTER_FAULT_BUFFER, &mut [])
    }

    fn force_disable(&mut self, gpu_id: u32, generation: u64) -> Option<bool> {
        crate::gsp_bringup::with_ga100_regs(gpu_id, generation, |io| force_disable_buffer(io))
            .and_then(|r| r.ok())
    }

    fn free_ring(&mut self, gpu_id: u32, generation: u64, handle: u64) {
        crate::gsp_bringup::free_session_dma_in(gpu_id, generation, handle);
    }

    fn start_poller(&mut self) {
        unsafe { nv_rs_gsp_fault_poll_start() };
    }

    fn stop_poller_sync(&mut self) {
        unsafe { nv_rs_gsp_fault_poll_stop() };
    }

    fn log(&mut self, event: LogEvent, gpu_id: u32, a: u64, b: u64, c: u64, d: u64) {
        unsafe { nv_rs_gsp_fault_log(event as u32, gpu_id, a, b, c, d) };
    }
}

/// Publishes which GPU each slot serves to [`note_rc`].
fn publish_rc_slots(reg: &Registry) {
    let mut i = 0usize;
    while i < MAX_SLOTS {
        let s = &reg.slots[i];
        let gpu = if s.state == SlotState::Registered {
            s.gpu_id
        } else {
            0
        };
        RC_GPU[i].store(gpu, Ordering::Release);
        i += 1;
    }
}

/// The RC_TRIGGERED atomics of slot `idx`: a ChID bitmap and a count.
struct KernelRcLedger {
    idx: usize,
}

impl RcLedger for KernelRcLedger {
    fn reset(&mut self, chid: u32) {
        if (chid as usize) < RC_CHID_WORDS * 64 {
            RC_CHIDS[self.idx][chid as usize / 64]
                .fetch_and(!(1u64 << (chid % 64)), Ordering::AcqRel);
        }
    }

    fn seen(&mut self, chid: Option<u32>, _armed_count: u64) -> bool {
        match chid {
            Some(c) if (c as usize) < RC_CHID_WORDS * 64 => {
                RC_CHIDS[self.idx][c as usize / 64].load(Ordering::Acquire) & (1u64 << (c % 64))
                    != 0
            }
            // Without a channel-specific ChID, do not let an RC on another channel suppress
            // this channel's fallback report.
            _ => false,
        }
    }

    fn count(&mut self) -> u64 {
        RC_COUNT[self.idx].load(Ordering::Acquire)
    }
}

/// Whether a VA space sent to GSP-RM on `gpu_id` keeps `ENABLE_PAGE_FAULTING`
/// (`vaspace::gsp_forward_flags`): with `gsp_replayable_faults` on, only while this GPU's
/// replayable buffer is registered with its session, registering it on first use. Off: exactly
/// `gsp_vas_replay`, as before.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock` (the RM alloc path) and no other driver lock.
#[inline(never)]
pub(crate) unsafe fn forward_page_faulting(gpu_id: u32) -> bool {
    let vas_replay = nv_rs_gsp_vas_replay();
    if !enabled() {
        return vas_replay;
    }
    let reg = &mut *ptr::addr_of_mut!(REGISTRY);
    let keep = reg.forward_page_faulting(&mut KernelOps, true, vas_replay, gpu_id);
    publish_rc_slots(reg);
    keep
}

/// Teardown of `gpu_id`'s buffer before its session goes (see `Registry::teardown_gpu`).
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock`, and neither `nv_rs_uvm_lock` nor the GSP RPC mutex; the
/// session must still be installed when GSP-RM is expected to confirm the unregister.
#[inline(never)]
pub(crate) unsafe fn teardown_gpu_locked(gpu_id: u32) {
    if !enabled() {
        return;
    }
    let reg = &mut *ptr::addr_of_mut!(REGISTRY);
    reg.teardown_gpu(&mut KernelOps, true, gpu_id);
    publish_rc_slots(reg);
}

/// As [`teardown_gpu_locked`] for a caller that holds no driver lock (GSP-RM boot over a live
/// session).
#[inline(never)]
pub(crate) fn teardown_gpu_unlocked(gpu_id: u32) {
    if !enabled() {
        return;
    }
    unsafe {
        nv_rs_rmapi_node_lock();
        teardown_gpu_locked(gpu_id);
        nv_rs_rmapi_node_unlock();
    }
}

/// Every GPU's buffer (node exit, before the sessions go). No driver lock held.
#[inline(never)]
pub(crate) fn teardown_all_unlocked() {
    if !enabled() {
        return;
    }
    unsafe {
        nv_rs_rmapi_node_lock();
        let reg = &mut *ptr::addr_of_mut!(REGISTRY);
        reg.teardown_all(&mut KernelOps, true);
        publish_rc_slots(reg);
        nv_rs_rmapi_node_unlock();
    }
}

/// `NV_VGPU_MSG_EVENT_RC_TRIGGERED` seen for `(gpu_id, chid)`, from the threaded IRQ drain and
/// `on_async_event`: atomics only (no lock, no allocation, no sleep). Feeds the fallback report
/// while `gsp_replayable_faults` and `gsp_replay_report_fatal` are on ([`ledger_note_rc`]).
#[inline(never)]
pub(crate) fn note_rc(gpu_id: u32, chid: u32, except_type: u32) {
    if gpu_id == 0 || !enabled() || !unsafe { nv_rs_gsp_replay_report_fatal() } {
        return;
    }
    ledger_note_rc(gpu_id, chid, except_type);
}

/// [`note_rc`] past the module parameters: counts the record into the RC ledger of every slot
/// that serves `gpu_id`. A FAST_PATH record (`ROBUST_CHANNEL_FAST_PATH_ERROR`) is no RC of the
/// channel it names: it only asks CPU-RM to acknowledge, and stock returns before any RC
/// handling (`kernel_gsp.c:606-611`). It is not counted, so it never settles a pending report.
#[inline(always)]
fn ledger_note_rc(gpu_id: u32, chid: u32, except_type: u32) {
    if except_type == nv_rs_core::gpu::gsp_cuda_mem_580::ROBUST_CHANNEL_FAST_PATH_ERROR {
        return;
    }
    let mut i = 0usize;
    while i < MAX_SLOTS {
        if RC_GPU[i].load(Ordering::Acquire) == gpu_id {
            if (chid as usize) < RC_CHID_WORDS * 64 {
                RC_CHIDS[i][chid as usize / 64].fetch_or(1u64 << (chid % 64), Ordering::Release);
            }
            RC_COUNT[i].fetch_add(1, Ordering::Release);
        }
        i += 1;
    }
}

/// The ring as coherent sysmem the MMU writes: volatile accesses, little-endian packet words.
struct KernelRing {
    base: *mut u32,
    entries: u32,
}

impl RingMem for KernelRing {
    fn entries(&self) -> u32 {
        self.entries
    }
    fn read_word(&mut self, index: u32, word: u32) -> u32 {
        if self.base.is_null() || index >= self.entries || word >= 8 {
            return 0;
        }
        let off = index as usize * 8 + word as usize;
        u32::from_le(unsafe { ptr::read_volatile(self.base.add(off)) })
    }
    fn write_word(&mut self, index: u32, word: u32, value: u32) {
        if self.base.is_null() || index >= self.entries || word >= 8 {
            return;
        }
        let off = index as usize * 8 + word as usize;
        unsafe { ptr::write_volatile(self.base.add(off), value.to_le()) };
    }
    fn acquire(&mut self) {
        fence(Ordering::Acquire);
    }
    fn relax(&mut self) {
        core::hint::spin_loop();
    }
}

fn ring_of(s: &ReplayableSlot) -> KernelRing {
    KernelRing {
        base: s.cpu as *mut u32,
        entries: s.ring.entries,
    }
}

/// Instance pointer to channel, and the UVM tree that channel's space maps through.
struct KernelHandler {
    gpu_id: u32,
}

impl Ga100FaultHandler for KernelHandler {
    fn resolve(&mut self, fault: &CoalescedFault) -> Option<FaultOwner> {
        let video = matches!(fault.inst_aperture, InstAperture::Video);
        let ch = unsafe {
            crate::rmapi_node::gsp_channel_by_instance(self.gpu_id, fault.inst_ptr, video)
        }?;
        let pdb =
            unsafe { crate::uvm_node::gsp_tree_pdb(self.gpu_id, ch.client, ch.vaspace_handle) };
        Some(FaultOwner {
            client: ch.client,
            space: ch.vaspace_handle,
            key: (u64::from(ch.client) << 32) | u64::from(ch.object),
            chid: ch.chid_hw().then_some(ch.chid),
            pdb,
        })
    }

    fn map(&mut self, fault: &CoalescedFault, owner: &FaultOwner) -> FaultMapResult {
        unsafe {
            crate::uvm_node::gsp_map_managed_fault(self.gpu_id, owner.client, owner.space, fault)
        }
    }
}

/// `c` of the cancel line (`nv_rs_gsp_fault_log`, event 6): MMU engine id (48:40, the VEID is
/// that minus the GR base), GPC (39:32), client (31:24), HUB client type (16), fault type (15:8),
/// access type (7:0).
fn record_fields(f: &CoalescedFault, client_hub: bool) -> u64 {
    (u64::from(f.engine_id & 0x1ff) << 40)
        | (u64::from(f.gpc_id) << 32)
        | (u64::from(f.client_id) << 24)
        | (u64::from(client_hub) << 16)
        | (u64::from(f.fault_type) << 8)
        | u64::from(match f.access_type {
            nv_rs_core::uvm::fault_packet::AccessType::Read => 0u8,
            nv_rs_core::uvm::fault_packet::AccessType::Write => 1,
            nv_rs_core::uvm::fault_packet::AccessType::AtomicStrong => 2,
            nv_rs_core::uvm::fault_packet::AccessType::Prefetch => 3,
            nv_rs_core::uvm::fault_packet::AccessType::AtomicWeak => 4,
            nv_rs_core::uvm::fault_packet::AccessType::Unknown(v) => v,
        })
}

/// `d` of the cancel line: ChID (63:32, all-ones when unknown), cancels issued in the batch
/// (31:24) and on this channel's uTLBs (23:16), the forms those went out in
/// (`CancelForm::log_bit`, 10:8), a uTLB of the channel deferred to a later batch (3), commit
/// failed (2), uncancellable (1). Counts saturate at 255.
fn cancel_flags(
    chid: u64,
    batch_issued: u32,
    rec_issued: u32,
    forms: u8,
    deferred: bool,
    commit_failed: bool,
    uncancellable: bool,
) -> u64 {
    (chid << 32)
        | (u64::from(batch_issued.min(0xff)) << 24)
        | (u64::from(rec_issued.min(0xff)) << 16)
        | (u64::from(forms & 0x7) << 8)
        | (u64::from(deferred) << 3)
        | (u64::from(commit_failed) << 2)
        | (u64::from(uncancellable) << 1)
}

/// Sends the raw packet with `0x2080_0177`: GSP-RM RCs the channel owning its instance block.
fn send_report(gpu_id: u32, raw: &[u32; 8]) -> NvStatus {
    let mut params = [0u8; REPORT_NON_REPLAYABLE_FAULT_BYTES];
    encode_report_fault(&mut params, raw);
    internal_control(gpu_id, CTRL_GPU_REPORT_NON_REPLAYABLE_FAULT, &mut params)
}

/// A commit, flush or fetch of slot `s` failed with `status`: register work pauses
/// ([`nv_rs_core::uvm::gsp_replayable::Backoff`]); logged at failures 1, 2, 4, 8, ...
fn note_failure(s: &mut ReplayableSlot, gpu: u32, status: u64, now: u64) {
    let delay = s.backoff.fail(now);
    if s.backoff.streak.is_power_of_two() {
        unsafe {
            nv_rs_gsp_fault_log(
                LogEvent::Backoff as u32,
                gpu,
                u64::from(s.backoff.streak),
                delay,
                status,
                0,
            )
        };
    }
}

/// One GPU's share of a poll: up to [`MAX_BATCHES_PER_RUN`] batches (fetch under the RPC mutex,
/// classify and service without it, cancel, flush and replay under it), then the due fallback
/// reports. Register work waits while the slot backs off after a failure. Returns the raw
/// packets consumed.
unsafe fn service_slot(idx: usize) -> u32 {
    let reg = &mut *ptr::addr_of_mut!(REGISTRY);
    let s = &mut reg.slots[idx];
    let gpu = s.gpu_id;
    let generation = s.generation;
    let scratch = &mut *ptr::addr_of_mut!(SCRATCH);
    let plan = &mut *ptr::addr_of_mut!(PLAN);
    let mut handler = KernelHandler { gpu_id: gpu };
    let mut ledger = KernelRcLedger { idx };
    let form = CancelForm::from_param(nv_rs_gsp_replay_cancel_form());
    let report = nv_rs_gsp_replay_report_fatal();
    let mut mem = ring_of(s);
    let mut raw_total = 0u32;
    let mut batch = 0u32;
    let start_ns = nv_rs_clock_monotonic_ns();
    if !s.backoff.ready(start_ns) {
        batch = MAX_BATCHES_PER_RUN;
    } else if s.replay_due {
        // The last commit failed after consuming its faults: flush and replay so they come back.
        let ring = &mut s.ring;
        let flushed = crate::gsp_bringup::with_ga100_regs(gpu, generation, |io| {
            ring.flush(io, &mut mem, true)
        });
        match flushed {
            Some(Ok(_)) => {
                s.replay_due = s.ring.cached_get != s.ring.cached_put;
                s.backoff.succeed();
            }
            Some(Err(st)) => {
                note_failure(s, gpu, u64::from(st.0), start_ns);
                batch = MAX_BATCHES_PER_RUN;
            }
            None => batch = MAX_BATCHES_PER_RUN,
        }
    }
    while batch < MAX_BATCHES_PER_RUN && s.ring.has_pending(&mut mem) {
        let ring = &mut s.ring;
        let fetched = crate::gsp_bringup::with_ga100_regs(gpu, generation, |io| {
            ring.fetch(io, &mut mem, &mut scratch[..], BATCH_RAW)
        });
        let stats = match fetched {
            Some(Ok(st)) => st,
            Some(Err(st)) => {
                note_failure(s, gpu, u64::from(st.0), nv_rs_clock_monotonic_ns());
                break;
            }
            None => break,
        };
        if stats.skipped != 0 {
            nv_rs_gsp_fault_log(
                LogEvent::SkippedUnwritten as u32,
                gpu,
                u64::from(s.ring.cached_get),
                u64::from(s.ring.cached_put),
                u64::from(s.ring.skipped),
                0,
            );
        }
        if stats.stalled {
            nv_rs_gsp_fault_log(
                LogEvent::Stalled as u32,
                gpu,
                u64::from(s.ring.cached_get),
                u64::from(s.ring.cached_put),
                u64::from(s.ring.stall_polls),
                0,
            );
        }
        if stats.raw == 0 {
            if stats.skipped != 0 {
                s.replay_due = true;
            }
            break;
        }
        raw_total = raw_total.saturating_add(stats.raw);
        plan.classify(&mut scratch[..stats.coalesced as usize], &mut handler, form);
        // Reports are armed before the cancels so an RC that follows at once is not missed; a
        // channel armed in an earlier batch keeps the RC evidence it has (arm_records).
        if report {
            let now = nv_rs_clock_monotonic_ns();
            s.reports
                .arm_records(&plan.records[..plan.nrecords], now, &mut ledger);
        }
        let ring = &mut s.ring;
        let committed = crate::gsp_bringup::with_ga100_regs(gpu, generation, |io| {
            plan.commit(ring, io, &mut mem)
        });
        let (flushed, commit_ok) = match committed {
            Some(Ok(cs)) => (cs.flushed, true),
            Some(Err(st)) => {
                nv_rs_gsp_fault_log(LogEvent::CommitFailed as u32, gpu, u64::from(st.0), 0, 0, 0);
                s.replay_due = true;
                note_failure(s, gpu, u64::from(st.0), nv_rs_clock_monotonic_ns());
                (0, false)
            }
            None => {
                nv_rs_gsp_fault_log(LogEvent::CommitFailed as u32, gpu, u64::MAX, 0, 0, 0);
                s.replay_due = true;
                (0, false)
            }
        };
        if commit_ok {
            s.backoff.succeed();
        }
        // Counted from the cancels that completed, also when the commit stopped part-way.
        let issued = plan.issued_count();
        for rec in &plan.records[..plan.nrecords] {
            let chid = rec
                .owner
                .and_then(|o| o.chid)
                .map_or(0xffff_ffff, u64::from);
            let hub = matches!(
                rec.client_type,
                nv_rs_core::uvm::fault_packet::ClientType::Hub
            );
            let (rec_issued, forms) = plan.issued_for(rec);
            nv_rs_gsp_fault_log(
                LogEvent::Cancel as u32,
                gpu,
                rec.fault.inst_ptr,
                rec.fault.page_va,
                record_fields(&rec.fault, hub),
                cancel_flags(
                    chid,
                    issued,
                    rec_issued,
                    forms,
                    rec.deferred,
                    !commit_ok,
                    rec.uncancellable,
                ),
            );
        }
        if plan.stale != 0 {
            nv_rs_gsp_fault_log(LogEvent::Stale as u32, gpu, u64::from(plan.stale), 0, 0, 0);
        }
        nv_rs_gsp_diag(
            0x0f50,
            (u64::from(gpu) << 32) | u64::from(stats.raw),
            (u64::from(stats.coalesced) << 32) | u64::from(plan.mapped + plan.already_mapped),
            (u64::from(plan.fatal) << 32) | u64::from(issued),
            (u64::from(!commit_ok) << 32) | u64::from(flushed),
        );
        // Stock's prefetch throttle, after each serviced batch (enable_disable_prefetch_faults).
        if commit_ok {
            let now = nv_rs_clock_monotonic_ns();
            if let Some(enable) = s.prefetch.decide(plan.invalid_prefetch, now) {
                let set = crate::gsp_bringup::with_ga100_regs(gpu, generation, |io| {
                    set_prefetch_faults(io, enable)
                });
                if matches!(set, Some(Ok(_))) {
                    s.prefetch.applied(enable, now);
                    nv_rs_gsp_fault_log(
                        LogEvent::Prefetch as u32,
                        gpu,
                        u64::from(enable),
                        u64::from(plan.invalid_prefetch),
                        0,
                        0,
                    );
                }
            }
        }
        s.batches = s.batches.saturating_add(1);
        s.faults = s.faults.saturating_add(u64::from(stats.raw));
        s.cancels = s.cancels.saturating_add(u64::from(issued));
        batch += 1;
        if !commit_ok {
            break;
        }
    }
    if report && s.reports.any_active() {
        // A channel that is gone (freed) frees its entry: a new channel at the same instance
        // address can be reported again.
        s.reports.forget_dead(|key, inst| {
            crate::rmapi_node::gsp_channel_by_instance(gpu, inst, true)
                .or_else(|| crate::rmapi_node::gsp_channel_by_instance(gpu, inst, false))
                .is_some_and(|c| ((u64::from(c.client) << 32) | u64::from(c.object)) == key)
        });
    }
    if report && s.reports.any_due() {
        let due = &mut *ptr::addr_of_mut!(DUE);
        let now = nv_rs_clock_monotonic_ns();
        let n = s.reports.settle(now, &mut ledger, &mut due[..]);
        for r in &due[..n] {
            let st = send_report(gpu, &r.raw);
            let event = if st == NvStatus::OK {
                LogEvent::Report
            } else {
                LogEvent::ReportFailed
            };
            nv_rs_gsp_fault_log(
                event as u32,
                gpu,
                r.inst_ptr,
                r.chid.map_or(u64::MAX, u64::from),
                u64::from(st.0),
                u64::from(r.raw[7]),
            );
        }
    }
    raw_total
}

/// A GSP-RM channel's instance block on `gpu_id` is about to be released (GSP-RM freed the
/// channel): flushes the replayable ring and replays, as stock does before a user channel's
/// instance pointer can be reused ("prevents us from re-allocating the same instance pointer for
/// a new channel and mis-attributing old faults to it", `uvm_deferred_free_object_channel`,
/// `uvm_va_space.c:1963-1980`, with `uvm_gpu_fault_buffer_flush`,
/// `uvm_gpu_replayable_faults.c:674-693`), and drops the channel's pending reports. The poll work
/// only trylocks `nv_rs_rmapi_lock`, so without this the duplicates of a cancelled fault can
/// outlive the channel and be charged to the next one at that address.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock` and not the GSP RPC mutex.
#[inline(never)]
pub(crate) unsafe fn channel_freed(gpu_id: u32, inst_phys: u64) {
    if gpu_id == 0 || !enabled() {
        return;
    }
    let reg = &mut *ptr::addr_of_mut!(REGISTRY);
    let Some(idx) = reg.slot(gpu_id) else {
        return;
    };
    let s = &mut reg.slots[idx];
    if s.state != SlotState::Registered {
        return;
    }
    s.reports.forget_instance(inst_phys);
    let now = nv_rs_clock_monotonic_ns();
    if !s.backoff.ready(now) {
        return;
    }
    let generation = s.generation;
    let mut mem = ring_of(s);
    let ring = &mut s.ring;
    let flushed = crate::gsp_bringup::with_ga100_regs(gpu_id, generation, |io| {
        ring.flush(io, &mut mem, true)
    });
    match flushed {
        Some(Ok(n)) => {
            s.replay_due = s.ring.cached_get != s.ring.cached_put;
            s.backoff.succeed();
            if n != 0 {
                nv_rs_gsp_fault_log(
                    LogEvent::ChannelFlush as u32,
                    gpu_id,
                    inst_phys,
                    u64::from(n),
                    0,
                    0,
                );
            }
        }
        Some(Err(st)) => {
            s.replay_due = true;
            note_failure(s, gpu_id, u64::from(st.0), now);
        }
        None => {}
    }
}

/// Poll work, `nv_rs_rmapi_lock` held: whether a registered ring has a fault waiting (stock's
/// lock-free fast paths: an unconsumed cached range or `VALID` at `GET`) and is not backing off,
/// or a report is due.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock`.
#[no_mangle]
#[inline(never)]
pub unsafe extern "C" fn nv_rs_gsp_fault_pending_locked() -> bool {
    if !enabled() {
        return false;
    }
    let reg = &mut *ptr::addr_of_mut!(REGISTRY);
    let now = nv_rs_clock_monotonic_ns();
    let mut i = 0usize;
    while i < MAX_SLOTS {
        let s = &reg.slots[i];
        if s.state == SlotState::Registered
            && crate::gsp_bringup::live_session_generation(s.gpu_id) == Some(s.generation)
        {
            if s.reports.any_due() {
                return true;
            }
            if s.backoff.ready(now) {
                let mut mem = ring_of(s);
                if s.replay_due || s.ring.has_pending(&mut mem) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// Poll work, `nv_rs_rmapi_lock` and `nv_rs_uvm_lock` held: services every registered ring.
/// Returns the raw packets consumed.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock` then `nv_rs_uvm_lock`, and no spinlock.
#[no_mangle]
#[inline(never)]
pub unsafe extern "C" fn nv_rs_gsp_fault_service_locked() -> u32 {
    if !enabled() {
        return 0;
    }
    let mut total = 0u32;
    let mut i = 0usize;
    while i < MAX_SLOTS {
        let reg = &*ptr::addr_of!(REGISTRY);
        let s = &reg.slots[i];
        if s.state == SlotState::Registered
            && crate::gsp_bringup::live_session_generation(s.gpu_id) == Some(s.generation)
        {
            total = total.saturating_add(service_slot(i));
        }
        i += 1;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use nv_rs_core::uvm::gsp_replayable::{
        Ga100Ring, VfRegs, GETPTR_CORRUPTED, OVERFLOW, VF_REPLAYABLE_GET, VF_REPLAYABLE_PUT,
    };
    use std::vec::Vec;

    /// A FAST_PATH record naming a channel is not counted into the RC ledger, so it cannot
    /// settle a pending fallback report for that channel or for an unknown one; an ordinary RC
    /// of the same channel is counted (merge-train S7). Past the module parameters
    /// (`ledger_note_rc`), so the test needs no stand-ins for them.
    #[test]
    fn a_fast_path_rc_record_does_not_count_as_an_rc() {
        use nv_rs_core::gpu::gsp_cuda_mem_580::ROBUST_CHANNEL_FAST_PATH_ERROR;
        // A GPU id and ledger slot no other test uses: the ledger atomics are global.
        const GPU: u32 = 0x00fe_7200;
        let idx = MAX_SLOTS - 1;
        let chid = 0x22u32;
        let mut ledger = KernelRcLedger { idx };
        ledger.reset(chid);
        RC_GPU[idx].store(GPU, Ordering::Release);
        let armed = ledger.count();

        ledger_note_rc(GPU, chid, ROBUST_CHANNEL_FAST_PATH_ERROR);
        assert_eq!(ledger.count(), armed);
        assert!(!ledger.seen(Some(chid), armed));
        assert!(!ledger.seen(None, armed));

        // exceptType 31 (an MMU fault RC) on the same channel.
        ledger_note_rc(GPU, chid, 31);
        assert_eq!(ledger.count(), armed + 1);
        assert!(ledger.seen(Some(chid), armed));
        // An RC on chid must not suppress an unrelated channel with unknown ChID (None).
        assert!(!ledger.seen(None, armed));

        RC_GPU[idx].store(0, Ordering::Release);
        ledger.reset(chid);
    }

    struct Regs {
        put: u32,
        writes: Vec<(u32, u32)>,
    }

    impl VfRegs for Regs {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            Ok(if offset == VF_REPLAYABLE_PUT { self.put } else { 0 })
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.writes.push((offset, value));
            Ok(())
        }
    }

    /// The ring as the MMU leaves it in coherent sysmem: little-endian words, read and cleared
    /// through the volatile accessors, never past the ring.
    #[test]
    fn kernel_ring_reads_packets_and_clears_only_valid() {
        let mut words: Vec<u32> = std::vec![0; 8 * 4];
        // Entry 1: GPC2 GPCCLIENT_T1_0, FAULT_PDE, VIRT_WRITE at 0x10000 (clc369.h layout).
        let w7 = (1u32 << 7) | (1 << 16) | (2 << 24) | (1 << 30) | (1 << 31);
        let pkt = [0x7_fdf0_1000u64 as u32, 0x7, 0x10000, 0, 0x55, 0, 0, w7];
        for (i, w) in pkt.iter().enumerate() {
            words[8 + i] = w.to_le();
        }
        let mut mem = KernelRing {
            base: words.as_mut_ptr(),
            entries: 4,
        };
        assert_eq!(mem.read_word(4, 0), 0, "out of range reads nothing");
        mem.write_word(0, 8, 0xdead);
        let mut ring = Ga100Ring::new(4);
        ring.cached_get = 1;
        ring.cached_put = 1;
        let mut regs = Regs {
            put: 2,
            writes: Vec::new(),
        };
        assert!(ring.has_pending(&mut mem));
        let mut out = [Ga100Fault::empty(); 4];
        let st = ring.fetch(&mut regs, &mut mem, &mut out, 16).unwrap();
        assert_eq!((st.raw, st.coalesced), (1, 1));
        assert_eq!(out[0].fault.inst_ptr, 0x7_fdf0_1000);
        assert_eq!(out[0].fault.page_va, 0x10000);
        assert_eq!(out[0].fault.gpc_id, 2);
        assert_eq!(out[0].raw, pkt);
        // Only VALID went; the rest of the packet and the neighbours are untouched.
        assert_eq!(u32::from_le(words[8 + 7]), w7 & !(1 << 31));
        assert_eq!(u32::from_le(words[8]), pkt[0]);
        assert!(words[..8].iter().chain(words[16..].iter()).all(|w| *w == 0));
        assert_eq!(
            regs.writes,
            std::vec![
                (VF_REPLAYABLE_GET, 2),
                (VF_REPLAYABLE_GET, 2 | OVERFLOW | GETPTR_CORRUPTED)
            ]
        );
    }

    /// `record_fields` and `cancel_flags` pack what `nv_rs_gsp_fault_log` (uvm_node.c, event 6)
    /// unpacks.
    #[test]
    fn cancel_log_fields_match_the_c_decoder() {
        let f = CoalescedFault {
            gpc_id: 7,
            client_id: 0x28,
            fault_type: 0xd,
            engine_id: 0x45,
            access_type: nv_rs_core::uvm::fault_packet::AccessType::AtomicWeak,
            ..CoalescedFault::empty()
        };
        let c = record_fields(&f, true);
        assert_eq!((c >> 40) & 0x1ff, 0x45);
        assert_eq!((c >> 32) & 0xff, 7);
        assert_eq!((c >> 24) & 0xff, 0x28);
        assert_eq!((c >> 16) & 1, 1);
        assert_eq!((c >> 8) & 0xff, 0xd);
        assert_eq!(c & 0xff, 4, "ATOMIC_WEAK is entry 4 of the C access table");

        let all = CancelForm::AllPdb.log_bit();
        let space = CancelForm::SpacePdb.log_bit();
        let d = cancel_flags(19, 3, 2, all | space, true, false, true);
        assert_eq!(d >> 32, 19);
        assert_eq!((d >> 24) & 0xff, 3, "issued in the batch");
        assert_eq!((d >> 16) & 0xff, 2, "issued for this channel");
        // The C table: index 5 = "pdb+all_pdb".
        assert_eq!((d >> 8) & 7, 5);
        assert_eq!(d & 0xf, 0b1010, "deferred, uncancellable");
        let d = cancel_flags(0xffff_ffff, 300, 0, 0, false, true, false);
        assert_eq!(d >> 32, 0xffff_ffff);
        assert_eq!((d >> 24) & 0xff, 0xff, "saturates");
        assert_eq!((d >> 8) & 7, 0, "none");
        assert_eq!(d & 0xf, 0b0100);
        assert_eq!(CancelForm::VfDummyPdb.log_bit(), 2, "vf_pdb0 is entry 2");
    }
}
