/* SPDX-License-Identifier: GPL-2.0 */
#ifndef NV_RS_RMAPI_NODE_H
#define NV_RS_RMAPI_NODE_H
struct pci_dev;
struct nv_rs_gpu_owner;
/* RM API nodes of the Rust driver: the control node /dev/nvidia-rs-rmapi-ctl and one device
 * node /dev/nvidia-rs-rmapi-gpu<minor> per listed GPU. They speak the escape protocol of the
 * original's nodes as far as the implementation notes say; they do not use the original's
 * names or major number. Process context only. */
int nv_rs_rmapi_node_init(void);
void nv_rs_rmapi_node_exit(void);
/* A PCI function this driver has bound becomes visible to NV_ESC_CARD_INFO and the
 * probed-GPU controls and gets its device node. `boot0` and `boot42` are PMC_BOOT_0 and
 * PMC_BOOT_42 as the probe read them. Returns the minor number or a negative errno. */
int nv_rs_rmapi_node_gpu_add(struct pci_dev *pdev, u32 boot0, u32 boot42);
/* Register access for the listed GPU: `read32(cookie, offset, &value)` reads one BAR0
 * register. It is called under the node lock, only at the first open of the GPU's device
 * node, for the read-only registers the Rust side names (the Jtag word 0x1373a0 and the
 * display fuse word 0x21c04 of a GV100). `release(cookie)` is called once, outside the lock,
 * when the GPU leaves the node (nv_rs_rmapi_node_gpu_remove or node exit). */
int nv_rs_rmapi_node_gpu_reader(struct pci_dev *pdev,
                                int (*read32)(void *cookie, u64 offset, u32 *value),
                                void (*release)(void *cookie), void *cookie);
int nv_rs_rmapi_node_gpu_runtime(struct pci_dev *pdev, struct nv_rs_gpu_owner *owner);
void nv_rs_rmapi_node_gpu_shutdown(struct pci_dev *pdev);
void nv_rs_rmapi_node_gpu_remove(struct pci_dev *pdev);
/* nv_rs_rmapi_lock for paths outside rmapi_node.c that reach the Rust RM state; the lock
 * order is documented next to the definitions. */
void nv_rs_rmapi_node_lock(void);
int nv_rs_rmapi_node_lock_interruptible(void);
bool nv_rs_rmapi_node_trylock(void);
void nv_rs_rmapi_node_unlock(void);
/* lockdep check that the caller holds nv_rs_rmapi_lock. */
void nv_rs_rmapi_node_assert_held(void);
/* Caller holds nv_rs_rmapi_lock. */
u32 nv_rs_rmapi_handle_rc_fault_locked(u32 gpu_id, u64 inst_ptr, u64 fault_va, u32 xid_code);
/* Owner token of the RM API file a descriptor of the calling process names (the UVM
 * rmCtrlFd check in rmapi_node.rs); caller holds nv_rs_rmapi_lock. */
u64 nv_rs_rmapi_os_fd_caller_owner(s32 descriptor);
/* Configured GSP-RM / userspace ABI version (580, 615, or 620). */
u32 nv_rs_gsp_abi(void);
#endif
