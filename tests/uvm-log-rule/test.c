/* Host test of kernel-open/nvidia/uvm_log_rule.h, which UVM ioctl results uvm_node.c logs with
 * runtime_engines: a warning status of an ioctl that succeeded is skipped, every error is
 * printed. No kernel, no device. */
#include <assert.h>
#include <stdio.h>
#include "../../kernel-open/nvidia/uvm_log_rule.h"

int main(void)
{
    /* NV_WARN_* statuses: the whole range, NV_WARN_NOTHING_TO_DO among them. */
    static const unsigned int warnings[] = {
        0x00010000U, /* first of the range */
        0x00010001U,
        0x00010006U, /* NV_WARN_NOTHING_TO_DO: UVM_MM_INITIALIZE in every CUDA process */
        0x00010100U,
        0x0001ffffU, /* last of the range */
    };
    /* RM errors (src/nvidia/src/uvm/status.rs names) and values outside the warning range. */
    static const unsigned int errors[] = {
        0x00000001U,
        0x00000002U, /* BUFFER_TOO_SMALL */
        0x0000001eU, /* INVALID_ADDRESS: UVM_SET_RANGE_GROUP's answer to a bad span */
        0x0000001fU, /* INVALID_ARGUMENT */
        0x00000051U, /* NO_MEMORY */
        0x00000056U, /* NOT_SUPPORTED */
        0x0000ffffU, /* just below the warning range */
        0x00020000U, /* just above it */
        0xffffffffU,
    };
    /* Failed ioctls: an errno, or a positive value a handler might return. */
    static const int failures[] = { -1, -14, -22, -512, 1 };
    unsigned int i, j;
    int cases = 0;

    /* Success, no status: nothing, as before. */
    assert(!nv_rs_uvm_status_logged(0, 0));
    cases++;
    /* Success with a warning: skipped. */
    for (i = 0; i < sizeof(warnings) / sizeof(warnings[0]); i++, cases++)
        assert(!nv_rs_uvm_status_logged(0, warnings[i]));
    /* UVM_SET_RANGE_GROUP's NV_ERR_INVALID_ADDRESS stays visible (uvm_log_rule.h). */
    assert(nv_rs_uvm_status_logged(0, 0x0000001eU));
    cases++;
    /* Success with an error status: printed. */
    for (i = 0; i < sizeof(errors) / sizeof(errors[0]); i++, cases++)
        assert(nv_rs_uvm_status_logged(0, errors[i]));
    /* A failed ioctl: printed whatever its status, a warning included. */
    for (j = 0; j < sizeof(failures) / sizeof(failures[0]); j++, cases++) {
        assert(nv_rs_uvm_status_logged(failures[j], 0));
        for (i = 0; i < sizeof(warnings) / sizeof(warnings[0]); i++)
            assert(nv_rs_uvm_status_logged(failures[j], warnings[i]));
        for (i = 0; i < sizeof(errors) / sizeof(errors[0]); i++)
            assert(nv_rs_uvm_status_logged(failures[j], errors[i]));
    }
    printf("{\"uvm_log_rule_cases_passed\":%d,\"hardware_exercised\":false}\n", cases);
    return 0;
}
