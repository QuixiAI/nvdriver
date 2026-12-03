/* Host tests of kernel-open/nvidia/rmapi_fb_bg_cpu.h, where the background VRAM scrubber's
 * passes run (module parameter vram_scrub_bg_cpu of rmapi_node.c), against the stand-ins of
 * fb_bg_cpu_mock.h: node init's scan (nv_rs_fb_bg_cpus_scan, its loop as compiled into the
 * module) and the lowest max_freq class on the layouts that matter, the CPU of each scrub
 * slot, the calls of the -2 path and of the default -1 without a class (EPYC, an ESXi guest)
 * against the legacy unbound workqueue path, and the calls of the placed paths under CPU hotplug and with a busy
 * work item; then the queue path against a stateful model of the kernel's workqueues
 * (wq_model.h): the item is busy on at most one workqueue and *last names it, after every step.
 * No kernel, no device. */
#include "fb_bg_cpu_mock.h"
#include "../../kernel-open/nvidia/rmapi_fb_bg_cpu.h"
#include "wq_model.h"

#define SLOTS NV_RS_FB_BG_SLOTS
_Static_assert(SLOTS == 8U, "the expected slot CPUs below are for 8 scrub slots");
#define KHZ(mhz) ((mhz) * 1000U)
/* nv_rs_fb_bg, the workqueue rmapi_node.c allocates for -1 with a class and for N. */
#define PLACED (&mock_placed)
/* usecs_to_jiffies of the stand-ins. */
#define J(us) (3UL * (us) + 7UL)

static int cases;

/* CPUs isolated by isolcpus=, nohz_full= or a cpuset partition (rmapi_node.c
 * nv_rs_fb_bg_cpu_isolated, which the scan asks of every online CPU). */
static bool isolated_cpu[MOCK_CPUS];

/* Legacy unbound nv_rs_fb_bg_queue reference (kernel-open/nvidia/rmapi_node.c), verbatim past its lock
 * assertion and its slot and live checks, which rmapi_node.c keeps unchanged before it calls
 * nv_rs_fb_bg_queue_slot; the work items are the test's. */
static struct delayed_work nv_rs_fb_bg_work[SLOTS];
static void legacy_nv_rs_fb_bg_queue(u32 slot, u32 delay_us)
{
    if (delay_us)
        queue_delayed_work(system_unbound_wq, &nv_rs_fb_bg_work[slot],
                           usecs_to_jiffies(delay_us));
    else
        mod_delayed_work(system_unbound_wq, &nv_rs_fb_bg_work[slot], 0);
}

/* A machine of n CPUs, all online, the caller on CPU 0, preemption on, no call recorded. */
static void machine(unsigned int n)
{
    unsigned int i;

    assert(n <= MOCK_CPUS);
    nr_cpu_ids = n;
    for (i = 0; i < MOCK_CPUS; i++)
        mock_online[i] = i < n;
    memset(isolated_cpu, 0, sizeof(isolated_cpu));
    mock_this_cpu = 0;
    mock_preempt = 0;
    mock_reset_calls();
}

/* Stand-ins of the scan's callbacks, rmapi_node.c nv_rs_fb_bg_cpu_isolated and
 * nv_rs_fb_bg_cpu_max_khz: isolated_cpu[] and the max_freq table of the scan, in kHz (0: no
 * cpufreq policy). Each counts its calls; max_freq is asked only of online CPUs left in. */
static const unsigned int *scan_khz;
static unsigned int scan_isolated_calls, scan_khz_calls;

static bool scan_isolated(int cpu)
{
    assert(cpu >= 0 && (unsigned int)cpu < nr_cpu_ids && mock_online[cpu]);
    scan_isolated_calls++;
    return isolated_cpu[cpu];
}

static unsigned int scan_max_khz(unsigned int cpu)
{
    assert(cpu < nr_cpu_ids && mock_online[cpu] && !isolated_cpu[cpu]);
    scan_khz_calls++;
    return scan_khz[cpu];
}

/* nv_rs_fb_bg_cpu_init's scan, nv_rs_fb_bg_cpus_scan of the header, on a reset `c`, with `khz`
 * the max_freq of each CPU. Returns the class count (0: the -2 path). */
static unsigned int scan(struct nv_rs_fb_bg_cpus *c, const unsigned int *khz)
{
    enum nv_rs_fb_bg_verdict verdict;

    nv_rs_fb_bg_cpus_reset(c);
    scan_khz = khz;
    scan_isolated_calls = 0;
    scan_khz_calls = 0;
    verdict = nv_rs_fb_bg_cpus_scan(c, scan_isolated, scan_max_khz);
    assert(verdict == nv_rs_fb_bg_cpus_verdict(c));
    return nv_rs_fb_bg_cpus_class(c);
}

/* The CPU of each scrub slot under `param` (-1: system_unbound_wq), preemption off around each
 * pick as on the queue path. */
static void slot_cpus(int param, const struct nv_rs_fb_bg_cpus *c, unsigned int count, int *out)
{
    unsigned int s;

    for (s = 0; s < SLOTS; s++) {
        preempt_disable();
        out[s] = nv_rs_fb_bg_cpu_for_slot(param, s, c->cpu, count);
        preempt_enable();
        mock_reset_calls();
    }
    assert(mock_preempt == 0);
}

static void expect_slots(int param, const struct nv_rs_fb_bg_cpus *c, unsigned int count,
                         const int *want, const char *what)
{
    int got[SLOTS];
    unsigned int s;

    slot_cpus(param, c, count, got);
    for (s = 0; s < SLOTS; s++) {
        if (got[s] != want[s]) {
            fprintf(stderr, "%s: slot %u on CPU %d, expected %d\n", what, s, got[s], want[s]);
            assert(0);
        }
    }
    cases++;
}

/* Hybrid Intel Raptor Lake layout (i9-13900K): P-cores 0-7 and 12-15 at 5.5 GHz, 8-11 (two favored cores) at
 * 5.8 GHz, E-cores 16-31 at 4.3 GHz. */
static void layout_181(unsigned int *khz)
{
    unsigned int i;

    for (i = 0; i < 32; i++)
        khz[i] = i >= 16 ? KHZ(4300) : (i >= 8 && i <= 11) ? KHZ(5800) : KHZ(5500);
}

static const int no_cpu[SLOTS] = { -1, -1, -1, -1, -1, -1, -1, -1 };

/* Hybrid: the E-cores are the class; slots 0-7 on CPUs 16-23. */
static void test_hybrid_181(void)
{
    static const int want[SLOTS] = { 16, 17, 18, 19, 20, 21, 22, 23 };
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };

    machine(32);
    layout_181(khz);
    assert(scan(&c, khz) == 16);
    assert(nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_HYBRID);
    /* Two passes over the 32 online CPUs, each asking isolation and max_freq. */
    assert(scan_isolated_calls == 64 && scan_khz_calls == 64);
    assert(c.seen == 32 && c.missing == 0 && c.total == 16 && c.count == 16);
    assert(c.lo_khz == KHZ(4300) && c.hi_khz == KHZ(5800));
    assert(c.cpu[0] == 16 && c.cpu[15] == 31);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 16, want, "hybrid i9-13900K");
}

/* No wide max_freq gap (NV_RS_FB_BG_NO_GAP), so the -2 path: favored cores (5.1 of 5.3 GHz), a
 * core one bin low (4.8 of 5.0 GHz), and i9-13900K loaded while its E-cores are offline (5.5 of 5.8
 * GHz). At exactly 85 % of the highest the gap is wide, a kHz above it is not. */
static void test_not_hybrid(void)
{
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int i;

    machine(10);
    for (i = 0; i < 10; i++)
        khz[i] = i < 2 ? KHZ(5300) : KHZ(5100);
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_GAP);
    assert(c.total == 0 && c.count == 0);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 0, no_cpu, "favored cores");
    machine(16);
    for (i = 0; i < 16; i++)
        khz[i] = i == 9 ? KHZ(4800) : KHZ(5000);
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_GAP);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 0, no_cpu, "a core one bin low");
    machine(32);
    layout_181(khz);
    for (i = 16; i < 32; i++)
        mock_online[i] = false;
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_GAP);
    assert(c.seen == 16 && c.lo_khz == KHZ(5500) && c.hi_khz == KHZ(5800));
    /* No wide gap: one pass, over the 16 online CPUs only. */
    assert(scan_isolated_calls == 16 && scan_khz_calls == 16);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 0, no_cpu, "i9-13900K, E-cores offline at load");
    /* The bound: 4250000 of 5000000 kHz is 85 %. */
    machine(4);
    khz[0] = 5000000U;
    khz[1] = 4250000U;
    khz[2] = 4462500U; /* 105 % of the lowest: in the class */
    khz[3] = 4462501U; /* above it: not */
    assert(scan(&c, khz) == 2 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_HYBRID);
    assert(c.cpu[0] == 1 && c.cpu[1] == 2 && c.total == 2);
    cases++;
    khz[1] = 4250001U;
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_GAP);
    cases++;
}

/* The class is every CPU within 5 % of the lowest max_freq: E-core clusters a bin or two apart
 * stay one class, three bins apart only the slowest is; a CPU whose policy went away between the
 * two passes is not taken, and a second pass that takes none is the -2 path. */
static void test_class_band(void)
{
    static const int one_class[SLOTS] = { 16, 17, 18, 19, 20, 21, 22, 23 };
    static const int slow_cluster[SLOTS] = { 24, 25, 26, 27, 28, 29, 30, 31 };
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int i;

    machine(32);
    layout_181(khz);
    for (i = 24; i < 32; i++)
        khz[i] = KHZ(4200);
    assert(scan(&c, khz) == 16 && c.lo_khz == KHZ(4200) && c.cpu[0] == 16 && c.cpu[8] == 24);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 16, one_class, "E-core clusters a bin apart");
    for (i = 24; i < 32; i++)
        khz[i] = KHZ(4100);
    assert(scan(&c, khz) == 16);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 16, one_class, "E-core clusters two bins apart");
    for (i = 24; i < 32; i++)
        khz[i] = KHZ(4000);
    assert(scan(&c, khz) == 8 && c.total == 8 && c.cpu[0] == 24);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 8, slow_cluster, "E-core clusters three bins apart");
    /* Second pass: a CPU with no policy any more is left out; none taken: no class. */
    nv_rs_fb_bg_cpus_reset(&c);
    nv_rs_fb_bg_cpus_add(&c, KHZ(5800));
    nv_rs_fb_bg_cpus_add(&c, KHZ(4300));
    assert(nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_HYBRID);
    nv_rs_fb_bg_cpus_take(&c, 0, KHZ(5800));
    nv_rs_fb_bg_cpus_take(&c, 1, 0);
    assert(c.total == 0 && nv_rs_fb_bg_cpus_class(&c) == 0);
    nv_rs_fb_bg_cpus_take(&c, 1, KHZ(4300));
    assert(c.total == 1 && nv_rs_fb_bg_cpus_class(&c) == 1 && c.cpu[0] == 1);
    cases++;
}

/* Isolated CPUs are left out: with E-cores 24-31 isolated the class is 16-23; with every E-core
 * isolated the P-cores alone have no wide max_freq gap; with every CPU isolated there is no CPU.
 * An isolated CPU that is offline is not counted. */
static void test_isolated(void)
{
    static const int ecores_16_23[SLOTS] = { 16, 17, 18, 19, 20, 21, 22, 23 };
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int i;

    machine(32);
    layout_181(khz);
    for (i = 24; i < 32; i++)
        isolated_cpu[i] = true;
    assert(scan(&c, khz) == 8 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_HYBRID);
    assert(c.isolated == 8 && c.seen == 24 && c.total == 8 && c.cpu[0] == 16 && c.cpu[7] == 23);
    /* Both passes ask every online CPU whether it is isolated, and max_freq of the 24 others
     * only (scan_max_khz fails if asked of an isolated one). */
    assert(scan_isolated_calls == 64 && scan_khz_calls == 48);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 8, ecores_16_23, "E-cores 24-31 isolated");
    for (i = 16; i < 32; i++)
        isolated_cpu[i] = true;
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_GAP);
    assert(c.isolated == 16 && c.seen == 16 && c.lo_khz == KHZ(5500));
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 0, no_cpu, "every E-core isolated");
    for (i = 0; i < 32; i++)
        isolated_cpu[i] = true;
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_CPU);
    assert(c.isolated == 32 && c.seen == 0);
    cases++;
    machine(32);
    layout_181(khz);
    isolated_cpu[20] = true;
    mock_online[20] = false;
    assert(scan(&c, khz) == 15 && c.isolated == 0 && c.seen == 31);
    cases++;
}

/* No class, so the -2 path: one max_freq (EPYC), no cpufreq (ESXi guest), cpufreq for some
 * CPUs only, no online CPU. */
static void test_no_class(void)
{
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int i;

    /* EPYC 7302P: 32 CPUs at one max_freq. */
    machine(32);
    for (i = 0; i < 32; i++)
        khz[i] = KHZ(3300);
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_UNIFORM);
    assert(c.seen == 32 && c.missing == 0 && c.total == 0 && c.lo_khz == c.hi_khz);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 0, no_cpu, "uniform EPYC");
    /* ESXi hypervisor guest: no cpufreq driver, no policy for any CPU. */
    machine(32);
    memset(khz, 0, sizeof(khz));
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_CPUFREQ);
    assert(c.seen == 32 && c.missing == 32 && c.total == 0);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 0, no_cpu, "ESXi guest, no cpufreq");
    /* A policy for some CPUs only: the speed of the others is unknown. */
    machine(32);
    layout_181(khz);
    khz[20] = 0;
    assert(scan(&c, khz) == 0 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_CPUFREQ);
    assert(c.seen == 32 && c.missing == 1);
    cases++;
    /* Nothing online (an empty scan). */
    machine(32);
    layout_181(khz);
    for (i = 0; i < 32; i++)
        mock_online[i] = false;
    assert(scan(&c, khz) == 0 && c.seen == 0);
    assert(nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_NO_CPU);
    cases++;
}

/* A class of one CPU takes every slot; a class smaller than the slots wraps (slot % count): the
 * 2 LP E-cores of a Meteor Lake 155H take 4 slots each; a class past NV_RS_FB_BG_CLASS_MAX keeps
 * its first 64 CPUs. */
static void test_class_sizes(void)
{
    static const int one[SLOTS] = { 9, 9, 9, 9, 9, 9, 9, 9 };
    static const int lpe[SLOTS] = { 20, 21, 20, 21, 20, 21, 20, 21 };
    static const int three[SLOTS] = { 0, 1, 2, 0, 1, 2, 0, 1 };
    static const int big[SLOTS] = { 4, 5, 6, 7, 8, 9, 10, 11 };
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int i;

    machine(16);
    for (i = 0; i < 16; i++)
        khz[i] = i == 9 ? KHZ(3000) : KHZ(5000);
    assert(scan(&c, khz) == 1 && c.cpu[0] == 9 && c.total == 1);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 1, one, "single low-class CPU");
    /* Meteor Lake 155H: 6 P-cores (12 threads) at 4.8 GHz, 8 E-cores at 3.8 GHz, 2 LP E-cores at
     * 2.5 GHz (52 % of the highest). The class is the LP E-cores only: 3.8 GHz is past 105 % of
     * 2.5. */
    machine(22);
    for (i = 0; i < 22; i++)
        khz[i] = i < 12 ? KHZ(4800) : i < 20 ? KHZ(3800) : KHZ(2500);
    assert(scan(&c, khz) == 2 && nv_rs_fb_bg_cpus_verdict(&c) == NV_RS_FB_BG_HYBRID);
    assert(c.seen == 22 && c.total == 2 && c.cpu[0] == 20 && c.cpu[1] == 21);
    assert(c.lo_khz == KHZ(2500) && c.hi_khz == KHZ(4800));
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 2, lpe, "Meteor Lake 155H, 2 LP E-cores");
    machine(6);
    for (i = 0; i < 6; i++)
        khz[i] = i < 3 ? KHZ(3000) : KHZ(4500);
    assert(scan(&c, khz) == 3);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 3, three, "more slots than class CPUs");
    machine(100);
    for (i = 0; i < 100; i++)
        khz[i] = i < 4 ? KHZ(3500) : KHZ(2500);
    assert(scan(&c, khz) == NV_RS_FB_BG_CLASS_MAX);
    assert(c.total == 96 && c.count == 64 && c.cpu[0] == 4 && c.cpu[63] == 67);
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, NV_RS_FB_BG_CLASS_MAX, big, "class past 64");
}

/* N >= 0: CPU N while it is online; offline, or past nr_cpu_ids (never asked about: the
 * stand-in of cpu_online fails if it is), the -2 path. -2 and values below it pick no CPU. */
static void test_explicit_cpu(void)
{
    static const int five[SLOTS] = { 5, 5, 5, 5, 5, 5, 5, 5 };
    static const int zero[SLOTS] = { 0, 0, 0, 0, 0, 0, 0, 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };

    machine(32);
    nv_rs_fb_bg_cpus_reset(&c);
    expect_slots(5, &c, 0, five, "explicit CPU 5");
    expect_slots(0, &c, 0, zero, "explicit CPU 0");
    mock_online[5] = false;
    expect_slots(5, &c, 0, no_cpu, "explicit CPU 5 offline");
    expect_slots(32, &c, 0, no_cpu, "CPU 32 of 32");
    expect_slots(4096, &c, 0, no_cpu, "CPU 4096");
    expect_slots(INT_MAX, &c, 0, no_cpu, "CPU INT_MAX");
    expect_slots(NV_RS_FB_BG_CPU_UNBOUND, &c, 0, no_cpu, "-2");
    expect_slots(-3, &c, 0, no_cpu, "-3");
    expect_slots(INT_MIN, &c, 0, no_cpu, "INT_MIN");
}

/* A class CPU that went down after the scan: its slot takes a spare (a class CPU no slot owns,
 * cls[8 + slot % spares] first), then another slot's CPU, wrapping over the 8 owned CPUs only;
 * with no class CPU online, the -2 path. */
static void test_class_cpu_offline(void)
{
    static const int minus18[SLOTS] = { 16, 17, 26, 19, 20, 21, 22, 23 };
    static const int minus18_23[SLOTS] = { 16, 17, 26, 19, 20, 21, 22, 31 };
    static const int minus23_31[SLOTS] = { 16, 17, 18, 19, 20, 21, 22, 16 };
    static const int no_spares[SLOTS] = { 0, 2, 2, 0, 2, 2, 0, 2 };
    static const int two_spares[SLOTS] = { 8, 9, 2, 3, 4, 5, 6, 7 };
    static const int spare_9[SLOTS] = { 9, 9, 2, 3, 4, 5, 6, 7 };
    static const int owned_only[SLOTS] = { 2, 2, 2, 3, 4, 5, 6, 7 };
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int i;

    machine(32);
    layout_181(khz);
    assert(scan(&c, khz) == 16);
    mock_online[18] = false;
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 16, minus18, "class CPU 18 offline");
    mock_online[23] = false;
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 16, minus18_23, "class CPUs 18 and 23 offline");
    /* CPUs 23-31 offline: slot 7's CPU 23 and every spare are down, so slot 7 goes round the
     * owned CPUs 16-23 (cls[(7 + k) % 8], not % 16, which would ask only spares) to CPU 16. */
    mock_online[18] = true;
    for (i = 24; i < 32; i++)
        mock_online[i] = false;
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 16, minus23_31, "class CPUs 23-31 offline");
    for (i = 16; i < 32; i++)
        mock_online[i] = false;
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 16, no_cpu, "every class CPU offline");
    /* A class of 3: no spares, the other slots' CPUs. */
    machine(6);
    for (i = 0; i < 6; i++)
        khz[i] = i < 3 ? KHZ(3000) : KHZ(4500);
    assert(scan(&c, khz) == 3);
    mock_online[1] = false;
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 3, no_spares, "class of 3, CPU 1 offline");
    /* A class of 10: spares 8 and 9, slot 0 from 8 on, slot 1 from 9 on; then the owned CPUs. */
    machine(12);
    for (i = 0; i < 12; i++)
        khz[i] = i < 10 ? KHZ(3000) : KHZ(5000);
    assert(scan(&c, khz) == 10);
    mock_online[0] = false;
    mock_online[1] = false;
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 10, two_spares, "class of 10, CPUs 0 and 1 offline");
    mock_online[8] = false;
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 10, spare_9, "class of 10, spare 8 offline too");
    mock_online[9] = false;
    expect_slots(NV_RS_FB_BG_CPU_AUTO, &c, 10, owned_only, "class of 10, no spare online");
}

/* The recorded calls are those of `ref` (n of them), field by field. */
static void expect_same_calls(const struct mock_call *ref, unsigned int n, const char *what)
{
    unsigned int i;

    if (mock_ncalls != n) {
        fprintf(stderr, "%s: %u calls, legacy path made %u\n", what, mock_ncalls, n);
        assert(0);
    }
    for (i = 0; i < n; i++) {
        const struct mock_call *a = &mock_calls[i], *b = &ref[i];

        if (a->kind != b->kind || a->cpu != b->cpu || a->wq != b->wq || a->dw != b->dw ||
            a->arg != b->arg || a->preempt != b->preempt) {
            fprintf(stderr, "%s: call %u differs from legacy path\n", what, i);
            assert(0);
        }
    }
    cases++;
}

/* -2 (and below it, the default -1 without a class, and -1 or N without the module's
 * workqueue) makes exactly the legacy unbound calls for every slot and delay: system_unbound_wq, no
 * CPU, no preemption change, no work_busy, and the slot's nv_rs_fb_bg CPU is left at -1. */
static void test_unbound_calls_match_legacy(void)
{
    static const u32 delays[] = { 0, 1, 999, 1000, 1001, 4000, 250000, UINT32_MAX };
    static const int params[] = { NV_RS_FB_BG_CPU_UNBOUND, -3, INT_MIN };
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct mock_call ref[MOCK_MAX_CALLS];
    struct nv_rs_fb_bg_cpus c = { 0 }, classless[2] = { { 0 } };
    unsigned int nclassless[2];
    unsigned int n, nref, p, s, d, i, w, k;
    int last;

    machine(32);
    /* The default -1 on EPYC (one max_freq) and on the ESXi guest (no cpufreq): no class. */
    for (i = 0; i < 32; i++)
        khz[i] = KHZ(3300);
    nclassless[0] = scan(&classless[0], khz);
    assert(nclassless[0] == 0);
    assert(nv_rs_fb_bg_cpus_verdict(&classless[0]) == NV_RS_FB_BG_UNIFORM);
    memset(khz, 0, sizeof(khz));
    nclassless[1] = scan(&classless[1], khz);
    assert(nclassless[1] == 0);
    assert(nv_rs_fb_bg_cpus_verdict(&classless[1]) == NV_RS_FB_BG_NO_CPUFREQ);
    layout_181(khz);
    n = scan(&c, khz);
    assert(n == 16);
    for (s = 0; s < SLOTS; s++) {
        for (d = 0; d < sizeof(delays) / sizeof(delays[0]); d++) {
            mock_reset_calls();
            legacy_nv_rs_fb_bg_queue(s, delays[d]);
            nref = mock_ncalls;
            assert(nref == (delays[d] ? 2U : 1U));
            memcpy(ref, mock_calls, sizeof(ref[0]) * nref);
            /* A class exists (hybrid i9-13900K), and a workqueue or not (the module allocates none for -2):
             * -2 and below use neither. */
            for (p = 0; p < sizeof(params) / sizeof(params[0]); p++) {
                for (w = 0; w < 2; w++) {
                    mock_reset_calls();
                    last = -1;
                    nv_rs_fb_bg_queue_slot(params[p], s, &nv_rs_fb_bg_work[s], delays[d],
                                           w ? PLACED : NULL, c.cpu, n, &last);
                    assert(last == -1);
                    expect_same_calls(ref, nref, "-2 path");
                }
            }
            /* The default -1 where the CPUs have one max_freq (EPYC) or no cpufreq (the ESXi
             * guest): the same path, with no workqueue (node init allocates none then) and,
             * should one exist, with it. */
            for (k = 0; k < 2; k++) {
                for (w = 0; w < 2; w++) {
                    mock_reset_calls();
                    last = -1;
                    nv_rs_fb_bg_queue_slot(NV_RS_FB_BG_CPU_AUTO, s, &nv_rs_fb_bg_work[s],
                                           delays[d], w ? PLACED : NULL, classless[k].cpu,
                                           nclassless[k], &last);
                    assert(last == -1);
                    expect_same_calls(ref, nref, k ? "-1, no cpufreq" : "-1, one max_freq");
                }
            }
            /* -1 with a class and N = 5 without the workqueue (its allocation failed): the same
             * path. */
            for (p = 0; p < 2; p++) {
                mock_reset_calls();
                last = -1;
                nv_rs_fb_bg_queue_slot(p ? 5 : NV_RS_FB_BG_CPU_AUTO, s, &nv_rs_fb_bg_work[s],
                                       delays[d], NULL, c.cpu, n, &last);
                assert(last == -1);
                expect_same_calls(ref, nref, "-1 or N without the workqueue");
            }
        }
    }
    assert(mock_preempt == 0);
}

/* One expected call: kind, CPU (-1 where the kind has none), workqueue, argument. */
struct want {
    enum mock_kind kind;
    int cpu;
    const struct workqueue_struct *wq;
    unsigned long arg;
};
#define W(k, cpu, wq, arg) { (k), (cpu), (wq), (unsigned long)(arg) }
#define OFF W(M_PREEMPT_OFF, -1, NULL, 0)
#define ON W(M_PREEMPT_ON, -1, NULL, 0)
#define ONLINE(cpu, yes) W(M_ONLINE, (cpu), NULL, (yes))
#define BUSY(v) W(M_BUSY, -1, NULL, (v))
#define JIF(us) W(M_JIFFIES, -1, NULL, (us))
#define QUEUE(us) W(M_QUEUE, -1, system_unbound_wq, J(us))
#define MOD W(M_MOD, -1, system_unbound_wq, 0)
#define QUEUE_ON(cpu, us) W(M_QUEUE_ON, (cpu), PLACED, J(us))
#define MOD_ON(cpu) W(M_MOD_ON, (cpu), PLACED, 0)
#define QUEUE_ON_NOW(cpu) W(M_QUEUE_ON, (cpu), PLACED, 0)

/* The recorded calls are `w` (n of them), every queue call on `dw`; preemption is back on. */
static void expect_calls(const struct want *w, unsigned int n, const struct delayed_work *dw,
                         const char *what)
{
    unsigned int i;

    if (mock_ncalls != n) {
        fprintf(stderr, "%s: %u calls, expected %u\n", what, mock_ncalls, n);
        assert(0);
    }
    for (i = 0; i < n; i++) {
        const struct mock_call *m = &mock_calls[i];
        bool q = m->kind == M_QUEUE || m->kind == M_MOD || m->kind == M_QUEUE_ON ||
                 m->kind == M_MOD_ON;

        if (m->kind != w[i].kind || m->cpu != w[i].cpu || m->wq != w[i].wq ||
            m->arg != w[i].arg || (q && m->dw != dw) || (!q && m->dw != NULL)) {
            fprintf(stderr, "%s: call %u is kind %d cpu %d arg %lu, expected kind %d cpu %d "
                    "arg %lu\n", what, i, (int)m->kind, m->cpu, m->arg, (int)w[i].kind,
                    w[i].cpu, w[i].arg);
            assert(0);
        }
        /* Every call between the two preemption calls runs with preemption off. */
        if (i > 0 && i + 1 < n && w[0].kind == M_PREEMPT_OFF)
            assert(m->preempt == 1);
    }
    assert(mock_preempt == 0);
    mock_reset_calls();
    cases++;
}

/* -1 on hybrid i9-13900K: slot s on CPU 16 + s, nv_rs_fb_bg; the move from system_unbound_wq (never
 * queued) asks work_busy once; a delay goes through usecs_to_jiffies, 0 is mod_delayed_work_on;
 * once on nv_rs_fb_bg, no work_busy. */
static void test_auto_queues_on_the_class(void)
{
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int n, s;
    int last;

    machine(32);
    layout_181(khz);
    n = scan(&c, khz);
    mock_this_cpu = 8;
    for (s = 0; s < SLOTS; s++) {
        struct delayed_work *dw = &nv_rs_fb_bg_work[s];
        int cpu = 16 + (int)s;
        const struct want first[] = { OFF, ONLINE(cpu, 1), BUSY(0), JIF(1000),
                                      QUEUE_ON(cpu, 1000), ON };
        const struct want now[] = { OFF, ONLINE(cpu, 1), MOD_ON(cpu), ON };

        dw->work.busy = 0;
        last = -1;
        nv_rs_fb_bg_queue_slot(NV_RS_FB_BG_CPU_AUTO, s, dw, 1000, PLACED, c.cpu, n, &last);
        expect_calls(first, 6, dw, "-1 first queueing");
        assert(last == cpu);
        dw->work.busy = WORK_BUSY_PENDING | WORK_BUSY_RUNNING;
        nv_rs_fb_bg_queue_slot(NV_RS_FB_BG_CPU_AUTO, s, dw, 0, PLACED, c.cpu, n, &last);
        expect_calls(now, 4, dw, "-1 kick now");
        assert(last == cpu);
        dw->work.busy = 0;
    }
}

/* N = 9 under CPU hotplug: the item moves between system_unbound_wq and nv_rs_fb_bg only
 * while idle; busy, it stays where it is, on nv_rs_fb_bg on CPU 9 with no delay when CPU 9 is
 * down, never on this CPU (3). */
static void test_explicit_cpu_hotplug_and_busy_item(void)
{
    struct delayed_work *dw = &nv_rs_fb_bg_work[0];
    struct nv_rs_fb_bg_cpus c = { 0 };
    int last = -1;

    machine(16);
    nv_rs_fb_bg_cpus_reset(&c);
    mock_this_cpu = 3;
    /* CPU 9 down, never on nv_rs_fb_bg: the -2 calls, no work_busy. */
    {
        const struct want w[] = { OFF, ONLINE(9, 0), JIF(1000), QUEUE(1000), ON };

        mock_online[9] = false;
        dw->work.busy = WORK_BUSY_RUNNING;
        nv_rs_fb_bg_queue_slot(9, 0, dw, 1000, PLACED, c.cpu, 0, &last);
        expect_calls(w, 5, dw, "N down, unbound");
        assert(last == -1);
    }
    /* CPU 9 back up while the item is pending on system_unbound_wq: it stays there. */
    {
        const struct want w[] = { OFF, ONLINE(9, 1), BUSY(WORK_BUSY_PENDING), MOD, ON };

        mock_online[9] = true;
        dw->work.busy = WORK_BUSY_PENDING;
        nv_rs_fb_bg_queue_slot(9, 0, dw, 0, PLACED, c.cpu, 0, &last);
        expect_calls(w, 5, dw, "N up, busy on unbound");
        assert(last == -1);
    }
    /* Idle: it moves to CPU 9. */
    {
        const struct want w[] = { OFF, ONLINE(9, 1), BUSY(0), MOD_ON(9), ON };

        dw->work.busy = 0;
        nv_rs_fb_bg_queue_slot(9, 0, dw, 0, PLACED, c.cpu, 0, &last);
        expect_calls(w, 5, dw, "N up, idle");
        assert(last == 9);
    }
    /* CPU 9 goes down while the item runs there: nv_rs_fb_bg on CPU 9, the delay dropped (no
     * timer on a CPU that is down; it runs again in the pool it runs in). */
    {
        const struct want w[] = { OFF, ONLINE(9, 0), BUSY(WORK_BUSY_RUNNING), QUEUE_ON_NOW(9),
                                  ON };

        mock_online[9] = false;
        dw->work.busy = WORK_BUSY_RUNNING;
        nv_rs_fb_bg_queue_slot(9, 0, dw, 250, PLACED, c.cpu, 0, &last);
        expect_calls(w, 5, dw, "N down, busy on nv_rs_fb_bg");
        assert(last == 9);
    }
    /* A kick for now while it is pending there: queued, not modded, so it stays where it is. */
    {
        const struct want w[] = { OFF, ONLINE(9, 0), BUSY(WORK_BUSY_PENDING), QUEUE_ON_NOW(9),
                                  ON };

        dw->work.busy = WORK_BUSY_PENDING;
        nv_rs_fb_bg_queue_slot(9, 0, dw, 0, PLACED, c.cpu, 0, &last);
        expect_calls(w, 5, dw, "N down, pending on nv_rs_fb_bg, kick now");
        assert(last == 9);
    }
    /* Idle again, CPU 9 still down: back to system_unbound_wq with the -2 calls. */
    {
        const struct want w[] = { OFF, ONLINE(9, 0), BUSY(0), JIF(250), QUEUE(250), ON };

        dw->work.busy = 0;
        nv_rs_fb_bg_queue_slot(9, 0, dw, 250, PLACED, c.cpu, 0, &last);
        expect_calls(w, 6, dw, "N down, idle");
        assert(last == -1);
    }
    /* A CPU past nr_cpu_ids is never asked about. */
    {
        const struct want w[] = { OFF, MOD, ON };

        nv_rs_fb_bg_queue_slot(16, 0, dw, 0, PLACED, c.cpu, 0, &last);
        expect_calls(w, 3, dw, "N past nr_cpu_ids");
        assert(last == -1);
    }
}

/* -1 when class CPUs go down after the scan: slot 0 moves to the first spare, CPU 24, on the
 * same workqueue (no work_busy, also while busy); with every class CPU down (asked in the order
 * own, spares, other slots') and the item running, a poke's delay is dropped and it stays on
 * nv_rs_fb_bg on the CPU it was placed on last (24), never on this CPU (8); idle, the -2 calls. */
static void test_auto_class_cpus_going_down(void)
{
    unsigned int khz[MOCK_CPUS] = { 0 };
    struct delayed_work *dw = &nv_rs_fb_bg_work[0];
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int n, i;
    int last = -1;

    machine(32);
    layout_181(khz);
    n = scan(&c, khz);
    mock_this_cpu = 8;
    {
        const struct want w[] = { OFF, ONLINE(16, 1), BUSY(0), MOD_ON(16), ON };

        dw->work.busy = 0;
        nv_rs_fb_bg_queue_slot(NV_RS_FB_BG_CPU_AUTO, 0, dw, 0, PLACED, c.cpu, n, &last);
        expect_calls(w, 5, dw, "-1 slot 0");
        assert(last == 16);
    }
    {
        const struct want w[] = { OFF, ONLINE(16, 0), ONLINE(24, 1), JIF(1000),
                                  QUEUE_ON(24, 1000), ON };

        mock_online[16] = false;
        dw->work.busy = WORK_BUSY_RUNNING;
        nv_rs_fb_bg_queue_slot(NV_RS_FB_BG_CPU_AUTO, 0, dw, 1000, PLACED, c.cpu, n, &last);
        expect_calls(w, 6, dw, "-1 CPU 16 down");
        assert(last == 24);
    }
    {
        static const int order[16] = { 16, 24, 25, 26, 27, 28, 29, 30, 31,
                                       17, 18, 19, 20, 21, 22, 23 };
        struct want w[20];

        for (i = 16; i < 32; i++)
            mock_online[i] = false;
        w[0] = (struct want)OFF;
        for (i = 0; i < 16; i++)
            w[1 + i] = (struct want)ONLINE(order[i], 0);
        w[17] = (struct want)BUSY(WORK_BUSY_RUNNING);
        w[18] = (struct want)QUEUE_ON_NOW(24);
        w[19] = (struct want)ON;
        nv_rs_fb_bg_queue_slot(NV_RS_FB_BG_CPU_AUTO, 0, dw, 1000, PLACED, c.cpu, n, &last);
        expect_calls(w, 20, dw, "-1 every class CPU down, busy");
        assert(last == 24);
        dw->work.busy = 0;
        w[17] = (struct want)BUSY(0);
        w[18] = (struct want)MOD;
        w[19] = (struct want)ON;
        nv_rs_fb_bg_queue_slot(NV_RS_FB_BG_CPU_AUTO, 0, dw, 0, PLACED, c.cpu, n, &last);
        expect_calls(w, 20, dw, "-1 every class CPU down, idle");
        assert(last == -1);
    }
}

/* One kick through nv_rs_fb_bg_queue_slot with the workqueue model on: the model's rule holds
 * after it, and the item is pending (a kick is never lost). */
static void model_kick(int param, unsigned int slot, unsigned int delay_us,
                       const struct nv_rs_fb_bg_cpus *c, unsigned int count, int *last,
                       const char *what)
{
    nv_rs_fb_bg_queue_slot(param, slot, &nv_rs_fb_bg_work[slot], delay_us, PLACED, c->cpu, count,
                           last);
    assert(mock_preempt == 0);
    model_check(*last, what);
    assert(model_pending() >= 0);
    mock_reset_calls();
}

/* The workqueue model on the review's case: N = 16, CPU 16 goes down while the slot runs there,
 * and a poke (1000 us) comes from P-core 3 before the run ends (r = 1: the run ends between
 * work_busy and the queue call). The item stays on nv_rs_fb_bg in CPU 16's pool with no timer,
 * runs again there (on unbound workers while CPU 16 is down), never on CPU 3; idle, it goes to
 * system_unbound_wq, and back to CPU 16 once that is up and the item idle. */
static void test_model_poke_while_cpu_goes_down(void)
{
    struct delayed_work *dw = &nv_rs_fb_bg_work[0];
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int r;

    for (r = 0; r < 2; r++) {
        int last = -1;

        machine(32);
        nv_rs_fb_bg_cpus_reset(&c);
        model_on(dw, r + 1);
        model.placed[16] = true;
        mock_this_cpu = 3;
        model_kick(16, 0, 0, &c, 0, &last, "N=16 first kick");
        assert(last == 16 && model.q[1].pool == 16 && model.q[1].timer_cpu == -1);
        assert(model_start() && model.q[1].run_pool == 16);
        model_cpu_down(16);
        if (r)
            model.race_once = MODEL_FINISH;
        model_kick(16, 0, 1000, &c, 0, &last, "N=16 poke, CPU 16 down, run on");
        assert(last == 16 && model_pending() == 1);
        assert(model.q[1].timer_cpu == -1 && model.q[1].pool == 16);
        assert(model.q[1].running == !r && !model.q[0].running);
        if (!r) {
            assert(!model_start());
            assert(model_finish());
        }
        assert(model_start() && model.q[1].run_pool == 16);
        assert(model_finish());
        model_check(last, "N=16 second run");
        model_kick(16, 0, 1000, &c, 0, &last, "N=16 poke, CPU 16 down, idle");
        assert(last == -1 && model_pending() == 0 && model.q[0].timer_cpu == 3);
        assert(model_fire() && model_start() && model_finish());
        model_cpu_up(16);
        model_kick(16, 0, 0, &c, 0, &last, "N=16 up again, idle");
        assert(last == 16 && model_pending() == 1 && model.q[1].pool == 16);
        model_off();
        cases++;
    }
}

/* Random walks of the workqueue model under nv_rs_fb_bg_queue_slot(`param`) on `ncpu` CPUs
 * (max_freq `khz` for -1): kicks with a delay of 0, 250 or 1000 us from any online CPU, timer
 * expiries, worker starts and run ends (also in the window between work_busy and the queue
 * call, model.race_pct), and a CPU of `hot` going down (`down_pct` % of those steps) or up.
 * After every step model_check holds; after every kick the item is pending. The walks together
 * must reach kicks with the item busy on nv_rs_fb_bg and no placed CPU online, and moves of an
 * idle item both ways, or the case fails. */
static void model_walks(const char *what, unsigned int ncpu, const unsigned int *khz, int param,
                        const int *hot, unsigned int nhot, unsigned int down_pct,
                        unsigned int seed0)
{
    static const unsigned int delays[] = { 0, 250, 1000 };
    unsigned long stays = 0, to_unbound = 0, to_placed = 0, races = 0;
    struct nv_rs_fb_bg_cpus c = { 0 };
    unsigned int seed, step, count, k;

    for (seed = 0; seed < 8; seed++) {
        unsigned int slot = seed % SLOTS;
        int last = -1;

        machine(ncpu);
        nv_rs_fb_bg_cpus_reset(&c);
        count = param == NV_RS_FB_BG_CPU_AUTO ? scan(&c, khz) : 0;
        assert(param != NV_RS_FB_BG_CPU_AUTO || count);
        model_on(&nv_rs_fb_bg_work[slot], seed0 + seed);
        model.race_pct = 30;
        if (param >= 0)
            model.placed[param] = true;
        for (k = 0; k < count; k++)
            model.placed[c.cpu[k]] = true;
        for (step = 0; step < 4000; step++, model.steps++) {
            unsigned int op = model_rand(10);

            do
                mock_this_cpu = model_rand(ncpu);
            while (!mock_online[mock_this_cpu]);
            if (op < 4) {
                bool idle = model_pending() < 0 && !model.q[0].running && !model.q[1].running;
                bool busy_placed = model.q[1].pending || model.q[1].running;
                bool none_up = true;
                int before = last;

                for (k = 0; k < ncpu; k++)
                    if (model.placed[k] && mock_online[k])
                        none_up = false;
                model_kick(param, slot, delays[model_rand(3)], &c, count, &last, what);
                stays += busy_placed && none_up;
                to_unbound += idle && before >= 0 && model_pending() == 0;
                to_placed += idle && before < 0 && model_pending() == 1;
            } else if (op < 6) {
                model_fire();
            } else if (op == 6) {
                model_start();
            } else if (op == 7) {
                model_finish();
            } else {
                unsigned int x = (unsigned int)hot[model_rand(nhot)];

                if (model_rand(100) < down_pct)
                    model_cpu_down(x);
                else
                    model_cpu_up(x);
            }
            model_check(last, what);
            mock_reset_calls();
        }
        races += model.races;
        model_off();
    }
    if (!stays || !to_unbound || !to_placed || !races) {
        fprintf(stderr, "%s: the walks reached %lu kicks busy with no placed CPU up, %lu moves "
                "to system_unbound_wq, %lu to nv_rs_fb_bg, %lu window events\n", what, stays,
                to_unbound, to_placed, races);
        assert(0);
    }
    cases++;
}

static void test_model_walks(void)
{
    static const int hot_n9[] = { 9, 3, 12 };
    static const int hot_rpl[] = { 16, 17, 18, 19, 20, 21, 22, 23,
                                   24, 25, 26, 27, 28, 29, 30, 31 };
    static const int hot_3[] = { 3, 4, 5, 1 };
    static const int hot_10[] = { 2, 3, 4, 5, 6, 7, 8, 9, 10, 11 };
    unsigned int khz[MOCK_CPUS] = { 0 };
    unsigned int i;

    model_walks("model N=9", 16, khz, 9, hot_n9, 3, 50, 100);
    layout_181(khz);
    model_walks("model -1 i9-13900K", 32, khz, NV_RS_FB_BG_CPU_AUTO, hot_rpl, 16, 85, 200);
    for (i = 0; i < 6; i++)
        khz[i] = i < 3 ? KHZ(4500) : KHZ(3000);
    model_walks("model -1 class of 3", 6, khz, NV_RS_FB_BG_CPU_AUTO, hot_3, 4, 60, 300);
    for (i = 0; i < 12; i++)
        khz[i] = i < 2 ? KHZ(5000) : KHZ(3000);
    model_walks("model -1 class of 10", 12, khz, NV_RS_FB_BG_CPU_AUTO, hot_10, 10, 80, 400);
}

int main(void)
{
    test_hybrid_181();
    test_not_hybrid();
    test_class_band();
    test_isolated();
    test_no_class();
    test_class_sizes();
    test_explicit_cpu();
    test_class_cpu_offline();
    test_unbound_calls_match_legacy();
    test_auto_queues_on_the_class();
    test_explicit_cpu_hotplug_and_busy_item();
    test_auto_class_cpus_going_down();
    test_model_poke_while_cpu_goes_down();
    test_model_walks();
    printf("{\"fb_bg_cpu_mock_cases_passed\":%d,\"hardware_exercised\":false}\n", cases);
    return 0;
}
