/* SPDX-License-Identifier: GPL-2.0 */
#ifndef NV_RS_UVM_NODE_H
#define NV_RS_UVM_NODE_H
int nv_rs_uvm_node_init(void);
void nv_rs_uvm_node_exit(void);
void nv_rs_uvm_fault_poll_shutdown(void);
void nv_rs_gsp_fault_poll_shutdown(void);
#endif
