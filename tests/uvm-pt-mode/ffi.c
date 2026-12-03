/* C side of the uvm_pt_vidmem rules (kernel-open/nvidia/uvm_pt_mode.h) for ffi.rs. */
#include "../../kernel-open/nvidia/uvm_pt_mode.h"

unsigned int nv_rs_fixture_pt_vidmem_clamp(unsigned int raw);
unsigned int nv_rs_fixture_pt_vidmem_clamp(unsigned int raw)
{
    return nv_rs_uvm_pt_vidmem_clamp(raw);
}

unsigned int nv_rs_fixture_pt_resolved_at_load(unsigned int raw, int hypervisor);
unsigned int nv_rs_fixture_pt_resolved_at_load(unsigned int raw, int hypervisor)
{
    return nv_rs_uvm_pt_resolved_at_load(raw, hypervisor);
}

int nv_rs_fixture_pt_pool_possible(unsigned int raw, int carve);
int nv_rs_fixture_pt_pool_possible(unsigned int raw, int carve)
{
    return nv_rs_uvm_pt_pool_possible(raw, carve);
}
