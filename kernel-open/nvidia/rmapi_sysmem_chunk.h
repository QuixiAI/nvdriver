/* SPDX-License-Identifier: GPL-2.0 */
#ifndef NV_RS_RMAPI_SYSMEM_CHUNK_H
#define NV_RS_RMAPI_SYSMEM_CHUNK_H
/*
 * Part A stage 1 (sysmem_large_pte=2): nv_alloc_pages of 512 or more write-back 4 KiB pages
 * takes one order-9 block per 512-page slot of the request, so a UVM external map can cover
 * each slot with one 2 MiB SYSTEM_COHERENT leaf (uvm_node.rs map_external, which checks the
 * contiguity of every window itself and never assumes it).
 *
 * - The blocks are split with split_page, as nv_rs_uvm_alloc_managed_2m (uvm_node.c) does,
 *   never allocated with __GFP_COMP: vm_insert_pages rejects compound pages on 6.8, and a
 *   record releases its pages one by one.
 * - The record keeps 4 KiB pages in VA order, so every other user (vmap, vm_insert_pages,
 *   page lists, reply attributes) still sees 4 KiB pages.
 * - Every subpage is zeroed (__GFP_ZERO on the whole block): the zeroing contract is the one
 *   of the order-0 pool and bulk path, and no new pool exists.
 * - After the first block that cannot be allocated, the request tries no further block; the
 *   rest takes the order-0 pool and bulk path as before.
 *
 * Included by rmapi_node.c after <linux/gfp.h> and <linux/mm.h>, and by the host mock in
 * tests/sysmem-chunk-mock, which supplies those names.
 */

/* One block is one GPU 2 MiB leaf. */
#define NV_RS_SYSMEM_CHUNK_ORDER 9U
#define NV_RS_SYSMEM_CHUNK_PAGES (1ULL << NV_RS_SYSMEM_CHUNK_ORDER)

/* Zeroed, no warning and no retry on failure, and no direct reclaim or compaction while
 * nv_rs_rmapi_lock is held: a request that finds no free order-9 block falls back. */
#define NV_RS_SYSMEM_CHUNK_GFP \
    ((GFP_KERNEL | __GFP_ZERO | __GFP_NOWARN | __GFP_NORETRY) & ~__GFP_DIRECT_RECLAIM)

/* Only sysmem_large_pte=2 takes blocks (1, the 64 KiB stage, is not implemented), and only
 * for write-back (cache 0), non-contiguous requests of at least one block. Uncached and
 * write-combined requests keep the order-0 path. */
static inline bool nv_rs_sysmem_chunk_eligible(u32 mode, u32 cache, bool contiguous, u64 count)
{
    return mode == 2 && cache == 0 && !contiguous && count >= NV_RS_SYSMEM_CHUNK_PAGES;
}

/* Blocks take no page from the order-0 pools, so the request must fit next to the whole pool
 * under the driver's ceiling `max_pages`; otherwise it takes the order-0 path, which reuses
 * pool pages. */
static inline bool nv_rs_sysmem_chunk_budget_ok(u64 alloc_total, u64 pool_total, u64 count,
                                                u64 max_pages)
{
    return alloc_total <= max_pages && pool_total <= max_pages - alloc_total &&
           count <= max_pages - alloc_total - pool_total;
}

/* Fills pages[0, n * 512) with order-9 blocks split into order-0 pages, in VA order, for the
 * largest n with n * 512 <= count. Stops at the first block that cannot be allocated, sets
 * *failed and tries no further block. Returns the number of pages filled. */
static inline u64 nv_rs_sysmem_chunk_fill(struct page **pages, u64 count, bool *failed)
{
    u64 have = 0;

    *failed = false;
    while (count - have >= NV_RS_SYSMEM_CHUNK_PAGES) {
        struct page *block = alloc_pages(NV_RS_SYSMEM_CHUNK_GFP, NV_RS_SYSMEM_CHUNK_ORDER);
        u64 i;

        if (!block) {
            *failed = true;
            break;
        }
        split_page(block, NV_RS_SYSMEM_CHUNK_ORDER);
        for (i = 0; i < NV_RS_SYSMEM_CHUNK_PAGES; i++)
            pages[have + i] = nth_page(block, i);
        have += NV_RS_SYSMEM_CHUNK_PAGES;
        cond_resched();
    }
    return have;
}

/* The last put of a record that took blocks: every page goes back to the buddy allocator,
 * never to the order-0 pool, so the 2 MiB blocks can merge again. release_pages drops this
 * record's reference only; a page a user mapping still references (vm_insert_pages) stays
 * until that mapping goes. */
static inline void nv_rs_sysmem_chunk_release(struct page **pages, u64 count)
{
    u64 done = 0;

    while (done < count) {
        int chunk = (count - done) > 65536ULL ? 65536 : (int)(count - done);

        release_pages(&pages[done], chunk);
        done += (u64)chunk;
    }
}
#endif
