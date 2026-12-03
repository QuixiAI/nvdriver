#ifndef NV_RS_FB_BG_CPU_MOCK_H
#define NV_RS_FB_BG_CPU_MOCK_H
/* Host stand-ins for the kernel names kernel-open/nvidia/rmapi_fb_bg_cpu.h uses: a table of
 * online CPUs (nr_cpu_ids, cpu_online, for_each_online_cpu), the CPU the caller runs on, the
 * preemption count, work items whose work_busy() answer a test sets (or the workqueue model of
 * wq_model.h, through the hooks below), the system workqueue and the module's own per-CPU one
 * (nv_rs_fb_bg of rmapi_node.c), and a record of every call in order. The queue_*_on
 * stand-ins fail unless preemption is off and the CPU is online;
 * queue_delayed_work_on with no delay may name an offline CPU (no timer is armed, and the pool of
 * a CPU that is down runs the work on unbound workers). They are static inline, as the kernel's
 * are, so a test that leaves one unused still builds. */
#include <assert.h>
#include <limits.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef uint32_t u32;

#define MOCK_CPUS 128U
#define MOCK_MAX_CALLS 64U
#define WORK_BUSY_PENDING 1U
#define WORK_BUSY_RUNNING 2U

struct workqueue_struct {
    const char *name;
};
struct work_struct {
    unsigned int busy; /* what work_busy() answers */
};
struct delayed_work {
    struct work_struct work;
};

static struct workqueue_struct mock_unbound = { "system_unbound_wq" };
static struct workqueue_struct mock_placed = { "nv_rs_fb_bg" };
static struct workqueue_struct *system_unbound_wq = &mock_unbound;

static unsigned int nr_cpu_ids;
static bool mock_online[MOCK_CPUS];
static unsigned int mock_this_cpu;
static int mock_preempt;

enum mock_kind {
    M_QUEUE,       /* queue_delayed_work */
    M_MOD,         /* mod_delayed_work */
    M_QUEUE_ON,    /* queue_delayed_work_on */
    M_MOD_ON,      /* mod_delayed_work_on */
    M_JIFFIES,     /* usecs_to_jiffies */
    M_BUSY,        /* work_busy */
    M_ONLINE,      /* cpu_online */
    M_PREEMPT_OFF, /* preempt_disable */
    M_PREEMPT_ON,  /* preempt_enable */
    M_THIS_CPU,    /* smp_processor_id */
};

struct mock_call {
    enum mock_kind kind;
    int cpu; /* the _on calls, cpu_online and smp_processor_id; else -1 */
    const struct workqueue_struct *wq;
    const struct delayed_work *dw;
    unsigned long arg; /* the delay in jiffies, the microseconds converted, or the answer */
    int preempt;       /* preemption count at the call */
};

static struct mock_call mock_calls[MOCK_MAX_CALLS];
static unsigned int mock_ncalls;

static inline void mock_record(enum mock_kind kind, int cpu, const struct workqueue_struct *wq,
                        const struct delayed_work *dw, unsigned long arg)
{
    assert(mock_ncalls < MOCK_MAX_CALLS);
    mock_calls[mock_ncalls].kind = kind;
    mock_calls[mock_ncalls].cpu = cpu;
    mock_calls[mock_ncalls].wq = wq;
    mock_calls[mock_ncalls].dw = dw;
    mock_calls[mock_ncalls].arg = arg;
    mock_calls[mock_ncalls].preempt = mock_preempt;
    mock_ncalls++;
}

static inline void mock_reset_calls(void)
{
    memset(mock_calls, 0, sizeof(mock_calls));
    mock_ncalls = 0;
}

/* Set by a test that models the kernel's workqueue state (wq_model.h): each queue stand-in then
 * also hands its call to mock_queue_hook and returns its answer, and work_busy answers what
 * mock_busy_hook says instead of the item's busy field. NULL: neither. */
static bool (*mock_queue_hook)(enum mock_kind kind, int cpu, struct workqueue_struct *wq,
                               struct delayed_work *dw, unsigned long delay);
static unsigned int (*mock_busy_hook)(struct work_struct *work);

/* A conversion no delay equals, so a delay passed without it would show. */
static inline unsigned long usecs_to_jiffies(unsigned int us)
{
    mock_record(M_JIFFIES, -1, NULL, NULL, us);
    return 3UL * us + 7UL;
}

static inline bool queue_delayed_work(struct workqueue_struct *wq, struct delayed_work *dw,
                               unsigned long delay)
{
    mock_record(M_QUEUE, -1, wq, dw, delay);
    return mock_queue_hook ? mock_queue_hook(M_QUEUE, -1, wq, dw, delay) : true;
}

static inline bool mod_delayed_work(struct workqueue_struct *wq, struct delayed_work *dw,
                             unsigned long delay)
{
    mock_record(M_MOD, -1, wq, dw, delay);
    return mock_queue_hook ? mock_queue_hook(M_MOD, -1, wq, dw, delay) : true;
}

/* With a delay the timer is armed on `cpu` (add_timer_on), which must be online. */
static inline bool queue_delayed_work_on(int cpu, struct workqueue_struct *wq,
                                         struct delayed_work *dw, unsigned long delay)
{
    assert(cpu >= 0 && (unsigned int)cpu < nr_cpu_ids && (mock_online[cpu] || !delay) &&
           mock_preempt > 0);
    mock_record(M_QUEUE_ON, cpu, wq, dw, delay);
    return mock_queue_hook ? mock_queue_hook(M_QUEUE_ON, cpu, wq, dw, delay) : true;
}

static inline bool mod_delayed_work_on(int cpu, struct workqueue_struct *wq,
                                       struct delayed_work *dw, unsigned long delay)
{
    assert(cpu >= 0 && (unsigned int)cpu < nr_cpu_ids && mock_online[cpu] && mock_preempt > 0);
    mock_record(M_MOD_ON, cpu, wq, dw, delay);
    return mock_queue_hook ? mock_queue_hook(M_MOD_ON, cpu, wq, dw, delay) : true;
}

static inline unsigned int work_busy(struct work_struct *work)
{
    unsigned int busy = mock_busy_hook ? mock_busy_hook(work) : work->busy;

    mock_record(M_BUSY, -1, NULL, NULL, busy);
    return busy;
}

static inline bool cpu_online(unsigned int cpu)
{
    /* The kernel's cpumask would be read past its end. */
    assert(cpu < nr_cpu_ids && cpu < MOCK_CPUS);
    mock_record(M_ONLINE, (int)cpu, NULL, NULL, mock_online[cpu]);
    return mock_online[cpu];
}

/* for_each_online_cpu walks cpu_online_mask in CPU order, below nr_cpu_ids; the walk asks no
 * cpu_online, so the stand-in records nothing. */
static inline unsigned int mock_next_online(unsigned int cpu)
{
    while (cpu < nr_cpu_ids && cpu < MOCK_CPUS && !mock_online[cpu])
        cpu++;
    return cpu;
}
#define for_each_online_cpu(cpu) \
    for ((cpu) = mock_next_online(0); (cpu) < nr_cpu_ids && (cpu) < MOCK_CPUS; \
         (cpu) = mock_next_online((cpu) + 1))

static inline void preempt_disable(void)
{
    mock_preempt++;
    mock_record(M_PREEMPT_OFF, -1, NULL, NULL, 0);
}

static inline void preempt_enable(void)
{
    assert(mock_preempt > 0);
    mock_record(M_PREEMPT_ON, -1, NULL, NULL, 0);
    mock_preempt--;
}

static inline unsigned int smp_processor_id(void)
{
    assert(mock_preempt > 0 && mock_this_cpu < nr_cpu_ids && mock_online[mock_this_cpu]);
    mock_record(M_THIS_CPU, (int)mock_this_cpu, NULL, NULL, 0);
    return mock_this_cpu;
}

#endif
