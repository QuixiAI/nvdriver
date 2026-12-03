#ifndef NV_RS_FB_BG_WQ_MODEL_H
#define NV_RS_FB_BG_WQ_MODEL_H
/* A stateful stand-in for the parts of 6.8's kernel/workqueue.c the queue path relies on, for
 * one delayed work item and the two workqueues it can be on, system_unbound_wq and nv_rs_fb_bg.
 * Per workqueue: whether the item is pending there, as an armed timer (on which CPU's timer
 * base) or on a pool's worklist (which pool), and whether a worker of that workqueue runs it
 * (in which pool). fb_bg_cpu_mock.h's queue stand-ins feed it (mock_queue_hook) and its
 * work_busy reads it (mock_busy_hook). The kernel's side moves by events: model_fire (the timer
 * expires), model_start (a worker takes the item), model_finish (that run ends), and
 * model_cpu_down / model_cpu_up (CPU hotplug; the timers of a CPU that dies migrate).
 *
 * Modelled: the one PENDING bit (queue_* of a pending item does nothing, mod_* takes it from
 * wherever it is pending); __queue_work's non-reentrancy rule (an item that a worker of the
 * same workqueue runs, in the pool it was last in, is queued in that pool); timers (add_timer_on
 * a named CPU, add_timer for WORK_CPU_UNBOUND on this CPU); work_busy (PENDING, and RUNNING
 * only when a worker runs it in the pool it was last queued in or run in, get_work_pool). Not
 * modelled: workers and concurrency within a pool, the unbound pools per node. */

#define MODEL_WQS 2U
#define MODEL_UNBOUND_POOL (-1) /* system_unbound_wq's pool */
#define MODEL_NO_POOL (-2)
#define MODEL_TEARDOWN_CPU 0U   /* never goes down; dead CPUs' timers migrate to it */

struct model_wq {
    bool pending;  /* the item's PENDING bit is set, with this workqueue */
    int timer_cpu; /* pending as an armed timer: the CPU whose timer base holds it; else -1 */
    int target;    /* the CPU the queue call named (-1: WORK_CPU_UNBOUND) */
    int pool;      /* pending on a worklist: that pool (a CPU, or MODEL_UNBOUND_POOL) */
    bool running;  /* a worker of this workqueue runs the item */
    int run_pool;  /* in this pool */
};

enum model_event { MODEL_FIRE, MODEL_START, MODEL_FINISH };

static struct {
    struct model_wq q[MODEL_WQS]; /* [0] system_unbound_wq, [1] nv_rs_fb_bg */
    const struct delayed_work *dw;
    int data_q, data_pool;        /* get_work_pool: last queued in or run in (data_q -1: never) */
    bool placed[MOCK_CPUS];       /* the CPUs nv_rs_fb_bg may be used on: the class, or N */
    unsigned int race_pct;        /* work_busy calls followed by a kernel event, percent */
    int race_once;                /* that event after the next work_busy (-1: none) */
    unsigned int rng;
    unsigned long steps, fires, starts, finishes, races;
} model;

static unsigned int model_rand(unsigned int n)
{
    model.rng = model.rng * 1103515245U + 12345U;
    return (model.rng >> 8) % n;
}

static unsigned int model_qi(const struct workqueue_struct *wq)
{
    if (wq == system_unbound_wq)
        return 0;
    assert(wq == &mock_placed);
    return 1;
}

/* The workqueue the PENDING bit is set with, or -1. */
static int model_pending(void)
{
    unsigned int i;

    for (i = 0; i < MODEL_WQS; i++)
        if (model.q[i].pending)
            return (int)i;
    return -1;
}

/* nv_rs_fb_bg is only ever used on a placed CPU, named (never WORK_CPU_UNBOUND). */
static void model_assert_placed(unsigned int i, int cpu)
{
    if (i == 1 && (cpu < 0 || !model.placed[cpu])) {
        fprintf(stderr, "model step %lu: nv_rs_fb_bg used on CPU %d, not a placed CPU\n",
                model.steps, cpu);
        assert(0);
    }
}

/* __queue_work(cpu, wq, work), the item PENDING with wq. */
static void model_insert(unsigned int i, int cpu)
{
    struct model_wq *w = &model.q[i];
    int pool = i == 0 ? MODEL_UNBOUND_POOL : cpu;

    model_assert_placed(i, cpu);
    if (model.data_q == (int)i && w->running && w->run_pool == model.data_pool)
        pool = model.data_pool;
    w->pool = pool;
    w->timer_cpu = -1;
    model.data_q = (int)i;
    model.data_pool = pool;
}

/* __queue_delayed_work after the PENDING bit was won. */
static void model_arm(unsigned int i, int cpu, unsigned long delay)
{
    struct model_wq *w = &model.q[i];

    w->pending = true;
    w->target = cpu;
    if (!delay) {
        model_insert(i, cpu);
        return;
    }
    model_assert_placed(i, cpu);
    w->timer_cpu = cpu < 0 ? (int)mock_this_cpu : cpu;
    w->pool = MODEL_NO_POOL;
    if (!mock_online[w->timer_cpu]) {
        fprintf(stderr, "model step %lu: timer armed on CPU %d, which is offline\n", model.steps,
                w->timer_cpu);
        assert(0);
    }
}

/* try_to_grab_pending of mod_delayed_work_on: the PENDING bit taken from wherever it is. */
static bool model_grab(void)
{
    int i = model_pending();
    struct model_wq *w;

    if (i < 0)
        return false;
    w = &model.q[i];
    if (w->timer_cpu < 0) {
        model.data_q = i;
        model.data_pool = w->pool;
    }
    w->pending = false;
    w->timer_cpu = -1;
    w->pool = MODEL_NO_POOL;
    return true;
}

static bool model_queue(enum mock_kind kind, int cpu, struct workqueue_struct *wq,
                        struct delayed_work *dw, unsigned long delay)
{
    unsigned int i = model_qi(wq);
    bool was;

    assert(dw == model.dw);
    if (kind == M_QUEUE || kind == M_QUEUE_ON) {
        if (model_pending() >= 0)
            return false;
        model_arm(i, kind == M_QUEUE ? -1 : cpu, delay);
        return true;
    }
    assert(kind == M_MOD || kind == M_MOD_ON);
    was = model_grab();
    model_arm(i, kind == M_MOD ? -1 : cpu, delay);
    return was;
}

/* delayed_work_timer_fn: the armed timer expires and queues the item where it was aimed. */
static bool model_fire(void)
{
    int i = model_pending();

    if (i < 0 || model.q[i].timer_cpu < 0)
        return false;
    model_insert((unsigned int)i, model.q[i].target);
    model.fires++;
    return true;
}

/* A worker of the item's pool takes it off the worklist, unless a worker of the same workqueue
 * still runs it there (it then waits for that run). */
static bool model_start(void)
{
    int i = model_pending();
    struct model_wq *w;

    if (i < 0 || model.q[i].timer_cpu >= 0)
        return false;
    w = &model.q[i];
    if (w->running) {
        if (w->run_pool != w->pool) {
            fprintf(stderr, "model step %lu: run twice at once on one workqueue\n", model.steps);
            assert(0);
        }
        return false;
    }
    w->pending = false;
    w->running = true;
    w->run_pool = w->pool;
    w->pool = MODEL_NO_POOL;
    model.data_q = i;
    model.data_pool = w->run_pool;
    model.starts++;
    return true;
}

static bool model_finish(void)
{
    unsigned int i;

    for (i = 0; i < MODEL_WQS; i++)
        if (model.q[i].running) {
            model.q[i].running = false;
            model.finishes++;
            return true;
        }
    return false;
}

static bool model_event(enum model_event e)
{
    return e == MODEL_FIRE ? model_fire() : e == MODEL_START ? model_start() : model_finish();
}

/* takedown_cpu: the CPU goes down; timers_dead_cpu moves its timers to the CPU that tears it
 * down. Its pool keeps its work and runs it on unbound workers (nothing to model). */
static void model_cpu_down(unsigned int cpu)
{
    unsigned int i;

    assert(cpu != MODEL_TEARDOWN_CPU && cpu < nr_cpu_ids);
    mock_online[cpu] = false;
    for (i = 0; i < MODEL_WQS; i++)
        if (model.q[i].pending && model.q[i].timer_cpu == (int)cpu)
            model.q[i].timer_cpu = (int)MODEL_TEARDOWN_CPU;
}

static void model_cpu_up(unsigned int cpu)
{
    assert(cpu < nr_cpu_ids);
    mock_online[cpu] = true;
}

/* work_busy, then the window between it and the queue call: a timer may fire, a worker take the
 * item or its run end (none moves it to another workqueue). */
static unsigned int model_busy(struct work_struct *work)
{
    unsigned int busy = 0;
    int e = model.race_once;

    assert(work == &model.dw->work);
    if (model_pending() >= 0)
        busy |= WORK_BUSY_PENDING;
    if (model.data_q >= 0 && model.q[model.data_q].running &&
        model.q[model.data_q].run_pool == model.data_pool)
        busy |= WORK_BUSY_RUNNING;
    model.race_once = -1;
    if (e < 0 && model.race_pct && model_rand(100) < model.race_pct)
        e = (int)model_rand(3);
    if (e >= 0 && model_event((enum model_event)e))
        model.races++;
    return busy;
}

/* The rule the queue path keeps: the item is busy (pending or running) on at most one
 * workqueue, and `last` names it (-1: system_unbound_wq, else a placed CPU of nv_rs_fb_bg).
 * Also: one PENDING bit, timers only on online CPUs, nv_rs_fb_bg pools only of placed CPUs. */
static void model_check(int last, const char *what)
{
    unsigned int i, busy = 0, pend = 0;
    int on = -1;

    for (i = 0; i < MODEL_WQS; i++) {
        const struct model_wq *w = &model.q[i];

        pend += w->pending;
        if (w->pending || w->running) {
            busy++;
            on = (int)i;
        }
        if (w->pending && w->timer_cpu >= 0)
            assert(mock_online[w->timer_cpu]);
        if (i == 1 && w->pending && w->timer_cpu < 0)
            assert(w->pool >= 0 && model.placed[w->pool]);
        if (i == 1 && w->running)
            assert(w->run_pool >= 0 && model.placed[w->run_pool]);
    }
    assert(pend <= 1);
    if (busy > 1) {
        fprintf(stderr, "%s: model step %lu: busy on system_unbound_wq and nv_rs_fb_bg\n", what,
                model.steps);
        assert(0);
    }
    if (busy && (on == 0) != (last < 0)) {
        fprintf(stderr, "%s: model step %lu: busy on %s, *last %d\n", what, model.steps,
                on ? "nv_rs_fb_bg" : "system_unbound_wq", last);
        assert(0);
    }
    assert(last < 0 || model.placed[last]);
}

/* Model on, for work item `dw`, the item idle and never queued; the placed CPUs are set after. */
static void model_on(const struct delayed_work *dw, unsigned int seed)
{
    unsigned int i;

    memset(&model, 0, sizeof(model));
    for (i = 0; i < MODEL_WQS; i++) {
        model.q[i].timer_cpu = -1;
        model.q[i].target = -1;
        model.q[i].pool = MODEL_NO_POOL;
        model.q[i].run_pool = MODEL_NO_POOL;
    }
    model.dw = dw;
    model.data_q = -1;
    model.data_pool = MODEL_NO_POOL;
    model.race_once = -1;
    model.rng = seed * 2654435761U + 1U;
    mock_queue_hook = model_queue;
    mock_busy_hook = model_busy;
}

static void model_off(void)
{
    mock_queue_hook = NULL;
    mock_busy_hook = NULL;
}

#endif
