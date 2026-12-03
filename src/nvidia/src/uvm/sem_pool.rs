//! O(1) semaphore-pool page indexing and bounds validation.
//!
//! Used by `nv_rs_kernel::uvm_node::SemaphorePoolTable` so both kernel code and host unit
//! tests exercise the exact same overflow and boundary checks.

/// 4 KiB page shift for semaphore pool backing pages.
pub const SEM_PAGE_SHIFT: u32 = 12;
/// 4 KiB page size in bytes.
pub const SEM_PAGE_SIZE: u64 = 1u64 << SEM_PAGE_SHIFT;

/// Computes the O(1) `(page_index, page_offset)` for a `width`-byte access at `va` within a
/// semaphore pool covering `[base, base + length)` backed by `page_count` contiguous 4 KiB
/// page slots.
///
/// Returns `None` on overflow, zero width, out-of-bounds access, cross-page access, or when
/// `page_index >= page_count`.
#[inline]
pub fn sem_pool_page_offset(
    base: u64,
    length: u64,
    page_count: usize,
    va: u64,
    width: u64,
) -> Option<(usize, u32)> {
    if width == 0 || width > SEM_PAGE_SIZE || length == 0 {
        return None;
    }
    let pool_end = base.checked_add(length)?;
    let access_end = va.checked_add(width)?;
    if va < base || access_end > pool_end {
        return None;
    }
    let rel = va - base;
    let page_idx = usize::try_from(rel >> SEM_PAGE_SHIFT).ok()?;
    let page_off = (rel & (SEM_PAGE_SIZE - 1)) as u32;
    if u64::from(page_off).checked_add(width)? > SEM_PAGE_SIZE {
        return None;
    }
    if page_idx >= page_count {
        return None;
    }
    Some((page_idx, page_off))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sem_pool_page_offset_o1_direct_indexing_and_edges() {
        let base = 0x7f00_0000_0000u64;
        let pages = 64usize;
        let len = (pages as u64) * SEM_PAGE_SIZE;

        // First word of page 0, middle of page 17, last valid u32 of page 63.
        assert_eq!(sem_pool_page_offset(base, len, pages, base, 4), Some((0, 0)));
        assert_eq!(
            sem_pool_page_offset(base, len, pages, base + 17 * SEM_PAGE_SIZE + 0x2c4, 4),
            Some((17, 0x2c4))
        );
        assert_eq!(
            sem_pool_page_offset(base, len, pages, base + len - 4, 4),
            Some((63, 0xffc))
        );
        // 8-byte access at page boundary end.
        assert_eq!(
            sem_pool_page_offset(base, len, pages, base + 3 * SEM_PAGE_SIZE + 0xff8, 8),
            Some((3, 0xff8))
        );

        // Out of bounds below/above, partial overrun, cross-page u32, zero width/length,
        // truncated page_count, and u64 overflow.
        assert_eq!(sem_pool_page_offset(base, len, pages, base - 4, 4), None);
        assert_eq!(sem_pool_page_offset(base, len, pages, base + len, 4), None);
        assert_eq!(sem_pool_page_offset(base, len, pages, base + len - 2, 4), None);
        assert_eq!(
            sem_pool_page_offset(base, len, pages, base + SEM_PAGE_SIZE - 2, 4),
            None
        );
        assert_eq!(sem_pool_page_offset(base, len, pages, base, 0), None);
        assert_eq!(sem_pool_page_offset(base, 0, pages, base, 4), None);
        assert_eq!(
            sem_pool_page_offset(base, len, 10, base + 10 * SEM_PAGE_SIZE, 4),
            None
        );
        assert_eq!(
            sem_pool_page_offset(u64::MAX - 0x1000, 0x2000, 2, u64::MAX - 0x1000, 4),
            None
        );
        assert_eq!(sem_pool_page_offset(base, len, pages, u64::MAX - 1, 4), None);
    }
}
