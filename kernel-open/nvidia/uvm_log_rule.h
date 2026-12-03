/* SPDX-License-Identifier: GPL-2.0 */
/* Which UVM ioctl results uvm_node.c logs with runtime_engines ("rt UVM cmd=..."), free of
 * kernel headers so that tests/uvm-log-rule checks it on the host (tools/test_pci_bridge.sh
 * runs it). */
#ifndef NV_RS_UVM_LOG_RULE_H
#define NV_RS_UVM_LOG_RULE_H

/* NV_WARN_* statuses (nvstatuscodes.h; src/nvidia/src/uvm/status.rs WARN_NOTHING_TO_DO): the
 * ioctl did its work. */
#define NV_RS_UVM_WARN_FIRST 0x00010000U
#define NV_RS_UVM_WARN_LAST 0x0001ffffU

/* An ioctl that failed (rc != 0) or whose RM status is an error is logged; one that succeeded
 * with an NV_WARN_* status is not: UVM_MM_INITIALIZE answers NV_WARN_NOTHING_TO_DO
 * (0x00010006) in every CUDA process, a line stock never prints.
 *
 * Every error stays logged, NV_ERR_INVALID_ADDRESS (0x1e) of UVM_SET_RANGE_GROUP (cmd 0x1f)
 * among them. Stock's UVM_SET_RANGE_GROUP_PARAMS is {rangeGroupId, requestedBase, length}
 * (580.178.04 nvidia-uvm/uvm_ioctl.h), and src/nvidia/src/uvm/va_space.rs set_range_group
 * reads the group at 0, the base at 8 and the length at 0x10, as stock does. CUDA's call,
 * rangeGroupId 0 (UVM_RANGE_GROUP_ID_NONE) over managed memory, answers OK and prints no
 * line. Reading base, length, and group at offsets 0, 8, and 16 would misinterpret that call
 * as base 0 and answer NV_ERR_INVALID_ADDRESS. The 0x1e now comes only where stock answers it too: an unaligned or
 * empty span, one that managed memory does not wholly cover, or a non-migratable group over
 * a range with no preferred location. */
static inline int nv_rs_uvm_status_logged(int rc, unsigned int rm_status)
{
    if (rc != 0)
        return 1;
    return rm_status != 0U &&
           (rm_status < NV_RS_UVM_WARN_FIRST || rm_status > NV_RS_UVM_WARN_LAST);
}

#endif
