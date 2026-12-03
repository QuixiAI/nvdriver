/* SPDX-License-Identifier: GPL-2.0 */
/* Where the background VRAM scrubber's passes run: module parameter vram_scrub_bg_cpu of
 * rmapi_node.c (nv_rs_fb_bg_queue, nv_rs_fb_bg_cpu_init).
 *
 *   -2: system_unbound_wq, with the calls of every build before the parameter.
 *   -1 auto, hybrid parts only: when the lowest cpufreq cpuinfo.max_freq of the online CPUs is
 *      at most NV_RS_FB_BG_GAP_PCT % of the highest (a 13900K: E-cores at 4.3 of 5.8 GHz, 74 %),
 *      the module's per-CPU workqueue nv_rs_fb_bg on a CPU of the lowest class, every CPU
 *      within NV_RS_FB_BG_BAND_PCT % of the lowest max_freq: scrub slot s on the class's CPU
 *      s % count; when that one is offline, on a spare class CPU (past the first 8, owned by no
 *      slot), then on another slot's (nv_rs_fb_bg_cpu_for_slot). Otherwise as -2: one max_freq,
 *      a smaller gap (favored cores; a core one bin low; a hybrid part loaded while its E-cores
 *      are offline, 5.5 of 5.8 GHz; a hybrid part whose gap is narrow, such as an Arrow Lake
 *      245K at 88.5 % or 225 at 89.8 %), no cpufreq for some CPU, or no class CPU online.
 *   N >= 0: nv_rs_fb_bg on CPU N while it is online, otherwise as -2.
 *   Below -2: as -2.
 * The default is -1 (see the hybrid CPU placement notes below). On a part with one max_freq or no cpufreq
 * (EPYC, an ESXi guest) it finds no class and makes exactly the -2 calls.
 * The scan leaves out the CPUs set aside by isolcpus= or nohz_full=, and those of an isolated
 * cpuset partition, as they stand at node init (rmapi_node.c nv_rs_fb_bg_cpu_isolated, not
 * asked again); an N naming one is warned about at init. That is narrower than 6.8's
 * wq_unbound_cpumask, the CPUs system_unbound_wq runs work on: workqueue.unbound_cpus=, writes to
 * the workqueue cpumask in sysfs and cpuset partitions made after load are not seen, so -1 can
 * still place passes on CPUs fenced off that way. Where those are in use, use -2, or an N
 * outside them.
 * A class has no minimum size. One CPU whose max_freq sits that far below the rest (a
 * firmware-limited core) is a class of 1 and takes all 8 slots; on a Meteor Lake 155H the class
 * is the 2 LP E-cores, 4 slots each (tests/fb-bg-cpu test_class_sizes). The passes serialize on
 * nv_rs_rmapi_lock in any case, but each then runs at that CPU's speed and starts only when that
 * CPU is free. -1 does not guard against it: the init line names the CPUs, and where they do
 * not suit, -2 or N is the choice.
 *
 * nv_rs_fb_bg (rmapi_node.c nv_rs_fb_bg_wq) is per-CPU and WQ_CPU_INTENSIVE. It is allocated at
 * node init only for -1 with a class and for N (-2 allocates nothing; without it the placed
 * paths fall back to -2), and destroyed at node exit after the work items are cancelled.
 * WQ_CPU_INTENSIVE keeps a pass out of the concurrency management of its CPU's pool: a long
 * pass holds back no other per-CPU work of that CPU, and it never gets the "hogged CPU ...
 * consider switching to WQ_UNBOUND" report of CONFIG_WQ_CPU_INTENSIVE_REPORT (y in Ubuntu 6.8),
 * which a pass of over 10 ms on system_long_wq would. Unbound workers are exempt, so -2 never
 * had it. A per-CPU workqueue because a module cannot confine an unbound one to the class on
 * 6.8 (apply_workqueue_attrs is not exported).
 *
 * The class is found once, at node init, by nv_rs_fb_bg_cpus_scan in two passes over the online
 * CPUs: the first (nv_rs_fb_bg_cpus_add) gives the lowest and highest max_freq and
 * nv_rs_fb_bg_cpus_verdict whether the gap between them is wide (NV_RS_FB_BG_HYBRID); only then
 * the second (nv_rs_fb_bg_cpus_take) takes the class.
 * Queueing (nv_rs_fb_bg_queue_slot) runs under nv_rs_rmapi_lock and never blocks: no
 * allocation, no cpufreq call, no CPU hotplug lock. CPU hotplug:
 *   - the online check and the queueing run with preemption off, and taking a CPU down needs
 *     stop_machine, so a CPU found online is still online when the work is queued on it;
 *   - work queued on a CPU that goes down afterwards is not lost: its timer migrates when the
 *     CPU dies, and the pool of a CPU that is down runs its work on unbound workers;
 *   - online does not mean a bound worker: around hotplug a CPU is online while its pool is
 *     disassociated (from workqueue_offline_cpu until the CPU is down, and from coming up until
 *     workqueue_online_cpu rebinds the pool), and work queued there in that window runs on
 *     unbound workers, as on a CPU that is down. Benign: the pass runs, only not bound to it.
 * A work item is non-reentrant only within one workqueue, and cancel_delayed_work_sync waits
 * only for its instance there, so a slot's work item changes workqueue only while it is
 * neither pending nor running (work_busy; only nv_rs_fb_bg_queue queues it, under the lock, so
 * an idle item stays idle until then). While it is busy it stays on the workqueue it was
 * queued on last: system_unbound_wq with the -2 calls, or nv_rs_fb_bg on the CPU chosen now, or,
 * with no placed CPU online, nv_rs_fb_bg on the CPU it was placed on last (`*last`, offline now)
 * with no delay. That leaves a pending item where it is (queue, not mod: a kick for now waits
 * out the pending delay, at most a poke's 1 ms) and requeues a running one in the pool it runs
 * in, to run again when this run ends; a delay is dropped, so no timer is armed on an offline
 * CPU. The pool of an offline CPU runs its work on unbound workers, as -2 does. The kicking CPU,
 * likely a P-core a GPU process runs on, is never used: queued there, the next runs of the item
 * would stay bound to it.
 *
 * -1 is the default so that on hybrid Intel parts (such as i9-13900K) the background scrubber
 * stays off P-cores where latency-sensitive GPU callers run, preventing P-core clock contention
 * during host allocations without triggering CONFIG_WQ_CPU_INTENSIVE_REPORT warnings (see
 * nv_rs_fb_bg above). The trade-off is that a pass holds nv_rs_rmapi_lock on an E-core (lower
 * single-core clock and IPC than a P-core); passing vram_scrub_bg_cpu=-2 restores the legacy
 * system_unbound_wq behavior.
 *
 * Kept free of kernel headers: rmapi_node.c includes it after them, and tests/fb-bg-cpu
 * supplies the kernel names it uses on the host (tools/test_pci_bridge.sh runs it). */
#ifndef NV_RS_RMAPI_FB_BG_CPU_H
#define NV_RS_RMAPI_FB_BG_CPU_H

/* The scrub slots, one work item each (rmapi_node.rs vram_scrub_bg.rs FB_BG_WORKERS). */
#define NV_RS_FB_BG_SLOTS 8U
#define NV_RS_FB_BG_CPU_UNBOUND (-2)
#define NV_RS_FB_BG_CPU_AUTO (-1)
/* -1 finds a class only when the lowest max_freq is at most this percentage of the highest:
 * the E-cores of a 13900K (4.3 of 5.8 GHz, 74 %) are one; favored cores (5.1 of 5.3 GHz), a core
 * one bin low (4.8 of 5.0 GHz) or the P-cores of a 13900K whose E-cores are offline (5.5 of 5.8
 * GHz) are not, and their passes stay on system_unbound_wq, free to use any idle CPU. The rule
 * asks for a wide gap, not for a hybrid part: one with a narrow gap, such as an Arrow Lake 245K
 * (88.5 %) or 225 (89.8 %), finds no class either and stays on -2, the safe side
 * (NV_RS_FB_BG_NO_GAP, logged as "lowest max_freq not at most 85% of highest"). */
#define NV_RS_FB_BG_GAP_PCT 85U
/* The class: every CPU within this percentage of the lowest max_freq, so E-core clusters a bin
 * or two apart stay one class. With the gap rule it never reaches the highest (1.05 * 0.85 < 1). */
#define NV_RS_FB_BG_BAND_PCT 105U
/* Class CPUs kept, the first ones taken: the 8 scrub slots own at most the first 8 (s % count),
 * the rest are spares that stand in first for those that are offline at queue time. */
#define NV_RS_FB_BG_CLASS_MAX 64U

/* The scan of the online CPUs for vram_scrub_bg_cpu=-1. */
struct nv_rs_fb_bg_cpus {
    unsigned int isolated; /* online CPUs left out as isolated (first pass) */
    unsigned int seen;     /* online CPUs added (first pass) */
    unsigned int missing;  /* of them, CPUs cpufreq gave no max_freq for */
    unsigned int lo_khz;   /* lowest max_freq added (kHz) */
    unsigned int hi_khz;   /* highest max_freq added (kHz) */
    unsigned int total;    /* CPUs taken into the class (second pass) */
    unsigned int count;    /* of them in cpu[], in the order taken */
    int cpu[NV_RS_FB_BG_CLASS_MAX];
};

/* What the first pass found: a wide max_freq gap (NV_RS_FB_BG_HYBRID; a hybrid part with a
 * narrow gap is NV_RS_FB_BG_NO_GAP), whose class the second pass takes, or why not. */
enum nv_rs_fb_bg_verdict {
    NV_RS_FB_BG_HYBRID,
    NV_RS_FB_BG_NO_CPU,     /* no CPU added: none online, or every one isolated */
    NV_RS_FB_BG_NO_CPUFREQ, /* a CPU cpufreq gave no max_freq for (no driver, as in most guests) */
    NV_RS_FB_BG_UNIFORM,    /* one max_freq */
    NV_RS_FB_BG_NO_GAP,     /* the lowest above NV_RS_FB_BG_GAP_PCT % of the highest */
};

static inline void nv_rs_fb_bg_cpus_reset(struct nv_rs_fb_bg_cpus *c)
{
    c->isolated = 0;
    c->seen = 0;
    c->missing = 0;
    c->lo_khz = 0;
    c->hi_khz = 0;
    c->total = 0;
    c->count = 0;
}

/* First pass: an online CPU that is isolated, left out of the scan (both passes skip it). */
static inline void nv_rs_fb_bg_cpus_skip(struct nv_rs_fb_bg_cpus *c)
{
    c->isolated++;
}

/* First pass: one online CPU's cpuinfo.max_freq in kHz (0: cpufreq has no policy for it). */
static inline void nv_rs_fb_bg_cpus_add(struct nv_rs_fb_bg_cpus *c, unsigned int max_khz)
{
    c->seen++;
    if (!max_khz) {
        c->missing++;
        return;
    }
    if (!c->lo_khz || max_khz < c->lo_khz)
        c->lo_khz = max_khz;
    if (max_khz > c->hi_khz)
        c->hi_khz = max_khz;
}

static inline enum nv_rs_fb_bg_verdict nv_rs_fb_bg_cpus_verdict(const struct nv_rs_fb_bg_cpus *c)
{
    if (!c->seen)
        return NV_RS_FB_BG_NO_CPU;
    if (c->missing)
        return NV_RS_FB_BG_NO_CPUFREQ;
    if (c->lo_khz == c->hi_khz)
        return NV_RS_FB_BG_UNIFORM;
    if ((unsigned long long)c->lo_khz * 100U >
        (unsigned long long)c->hi_khz * NV_RS_FB_BG_GAP_PCT)
        return NV_RS_FB_BG_NO_GAP;
    return NV_RS_FB_BG_HYBRID;
}

/* Second pass, after NV_RS_FB_BG_HYBRID: the same online CPUs in the same order, each with its
 * max_freq read again; one within NV_RS_FB_BG_BAND_PCT % of the lowest joins the class. */
static inline void nv_rs_fb_bg_cpus_take(struct nv_rs_fb_bg_cpus *c, int cpu,
                                         unsigned int max_khz)
{
    if (!max_khz ||
        (unsigned long long)max_khz * 100U > (unsigned long long)c->lo_khz * NV_RS_FB_BG_BAND_PCT)
        return;
    c->total++;
    if (c->count < NV_RS_FB_BG_CLASS_MAX)
        c->cpu[c->count++] = cpu;
}

/* The scan of node init (rmapi_node.c nv_rs_fb_bg_cpu_init), into `c` as reset by
 * nv_rs_fb_bg_cpus_reset; the caller holds cpus_read_lock, so both passes walk the same online
 * CPUs. First pass: each online CPU `isolated` names is skipped, every other one added with its
 * max_freq from `max_khz` (0: no cpufreq policy); then, on a wide gap only (NV_RS_FB_BG_HYBRID),
 * the second pass takes the class from the same CPUs, each max_freq read again. Returns the
 * first pass's verdict. The callbacks are rmapi_node.c's nv_rs_fb_bg_cpu_isolated and
 * nv_rs_fb_bg_cpu_max_khz; tests/fb-bg-cpu runs this loop with stand-ins of its own. */
static inline enum nv_rs_fb_bg_verdict
nv_rs_fb_bg_cpus_scan(struct nv_rs_fb_bg_cpus *c, bool (*isolated)(int cpu),
                      unsigned int (*max_khz)(unsigned int cpu))
{
    enum nv_rs_fb_bg_verdict verdict;
    unsigned int cpu;

    for_each_online_cpu(cpu) {
        if (isolated((int)cpu))
            nv_rs_fb_bg_cpus_skip(c);
        else
            nv_rs_fb_bg_cpus_add(c, max_khz(cpu));
    }
    verdict = nv_rs_fb_bg_cpus_verdict(c);
    if (verdict == NV_RS_FB_BG_HYBRID)
        for_each_online_cpu(cpu)
            if (!isolated((int)cpu))
                nv_rs_fb_bg_cpus_take(c, (int)cpu, max_khz(cpu));
    return verdict;
}

/* How many class CPUs cpu[] holds, or 0 for the -2 path: no wide max_freq gap (a verdict other
 * than NV_RS_FB_BG_HYBRID, nv_rs_fb_bg_cpus_verdict), or a second pass that took none (a policy
 * went away between). */
static inline unsigned int nv_rs_fb_bg_cpus_class(const struct nv_rs_fb_bg_cpus *c)
{
    return nv_rs_fb_bg_cpus_verdict(c) == NV_RS_FB_BG_HYBRID ? c->count : 0;
}

/* A CPU number that is online now (cpu_online is never asked about one past nr_cpu_ids). */
static inline int nv_rs_fb_bg_cpu_online(int cpu)
{
    return cpu >= 0 && (unsigned int)cpu < nr_cpu_ids && cpu_online(cpu);
}

/* The CPU scrub slot `slot` (below NV_RS_FB_BG_SLOTS) runs on now under vram_scrub_bg_cpu=
 * `param`, or -1 for system_unbound_wq; `cls` holds the `count` class CPUs of -1 (0: none).
 * Under -1 a slot owns cls[slot % count]. When that CPU is offline, the spares (the class CPUs
 * past the first NV_RS_FB_BG_SLOTS, which no slot owns) are tried first, from
 * cls[NV_RS_FB_BG_SLOTS + slot % spares] on, so slots spread over them, and only then the CPUs
 * the other slots own. Preemption is off. */
static inline int nv_rs_fb_bg_cpu_for_slot(int param, unsigned int slot, const int *cls,
                                           unsigned int count)
{
    unsigned int owned, spares, own, k;

    if (param >= 0)
        return nv_rs_fb_bg_cpu_online(param) ? param : -1;
    if (param != NV_RS_FB_BG_CPU_AUTO || !count)
        return -1;
    owned = count < NV_RS_FB_BG_SLOTS ? count : NV_RS_FB_BG_SLOTS;
    spares = count - owned;
    own = slot % count;
    if (nv_rs_fb_bg_cpu_online(cls[own]))
        return cls[own];
    for (k = 0; k < spares; k++) {
        int cpu = cls[owned + (slot + k) % spares];

        if (nv_rs_fb_bg_cpu_online(cpu))
            return cpu;
    }
    for (k = 1; k < owned; k++) {
        int cpu = cls[(own + k) % owned];

        if (nv_rs_fb_bg_cpu_online(cpu))
            return cpu;
    }
    return -1;
}

/* The -2 path: legacy unbound workqueue placement before vram_scrub_bg_cpu. */
static inline void nv_rs_fb_bg_queue_unbound(struct delayed_work *dw, unsigned int delay_us)
{
    if (delay_us)
        queue_delayed_work(system_unbound_wq, dw, usecs_to_jiffies(delay_us));
    else
        mod_delayed_work(system_unbound_wq, dw, 0);
}

/* Queues work item `dw` of scrub slot `slot` after `delay_us`, or now when `delay_us` is 0 (also
 * when it is already queued with a delay), where vram_scrub_bg_cpu=`param` puts it: on `wq`
 * (nv_rs_fb_bg; NULL: the -2 path) on the CPU nv_rs_fb_bg_cpu_for_slot picks from `cls` and
 * `count`. `*last` is the CPU the item was queued on last on `wq`, or -1 for system_unbound_wq
 * (and for never queued); it is updated. Caller holds nv_rs_rmapi_lock; never blocks. */
static inline void nv_rs_fb_bg_queue_slot(int param, unsigned int slot, struct delayed_work *dw,
                                          unsigned int delay_us, struct workqueue_struct *wq,
                                          const int *cls, unsigned int count, int *last)
{
    bool stay = false;
    int cpu;

    if (param < NV_RS_FB_BG_CPU_AUTO || !wq || (param == NV_RS_FB_BG_CPU_AUTO && !count)) {
        nv_rs_fb_bg_queue_unbound(dw, delay_us);
        return;
    }
    preempt_disable();
    cpu = nv_rs_fb_bg_cpu_for_slot(param, slot, cls, count);
    if ((cpu < 0) != (*last < 0) && work_busy(&dw->work)) {
        /* Busy on the other workqueue: it stays on the one it was queued on last, on
         * nv_rs_fb_bg the CPU it was placed on last (no placed CPU is online now). */
        if (*last < 0) {
            cpu = -1;
        } else {
            cpu = *last;
            stay = true;
        }
    }
    if (cpu < 0)
        nv_rs_fb_bg_queue_unbound(dw, delay_us);
    else if (stay)
        queue_delayed_work_on(cpu, wq, dw, 0);
    else if (delay_us)
        queue_delayed_work_on(cpu, wq, dw, usecs_to_jiffies(delay_us));
    else
        mod_delayed_work_on(cpu, wq, dw, 0);
    *last = cpu;
    preempt_enable();
}

#endif
