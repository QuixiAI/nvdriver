/* The page-table pool run helpers cut from kernel-open/nvidia/uvm_node.c, built by
 * tools/check_uvm_pt_io.sh with kernel-like flags for tools/check_uvm_pt_io_code.py, before any
 * kernel build: writeq as arch/x86/include/asm/io.h builds it (one movq, "memory" clobber), wmb()
 * as on x86-64 (sfence). The built nvidia_rs.ko gets the same code check (--ko). */
#include <stddef.h>
#include <stdint.h>

typedef uint64_t u64;
typedef uint32_t u32;
typedef uint8_t u8;
#define __iomem
#define NV_RS_UVM_PT_PAGE 4096U

static inline void writeq(u64 val, volatile void __iomem *addr)
{
    asm volatile("movq %0,%1" : : "r"(val), "m"(*(volatile u64 *)addr) : "memory");
}
#define wmb() asm volatile("sfence" ::: "memory")

void nv_rs_uvm_pt_io_zero_qwords(void *io_page, u32 offset, u32 count);
void nv_rs_uvm_pt_io_zero(void *io_page);
void nv_rs_uvm_pt_io_write64(void *io_page, u32 offset, u64 val);
void nv_rs_uvm_pt_io_write64_batch(void *io_page, u32 offset, const u64 *vals, u32 count);

#include "uvm_pt_io_helpers.c"
