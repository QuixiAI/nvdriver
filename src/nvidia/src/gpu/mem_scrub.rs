//! Async VRAM & ECC Scrubber (`OBJMEMSCRUB`) bookkeeping.
//!
//! Queue of freed VRAM ranges awaiting a CE scrub (`RMDisableAsyncMemScrub`,
//! `RMDisableScrubOnFree`, `RMNoECCFBScrub`). The pushbuffer methods come from the
//! physical-mode CE memset encoder of stock CeUtils,
//! [`crate::uvm::pushbuffer::encode_ce_phys_memset`]; the live kernel channel that submits them
//! is `kernel/ce_scrub.rs`.

use crate::uvm::pushbuffer::{
    encode_ce_phys_memset, CePhysMemset, CE_MAX_BYTES_PER_LINE, CE_PHYS_MEMSET_MAX_WORDS,
};
use nv_rs_abi::NvStatus;

/// Copy Engine method offsets for hardware VRAM zeroing (memset), as in `clc6b5.h`.
pub use crate::uvm::pushbuffer::{
    CE_LAUNCH_DMA, CE_LINE_LENGTH_IN, CE_OFFSET_OUT_LOWER, CE_OFFSET_OUT_UPPER,
    CE_SET_DST_PHYS_MODE, CE_SET_REMAP_COMPONENTS, CE_SET_REMAP_CONST_A,
};

/// One pending or completed asynchronous VRAM scrub job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrubJob {
    pub phys_base: u64,
    pub size_bytes: u64,
    pub pattern: u32,
    pub seq_id: u64,
}

/// Bounded asynchronous VRAM scrubber queue (zero heap, fixed 32-slot ring).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemScrubber {
    pub enabled: bool,
    pub ecc_scrub_required: bool,
    pub next_seq: u64,
    pub completed_seq: u64,
    pub total_bytes_scrubbed: u64,
    pub jobs: [Option<ScrubJob>; 32],
}

impl Default for MemScrubber {
    fn default() -> Self {
        Self::new()
    }
}

impl MemScrubber {
    pub const fn new() -> Self {
        Self {
            enabled: true,
            ecc_scrub_required: false,
            next_seq: 1,
            completed_seq: 0,
            total_bytes_scrubbed: 0,
            jobs: [None; 32],
        }
    }

    /// Enqueues a freed VRAM range for asynchronous CE scrubbing.
    pub fn enqueue_scrub(
        &mut self,
        phys_base: u64,
        size_bytes: u64,
        pattern: u32,
    ) -> Result<u64, NvStatus> {
        if !self.enabled {
            return Ok(self.completed_seq);
        }
        if size_bytes == 0 || (phys_base & 0xfff) != 0 || (size_bytes & 0xfff) != 0 {
            return Err(NvStatus(0x1f)); // NV_ERR_INVALID_ARGUMENT
        }
        for slot in self.jobs.iter_mut() {
            if slot.is_none() {
                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
                *slot = Some(ScrubJob {
                    phys_base,
                    size_bytes,
                    pattern,
                    seq_id: seq,
                });
                return Ok(seq);
            }
        }
        Err(NvStatus(0x28)) // NV_ERR_INSUFFICIENT_RESOURCES
    }

    /// Encodes `job` as one physical-mode CE memset block of stock CeUtils
    /// (`channelFillCePb` + `channelAddHostSema`): `SET_OBJECT class_engine_id`, a 1-byte
    /// `REMAP_CONST_A` memset of local FB with `DST_TYPE_PHYSICAL`, a flushed one-word release
    /// of `payload` at `ce_sema_va`, and the host semaphore `host_payload` at `host_sema_va`.
    /// Returns the number of words written, or 0 when the job does not fit one launch
    /// (`size_bytes` above `CE_MAX_BYTES_PER_LINE`) or a field is out of range; split larger
    /// ranges with [`crate::uvm::pushbuffer::ce_memset_launch`].
    pub fn encode_ce_memset_methods(
        job: &ScrubJob,
        class_engine_id: u32,
        ce_sema_va: u64,
        payload: u32,
        host_sema_va: u64,
        host_payload: u32,
        out: &mut [u32; CE_PHYS_MEMSET_MAX_WORDS],
    ) -> usize {
        if job.size_bytes == 0 || job.size_bytes > CE_MAX_BYTES_PER_LINE {
            return 0;
        }
        let m = CePhysMemset {
            class_engine_id,
            dst_pa: job.phys_base,
            bytes: job.size_bytes as u32,
            pattern: job.pattern,
            pipelined: false,
            finish: Some((ce_sema_va, payload)),
            host_sema_va,
            host_payload,
        };
        encode_ce_phys_memset(&m, out).unwrap_or(0)
    }

    /// Retires all scrub jobs with `seq_id <= completed_seq` after CE semaphore release.
    pub fn complete_through(&mut self, seq_id: u64) -> usize {
        if seq_id > self.completed_seq {
            self.completed_seq = seq_id;
        }
        let mut retired = 0usize;
        for slot in self.jobs.iter_mut() {
            if let Some(job) = *slot {
                if job.seq_id <= self.completed_seq {
                    self.total_bytes_scrubbed =
                        self.total_bytes_scrubbed.saturating_add(job.size_bytes);
                    *slot = None;
                    retired += 1;
                }
            }
        }
        retired
    }

    /// Returns true if a physical range has no pending (unscrubbed) job overlapping it.
    pub fn is_range_clean(&self, phys_base: u64, size_bytes: u64) -> bool {
        let end = phys_base.saturating_add(size_bytes);
        for job in self.jobs.iter().flatten() {
            let jend = job.phys_base.saturating_add(job.size_bytes);
            if phys_base < jend && job.phys_base < end {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[rustfmt::skip]
    fn async_scrubber_enqueues_encodes_and_retires_jobs() {
        let mut scrubber = MemScrubber::new();
        let s1 = scrubber.enqueue_scrub(0x1000_0000, 0x20_0000, 0).unwrap();
        assert!(!scrubber.is_range_clean(0x1000_0000, 0x1000));
        assert!(scrubber.is_range_clean(0x2000_0000, 0x1000));

        let job = scrubber.jobs[0].unwrap();
        let mut methods = [0u32; CE_PHYS_MEMSET_MAX_WORDS];
        let n = MemScrubber::encode_ce_memset_methods(
            &job,
            0xc6b5,
            0x1_2000_4440,
            3,
            0x1_2000_4400,
            0,
            &mut methods,
        );
        assert_eq!(n, 24);
        assert_eq!(
            methods,
            [
                0x2001_0000, 0x0000_c6b5, // SET_OBJECT AMPERE_DMA_COPY_A
                0x2001_01c0, 0x0000_0000, // SET_REMAP_CONST_A = pattern
                0x2001_01c2, 0x0000_0004, // DST_X CONST_A, 1-byte element
                0x2001_0099, 0x0000_0000, // SET_DST_PHYS_MODE LOCAL_FB
                0x2002_0102, 0x0000_0000, 0x1000_0000, // OFFSET_OUT
                0x2001_0106, 0x0020_0000, // LINE_LENGTH_IN = bytes
                0x2003_0090, 0x0000_0001, 0x2000_4440, 0x0000_0003, // CE semaphore
                0x2001_00c0, 0x0400_258e, // LAUNCH_DMA physical, flush, one-word sema
                0x2004_0004, 0x0000_0001, 0x2000_4400, 0x0000_0000, 0x0110_0002, // host sema
            ]
        );
        let huge = ScrubJob {
            size_bytes: 1 << 32,
            ..job
        };
        assert_eq!(
            MemScrubber::encode_ce_memset_methods(&huge, 0xc6b5, 0, 1, 0, 0, &mut methods),
            0
        );

        assert_eq!(scrubber.complete_through(s1), 1);
        assert!(scrubber.is_range_clean(0x1000_0000, 0x1000));
        assert_eq!(scrubber.total_bytes_scrubbed, 0x20_0000);
    }
}
