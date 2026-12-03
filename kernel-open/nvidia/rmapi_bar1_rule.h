/* Which GPU device node nv_rs_rmapi_gpu_bar1 (rmapi_node.c) may hand the BAR1 of out.
 * Kept free of kernel headers so the host PCI fixture checks it (src/nvidia/kernel/pci-fixtures.c). */
#ifndef NV_RS_RMAPI_BAR1_RULE_H
#define NV_RS_RMAPI_BAR1_RULE_H

/* A live node, or one nv_rs_rmapi_node_gpu_remove is taking down (`removing`) whose device is
 * still present. The remove path clears `live` before runtime_stop and before the Rust GPU
 * removal, and both end the GSP session there: the session-end unload scrub zeroes the freed
 * VRAM through BAR1 (fb_unload_walk), so a removing node must still answer, or every GPU
 * without a CE scrubber reports unload=failed and hands freed VRAM to the next driver
 * unzeroed (F18). A node PCI .shutdown took down (live cleared, not removing) gets nothing, and
 * neither does a device that is gone (surprise removal), so the walk cannot spend its budget
 * writing a dead BAR. `present` is evaluated by the caller only when it matters. */
static inline int nv_rs_rmapi_bar1_node_usable(int live, int removing, int present)
{
    return live || (removing && present);
}

#endif
