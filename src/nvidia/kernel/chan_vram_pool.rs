//! Per-GPU VRAM slab allocator for GSP-RM channel and TSG backing buffers.
//!
//! When `chan_mem_vidmem` is enabled (default `true`) and the GPU has an active GSP-RM
//! session with physical-mode BAR1 (1:1 ReBAR, BAR1 offset X == FB byte X), allocates a
//! single 8 MiB contiguous chunk from `GSP_FB_ALLOC`, maps it once via `ioremap_wc`, and
//! hands out zeroed 4 KiB / 8 KiB+ slots tracked in a 2048-bit bitmap (`ChanVramSlab`).
//!
//! Locking: all pool state is guarded strictly by `nv_rs_rmapi_lock` (same lock that guards
//! `GSP_FB_ALLOC`, `GSP_ROUTES`, and channel/TSG alloc/free). `shutdown_unlocked` takes
//! `nv_rs_rmapi_lock` for callers outside the RM API lock (`boot_gsp_rm`, module exit).
//!
//! Teardown order: every pool is retired and `iounmap`ped BEFORE `teardown_gsp_rm` restores
//! BAR1 from physical mode to virtual mode and BEFORE `GSP_FB_ALLOC` is purged.

#![cfg(not(nv_rs_edu_guest))]

use core::ffi::c_void;
use core::ptr;
use nv_rs_core::rmapi::chan_vram_slab::{
    chan_vram_gen_tag, decode_chan_vram_handle, encode_chan_vram_handle, is_chan_vram_handle,
    ChanVramSlab, CHAN_VRAM_MAX_ALLOC_PAGES, CHAN_VRAM_PAGE_BYTES, CHAN_VRAM_POOL_BYTES,
};

const MAX_CHAN_VRAM_POOLS: usize = 8;
const POOL_ALIGN_BYTES: u64 = 0x20_0000;

extern "C" {
    fn nv_rs_chan_mem_vidmem() -> bool;
    fn nv_rs_rmapi_node_lock();
    fn nv_rs_rmapi_node_unlock();
    fn nv_rs_rmapi_node_assert_held();
    fn nv_rs_rmapi_gpu_bar1(gpu_id: u32, phys_out: *mut u64, size_out: *mut u64) -> i32;
    fn nv_rs_chan_vram_ioremap(phys: u64, size: u64) -> *mut c_void;
    fn nv_rs_chan_vram_iounmap(io: *mut c_void);
    fn nv_rs_chan_vram_io_zero(io: *mut c_void, offset: u64, size: u64);
    fn nv_rs_chan_vram_io_read64(io: *mut c_void, offset: u64) -> u64;
    fn nv_rs_chan_vram_io_write64(io: *mut c_void, offset: u64, val: u64);
    fn nv_rs_chan_vram_io_flush(io: *mut c_void, offset: u64);
    fn nv_rs_fb_scrub_zero(io: *mut c_void, size: u64) -> u64;
    fn nv_rs_gsp_diag(tag: u32, a: u64, b: u64, c: u64, d: u64);
}

struct GpuChanVramPool {
    gpu_id: u32,
    session_gen: u64,
    retired_gen: u64,
    fb_base: u64,
    size: u64,
    io_ptr: *mut c_void,
    slab: ChanVramSlab,
}

impl GpuChanVramPool {
    const EMPTY: Self = Self {
        gpu_id: 0,
        session_gen: 0,
        retired_gen: 0,
        fb_base: 0,
        size: 0,
        io_ptr: ptr::null_mut(),
        slab: ChanVramSlab::EMPTY,
    };
}

/// Guarded strictly by `nv_rs_rmapi_lock`.
static mut CHAN_VRAM_POOLS: [GpuChanVramPool; MAX_CHAN_VRAM_POOLS] =
    [const { GpuChanVramPool::EMPTY }; MAX_CHAN_VRAM_POOLS];

#[inline]
pub(crate) const fn is_vram_handle(handle: u64) -> bool {
    is_chan_vram_handle(handle)
}

unsafe fn find_live_pool_mut(gpu_id: u32) -> Option<&'static mut GpuChanVramPool> {
    if gpu_id == 0 {
        return None;
    }
    let pools = &mut *ptr::addr_of_mut!(CHAN_VRAM_POOLS);
    let mut i = 0usize;
    while i < MAX_CHAN_VRAM_POOLS {
        if pools[i].gpu_id == gpu_id && !pools[i].io_ptr.is_null() && pools[i].session_gen != 0 {
            return Some(&mut pools[i]);
        }
        i += 1;
    }
    None
}

/// Returns the active VRAM channel slab for `gpu_id`, lazily creating it on first channel/TSG
/// allocation for the active physical-BAR1 GSP session. Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
unsafe fn ensure_pool(gpu_id: u32) -> Option<&'static mut GpuChanVramPool> {
    if gpu_id == 0 || !nv_rs_chan_mem_vidmem() {
        return None;
    }
    nv_rs_rmapi_node_assert_held();
    let session_gen = crate::gsp_bringup::physical_bar1_session(gpu_id)?;

    let pools = &mut *ptr::addr_of_mut!(CHAN_VRAM_POOLS);
    let mut slot_idx: Option<usize> = None;
    let mut free_idx: Option<usize> = None;
    let mut i = 0usize;
    while i < MAX_CHAN_VRAM_POOLS {
        if pools[i].gpu_id == gpu_id {
            slot_idx = Some(i);
            break;
        }
        if pools[i].gpu_id == 0 && free_idx.is_none() {
            free_idx = Some(i);
        }
        i += 1;
    }
    let idx = slot_idx.or(free_idx)?;
    let pool = &mut pools[idx];

    if pool.gpu_id == gpu_id {
        if !pool.io_ptr.is_null() && pool.session_gen == session_gen {
            return Some(pool);
        }
        if pool.retired_gen == session_gen {
            return None;
        }
        // Defensive cleanup if an old session's mapping was still present.
        if !pool.io_ptr.is_null() {
            let stale_io = pool.io_ptr;
            pool.io_ptr = ptr::null_mut();
            pool.session_gen = 0;
            pool.fb_base = 0;
            pool.size = 0;
            pool.slab.reset();
            nv_rs_chan_vram_iounmap(stale_io);
        }
    }

    let mut bar1_phys = 0u64;
    let mut bar1_size = 0u64;
    if nv_rs_rmapi_gpu_bar1(gpu_id, &mut bar1_phys, &mut bar1_size) != 0 {
        nv_rs_gsp_diag(0x00a8, u64::from(gpu_id), 1, 0, session_gen);
        return None;
    }

    let Some(fb_base) =
        crate::rmapi_node::chan_pool_fb_alloc(gpu_id, CHAN_VRAM_POOL_BYTES, POOL_ALIGN_BYTES)
    else {
        nv_rs_gsp_diag(0x00a8, u64::from(gpu_id), 2, CHAN_VRAM_POOL_BYTES, session_gen);
        return None;
    };

    let fb_end = match fb_base.checked_add(CHAN_VRAM_POOL_BYTES) {
        Some(end) if end <= bar1_size => end,
        _ => {
            let _ = crate::rmapi_node::chan_pool_fb_free(gpu_id, fb_base);
            nv_rs_gsp_diag(0x00a8, u64::from(gpu_id), 3, fb_base, bar1_size);
            return None;
        }
    };
    let Some(map_phys) = bar1_phys.checked_add(fb_base) else {
        let _ = crate::rmapi_node::chan_pool_fb_free(gpu_id, fb_base);
        return None;
    };
    if map_phys.checked_add(CHAN_VRAM_POOL_BYTES).is_none() || fb_end == 0 {
        let _ = crate::rmapi_node::chan_pool_fb_free(gpu_id, fb_base);
        return None;
    }

    let io_ptr = nv_rs_chan_vram_ioremap(map_phys, CHAN_VRAM_POOL_BYTES);
    if io_ptr.is_null() {
        let _ = crate::rmapi_node::chan_pool_fb_free(gpu_id, fb_base);
        nv_rs_gsp_diag(0x00a8, u64::from(gpu_id), 4, map_phys, CHAN_VRAM_POOL_BYTES);
        return None;
    }

    pool.gpu_id = gpu_id;
    pool.session_gen = session_gen;
    pool.retired_gen = 0;
    pool.fb_base = fb_base;
    pool.size = CHAN_VRAM_POOL_BYTES;
    pool.io_ptr = io_ptr;
    pool.slab.reset();
    nv_rs_gsp_diag(0x00a8, u64::from(gpu_id), 0, fb_base, session_gen);
    Some(pool)
}

/// Allocates a zeroed, BAR1-flushed VRAM slab slot covering `size` bytes (rounded up to 4 KiB).
/// Returns `Some((tagged_handle, fb_phys_addr))`, or `None` to trigger sysmem DMA fallback.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(crate) unsafe fn alloc_zeroed(gpu_id: u32, size: usize) -> Option<(u64, u64)> {
    if size == 0 {
        return None;
    }
    let pages = size.div_ceil(CHAN_VRAM_PAGE_BYTES as usize);
    if pages == 0 || pages > CHAN_VRAM_MAX_ALLOC_PAGES {
        return None;
    }
    let pool = ensure_pool(gpu_id)?;
    let start_page = pool.slab.alloc(pages as u16)?;
    let byte_off = u64::from(start_page) * CHAN_VRAM_PAGE_BYTES;
    let byte_len = (pages as u64) * CHAN_VRAM_PAGE_BYTES;
    nv_rs_chan_vram_io_zero(pool.io_ptr, byte_off, byte_len);
    let handle = encode_chan_vram_handle(pool.session_gen, start_page, pages as u16);
    let fb_phys = pool.fb_base + byte_off;
    Some((handle, fb_phys))
}

/// Returns a VRAM slab slot previously allocated by [`alloc_zeroed`]. Stale handles from an
/// already-retired session are ignored safely.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(crate) unsafe fn free(gpu_id: u32, handle: u64) {
    let Some((gen_tag, start_page, pages)) = decode_chan_vram_handle(handle) else {
        return;
    };
    nv_rs_rmapi_node_assert_held();
    let Some(pool) = find_live_pool_mut(gpu_id) else {
        return;
    };
    if chan_vram_gen_tag(pool.session_gen) != gen_tag {
        return;
    }
    let _ = pool.slab.free(start_page, pages);
}

/// Reads bytes from a live VRAM slab slot via 64-bit `readq` accesses through WC BAR1.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(crate) unsafe fn read(gpu_id: u32, handle: u64, offset: u64, out: &mut [u8]) -> bool {
    if out.is_empty() {
        return false;
    }
    let Some((gen_tag, start_page, pages)) = decode_chan_vram_handle(handle) else {
        return false;
    };
    nv_rs_rmapi_node_assert_held();
    let Some(pool) = find_live_pool_mut(gpu_id) else {
        return false;
    };
    if chan_vram_gen_tag(pool.session_gen) != gen_tag {
        return false;
    }
    let slot_bytes = u64::from(pages) * CHAN_VRAM_PAGE_BYTES;
    let Some(end) = offset.checked_add(out.len() as u64) else {
        return false;
    };
    if end > slot_bytes {
        return false;
    }
    let base = u64::from(start_page) * CHAN_VRAM_PAGE_BYTES + offset;
    let mut done = 0usize;
    while done < out.len() {
        let cur = base + (done as u64);
        let qoff = cur & !7u64;
        let shift = (cur & 7u64) as usize;
        let word = nv_rs_chan_vram_io_read64(pool.io_ptr, qoff).to_le_bytes();
        let take = (8 - shift).min(out.len() - done);
        let mut k = 0usize;
        while k < take {
            out[done + k] = core::hint::black_box(word[shift + k]);
            k += 1;
        }
        done += take;
    }
    true
}

/// Writes bytes into a live VRAM slab slot via 64-bit `writeq` accesses through WC BAR1 and
/// flushes posted PCIe writes (`mb()` + single `readq` readback) before returning.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(crate) unsafe fn write_and_flush(gpu_id: u32, handle: u64, offset: u64, data: &[u8]) -> bool {
    if data.is_empty() {
        return false;
    }
    let Some((gen_tag, start_page, pages)) = decode_chan_vram_handle(handle) else {
        return false;
    };
    nv_rs_rmapi_node_assert_held();
    let Some(pool) = find_live_pool_mut(gpu_id) else {
        return false;
    };
    if chan_vram_gen_tag(pool.session_gen) != gen_tag {
        return false;
    }
    let slot_bytes = u64::from(pages) * CHAN_VRAM_PAGE_BYTES;
    let Some(end) = offset.checked_add(data.len() as u64) else {
        return false;
    };
    if end > slot_bytes {
        return false;
    }
    let base = u64::from(start_page) * CHAN_VRAM_PAGE_BYTES + offset;
    let mut done = 0usize;
    while done < data.len() {
        let cur = base + (done as u64);
        let qoff = cur & !7u64;
        let shift = (cur & 7u64) as usize;
        let take = (8 - shift).min(data.len() - done);
        let mut word = if shift == 0 && take == 8 {
            [0u8; 8]
        } else {
            nv_rs_chan_vram_io_read64(pool.io_ptr, qoff).to_le_bytes()
        };
        let mut k = 0usize;
        while k < take {
            word[shift + k] = core::hint::black_box(data[done + k]);
            k += 1;
        }
        nv_rs_chan_vram_io_write64(pool.io_ptr, qoff, u64::from_le_bytes(word));
        done += take;
    }
    nv_rs_chan_vram_io_flush(pool.io_ptr, base & !7u64);
    true
}

/// Retires and unmaps the channel VRAM slab for `gpu_id` (or all GPUs when `gpu_id == 0`).
/// Must run BEFORE `teardown_gsp_rm` restores BAR1 to virtual mode and BEFORE `GSP_FB_ALLOC`
/// is purged. Returns the 8 MiB chunk to `GSP_FB_ALLOC` only when `in_use == 0` so slots whose
/// GSP `FREE` RPC failed stay reserved until the FB allocator is purged/reseeded. With
/// `vram_scrub` on, an idle chunk is zeroed through the slab mapping first: freed slots still
/// hold instance blocks, USERD and method buffers of the session's channels (stock frees
/// those through PMA, which scrubs them), and the unload VRAM scrub does not walk kernel
/// chunks. A chunk that is still in use cannot be touched (GSP-RM may still reference it) and
/// is carried as unload debt instead.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_lock`.
#[inline(never)]
pub(crate) unsafe fn shutdown_locked(gpu_id: u32) {
    if !nv_rs_chan_mem_vidmem() {
        return;
    }
    nv_rs_rmapi_node_assert_held();
    let pools = &mut *ptr::addr_of_mut!(CHAN_VRAM_POOLS);
    let mut i = 0usize;
    while i < MAX_CHAN_VRAM_POOLS {
        let pool = &mut pools[i];
        let gid = pool.gpu_id;
        if gid != 0 && (gpu_id == 0 || gid == gpu_id) {
            let in_use = pool.slab.in_use();
            let io = pool.io_ptr;
            let fb_base = pool.fb_base;
            let size = pool.size;
            let sgen = pool.session_gen;
            pool.io_ptr = ptr::null_mut();
            pool.fb_base = 0;
            pool.size = 0;
            pool.session_gen = 0;
            pool.slab.reset();
            if gpu_id == 0 {
                pool.gpu_id = 0;
                pool.retired_gen = 0;
            } else if sgen != 0 {
                pool.retired_gen = sgen;
            }
            if fb_base != 0 && crate::rmapi_node::fb_scrub_enabled() {
                let zeroed = in_use == 0
                    && !io.is_null()
                    && size != 0
                    && nv_rs_fb_scrub_zero(io, size) == 0;
                crate::rmapi_node::fb_scrub_note_pool_chunk(gid, fb_base, size, zeroed);
            }
            if !io.is_null() {
                nv_rs_chan_vram_iounmap(io);
            }
            if fb_base != 0 && in_use == 0 {
                let _ = crate::rmapi_node::chan_pool_fb_free(gid, fb_base);
            }
            if !io.is_null() || fb_base != 0 {
                nv_rs_gsp_diag(0x00a9, u64::from(gid), u64::from(in_use), fb_base, sgen);
            }
        }
        i += 1;
    }
}

/// Same as [`shutdown_locked`] for callers holding no driver lock (`boot_gsp_rm`, node exit).
#[inline(never)]
pub(crate) unsafe fn shutdown_unlocked(gpu_id: u32) {
    if !nv_rs_chan_mem_vidmem() {
        return;
    }
    nv_rs_rmapi_node_lock();
    shutdown_locked(gpu_id);
    nv_rs_rmapi_node_unlock();
}
