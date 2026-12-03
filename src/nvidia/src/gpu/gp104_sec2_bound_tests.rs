use super::*;
extern crate std;
use crate::mmu::vram::Range;
use std::vec::Vec;

pub(in crate::gpu) struct ReplayRegs {
    instance: u32,
    started: bool,
    pending: bool,
    bad_mailbox: bool,
    writes: Vec<(u32, u32)>,
}

impl ReplayRegs {
    pub(in crate::gpu) fn new(layout: Layout) -> Self {
        Self {
            instance: layout.instance_word(),
            started: false,
            pending: false,
            bad_mailbox: false,
            writes: Vec::new(),
        }
    }

    pub(in crate::gpu) fn started(&self) -> bool {
        self.started
    }
}

impl RegisterIo for ReplayRegs {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        Ok(match offset - acr_load::SEC2_BASE {
            INSTANCE => self.instance,
            HWCFG => 0x2042_0100,
            DMEM_BOUNDARY => 1,
            flcn::CPUCTL => flcn::CPUCTL_HALTED,
            flcn::MAILBOX0 if self.started && self.pending => MAILBOX_PENDING,
            flcn::MAILBOX0 if self.started && self.bad_mailbox => 0x1d,
            flcn::MAILBOX0 | MAILBOX1 => 0,
            other => panic!("unexpected register {other:#x}"),
        })
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.writes.push((offset, value));
        if offset == acr_load::SEC2_BASE + flcn::CPUCTL {
            assert_eq!(value, flcn::CPUCTL_STARTCPU);
            self.started = true;
        }
        Ok(())
    }
}

fn range(start: u64, bytes: u64) -> Range {
    Range {
        start,
        end: start + bytes,
    }
}

fn fixture() -> PreparedHs<'static> {
    let mut metadata = [0; 16];
    put(&mut metadata, 0, 3);
    put(&mut metadata, 12, 256);
    PreparedHs {
        layout: Layout {
            wpr: range(0x1_fcd0_0000, 0xe0000),
            shadow: range(0x1_fce0_0000, 0xe0000),
            hs_image: range(0x1_fcf0_0000, 0x4300),
            sec2_tables: range(0x1_fcf1_0000, 0x6000),
            sec2_instance: 0x1_fcf1_5000,
        },
        image: &[],
        descriptor: [0; 0x54],
        bootloader: &[0x42; 256],
        metadata,
    }
}

#[test]
fn gp104_bound_leaf_matches_archive_start_and_requires_same_instance() {
    let firmware = fixture();
    let mut regs = ReplayRegs::new(firmware.layout);
    regs.instance ^= 1;
    assert_eq!(run_bound(&mut regs, &firmware, || true), Err(Error::Layout));
    assert!(regs.writes.is_empty());

    let mut regs = ReplayRegs::new(firmware.layout);
    assert_eq!(run_bound(&mut regs, &firmware, || true), Ok(NvStatus::OK));
    let base = acr_load::SEC2_BASE;
    assert_eq!(regs.writes[0], (base + flcn::DMEMC, 0x0100_0000));
    assert_eq!(regs.writes[22], (base + 0x180, 0x0100_ff00));
    assert_eq!(regs.writes[23], (base + 0x188, 3));
    assert_eq!(
        &regs.writes[regs.writes.len() - 3..],
        &[
            (base + flcn::MAILBOX0, 0xfe),
            (base + flcn::BOOTVEC, 0x300),
            (base + flcn::CPUCTL, flcn::CPUCTL_STARTCPU),
        ]
    );
}

#[test]
fn gp104_bound_leaf_rejects_pending_and_unload_mailbox_as_load_success() {
    let firmware = fixture();
    let mut regs = ReplayRegs::new(firmware.layout);
    regs.pending = true;
    assert_eq!(run_bound(&mut regs, &firmware, || false), Ok(flcn::TIMEOUT));
    assert!(regs.started());

    let mut regs = ReplayRegs::new(firmware.layout);
    regs.bad_mailbox = true;
    assert_eq!(
        run_bound(&mut regs, &firmware, || true),
        Ok(acr_load::GENERIC)
    );
}
