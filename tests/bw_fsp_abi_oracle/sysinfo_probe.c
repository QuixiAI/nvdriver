/*
 * SPDX-License-Identifier: MIT
 *
 * Separate translation unit for GspSystemInfo layout verification against
 * open-gpu-kernel-modules 580.178.04 full RM headers (keeps oracle.c free of RM port macros).
 */
#include <stddef.h>
#include "nvtypes.h"
#include "gpu/gsp/gsp_static_config.h"

_Static_assert(sizeof(GspSystemInfo) == 936, "GspSystemInfo must be 936 bytes");

size_t probe_sizeof_gsp_system_info(void) { return sizeof(GspSystemInfo); }
size_t probe_off_sysinfo_pci_mirror_base(void) { return offsetof(GspSystemInfo, pciConfigMirrorBase); }
size_t probe_off_sysinfo_pci_mirror_size(void) { return offsetof(GspSystemInfo, pciConfigMirrorSize); }
size_t probe_off_sysinfo_64b_bar0(void) { return offsetof(GspSystemInfo, b64bBar0Supported); }
size_t probe_off_sysinfo_sys_timer_offset_ns(void) { return offsetof(GspSystemInfo, sysTimerOffsetNs); }
size_t probe_off_sysinfo_clock_boost(void) { return offsetof(GspSystemInfo, bClockBoostSupported); }
size_t probe_off_sysinfo_host_page_size(void) { return offsetof(GspSystemInfo, hostPageSize); }
