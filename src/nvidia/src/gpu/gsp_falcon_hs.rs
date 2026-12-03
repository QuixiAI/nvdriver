//! Turing-class (TU10x / GA100) Falcon v4 primitives, HS Booter execution on SEC2, and the
//! GSP-RM boot / sequencer / teardown register sequences.
//!
//! Ported from the 580.178.04 open-gpu-kernel-modules sources (MIT):
//! - `kernel_falcon_tu102.c` / `kernel_falcon_ga100.c`: reset, start, halt wait, IMEM/DMEM masks
//! - `kernel_sec2_tu102.c` / `kernel_sec2_ga100.c`: SEC2 engine reset, ucode fuse version
//! - `kernel_gsp_falcon_tu102.c`: `kgspExecuteHsFalcon_TU102` (BOOT_DIRECT PIO load)
//! - `kernel_gsp_booter_tu102.c`: Booter Load / Booter Unload
//! - `kernel_gsp_tu102.c`: `kgspBootstrap_TU102`, `kgspTeardown_TU102`, sequencer `CORE_RESUME`
//! - `kernel_gsp.c`: `kgspExecuteSequencerBuffer` core opcodes, `_kgspBootGspRm` WPR2 check
//! - `kern_gpu_tu102.c`: `gpuWaitForGfwBootComplete_TU102`
//!
//! GA100 selects the `_TU102` HAL variants for everything here except the IMEM/DMEM address
//! masks, the SEC2 ucode fuse version, the debug-mode fuse and the FRTS size (0, so FWSEC-FRTS
//! is not part of its boot). FWSEC-SB on unload (`kgspPrepareForFwsecSb_TU102`) is not
//! implemented: it only puts the pre-OS PMU apps back for whoever owns the GPU next.
//!
//! Unlike stock, which only asserts on the GSP reset status during teardown, the teardown here
//! stops SEC2 as well when Booter Unload does not run, reads the GSP and SEC2 state back, and
//! reports them stopped only when that is verified: the caller frees the memory GSP-RM was
//! booted with on that verdict. Register values that the reset, the Booter runs or that verdict
//! depend on are never used, or written back, when they read back as a PRI error or as all ones.
use super::{
    gsp_booter_ga100::{BooterUcode, GenericBlUcode, FLCN_BLK_ALIGNMENT},
    gsp_sequencer::{opcode, SequencerHost},
};
use nv_rs_abi::NvStatus;

pub const NV_ERR_INVALID_STATE: NvStatus = NvStatus(0x40);
pub const NV_ERR_NOT_READY: NvStatus = NvStatus(0x55);
pub const NV_ERR_TIMEOUT: NvStatus = NvStatus(0x65);
pub const NV_ERR_PRIV_SEC_VIOLATION: NvStatus = NvStatus(0x6b);
pub const NV_ERR_GENERIC: NvStatus = NvStatus(0xffff);
/// `NV_ERR_INVALID_READ`: a register that a decision or a read-modify-write depends on read
/// back as a PRI error (`0xBADx_xxxx`) or as all ones.
pub const NV_ERR_INVALID_READ: NvStatus = NvStatus(0x42);
/// `NV_ERR_RESET_REQUIRED`: a core still reads back running after its engine reset (the GSP
/// RISC-V core active, or the GSP or SEC2 Falcon core not halted), so GSP-RM or a Booter ucode
/// may still be running; only a device reset (FLR) can stop it now.
pub const NV_ERR_RESET_REQUIRED: NvStatus = NvStatus(0x62);

/// Linux default RM timeout outside compute mode (`osGetTimeoutParams`, `GPU_TIMEOUT_DEFAULT`).
pub const GPU_TIMEOUT_DEFAULT_US: u32 = 4_000_000;
/// `GPU_GFW_BOOT_COMPLETION_TIMEOUT_US` (`FWSECLIC_PROG_START` 50 ms + `PROG_COMPLETE` 2 s).
pub const GFW_BOOT_COMPLETION_TIMEOUT_US: u32 = 2_050_000;
/// `FLCN_RESET_PROPAGATION_DELAY_COUNT`.
pub const RESET_PROPAGATION_READS: u32 = 10;
/// `LIBOS_INTERRUPT_PROCESSOR_SUSPENDED` as GSP-RM leaves it in `NV_PGSP_FALCON_MAILBOX0`.
pub const GSP_PROCESSOR_SUSPENDED: u32 = 0x8000_0000;

/// Falcon v4 registers, relative to the engine base (`dev_falcon_v4.h`).
pub mod flcn {
    pub const MAILBOX0: u32 = 0x040;
    pub const MAILBOX1: u32 = 0x044;
    pub const OS: u32 = 0x080;
    pub const RM: u32 = 0x084;
    pub const HWCFG2: u32 = 0x0f4;
    /// `NV_PFALCON_FALCON_HWCFG` (`dev_falcon_v4.h`): bits 8:0 = IMEM size in 256-byte blocks.
    pub const HWCFG: u32 = 0x108;
    pub const HWCFG_IMEM_SIZE_MASK: u32 = 0x1ff;
    /// `NV_PFALCON_FBIF_TRANSCFG(i)` (`dev_fbif_v4.h`): `fbifBase + i * 4`, `i < 8`.
    pub const FBIF_TRANSCFG_COUNT: u32 = 8;
    pub const FBIF_TRANSCFG_TARGET_MASK: u32 = 0x3;
    pub const FBIF_TRANSCFG_TARGET_LOCAL_FB: u32 = 0x0;
    pub const FBIF_TRANSCFG_TARGET_COHERENT_SYSMEM: u32 = 0x1;
    pub const FBIF_TRANSCFG_TARGET_NONCOHERENT_SYSMEM: u32 = 0x2;
    pub const FBIF_TRANSCFG_MEM_TYPE_PHYSICAL: u32 = 1 << 2;
    /// `FLCN_ERR_BINARY_NOT_STARTED` (`flcnretval.h`).
    pub const FLCN_ERR_BINARY_NOT_STARTED: u32 = 0xfe;
    /// `NV_ADDRESS_SPACE` (`g_mem_desc_nvoc.h`): `ADDR_SYSMEM = 1`, `ADDR_FBMEM = 2`.
    pub const ADDR_SYSMEM: u32 = 1;
    pub const ADDR_FBMEM: u32 = 2;
    /// `nv_memory_type.h`: `NV_MEMORY_CACHED = 0`, `NV_MEMORY_UNCACHED = 1`.
    pub const NV_MEMORY_CACHED: u32 = 0;
    pub const NV_MEMORY_UNCACHED: u32 = 1;
    pub const HWCFG2_RISCV: u32 = 1 << 10;
    pub const CPUCTL: u32 = 0x100;
    pub const CPUCTL_STARTCPU: u32 = 1 << 1;
    pub const CPUCTL_HALTED: u32 = 1 << 4;
    pub const CPUCTL_ALIAS_EN: u32 = 1 << 6;
    pub const BOOTVEC: u32 = 0x104;
    pub const DMACTL: u32 = 0x10c;
    pub const DMACTL_DMEM_SCRUBBING: u32 = 1 << 1;
    pub const DMACTL_IMEM_SCRUBBING: u32 = 1 << 2;
    pub const CPUCTL_ALIAS: u32 = 0x130;
    pub const IMEMC0: u32 = 0x180;
    pub const IMEMD0: u32 = 0x184;
    pub const IMEMT0: u32 = 0x188;
    pub const DMEMC0: u32 = 0x1c0;
    pub const DMEMD0: u32 = 0x1c4;
    pub const MEMC_AINCW: u32 = 1 << 24;
    pub const IMEMC_SECURE: u32 = 1 << 28;
    /// `NV_PFALCON_FALCON_IMEMC/DMEMC` `OFFS | BLK` on GA100 (`BLK` is 23:8).
    pub const MEM_ADDR_MASK_GA100: u32 = 0x00ff_fffc;
    /// Same on TU10x (`BLK` is 15:8).
    pub const MEM_ADDR_MASK_TU102: u32 = 0x0000_fffc;
    /// `NV_PFALCON_FBIF_CTL`, relative to the FBIF base (`dev_fbif_v4.h`).
    pub const FBIF_CTL: u32 = 0x24;
    pub const FBIF_CTL_ALLOW_PHYS_NO_CTX: u32 = 1 << 7;
    /// `NV_PRISCV_RISCV_CORE_SWITCH_RISCV_STATUS`, relative to the RISC-V base.
    pub const RISCV_CORE_SWITCH_RISCV_STATUS: u32 = 0x240;
    pub const RISCV_STATUS_ACTIVE: u32 = 1 << 0;
    pub const ENGINE_RESET: u32 = 1 << 0;
}

/// Absolute BAR0 registers used by the Turing-class GSP boot path.
pub mod reg {
    pub const NV_PMC_BOOT_0: u32 = 0x0000_0000;
    pub const NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE: u32 = 0x0010_0ce0;
    pub const NV_PFB_PRI_MMU_LOCK_CFG_PRIV_LEVEL_MASK: u32 = 0x001f_a7c8;
    pub const NV_PFB_PRI_MMU_WPR2_ADDR_LO: u32 = 0x001f_a824;
    pub const NV_PFB_PRI_MMU_WPR2_ADDR_HI: u32 = 0x001f_a828;
    pub const NV_PFB_PRI_MMU_LOCK_ADDR_LO: u32 = 0x001f_a82c;
    pub const NV_PFB_PRI_MMU_LOCK_ADDR_HI: u32 = 0x001f_a830;
    pub const NV_PGC6_BSI_SECURE_SCRATCH_14: u32 = 0x0011_80f8;
    pub const BOOT_STAGE_3_HANDOFF_DONE: u32 = 1 << 26;
    pub const NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_PRIV_LEVEL_MASK: u32 = 0x0011_8128;
    pub const NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_0_GFW_BOOT: u32 = 0x0011_8234;
    pub const GFW_BOOT_PROGRESS_COMPLETED: u32 = 0xff;
    /// GA100 `dev_fuse.h`.
    pub const NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS_GA100: u32 = 0x0082_074c;
    pub const NV_FUSE_OPT_FPF_SEC2_UCODE1_VERSION_GA100: u32 = 0x0082_4140;
    /// GA100 `dev_fb.h`: sysmem flush buffer address (`_ADR_39_08` 31:0, `_HI` `_ADR_63_40` 23:0).
    pub const NV_PFB_NISO_FLUSH_SYSMEM_ADDR: u32 = 0x0010_0c10;
    pub const NV_PFB_NISO_FLUSH_SYSMEM_ADDR_HI: u32 = 0x0010_0c40;
    pub const NV_PFB_NISO_FLUSH_SYSMEM_ADDR_HI_MASK: u32 = 0x7f;
    pub const NV_PFB_NISO_FLUSH_SYSMEM_ADDR_SHIFT: u32 = 8;
    /// GV100+ `dev_timer.h`.
    pub const NV_PTIMER_TIME_0: u32 = 0x0000_9400;
    pub const NV_PTIMER_TIME_1: u32 = 0x0000_9410;
    pub const NV_PTIMER_TIME_PRIV_LEVEL_MASK: u32 = 0x0000_9430;
    /// `NV_PTIMER_TIME_PRIV_LEVEL_MASK_WRITE_PROTECTION_LEVEL0` (4:4), `_ENABLE` = 1.
    pub const PTIMER_PLM_WRITE_LEVEL0: u32 = 1 << 4;
}

/// One Falcon engine as `kflcnConfigureEngine` describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FalconEngine {
    /// `registerBase`.
    pub base: u32,
    /// `fbifBase`.
    pub fbif_base: u32,
    /// `riscvRegisterBase` (0 when the engine has no RISC-V core).
    pub riscv_base: u32,
    /// Absolute `NV_P*_FALCON_ENGINE` reset register.
    pub engine_reset: u32,
    /// `kflcnMaskImemAddr` / `kflcnMaskDmemAddr` mask.
    pub mem_addr_mask: u32,
}

/// `kgspConfigureFalcon_TU102` with the GA100 memory masks.
pub const GSP_GA100: FalconEngine = FalconEngine {
    base: 0x0011_0000,
    fbif_base: 0x0011_0600,
    riscv_base: 0x0011_1000,
    engine_reset: 0x0011_03c0,
    mem_addr_mask: flcn::MEM_ADDR_MASK_GA100,
};

/// `ksec2ConfigureFalcon_GA100`.
pub const SEC2_GA100: FalconEngine = FalconEngine {
    base: 0x0084_0000,
    fbif_base: 0x0084_0600,
    riscv_base: 0,
    engine_reset: 0x0084_03c0,
    mem_addr_mask: flcn::MEM_ADDR_MASK_GA100,
};

/// Per-GPU state the boot, sequencer and teardown sequences need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tu102Context {
    pub gsp: FalconEngine,
    pub sec2: FalconEngine,
    /// `pGpu->chipId0` (`NV_PMC_BOOT_0`), written to `FALCON_RM` after every engine reset.
    pub chip_id0: u32,
    /// Physical address of the `LibosMemoryRegionInitArgument[]` page.
    pub libos_args_pa: u64,
    /// `GPU_TIMEOUT_DEFAULT`.
    pub timeout_us: u32,
}

impl Tu102Context {
    pub const fn ga100(chip_id0: u32, libos_args_pa: u64) -> Self {
        Self {
            gsp: GSP_GA100,
            sec2: SEC2_GA100,
            chip_id0,
            libos_args_pa,
            timeout_us: GPU_TIMEOUT_DEFAULT_US,
        }
    }
}

/// Polls `cond` until it holds. The condition is always evaluated once more after the
/// deadline, as `gpuCheckTimeout` loops do.
#[inline(never)]
fn poll<H: SequencerHost>(
    h: &mut H,
    timeout_us: u32,
    mut cond: impl FnMut(&mut H) -> Result<bool, NvStatus>,
) -> Result<(), NvStatus> {
    let mut waited = 0u32;
    loop {
        if cond(h)? {
            return Ok(());
        }
        if waited >= timeout_us {
            return Err(NV_ERR_TIMEOUT);
        }
        // Spin for the first 2 ms (most waits finish there), then back off.
        let step = if waited < 2_000 { 20 } else { 500 };
        h.delay_us(step);
        waited = waited.saturating_add(step);
    }
}

#[inline]
fn rd<H: SequencerHost>(h: &mut H, eng: &FalconEngine, off: u32) -> Result<u32, NvStatus> {
    h.read32(eng.base + off)
}

/// Reads a register whose value a decision or a read-modify-write depends on. A PRI error
/// (`GPU_READ_PRI_ERROR_CODE` `0xBAD0_0000` under `GPU_READ_PRI_ERROR_MASK` `0xFFF0_0000`) or an
/// all-ones read (`GPU_REG_VALUE_INVALID`) describes the bus, not the register: it is refused
/// with `NV_ERR_INVALID_READ` so it can never be decoded or written back.
#[inline]
fn rd_checked<H: SequencerHost>(h: &mut H, offset: u32) -> Result<u32, NvStatus> {
    let v = h.read32(offset)?;
    if crate::gpu::ga100_platform::is_bus_or_pri_error(v) {
        return Err(NV_ERR_INVALID_READ);
    }
    Ok(v)
}

#[inline]
fn wr<H: SequencerHost>(h: &mut H, eng: &FalconEngine, off: u32, v: u32) -> Result<(), NvStatus> {
    h.write32(eng.base + off, v)
}

/// `kgspResetHw_TU102` / `ksec2ResetHw_TU102`: pulse `FALCON_ENGINE_RESET` with the register
/// reads RM uses for signal propagation. Both edges are read-modify-writes: a PRI-error or
/// all-ones read of the reset register fails the reset instead of being written back (if that
/// happens on the falling edge, the engine is left held in reset).
#[inline(never)]
pub fn reset_hw<H: SequencerHost>(h: &mut H, eng: &FalconEngine) -> Result<(), NvStatus> {
    let v = rd_checked(h, eng.engine_reset)?;
    h.write32(eng.engine_reset, v | flcn::ENGINE_RESET)?;
    for _ in 0..RESET_PROPAGATION_READS {
        h.read32(eng.engine_reset)?;
    }
    let v = rd_checked(h, eng.engine_reset)?;
    h.write32(eng.engine_reset, v & !flcn::ENGINE_RESET)?;
    for _ in 0..RESET_PROPAGATION_READS {
        h.read32(eng.engine_reset)?;
    }
    Ok(())
}

/// `kflcnWaitForResetToFinish_TU102`: IMEM and DMEM scrubbing done. A PRI-error or all-ones
/// `DMACTL` read never counts as done (a PRI error code can have both scrubbing bits clear);
/// it is polled again, so an engine that never answers times out.
#[inline(never)]
pub fn wait_for_reset_to_finish<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    timeout_us: u32,
) -> Result<(), NvStatus> {
    let e = *eng;
    poll(h, timeout_us, move |h| {
        let dmactl = rd(h, &e, flcn::DMACTL)?;
        Ok(!crate::gpu::ga100_platform::is_bus_or_pri_error(dmactl)
            && dmactl & (flcn::DMACTL_DMEM_SCRUBBING | flcn::DMACTL_IMEM_SCRUBBING) == 0)
    })
}

/// `kflcnReset_TU102` (and `kflcnResetIntoRiscv_TU102`, which is the same hardware sequence:
/// TU10x/GA100 have no core switch). `kflcnPreResetWait` is a no-op on these chips.
#[inline(never)]
pub fn reset<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    chip_id0: u32,
    timeout_us: u32,
) -> Result<(), NvStatus> {
    reset_hw(h, eng)?;
    wait_for_reset_to_finish(h, eng, timeout_us)?;
    wr(h, eng, flcn::RM, chip_id0)
}

/// `kflcnDisableCtxReq_TU102`. `FBIF_CTL` is read-modify-written, so a PRI-error or all-ones
/// read fails instead of being written back.
#[inline(never)]
pub fn disable_ctx_req<H: SequencerHost>(h: &mut H, eng: &FalconEngine) -> Result<(), NvStatus> {
    let ctl = rd_checked(h, eng.fbif_base + flcn::FBIF_CTL)?;
    h.write32(eng.fbif_base + flcn::FBIF_CTL, ctl | flcn::FBIF_CTL_ALLOW_PHYS_NO_CTX)?;
    wr(h, eng, flcn::DMACTL, 0)
}

/// `kflcnStartCpu_TU102`. `CPUCTL` decides which register takes `STARTCPU`, so a PRI-error or
/// all-ones read fails instead of picking one (`0xBADF_5040` has the `ALIAS_EN` bit set).
#[inline(never)]
pub fn start_cpu<H: SequencerHost>(h: &mut H, eng: &FalconEngine) -> Result<(), NvStatus> {
    if rd_checked(h, eng.base + flcn::CPUCTL)? & flcn::CPUCTL_ALIAS_EN != 0 {
        wr(h, eng, flcn::CPUCTL_ALIAS, flcn::CPUCTL_STARTCPU)
    } else {
        wr(h, eng, flcn::CPUCTL, flcn::CPUCTL_STARTCPU)
    }
}

/// `kflcnWaitForHalt_TU102`. A PRI-error or all-ones `CPUCTL` read never counts as halted (all
/// ones has the `HALTED` bit set); it is polled again, so an engine that never answers times out.
#[inline(never)]
pub fn wait_for_halt<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    timeout_us: u32,
) -> Result<(), NvStatus> {
    let e = *eng;
    poll(h, timeout_us, move |h| {
        let cpuctl = rd(h, &e, flcn::CPUCTL)?;
        Ok(!crate::gpu::ga100_platform::is_bus_or_pri_error(cpuctl)
            && cpuctl & flcn::CPUCTL_HALTED != 0)
    })
}

/// `kflcnIsRiscvCpuEnabled_TU102`.
pub fn is_riscv_cpu_enabled<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
) -> Result<bool, NvStatus> {
    Ok(rd(h, eng, flcn::HWCFG2)? & flcn::HWCFG2_RISCV != 0)
}

/// `kflcnIsRiscvActive_TU102`.
pub fn is_riscv_active<H: SequencerHost>(h: &mut H, eng: &FalconEngine) -> Result<bool, NvStatus> {
    let v = rd_checked(h, eng.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS)?;
    Ok(v & flcn::RISCV_STATUS_ACTIVE != 0)
}

/// `_kgspIsProcessorSuspended`.
pub fn is_processor_suspended<H: SequencerHost>(
    h: &mut H,
    gsp: &FalconEngine,
) -> Result<bool, NvStatus> {
    Ok(rd(h, gsp, flcn::MAILBOX0)? == GSP_PROCESSOR_SUSPENDED)
}

/// `kgspWaitForProcessorSuspend_TU102`.
#[inline(never)]
pub fn wait_for_processor_suspend<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
) -> Result<(), NvStatus> {
    let gsp = ctx.gsp;
    poll(h, ctx.timeout_us, move |h| is_processor_suspended(h, &gsp))
}

/// `kgspIsWpr2Up_TU102`: `NV_PFB_PRI_MMU_WPR2_ADDR_HI_VAL != 0`.
pub fn is_wpr2_up<H: SequencerHost>(h: &mut H) -> Result<bool, NvStatus> {
    Ok(h.read32(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI)? >> 4 != 0)
}

/// WPR2 bounds as byte addresses `(lo, hi)`; `hi` is the base of the last 128 KiB block.
pub fn read_wpr2_bounds<H: SequencerHost>(h: &mut H) -> Result<(u64, u64), NvStatus> {
    let lo = h.read32(reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO)? >> 4;
    let hi = h.read32(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI)? >> 4;
    Ok((u64::from(lo) << 12, u64::from(hi) << 12))
}

/// `kgspIsDebugModeEnabled_GA100`: `NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS_DATA == NO`. A PRI-error or
/// all-ones read is refused with `NV_ERR_INVALID_READ` rather than decoded: `0xBADF_5040` has
/// bit 0 clear and would select the debug Booter images on a production board.
pub fn is_debug_mode_ga100<H: SequencerHost>(h: &mut H) -> Result<bool, NvStatus> {
    Ok(rd_checked(h, reg::NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS_GA100)? & 1 == 0)
}

/// `ksec2ReadUcodeFuseVersion_GA100` (`ucode_id` is 1-indexed).
pub fn sec2_ucode_fuse_version_ga100<H: SequencerHost>(
    h: &mut H,
    ucode_id: u32,
) -> Result<u32, NvStatus> {
    let index = ucode_id.wrapping_sub(1);
    if index >= 16 {
        return Ok(0);
    }
    let fuse = h.read32(reg::NV_FUSE_OPT_FPF_SEC2_UCODE1_VERSION_GA100 + 4 * index)?;
    // `HIGHESTBITIDX_32(fuseVal); fuseVal + 1`, or 0 when nothing is burned.
    Ok(if fuse == 0 { 0 } else { 32 - fuse.leading_zeros() })
}

/// `tmrSetCurrentTime_GV100` (the TU10x..AD10x HAL, GA100 included): load the GPU timer with
/// wall-clock nanoseconds since 1970. `kgspInitRm` does this right after the GFW boot wait and
/// before Booter Load, because GSP-RM consumes the timer during init; left at its post-reset
/// value, GSP-RM's init fails with `NV_ERR_INVALID_STATE`. Writing `TIME_0` latches the value.
#[inline(never)]
pub fn set_current_time_gv100<H: SequencerHost>(h: &mut H, wall_clock_ns: u64) -> Result<(), NvStatus> {
    if h.read32(reg::NV_PTIMER_TIME_PRIV_LEVEL_MASK)? & reg::PTIMER_PLM_WRITE_LEVEL0 == 0 {
        return Err(NV_ERR_PRIV_SEC_VIOLATION);
    }
    h.write32(reg::NV_PTIMER_TIME_1, (wall_clock_ns >> 32) as u32)?;
    h.write32(reg::NV_PTIMER_TIME_0, wall_clock_ns as u32)
}

/// `kmemsysProgramSysmemFlushBuffer_GA100`: point the FB hub's sysmem flush target at a
/// CPU-allocated page (uncached, 256-byte aligned, kept for as long as the GPU runs). GSP-RM
/// fails its memory-system init with `NV_ERR_INVALID_STATE` when this is still 0
/// (`kmemsysAssertSysmemFlushBufferValid`).
#[inline(never)]
pub fn program_sysmem_flush_buffer_ga100<H: SequencerHost>(h: &mut H, pa: u64) -> Result<(), NvStatus> {
    let aligned = pa >> reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR_SHIFT;
    if pa == 0 || pa & ((1 << reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR_SHIFT) - 1) != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let hi = ((aligned >> 32) as u32) & 0x00ff_ffff;
    if hi & !reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR_HI_MASK != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let cur = h.read32(reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR_HI)?;
    h.write32(reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR_HI, (cur & !0x00ff_ffff) | hi)?;
    h.write32(reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR, aligned as u32)
}

/// `kmemsysAssertSysmemFlushBufferValid_GM107`.
pub fn sysmem_flush_buffer_valid<H: SequencerHost>(h: &mut H) -> Result<(), NvStatus> {
    if h.read32(reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR)? == 0 {
        return Err(NV_ERR_INVALID_STATE);
    }
    Ok(())
}

/// `osGetSystemTime` seconds + microseconds as `tmrSetCurrentTime_GV100` converts them.
pub const fn wall_clock_ns(seconds: u32, microseconds: u32) -> u64 {
    (seconds as u64 * 1_000_000 + microseconds as u64) * 1000
}

/// `kmemsysReadUsableFbSize_GP102` (the TU10x/GA100 HAL): decode
/// `NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE` (`LOWER_SCALE` 3:0, `LOWER_MAG` 15:4, `ECC_MODE` 30)
/// via `Ga100MemoryGeometry` with zero, all-ones, PRI error, and shift-overflow guards.
pub const fn decode_usable_fb_size(lmr: u32) -> u64 {
    match crate::gpu::ga100_platform::Ga100MemoryGeometry::from_local_memory_range(lmr) {
        Ok(g) => g.usable_fb_bytes,
        Err(_) => 0,
    }
}

/// `memmgrReadMmuLock_GA100`: `Ok(Some((lo, hi)))` when the VBIOS-locked region is valid,
/// `Ok(None)` when it is not (including unprogrammed `(0, 0)`), `NV_ERR_INSUFFICIENT_RESOURCES`
/// when RM may not read it.
#[inline(never)]
pub fn read_mmu_lock_ga100<H: SequencerHost>(h: &mut H) -> Result<Option<(u64, u64)>, NvStatus> {
    use crate::gpu::ga100_platform::{is_bus_or_pri_error, is_pri_error};
    let plm = h.read32(reg::NV_PFB_PRI_MMU_LOCK_CFG_PRIV_LEVEL_MASK)?;
    if is_pri_error(plm) {
        return Err(NV_ERR_INVALID_STATE);
    }
    if plm & 1 == 0 {
        return Err(NvStatus::INSUFFICIENT_RESOURCES);
    }
    let raw_lo = h.read32(reg::NV_PFB_PRI_MMU_LOCK_ADDR_LO)?;
    let raw_hi = h.read32(reg::NV_PFB_PRI_MMU_LOCK_ADDR_HI)?;
    if is_bus_or_pri_error(raw_lo) || is_bus_or_pri_error(raw_hi) {
        return Err(NV_ERR_INVALID_STATE);
    }
    let lo = u64::from(raw_lo >> 4) << 12;
    let hi = u64::from(raw_hi >> 4) << 12;
    Ok(if hi >= lo && (lo != 0 || hi != 0) { Some((lo, hi)) } else { None })
}

/// Range-checked `memmgrReadMmuLock_GA100` delegating to `Ga100MmuLock::from_raw_regs`,
/// verifying `(lo, hi)` against `usable_fb_bytes` and guarding `(0, 0)` / PRI errors.
#[inline(never)]
pub fn read_mmu_lock_ga100_checked<H: SequencerHost>(
    h: &mut H,
    usable_fb_bytes: u64,
) -> Result<Option<crate::gpu::ga100_platform::Ga100MmuLock>, NvStatus> {
    use crate::gpu::ga100_platform::{Ga100MmuLock, MemoryGeometryError};
    let plm = h.read32(reg::NV_PFB_PRI_MMU_LOCK_CFG_PRIV_LEVEL_MASK)?;
    let raw_lo = h.read32(reg::NV_PFB_PRI_MMU_LOCK_ADDR_LO)?;
    let raw_hi = h.read32(reg::NV_PFB_PRI_MMU_LOCK_ADDR_HI)?;
    Ga100MmuLock::from_raw_regs(plm, raw_lo, raw_hi, usable_fb_bytes).map_err(|e| match e {
        MemoryGeometryError::MmuLockReadDenied => NvStatus::INSUFFICIENT_RESOURCES,
        MemoryGeometryError::InvalidRegisterValue => NV_ERR_INVALID_STATE,
        _ => NvStatus::INVALID_ARGUMENT,
    })
}

/// `gpuWaitForGfwBootComplete_TU102`: the GSP Falcon has halted and FWSEC reports
/// `GFW_BOOT_PROGRESS_COMPLETED` behind a level-0-readable PLM. Returns the progress byte.
#[inline(never)]
pub fn wait_for_gfw_boot_ok<H: SequencerHost>(
    h: &mut H,
    gsp: &FalconEngine,
) -> Result<u32, NvStatus> {
    let halted = wait_for_halt(h, gsp, GFW_BOOT_COMPLETION_TIMEOUT_US);
    let plm = h.read32(reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_PRIV_LEVEL_MASK)?;
    let progress = if plm & 1 == 0 {
        0
    } else {
        rd_checked(h, reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_0_GFW_BOOT)? & 0xff
    };
    halted?;
    if progress != reg::GFW_BOOT_PROGRESS_COMPLETED {
        return Err(NV_ERR_NOT_READY);
    }
    Ok(progress)
}

/// `s_imemCopyTo_TU102`, sourcing words from the signature-patched ucode image.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn imem_copy_to<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    imem_dest: u32,
    ucode: &BooterUcode,
    sig_index: u32,
    src_off: u32,
    size: u32,
    secure: bool,
    tag: u32,
) -> Result<(), NvStatus> {
    if size == 0 {
        return Ok(());
    }
    if imem_dest % FLCN_BLK_ALIGNMENT != 0 || size & 3 != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let mut imemc = (imem_dest & eng.mem_addr_mask) | flcn::MEMC_AINCW;
    if secure {
        imemc |= flcn::IMEMC_SECURE;
    }
    wr(h, eng, flcn::IMEMC0, imemc)?;
    let mut tag = tag >> 8;
    let words = size >> 2;
    let mut word_idx = 0u32;
    while word_idx < words {
        // Tag at block granularity: every 64 words.
        if word_idx & ((FLCN_BLK_ALIGNMENT >> 2) - 1) == 0 {
            wr(h, eng, flcn::IMEMT0, tag & 0xffff)?;
            tag = tag.wrapping_add(1);
        }
        let word = ucode
            .patched_word(sig_index, src_off + (word_idx << 2))
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        wr(h, eng, flcn::IMEMD0, word)?;
        word_idx += 1;
    }
    Ok(())
}

/// `s_dmemCopyTo_TU102`, sourcing words from the signature-patched ucode image.
#[inline(never)]
fn dmem_copy_to<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    dmem_dest: u32,
    ucode: &BooterUcode,
    sig_index: u32,
    src_off: u32,
    size: u32,
) -> Result<(), NvStatus> {
    if size == 0 {
        return Ok(());
    }
    if dmem_dest & 3 != 0 || size & 3 != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    wr(h, eng, flcn::DMEMC0, (dmem_dest & eng.mem_addr_mask) | flcn::MEMC_AINCW)?;
    let words = size >> 2;
    let mut word_idx = 0u32;
    while word_idx < words {
        let word = ucode
            .patched_word(sig_index, src_off + (word_idx << 2))
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        wr(h, eng, flcn::DMEMD0, word)?;
        word_idx += 1;
    }
    Ok(())
}

/// `s_prepareHsFalconDirect`.
#[inline(never)]
fn prepare_hs_falcon_direct<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    ucode: &BooterUcode,
    sig_index: u32,
) -> Result<(), NvStatus> {
    let d = ucode.boot_direct();
    disable_ctx_req(h, eng)?;
    // Non-secure code at IMEM 0, tagged with its own offset.
    imem_copy_to(h, eng, 0, ucode, sig_index, d.imem_ns_pa, d.imem_ns_size, false, d.imem_ns_pa)?;
    // Secure code right after the non-secure block.
    let sec_dest = d.imem_ns_size.next_multiple_of(FLCN_BLK_ALIGNMENT);
    imem_copy_to(
        h,
        eng,
        sec_dest,
        ucode,
        sig_index,
        d.imem_sec_pa,
        d.imem_sec_size,
        true,
        d.imem_sec_pa,
    )?;
    dmem_copy_to(h, eng, d.dmem_pa, ucode, sig_index, d.data_offset, d.dmem_size)?;
    wr(h, eng, flcn::BOOTVEC, 0)
}

/// What an HS ucode run left behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HsOutcome {
    /// `false` when the Falcon did not halt within the timeout.
    pub halted: bool,
    pub mailbox0: u32,
    pub mailbox1: u32,
}

/// `kgspExecuteHsFalcon_TU102` for a BOOT_DIRECT ucode. The caller resets the engine first.
/// Register failures are `Err`; a missing halt is reported in the outcome so the mailboxes
/// (read either way, as stock does) reach the caller.
#[inline(never)]
pub fn execute_hs_falcon<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    ucode: &BooterUcode,
    sig_index: u32,
    mailbox0: u32,
    mailbox1: u32,
    timeout_us: u32,
) -> Result<HsOutcome, NvStatus> {
    ucode.validate()?;
    prepare_hs_falcon_direct(h, eng, ucode, sig_index)?;
    wr(h, eng, flcn::MAILBOX0, mailbox0)?;
    wr(h, eng, flcn::MAILBOX1, mailbox1)?;
    start_cpu(h, eng)?;
    let halted = match wait_for_halt(h, eng, timeout_us) {
        Ok(()) => true,
        Err(NV_ERR_TIMEOUT) => false,
        Err(e) => return Err(e),
    };
    Ok(HsOutcome {
        halted,
        mailbox0: rd(h, eng, flcn::MAILBOX0)?,
        mailbox1: rd(h, eng, flcn::MAILBOX1)?,
    })
}

/// Why a Booter run failed, with what the hardware reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BooterError {
    /// A register access or an argument check failed before the ucode ran.
    Setup(NvStatus),
    /// SEC2 did not halt.
    Timeout(HsOutcome),
    /// Booter halted with a non-zero error code in MAILBOX0.
    Failed(HsOutcome),
    /// Booter reported success but WPR2 is not in the expected state afterwards.
    Wpr2(HsOutcome),
}

impl BooterError {
    /// The `NV_STATUS` stock returns for this failure.
    pub const fn status(&self) -> NvStatus {
        match self {
            Self::Setup(s) => *s,
            Self::Timeout(_) => NV_ERR_TIMEOUT,
            Self::Failed(_) | Self::Wpr2(_) => NV_ERR_GENERIC,
        }
    }

    /// MAILBOX0 after the run (0 when the ucode never ran).
    pub const fn mailbox0(&self) -> u32 {
        match self {
            Self::Setup(_) => 0,
            Self::Timeout(o) | Self::Failed(o) | Self::Wpr2(o) => o.mailbox0,
        }
    }
}

impl From<NvStatus> for BooterError {
    fn from(s: NvStatus) -> Self {
        Self::Setup(s)
    }
}

/// `s_executeBooterUcode_TU102` on SEC2: select the signature for this chip's ucode fuse
/// version, run the ucode, and require MAILBOX0 == 0.
#[inline(never)]
fn execute_booter<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
    ucode: &BooterUcode,
    mailbox0: u32,
    mailbox1: u32,
) -> Result<HsOutcome, BooterError> {
    let fuse_ver = sec2_ucode_fuse_version_ga100(h, ucode.patch_ucode_id)?;
    let sig_index = ucode.signature_index(fuse_ver)?;
    let out = execute_hs_falcon(h, &ctx.sec2, ucode, sig_index, mailbox0, mailbox1, ctx.timeout_us)?;
    if !out.halted {
        return Err(BooterError::Timeout(out));
    }
    if out.mailbox0 != 0 {
        return Err(BooterError::Failed(out));
    }
    Ok(out)
}

/// `kgspExecuteBooterLoad_TU102`: reset SEC2 and run Booter Load with the physical address
/// of `GspFwWprMeta` in the mailboxes. Booter authenticates GSP-RM, builds WPR2 and starts
/// the GSP RISC-V core.
#[inline(never)]
pub fn execute_booter_load<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
    ucode: &BooterUcode,
    wpr_meta_pa: u64,
) -> Result<HsOutcome, BooterError> {
    reset(h, &ctx.sec2, ctx.chip_id0, ctx.timeout_us)?;
    execute_booter(h, ctx, ucode, wpr_meta_pa as u32, (wpr_meta_pa >> 32) as u32)
}

/// `kgspExecuteBooterUnloadIfNeeded_TU102` for a normal unload: `Ok(None)` when WPR2 is not
/// up, otherwise run Booter Unload (mailboxes 0xFF) and require WPR2 to be gone.
#[inline(never)]
pub fn execute_booter_unload_if_needed<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
    ucode: &BooterUcode,
) -> Result<Option<HsOutcome>, BooterError> {
    if !is_wpr2_up(h)? {
        return Ok(None);
    }
    // Stock only asserts on this reset and carries on.
    let _ = reset(h, &ctx.sec2, ctx.chip_id0, ctx.timeout_us);
    let out = execute_booter(h, ctx, ucode, 0xff, 0xff)?;
    if is_wpr2_up(h)? {
        return Err(BooterError::Wpr2(out));
    }
    Ok(Some(out))
}

/// `kgspProgramLibosBootArgsAddr_TU102`.
pub fn program_libos_boot_args_addr<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
) -> Result<(), NvStatus> {
    wr(h, &ctx.gsp, flcn::MAILBOX0, ctx.libos_args_pa as u32)?;
    wr(h, &ctx.gsp, flcn::MAILBOX1, (ctx.libos_args_pa >> 32) as u32)
}

/// The checks RM makes before it commits to a boot: `kgspWaitForGfwBootOk_TU102`, the
/// "unexpected WPR2 already up" check of `_kgspBootGspRm`, and the RISC-V presence check of
/// `kgspPrepareForBootstrap_TU102`. Run this before reading the FB size for the WPR layout,
/// which is only valid once GFW boot has completed.
#[inline(never)]
pub fn check_ready_to_boot<H: SequencerHost>(h: &mut H, ctx: &Tu102Context) -> Result<(), NvStatus> {
    wait_for_gfw_boot_ok(h, &ctx.gsp)?;
    if is_wpr2_up(h)? {
        return Err(NV_ERR_INVALID_STATE);
    }
    if !is_riscv_cpu_enabled(h, &ctx.gsp)? {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    Ok(())
}

/// `kgspBootstrap_TU102` for a normal boot on a chip without FRTS (GA100), up to the point
/// where RM links the status queue and waits for `GSP_INIT_DONE`:
/// reset GSP ready for RISC-V, hand it the libos init arguments, run Booter Load on SEC2,
/// program `FALCON_OS`, and confirm the RISC-V core is running.
#[inline(never)]
pub fn bootstrap_gsp_rm<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
    booter_load: &BooterUcode,
    wpr_meta_pa: u64,
    riscv_app_version: u32,
) -> Result<HsOutcome, BooterError> {
    reset(h, &ctx.gsp, ctx.chip_id0, ctx.timeout_us)?;
    program_libos_boot_args_addr(h, ctx)?;
    let out = execute_booter_load(h, ctx, booter_load, wpr_meta_pa)?;
    wr(h, &ctx.gsp, flcn::OS, riscv_app_version)?;
    // GSP-RM may already have suspended waiting for Kernel RM.
    if is_riscv_active(h, &ctx.gsp)? || is_processor_suspended(h, &ctx.gsp)? {
        Ok(out)
    } else {
        Err(BooterError::Setup(NV_ERR_NOT_READY))
    }
}

/// A Falcon core is halted: `CPUCTL` reads back a real value (not a PRI error or all ones)
/// with `HALTED` set, as it does after an engine reset and once an HS ucode such as Booter has
/// halted (`CPUCTL` 0x10 for GSP and for SEC2 on GA100). Otherwise `NV_ERR_INVALID_READ` or
/// `NV_ERR_RESET_REQUIRED`.
#[inline(never)]
pub fn verify_falcon_halted<H: SequencerHost>(h: &mut H, eng: &FalconEngine) -> Result<(), NvStatus> {
    if rd_checked(h, eng.base + flcn::CPUCTL)? & flcn::CPUCTL_HALTED == 0 {
        return Err(NV_ERR_RESET_REQUIRED);
    }
    Ok(())
}

/// The GSP engine after a teardown reset: `Ok(())` only when
/// `NV_PRISCV_RISCV_CORE_SWITCH_RISCV_STATUS` reads back a real value (not a PRI error or all
/// ones) with `ACTIVE_STAT` clear, i.e. `kflcnIsRiscvActive_TU102` is false, and the Falcon core
/// of the same engine reads back halted ([`verify_falcon_halted`]). GSP-RM runs on the RISC-V
/// core (TU10x/GA100 have no core switch), so the first check is what says it can no longer
/// issue DMA; `CPUCTL_HALTED` is no evidence for that core: on GA100 `CPUCTL` reads 0x10
/// both while GSP-RM runs (`RISCV_STATUS` 0x33/0x35) and after the reset (`RISCV_STATUS` 0). The
/// second check covers the Falcon core, which can also issue DMA through FBIF: a reset that did
/// not take while code runs there leaves `RISCV_STATUS` 0 and only shows in `CPUCTL`.
#[inline(never)]
pub fn verify_gsp_stopped<H: SequencerHost>(h: &mut H, gsp: &FalconEngine) -> Result<(), NvStatus> {
    let status = rd_checked(h, gsp.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS)?;
    if status & flcn::RISCV_STATUS_ACTIVE != 0 {
        return Err(NV_ERR_RESET_REQUIRED);
    }
    verify_falcon_halted(h, gsp)
}

/// What [`teardown_gsp_rm`] did, and whether GSP-RM and SEC2 are verifiably stopped afterwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tu102Teardown {
    /// `kflcnReset_TU102` on the GSP engine.
    pub gsp_reset: Result<(), NvStatus>,
    /// Booter Unload; `Ok(None)` when WPR2 was not up.
    pub unload: Result<Option<HsOutcome>, BooterError>,
    /// `Ok(())` only when the GSP reset completed and, read back once Booter Unload has run (or
    /// SEC2 has been reset in its place), the GSP is stopped ([`verify_gsp_stopped`]). Otherwise
    /// the first failure: the reset's own error, `NV_ERR_INVALID_READ` for a PRI-error or
    /// all-ones readback, or `NV_ERR_RESET_REQUIRED` for a core that is still running.
    pub gsp_stopped: Result<(), NvStatus>,
    /// `Ok(())` only when SEC2 reads back halted at the end ([`verify_falcon_halted`]): after
    /// Booter Unload, or, when WPR2 was not up so that Booter Unload did not run, after a SEC2
    /// engine reset of its own. Otherwise that reset's error, `NV_ERR_INVALID_READ` or
    /// `NV_ERR_RESET_REQUIRED`.
    pub sec2_stopped: Result<(), NvStatus>,
}

impl Tu102Teardown {
    /// `Ok(())` when GSP and SEC2 are both verifiably stopped, otherwise the first failure (the
    /// GSP's, then SEC2's).
    pub fn verdict(&self) -> Result<(), NvStatus> {
        self.gsp_stopped.and(self.sec2_stopped)
    }

    /// Whether the buffers GSP-RM was booted with (WPR metadata and the GSP-RM image Booter
    /// Load reads, queues, log and libos buffers) may be handed back to the kernel. Only a
    /// verified stop of both engines counts; clearing bus mastering does not, because an engine
    /// that is still running resumes DMA as soon as mastering is enabled again. When this is
    /// false the caller keeps the whole DMA set allocated and must not boot GSP-RM on the device
    /// again until it has been reset or removed.
    pub fn dma_safe(&self) -> bool {
        self.verdict().is_ok()
    }
}

/// `kgspTeardown_TU102` for a normal unload, without FWSEC-SB: reset the GSP engine (which
/// stops the RISC-V core, so GSP-RM can no longer touch system memory), then tear WPR2 down
/// with Booter Unload if it is up (attempted even when the GSP reset failed, as stock does).
/// Stock only asserts on the reset status; here the caller frees GSP-visible memory on the
/// result, so two steps are added. Booter Unload begins by resetting SEC2, but it is skipped
/// when WPR2 is not up, and then a Booter Load that never halted may still be running there:
/// it reads the WPR metadata and the GSP-RM image from system memory and ends by starting the
/// GSP RISC-V core. SEC2 is reset in that case too (`kflcnReset_TU102`, as Booter Load and
/// Booter Unload do before they run). Then the state of both engines is read back
/// ([`verify_gsp_stopped`], [`verify_falcon_halted`] on SEC2), the GSP last, so that a core
/// started by a late Booter Load is seen; they are reported stopped only when that is verified.
#[inline(never)]
pub fn teardown_gsp_rm<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
    booter_unload: &BooterUcode,
) -> Tu102Teardown {
    let gsp_reset = reset(h, &ctx.gsp, ctx.chip_id0, ctx.timeout_us);
    let unload = execute_booter_unload_if_needed(h, ctx, booter_unload);
    let sec2_reset = match unload {
        Ok(None) => reset(h, &ctx.sec2, ctx.chip_id0, ctx.timeout_us),
        _ => Ok(()),
    };
    let sec2_stopped = match sec2_reset {
        Ok(()) => verify_falcon_halted(h, &ctx.sec2),
        Err(e) => Err(e),
    };
    let gsp_stopped = match gsp_reset {
        Ok(()) => verify_gsp_stopped(h, &ctx.gsp),
        Err(e) => Err(e),
    };
    Tu102Teardown { gsp_reset, unload, gsp_stopped, sec2_stopped }
}

/// The architecture-specific sequencer opcodes: `CORE_RESET`, `CORE_START` and
/// `CORE_WAIT_FOR_HALT` from `kgspExecuteSequencerBuffer_IMPL`, `CORE_RESUME` from
/// `kgspExecuteSequencerCommand_TU102`.
#[inline(never)]
pub fn sequencer_core_op<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
    op: u32,
) -> Result<(), NvStatus> {
    match op {
        opcode::CORE_RESET => {
            reset(h, &ctx.gsp, ctx.chip_id0, ctx.timeout_us)?;
            disable_ctx_req(h, &ctx.gsp)
        }
        opcode::CORE_START => start_cpu(h, &ctx.gsp),
        opcode::CORE_WAIT_FOR_HALT => wait_for_halt(h, &ctx.gsp, ctx.timeout_us),
        opcode::CORE_RESUME => {
            reset(h, &ctx.gsp, ctx.chip_id0, ctx.timeout_us)?;
            program_libos_boot_args_addr(h, ctx)?;
            // Start SEC2 (left loaded by Booter) to resume GSP-RM, then wait for the handoff.
            start_cpu(h, &ctx.sec2)?;
            let reloaded = poll(h, ctx.timeout_us, |h| {
                Ok(h.read32(reg::NV_PGC6_BSI_SECURE_SCRATCH_14)? & reg::BOOT_STAGE_3_HANDOFF_DONE
                    != 0)
            });
            let sec_mailbox0 = rd(h, &ctx.sec2, flcn::MAILBOX0)?;
            match reloaded {
                Ok(()) if sec_mailbox0 == 0 => {}
                Ok(()) | Err(NV_ERR_TIMEOUT) => return Err(NV_ERR_TIMEOUT),
                Err(e) => return Err(e),
            }
            if is_riscv_active(h, &ctx.gsp)? {
                Ok(())
            } else {
                Err(NV_ERR_NOT_READY)
            }
        }
        _ => Err(NvStatus::INVALID_ARGUMENT),
    }
}

/// `RM_FLCN_BL_DMEM_DESC` byte size (`rmflcnbl.h`, 21 x u32).
pub const RM_FLCN_BL_DMEM_DESC_BYTES: usize = 84;
/// Byte offset of `ctxDma` in `RM_FLCN_BL_DMEM_DESC` (after `reserved[4]` and `signature[4]`).
pub const RM_FLCN_BL_DMEM_DESC_CTX_DMA_OFF: usize = 0x20;

/// Copies a raw little-endian byte slice into Falcon IMEM (`s_imemCopyTo_TU102`).
#[inline(never)]
pub fn imem_copy_slice<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    imem_dest: u32,
    src: &[u8],
    secure: bool,
    tag: u32,
) -> Result<(), NvStatus> {
    let size = u32::try_from(src.len()).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    if size == 0 {
        return Ok(());
    }
    if imem_dest % FLCN_BLK_ALIGNMENT != 0 || size & 3 != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let mut imemc = (imem_dest & eng.mem_addr_mask) | flcn::MEMC_AINCW;
    if secure {
        imemc |= flcn::IMEMC_SECURE;
    }
    wr(h, eng, flcn::IMEMC0, imemc)?;
    let mut cur_tag = tag >> 8;
    let words = (size >> 2) as usize;
    let mut i = 0usize;
    while i < words {
        if (i as u32) & ((FLCN_BLK_ALIGNMENT >> 2) - 1) == 0 {
            wr(h, eng, flcn::IMEMT0, cur_tag & 0xffff)?;
            cur_tag = cur_tag.wrapping_add(1);
        }
        let o = i * 4;
        let word = u32::from_le_bytes([src[o], src[o + 1], src[o + 2], src[o + 3]]);
        wr(h, eng, flcn::IMEMD0, word)?;
        i += 1;
    }
    Ok(())
}

/// Copies a raw little-endian byte slice into Falcon DMEM (`s_dmemCopyTo_TU102`).
#[inline(never)]
pub fn dmem_copy_slice<H: SequencerHost>(
    h: &mut H,
    eng: &FalconEngine,
    dmem_dest: u32,
    src: &[u8],
) -> Result<(), NvStatus> {
    let size = u32::try_from(src.len()).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    if size == 0 {
        return Ok(());
    }
    if dmem_dest & 3 != 0 || size & 3 != 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    wr(h, eng, flcn::DMEMC0, (dmem_dest & eng.mem_addr_mask) | flcn::MEMC_AINCW)?;
    let words = (size >> 2) as usize;
    let mut i = 0usize;
    while i < words {
        let o = i * 4;
        let word = u32::from_le_bytes([src[o], src[o + 1], src[o + 2], src[o + 3]]);
        wr(h, eng, flcn::DMEMD0, word)?;
        i += 1;
    }
    Ok(())
}

/// `kgspExecuteCoreResume_TU102` (615.71.09 `kernel_gsp_falcon_tu102.c`): resets GSP into RISC-V,
/// programs `LIBOS_BOOT_ARGS`, starts SEC2 to resume GSP-RM, waits for `BOOT_STAGE_3_HANDOFF_DONE`,
/// writes `FALCON_OS = riscv_app_version`, and confirms the RISC-V core is active.
#[inline(never)]
pub fn execute_core_resume<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
    riscv_app_version: u32,
) -> Result<(), NvStatus> {
    reset(h, &ctx.gsp, ctx.chip_id0, ctx.timeout_us)?;
    program_libos_boot_args_addr(h, ctx)?;
    start_cpu(h, &ctx.sec2)?;
    let reloaded = poll(h, ctx.timeout_us, |h| {
        Ok(h.read32(reg::NV_PGC6_BSI_SECURE_SCRATCH_14)? & reg::BOOT_STAGE_3_HANDOFF_DONE != 0)
    });
    let sec_mailbox0 = rd(h, &ctx.sec2, flcn::MAILBOX0)?;
    match reloaded {
        Ok(()) if sec_mailbox0 == 0 => {}
        Ok(()) | Err(NV_ERR_TIMEOUT) => return Err(NV_ERR_TIMEOUT),
        Err(e) => return Err(e),
    }
    wr(h, &ctx.gsp, flcn::OS, riscv_app_version)?;
    if is_riscv_active(h, &ctx.gsp)? || is_processor_suspended(h, &ctx.gsp)? {
        Ok(())
    } else {
        Err(NV_ERR_NOT_READY)
    }
}

/// `kgspLoadAndExecuteGenericBootloader_TU102` (615.71.09 `kernel_gsp_falcon_tu102.c`):
/// services `GMCAPI_CMD_EXEC_GENERIC_BOOTLOADER` (`0x0001_0002`) during GSP-RM boot or runtime.
#[inline(never)]
pub fn load_and_execute_generic_bootloader<H: SequencerHost>(
    h: &mut H,
    ctx: &Tu102Context,
    bl: &GenericBlUcode,
    dmem_desc: &[u8],
    addr_space: u32,
    cpu_cache_attrib: u32,
    riscv_app_version: u32,
) -> Result<(), NvStatus> {
    if dmem_desc.len() != RM_FLCN_BL_DMEM_DESC_BYTES {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let ctx_dma = u32::from_le_bytes([
        dmem_desc[RM_FLCN_BL_DMEM_DESC_CTX_DMA_OFF],
        dmem_desc[RM_FLCN_BL_DMEM_DESC_CTX_DMA_OFF + 1],
        dmem_desc[RM_FLCN_BL_DMEM_DESC_CTX_DMA_OFF + 2],
        dmem_desc[RM_FLCN_BL_DMEM_DESC_CTX_DMA_OFF + 3],
    ]);
    if ctx_dma >= flcn::FBIF_TRANSCFG_COUNT {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let target = match (addr_space, cpu_cache_attrib) {
        (flcn::ADDR_FBMEM, _) => flcn::FBIF_TRANSCFG_TARGET_LOCAL_FB,
        (flcn::ADDR_SYSMEM, flcn::NV_MEMORY_CACHED) => flcn::FBIF_TRANSCFG_TARGET_COHERENT_SYSMEM,
        (flcn::ADDR_SYSMEM, flcn::NV_MEMORY_UNCACHED) => {
            flcn::FBIF_TRANSCFG_TARGET_NONCOHERENT_SYSMEM
        }
        _ => return Err(NvStatus::INVALID_ARGUMENT),
    };
    let bl_size = (bl.code_size + FLCN_BLK_ALIGNMENT - 1) & !(FLCN_BLK_ALIGNMENT - 1);
    let code_start = bl.code_offset as usize;
    let code_end = code_start
        .checked_add(bl_size as usize)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if code_end > bl.image.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    // 1. Wait for GSP processor suspend to complete.
    wait_for_processor_suspend(h, ctx)?;

    // 2. Reset GSP Falcon and disable ctx_req.
    reset(h, &ctx.gsp, ctx.chip_id0, ctx.timeout_us)?;
    disable_ctx_req(h, &ctx.gsp)?;

    // 3. Save FBIF TRANSCFG(ctxDma) and program aperture.
    let transcfg_reg = ctx.gsp.fbif_base + ctx_dma * 4;
    let saved_transcfg = h.read32(transcfg_reg)?;
    disable_ctx_req(h, &ctx.gsp)?;
    let new_transcfg = (saved_transcfg & !flcn::FBIF_TRANSCFG_TARGET_MASK)
        | target
        | flcn::FBIF_TRANSCFG_MEM_TYPE_PHYSICAL;
    h.write32(transcfg_reg, new_transcfg)?;

    // 4. Load RM_FLCN_BL_DMEM_DESC into DMEM offset 0 and generic BL to top of IMEM.
    let run_res = (|| -> Result<(), NvStatus> {
        dmem_copy_slice(h, &ctx.gsp, bl.dmem_desc_load_off, dmem_desc)?;
        let hwcfg = rd(h, &ctx.gsp, flcn::HWCFG)?;
        let imem_size_blk = hwcfg & flcn::HWCFG_IMEM_SIZE_MASK;
        let bl_blocks = bl_size >> 8;
        if imem_size_blk < bl_blocks {
            return Err(NvStatus(0x40));
        }
        let imem_dst = (imem_size_blk - bl_blocks) << 8;
        let virt_addr = bl.start_tag << 8;
        imem_copy_slice(
            h,
            &ctx.gsp,
            imem_dst,
            &bl.image[code_start..code_end],
            false,
            virt_addr,
        )?;
        wr(h, &ctx.gsp, flcn::BOOTVEC, virt_addr)?;
        wr(h, &ctx.gsp, flcn::MAILBOX0, flcn::FLCN_ERR_BINARY_NOT_STARTED)?;
        start_cpu(h, &ctx.gsp)?;
        wait_for_halt(h, &ctx.gsp, ctx.timeout_us)
    })();

    // 5. Restore FBIF TRANSCFG only after the bootloader has halted cleanly.
    run_res?;
    let restore_res = h.write32(transcfg_reg, saved_transcfg);
    restore_res?;

    // 6. Resume GSP-RM RISC-V core via SEC2.
    execute_core_resume(h, ctx, riscv_app_version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{
        gsp_booter_ga100::{BOOTER_LOAD_PROD, BOOTER_UNLOAD_PROD},
        registers::RegisterIo,
    };
    extern crate std;
    use std::{collections::BTreeMap, vec, vec::Vec};

    const GSP: u32 = 0x0011_0000;
    const SEC2: u32 = 0x0084_0000;
    const CHIP_ID0: u32 = 0x1700_00a1;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Op {
        R(u32),
        W(u32, u32),
        Delay(u32),
    }

    /// Behavioural model of one Falcon: IMEM/DMEM auto-increment ports with tags and the
    /// secure flag, engine reset, start/halt.
    #[derive(Default)]
    struct FalconModel {
        imem: BTreeMap<u32, u32>,
        imem_secure: BTreeMap<u32, bool>,
        imem_tags: BTreeMap<u32, u32>,
        dmem: BTreeMap<u32, u32>,
        imemc: u32,
        imem_pending_tag: u32,
        dmemc: u32,
        cpuctl: u32,
        resets: u32,
        starts: u32,
        scrub_reads_left: u32,
        mailbox_at_start: (u32, u32),
    }

    struct Model {
        regs: BTreeMap<u32, u32>,
        gsp: FalconModel,
        sec2: FalconModel,
        log: Vec<Op>,
        /// MAILBOX0 SEC2 reports after a run.
        booter_result: u32,
        /// SEC2 never halts when set.
        booter_hangs: bool,
        /// WPR2_ADDR_HI/LO values a successful run leaves (Load sets, Unload clears).
        wpr2_after: Option<(u32, u32)>,
        /// Whether a successful SEC2 run leaves the GSP RISC-V core active.
        riscv_after: bool,
        /// GSP MAILBOX0 value GSP-RM leaves once a successful SEC2 run has started it.
        gsp_mailbox0_after: Option<u32>,
        /// DMACTL scrubbing bits stay set for this many reads after a reset.
        scrub_reads: u32,
        /// Scrubbing never finishes on this engine base.
        scrub_stuck: Option<u32>,
        /// CORE_RESUME: SEC2 start sets the stage-3 handoff bit.
        handoff_after_sec2_start: bool,
        /// Reads of this register return this PRI error code once `pri_error_after` reads of
        /// it have returned the modelled value.
        pri_error: Option<(u32, u32)>,
        pri_error_after: u32,
        /// Writes to this engine base's `FALCON_ENGINE` reset register are dropped (a
        /// write-protecting PLM): the register keeps its value and the engine is not reset.
        reset_dropped: Option<u32>,
        gsp_bl_halts: bool,
        total_delay_us: u64,
    }

    impl Model {
        fn new() -> Self {
            let mut m = Self {
                regs: BTreeMap::new(),
                gsp: FalconModel::default(),
                sec2: FalconModel::default(),
                log: Vec::new(),
                booter_result: 0,
                booter_hangs: false,
                wpr2_after: None,
                riscv_after: true,
                gsp_mailbox0_after: None,
                scrub_reads: 3,
                scrub_stuck: None,
                handoff_after_sec2_start: true,
                pri_error: None,
                pri_error_after: 0,
                reset_dropped: None,
                gsp_bl_halts: false,
                total_delay_us: 0,
            };
            // Live values from a CMP 170HX (GA100) out of FLR.
            m.regs.insert(reg::NV_PMC_BOOT_0, CHIP_ID0);
            m.regs.insert(GSP + flcn::HWCFG2, 0x7f7);
            m.regs.insert(SEC2 + flcn::HWCFG2, 0x7f7);
            m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO, 0x1fff_fe00);
            m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0);
            m.regs.insert(reg::NV_PFB_PRI_MMU_LOCK_CFG_PRIV_LEVEL_MASK, 0xffff_ffff);
            m.regs.insert(reg::NV_PFB_PRI_MMU_LOCK_ADDR_LO, 0x1fff_fff0);
            m.regs.insert(reg::NV_PFB_PRI_MMU_LOCK_ADDR_HI, 0);
            m.regs.insert(reg::NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS_GA100, 1);
            m.regs.insert(reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_PRIV_LEVEL_MASK, 0xffff_ff8f);
            m.regs.insert(reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_0_GFW_BOOT, 0x3ff);
            m.gsp.cpuctl = flcn::CPUCTL_HALTED;
            m.sec2.cpuctl = flcn::CPUCTL_HALTED;
            m
        }

        fn falcon(&mut self, offset: u32) -> Option<(u32, &mut FalconModel)> {
            if (GSP..GSP + 0x1000).contains(&offset) {
                Some((GSP, &mut self.gsp))
            } else if (SEC2..SEC2 + 0x1000).contains(&offset) {
                Some((SEC2, &mut self.sec2))
            } else {
                None
            }
        }

        fn writes(&self) -> Vec<(u32, u32)> {
            self.log
                .iter()
                .filter_map(|op| match op {
                    Op::W(a, v) => Some((*a, *v)),
                    _ => None,
                })
                .collect()
        }

        /// Writes outside the IMEM/DMEM data and tag ports, in order.
        fn control_writes(&self) -> Vec<(u32, u32)> {
            self.writes()
                .into_iter()
                .filter(|(a, _)| {
                    let rel = a & 0xfff;
                    !matches!(rel, flcn::IMEMD0 | flcn::IMEMT0 | flcn::DMEMD0)
                })
                .collect()
        }
    }

    impl RegisterIo for Model {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.log.push(Op::R(offset));
            if let Some((reg, code)) = self.pri_error {
                if reg == offset {
                    if self.pri_error_after == 0 {
                        return Ok(code);
                    }
                    self.pri_error_after -= 1;
                }
            }
            let stuck = self.scrub_stuck;
            if let Some((base, f)) = self.falcon(offset) {
                match offset - base {
                    flcn::CPUCTL => return Ok(f.cpuctl),
                    flcn::DMACTL => {
                        if stuck == Some(base) {
                            return Ok(flcn::DMACTL_IMEM_SCRUBBING);
                        }
                        if f.scrub_reads_left > 0 {
                            f.scrub_reads_left -= 1;
                            return Ok(flcn::DMACTL_DMEM_SCRUBBING | flcn::DMACTL_IMEM_SCRUBBING);
                        }
                        return Ok(0);
                    }
                    _ => {}
                }
            }
            Ok(self.regs.get(&offset).copied().unwrap_or(0))
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.log.push(Op::W(offset, value));
            // Engine reset: on the falling edge clear the memories and start scrubbing.
            for (base, reset_reg) in [(GSP, GSP_GA100.engine_reset), (SEC2, SEC2_GA100.engine_reset)] {
                if offset == reset_reg {
                    if self.reset_dropped == Some(base) {
                        return Ok(());
                    }
                    let was = self.regs.get(&offset).copied().unwrap_or(0);
                    if was & 1 == 1 && value & 1 == 0 {
                        let scrub = self.scrub_reads;
                        let (_, f) = self.falcon(base).unwrap();
                        f.imem.clear();
                        f.imem_secure.clear();
                        f.imem_tags.clear();
                        f.dmem.clear();
                        f.cpuctl = flcn::CPUCTL_HALTED;
                        f.resets += 1;
                        f.scrub_reads_left = scrub;
                        for r in [flcn::MAILBOX0, flcn::MAILBOX1, flcn::RM, flcn::OS, flcn::BOOTVEC] {
                            self.regs.remove(&(base + r));
                        }
                        if base == GSP {
                            self.regs.remove(&(GSP_GA100.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS));
                        }
                    }
                    self.regs.insert(offset, value);
                    return Ok(());
                }
            }
            let mut started = None;
            if let Some((base, f)) = self.falcon(offset) {
                match offset - base {
                    flcn::IMEMC0 => f.imemc = value,
                    flcn::IMEMT0 => f.imem_pending_tag = value,
                    flcn::IMEMD0 => {
                        assert!(f.imemc & flcn::MEMC_AINCW != 0, "IMEM write without AINCW");
                        let addr = f.imemc & flcn::MEM_ADDR_MASK_GA100;
                        f.imem.insert(addr, value);
                        f.imem_secure.insert(addr, f.imemc & flcn::IMEMC_SECURE != 0);
                        f.imem_tags.insert(addr & !0xff, f.imem_pending_tag);
                        f.imemc = (f.imemc & !flcn::MEM_ADDR_MASK_GA100) | ((addr + 4) & flcn::MEM_ADDR_MASK_GA100);
                    }
                    flcn::DMEMC0 => f.dmemc = value,
                    flcn::DMEMD0 => {
                        assert!(f.dmemc & flcn::MEMC_AINCW != 0, "DMEM write without AINCW");
                        let addr = f.dmemc & flcn::MEM_ADDR_MASK_GA100;
                        f.dmem.insert(addr, value);
                        f.dmemc = (f.dmemc & !flcn::MEM_ADDR_MASK_GA100) | ((addr + 4) & flcn::MEM_ADDR_MASK_GA100);
                    }
                    flcn::CPUCTL | flcn::CPUCTL_ALIAS if value & flcn::CPUCTL_STARTCPU != 0 => {
                        f.starts += 1;
                        f.cpuctl &= !flcn::CPUCTL_HALTED;
                        started = Some(base);
                    }
                    _ => {}
                }
            }
            match started {
                Some(SEC2) => {
                    let mb = (
                        self.regs.get(&(SEC2 + flcn::MAILBOX0)).copied().unwrap_or(0),
                        self.regs.get(&(SEC2 + flcn::MAILBOX1)).copied().unwrap_or(0),
                    );
                    self.sec2.mailbox_at_start = mb;
                    if !self.booter_hangs {
                        self.sec2.cpuctl |= flcn::CPUCTL_HALTED;
                        self.regs.insert(SEC2 + flcn::MAILBOX0, self.booter_result);
                        if self.booter_result == 0 {
                            if let Some((lo, hi)) = self.wpr2_after {
                                self.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO, lo);
                                self.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, hi);
                            }
                            if let Some(v) = self.gsp_mailbox0_after {
                                self.regs.insert(GSP + flcn::MAILBOX0, v);
                            }
                            if self.riscv_after {
                                self.regs.insert(
                                    GSP_GA100.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS,
                                    0x33,
                                );
                            }
                            if self.handoff_after_sec2_start {
                                self.regs.insert(reg::NV_PGC6_BSI_SECURE_SCRATCH_14, 0x1710_0000 | reg::BOOT_STAGE_3_HANDOFF_DONE);
                            }
                        }
                    }
                    return Ok(());
                }
                Some(GSP) => {
                    if self.gsp_bl_halts {
                        self.gsp.cpuctl |= flcn::CPUCTL_HALTED;
                    }
                    return Ok(());
                }
                Some(_) => return Ok(()),
                None => {}
            }
            self.regs.insert(offset, value);
            Ok(())
        }
    }

    impl SequencerHost for Model {
        fn delay_us(&mut self, us: u32) {
            self.total_delay_us += u64::from(us);
            self.log.push(Op::Delay(us));
        }
        fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
            Ok(())
        }
        fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
            Ok(())
        }
    }

    fn ctx() -> Tu102Context {
        Tu102Context::ga100(CHIP_ID0, 0x1_2345_6000)
    }

    fn image_words(u: &BooterUcode, off: u32, len: u32) -> Vec<u32> {
        (0..len / 4).map(|i| u.patched_word(0, off + i * 4).unwrap()).collect()
    }

    #[test]
    fn engine_constants_match_580_headers() {
        // dev_gsp.h / dev_gsp_addendum.h / dev_riscv_pri.h / dev_sec_pri.h / dev_sec_addendum.h.
        assert_eq!(GSP_GA100.base, 0x110000);
        assert_eq!(GSP_GA100.fbif_base, 0x110600);
        assert_eq!(GSP_GA100.riscv_base, 0x111000);
        assert_eq!(GSP_GA100.engine_reset, 0x1103c0);
        assert_eq!(SEC2_GA100.base, 0x840000);
        assert_eq!(SEC2_GA100.fbif_base, 0x840600);
        assert_eq!(SEC2_GA100.engine_reset, 0x8403c0);
        assert_eq!(SEC2_GA100.riscv_base, 0);
        // IMEMC/DMEMC OFFS 7:2 | BLK 23:8 (GA100) and BLK 15:8 (TU10x).
        assert_eq!(flcn::MEM_ADDR_MASK_GA100, 0xfc | 0xffff00);
        assert_eq!(flcn::MEM_ADDR_MASK_TU102, 0xfc | 0xff00);
    }

    #[test]
    fn reset_is_pulse_scrub_wait_then_rm_register() {
        let mut m = Model::new();
        m.sec2.imem.insert(0, 0xdead_beef);
        reset(&mut m, &SEC2_GA100, CHIP_ID0, 1_000).unwrap();
        let e = SEC2_GA100.engine_reset;
        let mut want = vec![Op::R(e), Op::W(e, 1)];
        want.extend(std::iter::repeat(Op::R(e)).take(10));
        want.extend([Op::R(e), Op::W(e, 0)]);
        want.extend(std::iter::repeat(Op::R(e)).take(10));
        // Scrubbing is busy for 3 reads, then done.
        for _ in 0..3 {
            want.extend([Op::R(SEC2 + flcn::DMACTL), Op::Delay(20)]);
        }
        want.extend([Op::R(SEC2 + flcn::DMACTL), Op::W(SEC2 + flcn::RM, CHIP_ID0)]);
        assert_eq!(m.log, want);
        assert_eq!(m.sec2.resets, 1);
        assert!(m.sec2.imem.is_empty());
    }

    #[test]
    fn reset_times_out_when_scrubbing_never_finishes() {
        let mut m = Model::new();
        m.scrub_stuck = Some(GSP);
        assert_eq!(reset(&mut m, &GSP_GA100, CHIP_ID0, 10_000), Err(NV_ERR_TIMEOUT));
        // The RM register is not written after a failed reset, and we waited the timeout.
        assert!(!m.writes().iter().any(|(a, _)| *a == GSP + flcn::RM));
        assert!(m.total_delay_us >= 10_000 && m.total_delay_us < 11_000);
    }

    #[test]
    fn start_cpu_uses_the_alias_register_when_enabled() {
        let mut m = Model::new();
        start_cpu(&mut m, &SEC2_GA100).unwrap();
        assert_eq!(m.writes(), vec![(SEC2 + flcn::CPUCTL, 2)]);
        let mut m = Model::new();
        m.gsp.cpuctl |= flcn::CPUCTL_ALIAS_EN;
        start_cpu(&mut m, &GSP_GA100).unwrap();
        assert_eq!(m.writes(), vec![(GSP + flcn::CPUCTL_ALIAS, 2)]);
    }

    #[test]
    fn hs_execute_loads_the_patched_image_exactly() {
        let mut m = Model::new();
        let u = &BOOTER_LOAD_PROD;
        let out =
            execute_hs_falcon(&mut m, &SEC2_GA100, u, 0, 0xaaaa_0000, 0x0000_bbbb, 1_000).unwrap();
        assert_eq!(out, HsOutcome { halted: true, mailbox0: 0, mailbox1: 0x0000_bbbb });

        // IMEM: non-secure block at 0, secure code from 0x100.
        let ns = image_words(u, 0, 0x100);
        let sec = image_words(u, 0x100, 0x8600);
        for (i, w) in ns.iter().enumerate() {
            let a = i as u32 * 4;
            assert_eq!(m.sec2.imem[&a], *w);
            assert!(!m.sec2.imem_secure[&a]);
        }
        for (i, w) in sec.iter().enumerate() {
            let a = 0x100 + i as u32 * 4;
            assert_eq!(m.sec2.imem[&a], *w);
            assert!(m.sec2.imem_secure[&a]);
        }
        assert_eq!(m.sec2.imem.len(), (0x100 + 0x8600) / 4);
        // One tag per 256-byte block: tag = image offset >> 8.
        assert_eq!(m.sec2.imem_tags.len(), (0x100 + 0x8600) / 0x100);
        for (block, tag) in &m.sec2.imem_tags {
            assert_eq!(*tag, block >> 8);
        }
        // DMEM: the data section with the signature patched at image offset 0x8900.
        let data = image_words(u, 0x8700, 0x6400);
        assert_eq!(m.sec2.dmem.len(), 0x6400 / 4);
        for (i, w) in data.iter().enumerate() {
            assert_eq!(m.sec2.dmem[&(i as u32 * 4)], *w);
        }
        let sig0 = u32::from_le_bytes([u.signatures[0], u.signatures[1], u.signatures[2], u.signatures[3]]);
        assert_eq!(m.sec2.dmem[&0x200], sig0);
        assert_ne!(
            sig0,
            u32::from_le_bytes([u.image[0x8900], u.image[0x8901], u.image[0x8902], u.image[0x8903]])
        );

        // Control-register order of s_prepareHsFalconDirect + kgspExecuteHsFalcon_TU102.
        assert_eq!(
            m.control_writes(),
            vec![
                (SEC2_GA100.fbif_base + flcn::FBIF_CTL, flcn::FBIF_CTL_ALLOW_PHYS_NO_CTX),
                (SEC2 + flcn::DMACTL, 0),
                (SEC2 + flcn::IMEMC0, flcn::MEMC_AINCW),
                (SEC2 + flcn::IMEMC0, 0x100 | flcn::MEMC_AINCW | flcn::IMEMC_SECURE),
                (SEC2 + flcn::DMEMC0, flcn::MEMC_AINCW),
                (SEC2 + flcn::BOOTVEC, 0),
                (SEC2 + flcn::MAILBOX0, 0xaaaa_0000),
                (SEC2 + flcn::MAILBOX1, 0x0000_bbbb),
                (SEC2 + flcn::CPUCTL, flcn::CPUCTL_STARTCPU),
            ]
        );
        assert_eq!(m.sec2.mailbox_at_start, (0xaaaa_0000, 0x0000_bbbb));
        assert_eq!(m.sec2.starts, 1);
    }

    #[test]
    fn hs_execute_reports_a_missing_halt_with_the_mailboxes() {
        let mut m = Model::new();
        m.booter_hangs = true;
        let out = execute_hs_falcon(&mut m, &SEC2_GA100, &BOOTER_UNLOAD_PROD, 0, 0xff, 0xff, 5_000)
            .unwrap();
        assert_eq!(out, HsOutcome { halted: false, mailbox0: 0xff, mailbox1: 0xff });
    }

    #[test]
    fn fuse_version_debug_mode_and_fb_size_decoders() {
        let mut m = Model::new();
        // ucodeId 3 reads UCODE1_VERSION + 8.
        assert_eq!(sec2_ucode_fuse_version_ga100(&mut m, 3), Ok(0));
        assert_eq!(m.log, vec![Op::R(0x82_4148)]);
        m.regs.insert(0x82_4148, 0b101);
        assert_eq!(sec2_ucode_fuse_version_ga100(&mut m, 3), Ok(3));
        m.regs.insert(0x82_4140, 1);
        assert_eq!(sec2_ucode_fuse_version_ga100(&mut m, 1), Ok(1));
        m.regs.insert(0x82_417c, 0x8000);
        assert_eq!(sec2_ucode_fuse_version_ga100(&mut m, 16), Ok(16));
        // Out-of-range ids read nothing.
        let reads = m.log.len();
        assert_eq!(sec2_ucode_fuse_version_ga100(&mut m, 0), Ok(0));
        assert_eq!(sec2_ucode_fuse_version_ga100(&mut m, 17), Ok(0));
        assert_eq!(m.log.len(), reads);

        // DEBUG_DIS_DATA_YES (1) = production; NO (0) = debug.
        assert_eq!(is_debug_mode_ga100(&mut m), Ok(false));
        m.regs.insert(reg::NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS_GA100, 0);
        assert_eq!(is_debug_mode_ga100(&mut m), Ok(true));

        // Live LMR values from 8 GiB / 10 GiB CMP 170HX cards and the 12 GiB strap.
        assert_eq!(decode_usable_fb_size(0x30a), 48 << 30);
        assert_eq!(decode_usable_fb_size(0x28a), 40 << 30);
        assert_eq!(decode_usable_fb_size(0x308), 12 << 30);
        assert_eq!(decode_usable_fb_size(0x4000_030a), (48u64 << 30) / 16 * 15);
    }

    #[test]
    fn mmu_lock_and_wpr2_readers() {
        let mut m = Model::new();
        // Live GA100 state: LO > HI, so the lock is not valid.
        assert_eq!(read_mmu_lock_ga100(&mut m), Ok(None));
        m.regs.insert(reg::NV_PFB_PRI_MMU_LOCK_ADDR_LO, 0x0bff_e000);
        m.regs.insert(reg::NV_PFB_PRI_MMU_LOCK_ADDR_HI, 0x0bff_f000);
        assert_eq!(read_mmu_lock_ga100(&mut m), Ok(Some((0xb_ffe0_0000, 0xb_fff0_0000))));
        m.regs.insert(reg::NV_PFB_PRI_MMU_LOCK_CFG_PRIV_LEVEL_MASK, 0xffff_fffe);
        assert_eq!(read_mmu_lock_ga100(&mut m), Err(NvStatus::INSUFFICIENT_RESOURCES));

        assert_eq!(is_wpr2_up(&mut m), Ok(false));
        // Live values from 0000:02:00.0 under the stock driver.
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO, 0x0bf7_b000);
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0x0bff_ee00);
        assert_eq!(is_wpr2_up(&mut m), Ok(true));
        assert_eq!(read_wpr2_bounds(&mut m), Ok((0xb_f7b0_0000, 0xb_ffee_0000)));
    }

    #[test]
    fn gfw_boot_wait_requires_halt_plm_and_completed_progress() {
        let mut m = Model::new();
        assert_eq!(wait_for_gfw_boot_ok(&mut m, &GSP_GA100), Ok(0xff));
        // Progress not complete.
        m.regs.insert(reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_0_GFW_BOOT, 0x37f);
        assert_eq!(wait_for_gfw_boot_ok(&mut m, &GSP_GA100), Err(NV_ERR_NOT_READY));
        // PLM not yet lowered by FWSEC: progress is not even read.
        let mut m = Model::new();
        m.regs.insert(reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_PRIV_LEVEL_MASK, 0xffff_ff8e);
        assert_eq!(wait_for_gfw_boot_ok(&mut m, &GSP_GA100), Err(NV_ERR_NOT_READY));
        assert!(!m.log.contains(&Op::R(reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_0_GFW_BOOT)));
        // GSP Falcon still running.
        let mut m = Model::new();
        m.gsp.cpuctl = 0;
        assert_eq!(wait_for_gfw_boot_ok(&mut m, &GSP_GA100), Err(NV_ERR_TIMEOUT));
        assert!(m.total_delay_us >= u64::from(GFW_BOOT_COMPLETION_TIMEOUT_US));
    }

    #[test]
    fn check_ready_to_boot_refuses_an_existing_wpr2_and_a_missing_riscv_core() {
        let mut m = Model::new();
        assert_eq!(check_ready_to_boot(&mut m, &ctx()), Ok(()));
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0x0bff_ee00);
        assert_eq!(check_ready_to_boot(&mut m, &ctx()), Err(NV_ERR_INVALID_STATE));
        let mut m = Model::new();
        m.regs.insert(GSP + flcn::HWCFG2, 0x3f7);
        assert_eq!(check_ready_to_boot(&mut m, &ctx()), Err(NvStatus::NOT_SUPPORTED));
    }

    #[test]
    fn bootstrap_follows_kgsp_bootstrap_tu102_order() {
        let mut m = Model::new();
        m.wpr2_after = Some((0x0bf7_b000, 0x0bff_ee00));
        let c = ctx();
        let wpr_meta_pa = 0x0000_0002_3456_7000u64;
        let out = bootstrap_gsp_rm(&mut m, &c, &BOOTER_LOAD_PROD, wpr_meta_pa, 0).unwrap();
        assert_eq!(out.mailbox0, 0);
        assert_eq!((m.gsp.resets, m.sec2.resets, m.sec2.starts, m.gsp.starts), (1, 1, 1, 0));
        // Booter saw the WPR meta address.
        assert_eq!(m.sec2.mailbox_at_start, (0x3456_7000, 0x2));

        let w = m.control_writes();
        let pos = |needle: (u32, u32)| w.iter().position(|x| *x == needle).expect("write present");
        let gsp_reset = pos((GSP_GA100.engine_reset, 1));
        let gsp_rm = pos((GSP + flcn::RM, CHIP_ID0));
        let gsp_mb0 = pos((GSP + flcn::MAILBOX0, 0x2345_6000));
        let gsp_mb1 = pos((GSP + flcn::MAILBOX1, 0x1));
        let sec2_reset = pos((SEC2_GA100.engine_reset, 1));
        let sec2_rm = pos((SEC2 + flcn::RM, CHIP_ID0));
        let sec2_start = pos((SEC2 + flcn::CPUCTL, flcn::CPUCTL_STARTCPU));
        let gsp_os = pos((GSP + flcn::OS, 0));
        assert!(gsp_reset < gsp_rm && gsp_rm < gsp_mb0 && gsp_mb0 < gsp_mb1);
        assert!(gsp_mb1 < sec2_reset && sec2_reset < sec2_rm && sec2_rm < sec2_start);
        assert!(sec2_start < gsp_os);
        assert_eq!(*w.last().unwrap(), (GSP + flcn::OS, 0));
        // The libos argument address survives until GSP reads it (no later GSP mailbox write).
        assert_eq!(m.regs[&(GSP + flcn::MAILBOX0)], 0x2345_6000);
        assert_eq!(is_wpr2_up(&mut m), Ok(true));
    }

    #[test]
    fn bootstrap_surfaces_booter_errors_and_a_dead_riscv_core() {
        let c = ctx();
        let mut m = Model::new();
        m.booter_result = 0x35;
        let err = bootstrap_gsp_rm(&mut m, &c, &BOOTER_LOAD_PROD, 0x1000, 0).unwrap_err();
        assert_eq!(err.mailbox0(), 0x35);
        assert_eq!(err.status(), NV_ERR_GENERIC);
        assert!(matches!(err, BooterError::Failed(_)));
        // FALCON_OS is not programmed after a failed Booter Load.
        assert!(!m.writes().iter().any(|(a, _)| *a == GSP + flcn::OS));

        let mut m = Model::new();
        m.booter_hangs = true;
        let mut short = c;
        short.timeout_us = 3_000;
        let err = bootstrap_gsp_rm(&mut m, &short, &BOOTER_LOAD_PROD, 0x1000, 0).unwrap_err();
        assert!(matches!(err, BooterError::Timeout(_)));
        assert_eq!(err.status(), NV_ERR_TIMEOUT);

        let mut m = Model::new();
        m.riscv_after = false;
        let err = bootstrap_gsp_rm(&mut m, &c, &BOOTER_LOAD_PROD, 0x1000, 0).unwrap_err();
        assert_eq!(err, BooterError::Setup(NV_ERR_NOT_READY));
        // ... unless GSP-RM already suspended waiting for Kernel RM.
        let mut m = Model::new();
        m.riscv_after = false;
        m.gsp_mailbox0_after = Some(GSP_PROCESSOR_SUSPENDED);
        assert!(bootstrap_gsp_rm(&mut m, &c, &BOOTER_LOAD_PROD, 0x1000, 0).is_ok());
    }

    #[test]
    fn booter_unload_is_skipped_without_wpr2_and_must_clear_it() {
        let c = ctx();
        let mut m = Model::new();
        assert_eq!(execute_booter_unload_if_needed(&mut m, &c, &BOOTER_UNLOAD_PROD), Ok(None));
        assert_eq!(m.sec2.starts, 0);
        assert!(m.writes().is_empty());

        let mut m = Model::new();
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO, 0x0bf7_b000);
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0x0bff_ee00);
        m.wpr2_after = Some((0x1fff_fe00, 0));
        let out = execute_booter_unload_if_needed(&mut m, &c, &BOOTER_UNLOAD_PROD).unwrap().unwrap();
        assert_eq!(out.mailbox0, 0);
        assert_eq!(m.sec2.mailbox_at_start, (0xff, 0xff));
        assert_eq!((m.sec2.resets, m.sec2.starts), (1, 1));
        // The unload image, not the load image, is in SEC2.
        assert_eq!(m.sec2.dmem.len(), 0x4f00 / 4);
        assert_eq!(m.sec2.imem.len(), (0x100 + 0x4c00) / 4);

        // Booter says OK but WPR2 is still up.
        let mut m = Model::new();
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0x0bff_ee00);
        let err = execute_booter_unload_if_needed(&mut m, &c, &BOOTER_UNLOAD_PROD).unwrap_err();
        assert!(matches!(err, BooterError::Wpr2(_)));
        assert_eq!(err.status(), NV_ERR_GENERIC);

        // Booter reports an error.
        let mut m = Model::new();
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0x0bff_ee00);
        m.booter_result = 0x1d;
        let err = execute_booter_unload_if_needed(&mut m, &c, &BOOTER_UNLOAD_PROD).unwrap_err();
        assert_eq!((err.mailbox0(), err.status()), (0x1d, NV_ERR_GENERIC));
    }

    #[test]
    fn teardown_resets_gsp_before_running_booter_unload() {
        let c = ctx();
        let mut m = Model::new();
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0x0bff_ee00);
        m.regs.insert(GSP_GA100.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS, 0x33);
        m.wpr2_after = Some((0x1fff_fe00, 0));
        m.riscv_after = false;
        let td = teardown_gsp_rm(&mut m, &c, &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Ok(()));
        assert!(matches!(td.unload, Ok(Some(_))));
        assert_eq!(td.gsp_stopped, Ok(()));
        assert!(td.dma_safe());
        let w = m.control_writes();
        let gsp = w.iter().position(|x| *x == (GSP_GA100.engine_reset, 1)).unwrap();
        let sec2 = w.iter().position(|x| *x == (SEC2_GA100.engine_reset, 1)).unwrap();
        assert!(gsp < sec2);
        // SEC2 is reset once, by Booter Unload, and reads back halted after it.
        assert_eq!((m.sec2.resets, m.sec2.starts), (1, 1));
        assert_eq!(td.sec2_stopped, Ok(()));
        assert_eq!(is_riscv_active(&mut m, &GSP_GA100), Ok(false));
        assert_eq!(is_wpr2_up(&mut m), Ok(false));

        // A failed GSP reset is reported, and Booter Unload is still attempted.
        let mut m = Model::new();
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0x0bff_ee00);
        m.wpr2_after = Some((0x1fff_fe00, 0));
        m.scrub_stuck = Some(GSP);
        let mut short = c;
        short.timeout_us = 2_000;
        let td = teardown_gsp_rm(&mut m, &short, &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Err(NV_ERR_TIMEOUT));
        assert!(matches!(td.unload, Ok(Some(_))));
    }

    /// A GA100 with GSP-RM running and WPR2 up, set to tear down cleanly.
    fn running_gsp_rm() -> Model {
        let mut m = Model::new();
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_LO, 0x0bf7_b000);
        m.regs.insert(reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI, 0x0bff_ee00);
        m.regs.insert(GSP_GA100.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS, 0x33);
        // On GA100: the Falcon CPUCTL reads halted while GSP-RM runs on the RISC-V core.
        m.gsp.cpuctl = flcn::CPUCTL_HALTED;
        m.wpr2_after = Some((0x1fff_fe00, 0));
        m.riscv_after = false;
        m
    }

    fn short_ctx() -> Tu102Context {
        let mut c = ctx();
        c.timeout_us = 2_000;
        c
    }

    #[test]
    fn teardown_reads_the_riscv_core_back_before_reporting_dma_safe() {
        let mut m = running_gsp_rm();
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_stopped, Ok(()));
        assert!(td.dma_safe());
        // The verdict is read back after Booter Unload, from the RISC-V status register.
        let status = GSP_GA100.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS;
        let sec2_start = m.log.iter().position(|op| *op == Op::W(SEC2 + flcn::CPUCTL, flcn::CPUCTL_STARTCPU));
        let last_status_read = m.log.iter().rposition(|op| *op == Op::R(status));
        assert!(sec2_start.unwrap() < last_status_read.unwrap());
        assert_eq!(verify_gsp_stopped(&mut m, &GSP_GA100), Ok(()));
    }

    #[test]
    fn a_failed_gsp_reset_is_never_dma_safe() {
        // Scrubbing never finishes: the reset times out. The model clears the RISC-V status
        // on the reset edge, so this is unsafe on the reset result alone.
        let mut m = running_gsp_rm();
        m.scrub_stuck = Some(GSP);
        let td = teardown_gsp_rm(&mut m, &short_ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Err(NV_ERR_TIMEOUT));
        assert_eq!(td.gsp_stopped, Err(NV_ERR_TIMEOUT));
        assert!(!td.dma_safe());
        // Booter Unload still ran and took WPR2 down.
        assert!(matches!(td.unload, Ok(Some(_))));
        assert_eq!(is_wpr2_up(&mut m), Ok(false));

        // The register path itself fails (device gone): unsafe.
        struct Gone;
        impl RegisterIo for Gone {
            fn read32(&mut self, _offset: u32) -> Result<u32, NvStatus> {
                Err(NV_ERR_INVALID_STATE)
            }
            fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), NvStatus> {
                Err(NV_ERR_INVALID_STATE)
            }
        }
        impl SequencerHost for Gone {
            fn delay_us(&mut self, _us: u32) {}
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        let td = teardown_gsp_rm(&mut Gone, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_stopped, Err(NV_ERR_INVALID_STATE));
        assert!(!td.dma_safe());
    }

    #[test]
    fn a_reset_that_did_not_take_leaves_gsp_rm_running_and_unsafe() {
        // A write-protected FALCON_ENGINE drops the pulse: every register reads plausibly and
        // the scrub wait passes, so the reset itself "succeeds". Only the readback catches it.
        let mut m = running_gsp_rm();
        m.reset_dropped = Some(GSP);
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Ok(()));
        assert_eq!(m.gsp.resets, 0);
        assert_eq!(is_riscv_active(&mut m, &GSP_GA100), Ok(true));
        assert_eq!(td.gsp_stopped, Err(NV_ERR_RESET_REQUIRED));
        assert!(!td.dma_safe());
    }

    #[test]
    fn pri_errors_fail_the_reset_and_are_never_written_back() {
        let e = GSP_GA100.engine_reset;
        // Rising edge: nothing is written to the reset register at all.
        let mut m = running_gsp_rm();
        m.pri_error = Some((e, 0xbadf_1100));
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Err(NV_ERR_INVALID_READ));
        assert_eq!(td.gsp_stopped, Err(NV_ERR_INVALID_READ));
        assert!(!td.dma_safe());
        assert!(!m.writes().iter().any(|(a, _)| *a == e));

        // Falling edge (the read after the 10 propagation reads): the engine is left held in
        // reset and the error pattern is not written back.
        let mut m = running_gsp_rm();
        m.pri_error = Some((e, 0xbadf_5040));
        m.pri_error_after = 1 + RESET_PROPAGATION_READS;
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Err(NV_ERR_INVALID_READ));
        assert!(!td.dma_safe());
        let to_reset: Vec<u32> = m.writes().iter().filter(|(a, _)| *a == e).map(|(_, v)| *v).collect();
        assert_eq!(to_reset, vec![flcn::ENGINE_RESET]);

        // DMACTL reads a PRI error whose scrubbing bits are clear: that is not "scrub done".
        let mut m = running_gsp_rm();
        m.pri_error = Some((GSP + flcn::DMACTL, 0xbadf_1100));
        let td = teardown_gsp_rm(&mut m, &short_ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Err(NV_ERR_TIMEOUT));
        assert!(!td.dma_safe());
        assert!(!m.writes().iter().any(|(a, _)| *a == GSP + flcn::RM));

        // The RISC-V status reads back a PRI error (ACTIVE_STAT bit clear) or all ones.
        for code in [0xbadf_5040, 0xbad0_0100, 0xffff_ffff] {
            let mut m = running_gsp_rm();
            m.pri_error = Some((GSP_GA100.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS, code));
            let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
            assert_eq!(td.gsp_reset, Ok(()));
            assert_eq!(td.gsp_stopped, Err(NV_ERR_INVALID_READ));
            assert!(!td.dma_safe());
        }

        // FBIF_CTL (SEC2 prepare for Booter Unload) is not read-modify-written on a PRI error.
        let mut m = Model::new();
        m.pri_error = Some((SEC2_GA100.fbif_base + flcn::FBIF_CTL, 0xbadf_1100));
        assert_eq!(disable_ctx_req(&mut m, &SEC2_GA100), Err(NV_ERR_INVALID_READ));
        assert!(m.writes().is_empty());
    }

    /// A GA100 whose Booter Load never halted on SEC2, before it built WPR2.
    fn hung_booter_load() -> Model {
        let mut m = Model::new();
        m.booter_hangs = true;
        let err = bootstrap_gsp_rm(&mut m, &short_ctx(), &BOOTER_LOAD_PROD, 0x1000, 0).unwrap_err();
        assert!(matches!(err, BooterError::Timeout(_)));
        assert_eq!(m.sec2.cpuctl & flcn::CPUCTL_HALTED, 0);
        assert_eq!(is_wpr2_up(&mut m), Ok(false));
        m
    }

    #[test]
    fn a_booter_load_that_never_halted_is_stopped_before_dma_is_freed() {
        // WPR2 is down, so Booter Unload (which resets SEC2 on a normal unload) is skipped: the
        // teardown resets SEC2 itself, and only then reads both engines back.
        let mut m = hung_booter_load();
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.unload, Ok(None));
        // Booter Load's own SEC2 reset, then the teardown's; nothing was started again.
        assert_eq!((m.sec2.resets, m.sec2.starts), (2, 1));
        assert_eq!(td.sec2_stopped, Ok(()));
        assert_eq!(td.gsp_stopped, Ok(()));
        assert_eq!(td.verdict(), Ok(()));
        assert!(td.dma_safe());
        // Booter Load could have started the GSP RISC-V core after the GSP reset, until SEC2 was
        // reset: both readbacks come after that reset.
        let sec2_reset_done = m.log.iter().rposition(|op| *op == Op::W(SEC2 + flcn::RM, CHIP_ID0));
        let riscv = GSP_GA100.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS;
        let riscv_read = m.log.iter().rposition(|op| *op == Op::R(riscv));
        let sec2_read = m.log.iter().rposition(|op| *op == Op::R(SEC2 + flcn::CPUCTL));
        assert!(sec2_reset_done.unwrap() < riscv_read.unwrap());
        assert!(sec2_reset_done.unwrap() < sec2_read.unwrap());

        // The SEC2 reset does not take (a write-protecting PLM): Booter Load may still be running
        // and reading the DMA set, so it is not safe to free.
        let mut m = hung_booter_load();
        m.reset_dropped = Some(SEC2);
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.unload, Ok(None));
        assert_eq!(m.sec2.resets, 1);
        assert_eq!(td.gsp_stopped, Ok(()));
        assert_eq!(td.sec2_stopped, Err(NV_ERR_RESET_REQUIRED));
        assert_eq!(td.verdict(), Err(NV_ERR_RESET_REQUIRED));
        assert!(!td.dma_safe());

        // The SEC2 reset fails outright (scrubbing never finishes).
        let mut m = hung_booter_load();
        m.scrub_stuck = Some(SEC2);
        let td = teardown_gsp_rm(&mut m, &short_ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.sec2_stopped, Err(NV_ERR_TIMEOUT));
        assert!(!td.dma_safe());
    }

    #[test]
    fn a_gsp_falcon_core_left_running_by_a_dropped_reset_is_not_dma_safe() {
        // Code runs on the GSP Falcon core rather than on RISC-V, and the reset pulse is dropped:
        // RISCV_STATUS reads inactive, only CPUCTL shows the core still running.
        let falcon_running = || {
            let mut m = running_gsp_rm();
            m.regs.remove(&(GSP_GA100.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS));
            m.gsp.cpuctl = 0;
            m
        };
        let mut m = falcon_running();
        m.reset_dropped = Some(GSP);
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Ok(()));
        assert_eq!(is_riscv_active(&mut m, &GSP_GA100), Ok(false));
        assert_eq!(td.gsp_stopped, Err(NV_ERR_RESET_REQUIRED));
        assert_eq!(td.sec2_stopped, Ok(()));
        assert!(!td.dma_safe());
        // When the reset takes, the Falcon core reads halted and the stop is verified.
        let mut m = falcon_running();
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.verdict(), Ok(()));
        assert!(td.dma_safe());
    }

    #[test]
    fn pri_errors_on_cpuctl_and_the_debug_fuse_are_never_decoded() {
        // GSP CPUCTL in the stop check.
        let mut m = running_gsp_rm();
        m.pri_error = Some((GSP + flcn::CPUCTL, 0xbadf_5040));
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.gsp_reset, Ok(()));
        assert_eq!(td.gsp_stopped, Err(NV_ERR_INVALID_READ));
        assert!(!td.dma_safe());

        // SEC2 CPUCTL: 0xBADF_5040 has ALIAS_EN set, but Booter Unload is not started through
        // either register, and the stop check fails.
        let mut m = running_gsp_rm();
        m.pri_error = Some((SEC2 + flcn::CPUCTL, 0xbadf_5040));
        let td = teardown_gsp_rm(&mut m, &ctx(), &BOOTER_UNLOAD_PROD);
        assert_eq!(td.unload, Err(BooterError::Setup(NV_ERR_INVALID_READ)));
        assert_eq!(m.sec2.starts, 0);
        assert!(!m
            .writes()
            .iter()
            .any(|(a, _)| *a == SEC2 + flcn::CPUCTL || *a == SEC2 + flcn::CPUCTL_ALIAS));
        assert_eq!(td.sec2_stopped, Err(NV_ERR_INVALID_READ));
        assert_eq!(td.verdict(), Err(NV_ERR_INVALID_READ));
        assert!(!td.dma_safe());
        assert_eq!(start_cpu(&mut m, &SEC2_GA100), Err(NV_ERR_INVALID_READ));

        // All ones has the HALTED bit set, but never counts as halted.
        let mut m = Model::new();
        m.pri_error = Some((SEC2 + flcn::CPUCTL, 0xffff_ffff));
        assert_eq!(wait_for_halt(&mut m, &SEC2_GA100, 1_000), Err(NV_ERR_TIMEOUT));
        assert_eq!(verify_falcon_halted(&mut m, &SEC2_GA100), Err(NV_ERR_INVALID_READ));

        // The debug fuse: a PRI error (bit 0 clear, so "debug") or all ones is refused.
        for code in [0xbadf_5040, 0xffff_ffff] {
            let mut m = Model::new();
            m.pri_error = Some((reg::NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS_GA100, code));
            assert_eq!(is_debug_mode_ga100(&mut m), Err(NV_ERR_INVALID_READ));
        }
    }

    #[test]
    fn timer_is_set_only_when_level0_may_write_and_time0_last() {
        let mut m = Model::new();
        // PLM read-only for level 0: nothing is written.
        m.regs.insert(reg::NV_PTIMER_TIME_PRIV_LEVEL_MASK, 0xffff_ffef);
        assert_eq!(set_current_time_gv100(&mut m, 1), Err(NV_ERR_PRIV_SEC_VIOLATION));
        assert!(m.writes().is_empty());
        m.regs.insert(reg::NV_PTIMER_TIME_PRIV_LEVEL_MASK, 0xffff_ffff);
        // Value range logged by the reference driver's GSP-RM on GA100.
        let ns = wall_clock_ns(1_796_072_879, 500_000);
        assert_eq!(ns, 0x18ec_eec4_954f_7b00);
        assert_eq!(set_current_time_gv100(&mut m, ns), Ok(()));
        assert_eq!(
            m.writes(),
            vec![(reg::NV_PTIMER_TIME_1, 0x18ec_eec4), (reg::NV_PTIMER_TIME_0, 0x954f_7b00)]
        );
    }

    #[test]
    fn sysmem_flush_buffer_is_programmed_hi_then_lo() {
        let mut m = Model::new();
        assert_eq!(sysmem_flush_buffer_valid(&mut m), Err(NV_ERR_INVALID_STATE));
        m.regs.insert(reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR_HI, 0xab00_0000);
        // Value programmed by the 580.178.04 reference driver on GA100 (page 0x1248c5000).
        assert_eq!(program_sysmem_flush_buffer_ga100(&mut m, 0x1_248c_5000), Ok(()));
        assert_eq!(
            m.writes(),
            vec![
                (reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR_HI, 0xab00_0000),
                (reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR, 0x0124_8c50),
            ]
        );
        assert_eq!(sysmem_flush_buffer_valid(&mut m), Ok(()));
        // From bit 40 up, the address continues in the high field (bits 46:40).
        let mut m = Model::new();
        assert_eq!(program_sysmem_flush_buffer_ga100(&mut m, 0x7f00_1234_5600), Ok(()));
        assert_eq!(
            m.writes(),
            vec![(reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR_HI, 0x7f), (reg::NV_PFB_NISO_FLUSH_SYSMEM_ADDR, 0x0012_3456)]
        );
        // Unaligned, zero, or at/above bit 47: refused, nothing written.
        let mut m = Model::new();
        assert!(program_sysmem_flush_buffer_ga100(&mut m, 0x1000_0080).is_err());
        assert!(program_sysmem_flush_buffer_ga100(&mut m, 0).is_err());
        assert!(program_sysmem_flush_buffer_ga100(&mut m, 0x8000_0000_0000).is_err());
        assert!(m.writes().is_empty());
    }

    #[test]
    fn processor_suspend_wait() {
        let mut m = Model::new();
        let mut c = ctx();
        c.timeout_us = 2_000;
        assert_eq!(wait_for_processor_suspend(&mut m, &c), Err(NV_ERR_TIMEOUT));
        m.regs.insert(GSP + flcn::MAILBOX0, GSP_PROCESSOR_SUSPENDED);
        assert_eq!(wait_for_processor_suspend(&mut m, &c), Ok(()));
    }

    #[test]
    fn sequencer_core_ops_match_580() {
        let c = ctx();
        // CORE_RESET: kflcnReset + kflcnDisableCtxReq on GSP.
        let mut m = Model::new();
        sequencer_core_op(&mut m, &c, opcode::CORE_RESET).unwrap();
        assert_eq!(
            m.control_writes(),
            vec![
                (GSP_GA100.engine_reset, 1),
                (GSP_GA100.engine_reset, 0),
                (GSP + flcn::RM, CHIP_ID0),
                (GSP_GA100.fbif_base + flcn::FBIF_CTL, flcn::FBIF_CTL_ALLOW_PHYS_NO_CTX),
                (GSP + flcn::DMACTL, 0),
            ]
        );
        // CORE_START / CORE_WAIT_FOR_HALT.
        let mut m = Model::new();
        sequencer_core_op(&mut m, &c, opcode::CORE_START).unwrap();
        assert_eq!(m.writes(), vec![(GSP + flcn::CPUCTL, flcn::CPUCTL_STARTCPU)]);
        let mut short = c;
        short.timeout_us = 1_000;
        assert_eq!(sequencer_core_op(&mut m, &short, opcode::CORE_WAIT_FOR_HALT), Err(NV_ERR_TIMEOUT));
        m.gsp.cpuctl = flcn::CPUCTL_HALTED;
        assert_eq!(sequencer_core_op(&mut m, &c, opcode::CORE_WAIT_FOR_HALT), Ok(()));
        assert_eq!(sequencer_core_op(&mut m, &c, 9), Err(NvStatus::INVALID_ARGUMENT));
    }

    #[test]
    fn core_resume_restarts_gsp_rm_through_sec2() {
        let c = ctx();
        let mut m = Model::new();
        sequencer_core_op(&mut m, &c, opcode::CORE_RESUME).unwrap();
        assert_eq!(
            m.control_writes(),
            vec![
                (GSP_GA100.engine_reset, 1),
                (GSP_GA100.engine_reset, 0),
                (GSP + flcn::RM, CHIP_ID0),
                (GSP + flcn::MAILBOX0, 0x2345_6000),
                (GSP + flcn::MAILBOX1, 0x1),
                (SEC2 + flcn::CPUCTL, flcn::CPUCTL_STARTCPU),
            ]
        );
        // SEC2 is not reset or reloaded: it runs what Booter left behind.
        assert_eq!((m.sec2.resets, m.sec2.starts), (0, 1));

        // SEC2 reports an error: stock maps this to NV_ERR_TIMEOUT.
        let mut m = Model::new();
        m.booter_result = 7;
        m.regs.insert(reg::NV_PGC6_BSI_SECURE_SCRATCH_14, reg::BOOT_STAGE_3_HANDOFF_DONE);
        assert_eq!(sequencer_core_op(&mut m, &c, opcode::CORE_RESUME), Err(NV_ERR_TIMEOUT));
        // Handoff never completes.
        let mut m = Model::new();
        m.handoff_after_sec2_start = false;
        let mut short = c;
        short.timeout_us = 2_000;
        assert_eq!(sequencer_core_op(&mut m, &short, opcode::CORE_RESUME), Err(NV_ERR_TIMEOUT));
        // Handoff done but the RISC-V core is not running.
        let mut m = Model::new();
        m.riscv_after = false;
        assert_eq!(sequencer_core_op(&mut m, &c, opcode::CORE_RESUME), Err(NV_ERR_NOT_READY));
    }

    #[test]
    fn local_memory_range_12bit_lower_mag_decodes_80gib() {
        // 0x50a: LOWER_SCALE=10 (GiB), LOWER_MAG=0x50 (80) -> 80 GiB without 6-bit truncation.
        assert_eq!(decode_usable_fb_size(0x50a), 80u64 << 30);
        // ECC_MODE bit 30 subtracts 1/16th.
        assert_eq!(decode_usable_fb_size(0x4000_050a), (80u64 << 30) / 16 * 15);
        // 10 GiB CMP 170HX: LOWER_SCALE=10, LOWER_MAG=10 (0xa) -> 10 GiB.
        assert_eq!(decode_usable_fb_size(0x0aa), 10u64 << 30);
    }

    #[test]
    fn read_mmu_lock_ignores_zero_register_pair() {
        struct ZeroLockIo(u32, u32);
        impl crate::gpu::registers::RegisterIo for ZeroLockIo {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                Ok(match offset {
                    reg::NV_PFB_PRI_MMU_LOCK_CFG_PRIV_LEVEL_MASK => 1,
                    reg::NV_PFB_PRI_MMU_LOCK_ADDR_LO => self.0,
                    reg::NV_PFB_PRI_MMU_LOCK_ADDR_HI => self.1,
                    _ => 0,
                })
            }
            fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        impl SequencerHost for ZeroLockIo {
            fn delay_us(&mut self, _us: u32) {}
            fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> { Ok(()) }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> { Ok(()) }
        }
        assert_eq!(read_mmu_lock_ga100(&mut ZeroLockIo(0, 0)), Ok(None));
        assert_eq!(read_mmu_lock_ga100(&mut ZeroLockIo(0x1000, 0x500)), Ok(None));
        assert_eq!(
            read_mmu_lock_ga100(&mut ZeroLockIo(0x0000_1000, 0x0000_2000)),
            Ok(Some((0x0000_0100u64 << 12, 0x0000_0200u64 << 12)))
        );
    }

    #[test]
    fn generic_bootloader_executes_and_resumes_gsp_rm() {
        use crate::gpu::gsp_booter_ga100::GENERIC_BL_TU102;
        let c = ctx();
        let mut m = Model::new();
        // GSP is suspended when GMCAPI_CMD_EXEC_GENERIC_BOOTLOADER arrives; IMEM = 256 blocks (64 KiB).
        m.gsp_bl_halts = true;
        m.regs.insert(GSP + flcn::MAILBOX0, GSP_PROCESSOR_SUSPENDED);
        m.regs.insert(GSP + flcn::HWCFG, 0x100);
        let transcfg_reg = GSP_GA100.fbif_base + 4 * 4;
        m.regs.insert(transcfg_reg, 0x55aa_0001);

        let mut dmem_desc = [0u8; RM_FLCN_BL_DMEM_DESC_BYTES];
        dmem_desc[RM_FLCN_BL_DMEM_DESC_CTX_DMA_OFF..RM_FLCN_BL_DMEM_DESC_CTX_DMA_OFF + 4]
            .copy_from_slice(&4u32.to_le_bytes());
        dmem_desc[0x24..0x28].copy_from_slice(&0xdead_beefu32.to_le_bytes());

        load_and_execute_generic_bootloader(
            &mut m,
            &c,
            &GENERIC_BL_TU102,
            &dmem_desc,
            flcn::ADDR_FBMEM,
            flcn::NV_MEMORY_UNCACHED,
            0x42,
        )
        .unwrap();

        // FBIF TRANSCFG was restored to its prior value after BL halted.
        assert_eq!(m.regs.get(&transcfg_reg), Some(&0x55aa_0001));
        // FALCON_OS was programmed during execute_core_resume.
        assert_eq!(m.regs.get(&(GSP + flcn::OS)), Some(&0x42));
        // SEC2 resumed GSP-RM once; GSP was reset twice (once for BL, once for resume).
        assert_eq!((m.gsp.resets, m.sec2.starts), (2, 1));
        // Verify BOOTVEC = 0xfd00 and MAILBOX0 = 0xfe were written before BL CPU start.
        let writes = m.control_writes();
        assert!(writes.contains(&(GSP + flcn::BOOTVEC, 0xfd00)));
        assert!(writes.contains(&(GSP + flcn::MAILBOX0, flcn::FLCN_ERR_BINARY_NOT_STARTED)));
        assert!(writes.contains(&(transcfg_reg, 0x55aa_0004)));
    }

    #[test]
    fn riscv_active_and_gfw_boot_reject_bus_drop_all_ones() {
        let mut m = Model::new();
        let gsp = GSP_GA100;
        m.regs
            .insert(gsp.riscv_base + flcn::RISCV_CORE_SWITCH_RISCV_STATUS, u32::MAX);
        assert_eq!(is_riscv_active(&mut m, &gsp), Err(NV_ERR_INVALID_READ));

        m.regs
            .insert(reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_PRIV_LEVEL_MASK, 1);
        m.regs
            .insert(reg::NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_0_GFW_BOOT, u32::MAX);
        assert_eq!(wait_for_gfw_boot_ok(&mut m, &gsp), Err(NV_ERR_INVALID_READ));
    }
}
