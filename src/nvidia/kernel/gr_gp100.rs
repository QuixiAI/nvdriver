//! GP100 PGRAPH (GR) engine bring-up: power geometry, the firmware register
//! list, FECS/GPCCS ucode load and boot, and the FECS mailbox protocol.
//!
//! Sequence ported from nouveau `gf100_gr_init` / `gf100_gr_init_ctxctl_ext`
//! with the GP100 function-table bodies resolved (gp100.c, gm200.c, gk104.c,
//! gf117.c, gf100.c in `drivers/gpu/drm/nouveau/nvkm/engine/gr`), so the
//! register order here matches the upstream driver that ships Pascal support.
//! The ucode images are the NVIDIA firmware files for gp100 (the same bytes
//! linux-firmware carries); GP100 FECS/GPCCS boot from a plain IMEM/DMEM
//! upload, so no boot loader or signature blob is needed (nouveau loads only
//! inst and data; bl and sig are used exclusively by the ACR path, which
//! GP100 does not have).
//!
//! One deviation, marked in place: `gf100_gr_wait_idle` consults the FIFO's
//! tracked context-switch state; here the GR slot of NV_PFIFO_ENGINE_STATUS
//! (0x2640, bit 31) stands in, which is the same condition on a GPU whose
//! engine state the driver itself owns.
/// NVIDIA gp100 GR firmware, unpacked from the .zst files of linux-firmware.
const FECS_INST: &[u8] = include_bytes!("ucode/gp100_gr/fecs_inst.bin");
const FECS_DATA: &[u8] = include_bytes!("ucode/gp100_gr/fecs_data.bin");
const GPCCS_INST: &[u8] = include_bytes!("ucode/gp100_gr/gpccs_inst.bin");
const GPCCS_DATA: &[u8] = include_bytes!("ucode/gp100_gr/gpccs_data.bin");
/// NV_PFIFO... the PGRAPH non-context register list: little-endian
/// (address, data) pairs, written in order (`gk20a_gr_av_to_init` pitch 1).
const SW_NONCTX: &[u8] = include_bytes!("ucode/gp100_gr/sw_nonctx.bin");

const FECS: u32 = 0x409000;
const GPCCS: u32 = 0x41a000;
/// FECS mailbox window and the request pair the GR code writes directly.
const FECS_MAILBOX0: u32 = 0x409800;
const FECS_MAILBOX1: u32 = 0x409804;
const FECS_MB_DATA: u32 = 0x409500;
const FECS_MB_MTHD: u32 = 0x409504;
/// FECS/GPCCS falcon control: 0x004 reset, 0x100 trigger (bit 6 halt status),
/// 0x10c FIFO block, 0x180/0x184/0x188 IMEM window, 0x1c0/0x1c4 DMEM window.
const FLCN_RESET: u32 = 0x004;
const FLCN_TRIGGER: u32 = 0x100;
const FLCN_IMEM_CTRL: u32 = 0x180;
const FLCN_IMEM_DATA: u32 = 0x184;
const FLCN_IMEM_TAG: u32 = 0x188;
const FLCN_DMEM_CTRL: u32 = 0x1c0;
const FLCN_DMEM_DATA: u32 = 0x1c4;

const GPC_UNIT: u32 = 0x500000;
const PPC_UNIT: u32 = 0x503000;
const TPC_UNIT: u32 = 0x504000;
const ROP_UNIT: u32 = 0x410000;
const GPC_BCAST: u32 = 0x418000;
const ENABLE: u32 = 0xc000_0000;
const MAX_GPC: usize = 8;
const MAX_TPC: usize = 8;

/// Failure codes of [`boot`], stashed into bring-up notes.
pub const E_DEAD: i32 = 1; // PMC_BOOT_0 is not an NVIDIA chip id
pub const E_SWEEP: i32 = 2; // floorsweep geometry out of range
pub const E_IDLE: i32 = 3; // PGRAPH never went idle
pub const E_BOOT: i32 = 5; // FECS mailbox 0 bit 0 never came up
pub const E_SIZE: i32 = 6; // a mailbox size discovery failed
pub const E_CTXSW: i32 = 7; // the FECS context-switch start method failed

/// Bounded loop count standing in for `nvkm_msec(..., 2000, ...)`. Each body
/// is one or a few PCIe BAR0 reads, so this is comfortably over two seconds
/// at Pascal read latency.
const WAIT: usize = 4_000_000;

/// Register I/O of the pinned device, implemented by the caller over its
/// locked BAR0 guard.
pub trait Io {
    fn rd(&mut self, reg: u32) -> u32;
    fn wr(&mut self, reg: u32, val: u32);
}

/// True when FECS is already running its ucode (a boot loader other than this
/// one, or an earlier boot, got there). Falcon control register bit 6 is the
/// halt status (`nvkm_falcon_v1_start` branches on it); a mailbox read says
/// nothing at rest. A dead or powered-down block reads `bad0xxxx`/`ffff` and
/// counts as not-alive (a boot attempt then fails its own alive wait).
#[allow(dead_code)]
pub fn fecs_alive(io: &mut impl Io) -> bool {
    let st = io.rd(FECS + FLCN_TRIGGER);
    st & (1 << 6) == 0 && (st & 0xffff_f000) != 0xbadf_0000 && st != 0xffff_ffff
}

#[derive(Clone, Copy, Debug)]
pub struct Sizes {
    pub main: u32,
    pub zcull: u32,
    pub pm: u32,
}

fn gpc(i: usize, r: u32) -> u32 {
    GPC_UNIT + (i as u32) * 0x8000 + r
}
fn tpc(g: usize, t: usize, r: u32) -> u32 {
    TPC_UNIT + (g as u32) * 0x8000 + (t as u32) * 0x800 + r
}
fn ppc(g: usize, p: usize, r: u32) -> u32 {
    PPC_UNIT + (g as u32) * 0x8000 + (p as u32) * 0x200 + r
}

fn mask(io: &mut impl Io, reg: u32, hi: u32, val: u32) {
    let old = io.rd(reg);
    io.wr(reg, (old & !hi) | (val & hi));
}

/// `nvkm_falcon_v1_load_imem`: 0x180 window at the start address with the
/// auto-increment bit, a 16-bit tag refreshed every 64 words, zero padding to
/// a 64-word block end.
fn load_imem(io: &mut impl Io, base: u32, data: &[u8]) {
    io.wr(base + FLCN_IMEM_CTRL, 1 << 24);
    let mut words = data.len() / 4;
    let rem = data.len() % 4;
    let mut tag: u32 = 0;
    for i in 0..words {
        if i & 0x3f == 0 {
            io.wr(base + FLCN_IMEM_TAG, tag);
            tag += 1;
        }
        let at = i * 4;
        let w = u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        io.wr(base + FLCN_IMEM_DATA, w);
    }
    if rem != 0 {
        if words & 0x3f == 0 {
            io.wr(base + FLCN_IMEM_TAG, tag);
        }
        let mut last = [0u8; 4];
        for k in 0..rem {
            last[k] = data[words * 4 + k];
        }
        io.wr(base + FLCN_IMEM_DATA, u32::from_le_bytes(last));
        words += 1;
    }
    while words & 0x3f != 0 {
        io.wr(base + FLCN_IMEM_DATA, 0);
        words += 1;
    }
}

/// `nvkm_falcon_v1_load_dmem`.
fn load_dmem(io: &mut impl Io, base: u32, data: &[u8]) {
    io.wr(base + FLCN_DMEM_CTRL, 1 << 24);
    let words = data.len() / 4;
    for i in 0..words {
        let at = i * 4;
        io.wr(
            base + FLCN_DMEM_DATA,
            u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]),
        );
    }
    let rem = data.len() % 4;
    if rem != 0 {
        let mut last = [0u8; 4];
        for k in 0..rem {
            last[k] = data[words * 4 + k];
        }
        io.wr(base + FLCN_DMEM_DATA, u32::from_le_bytes(last));
    }
}

/// `nvkm_falcon_v1_start`: an externally halted falcon takes the aperture
/// trigger, a running one the plain trigger.
/// `gm200_flcn_fw_boot`: write the boot vector (0x104), start (0x100 bit1),
/// then wait for the boot-complete interrupt status (0x100 bit4) BEFORE
/// talking to the firmware. Measured 2026-12-03 on the tower: the v1-style
/// bare trigger never sets this bit after RM teardown; the 0x104 protocol
/// raises it (FECS 409100 -> 0x12) - the falcon really executes the pushed
/// IMEM with this sequence.
fn falcon_fw_boot(io: &mut impl Io, base: u32) {
    io.wr(base + 0x104, 0);
    io.wr(base + FLCN_TRIGGER, 2);
    for _ in 0..WAIT {
        if io.rd(base + FLCN_TRIGGER) & 0x10 != 0 {
            break;
        }
    }
    // CLEAR the boot-complete interrupt (`gm200_flcn_fw_boot`'s irqsclr).
    // DECISIVE 2026-12-03: with the boot irq left pending, FECS never
    // writes its mailbox (MB0=0 forever); cleared, MB0 goes 1 and the full
    // mailbox protocol answers (MAIN CTX SIZE 0x0b0f00).
    io.wr(base + 0x004, 0xffff_ffff);
}

/// `gf100_gr_wait_idle` with the GR engine-status bit as the context-switch
/// stand-in (see the module header).
fn wait_idle(io: &mut impl Io) -> Result<(), i32> {
    for _ in 0..WAIT {
        io.rd(0x400700); // keep 0x2640 fresh
        let enabled = io.rd(0x200) & 0x1000 != 0;
        let busy = io.rd(0x40060c) & 1 != 0;
        let ctxsw = io.rd(0x2640) & (1 << 31) != 0;
        if !enabled || (!busy && !ctxsw) {
            return Ok(());
        }
    }
    Err(E_IDLE)
}

/// `gf100_gr_fecs_reset` plus the FECS power-mode toggles of
/// `gf100_grctx_generate`. After the stock driver hands over, 0x409614 reads
/// 0x8000_0f70 (halt/code/iram resets in a state the falcon never starts
/// from); without this sequence the started falcon never reaches its
/// mailbox-ready loop.
fn fecs_reset(io: &mut impl Io) {
    // NV_PGRAPH_FE_PWR_MODE_FORCE_ON
    io.wr(0x404170, 0x12);
    for _ in 0..10_000 {
        if io.rd(0x404170) & 0x10 == 0 {
            break;
        }
    }
    io.wr(0x409614, 0x70);
    for _ in 0..20_000 {
        core::hint::spin_loop();
    }
    let held = io.rd(0x409614);
    io.wr(0x409614, held | 0x700);
    for _ in 0..20_000 {
        core::hint::spin_loop();
    }
    io.rd(0x409614);
    // NV_PGRAPH_FE_PWR_MODE_AUTO (nouveau waits out the poll here too)
    io.wr(0x404170, 0x10);
    for _ in 0..10_000 {
        if io.rd(0x404170) & 0x10 == 0 {
            break;
        }
    }
}

/// `gf100_gr_fecs_ctrl_ctxsw`: mailbox request, answer in mailbox 4.
fn ctrl_ctxsw(io: &mut impl Io, mthd: u32) -> Result<(), i32> {
    io.wr(FECS_MAILBOX1, 0xffff_ffff);
    io.wr(FECS_MAILBOX0, 0);
    io.wr(FECS_MB_DATA, 0xffff_ffff);
    io.wr(FECS_MB_MTHD, mthd);
    for _ in 0..WAIT {
        let stat = io.rd(FECS_MAILBOX1);
        if stat == 2 {
            return Err(E_CTXSW);
        }
        if stat == 1 {
            return Ok(());
        }
    }
    Err(E_CTXSW)
}

/// One size discovery: mailbox 0 clear, data 0, method m, answer in mailbox 0.
fn discover(io: &mut impl Io, mthd: u32) -> Result<u32, i32> {
    io.wr(FECS_MAILBOX0, 0);
    io.wr(FECS_MB_DATA, 0);
    io.wr(FECS_MB_MTHD, mthd);
    for _ in 0..WAIT {
        let v = io.rd(FECS_MAILBOX0);
        if v != 0 {
            return Ok(v);
        }
    }
    Err(E_SIZE)
}

/// The whole PGRAPH bring-up: floorsweep, the GP100 init register sequence,
/// the sw_nonctx list, ucode load and boot, and the three mailbox size
/// discoveries. Assumes a quiesced GPU (no channels yet); never touches a
/// falcon whose mailbox is already up (call [`fecs_alive`] first).
pub fn boot(io: &mut impl Io, mut stage: impl FnMut(u32)) -> Result<Sizes, i32> {
    // NV_PMC_ENABLE bit 12 (PGRAPH self-cycle) must be set; the register guard's
    // offset 0 is not the BAR0 boot id, so this doubles as the alive test.
    stage(0x00);
    // NV_PMC_ENABLE bit 12 gates PGRAPH: every GR register reads `badf1200`
    // until it is set (the cold-GPU default here is clear). Set, then verify
    // the block answers; a dead bus answers 0xffff_ffff and floorsweep fails.
    let pmc_en = io.rd(0x200);
    io.wr(0x200, pmc_en | (1 << 12));
    stage(0x10);

    // Floorsweep (`gf100_gr_oneinit`), GP100 table: ppc_nr = 2.
    let mut tpc_nr = [0usize; MAX_GPC];
    let mut ppc_mask = [0u32; MAX_GPC];
    let mut tpc_total = 0usize;
    let mut tpc_max = 0usize;
    let gpc_nr = (io.rd(0x409604) & 0x1f) as usize;
    if gpc_nr == 0 || gpc_nr > MAX_GPC {
        return Err(E_SWEEP);
    }
    for g in 0..gpc_nr {
        let n = (io.rd(gpc(g, 0x2608)) & 0xf) as usize;
        if n > MAX_TPC {
            return Err(E_SWEEP);
        }
        tpc_nr[g] = n;
        tpc_max = tpc_max.max(n);
        tpc_total += n;
        for p in 0..2 {
            if io.rd(gpc(g, 0x0c30 + p * 4)) != 0 {
                ppc_mask[g] |= 1 << p;
            }
        }
    }
    let rop_nr = (io.rd(0x12006c) & 0xf).min(16) as usize;
    if tpc_total == 0 || tpc_total > MAX_GPC * MAX_TPC {
        return Err(E_SWEEP);
    }
    stage(0x20);

    // Tile map (`gm200_gr_oneinit_tiles` falls through to the generic
    // `gf100_gr_oneinit_tiles` for P100's 6 GPC / 30 TPC part).
    let mut screen_tile_row_offset: u32 = 3;
    match tpc_total {
        15 => screen_tile_row_offset = 6,
        14 => screen_tile_row_offset = 5,
        13 => screen_tile_row_offset = 2,
        11 => screen_tile_row_offset = 7,
        10 => screen_tile_row_offset = 6,
        7 | 5 => screen_tile_row_offset = 1,
        3 => screen_tile_row_offset = 2,
        2 | 1 => screen_tile_row_offset = 1,
        _ => {
            const PRIMES: [u32; 17] = [3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61];
            for p in PRIMES {
                if tpc_total as u32 % p != 0 {
                    screen_tile_row_offset = p;
                    break;
                }
            }
        }
    }
    let mut gpc_map: [usize; MAX_GPC] = [0; MAX_GPC];
    for (i, m) in gpc_map.iter_mut().enumerate().take(gpc_nr) {
        *m = i;
    }
    loop {
        let mut sorted = true;
        for i in 0..gpc_nr - 1 {
            if tpc_nr[gpc_map[i + 1]] > tpc_nr[gpc_map[i]] {
                gpc_map.swap(i, i + 1);
                sorted = false;
            }
        }
        if sorted {
            break;
        }
    }
    let mut mul_factor = (gpc_nr * tpc_max) as u32;
    mul_factor = if mul_factor & 1 != 0 { 2 } else { 1 };
    let comm_denom = (gpc_nr * tpc_max) as u32 * mul_factor;
    let mut tile = [0u8; MAX_GPC * MAX_TPC];
    let mut tile_nr = 0usize;
    {
        let mut init_frac = [0i64; MAX_GPC];
        let mut run_err = [0i64; MAX_GPC];
        for i in 0..gpc_nr {
            init_frac[i] = (tpc_nr[gpc_map[i]] * gpc_nr) as i64 * mul_factor as i64;
            let init_err = (i * tpc_max) as i64 * mul_factor as i64 - comm_denom as i64 / 2;
            run_err[i] = init_frac[i] + init_err;
        }
        while tile_nr < tpc_total {
            for j in 0..gpc_nr {
                if run_err[j] * 2 >= comm_denom as i64 {
                    tile[tile_nr] = gpc_map[j] as u8;
                    tile_nr += 1;
                    run_err[j] += init_frac[j] - comm_denom as i64;
                } else {
                    run_err[j] += init_frac[j];
                }
            }
        }
    }

    // `gf100_gr_init` with the gp100 function bodies resolved.
    mask(io, 0x400500, 0x0001_0001, 0);

    // init_gpc_mmu (gm200_gr_init_gpc_mmu)
    let mmu0 = io.rd(0x100c80);
    let mmu1 = io.rd(0x100cc8);
    let mmu2 = io.rd(0x100ccc);
    let mmu3 = io.rd(0x100cc4);
    io.wr(0x418880, mmu0 & 0xf000_1fff);
    io.wr(0x418890, 0);
    io.wr(0x418894, 0);
    io.wr(0x4188b4, mmu1);
    io.wr(0x4188b8, mmu2);
    io.wr(0x4188b0, mmu3);

    // gf100_gr_mmio(gr->sw_nonctx): plain (addr, data) pairs
    stage(0x30);
    let pairs = SW_NONCTX.len() / 8;
    for i in 0..pairs {
        let at = i * 8;
        let addr = u32::from_le_bytes([
            SW_NONCTX[at],
            SW_NONCTX[at + 1],
            SW_NONCTX[at + 2],
            SW_NONCTX[at + 3],
        ]);
        let value = u32::from_le_bytes([
            SW_NONCTX[at + 4],
            SW_NONCTX[at + 5],
            SW_NONCTX[at + 6],
            SW_NONCTX[at + 7],
        ]);
        io.wr(addr, value);
    }

    stage(0x40);
    wait_idle(io)?;
    stage(0x50);

    // init_vsc_stream_master (gk104): GPC_UNIT(0, 0x3018) — the unit base of
    // the macrocell is PPC_UNIT(0,0,0x18), exactly what upstream writes.
    io.wr(gpc(0, 0x3018), 1);
    debug_assert_eq!(gpc(0, 0x3018), ppc(0, 0, 0x18));

    // init_zcull (gf117_gr_init_zcull)
    let magicgpc918 = (0x0080_0000u32 + tpc_total as u32 - 1) / tpc_total as u32;
    // func->gpc_nr * func->tpc_nr from the gp100 function table (not the fuses):
    let tile_nr_fn = 6 * 5;
    let mut bank = [0u8; MAX_GPC];
    let mut i = 0usize;
    while i < tile_nr_fn {
        let mut data = 0u32;
        let mut j = 0usize;
        while j < 8 && i + j < tpc_total {
            let b = tile[i + j] as usize;
            data |= (bank[b] as u32) << (j * 4);
            bank[b] += 1;
            j += 1;
        }
        io.wr(GPC_BCAST + 0x0980 + (i as u32 / 8) * 4, data);
        i += 8;
    }
    for g in 0..gpc_nr {
        io.wr(gpc(g, 0x0914), (screen_tile_row_offset << 8) | tpc_nr[g] as u32);
        io.wr(gpc(g, 0x0910), 0x0004_0000 | magicgpc918);
    }

    // init_num_active_ltcs (gm200)
    let ltc0 = io.rd(0x100800);
    let ltc1 = io.rd(0x100804);
    io.wr(GPC_BCAST + 0x08ac, ltc0);
    io.wr(GPC_BCAST + 0x033c, ltc1);

    // init_rop_active_fbps (gp100)
    let fbp = io.rd(0x12006c) & 0xf;
    mask(io, 0x408850, 0xf, fbp);
    mask(io, 0x408958, 0xf, fbp);

    io.wr(0x400500, 0x0001_0001);
    io.wr(0x400100, 0xffff_ffff);
    io.wr(0x40013c, 0xffff_ffff);
    io.wr(0x400124, 2);

    // init_fecs_exceptions (gp100)
    io.wr(0x409c24, 0x000e_0002);

    // init_ds_hww_esr_2 (gm200)
    io.wr(0x405848, ENABLE);
    mask(io, 0x40584c, 1, 1);

    io.wr(0x404000, ENABLE);
    io.wr(0x404600, ENABLE);
    io.wr(0x408030, ENABLE);
    io.wr(0x406018, ENABLE);
    io.wr(0x404490, ENABLE);

    // init_sked_hww_esr (gk104)
    io.wr(0x407020, 0x4000_0000);

    io.wr(0x405840, ENABLE);
    io.wr(0x405844, 0x00ff_ffff);

    // init_419cc0 (gf100)
    mask(io, 0x419cc0, 8, 8);
    for g in 0..gpc_nr {
        for t in 0..tpc_nr[g] {
            io.wr(tpc(g, t, 0x48c), ENABLE);
        }
    }

    // init_419c9c (gp100)
    mask(io, 0x419c9c, 0x0001_0000, 0x0001_0000);
    mask(io, 0x419c9c, 0x0002_0000, 0x0002_0000);

    // init_ppc_exceptions (gk104)
    for g in 0..gpc_nr {
        for p in 0..2 {
            if ppc_mask[g] & (1 << p) != 0 {
                io.wr(ppc(g, p, 0x038), ENABLE);
            }
        }
    }

    for g in 0..gpc_nr {
        io.wr(gpc(g, 0x0420), ENABLE);
        io.wr(gpc(g, 0x0900), ENABLE);
        io.wr(gpc(g, 0x1028), ENABLE);
        io.wr(gpc(g, 0x0824), ENABLE);
        for t in 0..tpc_nr[g] {
            io.wr(tpc(g, t, 0x508), 0xffff_ffff);
            io.wr(tpc(g, t, 0x50c), 0xffff_ffff);
            io.wr(tpc(g, t, 0x224), ENABLE); // init_tex_hww_esr (gf100)
            io.wr(tpc(g, t, 0x084), ENABLE);
            io.wr(tpc(g, t, 0x430), ENABLE); // init_504430 (gm107)
            // init_shader_exceptions (gp100)
            io.wr(tpc(g, t, 0x644), 0x00df_fffe);
            io.wr(tpc(g, t, 0x64c), 0x0000_0105);
        }
        io.wr(gpc(g, 0x2c90), 0xffff_ffff);
        io.wr(gpc(g, 0x2c94), 0xffff_ffff);
    }

    // init_rop_exceptions (gf100)
    for r in 0..rop_nr {
        let base = ROP_UNIT + r as u32 * 0x400;
        io.wr(base + 0x144, 0x4000_0000);
        io.wr(base + 0x070, 0x4000_0000);
        io.wr(base + 0x204, 0xffff_ffff);
        io.wr(base + 0x208, 0xffff_ffff);
    }

    io.wr(0x400108, 0xffff_ffff);
    io.wr(0x400138, 0xffff_ffff);
    io.wr(0x400118, 0xffff_ffff);
    io.wr(0x400130, 0xffff_ffff);
    io.wr(0x40011c, 0xffff_ffff); // init_exception2 (gf100)
    io.wr(0x400134, 0xffff_ffff);

    // gf100_gr_zbc_init with all zbc values zero (gp100 clear_* only mask
    // the format fields to zero then).
    for z in 0..4 {
        mask(io, 0x418100 + (z / 4) * 4, 0x7f << ((z % 4) * 7), 0);
        mask(io, 0x41814c + (z / 4) * 4, 0x7f << ((z % 4) * 7), 0);
    }

    stage(0x60);
    // GP107 NvGrResetWar self-cycle REMOVED (2026-12-03): the userspace
    // sequence that reaches MB0=1 does exactly the steps below and nothing
    // more; every attempt that kept this pulse (v2 module, v2 userspace)
    // left the falcons silent. The W/A is GP107/GP108 silicon, not GP100.
    stage(0x61);
    fecs_reset(io);
    // `gm200_flcn_reset_wait_mem_scrubbing`: releasing the falcon reset
    // clears IMEM/DMEM and starts a hardware scrub; code pushed while the
    // scrubber is active (status bits [2:1] of the falcon 0x10c) gets
    // destroyed - which is exactly the silent-falcon symptom seen here.
    // `gm200_flcn_disable` then `gm200_flcn_enable` (the RM-side protocol
    // the stock driver uses for these falcons): reset disable, irq clear,
    // scrub wait, reset REQUEST (0x048 bit0) until the HALT status bit
    // answers, chip id handoff, scrub wait again. v3 userspace run measured
    // 2026-12-03: only this sequence gets FECS to run the pushed code.
    for base in [GPCCS, FECS] {
        mask(io, base + 0x048, 3, 0);
        io.wr(base + 0x014, 0xffff_ffff);
        for _ in 0..WAIT {
            if io.rd(base + 0x10c) & 6 == 0 {
                break;
            }
        }
        mask(io, base + 0x048, 3, 1);
        for _ in 0..WAIT {
            if io.rd(base + FLCN_TRIGGER) & 0x10 != 0 {
                break;
            }
        }
        // `gm200_flcn_enable`: hand the chip id to the falcon (fuc code
        // switches on it during its own bring-up).
        let boot0 = io.rd(0);
        io.wr(base + 0x084, boot0);
        for _ in 0..WAIT {
            if io.rd(base + 0x10c) & 6 == 0 {
                break;
            }
        }
    }
    stage(0x65);
    // `gf100_gr_init_ctxctl_ext`: mc_unk260(0), load both falcons, mc_unk260(1).
    io.wr(0x260, 0);

    load_dmem(io, GPCCS, GPCCS_DATA);
    load_imem(io, GPCCS, GPCCS_INST);
    load_dmem(io, FECS, FECS_DATA);
    load_imem(io, FECS, FECS_INST);

    io.wr(0x260, 1);

    io.wr(FECS_MAILBOX0, 0);
    io.wr(GPCCS + FLCN_RESET, 0); // reset hold off, as the falcon ctor leaves it
    io.wr(FECS + FLCN_RESET, 0);
    io.wr(GPCCS + 0x10c, 0); // BLOCK_ON_FIFO off
    io.wr(FECS + 0x10c, 0);

    io.wr(FECS + 0x040, 0xcafe_beef);
    io.wr(GPCCS + 0x040, 0xcafe_beef);
    stage(0x70);
    falcon_fw_boot(io, GPCCS);
    falcon_fw_boot(io, FECS);

    let mut alive = false;
    for _ in 0..WAIT {
        if io.rd(FECS_MAILBOX0) & 1 != 0 {
            alive = true;
            break;
        }
    }
    stage(if alive { 0x80 } else { 0x8f });
    if !alive {
        return Err(E_BOOT);
    }

    // gf100_gr_fecs_set_watchdog_timeout(gr, 0x7fffffff)
    io.wr(FECS_MAILBOX0, 0);
    io.wr(FECS_MB_DATA, 0x7fff_ffff);
    io.wr(FECS_MB_MTHD, 0x21);

    stage(0x90);
    let main = discover(io, 0x10)?;
    let zcull = discover(io, 0x16)?;
    let pm = discover(io, 0x25)?;

    stage(0xa0);
    // The upstream engine resume path starts FECS context switching with
    // method 0x39 (`gf100_gr_fecs_start_ctxsw`) before channels run.
    ctrl_ctxsw(io, 0x39)?;

    stage(0xb0);
    Ok(Sizes { main, zcull, pm })
}

/// The minimal falcon bring-up: exactly the userspace recipe measured to
/// boot FECS to MB0=1 + mailbox answers on this card (grboot3c-user.py,
/// 2026-12-03). It writes NO GR engine registers, so unlike `boot()` it is
/// insensitive to a GR that is powered/busy from a previous driver's
/// teardown state - which is the only state an adopted (hot takeover)
/// adapter ever has. Full GR engine programming (`boot()`) stays on the
/// cold path, where the engine is verifiably idle.
pub fn boot_minimal(io: &mut impl Io, mut stage: impl FnMut(u32)) -> Result<(), i32> {
    stage(0x00);
    let pmc_en = io.rd(0x200);
    io.wr(0x200, pmc_en | (1 << 12));
    stage(0x05);
    let mut powered = false;
    for _ in 0..6 {
        io.wr(0x404170, 0x12);
        for _ in 0..20_000 {
            core::hint::spin_loop();
        }
        io.wr(0x404170, 0x10);
        for _ in 0..20_000 {
            core::hint::spin_loop();
        }
        let fs = io.rd(0x409604);
        if fs != 0 && fs != 0xbadf_1200 {
            powered = true;
            break;
        }
    }
    if !powered {
        return Err(-19);
    }
    stage(0x10);
    io.wr(0x409614, 0x70);
    for _ in 0..20_000 {
        core::hint::spin_loop();
    }
    let rctl = io.rd(0x409614);
    io.wr(0x409614, rctl | 0x700);
    for _ in 0..20_000 {
        core::hint::spin_loop();
    }
    stage(0x15);
    for base in [GPCCS, FECS] {
        mask(io, base + 0x048, 3, 0);
        io.wr(base + 0x014, 0xffff_ffff);
        for _ in 0..WAIT {
            if io.rd(base + 0x10c) & 6 == 0 {
                break;
            }
        }
        mask(io, base + 0x048, 3, 1);
        for _ in 0..WAIT {
            if io.rd(base + FLCN_TRIGGER) & 0x10 != 0 {
                break;
            }
        }
        let boot0 = io.rd(0);
        io.wr(base + 0x084, boot0);
        for _ in 0..WAIT {
            if io.rd(base + 0x10c) & 6 == 0 {
                break;
            }
        }
    }
    stage(0x20);
    io.wr(0x260, 0);
    load_dmem(io, GPCCS, GPCCS_DATA);
    load_imem(io, GPCCS, GPCCS_INST);
    load_dmem(io, FECS, FECS_DATA);
    load_imem(io, FECS, FECS_INST);
    io.wr(0x260, 1);
    stage(0x30);
    io.wr(FECS + 0x040, 0xcafe_beef);
    io.wr(GPCCS + 0x040, 0xcafe_beef);
    falcon_fw_boot(io, GPCCS);
    falcon_fw_boot(io, FECS);
    stage(0x40);
    for _ in 0..WAIT {
        if io.rd(FECS_MAILBOX0) & 1 != 0 {
            stage(0x50);
            return Ok(());
        }
    }
    Err(-5)
}
