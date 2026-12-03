#ifndef NV_RS_SYSMEM_CHUNK_MOCK_H
#define NV_RS_SYSMEM_CHUNK_MOCK_H
/* Host stand-ins for the kernel names kernel-open/nvidia/rmapi_sysmem_chunk.h uses: a small
 * buddy allocator over MOCK_PAGES 4 KiB frames with per-frame reference counts, failure
 * injection per order-9 call, and a record of every call. Nothing here is a pool: the
 * header under test must compile against these names alone. */
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef uint32_t u32;
typedef uint64_t u64;
typedef unsigned int gfp_t;

/* Bit values as in include/linux/gfp_types.h (6.8); only their distinctness matters here. */
#define __GFP_IO 0x40u
#define __GFP_FS 0x80u
#define __GFP_ZERO 0x100u
#define __GFP_DIRECT_RECLAIM 0x400u
#define __GFP_KSWAPD_RECLAIM 0x800u
#define __GFP_NOWARN 0x2000u
#define __GFP_NORETRY 0x10000u
#define __GFP_COMP 0x40000u
#define GFP_KERNEL (__GFP_DIRECT_RECLAIM | __GFP_KSWAPD_RECLAIM | __GFP_IO | __GFP_FS)

#define MOCK_PAGES (512u * 64u)
#define MOCK_MAX_CALLS 256u

struct page {
    u64 pfn;
    int refcount; /* 0: free (or the tail of an unsplit block) */
    bool in_use;  /* handed out and not yet returned to the buddy allocator */
    bool zeroed;
    bool split_head;
};

static struct page mock_mem[MOCK_PAGES];
static u64 mock_cursor;        /* next 512-aligned frame to try */
static int mock_fail_at = -1;  /* index of the alloc_pages call that fails, -1: none */
static unsigned int mock_calls, mock_splits, mock_resched, mock_frees;
static gfp_t mock_gfp[MOCK_MAX_CALLS];
static unsigned int mock_order[MOCK_MAX_CALLS];

static void mock_reset(void)
{
    u64 i;

    memset(mock_mem, 0, sizeof(mock_mem));
    for (i = 0; i < MOCK_PAGES; i++)
        mock_mem[i].pfn = i;
    mock_cursor = 0;
    mock_fail_at = -1;
    mock_calls = mock_splits = mock_resched = mock_frees = 0;
}

static struct page *alloc_pages(gfp_t gfp, unsigned int order)
{
    u64 n = 1ull << order, tried = 0;
    unsigned int call = mock_calls++;

    assert(call < MOCK_MAX_CALLS);
    mock_gfp[call] = gfp;
    mock_order[call] = order;
    if ((int)call == mock_fail_at)
        return NULL;
    while (tried < MOCK_PAGES / n) {
        u64 head = mock_cursor, i;
        bool busy = false;

        mock_cursor = (mock_cursor + n) % MOCK_PAGES;
        tried++;
        for (i = 0; i < n; i++)
            busy |= mock_mem[head + i].in_use;
        if (busy)
            continue;
        for (i = 0; i < n; i++) {
            mock_mem[head + i].in_use = true;
            mock_mem[head + i].refcount = 0;
            mock_mem[head + i].split_head = false;
            mock_mem[head + i].zeroed = (gfp & __GFP_ZERO) != 0;
        }
        /* A non-compound high-order page: only the head is referenced until split_page. */
        mock_mem[head].refcount = 1;
        return &mock_mem[head];
    }
    return NULL;
}

static void split_page(struct page *page, unsigned int order)
{
    u64 n = 1ull << order, i;

    assert(page->refcount == 1 && !page->split_head && (page->pfn % n) == 0);
    for (i = 1; i < n; i++) {
        assert(page[i].in_use && page[i].refcount == 0);
        page[i].refcount = 1;
    }
    page->split_head = true;
    mock_splits++;
}

#define nth_page(page, n) ((page) + (n))

static void cond_resched(void)
{
    mock_resched++;
}

/* Drops one reference per page; a page whose last reference goes returns to the buddy
 * allocator (in_use cleared), as put_page does for an order-0 page. */
static void release_pages(struct page **pages, int nr)
{
    int i;

    for (i = 0; i < nr; i++) {
        assert(pages[i]->in_use && pages[i]->refcount > 0);
        if (--pages[i]->refcount == 0) {
            pages[i]->in_use = false;
            pages[i]->zeroed = false;
            mock_frees++;
        }
    }
}
#endif
