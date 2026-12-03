/* Host test of the page-table pool run helpers of kernel-open/nvidia/uvm_node.c (the pt=1
 * PTE-write fix): nv_rs_uvm_pt_io_run, nv_rs_uvm_pt_io_zero_qwords, nv_rs_uvm_pt_io_zero,
 * nv_rs_uvm_pt_io_write64 and nv_rs_uvm_pt_io_write64_batch, cut from the source by
 * tools/check_uvm_pt_io.sh into target/uvm-pt-io/uvm_pt_io_helpers.c and compiled here with a
 * writeq that logs (offset, value) in program order and then stores, and a wmb() that logs a
 * fence. The destination page sits between two PROT_NONE pages and each run's values end at a
 * PROT_NONE page, so a store outside the page or a read past the last value faults.
 *
 * The rule a run must meet is the one uvm_node.rs's host stand-ins use (pt_io_run_fits, held to
 * the same expression by pt_io_run_fits_is_the_c_helpers_rule): the offset is 8-byte aligned and
 * offset / 8 + count <= 512. For every offset 0..4200 and every count 0..520:
 *  - a run that meets it stores exactly what count calls of nv_rs_uvm_pt_io_write64 store (the
 *    per-entry path the fix replaced): the same offsets and values in the same order, no fence;
 *  - a run that does not stores nothing (the C helper drops it whole);
 * the same for nv_rs_uvm_pt_io_zero_qwords against per-entry zero stores. Counts whose
 * count * 8 overflows, offsets far past the page, a NULL page and NULL values store nothing.
 * nv_rs_uvm_pt_io_zero stores 512
 * zero qwords in ascending order, then one fence, and nothing else (a byte-wise memset_io there
 * cost 117 us per page in an ESXi hypervisor guest). No kernel, no device. */
#define _GNU_SOURCE
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

typedef uint64_t u64;
typedef uint32_t u32;
typedef uint8_t u8;
#define __iomem
#define NV_RS_UVM_PT_PAGE 4096U

struct pt_event {
    u64 off;
    u64 val;
    int fence;
};

#define MAX_EVENTS 1024
static struct pt_event *ev_log;
static int ev_n;
static u8 *page; /* the 4 KiB destination, PROT_NONE on both sides */

static void writeq(u64 val, volatile void *addr)
{
    if (ev_n < MAX_EVENTS) {
        ev_log[ev_n].off = (u64)((uintptr_t)addr - (uintptr_t)page);
        ev_log[ev_n].val = val;
        ev_log[ev_n].fence = 0;
    }
    ev_n++;
    *(volatile u64 *)addr = val;
}

static void pt_fence(void)
{
    if (ev_n < MAX_EVENTS) {
        ev_log[ev_n].off = 0;
        ev_log[ev_n].val = 0;
        ev_log[ev_n].fence = 1;
    }
    ev_n++;
}
#define wmb() pt_fence()

#include "uvm_pt_io_helpers.c"

static struct pt_event ref_log[MAX_EVENTS], new_log[MAX_EVENTS];
static long checks, fails;

#define FAIL(...)                                                                              \
    do {                                                                                       \
        fails++;                                                                               \
        if (fails <= 20) {                                                                     \
            printf("FAIL: " __VA_ARGS__);                                                      \
            printf("\n");                                                                      \
        }                                                                                      \
    } while (0)

/* The reference rule (uvm_node.rs pt_io_run_fits_is_the_c_helpers_rule uses the same). */
static int run_fits(u32 off, u32 count)
{
    return off % 8U == 0 && (u64)off / 8U + count <= 512U;
}

static void begin(struct pt_event *log)
{
    ev_log = log;
    ev_n = 0;
}

static int same_log(const struct pt_event *a, int na, const struct pt_event *b, int nb)
{
    int i;

    if (na != nb || na > MAX_EVENTS)
        return 0;
    for (i = 0; i < na; i++)
        if (a[i].off != b[i].off || a[i].val != b[i].val || a[i].fence != b[i].fence)
            return 0;
    return 1;
}

int main(void)
{
    /* counts whose count * 8 overflows u32, offsets far past the page */
    static const u32 far_count[] = { 0, 1, 2, 0x1fffffffU, 0x20000000U, 0x20000001U, 0x80000000U,
                                     0xffffffffU };
    static const u32 far_off[] = { 0, 8, 4088, 4096, 4104, 0x7ffffff8U, 0xfffffff8U, 0xffffffffU };
    static u8 after_ref[4096];
    u8 *dst_map, *src_map;
    const u64 *src_end;
    u32 off, c, i, k;
    int nref, ok;

    if (sysconf(_SC_PAGESIZE) != 4096) {
        printf("uvm-pt-io: page size is not 4096\n");
        return 2;
    }
    dst_map = mmap(NULL, 3 * 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    src_map = mmap(NULL, 2 * 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (dst_map == MAP_FAILED || src_map == MAP_FAILED || mprotect(dst_map, 4096, PROT_NONE) ||
        mprotect(dst_map + 2 * 4096, 4096, PROT_NONE) || mprotect(src_map + 4096, 4096, PROT_NONE)) {
        printf("uvm-pt-io: mmap or mprotect failed\n");
        return 2;
    }
    page = dst_map + 4096;
    src_end = (const u64 *)(src_map + 4096); /* the values of a run of c end here: src_end - c */
    for (i = 0; i < 512; i++)
        ((u64 *)src_map)[i] = 0x8000000000000001ULL ^ ((u64)i * 0x9e3779b97f4a7c15ULL);

    for (off = 0; off <= 4200; off++) {
        for (c = 0; c <= 520; c++) {
            /* c > 512 never fits; its values start the source page and must not be read */
            const u64 *vals = c <= 512 ? src_end - c : (const u64 *)src_map;

            if (!run_fits(off, c)) {
                begin(new_log);
                nv_rs_uvm_pt_io_write64_batch(page, off, vals, c);
                nv_rs_uvm_pt_io_zero_qwords(page, off, c);
                checks += 2;
                if (ev_n != 0)
                    FAIL("offset %u count %u does not fit, %d stores", off, c, ev_n);
                continue;
            }
            /* the batch against c per-entry stores */
            memset(page, 0xa5, 4096);
            begin(ref_log);
            for (i = 0; i < c; i++)
                nv_rs_uvm_pt_io_write64(page, off + 8 * i, vals[i]);
            nref = ev_n;
            memcpy(after_ref, page, 4096);
            memset(page, 0xa5, 4096);
            begin(new_log);
            nv_rs_uvm_pt_io_write64_batch(page, off, vals, c);
            checks++;
            if (!same_log(ref_log, nref, new_log, ev_n) || memcmp(after_ref, page, 4096))
                FAIL("batch offset %u count %u: %d stores, per-entry path %d, or other bytes", off, c,
                     ev_n, nref);
            /* the zero run against c per-entry zero stores */
            memset(page, 0x5a, 4096);
            begin(ref_log);
            for (i = 0; i < c; i++)
                nv_rs_uvm_pt_io_write64(page, off + 8 * i, 0);
            nref = ev_n;
            memcpy(after_ref, page, 4096);
            memset(page, 0x5a, 4096);
            begin(new_log);
            nv_rs_uvm_pt_io_zero_qwords(page, off, c);
            checks++;
            if (!same_log(ref_log, nref, new_log, ev_n) || memcmp(after_ref, page, 4096))
                FAIL("zero run offset %u count %u: %d stores, per-entry path %d, or other bytes", off,
                     c, ev_n, nref);
        }
    }
    for (k = 0; k < sizeof(far_count) / sizeof(far_count[0]); k++) {
        for (i = 0; i < sizeof(far_off) / sizeof(far_off[0]); i++) {
            if (run_fits(far_off[i], far_count[k]))
                continue;
            begin(new_log);
            nv_rs_uvm_pt_io_write64_batch(page, far_off[i], (const u64 *)src_map, far_count[k]);
            nv_rs_uvm_pt_io_zero_qwords(page, far_off[i], far_count[k]);
            checks += 2;
            if (ev_n != 0)
                FAIL("offset 0x%x count 0x%x: %d stores", far_off[i], far_count[k], ev_n);
        }
    }
    begin(new_log);
    nv_rs_uvm_pt_io_write64_batch(NULL, 0, src_end - 1, 1);
    nv_rs_uvm_pt_io_write64_batch(page, 0, NULL, 1);
    nv_rs_uvm_pt_io_zero_qwords(NULL, 0, 1);
    nv_rs_uvm_pt_io_zero(NULL);
    checks++;
    if (ev_n != 0)
        FAIL("NULL page or values: %d stores", ev_n);
    /* the page zero: 512 ascending zero qwords, then one fence */
    memset(page, 0xff, 4096);
    begin(new_log);
    nv_rs_uvm_pt_io_zero(page);
    checks++;
    ok = ev_n == 513 && new_log[512].fence == 1;
    for (i = 0; ok && i < 512; i++)
        ok = new_log[i].fence == 0 && new_log[i].off == (u64)i * 8 && new_log[i].val == 0;
    for (i = 0; ok && i < 4096; i++)
        ok = page[i] == 0;
    if (!ok)
        FAIL("nv_rs_uvm_pt_io_zero: %d events, not 512 ascending zero qwords then one fence", ev_n);
    printf("uvm-pt-io: %s, %ld checks, %ld failures\n", fails ? "FAIL" : "PASS", checks, fails);
    return fails != 0;
}
