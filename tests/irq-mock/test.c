#define NV_RS_IRQ_HOST_FIXTURE
#include "irq_mock.h"
#include "../../kernel-open/nvidia/irq_adapter.c"
bool nv_rs_pci_get(struct nv_rs_pci*p){if(!p||p->refs<=0)return false;p->refs++;return true;}
void nv_rs_pci_put(struct nv_rs_pci*p){p->refs--;assert(p->refs>=1);}
struct device*nv_rs_pci_device(struct nv_rs_pci*p){return &p->pdev.dev;}
bool nv_rs_pci_is_removed(struct nv_rs_pci*p){return !p||p->removed;}
void nv_rs_pci_irq_inc(struct nv_rs_pci*p){(void)p;}
void nv_rs_pci_irq_dec(struct nv_rs_pci*p){(void)p;}
struct ctx {int mask_error,mask_fail_call,unmask_error,top_result,masks,unmasks,tops,threads;};
static int mask(void*x){struct ctx*c=x;c->masks++;if(c->mask_fail_call&&c->masks==c->mask_fail_call)return c->mask_error;return c->mask_fail_call?0:c->mask_error;}
static int unmask(void*x){struct ctx*c=x;c->unmasks++;assert(requested_handlers>0);return c->unmask_error;}
static unsigned int top(void*x,unsigned int i){struct ctx*c=x;(void)i;c->tops++;return c->top_result;}
static void thread(void*x,unsigned int i){struct ctx*c=x;(void)i;c->threads++;}
static const struct nv_rs_irq_ops ops={mask,unmask,top,thread};

/* Simulated CPU interrupt tree (8-leaf GA100 or 16-leaf Hopper/Blackwell) + MSI re-arm mock. */
#define BW_LEAF_BASE       0x00b81000U
#define BW_LEAF_EN_SET     0x00b81200U
#define BW_LEAF_EN_CLEAR   0x00b81400U
#define BW_TOP_REG         0x00b81600U
#define BW_TOP_EN_SET      0x00b81608U
#define BW_TOP_EN_CLEAR    0x00b81610U
#define GA100_XVE_BASE     0x00088000U
#define GA100_XVE_REARM    0x00088704U

struct tree_write { u32 reg; u32 val; };
struct tree_ctx {
    struct nv_rs_irq *irq_owner;
    unsigned int leaf_count;
    u32 valid_subtree_mask;
    bool top_level_retrigger;
    bool quiescing;
    u32 gsp_vector;
    u32 nonstall_masks[16];
    u32 armed_subtrees;
    u32 leaf_status[16];
    u32 leaf_en[16];
    u32 pending_deferred[16];
    u32 top_en;
    unsigned int xve_accesses;
    unsigned int rearm_0x88704_writes;
    unsigned int top_retriggers;
    unsigned int nonstall_wakes;
    unsigned int gsp_services;
    struct tree_write writes[256];
    unsigned int write_count;
};

static void tree_record(struct tree_ctx *t, u32 reg, u32 val)
{
    if (t->write_count < 256U) {
        t->writes[t->write_count].reg = reg;
        t->writes[t->write_count].val = val;
        t->write_count++;
    }
}

static void tree_wr32(struct tree_ctx *t, u32 reg, u32 val)
{
    tree_record(t, reg, val);
    if (reg >= GA100_XVE_BASE && reg < GA100_XVE_BASE + 0x1000U) {
        t->xve_accesses++;
        assert(!t->top_level_retrigger);
        if (reg == GA100_XVE_REARM)
            t->rearm_0x88704_writes++;
        return;
    }
    if (reg == BW_TOP_EN_CLEAR) { t->top_en &= ~val; return; }
    if (reg == BW_TOP_EN_SET)   { t->top_en |= (val & t->valid_subtree_mask); return; }
    if (reg >= BW_LEAF_BASE && reg < BW_LEAF_BASE + 64U) {
        unsigned int l = (reg - BW_LEAF_BASE) / 4U;
        assert(l < t->leaf_count);
        t->leaf_status[l] &= ~val;
        return;
    }
    if (reg >= BW_LEAF_EN_SET && reg < BW_LEAF_EN_SET + 64U) {
        unsigned int l = (reg - BW_LEAF_EN_SET) / 4U;
        assert(l < t->leaf_count);
        t->leaf_en[l] |= val;
        return;
    }
    if (reg >= BW_LEAF_EN_CLEAR && reg < BW_LEAF_EN_CLEAR + 64U) {
        unsigned int l = (reg - BW_LEAF_EN_CLEAR) / 4U;
        assert(l < t->leaf_count);
        t->leaf_en[l] &= ~val;
        return;
    }
    assert(0);
}

static u32 tree_rd32(struct tree_ctx *t, u32 reg)
{
    if (reg == BW_TOP_REG) {
        u32 top = 0;
        unsigned int s;
        for (s = 0; s < t->leaf_count / 2U; s++) {
            u32 l0 = t->leaf_status[s * 2U] & t->leaf_en[s * 2U];
            u32 l1 = t->leaf_status[s * 2U + 1U] & t->leaf_en[s * 2U + 1U];
            if ((l0 | l1) && (t->top_en & (1U << s)))
                top |= (1U << s);
        }
        return top;
    }
    if (reg >= BW_LEAF_BASE && reg < BW_LEAF_BASE + 64U) {
        unsigned int l = (reg - BW_LEAF_BASE) / 4U;
        assert(l < t->leaf_count);
        return t->leaf_status[l];
    }
    if (reg >= BW_LEAF_EN_SET && reg < BW_LEAF_EN_SET + 64U) {
        unsigned int l = (reg - BW_LEAF_EN_SET) / 4U;
        assert(l < t->leaf_count);
        return t->leaf_en[l];
    }
    assert(0);
    return 0;
}

static void tree_rearm_msi(struct tree_ctx *t)
{
    if (!nv_rs_irq_msi_enabled(t->irq_owner))
        return;
    if (t->top_level_retrigger) {
        u32 m = t->armed_subtrees & t->valid_subtree_mask;
        if (m) {
            tree_wr32(t, BW_TOP_EN_CLEAR, m);
            tree_wr32(t, BW_TOP_EN_SET, m);
            t->top_retriggers++;
        }
    } else {
        tree_wr32(t, GA100_XVE_REARM, 0U);
    }
}

static int tree_mask(void *x)
{
    struct tree_ctx *t = x;
    unsigned int l;
    t->quiescing = true;
    tree_wr32(t, BW_TOP_EN_CLEAR, 0xffffffffU);
    for (l = 0; l < t->leaf_count; l++)
        tree_wr32(t, BW_LEAF_EN_CLEAR + l * 4U, 0xffffffffU);
    return 0;
}

static int tree_unmask(void *x)
{
    struct tree_ctx *t = x;
    unsigned int l;
    t->quiescing = false;
    tree_wr32(t, BW_TOP_EN_CLEAR, 0xffffffffU);
    for (l = 0; l < t->leaf_count; l++)
        tree_wr32(t, BW_LEAF_EN_CLEAR + l * 4U, 0xffffffffU);
    assert(t->gsp_vector < t->leaf_count * 32U);
    tree_wr32(t, BW_LEAF_EN_SET + (t->gsp_vector / 32U) * 4U, 1U << (t->gsp_vector % 32U));
    for (l = 0; l < t->leaf_count; l++) {
        if (t->nonstall_masks[l])
            tree_wr32(t, BW_LEAF_EN_SET + l * 4U, t->nonstall_masks[l]);
    }
    tree_wr32(t, BW_TOP_EN_SET, t->armed_subtrees);
    tree_rearm_msi(t);
    return 0;
}

static unsigned int tree_top(void *x, unsigned int i)
{
    struct tree_ctx *t = x;
    u32 top;
    unsigned int s, l;
    bool any_ns = false, any_def = false;
    (void)i;
    top = tree_rd32(t, BW_TOP_REG) & t->valid_subtree_mask;
    if (!top) {
        if (nv_rs_irq_msi_enabled(t->irq_owner) && !t->quiescing)
            tree_rearm_msi(t);
        return nv_rs_irq_msi_enabled(t->irq_owner) ? NV_RS_IRQ_HANDLED : NV_RS_IRQ_NONE;
    }
    for (s = 0; s < t->leaf_count / 2U; s++) {
        if (!(top & (1U << s)))
            continue;
        for (l = s * 2U; l <= s * 2U + 1U; l++) {
            u32 bits = tree_rd32(t, BW_LEAF_BASE + l * 4U) & tree_rd32(t, BW_LEAF_EN_SET + l * 4U);
            u32 ns = bits & t->nonstall_masks[l];
            u32 def = bits & ~ns;
            if (ns) {
                tree_wr32(t, BW_LEAF_BASE + l * 4U, ns);
                t->nonstall_wakes++;
                any_ns = true;
            }
            if (def) {
                tree_wr32(t, BW_LEAF_EN_CLEAR + l * 4U, def);
                t->pending_deferred[l] |= def;
                any_def = true;
            }
        }
    }
    if (!t->quiescing)
        tree_rearm_msi(t);
    return any_def ? NV_RS_IRQ_WAKE_THREAD : (any_ns ? NV_RS_IRQ_HANDLED : NV_RS_IRQ_NONE);
}

static void tree_thread(void *x, unsigned int i)
{
    struct tree_ctx *t = x;
    unsigned int gl = t->gsp_vector / 32U;
    u32 gbit = 1U << (t->gsp_vector % 32U);
    (void)i;
    if (t->pending_deferred[gl] & gbit) {
        t->pending_deferred[gl] &= ~gbit;
        tree_wr32(t, BW_LEAF_BASE + gl * 4U, gbit);
        t->gsp_services++;
        if (!t->quiescing) {
            tree_wr32(t, BW_LEAF_EN_SET + gl * 4U, gbit);
            tree_rearm_msi(t);
        }
    }
}

static const struct nv_rs_irq_ops tree_ops = { tree_mask, tree_unmask, tree_top, tree_thread };
static void reset(void){assert(module_refs==0&&allocated_vectors==0&&requested_handlers==0);memset(handlers,0,sizeof(handlers));syncs=enables=disables=0;attempt_count=rejected_modes=0;fail_alloc=0;fail_request=-1;vector_result=2;choose_mode=PCI_IRQ_MSIX;module_available=1;}
int main(void){unsigned tests=0;struct nv_rs_pci pci={.refs=1};struct ctx c={.top_result=NV_RS_IRQ_WAKE_THREAD};struct nv_rs_irq*irq=NULL;
 reset();assert(!nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq));assert(c.masks==1&&pci.refs==2&&module_refs==1);assert(nv_rs_irq_vectors(irq)==2&&nv_rs_irq_mode(irq)==1);assert(handlers[0].top(100,handlers[0].cookie)==IRQ_NONE&&c.tops==0);assert(!nv_rs_irq_arm(irq)&&enables==2);assert(handlers[0].top(100,handlers[0].cookie)==IRQ_WAKE_THREAD);assert(handlers[0].thread(100,handlers[0].cookie)==IRQ_HANDLED&&c.threads==1);assert(nv_rs_irq_arm(irq)==-EBUSY);assert(!nv_rs_irq_close(irq)&&pci.refs==1&&disables==2);tests++;
 reset();fail_alloc=1;assert(nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq)==-ENOSPC&&!irq&&pci.refs==1);tests++;
 reset();fail_request=1;assert(nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq)==-EBUSY&&!irq&&requested_handlers==0&&syncs==1&&pci.refs==1);tests++;
 reset();c.mask_error=-EIO;assert(nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq)==-EIO&&!irq&&pci.refs==1);c.mask_error=0;tests++;
 reset();choose_mode=PCI_IRQ_LEGACY;vector_result=1;assert(!nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq));assert(handlers[0].flags==IRQF_SHARED);assert(!nv_rs_irq_arm(irq)&&enables==0);assert(!nv_rs_irq_quiesce(irq)&&disables==0);assert(!nv_rs_irq_close(irq));tests++;
 reset();choose_mode=PCI_IRQ_MSI;vector_result=1;assert(!nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq));assert(nv_rs_irq_mode(irq)==NV_RS_IRQ_MSI);assert(!nv_rs_irq_arm(irq));c.mask_error=-EIO;assert(nv_rs_irq_close(irq)==-EIO&&pci.refs==2&&requested_handlers==1&&module_refs==1);c.mask_error=0;assert(!nv_rs_irq_close(irq));tests++;
 reset();assert(!nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq));c.unmask_error=-EIO;assert(nv_rs_irq_arm(irq)==-EIO&&enables==2&&disables==2);c.unmask_error=0;assert(!nv_rs_irq_arm(irq)&&enables==4);assert(!nv_rs_irq_close(irq));tests++;
 reset();assert(!nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq));c.unmask_error=-EIO;c.mask_error=-EBUSY;assert(nv_rs_irq_arm(irq)==-EBUSY&&disables==0&&requested_handlers==2);c.unmask_error=c.mask_error=0;assert(!nv_rs_irq_close(irq));tests++;
 reset();assert(!nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq));assert(!nv_rs_irq_arm(irq));pci.removed=true;assert(handlers[0].top(100,handlers[0].cookie)==IRQ_NONE);c.mask_error=-EIO;assert(!nv_rs_irq_close(irq));pci.removed=false;c.mask_error=0;tests++;
 reset();module_available=0;assert(nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq)==-ENODEV&&pci.refs==1);tests++;
 reset();assert(nv_rs_irq_prepare(&pci,0,4,&ops,&c,&irq)==-EINVAL);assert(nv_rs_irq_prepare(&pci,7,9,&ops,&c,&irq)==-EINVAL);assert(nv_rs_irq_prepare(&pci,7,4,&ops,NULL,&irq)==-EINVAL);tests++;
 reset();c.top_result=99;assert(!nv_rs_irq_prepare(&pci,7,4,&ops,&c,&irq));assert(!nv_rs_irq_arm(irq));assert(handlers[0].top(100,handlers[0].cookie)==IRQ_NONE);assert(!nv_rs_irq_close(irq));tests++;
 reset();
 vector_result = 8;
 assert(!nv_rs_irq_prepare_cold_pci(&pci, 1, 32, true, true, &ops, &c, &irq));
 assert(attempt_count == 1 && attempt_flags[0] == PCI_IRQ_MSIX);
 assert(attempt_min[0] == 8 && attempt_max[0] == 8);
 assert(!nv_rs_irq_close(irq));
 tests++;

 reset();
 rejected_modes = PCI_IRQ_MSIX | PCI_IRQ_MSI;
 choose_mode = PCI_IRQ_LEGACY;
 vector_result = 1;
 assert(!nv_rs_irq_prepare_cold_pci(&pci, 1, 4, true, true, &ops, &c, &irq));
 assert(attempt_count == 3);
 assert(attempt_flags[0] == PCI_IRQ_MSIX && attempt_min[0] == 4 && attempt_max[0] == 4);
 assert(attempt_flags[1] == PCI_IRQ_MSI && attempt_min[1] == 1 && attempt_max[1] == 1);
 assert(attempt_flags[2] == PCI_IRQ_LEGACY && attempt_min[2] == 1 && attempt_max[2] == 1);
 assert(!nv_rs_irq_close(irq));
 tests++;

 reset();
 fail_request = 1;
 assert(nv_rs_irq_prepare_cold_pci(&pci, 1, 2, true, true, &ops, &c, &irq) == -EBUSY);
 assert(attempt_count == 1 && !irq && !requested_handlers && !allocated_vectors);
 tests++;

 reset();
 choose_mode = PCI_IRQ_LEGACY;
 vector_result = 1;
 assert(!nv_rs_irq_prepare_cold_pci(&pci, 2, 4, true, true, &ops, &c, &irq));
 assert(attempt_count == 1 && attempt_flags[0] == PCI_IRQ_LEGACY);
 assert(!nv_rs_irq_close(irq));
 tests++;

 reset();
 assert(nv_rs_irq_prepare_cold_pci(&pci, 0, 4, true, false, &ops, &c, &irq) == -EIO);
 assert(attempt_count == 0 && !irq);
 tests++;

 reset();
 assert(!nv_rs_irq_register_cold_pci(&pci, 1, 2, true, true, &irq));
 assert(requested_handlers == 2 && nv_rs_irq_arm(irq) == -EOPNOTSUPP);
 assert(handlers[0].top(100, handlers[0].cookie) == IRQ_NONE);
 assert(handlers[0].thread(100, handlers[0].cookie) == IRQ_NONE);
 assert(enables == 0 && !nv_rs_irq_close(irq));
 assert(pci.refs == 1 && syncs >= 2);
 tests++;

 reset();
 assert(!nv_rs_irq_register_cold_pci(&pci, 1, 2, true, true, &irq));
 c.mask_error = -EIO;
 assert(nv_rs_irq_bind(irq, &ops, &c) == -EIO);
 assert(nv_rs_irq_arm(irq) == -EOPNOTSUPP && enables == 0);
 c.mask_error = 0;
 assert(!nv_rs_irq_bind(irq, &ops, &c));
 assert(nv_rs_irq_bind(irq, &ops, &c) == -EBUSY);
 c.top_result = NV_RS_IRQ_WAKE_THREAD;
 assert(!nv_rs_irq_arm(irq));
 assert(handlers[0].top(100, handlers[0].cookie) == IRQ_WAKE_THREAD);
 assert(handlers[0].thread(100, handlers[0].cookie) == IRQ_HANDLED);
 assert(!nv_rs_irq_close(irq) && pci.refs == 1);
 tests++;

 reset();
 fail_request = 1;
 assert(nv_rs_irq_register_cold_pci(&pci, 1, 2, true, true, &irq) == -EBUSY);
 assert(!irq && !requested_handlers && !allocated_vectors && pci.refs == 1);
 tests++;

 reset();
 choose_mode = PCI_IRQ_MSI;
 vector_result = 1;
 assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 0, true, true, &ops, &c, &irq));
 assert(nv_rs_irq_mode(irq) == NV_RS_IRQ_MSI && pci.refs == 2 && module_refs == 0);
 assert(!nv_rs_irq_arm(irq) && enables == 1 && module_refs == 0);
 assert(handlers[0].top(100, handlers[0].cookie) == IRQ_WAKE_THREAD);
 assert(handlers[0].thread(100, handlers[0].cookie) == IRQ_HANDLED);
 assert(!nv_rs_irq_close(irq) && pci.refs == 1 && disables == 1 && module_refs == 0);
 tests++;

 /* Thread re-run helper: only while armed, only for a valid vector index. */
 reset();
 thread_wakes = 0;
 choose_mode = PCI_IRQ_MSI;
 vector_result = 1;
 assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 0, true, true, &ops, &c, &irq));
 nv_rs_irq_wake_thread(irq, 0);
 assert(thread_wakes == 0);
 assert(!nv_rs_irq_arm(irq));
 nv_rs_irq_wake_thread(irq, 0);
 nv_rs_irq_wake_thread(irq, 1);
 nv_rs_irq_wake_thread(NULL, 0);
 assert(thread_wakes == 1);
 assert(!nv_rs_irq_quiesce(irq));
 nv_rs_irq_wake_thread(irq, 0);
 assert(thread_wakes == 1);
 assert(!nv_rs_irq_close(irq));
 tests++;

 /* Quiesce of an armed owner masks before disarming and again after synchronize_irq. */
 reset();
 choose_mode = PCI_IRQ_MSI;
 vector_result = 1;
 assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 0, true, true, &ops, &c, &irq));
 assert(!nv_rs_irq_arm(irq));
 {
     int masks = c.masks;
     assert(!nv_rs_irq_quiesce(irq));
     assert(c.masks == masks + 2 && syncs == 1 && disables == 1);
     assert(handlers[0].top(100, handlers[0].cookie) == IRQ_NONE);
     assert(!nv_rs_irq_quiesce(irq));
     assert(c.masks == masks + 2 && syncs == 2);
 }
 assert(!nv_rs_irq_close(irq));
 tests++;

 /* A removed device is never touched by either mask. */
 reset();
 choose_mode = PCI_IRQ_MSI;
 vector_result = 1;
 assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 0, true, true, &ops, &c, &irq));
 assert(!nv_rs_irq_arm(irq));
 {
     int masks = c.masks;
     pci.removed = true;
     assert(!nv_rs_irq_quiesce(irq));
     assert(c.masks == masks);
     pci.removed = false;
 }
 assert(!nv_rs_irq_close(irq));
 tests++;

 /* Test 25: nv_rs_irq_msi_enabled() reflects pdev->msi_enabled across MSI/MSI-X/INTx/NULL. */
 reset();
 assert(!nv_rs_irq_msi_enabled(NULL));
 choose_mode = PCI_IRQ_MSI;
 vector_result = 1;
 assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 0, true, true, &ops, &c, &irq));
 assert(nv_rs_irq_msi_enabled(irq));
 assert(!nv_rs_irq_close(irq));
 reset();
 choose_mode = PCI_IRQ_MSIX;
 vector_result = 2;
 assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 2, true, true, &ops, &c, &irq));
 assert(!nv_rs_irq_msi_enabled(irq));
 assert(!nv_rs_irq_close(irq));
 reset();
 choose_mode = PCI_IRQ_LEGACY;
 vector_result = 1;
 assert(!nv_rs_irq_prepare_driver_pci(&pci, 2, 0, true, true, &ops, &c, &irq));
 assert(!nv_rs_irq_msi_enabled(irq));
 assert(!nv_rs_irq_close(irq));
 tests++;

 /* Test 26: Blackwell 16-leaf (512-vector) + top-level MSI retrigger (0xB81610 -> 0xB81608), zero NV_XVE. */
 reset();
 {
     struct tree_ctx bw;
     unsigned int w0, k;
     memset(&bw, 0, sizeof(bw));
     bw.leaf_count = 16U;
     bw.valid_subtree_mask = 0xffU;
     bw.top_level_retrigger = true;
     bw.gsp_vector = 268U; /* leaf 8 bit 12, subtree 4 (above 256 cap) */
     bw.nonstall_masks[0] = 1U << 2;  /* engine nonstall, subtree 0 */
     bw.nonstall_masks[10] = 1U << 5; /* runlist nonstall vec 325, leaf 10, subtree 5 */
     bw.armed_subtrees = (1U << 0) | (1U << 4) | (1U << 5);
     choose_mode = PCI_IRQ_MSI;
     vector_result = 1;
     assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 0, true, true, &tree_ops, &bw, &irq));
     bw.irq_owner = irq;
     assert(nv_rs_irq_msi_enabled(irq));
     assert(!nv_rs_irq_arm(irq));
     assert(bw.top_en == bw.armed_subtrees);
     assert(bw.leaf_en[8] == (1U << 12) && bw.leaf_en[10] == (1U << 5));
     assert(bw.top_retriggers == 1U && bw.xve_accesses == 0U);
     assert(bw.write_count >= 2U);
     assert(bw.writes[bw.write_count - 2U].reg == BW_TOP_EN_CLEAR &&
            bw.writes[bw.write_count - 2U].val == bw.armed_subtrees);
     assert(bw.writes[bw.write_count - 1U].reg == BW_TOP_EN_SET &&
            bw.writes[bw.write_count - 1U].val == bw.armed_subtrees);

     /* IRQ #1: raise runlist nonstall vec 325 (leaf 10) + GSP vec 268 (leaf 8). */
     bw.leaf_status[10] |= 1U << 5;
     bw.leaf_status[8] |= 1U << 12;
     w0 = bw.write_count;
     assert(handlers[0].top(100, handlers[0].cookie) == IRQ_WAKE_THREAD);
     assert(bw.nonstall_wakes == 1U && bw.leaf_status[10] == 0U);
     assert(bw.leaf_en[8] == 0U && bw.top_retriggers == 2U);
     assert(bw.writes[bw.write_count - 2U].reg == BW_TOP_EN_CLEAR);
     assert(bw.writes[bw.write_count - 1U].reg == BW_TOP_EN_SET);
     assert(bw.write_count > w0);
     assert(handlers[0].thread(100, handlers[0].cookie) == IRQ_HANDLED);
     assert(bw.gsp_services == 1U && bw.leaf_status[8] == 0U && bw.leaf_en[8] == (1U << 12));
     assert(bw.top_retriggers == 3U);

     /* IRQ #2: verify consecutive edge MSI delivery works (no hang after IRQ #1). */
     bw.leaf_status[8] |= 1U << 12;
     assert(handlers[0].top(100, handlers[0].cookie) == IRQ_WAKE_THREAD);
     assert(handlers[0].thread(100, handlers[0].cookie) == IRQ_HANDLED);
     assert(bw.gsp_services == 2U && bw.top_retriggers == 5U);

     assert(!nv_rs_irq_close(irq));
     assert(bw.top_en == 0U && bw.xve_accesses == 0U);
     for (k = 0; k < 16U; k++)
         assert(bw.leaf_en[k] == 0U);
 }
 tests++;

 /* Test 27: GA100 8-leaf + 0x00088704 MSI re-arm backward compatibility. */
 reset();
 {
     struct tree_ctx ga;
     memset(&ga, 0, sizeof(ga));
     ga.leaf_count = 8U;
     ga.valid_subtree_mask = 0x0fU;
     ga.top_level_retrigger = false;
     ga.gsp_vector = 234U; /* leaf 7 bit 10, subtree 3 */
     ga.nonstall_masks[0] = 1U << 0;
     ga.armed_subtrees = (1U << 0) | (1U << 3);
     choose_mode = PCI_IRQ_MSI;
     vector_result = 1;
     assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 0, true, true, &tree_ops, &ga, &irq));
     ga.irq_owner = irq;
     assert(!nv_rs_irq_arm(irq));
     assert(ga.rearm_0x88704_writes == 1U && ga.top_retriggers == 0U);
     ga.leaf_status[7] |= 1U << 10;
     assert(handlers[0].top(100, handlers[0].cookie) == IRQ_WAKE_THREAD);
     assert(handlers[0].thread(100, handlers[0].cookie) == IRQ_HANDLED);
     assert(ga.gsp_services == 1U && ga.rearm_0x88704_writes == 3U && ga.top_retriggers == 0U);
     assert(!nv_rs_irq_close(irq));
     assert(ga.top_en == 0U);
 }
 tests++;

 /* Test 28: final post-sync mask failure propagates error and retries until masked. */
 reset();
 {
     struct ctx c28;
     memset(&c28, 0, sizeof(c28));
     c28.mask_error = -EIO;
     /* 1=prepare, 2=pre-sync mask, 3=post-sync mask (fails), 4=retry mask (succeeds) */
     c28.mask_fail_call = 3;
     choose_mode = PCI_IRQ_MSI;
     vector_result = 1;
     assert(!nv_rs_irq_prepare_driver_pci(&pci, 1, 0, true, true, &ops, &c28, &irq));
     assert(c28.masks == 1);
     assert(!nv_rs_irq_arm(irq));
     assert(nv_rs_irq_close(irq) == -EIO);
     assert(requested_handlers == 1);
     assert(c28.masks == 3);
     assert(!nv_rs_irq_close(irq));
     assert(requested_handlers == 0);
     assert(c28.masks == 4);
 }
 tests++;

 reset();
 return tests == 28 ? 0 : 1;
}
