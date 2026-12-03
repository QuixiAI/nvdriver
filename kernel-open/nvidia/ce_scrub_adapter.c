// SPDX-License-Identifier: GPL-2.0
/*
 * Linux side of the kernel copy-engine VRAM scrubber (src/nvidia/kernel/ce_scrub.rs): the
 * vram_scrub_ce, vram_scrub_ce_lanes, vram_scrub_ce_mask and vram_scrub_sync_split module
 * parameters, its log lines (LCE->PCE map, lanes, self-tests, failures), CPU barriers around
 * GPFIFO/USERD publication and the BAR1 fill/verify loops of the load-time self-tests. The
 * lanes live in Rust.
 */
#include <linux/io.h>
#include <linux/kernel.h>
#include <linux/module.h>
#include <linux/moduleparam.h>
#include <linux/printk.h>
#include <linux/sched.h>
#include <linux/types.h>

/* On by default (the single-lane scrubber passed on the bench): GA100 by default, plus opt-in
 * GB202 when vram_scrub_ce_gb202=1; other chips log once and use BAR1. A bool, so vram_scrub_ce=1
 * command lines still parse. */
static bool vram_scrub_ce = true;
module_param(vram_scrub_ce, bool, 0444);
MODULE_PARM_DESC(vram_scrub_ce,
                 "Zero VRAM with kernel-owned physical-mode copy-engine channels (one per async "
                 "copy engine lane) on GA100 (and opt-in GB202 with vram_scrub_ce_gb202=1) GSP-RM "
                 "GPUs, each usable per session only after its guard-banded self-tests pass, "
                 "otherwise callers fall back to BAR1 (default: on; other chips use BAR1)");

/* Opt-in side-lane gate for GB202 Blackwell 2-lane async CE scrubbing (default: off). */
static bool vram_scrub_ce_gb202 = false;
module_param(vram_scrub_ce_gb202, bool, 0444);
MODULE_PARM_DESC(vram_scrub_ce_gb202,
                 "Opt-in kernel copy-engine VRAM scrubber on GB202 Blackwell GPUs (requires "
                 "vram_scrub_ce=1; default: 0, keeps BAR1 scrubbing on GB202)");

/* Lanes (channels on async copy engines with disjoint physical copy engines) per GPU. 1 is the
 * v1 single-channel scrubber. */
static unsigned int vram_scrub_ce_lanes = 8;
module_param(vram_scrub_ce_lanes, uint, 0444);
MODULE_PARM_DESC(vram_scrub_ce_lanes,
                 "Copy-engine scrubber lanes per GPU, 1-8 (default: 8; 1 is the single-channel "
                 "scrubber)");

/* Logical copy engines a lane may use (bit k = COPYk). GRCEs are never used. */
static unsigned int vram_scrub_ce_mask = 0x3fc;
module_param(vram_scrub_ce_mask, uint, 0444);
MODULE_PARM_DESC(vram_scrub_ce_mask,
                 "Logical copy engines the scrubber lanes may use, bit k = COPYk; GRCEs are never "
                 "used (default: 0x3fc, COPY2-COPY9)");

/* How a synchronous scrub is split over the ready lanes (ce_scrub_channel.rs plan_sync_scrub):
 * 0 the equal split over the idlest lanes, 1 water fill by the bytes each lane has queued.
 * Off by default until the bench decides. */
static unsigned int vram_scrub_sync_split;
module_param(vram_scrub_sync_split, uint, 0444);
MODULE_PARM_DESC(vram_scrub_sync_split,
                 "How a synchronous VRAM scrub is split over the copy-engine scrubber lanes: 0 "
                 "equal parts on the idlest lanes, 1 water fill by the bytes each lane still has "
                 "queued, so the whole scrub finishes first (default: 0)");

bool nv_rs_vram_scrub_ce(void);
bool nv_rs_vram_scrub_ce(void)
{
    return vram_scrub_ce;
}

u32 nv_rs_vram_scrub_sync_split(void);
u32 nv_rs_vram_scrub_sync_split(void)
{
    return vram_scrub_sync_split;
}

bool nv_rs_vram_scrub_ce_gb202(void);
bool nv_rs_vram_scrub_ce_gb202(void)
{
    return vram_scrub_ce_gb202;
}

u32 nv_rs_vram_scrub_ce_lanes(void);
u32 nv_rs_vram_scrub_ce_lanes(void)
{
    return clamp_t(unsigned int, vram_scrub_ce_lanes, 1U, 8U);
}

u32 nv_rs_vram_scrub_ce_mask(void);
u32 nv_rs_vram_scrub_ce_mask(void)
{
    return vram_scrub_ce_mask;
}

/* Orders CPU stores to the coherent ring and USERD before the next store (GP_PUT, doorbell). */
void nv_rs_ce_scrub_wmb(void);
void nv_rs_ce_scrub_wmb(void)
{
    wmb();
}

/* Orders the semaphore read before later reads of memory the copy engine wrote. */
void nv_rs_ce_scrub_rmb(void);
void nv_rs_ce_scrub_rmb(void)
{
    rmb();
}

/* Self-test pattern of 8-byte word `index`: never zero, distinct per word. */
static inline u64 nv_rs_ce_scrub_pattern(u64 seed, u64 index)
{
    return (seed ^ (index * 0x9e3779b97f4a7c15ULL)) | 0x8000000000000001ULL;
}

/* Fills [0, size) of a BAR1 window with the self-test pattern, then drains the
 * write-combining buffers and completes a non-posted read so the pattern is in VRAM. */
void nv_rs_ce_scrub_io_fill(void *io, u64 size, u64 seed);
void nv_rs_ce_scrub_io_fill(void *io, u64 size, u64 seed)
{
    u8 __iomem *base = (u8 __iomem *)io;
    u64 off;

    if (!io || !size || (size & 7ULL))
        return;
    for (off = 0; off < size; off += sizeof(u64)) {
        writeq(nv_rs_ce_scrub_pattern(seed, off >> 3), base + off);
        if ((off & 0x3ffffULL) == 0x3fff8ULL)
            cond_resched();
    }
    mb();
    (void)readq(base);
}

/* Reads [offset, offset + size) of a BAR1 window back and counts the 8-byte words that are not
 * zero (expect_zero) or not the self-test pattern. The first mismatch is reported. */
u64 nv_rs_ce_scrub_io_check(void *io, u64 offset, u64 size, u64 seed, bool expect_zero,
                            u64 *first_off, u64 *first_val);
u64 nv_rs_ce_scrub_io_check(void *io, u64 offset, u64 size, u64 seed, bool expect_zero,
                            u64 *first_off, u64 *first_val)
{
    u8 __iomem *base = (u8 __iomem *)io;
    u64 off, bad = 0;

    if (!io || !first_off || !first_val || (offset & 7ULL) || (size & 7ULL))
        return ~0ULL;
    *first_off = ~0ULL;
    *first_val = 0;
    for (off = offset; off < offset + size; off += sizeof(u64)) {
        u64 got = readq(base + off);
        u64 want = expect_zero ? 0ULL : nv_rs_ce_scrub_pattern(seed, off >> 3);

        if (got != want) {
            if (!bad) {
                *first_off = off;
                *first_val = got;
            }
            bad++;
        }
        if ((off & 0x3ffffULL) == 0x3fff8ULL)
            cond_resched();
    }
    return bad;
}

/* Log events of ce_scrub.rs (LOG_* there). */
void nv_rs_ce_scrub_log(u32 event, u32 gpu_id, u64 a, u64 b, u64 c, u64 d);
void nv_rs_ce_scrub_log(u32 event, u32 gpu_id, u64 a, u64 b, u64 c, u64 d)
{
    static const char *const fail_why[] = { "?", "timeout", "RC", "doorbell refused",
                                            "self-test" };
    static const char *const selftest_kind[] = { "?", "1 MiB body round", "whole-chunk round",
                                                 "large launch" };

    switch (event) {
    case 1:
        pr_info("nvidia_rs: gpu %08x: CE scrubber ready: %llu lane(s) on COPY mask 0x%llx "
                "(PCE mask 0x%llx), every lane's self-test exact (%s readback, %llu ns)\n",
                gpu_id, a, b, c & 0xffffffffULL,
                (c >> 32) ? "first lane full, others sampled" : "sampled", d);
        break;
    case 2: {
        u64 agg = d >> 32, solo = d & 0xffffffffULL;

        pr_info("nvidia_rs: gpu %08x: CE scrubber large-launch test: %llu lane(s) x %llu MiB "
                "at once in %llu ns = %llu.%02llu GB/s aggregate; one lane alone in %llu ns = "
                "%llu.%02llu GB/s; scaling x%llu.%02llu\n",
                gpu_id, a >> 32, a & 0xffffffffULL, b, agg / 100, agg % 100, c, solo / 100,
                solo % 100, solo ? agg / solo : 0, solo ? (agg * 100 / solo) % 100 : 0);
        break;
    }
    case 4:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber unavailable: setup step %llu failed "
                "(status 0x%llx, detail 0x%llx 0x%llx)\n",
                gpu_id, a, b, c, d);
        break;
    case 6:
        if ((b >> 32) == 0xffffffffULL)
            pr_warn("nvidia_rs: gpu %08x: CE scrubber lane %llu: round %llu timed out, the "
                    "lane never moved (ce_sema 0x%llx, host_sema 0x%llx, GP_GET/GP_PUT 0x%llx)\n",
                    gpu_id, b & 0xffffffffULL, a, c >> 32, c & 0xffffffffULL, d);
        else
            pr_warn("nvidia_rs: gpu %08x: CE scrubber lane %llu: round %llu timed out, the "
                    "lane last moved %llu ms ago (ce_sema 0x%llx, host_sema 0x%llx, "
                    "GP_GET/GP_PUT 0x%llx)\n",
                    gpu_id, b & 0xffffffffULL, a, b >> 32, c >> 32, c & 0xffffffffULL, d);
        break;
    case 8:
        pr_warn_ratelimited("nvidia_rs: gpu %08x: CE scrub of [0x%llx, +0x%llx) refused: "
                            "outside [0x%llx, 0x%llx) or not 4 KiB aligned\n",
                            gpu_id, a, b, c, d);
        break;
    case 9:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber client 0x%llx free failed (status 0x%llx); "
                "its DMA and page tables stay allocated until the GSP-RM session is gone\n",
                gpu_id, a, b);
        break;
    case 10:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber unavailable: GSP-RM session gone or doorbell "
                "refused (step %llu)\n",
                gpu_id, a);
        break;
    case 11:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber unavailable: BAR1 pattern did not land "
                "(%llu words wrong, first at +0x%llx = 0x%016llx)\n",
                gpu_id, a, b, c);
        break;
    case 14:
        pr_info("nvidia_rs: gpu %08x: CE scrubber large-launch test skipped for lanes 0x%llx "
                "(reason %llu: 1 no free VRAM, 2 outside the scrub bounds or BAR1, 3 BAR1 map "
                "failed); their launches stay capped at %llu KiB\n",
                gpu_id, c, a, b >> 10);
        break;
    case 15:
        pr_info("nvidia_rs: gpu %08x: CE scrubber lane %llu on COPY%llu: PCE mask 0x%llx, "
                "runlist %llu, chid %llu, token 0x%llx, interleave LOW status 0x%llx\n",
                gpu_id, a >> 32, a & 0xffffffffULL, b >> 32, c >> 32, c & 0xffffffffULL, d,
                b & 0xffffffffULL);
        break;
    case 16:
        if (d == 2)
            pr_warn("nvidia_rs: gpu %08x: CE scrubber LCE->PCE COPY%llu: rejected "
                    "(live PCE mask 0x%llx != planned 0x%llx)\n",
                    gpu_id, a, c >> 32, c & 0xffffffffULL);
        else if (d == 1)
            pr_info("nvidia_rs: gpu %08x: CE scrubber LCE->PCE COPY%llu: PCE mask 0x%llx "
                    "(cached; live query status 0x%llx)\n",
                    gpu_id, a, c, b);
        else if (b)
            pr_info("nvidia_rs: gpu %08x: CE scrubber LCE->PCE COPY%llu: query failed "
                    "(status 0x%llx)\n",
                    gpu_id, a, b);
        else
            pr_info("nvidia_rs: gpu %08x: CE scrubber LCE->PCE COPY%llu: PCE mask 0x%llx\n",
                    gpu_id, a, c);
        break;
    case 17:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber lane %llu (COPY%llu) failed: %s (0x%llx); "
                "rounds up to %llu done, channel free %s\n",
                gpu_id, a >> 32, a & 0xffffffffULL,
                (b >> 32) < ARRAY_SIZE(fail_why) ? fail_why[b >> 32] : "?", b & 0xffffffffULL,
                c, d ? "confirmed" : "NOT confirmed (its rounds are quarantined)");
        break;
    case 18:
        if (b == 2)
            pr_info("nvidia_rs: gpu %08x: CE scrubber on GB202 requires gsp_abi=580 "
                    "(gsp_abi=615 active, GSP chip family %llu): VRAM scrubbing uses BAR1\n",
                    gpu_id, a);
        else if (b == 1)
            pr_info("nvidia_rs: gpu %08x: CE scrubber on GB202 is opt-in (vram_scrub_ce_gb202=0, "
                    "GSP chip family %llu): VRAM scrubbing uses BAR1\n",
                    gpu_id, a);
        else
            pr_info("nvidia_rs: gpu %08x: CE scrubber supports GA100 and opt-in GB202 only "
                    "(GSP chip family %llu): VRAM scrubbing uses BAR1\n",
                    gpu_id, a);
        break;
    case 19:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber lane %llu (COPY%llu) left out: setup step %llu "
                "failed (status 0x%llx, detail 0x%llx)\n",
                gpu_id, a >> 32, a & 0xffffffffULL, b, c, d);
        break;
    case 20:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber lane %llu (COPY%llu) self-test %s wrong "
                "(words wrong %llu body/left, %llu guard, first at +0x%llx = 0x%016llx)\n",
                gpu_id, (a >> 32) & 0xffffULL, a & 0xffffffffULL,
                (a >> 48) < ARRAY_SIZE(selftest_kind) ? selftest_kind[a >> 48] : "?", b >> 32,
                b & 0xffffffffULL, c, d);
        break;
    case 21:
        pr_info("nvidia_rs: gpu %08x: CE scrubber lane %llu (COPY%llu) ready: launches up to "
                "%llu KiB, %s self-test readback, rate %llu MB/s "
                "(ce_sema 0x%llx, host_sema 0x%llx)\n",
                gpu_id, a >> 32, a & 0xffffffffULL, (b & 0x7fffffffffffffffULL) >> 10,
                (b >> 63) ? "full" : "sampled", d, c >> 32, c & 0xffffffffULL);
        break;
    case 22:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber unavailable for the session: breaker after "
                "lane %llu failed (%s; lane failures %llu, its free %s)\n",
                gpu_id, c, d < ARRAY_SIZE(fail_why) ? fail_why[d] : "?", a,
                b ? "confirmed" : "NOT confirmed");
        break;
    default:
        pr_warn("nvidia_rs: gpu %08x: CE scrubber event %u (0x%llx 0x%llx 0x%llx 0x%llx)\n",
                gpu_id, event, a, b, c, d);
        break;
    }
}
