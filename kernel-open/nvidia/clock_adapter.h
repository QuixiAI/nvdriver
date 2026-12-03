/* SPDX-License-Identifier: GPL-2.0 */
#ifndef NV_RS_CLOCK_ADAPTER_H
#define NV_RS_CLOCK_ADAPTER_H
#include <linux/types.h>
/* Match original 580 timeout clock: coarse jiffies, not raw/high-res time. */
u64 nv_rs_clock_monotonic_ns(void);
/* High-resolution monotonic clock for sub-millisecond RPC wait polling. */
u64 nv_rs_clock_ktime_ns(void);
u64 nv_rs_clock_tick_resolution_ns(void);
void nv_rs_clock_system_time(u32 *seconds, u32 *microseconds);
#endif
