//! Per-GPU channel/TSG VRAM slab bitmap and tagged handle codec (`#![no_std]`, zero unsafe).
//!
//! Carves a contiguous 8 MiB VRAM chunk (`2048 x 4 KiB` pages) into 4 KiB (`instanceMem`,
//! fallback `userdMem`) and 8 KiB+ (`mthdbufMem`, TSG `faultMthdBuf`) slots. Handles set bit 63
//! so callers can distinguish VRAM slab allocations from `alloc_session_dma` sysmem handles
//! without changing `GspChannelMeta` or `GspTsgMeta`.

#![forbid(unsafe_code)]

pub const CHAN_VRAM_PAGE_BYTES: u64 = 0x1000;
pub const CHAN_VRAM_POOL_PAGES: usize = 2048;
pub const CHAN_VRAM_POOL_BYTES: u64 = (CHAN_VRAM_POOL_PAGES as u64) * CHAN_VRAM_PAGE_BYTES;
pub const CHAN_VRAM_BITMAP_WORDS: usize = CHAN_VRAM_POOL_PAGES / 64;
pub const CHAN_VRAM_MAX_ALLOC_PAGES: usize = 64;

/// Bit 63 marks a VRAM slab handle (distinct from sequential `alloc_session_dma` IDs).
pub const CHAN_VRAM_HANDLE_BIT: u64 = 1u64 << 63;
const HANDLE_START_MASK: u64 = 0x0fff;
const HANDLE_PAGES_SHIFT: u32 = 12;
const HANDLE_PAGES_MASK: u64 = 0x0fff;
const HANDLE_GEN_SHIFT: u32 = 24;
const HANDLE_GEN_MASK: u64 = 0x007f_ffff_ffff;

/// Normalizes a non-zero session generation into a non-zero 39-bit handle tag.
#[inline]
pub const fn chan_vram_gen_tag(session_gen: u64) -> u64 {
    if session_gen == 0 {
        return 0;
    }
    let masked = session_gen & HANDLE_GEN_MASK;
    if masked == 0 { 1 } else { masked }
}

/// Returns `true` when `handle` belongs to `GspChanVramPool` rather than `alloc_session_dma`.
#[inline]
pub const fn is_chan_vram_handle(handle: u64) -> bool {
    (handle & CHAN_VRAM_HANDLE_BIT) != 0
}

/// Encodes `(session_gen, start_page, pages)` into a non-zero tagged handle.
#[inline]
pub const fn encode_chan_vram_handle(session_gen: u64, start_page: u16, pages: u16) -> u64 {
    let gen_tag = chan_vram_gen_tag(session_gen);
    CHAN_VRAM_HANDLE_BIT
        | ((gen_tag & HANDLE_GEN_MASK) << HANDLE_GEN_SHIFT)
        | (((pages as u64) & HANDLE_PAGES_MASK) << HANDLE_PAGES_SHIFT)
        | ((start_page as u64) & HANDLE_START_MASK)
}

/// Decodes a tagged VRAM handle into `(gen_tag, start_page, pages)`, validating bounds.
#[inline]
pub const fn decode_chan_vram_handle(handle: u64) -> Option<(u64, u16, u16)> {
    if !is_chan_vram_handle(handle) {
        return None;
    }
    let gen_tag = (handle >> HANDLE_GEN_SHIFT) & HANDLE_GEN_MASK;
    let pages = ((handle >> HANDLE_PAGES_SHIFT) & HANDLE_PAGES_MASK) as u16;
    let start_page = (handle & HANDLE_START_MASK) as u16;
    if gen_tag == 0
        || pages == 0
        || (pages as usize) > CHAN_VRAM_MAX_ALLOC_PAGES
        || (start_page as usize) + (pages as usize) > CHAN_VRAM_POOL_PAGES
    {
        return None;
    }
    Some((gen_tag, start_page, pages))
}

/// Fixed-size 2048-page (8 MiB) bitmap allocator stored in BSS inside `GspChanVramPool`.
pub struct ChanVramSlab {
    bitmap: [u64; CHAN_VRAM_BITMAP_WORDS],
    in_use: u32,
    next_hint: u16,
}

impl ChanVramSlab {
    pub const EMPTY: Self = Self {
        bitmap: [0u64; CHAN_VRAM_BITMAP_WORDS],
        in_use: 0,
        next_hint: 0,
    };

    /// Zeroes all bitmap words in place without emitting a stack temporary or `memset`.
    pub fn reset(&mut self) {
        let mut i = 0usize;
        while i < CHAN_VRAM_BITMAP_WORDS {
            self.bitmap[i] = core::hint::black_box(0u64);
            i += 1;
        }
        self.in_use = 0;
        self.next_hint = 0;
    }

    #[inline]
    pub const fn in_use(&self) -> u32 {
        self.in_use
    }

    #[inline]
    fn is_set(&self, page: usize) -> bool {
        (self.bitmap[page >> 6] & (1u64 << (page & 63))) != 0
    }

    #[inline]
    fn set_range(&mut self, start: usize, pages: usize) {
        let mut p = start;
        let end = start + pages;
        while p < end {
            self.bitmap[p >> 6] |= 1u64 << (p & 63);
            p += 1;
        }
        self.in_use += pages as u32;
        self.next_hint = if end < CHAN_VRAM_POOL_PAGES {
            end as u16
        } else {
            0
        };
    }

    /// Allocates `pages` contiguous 4 KiB slots (`1..=CHAN_VRAM_MAX_ALLOC_PAGES`), returning
    /// the starting page index. Uses O(1) word scans for 1-page (4 KiB) and 8 KiB-aligned
    /// 2-page (8 KiB) requests, falling back to a general contiguous run scan if fragmented.
    #[inline(never)]
    pub fn alloc(&mut self, pages: u16) -> Option<u16> {
        let need = pages as usize;
        if need == 0 || need > CHAN_VRAM_MAX_ALLOC_PAGES {
            return None;
        }
        if (self.in_use as usize) + need > CHAN_VRAM_POOL_PAGES {
            return None;
        }

        let start_word = (self.next_hint as usize) >> 6;
        if need == 1 {
            let mut step = 0usize;
            while step < CHAN_VRAM_BITMAP_WORDS {
                let w = (start_word + step) % CHAN_VRAM_BITMAP_WORDS;
                let inv = !self.bitmap[w];
                if inv != 0 {
                    let bit = inv.trailing_zeros() as usize;
                    let page = (w << 6) + bit;
                    self.bitmap[w] |= 1u64 << bit;
                    self.in_use += 1;
                    self.next_hint = if page + 1 < CHAN_VRAM_POOL_PAGES {
                        (page + 1) as u16
                    } else {
                        0
                    };
                    return Some(page as u16);
                }
                step += 1;
            }
            return None;
        }

        if need == 2 {
            // Prefer 8 KiB-aligned even pairs `(2k, 2k+1)` inside a single word.
            const EVEN_MASK: u64 = 0x5555_5555_5555_5555;
            let mut step = 0usize;
            while step < CHAN_VRAM_BITMAP_WORDS {
                let w = (start_word + step) % CHAN_VRAM_BITMAP_WORDS;
                let word = self.bitmap[w];
                let free_pairs = (!(word | (word >> 1))) & EVEN_MASK;
                if free_pairs != 0 {
                    let bit = free_pairs.trailing_zeros() as usize;
                    let page = (w << 6) + bit;
                    self.bitmap[w] |= 0b11u64 << bit;
                    self.in_use += 2;
                    self.next_hint = if page + 2 < CHAN_VRAM_POOL_PAGES {
                        (page + 2) as u16
                    } else {
                        0
                    };
                    return Some(page as u16);
                }
                step += 1;
            }
        }

        // General contiguous run scan (covers `need > 2` and fragmented `need == 2`).
        let mut run_start = 0usize;
        let mut run_len = 0usize;
        let mut p = 0usize;
        while p < CHAN_VRAM_POOL_PAGES {
            if !self.is_set(p) {
                if run_len == 0 {
                    run_start = p;
                }
                run_len += 1;
                if run_len == need {
                    self.set_range(run_start, need);
                    return Some(run_start as u16);
                }
                p += 1;
            } else {
                run_len = 0;
                // Skip full 64-bit words quickly when aligned.
                if (p & 63) == 0 && self.bitmap[p >> 6] == u64::MAX {
                    p += 64;
                } else {
                    p += 1;
                }
            }
        }
        None
    }

    /// Releases `[start_page, start_page + pages)`. Returns `false` without mutating the
    /// bitmap if the range is out of bounds or any bit in the range is already free.
    #[inline(never)]
    pub fn free(&mut self, start_page: u16, pages: u16) -> bool {
        let start = start_page as usize;
        let count = pages as usize;
        if count == 0 || start.saturating_add(count) > CHAN_VRAM_POOL_PAGES {
            return false;
        }
        let mut p = start;
        let end = start + count;
        while p < end {
            if !self.is_set(p) {
                return false;
            }
            p += 1;
        }
        p = start;
        while p < end {
            self.bitmap[p >> 6] &= !(1u64 << (p & 63));
            p += 1;
        }
        self.in_use -= count as u32;
        if start_page < self.next_hint {
            self.next_hint = start_page;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_encode_decode_and_tag_discrimination() {
        assert!(!is_chan_vram_handle(0));
        assert!(!is_chan_vram_handle(1));
        assert!(!is_chan_vram_handle(0x7fff_ffff_ffff_ffff));
        assert_eq!(decode_chan_vram_handle(0), None);
        assert_eq!(decode_chan_vram_handle(42), None);

        let h1 = encode_chan_vram_handle(7, 0, 1);
        assert!(is_chan_vram_handle(h1));
        assert_eq!(decode_chan_vram_handle(h1), Some((7, 0, 1)));

        let h2 = encode_chan_vram_handle(0x12_3456_789a, 2046, 2);
        assert!(is_chan_vram_handle(h2));
        assert_eq!(decode_chan_vram_handle(h2), Some((0x12_3456_789a, 2046, 2)));

        // Out-of-range page span is rejected.
        let bad = encode_chan_vram_handle(1, 2047, 2);
        assert_eq!(decode_chan_vram_handle(bad), None);
        let zero_pages = encode_chan_vram_handle(1, 0, 0);
        assert_eq!(decode_chan_vram_handle(zero_pages), None);
        let zero_gen = encode_chan_vram_handle(0, 0, 1);
        assert_eq!(decode_chan_vram_handle(zero_gen), None);
    }

    #[test]
    fn slab_alloc_free_alignment_and_exhaustion() {
        let mut slab = ChanVramSlab::EMPTY;
        assert_eq!(slab.in_use(), 0);

        // 1-page + 2-page allocations prefer even 8 KiB alignment for 2-page slots.
        let p0 = slab.alloc(1).unwrap();
        assert_eq!(p0, 0);
        let p2 = slab.alloc(2).unwrap();
        assert_eq!(p2, 2);
        assert_eq!(p2 % 2, 0);
        assert_eq!(slab.in_use(), 3);

        // Next 1-page fills forward, then freeing p0 recycles it.
        assert!(slab.free(p0, 1));
        assert!(!slab.free(p0, 1)); // double-free rejected
        assert_eq!(slab.alloc(1), Some(0));

        // Exhaust the entire 2048-page slab with 2-page and 1-page slots.
        slab.reset();
        let mut count = 0usize;
        while slab.alloc(2).is_some() {
            count += 1;
        }
        assert_eq!(count, CHAN_VRAM_POOL_PAGES / 2);
        assert_eq!(slab.in_use(), CHAN_VRAM_POOL_PAGES as u32);
        assert_eq!(slab.alloc(1), None);

        // Freeing an odd pair across a 2-page boundary still satisfies 2-page fallback scan.
        assert!(slab.free(1, 2)); // pages 1 and 2 (odd start)
        assert_eq!(slab.in_use(), (CHAN_VRAM_POOL_PAGES - 2) as u32);
        assert_eq!(slab.alloc(2), Some(1));
        assert_eq!(slab.in_use(), CHAN_VRAM_POOL_PAGES as u32);
    }

    #[test]
    fn slab_multipage_across_word_boundary() {
        let mut slab = ChanVramSlab::EMPTY;
        // Occupy pages 0..61 so a 5-page alloc must cross the word boundary at page 64.
        for _ in 0..61 {
            assert!(slab.alloc(1).is_some());
        }
        let s = slab.alloc(5).unwrap();
        assert_eq!(s, 61);
        assert_eq!(slab.in_use(), 66);
        assert!(slab.free(61, 5));
        assert_eq!(slab.in_use(), 61);
        assert!(!slab.free(61, 5));
    }
}
