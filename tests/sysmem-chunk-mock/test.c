/* Host tests of kernel-open/nvidia/rmapi_sysmem_chunk.h (Part A stage 1, sysmem_large_pte=2)
 * against the mock buddy allocator in sysmem_chunk_mock.h. No kernel, no device. */
#include "sysmem_chunk_mock.h"
#include "../../kernel-open/nvidia/rmapi_sysmem_chunk.h"

static int cases;

static struct page *slots[MOCK_PAGES];

/* Every filled 512-page slot is one block, in VA order, 2 MiB aligned, split into
 * referenced, zeroed order-0 pages; the tail past `filled` is untouched. */
static void check_blocks(struct page **pages, u64 count, u64 filled)
{
    u64 i;

    assert(filled % NV_RS_SYSMEM_CHUNK_PAGES == 0 && filled <= count);
    for (i = 0; i < filled; i++) {
        struct page *head = pages[i - i % NV_RS_SYSMEM_CHUNK_PAGES];

        assert(head->pfn % NV_RS_SYSMEM_CHUNK_PAGES == 0);
        assert(head->split_head);
        assert(pages[i] == head + i % NV_RS_SYSMEM_CHUNK_PAGES);
        assert(pages[i]->pfn == head->pfn + i % NV_RS_SYSMEM_CHUNK_PAGES);
        assert(pages[i]->in_use && pages[i]->refcount == 1 && pages[i]->zeroed);
    }
    for (i = filled; i < count; i++)
        assert(pages[i] == NULL);
}

static void check_gfp(unsigned int calls)
{
    unsigned int c;

    for (c = 0; c < calls; c++) {
        gfp_t g = mock_gfp[c];

        assert(mock_order[c] == NV_RS_SYSMEM_CHUNK_ORDER);
        assert((g & __GFP_ZERO) && (g & __GFP_NOWARN) && (g & __GFP_NORETRY));
        assert(!(g & __GFP_DIRECT_RECLAIM) && !(g & __GFP_COMP));
        /* The rest of GFP_KERNEL stays: kswapd may be woken, IO and FS allowed. */
        assert((g & __GFP_KSWAPD_RECLAIM) && (g & __GFP_IO) && (g & __GFP_FS));
    }
}

/* Only mode 2, write-back, non-contiguous, 512 pages or more. */
static void test_eligibility(void)
{
    static const u64 counts[] = { 1, 16, 511, 512, 513, 1516, 2257, 16384 };
    u32 mode, cache;
    unsigned int k;
    int contig;

    for (mode = 0; mode < 4; mode++)
        for (cache = 0; cache < 3; cache++)
            for (contig = 0; contig < 2; contig++)
                for (k = 0; k < sizeof(counts) / sizeof(counts[0]); k++) {
                    bool want = mode == 2 && cache == 0 && !contig && counts[k] >= 512;

                    assert(nv_rs_sysmem_chunk_eligible(mode, cache, contig != 0, counts[k]) == want);
                }
    cases++;
}

/* The request must fit next to the whole pool; no overflow at the edges. */
static void test_budget(void)
{
    assert(nv_rs_sysmem_chunk_budget_ok(0, 0, 512, 512));
    assert(!nv_rs_sysmem_chunk_budget_ok(0, 1, 512, 512));
    assert(nv_rs_sysmem_chunk_budget_ok(100, 400, 524, 1024));
    assert(!nv_rs_sysmem_chunk_budget_ok(100, 400, 525, 1024));
    assert(!nv_rs_sysmem_chunk_budget_ok(2000, 0, 512, 1024));
    assert(!nv_rs_sysmem_chunk_budget_ok(0, 2000, 512, 1024));
    assert(!nv_rs_sysmem_chunk_budget_ok(UINT64_MAX, UINT64_MAX, UINT64_MAX, 1024));
    assert(!nv_rs_sysmem_chunk_budget_ok(1, 1, UINT64_MAX, UINT64_MAX));
    assert(nv_rs_sysmem_chunk_budget_ok(1, 1, UINT64_MAX - 2, UINT64_MAX));
    cases++;
}

/* Whole slots only, in VA order; the shapes of run 010113 (0x5ec000 and 0x8d1000 bytes)
 * leave their tails to the order-0 path. */
static void test_fill_shapes(void)
{
    static const u64 counts[] = { 511, 512, 513, 0x5ec000 / 4096, 0x8d1000 / 4096, 16384 };
    static const u64 blocks[] = { 0, 1, 1, 2, 4, 32 };
    unsigned int k;

    for (k = 0; k < sizeof(counts) / sizeof(counts[0]); k++) {
        bool failed = true;
        u64 got;

        mock_reset();
        memset(slots, 0, sizeof(slots));
        got = nv_rs_sysmem_chunk_fill(slots, counts[k], &failed);
        assert(!failed);
        assert(got == blocks[k] * NV_RS_SYSMEM_CHUNK_PAGES);
        assert(mock_calls == blocks[k] && mock_splits == blocks[k] && mock_resched == blocks[k]);
        check_blocks(slots, counts[k], got);
        check_gfp(mock_calls);
    }
    cases++;
}

/* After the first block that is not available, no further block is tried for the request. */
static void test_injected_failure(void)
{
    int at;

    for (at = 0; at < 4; at++) {
        bool failed = false;
        u64 got;

        mock_reset();
        memset(slots, 0, sizeof(slots));
        mock_fail_at = at;
        got = nv_rs_sysmem_chunk_fill(slots, 4 * NV_RS_SYSMEM_CHUNK_PAGES + 100, &failed);
        assert(failed);
        assert(got == (u64)at * NV_RS_SYSMEM_CHUNK_PAGES);
        assert(mock_calls == (unsigned int)at + 1 && mock_splits == (unsigned int)at);
        check_blocks(slots, 4 * NV_RS_SYSMEM_CHUNK_PAGES + 100, got);
        check_gfp(mock_calls);
    }
    /* No block anywhere (the buddy allocator has none): the request fills nothing. */
    {
        bool failed = false;
        u64 i;

        mock_reset();
        memset(slots, 0, sizeof(slots));
        for (i = 0; i < MOCK_PAGES; i += NV_RS_SYSMEM_CHUNK_PAGES)
            mock_mem[i + 7].in_use = true;
        assert(nv_rs_sysmem_chunk_fill(slots, 1024, &failed) == 0);
        assert(failed && mock_calls == 1 && mock_splits == 0);
    }
    cases++;
}

/* A block record's last put returns every page to the buddy allocator. A page a user
 * mapping still references (vm_insert_pages) stays until that reference goes, and no page
 * is released twice (the mock asserts on a put of a free page). */
static void test_release_to_buddy(void)
{
    bool failed;
    u64 got, i;
    struct page *held;

    mock_reset();
    memset(slots, 0, sizeof(slots));
    got = nv_rs_sysmem_chunk_fill(slots, 3 * NV_RS_SYSMEM_CHUNK_PAGES, &failed);
    assert(got == 3 * NV_RS_SYSMEM_CHUNK_PAGES && !failed);
    held = slots[600];
    held->refcount++;
    nv_rs_sysmem_chunk_release(slots, got);
    assert(mock_frees == got - 1);
    for (i = 0; i < got; i++)
        assert(slots[i] == held ? (slots[i]->in_use && slots[i]->refcount == 1)
                                : (!slots[i]->in_use && slots[i]->refcount == 0));
    release_pages(&held, 1);
    assert(mock_frees == got && !held->in_use);
    /* The freed blocks are whole again: the next request gets 2 MiB-aligned blocks back. */
    mock_cursor = 0;
    memset(slots, 0, sizeof(slots));
    got = nv_rs_sysmem_chunk_fill(slots, 3 * NV_RS_SYSMEM_CHUNK_PAGES, &failed);
    assert(got == 3 * NV_RS_SYSMEM_CHUNK_PAGES && !failed);
    check_blocks(slots, got, got);
    cases++;
}

int main(void)
{
    test_eligibility();
    test_budget();
    test_fill_shapes();
    test_injected_failure();
    test_release_to_buddy();
    printf("{\"sysmem_chunk_mock_cases_passed\":%d,\"hardware_exercised\":false}\n", cases);
    return 0;
}
