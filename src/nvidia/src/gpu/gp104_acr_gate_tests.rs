//! GP104 acceptance cases, including the published SEC2/WPR capture.
extern crate std;

use super::*;
use std::{boxed::Box, vec};

const PUBLISHED_WPR: [u32; 4] = [0x01fc_d002, 0x01fc_dc03, 0x1fff_fe04, 0x0000_0005];
const DISABLED: [u32; 4] = [0x1fff_fe02, 0x0000_0003, 0x1fff_fe04, 0x0000_0005];
const DETACHED: Sec2 = Sec2 {
    cpuctl: SEC2_HALTED,
    mailbox0: 0,
    mailbox1: 0,
    instance: 0,
    context_state: 0,
};

struct Model {
    owner: u64,
    scratch: Range,
    memory: Box<[u32]>,
    admitted: Admission,
    layout: Layout,
    load_status: Result<u32, i32>,
    retire_status: Result<(), i32>,
    before_sec2: Sec2,
    after_sec2: Sec2,
    retired_sec2: Sec2,
    before_wpr: [u32; 4],
    loaded_wpr: [u32; 4],
    retired_wpr: [u32; 4],
    wpr_reads: usize,
    unstable_wpr_read: Option<usize>,
    load_calls: usize,
    retire_calls: usize,
    detach_calls: usize,
    restore_calls: usize,
    fail_detach_call: Option<usize>,
    corrupt_restore: bool,
    lose_owner_during_retire: bool,
    lose_owner_on_detach: bool,
    lose_owner_on_wpr_read: Option<usize>,
    lose_reservation_during_retire: bool,
}

impl Model {
    fn new(plan: Plan, layout: Layout) -> Self {
        let scratch = Range {
            start: layout.wpr.start,
            end: layout.sec2_tables.end,
        };
        Self {
            owner: 17,
            scratch,
            memory: vec![0x1234_abcd; ((scratch.end - scratch.start) / 4) as usize]
                .into_boxed_slice(),
            admitted: Admission {
                boot0: BOOT0,
                post: POST,
                cstatus: CSTATUS,
                bounds: plan.expected_bounds(),
            },
            layout,
            load_status: Ok(0),
            retire_status: Ok(()),
            before_sec2: DETACHED,
            after_sec2: Sec2 {
                instance: layout.instance_word(),
                ..DETACHED
            },
            retired_sec2: DETACHED,
            before_wpr: DISABLED,
            loaded_wpr: wpr_enabled(layout.wpr),
            retired_wpr: DISABLED,
            wpr_reads: 0,
            unstable_wpr_read: None,
            load_calls: 0,
            retire_calls: 0,
            detach_calls: 0,
            restore_calls: 0,
            fail_detach_call: None,
            corrupt_restore: false,
            lose_owner_during_retire: false,
            lose_owner_on_detach: false,
            lose_owner_on_wpr_read: None,
            lose_reservation_during_retire: false,
        }
    }

    fn staged(&mut self) -> Scratch<u64, Box<[u32]>> {
        let snapshot = vec![0; self.memory.len()].into_boxed_slice();
        let image = vec![0xa55a_a55a; self.memory.len()];
        let mut scratch = Scratch::capture(self.scratch.start, self.owner, self, snapshot).unwrap();
        scratch.stage(self, &image).unwrap();
        scratch
    }
}

impl ScratchIo<u64> for Model {
    fn matches_owner(&self, owner: &u64) -> bool {
        self.owner == *owner
    }

    fn read_word(&mut self, address: u64) -> Result<u32, i32> {
        Ok(self.memory[((address - self.scratch.start) / 4) as usize])
    }

    fn write_words(&mut self, address: u64, words: &[u32]) -> Result<(), i32> {
        let offset = ((address - self.scratch.start) / 4) as usize;
        self.memory[offset..offset + words.len()].copy_from_slice(words);
        if self.retire_calls != 0 {
            self.restore_calls += 1;
            if self.corrupt_restore {
                self.memory[offset] ^= 1;
            }
        }
        Ok(())
    }

    fn verify_detached(&mut self) -> Result<(), i32> {
        self.detach_calls += 1;
        if self.lose_owner_on_detach {
            self.owner += 1;
        }
        if self.fail_detach_call == Some(self.detach_calls) {
            return Err(-16);
        }
        Ok(())
    }
}

impl AcrIo<u64> for Model {
    fn admission(&mut self, reservation: Range) -> Result<Admission, i32> {
        assert!(inside(self.scratch, reservation));
        Ok(self.admitted)
    }

    fn sec2(&mut self) -> Result<Sec2, i32> {
        Ok(if self.retire_calls != 0 {
            self.retired_sec2
        } else if self.load_calls != 0 {
            self.after_sec2
        } else {
            self.before_sec2
        })
    }

    fn wpr(&mut self) -> Result<[u32; 4], i32> {
        self.wpr_reads += 1;
        if self.lose_owner_on_wpr_read == Some(self.wpr_reads) {
            self.owner += 1;
        }
        let mut sample = if self.retire_calls != 0 {
            self.retired_wpr
        } else if self.load_calls != 0 {
            self.loaded_wpr
        } else {
            self.before_wpr
        };
        if self.unstable_wpr_read == Some(self.wpr_reads) {
            sample[1] ^= 0x200;
        }
        Ok(sample)
    }

    fn load_signed_sec2(&mut self, layout: Layout) -> Result<u32, i32> {
        assert_eq!(layout, self.layout);
        self.load_calls += 1;
        self.load_status
    }

    fn retire_signed(&mut self, layout: Layout) -> Result<(), i32> {
        assert_eq!(layout, self.layout);
        self.retire_calls += 1;
        if self.lose_owner_during_retire {
            self.owner += 1;
        }
        if self.lose_reservation_during_retire {
            self.admitted.bounds.rm_video_last = self.scratch.start;
        }
        self.retire_status
    }
}

fn wpr_enabled(wpr: Range) -> [u32; 4] {
    [
        ((wpr.start >> 12) as u32) << 4 | 2,
        (((wpr.end - WPR_GRANULE) >> 12) as u32) << 4 | 3,
        DISABLED[2],
        DISABLED[3],
    ]
}

fn range(start: u64, bytes: u64) -> Range {
    Range {
        start,
        end: start + bytes,
    }
}

fn plan() -> Plan {
    Plan::from_snapshot(
        super::super::gp104_top_reservation::TARGET_PCI_ID,
        BOOT0,
        CSTATUS,
        0,
        16,
        DISABLED,
    )
    .unwrap()
}

fn fixture() -> (Plan, Model) {
    let plan = plan();
    let base = plan.scratch().start;
    let layout = Layout {
        wpr: range(base, WPR_GRANULE),
        shadow: range(base + WPR_GRANULE, WPR_GRANULE),
        hs_image: range(base + 2 * WPR_GRANULE, PAGE),
        sec2_tables: range(base + 2 * WPR_GRANULE + PAGE, 6 * PAGE),
        sec2_instance: base + 2 * WPR_GRANULE + 6 * PAGE,
    };
    (plan, Model::new(plan, layout))
}

fn failure(plan: Plan, model: &mut Model, stage: Stage) -> Cause {
    let mut scratch = model.staged();
    let cause = accept_and_retire(&mut scratch, plan, model.layout, model).unwrap_err();
    assert_eq!(cause.stage, stage);
    assert_eq!(scratch.phase(), Phase::Quarantined);
    let load_calls = model.load_calls;
    assert_eq!(
        accept_and_retire(&mut scratch, plan, model.layout, model),
        Err(Stage::Admission.fail(Cause::ScratchPhase(Phase::Quarantined)))
    );
    assert_eq!(model.load_calls, load_calls);
    cause.cause
}

#[test]
fn gp104_gate_restores_owned_scratch_after_verified_retirement() {
    let (plan, mut model) = fixture();
    let mut scratch = model.staged();
    assert_eq!(
        accept_and_retire(&mut scratch, plan, model.layout, &mut model),
        Ok(())
    );
    assert_eq!(scratch.phase(), Phase::Restored);
    assert_eq!(
        (
            model.load_calls,
            model.retire_calls,
            model.detach_calls,
            model.restore_calls
        ),
        (1, 1, 2, 1)
    );
    assert!(model.memory.iter().all(|&word| word == 0x1234_abcd));
}

#[test]
fn gp104_published_capture_is_positive_for_load_only() {
    // Primary, shadow, HS and tables derive from notes a1..a6 and d2.
    let plan = plan();
    let layout = Layout {
        wpr: range(0x1_fcd0_0000, 0xe0000),
        shadow: range(0x1_fce0_0000, 0xe0000),
        hs_image: range(0x1_fcf0_0000, 0x4300),
        sec2_tables: range(0x1_fcf1_0000, 0x6000),
        sec2_instance: 0x1_fcf1_5000,
    };
    assert_eq!(wpr_enabled(layout.wpr), PUBLISHED_WPR);
    assert_eq!(layout.instance_word(), 0x401f_cf15);
    let mut model = Model::new(plan, layout);
    model.loaded_wpr = PUBLISHED_WPR;
    // The historic capture retained the WPR payload. An identical
    // post-retirement sample, even with OK transport, cannot release it.
    model.retired_wpr = PUBLISHED_WPR;
    assert_eq!(
        failure(plan, &mut model, Stage::WprAfterRetirement),
        Cause::WprProtection
    );
    assert_eq!(
        (model.load_calls, model.retire_calls, model.restore_calls),
        (1, 1, 0)
    );
}

#[test]
fn gp104_gate_checks_live_issuer_limits_and_layout_before_launch() {
    let (plan, mut model) = fixture();
    model.admitted.bounds.uvm_max_address = plan.scratch().start;
    assert_eq!(failure(plan, &mut model, Stage::Admission), Cause::Bounds);
    assert_eq!(model.load_calls, 0);

    let (plan, mut model) = fixture();
    model.layout.hs_image = model.layout.wpr;
    assert_eq!(failure(plan, &mut model, Stage::Admission), Cause::Bounds);
    assert_eq!(model.load_calls, 0);
}

#[test]
fn gp104_gate_cannot_use_another_owner_or_lost_owner() {
    let (plan, mut model) = fixture();
    let mut scratch = model.staged();
    model.owner += 1;
    assert_eq!(
        accept_and_retire(&mut scratch, plan, model.layout, &mut model),
        Err(Stage::Admission.fail(Cause::WrongOwner))
    );
    assert_eq!(model.load_calls, 0);

    let (plan, mut model) = fixture();
    model.lose_owner_during_retire = true;
    assert_eq!(
        failure(plan, &mut model, Stage::WprAfterRetirement),
        Cause::WrongOwner
    );
    assert_eq!(model.restore_calls, 0);

    let (plan, mut model) = fixture();
    model.lose_owner_on_detach = true;
    assert_eq!(
        failure(plan, &mut model, Stage::RestoreScratch),
        Cause::Scratch(gp104_scratch::Error::WrongOwner)
    );
    assert_eq!(model.restore_calls, 0);

    let (plan, mut model) = fixture();
    model.lose_owner_on_wpr_read = Some(8);
    assert_eq!(
        failure(plan, &mut model, Stage::VerifyRelease),
        Cause::WrongOwner
    );
}

#[test]
fn gp104_gate_rejects_stale_or_invalid_initial_state() {
    let (plan, mut model) = fixture();
    model.before_wpr = model.loaded_wpr;
    assert_eq!(
        failure(plan, &mut model, Stage::WprBeforeLoad),
        Cause::WprProtection
    );
    assert_eq!(model.load_calls, 0);

    let (plan, mut model) = fixture();
    model.before_sec2.context_state = 0xbadf_0000;
    let sec2 = model.before_sec2;
    assert_eq!(
        failure(plan, &mut model, Stage::Sec2BeforeLoad),
        Cause::Sec2(sec2)
    );
    assert_eq!(model.load_calls, 0);
}

#[test]
fn gp104_gate_does_not_infer_completion_from_mailbox_or_load_status_alone() {
    let (plan, mut model) = fixture();
    model.load_status = Ok(0x65);
    assert_eq!(
        failure(plan, &mut model, Stage::Sec2Load),
        Cause::FirmwareStatus(0x65)
    );
    assert_eq!((model.retire_calls, model.restore_calls), (0, 0));

    let (plan, mut model) = fixture();
    model.after_sec2.cpuctl = u32::MAX;
    let sec2 = model.after_sec2;
    assert_eq!(
        failure(plan, &mut model, Stage::Sec2Completion),
        Cause::Sec2(sec2)
    );
    assert_eq!((model.retire_calls, model.restore_calls), (0, 0));

    let (plan, mut model) = fixture();
    model.after_sec2.mailbox1 = 1;
    let sec2 = model.after_sec2;
    assert_eq!(
        failure(plan, &mut model, Stage::Sec2Completion),
        Cause::Sec2(sec2)
    );
    assert_eq!(model.retire_calls, 0);

    let (plan, mut model) = fixture();
    model.after_sec2.instance ^= 1;
    let sec2 = model.after_sec2;
    assert_eq!(
        failure(plan, &mut model, Stage::Sec2Completion),
        Cause::Sec2(sec2)
    );
    assert_eq!(model.retire_calls, 0);
}

#[test]
fn gp104_gate_requires_exact_stable_and_valid_protection() {
    let (plan, mut model) = fixture();
    model.unstable_wpr_read = Some(4);
    assert_eq!(
        failure(plan, &mut model, Stage::WprAfterLoad),
        Cause::WprUnstable
    );
    assert_eq!(model.retire_calls, 0);

    let (plan, mut model) = fixture();
    model.loaded_wpr[0] ^= 1;
    assert_eq!(
        failure(plan, &mut model, Stage::WprAfterLoad),
        Cause::WprInvalid
    );

    let (plan, mut model) = fixture();
    model.loaded_wpr[2] = 4;
    assert_eq!(
        failure(plan, &mut model, Stage::WprAfterLoad),
        Cause::WprProtection
    );

    let (plan, mut model) = fixture();
    model.loaded_wpr[1] += 0x200;
    assert_eq!(
        failure(plan, &mut model, Stage::WprAfterLoad),
        Cause::WprProtection
    );
}

#[test]
fn gp104_gate_needs_signed_retire_and_actual_sec2_detach_before_restore() {
    let (plan, mut model) = fixture();
    model.retire_status = Err(-95);
    assert_eq!(
        failure(plan, &mut model, Stage::SignedRetirement),
        Cause::Transport(-95)
    );
    assert_eq!(model.restore_calls, 0);

    let (plan, mut model) = fixture();
    model.retired_sec2.instance = 0x401f_cf15;
    let sec2 = model.retired_sec2;
    assert_eq!(
        failure(plan, &mut model, Stage::VerifyDetach),
        Cause::Sec2(sec2)
    );
    assert_eq!(model.restore_calls, 0);

    let (plan, mut model) = fixture();
    model.lose_reservation_during_retire = true;
    assert_eq!(
        failure(plan, &mut model, Stage::VerifyDetach),
        Cause::Bounds
    );
    assert_eq!(model.restore_calls, 0);

    let (plan, mut model) = fixture();
    model.fail_detach_call = Some(1);
    assert_eq!(
        failure(plan, &mut model, Stage::RestoreScratch),
        Cause::Scratch(gp104_scratch::Error::NotDetached(-16))
    );
    assert_eq!(model.restore_calls, 0);
}

#[test]
fn gp104_gate_keeps_quarantine_on_restore_mismatch_or_late_uncertainty() {
    let (plan, mut model) = fixture();
    model.corrupt_restore = true;
    assert!(matches!(
        failure(plan, &mut model, Stage::RestoreScratch),
        Cause::Scratch(gp104_scratch::Error::Readback { .. })
    ));

    let (plan, mut model) = fixture();
    model.fail_detach_call = Some(2);
    assert_eq!(
        failure(plan, &mut model, Stage::VerifyRelease),
        Cause::Transport(-16)
    );

    let (plan, mut model) = fixture();
    model.unstable_wpr_read = Some(8);
    assert_eq!(
        failure(plan, &mut model, Stage::VerifyRelease),
        Cause::WprUnstable
    );
    assert_eq!(model.restore_calls, 1);
}
