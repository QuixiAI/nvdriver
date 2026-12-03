// SPDX-License-Identifier: GPL-2.0
/* Linux primitives only; exact580 delay/schedule policy is implemented in Rust. */
#include <linux/delay.h>
#include <linux/interrupt.h>
#include <linux/preempt.h>
#include <linux/sched.h>
#include <linux/printk.h>
#include "scheduling_adapter.h"
u32 nv_rs_os_context(void)
{
    return (in_hardirq()?1:0) | (in_interrupt()?2:0) |
           (irqs_disabled()?4:0) | (in_atomic()?8:0);
}
void nv_rs_os_busy_ms(u32 ms) { mdelay(ms); }
void nv_rs_os_busy_us(u32 us) { udelay(us); }
/* Sleeping delay for process context (never under a spinlock or in interrupt context). */
void nv_rs_os_sleep_us(u32 us)
{
    if (us >= 20000u)
        msleep(us / 1000u);
    else
        usleep_range(us, us + (us >> 2) + 1);
}
void nv_rs_os_sleep_range_us(u32 min_us, u32 max_us)
{
    usleep_range(min_us, max_us >= min_us ? max_us : min_us);
}
void nv_rs_os_schedule_tick(void)
{
    set_current_state(TASK_INTERRUPTIBLE);
    schedule_timeout(1);
}
void nv_rs_os_illegal_yield(void)
{
    pr_err("nvidia_rs: attempted CPU yield in atomic or interrupt context\n");
}
