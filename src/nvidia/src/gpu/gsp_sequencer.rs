//! GSP-RM CPU Sequencer (`GSP_RUN_CPU_SEQUENCER`, event `0x1002`) opcode stream
//! decoder and `RegisterIo` executor for Turing, Ampere, Ada, Hopper, and Blackwell.
//!
//! During GSP-RM boot (`BootPhase::RegistrySent`), GSP-RM sends a packed stream of
//! `GSP_SEQ_BUF_OPCODE_*` commands for the CPU host to execute privileged BAR0
//! register writes, read-modify-writes, polls, delays, and Falcon/RISC-V core
//! reset/start/halt/resume operations.
use crate::gpu::gsp_falcon_hs::GPU_TIMEOUT_DEFAULT_US;
use crate::gpu::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// `rpc_run_cpu_sequencer_v17_00` fixed header size (`0x28` bytes: `bufferSizeDWord` + `cmdIndex`
/// + `regSaveArea[8]`, verified in `_nv041260rm` `[A]`).
pub const SEQUENCER_HEADER_BYTES: usize = 0x28;
/// Number of 32-bit slots in `rpc_run_cpu_sequencer_v17_00.regSaveArea` (`0..=7`, `_nv041260rm`).
pub const REG_SAVE_AREA_LEN: usize = 8;

/// `GSP_SEQ_BUF_OPCODE` discriminants (`580.178.04` GSP-RM sequencer protocol, `_nv041260rm`).
pub mod opcode {
    pub const REG_WRITE: u32 = 0;
    pub const REG_MODIFY: u32 = 1;
    pub const REG_POLL: u32 = 2;
    pub const DELAY_US: u32 = 3;
    pub const REG_STORE: u32 = 4;
    pub const CORE_RESET: u32 = 5;
    pub const CORE_START: u32 = 6;
    pub const CORE_WAIT_FOR_HALT: u32 = 7;
    pub const CORE_RESUME: u32 = 8;
}

/// Decoded GSP CPU sequencer command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    RegWrite {
        addr: u32,
        val: u32,
    },
    RegModify {
        addr: u32,
        mask: u32,
        val: u32,
    },
    RegPoll {
        addr: u32,
        mask: u32,
        val: u32,
        timeout_us: u32,
        error: u32,
    },
    DelayUs {
        val: u32,
    },
    RegStore {
        addr: u32,
        index: u32,
    },
    CoreReset,
    CoreStart,
    CoreWaitForHalt,
    CoreResume,
}

impl Command {
    /// Returns the payload size in bytes (excluding the 4-byte opcode word).
    pub const fn payload_bytes(op: u32) -> Option<usize> {
        match op {
            opcode::REG_WRITE | opcode::REG_STORE => Some(8),
            opcode::REG_MODIFY => Some(12),
            opcode::REG_POLL => Some(20),
            opcode::DELAY_US => Some(4),
            opcode::CORE_RESET
            | opcode::CORE_START
            | opcode::CORE_WAIT_FOR_HALT
            | opcode::CORE_RESUME => Some(0),
            _ => None,
        }
    }

    /// Decodes one command from `bytes`, returning `(Command, bytes_consumed)`.
    ///
    /// Returns `NvStatus(0x25)` (`NV_ERR_INVALID_DATA`) on truncated streams matching `_nv041260rm`.
    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), NvStatus> {
        if bytes.len() < 4 {
            return Err(NvStatus(0x25)); // NV_ERR_INVALID_DATA
        }
        let rd =
            |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let op = rd(0);
        let payload = Self::payload_bytes(op).ok_or(NvStatus::INVALID_ARGUMENT)?;
        let total = 4 + payload;
        if bytes.len() < total {
            return Err(NvStatus(0x25)); // NV_ERR_INVALID_DATA
        }
        let cmd = match op {
            opcode::REG_WRITE => Self::RegWrite {
                addr: rd(4),
                val: rd(8),
            },
            opcode::REG_MODIFY => Self::RegModify {
                addr: rd(4),
                mask: rd(8),
                val: rd(12),
            },
            opcode::REG_POLL => Self::RegPoll {
                addr: rd(4),
                mask: rd(8),
                val: rd(12),
                timeout_us: rd(16),
                error: rd(20),
            },
            opcode::DELAY_US => Self::DelayUs { val: rd(4) },
            opcode::REG_STORE => Self::RegStore {
                addr: rd(4),
                index: rd(8),
            },
            opcode::CORE_RESET => Self::CoreReset,
            opcode::CORE_START => Self::CoreStart,
            opcode::CORE_WAIT_FOR_HALT => Self::CoreWaitForHalt,
            opcode::CORE_RESUME => Self::CoreResume,
            _ => return Err(NvStatus::INVALID_ARGUMENT),
        };
        Ok((cmd, total))
    }
}

/// Platform callbacks for sequencer execution beyond raw BAR0 `RegisterIo`.
pub trait SequencerHost: RegisterIo {
    fn delay_us(&mut self, us: u32);
    fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus>;
    fn core_op(&mut self, op: u32) -> Result<(), NvStatus>;
    /// Monotonic time in nanoseconds that REG_POLL deadlines run on. `None` (the default, for
    /// hosts without a clock) makes a poll count the delays it requests instead. A poll also
    /// counts them while the clock shows less, so a clock that stalls or steps back cannot keep
    /// a wait from ending.
    fn poll_time_ns(&mut self) -> Option<u64> {
        None
    }
    /// One OS timer tick in nanoseconds (`osGetMonotonicTickResolutionNs`, one jiffy on Linux):
    /// the padding stock's `timeoutSet` adds to an OS-timer deadline. nvidia_rs pads every
    /// REG_POLL timeout but 0 by it (see [`reg_poll_budget_ns`]).
    fn os_tick_ns(&mut self) -> u64 {
        REG_POLL_FALLBACK_TICK_NS
    }
}

/// `NV_ERR_TIMEOUT`.
const NV_ERR_TIMEOUT: NvStatus = NvStatus(0x65);
/// [`SequencerHost::os_tick_ns`] of a host that does not know its tick: one jiffy at `HZ=1000`,
/// the shortest Linux tick (and the tick of the 6.8 kernels this driver is built for).
pub const REG_POLL_FALLBACK_TICK_NS: u64 = 1_000_000;
/// Longest REG_POLL wait in microseconds, before the tick padding: what a timeout of 0 waits
/// (`GPU_TIMEOUT_DEFAULT_US`, as nouveau r535's `timeout ?: 4000000`), and where a longer explicit
/// timeout is cut. Stock bounds both by the thread-state deadline instead (`timeoutCheck`): the
/// default timeout outside device init, but at least 60 s while GSP-RM boots
/// (`DEVICE_INIT_TIMEOUT_MS`, `thread_state.c`), so a boot poll that needs more than 4 s passes
/// on stock and fails here. GSP-RM's boot polls finish in well under a millisecond, and a stuck
/// one fails the boot in 4 s instead of a minute.
pub const REG_POLL_MAX_TIMEOUT_US: u32 = GPU_TIMEOUT_DEFAULT_US;
/// Busy-wait step between REG_POLL reads for the first [`REG_POLL_FINE_US`] of a wait, so a
/// condition that turns true is seen within about a microsecond plus one register read.
pub const REG_POLL_FINE_STEP_US: u32 = 1;
/// How long a REG_POLL keeps [`REG_POLL_FINE_STEP_US`], in microseconds.
pub const REG_POLL_FINE_US: u32 = 1_000;
/// Busy-wait step after that, up to [`REG_POLL_SPIN_US`]. Both busy steps are below the kernel
/// hosts' sleep threshold (`GSP_SLEEP_THRESHOLD_US`, 200 us), so they spin.
pub const REG_POLL_COARSE_STEP_US: u32 = 20;
/// How long a REG_POLL spins at all, in microseconds.
pub const REG_POLL_SPIN_US: u32 = 10_000;
/// Step after that: the kernel hosts' sleep threshold, so a longer wait sleeps between reads
/// (`usleep_range`) instead of holding the CPU for up to 4 s. Stock spins and yields the CPU
/// every 2 s (`threadStateYieldCpuIfNecessary`). The kernel runs this executor in process
/// context holding only mutexes, where its DELAY_US and core ops can already sleep.
pub const REG_POLL_SLEEP_STEP_US: u32 = 200;

/// Wait budget of a REG_POLL in nanoseconds, from just after its first read (where
/// `kgspExecuteSequencerBuffer` calls `gpuSetTimeout(pGpu, regPoll.timeout, &timeout, 0)`):
/// - `timeout_us == 0` waits `GPU_TIMEOUT_DEFAULT_US`, 4 s, as nouveau r535 does
///   (`timeout ?: 4000000`). Stock's `timeoutSet` maps 0 to the default timeout (padded by a
///   tick like any OS-timer deadline) but also sets `GPU_TIMEOUT_FLAGS_USE_THREAD_STATE`, so the
///   thread-state deadline governs it: at least 60 s during device init, where GSP-RM's boot
///   buffers run.
/// - Any other timeout waits `timeout_us`, cut to [`REG_POLL_MAX_TIMEOUT_US`], plus one OS tick,
///   as `timeoutSet` pads an OS-timer deadline (`timeoutNs += osGetMonotonicTickResolutionNs()`):
///   stock's OS timer is jiffies, so a short poll that starts late in a tick must not expire
///   early, and even a 1 us poll waits about a tick, not one read.
pub const fn reg_poll_budget_ns(timeout_us: u32, tick_ns: u64) -> u64 {
    if timeout_us == 0 {
        GPU_TIMEOUT_DEFAULT_US as u64 * 1_000
    } else {
        let us = if timeout_us > REG_POLL_MAX_TIMEOUT_US {
            REG_POLL_MAX_TIMEOUT_US
        } else {
            timeout_us
        };
        (us as u64 * 1_000).saturating_add(tick_ns)
    }
}

/// What one REG_POLL did, as [`execute_rpc_sequencer_observed`] reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegPollReport {
    /// Ordinal of the command in its buffer (0 = the first command): a command count, not a
    /// dword offset like the header's `cmdIndex` or stock's `current_cmd_index`.
    pub cmd_ordinal: u32,
    pub addr: u32,
    pub mask: u32,
    pub val: u32,
    /// The command's `timeout` field in microseconds (0 = the default timeout).
    pub timeout_us: u32,
    /// The command's `error` field. Stock only prints it; a timeout fails with `NV_ERR_TIMEOUT`.
    pub error: u32,
    /// First and last values read (0 while no read has succeeded).
    pub first: u32,
    pub last: u32,
    /// Successful reads, the matching one and the last read after the deadline included.
    pub reads: u32,
    /// Microseconds from just after the first read (where stock starts its timeout) to the
    /// outcome, the last read included: host clock time, or the delays the poll requested when
    /// the host has no clock (or its clock shows less). 0 when the first read matched.
    pub waited_us: u32,
    /// `NvStatus::OK` when the condition held, `NV_ERR_TIMEOUT` when the budget ran out, or the
    /// error of a failed read.
    pub status: NvStatus,
}

/// How long a poll has waited: the host clock since `start_ns`, but never less than the delays it
/// requested (`udelay` and `usleep_range` wait at least that long), so the wait ends even when the
/// clock stalls or steps back.
#[inline]
fn poll_elapsed_ns(host: &mut impl SequencerHost, start_ns: Option<u64>, requested_ns: u64) -> u64 {
    let clock_ns = match start_ns {
        Some(t0) => host.poll_time_ns().map_or(0, |now| now.saturating_sub(t0)),
        None => 0,
    };
    clock_ns.max(requested_ns)
}

/// Delay before the next REG_POLL read, `elapsed_ns` into the wait.
#[inline]
fn reg_poll_step_us(elapsed_ns: u64) -> u32 {
    if elapsed_ns < REG_POLL_FINE_US as u64 * 1_000 {
        REG_POLL_FINE_STEP_US
    } else if elapsed_ns < REG_POLL_SPIN_US as u64 * 1_000 {
        REG_POLL_COARSE_STEP_US
    } else {
        REG_POLL_SLEEP_STEP_US
    }
}

#[inline]
fn ns_to_us(ns: u64) -> u32 {
    let us = ns / 1_000;
    if us > u32::MAX as u64 {
        u32::MAX
    } else {
        us as u32
    }
}

/// `GSP_SEQ_BUF_OPCODE_REG_POLL` as `kgspExecuteSequencerBuffer` runs it: read, start the timeout
/// (`gpuSetTimeout(regPoll.timeout)`), then until `(value & mask) == val` check the timeout, wait
/// and read again. The deadline is [`reg_poll_budget_ns`] on the host clock; the wait steps 1 us
/// for the first millisecond, 20 us up to 10 ms, then 200 us. Once the deadline has passed the
/// register is read one last time before the poll fails, as stock's `timeoutCondWait` does for
/// exactly this reason: a CPU stalled right after a failing read (an interrupt, an SMI) must not
/// fail a condition that holds by then. Fills in `rep` as it goes.
fn reg_poll(host: &mut impl SequencerHost, rep: &mut RegPollReport) -> Result<(), NvStatus> {
    let value = host.read32(rep.addr)?;
    rep.first = value;
    rep.last = value;
    rep.reads = 1;
    if value & rep.mask == rep.val {
        return Ok(());
    }
    let budget_ns = reg_poll_budget_ns(rep.timeout_us, host.os_tick_ns());
    let start_ns = host.poll_time_ns();
    let mut requested_ns = 0u64;
    loop {
        let elapsed_ns = poll_elapsed_ns(host, start_ns, requested_ns);
        let expired = elapsed_ns >= budget_ns;
        if !expired {
            let step_us = reg_poll_step_us(elapsed_ns);
            host.delay_us(step_us);
            requested_ns += u64::from(step_us) * 1_000;
        }
        let outcome = match host.read32(rep.addr) {
            Err(st) => Some(Err(st)),
            Ok(value) => {
                rep.reads = rep.reads.saturating_add(1);
                rep.last = value;
                if value & rep.mask == rep.val {
                    Some(Ok(()))
                } else if expired {
                    Some(Err(NV_ERR_TIMEOUT))
                } else {
                    None
                }
            }
        };
        if let Some(res) = outcome {
            rep.waited_us = ns_to_us(poll_elapsed_ns(host, start_ns, requested_ns));
            return res;
        }
    }
}

/// Executes one decoded sequencer command matching `_nv041260rm` (`kgspRunCpuSequencer`).
/// `cmd_ordinal` is the command's ordinal in its buffer; `on_reg_poll` sees every REG_POLL.
fn execute_command<H: SequencerHost>(
    host: &mut H,
    cmd: Command,
    cmd_ordinal: u32,
    on_reg_poll: &mut impl FnMut(&mut H, &RegPollReport),
) -> Result<(), NvStatus> {
    match cmd {
        Command::RegWrite { addr, val } => host.write32(addr, val)?,
        Command::RegModify { addr, mask, val } => {
            // Exact `_nv041260rm` semantics: `(~mask & cur) | val` (val is not masked).
            let cur = host.read32(addr)?;
            host.write32(addr, (cur & !mask) | val)?;
        }
        Command::RegPoll {
            addr,
            mask,
            val,
            timeout_us,
            error,
        } => {
            // Exact `_nv041260rm` semantics: `(mask & cur) == val`; a timeout returns 0x65
            // whatever `error` says.
            let mut rep = RegPollReport {
                cmd_ordinal,
                addr,
                mask,
                val,
                timeout_us,
                error,
                first: 0,
                last: 0,
                reads: 0,
                waited_us: 0,
                status: NvStatus::OK,
            };
            let res = reg_poll(host, &mut rep);
            if let Err(st) = res {
                rep.status = st;
            }
            on_reg_poll(host, &rep);
            res?;
        }
        Command::DelayUs { val } => host.delay_us(val),
        Command::RegStore { addr, index } => {
            // Exact `_nv041260rm` bounds check: `if (7 < index) return 0x1f;`
            if index as usize >= REG_SAVE_AREA_LEN {
                return Err(NvStatus::INVALID_ARGUMENT);
            }
            let v = host.read32(addr)?;
            host.store_reg(index, v)?;
        }
        Command::CoreReset => host.core_op(opcode::CORE_RESET)?,
        Command::CoreStart => host.core_op(opcode::CORE_START)?,
        Command::CoreWaitForHalt => host.core_op(opcode::CORE_WAIT_FOR_HALT)?,
        Command::CoreResume => host.core_op(opcode::CORE_RESUME)?,
    }
    Ok(())
}

/// Executes `cmd_count` packed sequencer commands from `stream`.
pub fn execute_stream(
    host: &mut impl SequencerHost,
    stream: &[u8],
    cmd_count: u32,
) -> Result<u32, NvStatus> {
    let mut offset = 0usize;
    let mut executed = 0u32;
    while executed < cmd_count && offset < stream.len() {
        let (cmd, consumed) = Command::decode(&stream[offset..])?;
        offset += consumed;
        execute_command(host, cmd, executed, &mut |_, _| {})?;
        executed += 1;
    }
    Ok(executed)
}

/// Executes a full `rpc_run_cpu_sequencer_v17_00` (`GSP_RUN_CPU_SEQUENCER`, event `0x1002`)
/// payload matching `_nv041260rm` (`kgspRunCpuSequencer` `[A]`).
///
/// Layout:
/// - `+0x00`: `buffer_size_dword: u32` (must be `!= 0`, else `NV_ERR_INVALID_STATE = 0x40`)
/// - `+0x04`: `cmd_index: u32` (dword count to execute; must be `< buffer_size_dword`, else `0x25`)
/// - `+0x08..+0x28`: `reg_save_area: [u32; 8]`
/// - `+0x28..`: `command_buffer: [u32; cmd_index]`
pub fn execute_rpc_sequencer(
    host: &mut impl SequencerHost,
    payload: &[u8],
) -> Result<u32, NvStatus> {
    execute_rpc_sequencer_observed(host, payload, &mut |_, _| {})
}

/// [`execute_rpc_sequencer`], calling `on_reg_poll` after every REG_POLL (matched, timed out or
/// failed on a read) with what it did, before the next command runs.
pub fn execute_rpc_sequencer_observed<H: SequencerHost>(
    host: &mut H,
    payload: &[u8],
    on_reg_poll: &mut impl FnMut(&mut H, &RegPollReport),
) -> Result<u32, NvStatus> {
    if payload.len() < SEQUENCER_HEADER_BYTES {
        return Err(NvStatus(0x25)); // NV_ERR_INVALID_DATA
    }
    let rd =
        |o: usize| u32::from_le_bytes([payload[o], payload[o + 1], payload[o + 2], payload[o + 3]]);
    let buffer_size_dword = rd(0);
    if buffer_size_dword == 0 {
        return Err(NvStatus(0x40)); // NV_ERR_INVALID_STATE
    }
    let cmd_index = rd(4);
    if cmd_index >= buffer_size_dword {
        return Err(NvStatus(0x25)); // NV_ERR_INVALID_DATA
    }
    let stream_bytes = (cmd_index as usize).checked_mul(4).ok_or(NvStatus(0x25))?;
    let stream_end = SEQUENCER_HEADER_BYTES
        .checked_add(stream_bytes)
        .ok_or(NvStatus(0x25))?;
    if payload.len() < stream_end {
        return Err(NvStatus(0x25)); // NV_ERR_INVALID_DATA
    }
    let stream = &payload[SEQUENCER_HEADER_BYTES..stream_end];
    let mut offset = 0usize;
    let mut executed = 0u32;
    while offset < stream.len() {
        let (cmd, consumed) = Command::decode(&stream[offset..])?;
        offset += consumed;
        execute_command(host, cmd, executed, on_reg_poll)?;
        executed += 1;
    }
    Ok(executed)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::BTreeMap;
    use std::vec::Vec;

    struct FakeHost {
        regs: BTreeMap<u32, u32>,
        stored: BTreeMap<u32, u32>,
        core_ops: Vec<u32>,
        delays: u32,
        /// Delays asked for, by length in us.
        steps: BTreeMap<u32, u32>,
        /// Reads made per register.
        reads: BTreeMap<u32, u32>,
        /// Fake monotonic clock in ns; `None` is a host without a clock.
        now_ns: Option<u64>,
        /// The clock never moves (a stalled time source).
        frozen: bool,
        /// Clock time one register read takes, in ns.
        read_ns: u64,
        tick_ns: u64,
        /// `(addr, n, value)`: from its `n`-th read on, `addr` reads `value`.
        flip_after_reads: Option<(u32, u32, u32)>,
        /// `(addr, t_ns, value)`: once the clock has reached `t_ns`, `addr` reads `value`.
        flip_at_ns: Option<(u32, u64, u32)>,
        /// `(addr, n)`: the `n`-th read of `addr` fails.
        fail_read: Option<(u32, u32)>,
        /// `(addr, n, ns)`: the CPU stalls for `ns` right after the `n`-th read of `addr`.
        stall_after_read: Option<(u32, u32, u64)>,
    }

    impl FakeHost {
        fn new() -> Self {
            Self {
                regs: BTreeMap::new(),
                stored: BTreeMap::new(),
                core_ops: Vec::new(),
                delays: 0,
                steps: BTreeMap::new(),
                reads: BTreeMap::new(),
                now_ns: None,
                frozen: false,
                read_ns: 0,
                tick_ns: REG_POLL_FALLBACK_TICK_NS,
                flip_after_reads: None,
                flip_at_ns: None,
                fail_read: None,
                stall_after_read: None,
            }
        }

        /// A clock starting at 0 that advances by every delay and by `read_ns` per read.
        fn with_clock(read_ns: u64, tick_ns: u64) -> Self {
            Self {
                now_ns: Some(0),
                read_ns,
                tick_ns,
                ..Self::new()
            }
        }

        fn advance(&mut self, ns: u64) {
            if let (Some(now), false) = (self.now_ns.as_mut(), self.frozen) {
                *now += ns;
            }
        }
    }

    impl RegisterIo for FakeHost {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.advance(self.read_ns);
            let n = {
                let n = self.reads.entry(offset).or_insert(0);
                *n += 1;
                *n
            };
            // A 4 s poll reads about 21k times; far more means its wait never ends.
            assert!(n < 1_000_000, "runaway poll of {offset:#x}");
            if let Some((addr, at, ns)) = self.stall_after_read {
                if addr == offset && n == at {
                    self.advance(ns);
                }
            }
            if self.fail_read == Some((offset, n)) {
                return Err(NvStatus(0xffff));
            }
            if let Some((addr, after, value)) = self.flip_after_reads {
                if addr == offset && n >= after {
                    self.regs.insert(addr, value);
                }
            }
            if let (Some((addr, at, value)), Some(now)) = (self.flip_at_ns, self.now_ns) {
                if addr == offset && now >= at {
                    self.regs.insert(addr, value);
                }
            }
            Ok(self.regs.get(&offset).copied().unwrap_or(0))
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.regs.insert(offset, value);
            Ok(())
        }
    }

    impl SequencerHost for FakeHost {
        fn delay_us(&mut self, us: u32) {
            self.delays += us;
            *self.steps.entry(us).or_insert(0) += 1;
            self.advance(u64::from(us) * 1_000);
        }
        fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
            self.stored.insert(index, value);
            Ok(())
        }
        fn core_op(&mut self, op: u32) -> Result<(), NvStatus> {
            self.core_ops.push(op);
            Ok(())
        }
        fn poll_time_ns(&mut self) -> Option<u64> {
            self.now_ns
        }
        fn os_tick_ns(&mut self) -> u64 {
            self.tick_ns
        }
    }

    /// A host with only the required callbacks: no clock, the fallback tick.
    struct NoClock(FakeHost);

    impl RegisterIo for NoClock {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.0.read32(offset)
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.0.write32(offset, value)
        }
    }

    impl SequencerHost for NoClock {
        fn delay_us(&mut self, us: u32) {
            self.0.delay_us(us);
        }
        fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
            self.0.store_reg(index, value)
        }
        fn core_op(&mut self, op: u32) -> Result<(), NvStatus> {
            self.0.core_op(op)
        }
    }

    fn push_words(buf: &mut Vec<u8>, words: &[u32]) {
        for w in words {
            buf.extend_from_slice(&w.to_le_bytes());
        }
    }

    fn reg_poll_cmd(addr: u32, mask: u32, val: u32, timeout_us: u32, error: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        push_words(
            &mut buf,
            &[opcode::REG_POLL, addr, mask, val, timeout_us, error],
        );
        buf
    }

    /// Runs `cmds` as a `GSP_RUN_CPU_SEQUENCER` payload, collecting the REG_POLL reports.
    fn run_observed(
        host: &mut FakeHost,
        cmds: &[u8],
    ) -> (Result<u32, NvStatus>, Vec<RegPollReport>) {
        let dwords = (cmds.len() / 4) as u32;
        let mut payload = Vec::new();
        push_words(&mut payload, &[dwords + 1, dwords]);
        push_words(&mut payload, &[0; REG_SAVE_AREA_LEN]);
        payload.extend_from_slice(cmds);
        let mut seen = Vec::new();
        let res = execute_rpc_sequencer_observed(host, &payload, &mut |_, rep| seen.push(*rep));
        (res, seen)
    }

    #[test]
    fn executes_write_modify_poll_delay_store_and_core_ops() {
        let mut buf = Vec::new();
        let push = |v: &mut Vec<u8>, w: u32| v.extend_from_slice(&w.to_le_bytes());
        // 1. REG_WRITE 0x110040 = 0x1234_00ff
        push(&mut buf, opcode::REG_WRITE);
        push(&mut buf, 0x110040);
        push(&mut buf, 0x1234_00ff);
        // 2. REG_MODIFY 0x110040 mask=0xff val=0x5a -> 0x1234_005a
        push(&mut buf, opcode::REG_MODIFY);
        push(&mut buf, 0x110040);
        push(&mut buf, 0x0000_00ff);
        push(&mut buf, 0x0000_005a);
        // 3. REG_POLL 0x110040 mask=0xff val=0x5a timeout=10 err=0x65
        push(&mut buf, opcode::REG_POLL);
        push(&mut buf, 0x110040);
        push(&mut buf, 0x0000_00ff);
        push(&mut buf, 0x0000_005a);
        push(&mut buf, 10);
        push(&mut buf, 0x65);
        // 4. DELAY_US 25
        push(&mut buf, opcode::DELAY_US);
        push(&mut buf, 25);
        // 5. REG_STORE 0x110040 -> idx 2
        push(&mut buf, opcode::REG_STORE);
        push(&mut buf, 0x110040);
        push(&mut buf, 2);
        // 6. CORE_RESET + CORE_START
        push(&mut buf, opcode::CORE_RESET);
        push(&mut buf, opcode::CORE_START);

        let mut host = FakeHost::new();
        let n = execute_stream(&mut host, &buf, 7).unwrap();
        assert_eq!(n, 7);
        assert_eq!(host.regs[&0x110040], 0x1234_005a);
        assert_eq!(host.stored[&2], 0x1234_005a);
        assert_eq!(host.delays, 25);
        assert_eq!(host.core_ops, &[opcode::CORE_RESET, opcode::CORE_START]);
    }

    #[test]
    fn poll_timeout_always_returns_nv_err_timeout() {
        // Even with non-zero error=0x40 in the command, `_nv041260rm` returns 0x65 (NV_ERR_TIMEOUT).
        let buf = reg_poll_cmd(0x110040, 1, 1, 3, 0x40);
        let mut host = NoClock(FakeHost::new());
        assert_eq!(host.poll_time_ns(), None);
        assert_eq!(host.os_tick_ns(), REG_POLL_FALLBACK_TICK_NS);
        assert_eq!(execute_stream(&mut host, &buf, 1), Err(NvStatus(0x65)));
        // No host clock: the poll counts the delays it asks for. Its budget is 3 us plus one
        // 1 ms tick: 1000 steps of 1 us, then one 20 us step that crosses 1003 us, then the
        // last read after the deadline.
        assert_eq!(host.0.delays, 1_020);
        assert_eq!(host.0.reads[&0x110040], 1_003);
    }

    #[test]
    fn reg_poll_budget_is_nouveau_default_or_timeout_plus_tick() {
        // 0 waits 4 s flat, as nouveau r535 does (`timeout ?: 4000000`); stock would let the
        // thread-state deadline (60 s or more during device init) bound it instead.
        assert_eq!(reg_poll_budget_ns(0, 1_000_000), 4_000_000_000);
        assert_eq!(reg_poll_budget_ns(0, 4_000_000), 4_000_000_000);
        // Anything else: the timeout plus one OS tick, as stock's `timeoutSet` pads it.
        assert_eq!(reg_poll_budget_ns(1, 1_000_000), 1_001_000);
        assert_eq!(reg_poll_budget_ns(2, 4_000_000), 4_002_000);
        assert_eq!(reg_poll_budget_ns(4_000_000, 1_000_000), 4_001_000_000);
        // Longer timeouts are cut to 4 s before the padding.
        assert_eq!(reg_poll_budget_ns(u32::MAX, 1_000_000), 4_001_000_000);
    }

    #[test]
    fn poll_timeout_zero_waits_until_the_register_flips() {
        // GSP-RM sends timeout 0. The register only reads the wanted value on its 7th read:
        // a single-read poll fails here, stock and nouveau wait.
        let mut host = FakeHost::with_clock(1_000, 1_000_000);
        host.flip_after_reads = Some((0x110040, 7, 0x8000_0000));
        let mut cmds = Vec::new();
        push_words(&mut cmds, &[opcode::REG_WRITE, 0x110044, 5]);
        cmds.extend_from_slice(&reg_poll_cmd(0x110040, 0xffff_ffff, 0x8000_0000, 0, 0));
        push_words(&mut cmds, &[opcode::REG_WRITE, 0x110048, 6]);
        let (res, seen) = run_observed(&mut host, &cmds);
        assert_eq!(res, Ok(3));
        assert_eq!(host.regs[&0x110048], 6, "the commands after the poll ran");
        assert_eq!(
            seen,
            [RegPollReport {
                cmd_ordinal: 1,
                addr: 0x110040,
                mask: 0xffff_ffff,
                val: 0x8000_0000,
                timeout_us: 0,
                error: 0,
                first: 0,
                last: 0x8000_0000,
                reads: 7,
                // Six 1 us steps and six 1 us reads after the first read.
                waited_us: 12,
                status: NvStatus::OK,
            }]
        );
        assert_eq!(host.delays, 6);
    }

    #[test]
    fn poll_sees_a_flip_within_one_step() {
        // Up to 10 ms the poll spins in 20 us steps, after that it sleeps 200 us between reads:
        // a condition that turns true is seen within one step and one read.
        for (flip_us, step_us) in [
            (5_000u32, REG_POLL_COARSE_STEP_US),
            (50_000, REG_POLL_SLEEP_STEP_US),
        ] {
            let mut host = FakeHost::with_clock(1_000, 1_000_000);
            host.flip_at_ns = Some((0x110040, u64::from(flip_us) * 1_000, 0x13));
            let (res, seen) = run_observed(&mut host, &reg_poll_cmd(0x110040, 0xff, 0x13, 0, 0));
            assert_eq!(res, Ok(1));
            assert_eq!(seen[0].status, NvStatus::OK);
            assert_eq!(seen[0].last, 0x13);
            assert!(
                (flip_us - 1..=flip_us + step_us + 1).contains(&seen[0].waited_us),
                "{:?}",
                seen[0]
            );
        }
    }

    #[test]
    fn poll_small_timeout_gets_one_tick_of_padding() {
        // A 2 us poll whose condition holds 600 us in still passes: the tick covers it.
        let mut host = FakeHost::with_clock(1_000, 1_000_000);
        host.flip_at_ns = Some((0x110040, 600_000, 1));
        let (res, seen) = run_observed(&mut host, &reg_poll_cmd(0x110040, 1, 1, 2, 0));
        assert_eq!(res, Ok(1));
        assert!(seen[0].waited_us >= 599, "{:?}", seen[0]);

        // One that never matches fails once 2 us plus the host's tick have passed (at most one
        // 20 us step and the last read later).
        for tick_ns in [1_000_000u64, 4_000_000] {
            let mut host = FakeHost::with_clock(1_000, tick_ns);
            let (res, seen) = run_observed(&mut host, &reg_poll_cmd(0x110040, 1, 1, 2, 0x40));
            assert_eq!(res, Err(NvStatus(0x65)));
            let budget_us = (2_000 + tick_ns) / 1_000;
            let waited = u64::from(seen[0].waited_us);
            assert!(
                waited > budget_us && waited <= budget_us + 22,
                "{:?}",
                seen[0]
            );
            assert_eq!(seen[0].status, NvStatus(0x65));
        }
    }

    #[test]
    fn poll_reads_once_more_after_a_stall_past_the_deadline() {
        // The CPU stalls 1.5 ms right after the 3rd read of a 2 us poll (budget 1.002 ms): when
        // it checks again the deadline has passed, but the condition holds by then.
        let mut host = FakeHost::with_clock(1_000, 1_000_000);
        host.flip_after_reads = Some((0x110040, 4, 1));
        host.stall_after_read = Some((0x110040, 3, 1_500_000));
        let (res, seen) = run_observed(&mut host, &reg_poll_cmd(0x110040, 1, 1, 2, 0));
        assert_eq!(res, Ok(1));
        assert_eq!(
            (seen[0].status, seen[0].reads, seen[0].last),
            (NvStatus::OK, 4, 1)
        );
        // The last read came right after the stall, without another step.
        assert_eq!(host.delays, 2);
        assert_eq!(seen[0].waited_us, 1_505);
    }

    #[test]
    fn poll_never_matching_fails_after_the_default_timeout() {
        let mut host = FakeHost::with_clock(1_000, 1_000_000);
        let (res, seen) = run_observed(&mut host, &reg_poll_cmd(0x110040, 1, 1, 0, 0x40));
        // The error field does not change the status.
        assert_eq!(res, Err(NvStatus(0x65)));
        let rep = seen[0];
        assert_eq!(
            (rep.status, rep.error, rep.timeout_us),
            (NvStatus(0x65), 0x40, 0)
        );
        assert!(rep.waited_us > GPU_TIMEOUT_DEFAULT_US, "{rep:?}");
        assert!(rep.waited_us <= GPU_TIMEOUT_DEFAULT_US + 202, "{rep:?}");
        assert_eq!(rep.reads, host.reads[&0x110040]);
        assert!(host.now_ns.unwrap() >= u64::from(GPU_TIMEOUT_DEFAULT_US) * 1_000);
        // It spun 1 us, then 20 us steps, and slept 200 us steps from 10 ms on.
        assert_eq!(
            host.steps.keys().copied().collect::<Vec<_>>(),
            [
                REG_POLL_FINE_STEP_US,
                REG_POLL_COARSE_STEP_US,
                REG_POLL_SLEEP_STEP_US
            ]
        );
        assert!(
            host.steps[&REG_POLL_SLEEP_STEP_US] > 19_000,
            "{:?}",
            host.steps
        );
    }

    #[test]
    fn poll_ends_when_the_host_clock_stalls() {
        // A clock that never moves cannot keep the wait going: the poll counts the delays it
        // asked for, which are 4 s exactly: 1000 x 1 us, 450 x 20 us, then 19950 x 200 us.
        let mut host = FakeHost::with_clock(1_000, 1_000_000);
        host.frozen = true;
        let (res, seen) = run_observed(&mut host, &reg_poll_cmd(0x110040, 1, 1, 0, 0));
        assert_eq!(res, Err(NvStatus(0x65)));
        assert_eq!(host.delays, GPU_TIMEOUT_DEFAULT_US);
        assert_eq!(seen[0].waited_us, GPU_TIMEOUT_DEFAULT_US);
        let steps: Vec<(u32, u32)> = host.steps.iter().map(|(k, v)| (*k, *v)).collect();
        assert_eq!(steps, [(1, 1_000), (20, 450), (200, 19_950)]);
        // The first read, one per step, and the last one after the deadline.
        assert_eq!(seen[0].reads, 1 + 1_000 + 450 + 19_950 + 1);
    }

    #[test]
    fn poll_read_error_stops_the_buffer_and_is_reported() {
        let mut host = FakeHost::with_clock(1_000, 1_000_000);
        host.fail_read = Some((0x110040, 3));
        let mut cmds = reg_poll_cmd(0x110040, 1, 1, 0, 0);
        push_words(&mut cmds, &[opcode::REG_WRITE, 0x110048, 6]);
        let (res, seen) = run_observed(&mut host, &cmds);
        assert_eq!(res, Err(NvStatus(0xffff)));
        assert_eq!((seen[0].status, seen[0].reads), (NvStatus(0xffff), 2));
        // Two 1 us steps and the two reads after the first, the failed one included.
        assert_eq!(seen[0].waited_us, 4);
        assert!(!host.regs.contains_key(&0x110048));
    }

    #[test]
    fn execute_rpc_sequencer_matches_nv041260rm_header_and_semantics() {
        let mut payload = Vec::new();
        let push = |v: &mut Vec<u8>, w: u32| v.extend_from_slice(&w.to_le_bytes());
        // Build command stream (7 dwords): REG_WRITE (3) + REG_MODIFY (4)
        let mut cmds = Vec::new();
        push(&mut cmds, opcode::REG_WRITE);
        push(&mut cmds, 0x110040);
        push(&mut cmds, 0x1234_00ff);
        // REG_MODIFY with unmasked high bit in val: (~0xff & 0x1234_00ff) | 0x8000_005a
        push(&mut cmds, opcode::REG_MODIFY);
        push(&mut cmds, 0x110040);
        push(&mut cmds, 0x0000_00ff);
        push(&mut cmds, 0x8000_005a);

        let cmd_dwords = (cmds.len() / 4) as u32;
        push(&mut payload, cmd_dwords + 1); // bufferSizeDWord > cmdIndex
        push(&mut payload, cmd_dwords); // cmdIndex
        for _ in 0..REG_SAVE_AREA_LEN {
            push(&mut payload, 0); // regSaveArea[8]
        }
        payload.extend_from_slice(&cmds);

        let mut host = FakeHost::new();
        assert_eq!(execute_rpc_sequencer(&mut host, &payload), Ok(2));
        assert_eq!(host.regs[&0x110040], 0x9234_005a);

        // bufferSizeDWord == 0 -> NV_ERR_INVALID_STATE (0x40)
        let mut zero_hdr = [0u8; SEQUENCER_HEADER_BYTES];
        assert_eq!(
            execute_rpc_sequencer(&mut host, &zero_hdr),
            Err(NvStatus(0x40))
        );
        // cmdIndex >= bufferSizeDWord -> NV_ERR_INVALID_DATA (0x25)
        zero_hdr[0..4].copy_from_slice(&4u32.to_le_bytes());
        zero_hdr[4..8].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(
            execute_rpc_sequencer(&mut host, &zero_hdr),
            Err(NvStatus(0x25))
        );
        // REG_STORE with index == 8 -> NV_ERR_INVALID_ARGUMENT (0x1f)
        let mut bad_store = Vec::new();
        for w in [opcode::REG_STORE, 0x110040, 8] {
            push(&mut bad_store, w);
        }
        assert_eq!(
            execute_stream(&mut host, &bad_store, 1),
            Err(NvStatus::INVALID_ARGUMENT)
        );
    }
}
