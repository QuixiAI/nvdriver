//! Word-for-word parity of the physical-mode CE memset blocks and their GPFIFO entries with
//! the C oracle `tests/oracles/ce-memset.c` (stock 580.178.04 CeUtils code and the scrubber's
//! 16-byte-element block, compiled against the shipped class headers; regenerate with
//! `tools/generate_ce_memset_oracle.py`).
use nv_rs_core::channels::{GpEntry, HostFormat};
use nv_rs_core::gpu::ce_scrub_channel::{
    encode_lane_scrub_block_for_profile, encode_scrub_block, lane_scrub_gp_entry_for_profile,
    pb_block_va, scrub_gp_entry, ScrubChipProfile, ScrubLaunch, SCRUB_CE_SEMA_VA,
    SCRUB_HOST_SEMA_VA, SCRUB_MAX_LAUNCH_BYTES, SCRUB_PB_BLOCK_MAX_WORDS, SCRUB_VA_BASE,
};
use nv_rs_core::uvm::pushbuffer::{
    encode_ce_phys_memset, encode_ce_phys_memset_v16, encode_ce_phys_memset_v16_sem5c,
    CePhysMemset, CePhysMemsetV16, CE_PHYS_MEMSET_MAX_WORDS, CE_PHYS_MEMSET_V16_MAX_WORDS,
    CE_PHYS_MEMSET_V16_SEM5C_MAX_WORDS,
};

const PB_BASE: u64 = 0x1_2000_0000;
const BLOCK_BYTES: u64 = 128;
const HOST_SEMA: u64 = PB_BASE + 0x4400;
const CE_SEMA: u64 = PB_BASE + 0x4440;

#[test]
fn shipped_c_header_oracle() {
    #[allow(clippy::type_complexity)]
    let cases: [(u64, u32, u32, bool, bool, u32, u32, u32, u64, &[u32]); 64] =
        include!("../../../tests/oracles/ce-memset-vectors.rs");
    let mut finals = 0usize;
    for (dst, bytes, pattern, pipelined, finish, class, payload, put, gp, words) in cases {
        let m = CePhysMemset {
            class_engine_id: class,
            dst_pa: dst,
            bytes,
            pattern,
            pipelined,
            finish: finish.then_some((CE_SEMA, payload)),
            host_sema_va: HOST_SEMA,
            host_payload: put,
        };
        let mut out = [0u32; CE_PHYS_MEMSET_MAX_WORDS];
        let n = encode_ce_phys_memset(&m, &mut out).unwrap_or_else(|| panic!("refused {m:?}"));
        assert_eq!(&out[..n], words, "{m:?}");
        let entry = GpEntry::encode(
            HostFormat::Turing,
            PB_BASE + u64::from(put) * BLOCK_BYTES,
            (n * 4) as u32,
            false,
        )
        .unwrap();
        assert_eq!(entry.0, gp, "{m:?}");
        finals += usize::from(finish);
    }
    assert_eq!(finals, 32);
}

/// The kernel scrubber block (16-byte remap elements) against a C block built only from the
/// `clc6b5.h` / `clc56f.h` field macros, through both the raw encoder and the scrubber planner.
#[test]
fn shipped_c_header_oracle_v16() {
    #[allow(clippy::type_complexity)]
    let cases: [(u64, u32, u64, bool, bool, u32, u32, u32, u64, &[u32]); 60] =
        include!("../../../tests/oracles/ce-memset-v16-vectors.rs");
    assert_eq!(SCRUB_VA_BASE, PB_BASE);
    let mut finals = 0usize;
    for (dst, elements, pattern, pipelined, finish, class, payload, slot, gp, words) in cases {
        let m = CePhysMemsetV16 {
            class_engine_id: class,
            dst_pa: dst,
            elements,
            pattern,
            pipelined,
            finish: finish.then_some((SCRUB_CE_SEMA_VA, payload)),
            host_sema_va: SCRUB_HOST_SEMA_VA,
            host_payload: payload,
        };
        let mut out = [0u32; CE_PHYS_MEMSET_V16_MAX_WORDS];
        let n = encode_ce_phys_memset_v16(&m, &mut out).unwrap_or_else(|| panic!("refused {m:?}"));
        assert_eq!(&out[..n], words, "{m:?}");
        assert_eq!(scrub_gp_entry(slot, n), Some(gp), "{m:?}");
        let entry =
            GpEntry::encode(HostFormat::Turing, pb_block_va(slot), (n * 4) as u32, false).unwrap();
        assert_eq!(entry.0, gp, "{m:?}");

        // Launches the planner emits (at most SCRUB_MAX_LAUNCH_BYTES each) go through
        // encode_scrub_block; larger vectors are checked through the raw encoder above only.
        let bytes = u64::from(elements) * 16;
        if bytes <= SCRUB_MAX_LAUNCH_BYTES {
            let launch = ScrubLaunch {
                dst_pa: dst,
                bytes,
                index: u32::from(pipelined),
                last: finish,
            };
            let mut planned = [0u32; CE_PHYS_MEMSET_V16_MAX_WORDS];
            let pn = encode_scrub_block(class, &launch, pattern, payload, &mut planned)
                .unwrap_or_else(|| panic!("planner refused {launch:?}"));
            assert_eq!(&planned[..pn], words, "{launch:?}");
            let mut planned_prof = [0u32; SCRUB_PB_BLOCK_MAX_WORDS];
            let ppn = encode_lane_scrub_block_for_profile(
                &ScrubChipProfile::ga100(),
                0,
                &launch,
                pattern,
                payload,
                &mut planned_prof,
            )
            .unwrap_or_else(|| panic!("ga100 profile refused {launch:?}"));
            assert_eq!(&planned_prof[..ppn], words, "{launch:?}");
        }
        finals += usize::from(finish);
    }
    assert_eq!(finals, 30);
}

/// GB202 BLACKWELL_DMA_COPY_B (0xcab5) + BLACKWELL_CHANNEL_GPFIFO_B (0xca6f) 16-byte-element
/// scrubber block against the C oracle compiled with clcab5.h / clc8b5.h / clc7b5.h / clca6f.h
/// (NVCA6F_SEM_ADDR_LO..NVCA6F_SEM_EXECUTE at 0x5c..0x6c, 21/25 words <= 128-byte block).
#[test]
fn shipped_c_header_oracle_gb202_v16() {
    #[allow(clippy::type_complexity)]
    let cases: [(u64, u32, u64, bool, bool, u32, u32, u32, u64, &[u32]); 60] =
        include!("../../../tests/oracles/ce-memset-gb202-v16-vectors.rs");
    let profile = ScrubChipProfile::gb202();
    let mut finals = 0usize;
    for (dst, elements, pattern, pipelined, finish, class, payload, slot, gp, words) in cases {
        assert_eq!(class, profile.ce_class);
        let m = CePhysMemsetV16 {
            class_engine_id: class,
            dst_pa: dst,
            elements,
            pattern,
            pipelined,
            finish: finish.then_some((SCRUB_CE_SEMA_VA, payload)),
            host_sema_va: SCRUB_HOST_SEMA_VA,
            host_payload: payload,
        };
        let mut out = [0u32; CE_PHYS_MEMSET_V16_SEM5C_MAX_WORDS];
        let n = encode_ce_phys_memset_v16_sem5c(&m, &mut out)
            .unwrap_or_else(|| panic!("refused {m:?}"));
        assert_eq!(&out[..n], words, "{m:?}");
        assert_eq!(n, if finish { 25 } else { 21 });
        assert_eq!(
            lane_scrub_gp_entry_for_profile(&profile, 0, slot, n),
            Some(gp),
            "{m:?}"
        );
        let hopper_entry = GpEntry::encode(
            HostFormat::Hopper { segment_base: 0 },
            pb_block_va(slot),
            (n * 4) as u32,
            false,
        )
        .unwrap();
        assert_eq!(hopper_entry.0, gp, "{m:?}");

        let bytes = u64::from(elements) * 16;
        if bytes <= SCRUB_MAX_LAUNCH_BYTES {
            let launch = ScrubLaunch {
                dst_pa: dst,
                bytes,
                index: u32::from(pipelined),
                last: finish,
            };
            let mut planned = [0u32; SCRUB_PB_BLOCK_MAX_WORDS];
            let pn = encode_lane_scrub_block_for_profile(
                &profile,
                0,
                &launch,
                pattern,
                payload,
                &mut planned,
            )
            .unwrap_or_else(|| panic!("planner refused {launch:?}"));
            assert_eq!(&planned[..pn], words, "{launch:?}");
        }
        finals += usize::from(finish);
    }
    assert_eq!(finals, 30);
}
